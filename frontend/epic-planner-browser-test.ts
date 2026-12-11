/** Run with `bun browser-test-stack.ts epic-planner-browser-test.ts`. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { launchBrowser, poll, step, waitForAsync, writeConfig } from './browser-test-utils';
import type { Locator, Page } from 'playwright';
import type { TaskView, Workspace } from './src/generated/protocol';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
const agents = process.env.OODI_TEST_AGENTS;
assert(token, 'OODI_AUTH_TOKEN is required');
assert(agents, 'OODI_TEST_AGENTS is required (run through browser-test-stack.ts)');
mkdirSync(agents, { recursive: true });
const headers = { Authorization: `Bearer ${token}` };

const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'oodi-planner-test-')));
const repo = path.join(parent, 'proj');
mkdirSync(repo);
const git = (...args: string[]) =>
  execFileSync('git', ['-C', repo, ...args], {
    encoding: 'utf8',
    env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
  }).trim();
git('init', '-q', '-b', 'main');
git('config', 'user.name', 'Test');
git('config', 'user.email', 'test@example.com');
writeFileSync(path.join(repo, 'README.md'), '# Proj\n');
git('add', '.');
git('commit', '-qm', 'Initial');

// The planner runs the fake agent in a terminal. The workspaces setting tells the reload.
writeConfig('[epics]\ninterface = "terminal"\nagent = "claude"\n\n[workspaces]\nstale-after-days = 30.5\n');

const rest = async (method: string, route: string, body?: unknown) => {
  const response = await fetch(`${url}${route}`, {
    method,
    headers: { ...headers, ...(body !== undefined && { 'Content-Type': 'application/json' }) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let parsed: unknown = text;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    // Errors are plain text.
  }
  return { status: response.status, body: parsed };
};
const tasks = async () => (await rest('GET', '/api/tasks')).body as TaskView[];
const workspaces = async () => (await rest('GET', '/api/workspaces')).body as Workspace[];
const planner = async (epic: number) =>
  (await workspaces()).find(
    (ws) => ws.owner && 'epic' in ws.owner && ws.owner.epic === epic && ws.phase !== 'cleaned_up',
  );
const planner4 = () => planner(4);
const agentFile = (name: string) => path.join(agents, name);
const read = (name: string) => readFileSync(agentFile(name), 'utf8');

const box = async (locator: Locator) => {
  const found = await locator.boundingBox();
  assert(found, 'not shown');
  return found;
};
/** The epic page's planner panel for `pane`, once it shows the agent. */
const plannerPanel = async (page: Page, epic: number, pane: string) => {
  const panel = page.locator(`[data-epic-page="${epic}"] [data-task-agent-panel="${pane}"]`);
  await panel.locator(`[data-task-agent="${pane}"]`).waitFor({ timeout: 30_000 });
  return panel;
};

