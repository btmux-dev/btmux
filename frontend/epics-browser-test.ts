/** Run with `bun browser-test-stack.ts epics-browser-test.ts`. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { Page } from 'playwright';
import { launchBrowser, poll, settled, step, waitForAsync, writeConfig } from './browser-test-utils';
import type { EpicView, TaskView } from './src/generated/protocol';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const token = process.env.BTMUX_AUTH_TOKEN;
const agents = process.env.BTMUX_TEST_AGENTS;
assert(token, 'BTMUX_AUTH_TOKEN is required');
assert(agents, 'BTMUX_TEST_AGENTS is required (run through browser-test-stack.ts)');
const headers = { Authorization: `Bearer ${token}` };

// A repository with no remote, so tasks open no pull request.
const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'btmux-epic-test-')));
const repo = path.join(parent, 'proj');
mkdirSync(repo);
mkdirSync(agents, { recursive: true });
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
// The implementer holds before it reports, so its task stays unfinished.
writeFileSync(path.join(agents, 'hold-implementer'), '');
// Its prompt is its last argument.
writeConfig('[tasks]\ninterface = "tui"\n');

const DECISION = 'Decided: keep the docs in SQLite.';

const store = <T>(page: Page, pick: 'epics' | 'tasks') =>
  page.evaluate(async (pick) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState()[pick];
  }, pick) as Promise<T>;
const epic = async (page: Page) => (await store<EpicView[]>(page, 'epics')).find((e) => e.id === 1);
const history = async () => {
  const response = await fetch(`${url}/api/epics/1/history`, { headers });
  assert.equal(response.status, 200);
  return ((await response.json()) as { commits: { id: string; summary: string }[] }).commits;
};
/** The prompts fake agents were started with. */
const prompts = () =>
  readdirSync(agents)
    .filter((file) => file.endsWith('.args'))
    .map((file) => readFileSync(path.join(agents, file), 'utf8'));
const go = (page: Page, route: string) =>
  page.evaluate(async (route) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn(route);
  }, route);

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
    return config?.task_interface === 'tui' && allSessions.length > 0;
  });
  const dir = () => epic(page).then((e) => e!.dir!);
  const page1 = page.locator('[data-epic-page="1"]');

  await step('new-epic creates an epic with the active pane’s repository', async () => {
    await page.locator('[data-pane-terminal]').first().click();
    await page.keyboard.type(`cd ${repo}\n`);
    await waitForAsync(
      page,
      async (repo) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        const state = useStore.getState();
        const pane = state.getActivePaneId(state.allSessions[0].id);
        return state.allSessions[0].windows.some(
          (w: { panes: { id: string; git: { worktree_root: string } | null }[] }) =>
            w.panes.some((p) => p.id === pane && p.git?.worktree_root === repo),
        );
      },
      repo,
    );
    // Unbound: the palette runs it.
    await page.keyboard.press('Control+a');
    await page.keyboard.press(':');
    await page.keyboard.type('New epic');
    await page.keyboard.press('Enter');
    const form = page.getByRole('dialog', { name: 'New epic' });
    await form.waitFor();
    assert.match(page.url(), /\/agents\/tasks$/);
    assert.equal(await form.getByRole('textbox', { name: 'Primary repository' }).inputValue(), repo);
    await form.getByRole('textbox', { name: 'Title' }).fill('Storage');
    await form.getByRole('textbox', { name: 'Goal' }).fill('Move the docs to [the design](design.md).');
    await form.getByRole('button', { name: 'Create epic' }).click();
    await form.waitFor({ state: 'hidden' });
    await page.waitForURL(/\/agents\/epics\/1$/);
    await page1.waitFor();
    assert.equal((await epic(page))?.repo, repo);
    await page1.locator('[data-epic-progress]').getByText('No tasks yet').waitFor();
    // The Tasks tab lists it, folded.
    await page.locator('[data-epic-row="1"]').getByText('Storage').waitFor();
  });

  await step('a new doc opens in the native editor, whose edits reach the folder', async () => {
    await page1.getByRole('tab', { name: /Docs/ }).click();
    await page1.getByRole('button', { name: 'New doc' }).click();
    const form = page.getByRole('dialog', { name: 'New doc' });
    await form.getByRole('textbox', { name: 'Path' }).fill('design');
    await form.getByRole('button', { name: 'Create and edit' }).click();
    // Over this tab's last pane, in the Panes view.
    await page.waitForURL(/\/s\//);
    const editor = page.locator('.cm-content[data-native-editor]');
    await editor.getByText('# design').waitFor();
    await editor.click();
    await page.keyboard.press('ControlOrMeta+End');
    await page.keyboard.type(`\n${DECISION}\n`);
    await page.keyboard.press('ControlOrMeta+s');
    const file = path.join(await dir(), 'design.md');
    await poll(() => readFileSync(file, 'utf8').includes(DECISION), { message: 'design.md was never saved' });
    assert.deepEqual(
      (await history()).map((c) => c.summary),
      ['Add design.md', 'Create the epic'],
    );
    // Committed once the folder is quiet, and recounted.
    await poll(async () => (await history())[0].summary === 'Edit design.md', {
      timeout: 30_000,
      message: 'the edit was never committed',
    });
    await poll(async () => (await epic(page))!.docs.find((d) => d.path === 'design.md')!.tokens > 3, {
      message: 'design.md was never recounted',
    });
  });

  await step('the included switch changes the count', async () => {
    await go(page, '/agents/epics/1');
    await page1.getByRole('tab', { name: /Docs/ }).click();
    const design = (await epic(page))!.docs.find((d) => d.path === 'design.md')!;
    const total = (await epic(page))!.tokens;
    const tokens = page1.locator('[data-epic-tokens]').first();
    assert.equal(Number(await tokens.getAttribute('data-epic-tokens')), total);
    // Included docs come in link order: the index first, then what it links to.
    const included = page1.locator('[data-epic-docs-included] [data-epic-doc]');
    assert.deepEqual(await included.evaluateAll((rows) => rows.map((r) => r.getAttribute('data-epic-doc'))), [
      'index.md',
      'design.md',
      'log.md',
    ]);
    const row = page1.locator('[data-epic-doc="design.md"]');
    await row.getByRole('switch', { name: 'Included' }).click();
    await page1.locator('[data-epic-docs-referenced] [data-epic-doc="design.md"]').waitFor();
    await page1.locator(`[data-epic-tokens="${total - design.tokens}"]`).first().waitFor();
    await settled(page);
    await page1.locator('[data-epic-doc="design.md"]').getByRole('switch', { name: 'Included' }).click();
    await page1.locator('[data-epic-docs-included] [data-epic-doc="design.md"]').waitFor();
    await page1.locator(`[data-epic-tokens="${total}"]`).first().waitFor();
  });

  await step('a doc named with backslashes opens at the path the server created', async () => {
    await page1.getByRole('button', { name: 'New doc' }).click();
    const form = page.getByRole('dialog', { name: 'New doc' });
    await form.getByRole('textbox', { name: 'Path' }).fill('notes\\plan');
    await form.getByRole('textbox', { name: 'Path' }).press('Enter');
    await page.waitForURL(/\/s\//);
    const file = path.join(await dir(), 'notes', 'plan.md');
    await page.locator('.cm-content[data-native-editor]').getByText('# plan').waitFor();
    // The editor names files with symlinks resolved.
    await waitForAsync(page, async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore
        .getState()
        .allSessions.some((s: { windows: { panes: { editor: { active: string | null } }[] }[] }) =>
          s.windows.some((w) => w.panes.some((p) => p.editor.active?.endsWith('/notes/plan.md'))),
        );
    });
    assert.equal(readFileSync(file, 'utf8'), '# plan\n');
    await go(page, '/agents/epics/1');
    await page1.waitFor();
  });

  await step('only the epic page’s New task presets the epic', async () => {
    // The header's comes first.
    await page.getByRole('button', { name: 'New task', exact: true }).first().click();
    let form = page.getByRole('dialog', { name: 'New task' });
    await form.waitFor();
    await form.getByRole('combobox', { name: 'Epic' }).getByText('None').waitFor();
    await page.keyboard.press('Escape');
    await form.waitFor({ state: 'hidden' });
    await page1.getByRole('tab', { name: /Tasks/ }).click();
    await page1.getByRole('button', { name: 'New task' }).click();
    form = page.getByRole('dialog', { name: 'New task' });
    await form.waitFor();
    await form.getByRole('combobox', { name: 'Epic' }).getByText('E1 Storage').waitFor();
    await page.keyboard.press('Escape');
    await form.waitFor({ state: 'hidden' });
  });

  await step('a task in the epic quotes the edited doc', async () => {
    await page1.getByRole('button', { name: 'New task' }).click();
    const form = page.getByRole('dialog', { name: 'New task' });
    await form.waitFor();
    await form.getByRole('combobox', { name: 'Epic' }).getByText('E1 Storage').waitFor();
    await form.getByRole('textbox', { name: 'Title' }).fill('Write the schema');
    await form.getByRole('textbox', { name: 'Repository' }).fill(repo);
    await form.getByRole('button', { name: 'Create task' }).click();
    await form.waitFor({ state: 'hidden' });
    const prompt = await poll(() => prompts().find((text) => text.includes('Write the schema')), {
      timeout: 60_000,
      message: 'the implementer never started',
    });
    assert(prompt.includes('This task is part of epic E1: Storage.'), prompt);
    assert(prompt.includes('<doc path="design.md">'), prompt);
    assert(prompt.includes(DECISION), prompt);
    const task = (await store<TaskView[]>(page, 'tasks')).find((t) => t.title === 'Write the schema')!;
    assert.equal(task.epic, 1);
    // The epic's row counts it, and its tasks show under it, not in the groups.
    await page.locator('[data-epic-row="1"] [data-epic-row-progress]').getByText('1 running').waitFor();
    await page1.locator(`[data-task-row="${task.id}"]`).click();
    await page.waitForURL(new RegExp(`/agents/tasks/${task.id}$`));
    await page.locator(`[data-epic-list] [data-task-row="${task.id}"]`).waitFor();
    assert.equal(await page.locator(`[data-task-group] [data-task-row="${task.id}"]`).count(), 0);
    // The row's toggle folds and unfolds it without opening the epic.
    const toggle = page.locator('[data-epic-toggle="1"]');
    await toggle.click();
    await page.locator(`[data-epic-list] [data-task-row="${task.id}"]`).waitFor({ state: 'detached' });
    await toggle.click();
    await page.locator(`[data-epic-list] [data-task-row="${task.id}"]`).waitFor();
    assert.match(page.url(), new RegExp(`/agents/tasks/${task.id}$`));
    // Its detail links its epic and the tokens its step launched with.
    const detail = page.locator(`[data-task-detail="${task.id}"]`);
    await detail.locator('[data-task-step-tokens]').waitFor();
    const launched = (await store<TaskView[]>(page, 'tasks')).find((t) => t.id === task.id)!;
    const quoted = launched.steps.find((s) => s.launched)!.quoted!;
    assert.equal(quoted.tokens, (await epic(page))!.tokens);
    await detail.locator('[data-task-epic-link]').click();
    await page.waitForURL(/\/agents\/epics\/1$/);
  });

  await step('a revert from history undoes an edit', async () => {
    await page1.getByRole('tab', { name: 'History' }).click();
    const edit = (await history()).find((c) => c.summary === 'Edit design.md')!;
    const row = page1.locator(`[data-epic-commit="${edit.id}"]`);
    await row.click();
    await page1.locator(`[data-epic-diff="${edit.id}"]`).getByText(DECISION).waitFor();
    await row.getByRole('button', { name: 'Revert' }).click();
    const confirm = page.getByRole('dialog', { name: /Revert/ });
    await confirm.getByRole('button', { name: 'Revert' }).click();
    await poll(async () => (await history())[0].summary === 'Revert "Edit design.md"', {
      message: 'no revert commit',
    });
    assert.equal(readFileSync(path.join(await dir(), 'design.md'), 'utf8'), '# design\n');
    await page1.locator('[data-epic-commit]').first().getByText('Revert "Edit design.md"').waitFor();
  });

  await step('closing with unfinished tasks is refused, and cancels them when asked', async () => {
    const actions = page1.locator('[data-epic-actions]');
    await actions.getByRole('button', { name: 'Close', exact: true }).click();
    let confirm = page.getByRole('dialog', { name: 'Close E1?' });
    await confirm.getByRole('button', { name: 'Close epic' }).click();
    await page1.locator('[data-epic-error]').getByText(/unfinished tasks/).waitFor();
    assert.equal((await epic(page))!.state, 'open');
    await actions.getByRole('button', { name: 'Close', exact: true }).click();
    confirm = page.getByRole('dialog', { name: 'Close E1?' });
    await confirm.getByRole('switch', { name: 'Cancel its unfinished tasks' }).click();
    await confirm.getByRole('button', { name: 'Close epic' }).click();
    await poll(async () => (await epic(page))!.state === 'closed', { message: 'never closed' });
    await page1.locator('[data-epic-progress]').getByText('1 canceled').waitFor();
    await actions.getByRole('button', { name: 'Reopen' }).waitFor();
  });

  await step('the timeline lists epics, closed ones behind a button', async () => {
    await go(page, '/agents/tasks');
    await page.getByRole('radio', { name: 'Timeline', exact: true }).click();
    const epics = page.locator('[data-timeline-epics]');
    await epics.getByRole('button', { name: 'Show closed epics (1)' }).click();
    await epics.locator('[data-epic-row="1"]').getByText('Storage').click();
    await page.waitForURL(/\/agents\/epics\/1$/);
    await page1.waitFor();
    await page.getByRole('button', { name: 'Timeline', exact: true }).click();
    await epics.waitFor();
    await page.getByRole('radio', { name: 'List', exact: true }).click();
  });

  await step('an epic route naming no epic says so', async () => {
    await go(page, '/agents/epics/99');
    await page.locator('[data-epic-missing]').getByText('No epic E99').waitFor();
    assert.equal(await page.locator('[data-epic-page]').count(), 0);
    await page.locator('[data-epic-missing]').getByRole('button', { name: 'All tasks' }).click();
    await page.waitForURL(/\/agents\/tasks$/);
  });

  assert.deepEqual(errors, []);
  console.log('PASS epics');
} finally {
  await browser.close();
}