const browser = await launchBrowser();
const context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
const page = await context.newPage();
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/s/0`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const { config, allSessions } = useStore.getState();
    return config?.workspace_stale_after_days === 30.5 && allSessions.length > 0;
  });

  await step('an epic starts its planner in a workspace of its repository', async () => {
    const other = await rest('POST', '/api/epics', { title: 'Other' });
    assert.equal(other.status, 200, String(other.body));
    writeFileSync(agentFile('other-epic'), 'E1');
    const created = await rest('POST', '/api/epics', { title: 'Ship it', repo, planner: true });
    assert.equal(created.status, 200, String(created.body));
    await poll(async () => (await planner(2))?.phase === 'active', { timeout: 30_000, message: 'no planner' });
    const ws = (await planner(2))!;
    assert.equal(ws.repo_root, repo);
    assert.equal(ws.agent?.interface, 'terminal');
  });

  await step('the planner drafts tasks in its epic only, and starts none', async () => {
    await poll(() => existsSync(agentFile('planner-start')), { timeout: 30_000, message: 'the planner never ran' });
    assert.equal(read('epic-planner-pane').trim(), (await planner(2))!.agent?.pane_id);
    const drafts = (await tasks()).filter((t) => t.title === 'Planned');
    assert.equal(drafts.length, 1);
    assert.equal(drafts[0].epic, 2);
    assert.equal(drafts[0].phase, 'draft');
    assert.match(read('planner-elsewhere'), /outside its epic/);
    assert.match(read('planner-start'), /doesn't let its planner start/);
    assert.deepEqual(
      (await tasks()).map((t) => t.title),
      ['Planned'],
    );
  });

  await step('the Workspaces tab lists it as the epic’s planner', async () => {
    await page.goto(`${url}/agents/workspaces`);
    const ws = (await planner(2))!;
    await page.locator(`[data-workspace-row="${ws.id}"] [data-workspace-planner]`).getByText('E2 planner').waitFor();
    await page.getByText('Epics’ planners').waitFor();
  });

  await step('the planner hears of a finished task', async () => {
    const id = (await tasks())[0].id;
    const canceled = await rest('POST', '/api/epics/2/action', { type: 'cancel_all' });
    assert.equal(canceled.status, 200, String(canceled.body));
    await poll(() => existsSync(agentFile('planner-news')), { timeout: 30_000, message: 'no news' });
    const news = read('planner-news');
    assert.match(news, new RegExp(`## #${id} Planned: canceled`));
    assert.match(news, /The epic's tasks now/);
  });

  await step('closing the epic cleans up its planner’s workspace', async () => {
    const id = (await planner(2))!.id;
    const closed = await rest('POST', '/api/epics/2/action', { type: 'close' });
    assert.equal(closed.status, 200, String(closed.body));
    await poll(async () => (await workspaces()).find((ws) => ws.id === id)?.phase === 'cleaned_up', {
      timeout: 30_000,
      message: 'never cleaned up',
    });
    assert.equal(await planner(2), undefined);
  });

  await step('a workspace becomes a planner’s beside what was typed in its shell', async () => {
    const created = await rest('POST', '/api/workspaces', { repo, title: 'Research', interface: 'none' });
    assert.equal(created.status, 200, String(created.body));
    const id = (created.body as Workspace).id;
    let shell = '';
    await poll(
      async () => {
        const ws = (await workspaces()).find((w) => w.id === id);
        shell = ws?.phase === 'active' ? (ws.shell_pane ?? '') : '';
        return !!shell;
      },
      { timeout: 30_000, message: 'W never set up' },
    );
    // Typed, never sent: the planner mustn't run it.
    const marker = path.join(parent, 'unsent');
    const typed = await rest('POST', `/api/panes/${shell}/input`, { text: `touch ${marker}` });
    assert.equal(typed.status, 200, String(typed.body));
    const adopted = await rest('POST', '/api/epics', { title: 'Adopted', from_workspace: id });
    assert.equal(adopted.status, 200, String(adopted.body));
    const ws = (await planner(3))!;
    assert.equal(ws.id, id);
    assert.notEqual(ws.agent?.pane_id, shell);
    // Its own pane, split beside the shell.
    await poll(() => read('epic-planner-pane').trim() === ws.agent?.pane_id, {
      timeout: 30_000,
      message: 'the planner never ran there',
    });
    assert(!existsSync(marker), 'the unsent command ran');
  });

  await step('the New epic form starts a planner once it has a repository', async () => {
    await page.goto(`${url}/agents/epics`);
    await page.getByRole('button', { name: 'New epic' }).first().click();
    const form = page.getByRole('dialog', { name: 'New epic' });
    await form.waitFor();
    await form.getByRole('textbox', { name: 'Title' }).fill('From the form');
    const planner = form.getByRole('switch', { name: 'Start a planner' });
    assert(await planner.isDisabled(), 'a planner needs a repository');
    await form.getByRole('textbox', { name: 'Primary repository' }).fill(repo);
    assert.equal(await form.getByRole('switch', { name: 'Planner may start tasks' }).count(), 0);
    await planner.click();
    await form.getByRole('switch', { name: 'Planner may start tasks' }).waitFor();
    // The create request starts it, so it starts even if the tab goes away before the reply.
    const request = page.waitForRequest((r) => r.method() === 'POST' && new URL(r.url()).pathname === '/api/epics');
    await form.getByRole('button', { name: 'Create epic' }).click();
    const sent = (await request).postDataJSON() as { planner?: boolean; planner_starts?: boolean };
    assert.equal(sent.planner, true);
    assert.equal(sent.planner_starts, false);
    await form.waitFor({ state: 'hidden' });
    await page.waitForURL(/\/agents\/epics\/4$/);
    const section = page.locator('[data-epic-page="4"] [data-epic-planner]');
    await page.locator('[data-epic-page="4"] [data-epic-planner="running"]').waitFor({ timeout: 30_000 });
    await page.locator('[data-epic-row="4"] [data-epic-row-planner="running"]').waitFor();
    const ws = (await planner4())!;
    assert.equal(ws.repo_root, repo);
    await section.locator(`[data-epic-planner-workspace="${ws.id}"]`).waitFor();
    await section.locator(`[data-epic-planner-pane="${ws.agent?.pane_id}"]`).waitFor();
    await section.getByText('May start tasks').waitFor();
    const epic = (await rest('GET', '/api/epics/4')).body as { planner_starts: boolean };
    assert.equal(epic.planner_starts, false);
  });

  await step('the planner shows beside the details, or below its section on a narrow page', async () => {
    const pane = (await planner4())!.agent!.pane_id!;
    const epicPage = page.locator('[data-epic-page="4"]');
    const panel = await plannerPanel(page, 4, pane);
    assert.equal(await panel.locator('[data-task-agent-role]').textContent(), 'Planner');
    const terminal = panel.locator(`[data-task-agent="${pane}"]`);
    await terminal.evaluate((el) => el.setAttribute('data-kept', ''));
    // Beside: to the details' right, at the page's full height.
    const whole = await box(epicPage);
    const section = await box(epicPage.locator('[data-epic-planner]'));
    const tabs = await box(epicPage.getByRole('tablist', { name: 'Epic sections' }));
    const agent = await box(panel);
    assert(agent.x >= section.x + section.width && agent.x >= tabs.x + tabs.width, JSON.stringify({ agent, section }));
    assert(Math.abs(agent.y - whole.y) < 1, JSON.stringify({ agent, whole }));
    assert(Math.abs(agent.y + agent.height - (whole.y + whole.height)) < 1, JSON.stringify({ agent, whole }));
    // Narrow: one column, between the planner's section and the tabs.
    await page.setViewportSize({ width: 760, height: 900 });
    await page.waitForFunction(() => {
      const page = document.querySelector('[data-epic-page="4"]');
      const panel = page?.querySelector('[data-task-agent-panel]')?.getBoundingClientRect();
      const section = page?.querySelector('[data-epic-planner]')?.getBoundingClientRect();
      const tabs = page?.querySelector('[role="tablist"]')?.getBoundingClientRect();
      return !!panel && !!section && !!tabs && panel.top >= section.bottom && tabs.top >= panel.bottom;
    });
    const stacked = await box(panel);
    const details = await box(epicPage.locator('[data-epic-planner]'));
    assert(Math.abs(stacked.x - details.x) < 1, JSON.stringify({ stacked, details }));
    // One tree for both: the same terminal.
    assert.equal(await panel.locator('[data-kept]').count(), 1);
    await page.setViewportSize({ width: 1400, height: 900 });
    await page.waitForFunction(() => {
      const page = document.querySelector('[data-epic-page="4"]');
      const panel = page?.querySelector('[data-task-agent-panel]')?.getBoundingClientRect();
      const section = page?.querySelector('[data-epic-planner]')?.getBoundingClientRect();
      return !!panel && !!section && panel.left >= section.right;
    });
    assert.equal(await panel.locator('[data-kept]').count(), 1);
  });

  await step('the page starts a new agent in the planner’s workspace once its agent is gone', async () => {
    const ws = (await planner4())!;
    const old = ws.agent!.pane_id!;
    const closed = await rest('DELETE', `/api/panes/${old}`);
    assert.equal(closed.status < 300, true, String(closed.body));
    const section = page.locator('[data-epic-page="4"] [data-epic-planner="stopped"]');
    await section.waitFor();
    // No agent, no split.
    await page.locator('[data-epic-page="4"] [data-task-agent-panel]').waitFor({ state: 'detached' });
    await section.getByRole('button', { name: 'Start new agent' }).click();
    await poll(
      async () => {
        const pane = (await planner4())?.agent?.pane_id;
        return !!pane && pane !== old && read('epic-planner-pane').trim() === pane;
      },
      { timeout: 30_000, message: 'no new planner agent' },
    );
    assert.equal((await planner4())!.id, ws.id);
    await page.locator('[data-epic-page="4"] [data-epic-planner="running"]').waitFor({ timeout: 30_000 });
    await plannerPanel(page, 4, (await planner4())!.agent!.pane_id!);
  });

  await step('an agent that exits while its pane stays counts as gone', async () => {
    const ws = (await planner4())!;
    const pane = ws.agent!.pane_id!;
    rmSync(agentFile('epic-planner-pane'));
    // Typed in the planner's terminal on the epic page.
    const panel = await plannerPanel(page, 4, pane);
    // The terminal shows once its replay has; a click before then leaves focus elsewhere.
    await panel.locator(`[data-task-terminal="${pane}"]`).click();
    await page.waitForFunction((pane) => !!document.activeElement?.closest(`[data-task-terminal="${pane}"]`), pane);
    await page.keyboard.press('Control+c');
    const section = page.locator('[data-epic-page="4"] [data-epic-planner="stopped"]');
    await section.waitFor({ timeout: 30_000 });
    await panel.waitFor({ state: 'detached' });
    await page.locator('[data-epic-row="4"] [data-epic-row-planner="stopped"]').waitFor();
    // Its pane is still there to go to.
    await section.locator(`[data-epic-planner-pane="${pane}"]`).waitFor();
    await section.getByRole('button', { name: 'Start new agent' }).click();
    await poll(() => existsSync(agentFile('epic-planner-pane')), {
      timeout: 30_000,
      message: 'no new planner agent',
    });
    await page.locator('[data-epic-page="4"] [data-epic-planner="running"]').waitFor({ timeout: 30_000 });
  });

  await step('the page starts a planner, asking for a repository, and shows a refusal', async () => {
    const created = await rest('POST', '/api/epics', { title: 'No repo yet' });
    assert.equal(created.status, 200, String(created.body));
    await page.goto(`${url}/agents/epics/5`);
    const section = page.locator('[data-epic-page="5"] [data-epic-planner="none"]');
    await section.waitFor();
    const start = section.getByRole('button', { name: 'Start planner' });
    assert(await start.isDisabled(), 'a planner needs a repository');
    // Relative paths are refused.
    await section.getByRole('textbox', { name: 'Primary repository' }).fill('proj');
    await start.click();
    await page
      .locator('[data-epic-page="5"] [data-epic-error]')
      .getByText(/neither an absolute path nor a URL/)
      .waitFor();
    // Its toast could cover the form until it hides.
    const refusal = page.locator('.astryx-toast').filter({ hasText: /neither an absolute path/ });
    await refusal.getByRole('button', { name: 'Dismiss notification' }).click();
    await refusal.waitFor({ state: 'detached' });
    await section.getByRole('textbox', { name: 'Primary repository' }).fill(repo);
    await section.getByRole('switch', { name: 'Planner may start tasks' }).click();
    await start.click();
    await page.locator('[data-epic-page="5"] [data-epic-error]').waitFor({ state: 'detached' });
    await page.locator('[data-epic-page="5"] [data-epic-planner="running"]').waitFor({ timeout: 30_000 });
    const epic = (await rest('GET', '/api/epics/5')).body as { repo: string; planner_starts: boolean };
    assert.equal(epic.repo, repo);
    assert.equal(epic.planner_starts, true);
    // So the task it starts runs.
    await poll(async () => (await tasks()).some((t) => t.epic === 5 && t.title === 'Started' && t.phase !== 'draft'), {
      timeout: 30_000,
      message: 'the planner started no task',
    });
  });

  await step('a closed epic starts no planner', async () => {
    const closed = await rest('POST', '/api/epics/1/action', { type: 'close' });
    assert.equal(closed.status, 200, String(closed.body));
    await page.goto(`${url}/agents/epics/1`);
    const section = page.locator('[data-epic-page="1"] [data-epic-planner="none"]');
    await section.getByText('Reopen the epic to start a planner.').waitFor();
    assert.equal(await section.getByRole('button', { name: 'Start planner' }).count(), 0);
  });

  await step('a chat planner shows its chat beside the details, which takes messages', async () => {
    writeConfig('[epics]\ninterface = "chat"\nagent = "claude"\n\n[workspaces]\nstale-after-days = 31.5\n');
    await waitForAsync(page, async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().config?.workspace_stale_after_days === 31.5;
    });
    const created = await rest('POST', '/api/epics', { title: 'Chatty', repo, planner: true });
    assert.equal(created.status, 200, String(created.body));
    const id = (created.body as { id: number }).id;
    await page.goto(`${url}/agents/epics/${id}`);
    await page.locator(`[data-epic-page="${id}"] [data-epic-planner="running"]`).waitFor({ timeout: 30_000 });
    const pane = (await planner(id))!.agent!.pane_id!;
    const panel = await plannerPanel(page, id, pane);
    const input = panel.getByRole('combobox', { name: 'Message', exact: true });
    await input.waitFor({ timeout: 30_000 });
    const section = await box(page.locator(`[data-epic-page="${id}"] [data-epic-planner]`));
    assert((await box(panel)).x >= section.x + section.width, 'the chat is beside the details');
    await input.click();
    await page.keyboard.type('hello from the epic page');
    await page.keyboard.press('Enter');
    await panel.getByText('You said: hello from the epic page').waitFor({ timeout: 30_000 });
    // <prefix> <prefix> presses the prefix in the composer, and leaves no prefix armed.
    await panel.locator('[data-chat-pane]').evaluate((chat) => {
      const keys: string[] = [];
      (window as unknown as { composerKeys: string[] }).composerKeys = keys;
      chat.addEventListener('keydown', (e) => {
        if (e.key !== 'Control' && (e.target as Element).closest('[contenteditable="true"], textarea'))
          keys.push(`${e.ctrlKey ? 'C-' : ''}${e.key}`);
      });
    });
    await input.click();
    await page.keyboard.press('Control+a');
    await page.keyboard.press('Control+a');
    assert.deepEqual(await page.evaluate(() => (window as unknown as { composerKeys: string[] }).composerKeys), [
      'C-a',
    ]);
    assert.equal(
      await page.evaluate(async () => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        return useStore.getState().prefixActive;
      }),
      false,
    );
    // So `c` is typed, not new-window.
    await page.keyboard.type('c');
    await waitForAsync(page, async () => {
      const input = document.querySelector('[data-chat-pane] [data-chat-input]');
      return input?.textContent?.trim() === 'c';
    });
  });

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
console.log('Epic planner browser tests passed.');
process.exit(0);
