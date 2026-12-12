/** Run with `bun browser-test-stack.ts tasks-browser-test.ts`. */
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { Locator, Page } from 'playwright';
import { launchBrowser, poll, settled, waitForAsync, writeConfig } from './browser-test-utils';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
const agents = process.env.OODI_TEST_AGENTS;
assert(token, 'OODI_AUTH_TOKEN is required');
assert(agents, 'OODI_TEST_AGENTS is required (run through browser-test-stack.ts)');

// A repository with no remote, so the task opens no pull request.
const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'oodi-task-test-')));
const repo = path.join(parent, 'hello-repo');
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
writeFileSync(path.join(repo, 'README.md'), '# Hello\n');
git('add', '.');
git('commit', '-qm', 'Initial');
// The first reviewer waits, as if for the user's answer.
writeFileSync(path.join(agents, 'ask'), '');
// The second stops without reporting, so oodi reminds it to decide.
writeFileSync(path.join(agents, 'stall'), '');

type Task = {
  id: number;
  title: string;
  phase: string;
  attention: { reason: string } | null;
  /** Its workspace's. */
  worktree: string | null;
  steps: {
    reminded: boolean;
    usage: { requests: number; tool_calls: number } | null;
    waits: { reason: string; until: number | null }[];
  }[];
  usage: { tool_calls: number } | null;
};
/** Checks a dependency's row keeps its rule beside its status and within the rows' maximum width (40rem), or the viewport. */
async function dependencyRowFits(scope: Locator, id: number, viewport?: number) {
  const row = scope.locator(`[data-task-dependency="${id}"]`);
  const rows = scope.locator('[data-task-dependency-rows]');
  const status = await row.locator('[data-task-dependency-status]').boundingBox();
  const rule = (await row.getByRole('combobox', { name: `If #${id} is canceled` }).boundingBox())!;
  const box = (await rows.boundingBox())!;
  assert(status && rule && box, `#${id}'s row is laid out`);
  assert(box.width <= 641, `the rows are at most 40rem wide (${box.width})`);
  if (viewport) assert(box.x + box.width <= viewport, 'the rows fit the screen');
  assert(rule.x + rule.width <= box.x + box.width + 0.5, "the rule's selector stays in the row");
  assert(rule.x >= status.x, 'the rule follows the status');
  if (!viewport) {
    assert(Math.abs(rule.y + rule.height / 2 - (status.y + status.height / 2)) < 8, 'the rule is on the status line');
    assert(rule.x - (status.x + status.width) < 140, 'the rule sits next to the status');
  }
}

const tasks = (page: Page) =>
  page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const { tasks, workspaces } = useStore.getState();
    return tasks.map((task: { workspace: number | null }) => ({
      ...task,
      worktree: workspaces.find((w: { id: number }) => w.id === task.workspace)?.worktree ?? null,
    })) as Task[];
  });

/** Shows the Agents view, at the tab and task shown last, or goes back to the panes. */
const setOpen = async (page: Page, open: boolean) => {
  await page.evaluate(async (open) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const { panesPath } = await import('/src/lib/views.ts' as string);
    const state = useStore.getState();
    state.navigateFn(open ? '/agents' : panesPath(state.allSessions));
  }, open);
  await page.locator('[data-agents-view]').waitFor({ state: open ? 'visible' : 'detached', timeout: 5000 });
};

const until = async (check: () => boolean | Promise<boolean>, message: string | (() => string)) => {
  await poll(check, { timeout: 15_000 }).catch(() => assert.fail(typeof message === 'string' ? message : message()));
};

const waitForFile = (file: string, timeout = 60_000) =>
  poll(() => existsSync(file), { timeout, interval: 100, message: `${file} never appeared` });

const connect = async (pane: string, query: string, onMessage?: (event: MessageEvent) => void) => {
  const ws = new WebSocket(`${url.replace(/^http/, 'ws')}/ws/pane/${pane}?${query}`, {
    headers: { Authorization: `Bearer ${token}` },
  } as any);
  ws.binaryType = 'arraybuffer';
  if (onMessage) ws.onmessage = onMessage;
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = reject;
  });
  return ws;
};

/** Follows a pane's PTY size through a plain mirror. */
const watchSize = async (pane: string) => {
  let size = '';
  let ready = false;
  const history: string[] = [];
  const ws = await connect(pane, 'mirror=1', (event) => {
    if (typeof event.data !== 'string') return;
    const msg = JSON.parse(event.data);
    if (msg.type === 'ready') ready = true;
    if (msg.type === 'current_size' || (msg.type === 'size' && ready)) {
      size = `${msg.cols}x${msg.rows}`;
      history.push(size);
    }
  });
  return {
    size: () => size,
    history,
    ws,
    until: (expected: string, what: string) =>
      until(
        () => size === expected,
        () => `${what}: the pane is ${size}, not ${expected}`,
      ),
  };
};

/** The grid the task's terminal fits in its box, once it shows. */
const terminalGrid = (page: Page, pane: string) =>
  waitForAsync(
    page,
    async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const box = document.querySelector(`[data-task-terminal="${pane}"]`);
      if (!box || getComputedStyle(box).visibility !== 'visible') return null;
      for (const term of useStore.getState().terminals.values()) {
        if (!box.contains(term.element)) continue;
        const fit = term.proposeDimensions();
        return fit ? `${fit.cols}x${fit.rows}` : null;
      }
      return null;
    },
    pane,
  ) as Promise<string>;

/** The pane's output so far, as the server renders it. */
const paneOutput = async (pane: string) => {
  const output = await fetch(`${url}/api/panes/${pane}/output`, { headers: { Authorization: `Bearer ${token}` } });
  assert(output.ok);
  return output.text();
};

// Agents run in terminals here; chats are the default.
const configHome = process.env.OODI_TEST_CONFIG_HOME;
assert(configHome, 'OODI_TEST_CONFIG_HOME is required');
mkdirSync(path.join(configHome, 'oodi'), { recursive: true });
writeConfig('[tasks]\ninterface = "tui"\n');

const browser = await launchBrowser();
// Too narrow to split the task detail (see the split below).
const context = await browser.newContext({ viewport: { width: 1200, height: 900 } });
const page = await context.newPage();
const headers = { Authorization: `Bearer ${token}` };
// New task is at the header's end, where toasts show: dismiss them first.
const newTask = async () => {
  // One may show just after the last action (Draft saved); hovered, it stays.
  const dismissals = page.getByRole('button', { name: 'Dismiss notification' });
  await poll(
    async () => {
      for (const dismiss of await dismissals.all()) await dismiss.click({ timeout: 2_000 }).catch(() => {}); // It may be leaving.
      return (await dismissals.count()) === 0;
    },
    { interval: 100, message: 'notifications stayed' },
  );
  await page.getByRole('button', { name: 'New task' }).first().click();
};
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/s/0`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    if (useStore.getState().config?.task_interface !== 'tui') return false;
    return useStore.getState().allSessions.length > 0;
  });

  // prefix + T opens New task from the panes, before the Agents view first shows, and closing it gives the keys to the view.
  const newTaskForm = page.getByRole('dialog', { name: 'New task' });
  const closeToView = async (path: RegExp) => {
    await newTaskForm.getByRole('tab', { name: 'Task', selected: true }).waitFor();
    assert.match(page.url(), path);
    await page.keyboard.press('Escape');
    await newTaskForm.waitFor({ state: 'hidden' });
    await waitForAsync(page, () => !!document.activeElement?.closest('[data-agents-view]'));
  };
  await page.locator('[data-pane-terminal]').first().click();
  await page.keyboard.press('Control+a');
  await page.keyboard.press('Shift+T');
  await closeToView(/\/agents\/tasks$/);
  // The palette runs it too, over another page.
  await page.locator('a[data-agents-page="usage"]').click();
  await page.waitForURL(/\/agents\/usage$/);
  await page.keyboard.press('Control+a');
  await page.keyboard.press(':');
  await page.keyboard.type('New task');
  await page.keyboard.press('Enter');
  await closeToView(/\/agents\/usage$/);
  await page.locator('a[data-agents-page="tasks"]').click();

  await setOpen(page, false);

  // /agents opens the page shown last.
  await setOpen(page, true);
  await page.waitForURL(/\/agents\/tasks$/);
  assert.equal(await page.locator('[data-agents-page][aria-current="page"]').getAttribute('data-agents-page'), 'tasks');
  await page.getByRole('heading', { name: 'No tasks yet' }).waitFor();

  // A task with three review stages: the implementer fixes the first one's findings,
  // the second reviewer fixes its own, and the implementer does the third.
  await newTask();
  const form = page.getByRole('dialog', { name: 'New task' });
  await form.getByRole('textbox', { name: 'Title' }).fill('Say hello');
  await form.getByRole('textbox', { name: 'Description' }).fill('Add a hello.txt that greets the world.');
  await form.getByRole('textbox', { name: 'Repository' }).fill(repo);
  // Models come from each CLI, with the efforts each takes.
  const [implementerModel, reviewerModel] = [0, 1].map((i) => form.getByRole('combobox', { name: 'Model' }).nth(i));
  const implementerEffort = form.getByRole('combobox', { name: 'Effort' }).first();
  await implementerModel.getByText('Default (Fake Opus)').waitFor();
  await implementerModel.click();
  await page.getByRole('option', { name: /^Fake Haiku/ }).click();
  await implementerEffort.click();
  assert.deepEqual(await page.getByRole('option').allInnerTexts(), ['Default'], 'Fake Haiku takes no effort');
  // Escape closes the menu, not the form.
  await page.keyboard.press('Escape');
  await page.getByRole('option').first().waitFor({ state: 'hidden' });
  assert(await form.isVisible(), 'Escape on an open menu closed the form');
  await implementerModel.click();
  await page.getByRole('option', { name: /^Fake Opus/ }).click();
  await implementerEffort.click();
  await page.getByRole('option', { name: 'max', exact: true }).click();
  await reviewerModel.getByText('Default (Fake GPT)').waitFor();
  await reviewerModel.click();
  await page.getByRole('option', { name: /^Fake GPT Mini/ }).click();
  await form.getByRole('combobox', { name: 'Fixes' }).first().click();
  await page.getByRole('option', { name: 'Implementer fixes' }).click();
  await form.getByRole('button', { name: 'Add stage' }).click();
  await form.getByRole('combobox', { name: 'Fixes' }).nth(1).click();
  await page.getByRole('option', { name: 'Reviewer fixes' }).click();
  // The implementer reviews in its own session, with its model and effort, and fixes what it finds.
  await form.getByRole('button', { name: 'Add stage' }).click();
  await form.getByRole('combobox', { name: 'Stage 3 reviewer agent' }).click();
  await page.getByRole('option', { name: 'Implementer', exact: true }).click();
  for (const [name, index, value] of [
    ['Model', 3, 'Fake Opus'],
    ['Effort', 3, 'max'],
    ['Fixes', 2, 'Implementer fixes'],
  ] as const) {
    const field = form.getByRole('combobox', { name }).nth(index);
    await field.getByText(value).waitFor();
    assert(await field.isDisabled(), `${name} is the implementer's`);
  }
  // The implementer asks by default, and reviewers don't.
  const asks = form.getByRole('combobox', { name: "Implementer's questions" });
  await asks.getByText('Ask me').waitFor();
  await form.getByRole('combobox', { name: "Reviewers' questions" }).getByText("Don't ask me").waitFor();
  await asks.click();
  await page.getByRole('option', { name: 'Decide itself' }).click();
  // Escape closes a pinned info tip, not the dialog under it.
  const tip = page.getByRole('tooltip');
  await form.getByRole('button', { name: 'About review stages' }).click();
  await tip.getByText(/Stages run one at a time/).waitFor();
  await page.keyboard.press('Escape');
  await tip.waitFor({ state: 'hidden' });
  assert(await form.isVisible(), 'Escape on a pinned tip closed the form');
  // Agents use their auto modes by default; Bypass warns that they run unsandboxed.
  const approval = form.getByRole('combobox', { name: 'Approval mode' });
  await approval.getByText('Auto', { exact: true }).waitFor();
  const unsandboxed = form.getByText('Agents run without a sandbox');
  await approval.click();
  await page.getByRole('option', { name: 'Bypass', exact: true }).click();
  await unsandboxed.waitFor();
  await approval.click();
  await page.getByRole('option', { name: 'Accept edits', exact: true }).click();
  await unsandboxed.waitFor({ state: 'hidden' });
  await form.getByRole('button', { name: 'Create task' }).click();
  await form.waitFor({ state: 'hidden' });
  await page.locator('[data-task-row="1"]').waitFor();
  await page.locator('[data-task-detail="1"]').getByText('Accept edits', { exact: true }).waitFor();

  // The implementer is done once the first reviewer starts, which then waits.
  await waitForFile(path.join(agents, 'reviewer-pane'));
  const reviewer = readFileSync(path.join(agents, 'reviewer-pane'), 'utf8').trim();
  const detail = page.locator('[data-task-detail="1"]');
  await detail.getByText('Which greeting?').first().waitFor();
  // The waiting reviewer's terminal, under the actions, at the detail's full width.
  const panel = detail.locator(`[data-task-agent-panel="${reviewer}"]`);
  const agentBox = detail.locator(`[data-task-agent="${reviewer}"]`);
  await agentBox.getByText('Which greeting?').waitFor();
  const terminalBox = (await agentBox.boundingBox())!;
  const detailWidth = await detail.evaluate((el) => el.clientWidth);
  assert(Math.abs(terminalBox.width - detailWidth) < 1, 'the terminal takes the full width');
  const factsBox = (await detail.getByText('Repository', { exact: true }).boundingBox())!;
  assert(terminalBox.y < factsBox.y, 'the terminal is above the facts');
  // Its header names the agent, its role, and where it runs.
  assert.equal(await panel.locator('[data-task-agent-role]').innerText(), 'Reviewer');
  await panel.getByText(/^Codex · fake-gpt-mini/).waitFor();
  assert.match(await panel.locator('[data-task-agent-place]').innerText(), /^hello-repo › 1-hello › pane \d+$/);
  assert.equal(await detail.getByRole('button', { name: 'Go to pane' }).count(), 0, 'the header opens the pane');
  // The first viewer, it sizes the pane to its box.
  const pty = await watchSize(reviewer);
  const boxGrid = await terminalGrid(page, reviewer);
  await pty.until(boxGrid, 'the terminal sizes the pane');
  const fitButton = page.getByRole('button', { name: 'Fit to this screen' });
  assert.equal(await fitButton.count(), 0, 'nothing to fit');

  // The wheel reaches the terminal only once it has focus; until then it scrolls the details.
  await agentBox.locator('[data-pane-terminal]').evaluate((el) => {
    (window as any).__terminalWheels = 0;
    el.addEventListener('wheel', () => (window as any).__terminalWheels++, true);
  });
  const terminalWheels = () => page.evaluate(() => (window as any).__terminalWheels as number);
  await agentBox.hover();
  await page.mouse.wheel(0, 120);
  // The terminal's listener would have run before the details scrolled.
  await page.waitForFunction((el) => el!.scrollTop > 0, await detail.elementHandle(), { timeout: 5000 });
  assert.equal(await terminalWheels(), 0, 'an unfocused terminal took the wheel');
  await detail.evaluate((el) => (el.scrollTop = 0));

  // Typing goes to the agent's pane, which echoes it, and the view stays.
  await agentBox.locator('[data-pane-terminal]').click();
  await waitForAsync(page, (pane) => !!document.activeElement?.closest(`[data-task-agent="${pane}"]`), reviewer);
  const agentsUrl = page.url();
  await page.keyboard.type('typed-in-task');
  await page.mouse.wheel(0, -120);
  await until(async () => (await terminalWheels()) > 0, 'the focused terminal never took the wheel');
  await until(async () => (await paneOutput(reviewer)).includes('typed-in-task'), 'typing never reached the pane');
  // The prefix twice sends it there too, staying in the Agents view.
  await page.keyboard.press('Control+a');
  await page.keyboard.press('Control+a');
  await until(
    async () => (await paneOutput(reviewer)).includes('typed-in-task^A'),
    'the prefix never reached the pane',
  );
  assert.equal(page.url(), agentsUrl);
  // Ctrl+U clears the line, so the agent never reads it.
  await page.keyboard.press('Control+u');

  // Another viewer's claim leaves it a follower, which can fit the pane again.
  const other = await connect(reviewer, 'cols=100&rows=30');
  other.send(JSON.stringify({ type: 'claim' }));
  await pty.until('100x30', 'another viewer claims');
  await panel.getByRole('button', { name: 'Fit to this screen' }).click();
  await pty.until(boxGrid, 'Fit to this screen claims the size');
  await fitButton.waitFor({ state: 'detached' });
  // Focus stays on the terminal.
  await waitForAsync(page, (pane) => !!document.activeElement?.closest(`[data-task-agent="${pane}"]`), reviewer);
  // So does a key.
  other.send(JSON.stringify({ type: 'claim' }));
  await pty.until('100x30', 'another viewer claims again');
  await fitButton.waitFor();
  await page.keyboard.press('Shift');
  await pty.until(boxGrid, 'a key claims the size');
  await fitButton.waitFor({ state: 'detached' });
  other.close();

  // Its terminal has a smaller font than panes.
  const fontSizes = await page.evaluate(async (pane) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const { getTerminalFontSize } = await import('/src/state/configDefaults.ts' as string);
    const el = document.querySelector<HTMLElement>(`[data-task-agent="${pane}"] .btm-wterm`)!;
    return {
      pane: getTerminalFontSize(useStore.getState().config),
      task: parseFloat(el.style.getPropertyValue('--term-font-size')),
    };
  }, reviewer);
  assert.equal(
    fontSizes.task,
    Math.min(fontSizes.pane, Math.max(10, Math.round(fontSizes.pane * 0.8))),
    JSON.stringify(fontSizes),
  );

  // On a 13" laptop with the list shown, the agent sits beside the details, each half the width, at full
  // height, and only the details scroll.
  const paneSockets: string[] = [];
  page.on('websocket', (ws) => ws.url().includes(`/ws/pane/${reviewer}`) && paneSockets.push(ws.url()));
  await agentBox.locator('[data-pane-terminal]').evaluate((el) => ((el as any).__kept = true));
  const details = detail.locator('[data-task-details]');
  const isSplit = () => details.evaluate((el) => getComputedStyle(el).display !== 'contents');
  const nav = page.getByRole('navigation', { name: 'Navigation' });
  const sidebar = async (expand: boolean) => {
    const toggle = nav.getByRole('button', { name: expand ? 'Expand sidebar' : 'Collapse sidebar' });
    if (await toggle.count()) await toggle.click();
    await nav.getByRole('button', { name: expand ? 'Collapse sidebar' : 'Expand sidebar' }).waitFor();
  };
  await sidebar(true);
  // The nav lists recent tasks, without those that are gone.
  await page.evaluate(() => {
    const recent = [
      { kind: 'task', id: 999 },
      { kind: 'task', id: 1 },
    ];
    localStorage.setItem('oodi-recent-agents', JSON.stringify(recent));
    window.dispatchEvent(new Event('oodi-recent-agents'));
  });
  const recentTask = nav.locator('[data-recent-item="task-1"]');
  await recentTask.getByText('#1', { exact: true }).waitFor();
  assert.equal(await nav.locator('[data-recent-item="task-999"]').count(), 0, 'a gone task stays recent');
  await page.setViewportSize({ width: 1470, height: 900 });
  await until(isSplit, 'the details never split');
  assert(await page.locator('[data-task-list]').isVisible(), 'the list is shown');
  // As on a 13" laptop: the sidebar and list leave the detail about 830px.
  const detailColumn = await detail.evaluate((el) => el.parentElement!.clientWidth);
  assert(detailColumn > 800 && detailColumn < 870, `the detail column is ${detailColumn}px`);
  const [splitDetail, splitDetails, splitAgent] = [
    (await detail.boundingBox())!,
    (await details.boundingBox())!,
    (await agentBox.boundingBox())!,
  ];
  assert(splitAgent.x >= splitDetails.x + splitDetails.width, 'the agent is right of the details');
  assert(Math.abs(splitAgent.width - splitDetails.width) < 2, 'the agent and details are equal');
  assert(splitAgent.y + splitAgent.height > splitDetail.y + splitDetail.height - 2, 'the agent reaches the bottom');
  assert.equal(await detail.evaluate((el) => getComputedStyle(el).overflowY), 'hidden', 'only the details scroll');
  assert.equal(await details.evaluate((el) => getComputedStyle(el).overflowY), 'auto');
  // Nothing in the details overflows their column, even a title of one long word.
  const retitle = (title: string | null) =>
    page.evaluate(async (title) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const w = window as { __title?: string };
      useStore.setState((state: { tasks: Task[] }) => ({
        tasks: state.tasks.map((t) => {
          if (t.id !== 1) return t;
          w.__title ??= t.title;
          return { ...t, title: title ?? w.__title };
        }),
      }));
    }, title);
  await retitle(`Rename_${'x'.repeat(120)}`);
  await detail.getByText(/Rename_x+/).waitFor();
  const overflow = await details.evaluate((column) => {
    const right = column.getBoundingClientRect().right + 1;
    return [...column.querySelectorAll<HTMLElement>('*')]
      .filter((el) => el.getBoundingClientRect().right > right && el.getClientRects().length > 0)
      .map((el) => `${el.tagName}.${el.className}: ${el.textContent?.slice(0, 40)}`);
  });
  assert.deepEqual(overflow, [], 'the details overflow their column');
  assert(await details.evaluate((el) => el.scrollWidth <= el.clientWidth), 'the details scroll sideways');
  await retitle(null);
  const wideGrid = await terminalGrid(page, reviewer);
  await pty.until(wideGrid, 'the split terminal sizes the pane');
  // Unfocused, the wheel over it scrolls it, not the details.
  await detail.getByText('Repository', { exact: true }).click();
  await waitForAsync(page, (pane) => !document.activeElement?.closest(`[data-task-agent="${pane}"]`), reviewer);
  const wheelsBefore = await terminalWheels();
  await agentBox.hover();
  await page.mouse.wheel(0, 120);
  await until(async () => (await terminalWheels()) > wheelsBefore, 'the wheel never reached the split terminal');
  // Narrower, stacked again, with the same terminal and socket.
  await page.setViewportSize({ width: 1200, height: 900 });
  await sidebar(false);
  await until(async () => !(await isSplit()), 'the details never stacked again');
  await pty.until(boxGrid, 'the stacked terminal sizes the pane');
  assert(await agentBox.locator('[data-pane-terminal]').evaluate((el) => (el as any).__kept === true), 'remounted');
  assert.deepEqual(paneSockets, [], 'the terminal reconnected');

  // The description comes first, under the title.
  const description = (await detail.locator('[data-task-description]').boundingBox())!;
  const facts = (await detail.getByText('Repository', { exact: true }).boundingBox())!;
  assert(description.y < facts.y, 'the description is above the facts');
  const descriptionMore = detail.getByRole('button', { name: 'Show more', exact: true });
  assert.equal(await descriptionMore.count(), 0, 'a one-line description has nothing more to show');
  await detail.getByRole('button', { name: 'About steps' }).click();
  await tip.waitFor();
  await page.keyboard.press('Escape');
  await tip.waitFor({ state: 'hidden' });
  assert(await detail.isVisible(), 'Escape on a pinned tip closed the Agents view');
  await page.locator('[data-task-group="attention"] [data-task-row="1"]').waitFor();
  // On the rail, the count rides in the item's name.
  await page.locator('a[data-agents-page="needs-you"][aria-label="Needs you, 1"]').waitFor();
  // Needs you lists only the tasks waiting on the user, and keeps its nav item selected.
  const tasksUrl = page.url();
  await page.locator('a[data-agents-page="needs-you"]').click();
  await page.waitForURL(/\/agents\/needs-you$/);
  await page.locator('[data-task-group="attention"] [data-task-row="1"]').click();
  await page.waitForURL(/\/agents\/needs-you\/1$/);
  assert.deepEqual(
    await page.$$eval('[data-task-group]', (lists) => lists.map((list) => list.getAttribute('data-task-group'))),
    ['attention'],
  );
  assert.equal(await page.locator('a[data-agents-page="needs-you"]').getAttribute('aria-current'), 'page');
  // Tasks returns to what it showed.
  await page.locator('a[data-agents-page="tasks"]').click();
  await page.waitForURL(tasksUrl);

  // Open in Panes shows the reviewer in the task's window, in the repo's session.
  await panel.getByRole('button', { name: 'Open in Panes' }).click();
  await page.waitForURL((u) => u.pathname.startsWith('/s/hello-repo/w/'));
  const shown = await waitForAsync(
    page,
    async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const state = useStore.getState();
      if (location.pathname.startsWith('/agents')) return null;
      const session = state.allSessions.find((s: any) => s.name === 'hello-repo');
      const window = session?.windows[session.active_window];
      return window?.panes[window.active_pane]?.id === pane ? window.name : null;
    },
    reviewer,
  );
  assert.equal(shown, '1-hello', 'the window follows the branch the implementer named');

  // Its own terminal sizes the pane again, with nothing left to fit.
  const restored = async (what: string) => {
    const grids = await waitForAsync(
      page,
      async (pane) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        const term = useStore.getState().terminals.get(pane);
        const fit = term?.proposeDimensions();
        return fit && fit.cols === term.cols && fit.rows === term.rows ? `${fit.cols}x${fit.rows}` : null;
      },
      reviewer,
    );
    await pty.until(grids!, what);
    await fitButton.waitFor({ state: 'detached' });
    return grids!;
  };
  const splitGrid = await restored('Open in Panes restores the split');

  // A task's notification shows the task, closing what covers the view.
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    state.showToast('Task needs you', 'attention', { taskId: 1, persistent: true });
    state.setRecentWindowsOpen(true);
  });
  await page.locator('[data-recent-windows]').waitFor();
  // The task's own attention toast may still show too; this one is newest.
  await page.getByRole('button', { name: 'View task', exact: true }).last().click();
  await page.waitForURL(/\/agents\/tasks\/1$/);
  await page.locator('[data-recent-windows]').waitFor({ state: 'detached' });
  await page.locator('[data-task-detail="1"]').waitFor();
  assert.equal(
    await page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().recentWindowsOpen;
    }),
    false,
  );

  // With the pane's own terminal mounted, hidden, beside the Agents view, the task's
  // terminal is a follower until it claims.
  await terminalGrid(page, reviewer);
  await panel.getByRole('button', { name: 'Fit to this screen' }).waitFor();
  await settled(page);
  // absence: showing the terminal must not resize the pane.
  await page.waitForTimeout(500);
  assert.equal(pty.size(), splitGrid, 'showing the terminal leaves the size');
  await agentBox.locator('[data-pane-terminal]').click();
  await pty.until(boxGrid, 'a click claims the size');
  // Each has its own emulator; capture-pane and the key overlay find the pane's again once it goes.
  await panel.getByRole('button', { name: 'Open in Panes' }).click();
  await detail.waitFor({ state: 'hidden' });
  assert.equal(await restored('Open in Panes restores the split'), splitGrid);
  pty.ws.close();

  const cli = (args: string[], input?: string) =>
    spawnSync(path.join(import.meta.dir, '..', 'target', 'debug', 'oodi'), ['task', ...args], {
      cwd: parent,
      env: { ...process.env, OODI_API_URL: process.env.OODI_TEST_BACKEND_URL },
      encoding: 'utf8',
      input,
      timeout: 15_000,
    });

  // While the first review waits, a stage is added after the others, and one that hasn't started removed.
  type Stage = { reviewer: { cli: string } | null; fixer: string };
  const stagesOf = async () => ((await tasks(page)).find((t) => t.id === 1) as unknown as { stages: Stage[] }).stages;
  const stagesBefore = await stagesOf();
  await setOpen(page, true);
  assert.equal(await detail.getByRole('button', { name: 'Remove review 1' }).count(), 0, 'review 1 has started');
  await detail.getByRole('button', { name: 'Add review' }).click();
  const addForm = page.getByRole('dialog', { name: 'Add a review stage to task #1' });
  // Like the last stage: the implementer's own review.
  await addForm.getByRole('combobox', { name: 'Stage 4 reviewer agent' }).getByText('Implementer').waitFor();
  await addForm.getByRole('button', { name: 'Add stage' }).click();
  await addForm.waitFor({ state: 'hidden' });
  await detail.getByText('Review 4', { exact: true }).waitFor();
  await detail.getByRole('button', { name: 'Remove review 3' }).click();
  await detail.getByText('Review 4', { exact: true }).waitFor({ state: 'detached' });
  assert.deepEqual(await stagesOf(), stagesBefore, 'the added stage took the removed one’s place');
  // Also from the CLI, which counts stages from 1.
  const addedByCli = cli(['add-review', '1', 'agy,model=m,fixer=implementer', 'self']);
  assert.equal(addedByCli.status, 0, addedByCli.stderr);
  const added = (await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const stages = useStore.getState().tasks.find((t: { id: number }) => t.id === 1)?.stages;
    return stages?.length === 5 ? stages : null;
  })) as Stage[];
  assert.deepEqual(added.slice(3), [
    { reviewer: { cli: 'agy', model: 'm', effort: null }, fixer: 'implementer' },
    { reviewer: null, fixer: 'implementer' },
  ]);
  const started = cli(['remove-review', '1', '1']);
  assert.equal(started.status, 1);
  assert.match(started.stderr, /Review stage 1 has already started/);
  for (const stage of ['5', '4']) {
    const removed = cli(['remove-review', '1', stage]);
    assert.equal(removed.status, 0, removed.stderr);
  }
  assert.deepEqual(await stagesOf(), stagesBefore);
  await setOpen(page, false);
  await detail.waitFor({ state: 'hidden' });

  // Answered: the review goes on, its findings go to the implementer, then the second stage.
  rmSync(path.join(agents, 'ask'));
  await setOpen(page, true);
  await waitForAsync(
    page,
    async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().tasks[0]?.phase === 'ready';
    },
    undefined,
    90_000,
  );
  await detail.getByText('Done; no pull request').first().waitFor();
  // The terminal followed the steps to the implementer's pane.
  const implementerPane = ((await tasks(page))[0] as unknown as { implementer_pane: string }).implementer_pane;
  await detail.locator(`[data-task-agent="${implementerPane}"] [data-pane-terminal]`).waitFor();
  assert.equal(await detail.locator('[data-task-agent-role]').innerText(), 'Implementer');
  for (const step of ['Implement', 'Review 1', 'Fix review 1', 'Review 2', 'Review 3']) {
    await detail.getByText(step, { exact: true }).waitFor();
  }
  // Reports start collapsed to their summary's first line; findings show once expanded.
  const findings = detail.getByText('1. hello.txt:1 greets nobody; say hello to the world.');
  const review = detail.locator('[data-task-step="review"]').first();
  await review.getByText('Findings for the implementer.').waitFor();
  assert.equal(await findings.count(), 0, 'findings start collapsed');
  const showMore = review.getByRole('button', { name: 'Show more for Review 1', exact: true });
  assert.equal(await showMore.getAttribute('aria-expanded'), 'false');
  await showMore.press('Enter');
  await findings.waitFor();
  const showLess = review.getByRole('button', { name: 'Show less for Review 1', exact: true });
  assert.equal(await showLess.getAttribute('aria-expanded'), 'true');
  await showLess.click();
  await findings.waitFor({ state: 'detached' });
  await detail.getByText('Decided and noted it.').waitFor();
  // Every step taken shows how long it took.
  for (const time of await detail.locator('[data-task-step] [data-task-time]').allTextContents()) {
    assert.match(time, /^(\d+s|\d+m \d+s)$/);
  }
  assert.equal(await detail.locator('[data-task-step] [data-task-time]').count(), 5);
  // Without a pull request, it waits for the user, with nothing after its steps.
  await page.locator('[data-task-group="cleanup"] [data-task-row="1"]').waitFor();
  assert.equal(await detail.locator('[data-task-step="checks"], [data-task-step="merge"]').count(), 0);
  // Each step names the model its agent reported, which may differ from the one asked for.
  await detail
    .locator('[data-task-step="implement"]')
    .getByText('Claude Code · fake-opus-1 · max effort', { exact: true })
    .waitFor();
  await detail
    .locator('[data-task-step="review"]')
    .first()
    .getByText(/^Codex · fake-gpt-mini/)
    .waitFor();
  // Each step shows its time and its agents' usage from telemetry, and the task their sum.
  await detail
    .locator('[data-task-step="review"]')
    .first()
    .locator('[data-task-usage]')
    .getByText(/active · .*1K in \/ 0 out · \d+ tool calls?$/)
    .waitFor();
  await detail
    .locator('[data-task-step="implement"] [data-task-usage]')
    .getByText(/0 in \/ 0 out/)
    .waitFor();
  await detail
    .locator('[data-task-total-usage]')
    .getByText(/K in \/ 0 out · \d+ tool calls · .* active/)
    .waitFor();
  const usage = (await tasks(page))[0];
  assert(usage.steps.every((step) => step.usage && step.usage.requests >= 1 && step.usage.tool_calls >= 1));
  assert.equal(
    usage.usage?.tool_calls,
    usage.steps.reduce((sum, step) => sum + (step.usage?.tool_calls ?? 0), 0),
  );
  // The reviewer's question was a wait in its step, closed once answered.
  assert.deepEqual(
    usage.steps[1].waits.map((wait) => [wait.reason, wait.until !== null]),
    [['blocked', true]],
  );
  assert(usage.steps.every((step) => step.waits.every((wait) => wait.until !== null)));

  // The task's timeline: a segment per step, the reviewer's wait over its step, and a click goes to the step.
  const ownRow = detail.locator('[data-task-timeline="1"]');
  assert.equal(
    await ownRow.locator('[data-timeline-segment][data-timeline-step]:not([data-timeline-segment="waiting"])').count(),
    5,
  );
  const waitBar = ownRow.locator('[data-timeline-track] [data-timeline-segment="waiting"]');
  assert.equal(await waitBar.getAttribute('aria-label'), 'Waiting on you, Waiting for a decision');
  // Its tooltip describes it: when, and how long.
  const waitTip = await waitBar.evaluate(
    (el) => document.getElementById(el.getAttribute('aria-describedby') ?? '')?.textContent ?? '',
  );
  assert.match(waitTip, /^\d+s, from /);
  // The wait is the widest segment: the fake agents are quick.
  await ownRow.locator('[data-timeline-track] [data-timeline-segment="waiting"]').click();
  await waitForAsync(page, async () => document.activeElement?.getAttribute('data-task-step-index') === '1');
  // All tasks' timeline, filtered like the list; clicking a row opens its task.
  // Switching to it leaves the task shown.
  await page.getByRole('radio', { name: 'Timeline', exact: true }).click();
  await page.waitForURL(/\/agents\/tasks$/);
  const timelineRow = page.locator('[data-task-timeline-all] [data-timeline-track="1"]');
  await timelineRow.waitFor();
  // One day at a time, the latest. A run across local midnight splits the task's activity over two days.
  const timelineAll = page.locator('[data-task-timeline-all]');
  const oneDay = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const day = (t: number) => new Date(t * 1000).toDateString();
    const shown = (useStore.getState().tasks as { created_at: number; phase: string }[]).filter(
      (t) => t.phase !== 'draft',
    );
    return shown.every((t) => day(t.created_at) === day(Date.now() / 1000));
  });
  assert(await timelineAll.getByRole('button', { name: 'Next day', exact: true }).isDisabled());
  assert.equal(await timelineAll.getByRole('button', { name: 'Latest', exact: true }).count(), 0);
  if (oneDay) {
    assert.equal(await timelineRow.locator('[data-timeline-segment="waiting"]').count(), 1);
    assert.equal(await timelineRow.locator('[data-timeline-segment="implement"]').count(), 1);
    assert.equal(await timelineRow.locator('[data-timeline-segment="review"]').count(), 3);
    assert.equal(await timelineAll.locator('[data-timeline-day-label]').textContent(), 'Today');
    assert(await timelineAll.getByRole('button', { name: 'Previous day', exact: true }).isDisabled());
    assert.equal(await timelineAll.locator('[data-timeline-continues]').count(), 0);
  } else {
    assert(!(await timelineAll.getByRole('button', { name: 'Previous day', exact: true }).isDisabled()));
  }
  const filterTasks = page.getByRole('searchbox', { name: 'Filter tasks' });
  await filterTasks.fill('no such task');
  await page.getByText('No tasks match the filter.').waitFor();
  await timelineRow.waitFor({ state: 'detached' });
  await filterTasks.fill('#1');
  await page.locator('[data-timeline-row="1"]').getByRole('button', { name: /^#1 / }).click();
  await page.waitForURL(/\/agents\/tasks\/1$/);
  await detail.waitFor();
  await page.getByRole('button', { name: 'Timeline', exact: true }).click();
  await timelineRow.waitFor();
  await filterTasks.fill('');
  await page.getByRole('radio', { name: 'List', exact: true }).click();
  await page.locator('[data-task-row="1"]').waitFor();
  assert.equal((await tasks(page))[0].attention, null);
  assert.deepEqual(
    (await tasks(page))[0].steps.map((step) => step.reminded),
    [false, false, false, true, false],
    'only the reviewer that stopped was reminded',
  );
  assert.equal(await page.getByText(/without reporting|isn't running/).count(), 0, 'only the question needed the user');

  // The implementer couldn't create tasks through any of the server's entry points.
  for (const attempt of ['create-cli', 'create-curl', 'create-mcp', 'create-ws']) {
    assert.match(readFileSync(path.join(agents, attempt), 'utf8'), /belongs to task 1/);
  }
  assert.equal((await tasks(page)).length, 1);

  // Each step's work is on the branch: the agents' commits, and oodi's for what was left.
  const [task] = await tasks(page);
  assert(task.worktree);
  assert.deepEqual(git('log', '--format=%s', 'main..1-hello').split('\n'), [
    'Check the greeting',
    'Task 1: review 2',
    'Greet the world',
    'Add hello.txt',
  ]);
  assert.equal(readFileSync(path.join(task.worktree, 'hello.txt'), 'utf8'), 'Hello, world.\nReviewed.\nChecked.\n');

  // Each CLI got the flags of the task's approval mode, the chosen model and effort, and the prompt last.
  const calls = readdirSync(agents)
    .filter((file) => file.endsWith('.args'))
    .map((file) => readFileSync(path.join(agents, file), 'utf8').split('\n'));
  const claude = calls.filter((args) => args[0] === 'claude');
  const codex = calls.filter((args) => args[0] === 'codex');
  assert.equal(claude.length, 1, 'the implementer fixes the findings and reviews in its own session');
  assert.equal(codex.length, 2, 'a reviewer per stage, but for the implementer’s own');
  assert.deepEqual(claude[0].slice(1, 8), [
    '--permission-mode',
    'acceptEdits',
    '--model',
    'fake-opus',
    '--effort',
    'max',
    '--',
  ]);
  // Each is told what to do with questions, and reviewers what the implementer reported.
  assert.match(claude[0].join('\n'), /decide it yourself/);
  assert(codex.some((args) => /put them in your findings/.test(args.join('\n'))));
  for (const args of codex) assert.match(args.join('\n'), /<summary>\nAdds hello\.txt\.\n<\/summary>/);
  // As with `oodi codex`, telemetry's exporter comes first.
  assert.equal(codex[0][1], '-c');
  assert.match(codex[0][2], /^otel\.exporter=.*\/telemetry\/v1\/logs/);
  // The second stage copied the first's agent.
  for (const args of codex)
    assert.deepEqual(args.slice(3, 10), [
      '-a',
      'on-request',
      '-s',
      'workspace-write',
      '--model',
      'fake-gpt-mini',
      '--',
    ]);

  // Cleaning up removes the worktree and its window, keeping the branch.
  await detail.getByRole('button', { name: 'Clean up' }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove worktree' }).click();
  await page.locator('[data-task-group="finished"] [data-task-row="1"]').waitFor();
  assert.equal(await detail.locator('[data-task-agent]').count(), 0, 'a finished task shows no terminal');
  assert(!existsSync(task.worktree), 'the worktree is gone');
  assert.equal(git('branch', '--list', '1-hello'), '1-hello');
  const windows = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore
      .getState()
      .allSessions.flatMap((s: any) => s.windows.map((w: any) => w.name))
      .filter((name: string) => name === '1-hello');
  });
  assert.deepEqual(windows, []);

  // On a phone, the list and a task each take the full width; actions work there.
  const phone = await browser.newPage({ viewport: { width: 390, height: 844 } });
  await phone.goto(`${url}/s/0`);
  await phone.getByLabel('Access token').fill(token);
  await phone.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(phone, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    if (state.tasks.length === 0) return false;
    state.navigateFn('/agents/tasks');
    return true;
  });
  await phone.locator('[data-task-row="1"]').click();
  await phone.waitForURL(/\/agents\/tasks\/1$/);
  const phoneDetail = phone.locator('[data-task-detail="1"]');
  assert.equal(await phone.locator('[data-task-row="1"]').count(), 0, 'the list gives way to the task');
  assert((await phoneDetail.boundingBox())!.width > 300, 'the task takes the width');
  const longSummary = 'a'.repeat(200);
  await phone.evaluate(async (summary) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const [task] = useStore.getState().tasks;
    const [step, ...rest] = task.steps;
    useStore.setState({ tasks: [{ ...task, steps: [{ ...step, report: { ...step.report, summary } }, ...rest] }] });
  }, longSummary);
  const phoneStep = phoneDetail.locator('[data-task-step="implement"]');
  await phoneStep.getByRole('button', { name: 'Show more' }).click();
  const summary = phoneStep.getByText(longSummary, { exact: true });
  assert(await summary.evaluate((el) => el.scrollWidth <= el.clientWidth), 'the expanded summary fits the pane');
  await phoneDetail.getByRole('button', { name: 'Delete' }).click();
  await phone.getByRole('alertdialog').getByRole('button', { name: 'Delete' }).click();
  await phone.getByRole('heading', { name: 'No tasks yet' }).waitFor();
  await page.getByRole('heading', { name: 'No tasks yet' }).waitFor();

  const body = 'Description from stdin.\nIts second line.';
  const created = cli(['create', 'Try a missing repo', '--repo', './missing'], body);
  assert.equal(created.status, 0, created.stderr);
  const id = created.stdout.trim();
  assert.equal(id, '2');
  const shownTask = JSON.parse(cli(['show', id]).stdout);
  assert.equal(shownTask.repo, path.join(parent, 'missing'));
  assert.equal(shownTask.body, body);
  const timedOut = cli(['wait', id, '--state', 'finished', '--timeout', '0']);
  assert.equal(timedOut.status, 2, timedOut.stderr);
  assert.equal(JSON.parse(timedOut.stdout).timed_out, true);
  const canceled = cli(['cancel', id]);
  assert.equal(canceled.status, 0, canceled.stderr);
  const waited = cli(['wait', id, '--timeout', '0']);
  assert.equal(waited.status, 0, waited.stderr);
  assert.equal(JSON.parse(waited.stdout).task.phase, 'canceled');
  // Selecting a task is a step in history, which a reload keeps.
  await page.locator('[data-task-row="2"]').click();
  await page.waitForURL(/\/agents\/tasks\/2$/);
  // Needs you leaves out a canceled task, which Tasks lists.
  await page.locator('a[data-agents-page="needs-you"]').click();
  await page.waitForURL(/\/agents\/needs-you$/);
  await page.locator('[data-agents-title]').getByText('Needs you').waitFor();
  assert.equal(await page.locator('[data-task-row="2"]').count(), 0, 'Needs you lists a canceled task');
  await page.goBack();
  await page.waitForURL(/\/agents\/tasks\/2$/);
  await page.locator('a[data-agents-page="usage"]').click();
  await page.waitForURL(/\/agents\/usage$/);
  await page.goBack();
  await page.waitForURL(/\/agents\/tasks\/2$/);
  await page.locator('[data-task-detail="2"]').waitFor();
  await page.reload();
  await page.locator('[data-task-detail="2"]').waitFor({ timeout: 15_000 });
  assert.match(page.url(), /\/agents\/tasks\/2$/);
  // Needs you on a task that no longer needs you moves to Tasks, and on an unknown one to its list.
  await page.goto(`${url}/agents/needs-you/2`);
  await page.waitForURL(/\/agents\/tasks\/2$/, { timeout: 15_000 });
  await page.goto(`${url}/agents/needs-you/999`);
  await page.waitForURL(/\/agents\/needs-you$/, { timeout: 15_000 });
  await page.goto(`${url}/agents/tasks/2`);
  await page.locator('[data-task-detail="2"]').waitFor({ timeout: 15_000 });
  // A long description starts collapsed to its first line.
  const canceledDetail = page.locator('[data-task-detail="2"]');
  const longDescription = canceledDetail.locator('[data-task-description]');
  assert.equal(await longDescription.innerText(), 'Description from stdin.');
  const lineHeight = (await longDescription.boundingBox())!.height;
  const moreDescription = canceledDetail.getByRole('button', { name: 'Show more', exact: true });
  assert.equal(await moreDescription.getAttribute('aria-expanded'), 'false');
  await moreDescription.click();
  await until(async () => (await longDescription.innerText()) === body, 'the description did not expand');
  assert((await longDescription.boundingBox())!.height > lineHeight, 'the description expands');
  await canceledDetail.getByRole('button', { name: 'Show less', exact: true }).click();
  const collapsed = (what: string) =>
    until(async () => (await longDescription.innerText()) === 'Description from stdin.', what);
  await collapsed('the description did not collapse');

  // Planning first: the plan is reviewed, revised by the planner, and implemented in its session.
  const claudeCalls = () => readdirSync(agents).filter((file) => /^claude-.*\.args$/.test(file)).length;
  const claudeBefore = claudeCalls();
  const holdPlan = path.join(agents, 'hold-plan');
  writeFileSync(holdPlan, '');
  await newTask();
  await form.getByRole('textbox', { name: 'Title' }).fill('Plan hello');
  await form.getByRole('textbox', { name: 'Repository' }).fill(repo);
  assert.equal(await form.getByRole('combobox', { name: 'Planner agent' }).count(), 0, 'no planning by default');
  await form.getByRole('switch', { name: 'Plan first' }).click();
  await form.getByRole('switch', { name: 'Review the plan' }).click();
  await form.getByRole('combobox', { name: 'Revises' }).click();
  await page.getByRole('option', { name: 'Planner revises' }).click();
  await form.getByRole('combobox', { name: 'Implementer agent' }).click();
  await page.getByRole('option', { name: 'Planner', exact: true }).click();
  // The planner's session implements, with its model and effort.
  assert(
    await form.getByRole('combobox', { name: 'Model' }).nth(2).isDisabled(),
    "the implementer's model is the planner's",
  );
  const removeStage = form.getByRole('button', { name: /^Remove stage/ });
  while ((await removeStage.count()) > 0) await removeStage.first().click();
  await form.getByRole('button', { name: 'Create task' }).click();
  await form.waitFor({ state: 'hidden' });
  await page.locator('[data-task-row="3"]').click();
  const planned = page.locator('[data-task-detail="3"]');
  // The working status's motion, which needs animations on.
  const setAnimations = async (on: boolean) => {
    writeConfig(`animations = ${on}\n[tasks]\ninterface = "tui"\n`);
    await waitForAsync(
      page,
      async (on) => (await import('/src/state/store.tsx' as string)).useStore.getState().config?.animations === on,
      on,
    );
  };
  await setAnimations(true);
  const planStatus = planned.locator('.btm-task-shimmer').filter({ hasText: /^Plan: working$/ });
  const planRing = planned.locator('[data-task-stage="plan"] .astryx-step-indicator[data-progress="in-progress"]');
  await planStatus.waitFor();
  const animation = (locator: typeof planStatus) => locator.evaluate((el) => getComputedStyle(el).animationName);
  assert.equal(await animation(planStatus), 'btm-agent-shimmer');
  assert.equal(await animation(planRing), 'btm-task-ripple');
  await page.emulateMedia({ forcedColors: 'active' });
  assert.equal(await animation(planStatus), 'none', 'forced colors keep a solid status label');
  assert.notEqual(await planStatus.evaluate((el) => getComputedStyle(el).webkitTextFillColor), 'rgba(0, 0, 0, 0)');
  await page.emulateMedia({ forcedColors: 'none', reducedMotion: 'reduce' });
  assert.equal(await animation(planStatus), 'none');
  assert.equal(await animation(planRing), 'none');
  await page.emulateMedia({ forcedColors: null, reducedMotion: null });
  await setAnimations(false);
  rmSync(holdPlan);
  await waitForAsync(
    page,
    async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().tasks.find((t: { id: number }) => t.id === 3)?.phase === 'ready';
    },
    undefined,
    90_000,
  );
  const plannedTask = (await tasks(page)).find((t) => t.id === 3) as Task & { steps: { kind: string }[] };
  assert.deepEqual(
    plannedTask.steps.map((step) => step.kind),
    ['plan', 'plan_review', 'revise', 'implement'],
  );
  // Steps are grouped by stage, with the revised plan; the timeline's legend names roles too.
  for (const text of ['Planning', 'Implementation', 'Review plan', 'Revise plan']) {
    await planned.locator('[data-task-stage]').getByText(text, { exact: true }).waitFor();
  }
  await planned.locator('[data-task-step="plan_review"]').getByRole('button', { name: 'Show more' }).click();
  await planned.getByText('1. Greet the world, not nobody.', { exact: true }).waitFor();
  await planned.getByText('1. Add hello.txt greeting the world.', { exact: true }).waitFor();
  const plannerPanes = readFileSync(path.join(agents, 'planner-panes'), 'utf8').trim().split('\n');
  assert.equal(plannerPanes.length, 3);
  assert.equal(new Set(plannerPanes).size, 1, 'the planner revises and implements in its own pane');
  assert.equal(claudeCalls() - claudeBefore, 1, 'one claude session plans and implements');
  const planReviewer = readFileSync(path.join(agents, 'plan-reviewer-pane'), 'utf8').trim();
  const panes = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore
      .getState()
      .allSessions.flatMap((s: any) => s.windows.flatMap((w: any) => w.panes.map((p: any) => p.id)));
  });
  assert(!panes.includes(planReviewer), "the plan reviewer's pane closed");
  assert(panes.includes(plannerPanes[0]), "the planner's pane stays, as it implemented");
  // Planning commits nothing.
  assert.deepEqual(git('log', '--format=%s', 'main..3-planned').split('\n'), ['Add planned.txt']);

  // j/k and the arrows select tasks, in list order (ready 3, then canceled 2), with focus.
  const detailShown = (id: number) => page.locator(`[data-task-detail="${id}"]`).waitFor();
  await page.locator('[data-task-row="3"]').click();
  for (const [key, id] of [
    ['j', 2],
    ['j', 2],
    ['k', 3],
    ['ArrowDown', 2],
    ['ArrowUp', 3],
  ] as const) {
    await page.keyboard.press(key);
    await detailShown(id);
  }
  await page.keyboard.press('j');
  await detailShown(2);
  await waitForAsync(page, async () => !!document.activeElement?.closest('[data-task-row="2"]'));
  // Left expanded, the description collapses again once another task is shown.
  await moreDescription.click();
  await until(async () => (await longDescription.innerText()) === body, 'the description did not expand');
  // From the view's background too.
  await page.locator('[data-agents-view]').focus();
  await page.keyboard.press('k');
  await detailShown(3);
  // Focus moves into the list, so Tab reaches the tab's controls.
  await waitForAsync(page, async () => !!document.activeElement?.closest('[data-task-row="3"]'));
  // A control in the detail, which the next task's replaces, hands focus to the list.
  await page.locator('[data-task-detail="3"]').getByRole('button').first().focus();
  await page.keyboard.press('j');
  await detailShown(2);
  await collapsed('the description stayed expanded for another task');
  await waitForAsync(page, async () => !!document.activeElement?.closest('[data-task-row="2"]'));
  await page.keyboard.press('k');
  await detailShown(3);
  // In the task's terminal, they go to its agent.
  // The planner implemented in its pane, so its agent is the implementer now.
  await planned.locator('[data-task-agent-role]').getByText('Implementer', { exact: true }).waitFor();
  await planned.locator('[data-task-agent] [data-pane-terminal]').click();
  await waitForAsync(page, async () => !!document.activeElement?.closest('[data-task-agent]'));
  await page.keyboard.press('j');
  // Moving to another task would be synchronous.
  await settled(page);
  assert.match(page.url(), /\/agents\/tasks\/3$/);
  await page.locator('[data-task-row="3"]').click();

  // Profiles: saved with the CLI, applied and saved again in the form, deleted there.
  const savedProfile = cli(['profile', 'save', 'Quick', '--repo', repo, '--review=self', '--auto-merge']);
  assert.equal(savedProfile.status, 0, savedProfile.stderr);
  await newTask();
  // A task's own mode isn't the next one's: the form starts from [tasks] permissions.
  await approval.getByText('Auto', { exact: true }).waitFor();
  await form.getByRole('textbox', { name: 'Repository' }).fill('');
  const base = form.getByRole('textbox', { name: 'Base branch' });
  await base.fill('old-branch');
  await form.getByRole('combobox', { name: 'Profile' }).click();
  await page.getByRole('option', { name: /^Quick/ }).click();
  assert.equal(await form.getByRole('textbox', { name: 'Repository' }).inputValue(), repo);
  assert.equal(await base.inputValue(), '', "a profile's repository can use its default branch");
  await form.getByRole('combobox', { name: 'Merging' }).getByText('Merge once checks pass').waitFor();
  await form.getByRole('combobox', { name: 'Stage 1 reviewer agent' }).getByText('Implementer').waitFor();
  assert.equal(await form.getByRole('button', { name: /^Remove stage/ }).count(), 1);
  await form.getByRole('button', { name: 'Add stage' }).click();
  // With a title and repository, Ctrl+Enter in the profile's name saves only the profile.
  await form.getByRole('textbox', { name: 'Title' }).fill('Not a task');
  const tasksBefore = (await tasks(page)).length;
  await form.getByRole('button', { name: 'Save as profile' }).click();
  const naming = page.getByRole('dialog', { name: 'Save as profile' });
  const profileName = naming.getByRole('textbox', { name: 'Profile name' });
  assert.equal(await profileName.inputValue(), 'Quick', 'the applied profile is offered to replace');
  await naming.getByRole('button', { name: 'Replace' }).waitFor();
  await profileName.fill('Twice');
  await naming.getByRole('switch', { name: 'Include repository and base branch' }).click();
  await profileName.press('Control+Enter');
  await naming.waitFor({ state: 'hidden' });
  await settled(page);
  assert(await form.isVisible(), 'Ctrl+Enter in the profile closed the task form');
  assert.equal((await tasks(page)).length, tasksBefore, 'Ctrl+Enter in the profile created a task');
  const twice = JSON.parse(cli(['profile', 'show', 'Twice']).stdout);
  assert.equal(twice.repo, null);
  assert.equal(twice.merge, 'auto');
  assert.deepEqual(
    twice.stages.map((stage: Stage) => stage.reviewer),
    [null, null],
  );
  const fromProfile = cli(['create', 'Use Twice', 'Profile smoke test.', '--profile', 'Twice']);
  assert.equal(fromProfile.status, 0, fromProfile.stderr);
  const fromProfileId = fromProfile.stdout.trim();
  const profileTask = JSON.parse(cli(['show', fromProfileId]).stdout);
  assert.equal(profileTask.repo, parent, 'the CLI falls back to its current directory');
  assert.equal(profileTask.merge, 'auto');
  assert.equal(cli(['cancel', fromProfileId]).status, 0);
  await form.getByRole('button', { name: 'Delete profile Twice' }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().taskProfiles.length === 1;
  });
  assert.deepEqual(
    JSON.parse(cli(['profile', 'list']).stdout).map((p: { name: string }) => p.name),
    ['Quick'],
  );
  await form.getByRole('button', { name: 'Cancel' }).click();
  await form.waitFor({ state: 'hidden' });
  const mixed = cli(['create', 'Mixed', '--profile', 'Quick', '--review=codex']);
  assert.notEqual(mixed.status, 0, 'a profile replaces the settings flags');
  const missing = cli(['create', 'Missing', '--profile', 'Nope']);
  assert.notEqual(missing.status, 0);
  assert.match(missing.stderr, /No task profile/);

  // Drafts: saved and listed, but nothing runs until started; amended from the CLI and the form.
  const drafted = cli(['create', 'Draft hello', 'Draft body.', '--profile', ' Quick ', '--draft']);
  assert.equal(drafted.status, 0, drafted.stderr);
  const draftId = drafted.stdout.trim();
  const draftOf = () => JSON.parse(cli(['show', draftId]).stdout);
  assert.equal(draftOf().phase, 'draft');
  assert.equal(draftOf().request.profile, ' Quick ', 'a draft keeps the profile as given');
  const draftWait = cli(['wait', draftId, '--timeout', '60']);
  assert.equal(draftWait.status, 0, draftWait.stderr);
  assert.equal(JSON.parse(draftWait.stdout).task.state, 'draft', 'waiting on a draft returns at once');
  // Changed meanwhile: the draft takes the profile as it is.
  const resaved = cli(['profile', 'save', 'Quick', '--repo', repo, '--review=self']);
  assert.equal(resaved.status, 0, resaved.stderr);
  const draftRow = page.locator(`[data-task-row="${draftId}"]`);
  await page.locator('[data-task-group="draft"]').getByText('Draft', { exact: true }).first().waitFor();
  // A click selects the draft, like any task; its details open the form.
  const editDraft = async (id: number | string) => {
    await page.locator(`[data-task-row="${id}"]`).click();
    await page.locator(`[data-task-detail="${id}"]`).getByRole('button', { name: 'Edit draft' }).click();
  };
  await draftRow.click();
  const editButton = page.locator(`[data-task-detail="${draftId}"]`).getByRole('button', { name: 'Edit draft' });
  await editButton.waitFor();
  assert.equal(await page.getByRole('dialog').count(), 0, 'selecting a draft opens no dialog');
  await editButton.click();
  const draftForm = page.getByRole('dialog', { name: `Draft #${draftId}` });
  const draftTitle = draftForm.getByRole('textbox', { name: 'Title' });
  assert.equal(await draftTitle.inputValue(), 'Draft hello');
  await draftForm.getByRole('combobox', { name: 'Profile' }).getByText('Quick').waitFor();
  await draftForm.getByRole('combobox', { name: 'Merging' }).getByText('I merge the pull request').waitFor();
  await draftTitle.fill('Draft hello again');
  await draftForm.getByRole('combobox', { name: 'Approval mode' }).click();
  await page.getByRole('option', { name: 'Ask', exact: true }).click();
  await draftForm.getByRole('button', { name: 'Save draft' }).click();
  await draftForm.waitFor({ state: 'hidden' });
  assert.equal(draftOf().title, 'Draft hello again');
  assert.equal(draftOf().phase, 'draft');
  assert.equal(draftOf().request.profile, ' Quick ', 'unchanged settings stay the profile’s');
  assert.equal(draftOf().request.permissions, 'ask', 'a mode of its own keeps the profile');
  await page.locator(`[data-task-detail="${draftId}"]`).getByText('Ask', { exact: true }).waitFor();
  // The CLI replaces the request, keeping the repository it named.
  const edited = cli(['edit', draftId, 'Draft edited', 'Edited body.', '--profile', 'Quick']);
  assert.equal(edited.status, 0, edited.stderr);
  assert.equal(draftOf().title, 'Draft edited');
  assert.equal(draftOf().request.fallback_repo, parent);
  const notDraft = cli(['edit', '2', 'Not a draft']);
  assert.notEqual(notDraft.status, 0);
  assert.match(notDraft.stderr, /isn't a draft/);
  // Changed settings are saved with the draft instead.
  await editDraft(draftId);
  await draftTitle.waitFor();
  assert.equal(await draftTitle.inputValue(), 'Draft edited');
  await draftForm.getByRole('combobox', { name: 'Merging' }).click();
  await page.getByRole('option', { name: 'Merge once checks pass' }).click();
  await draftForm.getByRole('button', { name: 'Save draft' }).click();
  await draftForm.waitFor({ state: 'hidden' });
  assert.equal(draftOf().request.profile, undefined);
  assert.equal(draftOf().request.merge, 'auto');
  assert.equal(draftOf().request.repo, repo);

  // A new task saved as a draft, then deleted.
  await newTask();
  await form.getByRole('textbox', { name: 'Title' }).fill('Second draft');
  await form.getByRole('textbox', { name: 'Repository' }).fill('');
  await form.getByRole('combobox', { name: 'Profile' }).click();
  await page.getByRole('option', { name: /^Quick/ }).click();
  await form.getByRole('button', { name: 'Save as draft' }).click();
  await form.waitFor({ state: 'hidden' });
  const second = (await tasks(page)).find((t) => t.title === 'Second draft');
  assert(second, 'the draft is listed');
  assert.equal(second.phase, 'draft');
  const secondOf = () => JSON.parse(cli(['show', String(second.id)]).stdout);
  assert.equal(secondOf().request.profile, 'Quick');
  assert.equal(secondOf().request.repo, null, 'the draft inherits the profile repository');
  assert.equal(secondOf().request.base, null, 'the draft inherits the profile base branch');
  assert.equal(secondOf().request.fallback_repo, null);
  assert.equal(cli(['edit', String(second.id), 'Second draft', 'CLI edit', '--profile', 'Quick']).status, 0);
  assert.equal(secondOf().request.fallback_repo, null, 'edit keeps a missing fallback repository');
  assert.equal(cli(['profile', 'delete', 'Quick']).status, 0);
  await editDraft(second.id);
  const secondForm = page.getByRole('dialog', { name: `Draft #${second.id}` });
  await secondForm.getByText('Profile Quick was deleted.').waitFor();
  const secondTitle = secondForm.getByRole('textbox', { name: 'Title' });
  await secondTitle.fill('Unsaved draft title');
  await secondForm.getByRole('button', { name: 'Start', exact: true }).click();
  await secondForm
    .getByRole('group', { name: 'Content' })
    .getByText(/No task profile named/)
    .waitFor();
  assert.equal(secondOf().phase, 'draft');
  assert.equal(secondOf().title, 'Second draft', 'failed starts do not save edits');
  await secondForm.getByRole('button', { name: 'Delete', exact: true }).click();
  const confirmation = page.getByRole('alertdialog');
  await confirmation.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert.equal(await secondTitle.inputValue(), 'Unsaved draft title');
  await secondForm.getByRole('button', { name: 'Use current settings' }).click();
  await secondForm.getByRole('button', { name: 'Save draft' }).click();
  await secondForm.waitFor({ state: 'hidden' });
  assert.equal(secondOf().request.profile, undefined);
  assert.equal(secondOf().request.repo, repo);
  await editDraft(second.id);
  await secondForm.getByRole('button', { name: 'Delete', exact: true }).click();
  await confirmation.getByRole('button', { name: 'Delete', exact: true }).click();
  await page.locator(`[data-task-row="${second.id}"]`).waitFor({ state: 'detached' });

  // Started from the form, it keeps its number and runs; here its repository is missing.
  assert.equal(cli(['edit', draftId, 'Draft edited', '--repo', './missing-draft']).status, 0);
  await editDraft(draftId);
  await draftTitle.fill('Started from the form');
  await draftForm.getByRole('button', { name: 'Start', exact: true }).click();
  await draftForm.waitFor({ state: 'hidden' });
  const startedDraft = JSON.parse(cli(['wait', draftId, '--timeout', '30']).stdout).task;
  assert.equal(startedDraft.state, 'attention');
  assert.equal(startedDraft.title, 'Started from the form');
  assert.equal(startedDraft.repo, path.join(parent, 'missing-draft'));
  assert.equal(draftOf().request, null);
  await page.locator(`[data-task-detail="${draftId}"]`).getByRole('button', { name: 'Retry' }).waitFor();
  assert.equal(cli(['cancel', draftId]).status, 0);

  // Dependencies: a task started after a draft waits, blocked, and deleting the draft cancels it.
  const upstreamCreated = cli(['create', 'Upstream', 'First.', '--repo', './missing-upstream', '--draft']);
  assert.equal(upstreamCreated.status, 0, upstreamCreated.stderr);
  const upstream = Number(upstreamCreated.stdout.trim());
  await newTask();
  await form.getByRole('textbox', { name: 'Title' }).fill('Downstream');
  await form.getByRole('textbox', { name: 'Repository' }).fill(path.join(parent, 'missing-downstream'));
  await form.getByRole('button', { name: /^Wait for Add a task/ }).click();
  await page.getByRole('option', { name: `#${upstream} Upstream` }).click();
  const link = form.locator(`[data-task-dependency="${upstream}"]`);
  // A row: the upstream's status, then its cancel rule beside it, and its title linking to it.
  await link.locator('[data-task-dependency-status]').getByText('Draft', { exact: true }).waitFor();
  await link.getByText('If canceled:').waitFor();
  await form.locator('[data-task-dependencies-heading]').getByText('Wait for').waitFor();
  await link
    .getByRole('combobox', { name: `If #${upstream} is canceled` })
    .getByText('cancel this too')
    .waitFor();
  // The title opens the upstream in a new tab, keeping the form and what it holds.
  const formUrl = page.url();
  const [upstreamTab] = await Promise.all([
    page.context().waitForEvent('page'),
    link.getByRole('link', { name: `#${upstream} Upstream` }).click(),
  ]);
  await upstreamTab.waitForURL(new RegExp(`/agents/tasks/${upstream}$`));
  await upstreamTab.locator(`[data-task-detail="${upstream}"]`).waitFor();
  await upstreamTab.close();
  assert.equal(page.url(), formUrl, 'the form stays where it was');
  assert.equal(await form.getByRole('textbox', { name: 'Title' }).inputValue(), 'Downstream');
  await link.waitFor();
  await dependencyRowFits(form, upstream);
  await form.getByRole('button', { name: 'Create task' }).click();
  await form.waitFor({ state: 'hidden' });
  const downstream = (await tasks(page)).find((t) => t.title === 'Downstream')!.id;
  const downstreamOf = () => JSON.parse(cli(['show', String(downstream)]).stdout);
  assert.equal(downstreamOf().phase, 'blocked');
  assert.deepEqual(downstreamOf().dependencies, [{ task: upstream, on_cancel: 'cancel' }]);
  const blockedRow = page.locator(`[data-task-group="blocked"] [data-task-row="${downstream}"]`);
  await blockedRow.getByText(`Blocked by #${upstream} (#${upstream} not started)`).waitFor();
  await page.locator(`[data-task-row="${upstream}"]`).getByText(`Blocks #${downstream}`).waitFor();
  // On the day's timeline, waiting on the task it runs after, which its tooltip names.
  await page.getByRole('radio', { name: 'Timeline', exact: true }).click();
  const blockedTrack = page.locator(`[data-task-timeline-all] [data-timeline-track="${downstream}"]`);
  const blockedBar = blockedTrack.locator('[data-timeline-segment="blocked"]');
  await blockedBar.waitFor();
  assert.equal(await blockedTrack.locator('[data-timeline-segment="setup"]').count(), 0);
  assert.equal(await blockedBar.getAttribute('aria-label'), 'Waiting on tasks');
  await blockedBar.hover();
  await waitForAsync(
    page,
    async (id) => {
      const bar = document.querySelector(
        `[data-task-timeline-all] [data-timeline-track="${id}"] [data-timeline-segment="blocked"]`,
      );
      const tip = document.getElementById(bar?.getAttribute('aria-describedby') ?? '');
      return !!tip?.textContent?.includes('After #');
    },
    downstream,
  );
  const blockedTip = await blockedBar.evaluate(
    (el) => document.getElementById(el.getAttribute('aria-describedby') ?? '')?.textContent ?? '',
  );
  assert(blockedTip.includes(`After #${upstream}`), blockedTip);
  await page.mouse.move(0, 0);
  await page.getByRole('radio', { name: 'List', exact: true }).click();
  const blockedWait = JSON.parse(cli(['wait', String(downstream), '--state', 'blocked']).stdout);
  assert.equal(blockedWait.task.state, 'blocked');
  // The detail: a count while waiting, the same rows, linked titles, and the status of a live upstream.
  await blockedRow.click();
  const waitingDetail = page.locator(`[data-task-detail="${downstream}"]`);
  const deps = waitingDetail.locator(`[data-task-deps="${downstream}"]`);
  await deps.locator('[data-task-waiting-count]').getByText('· waiting for 1').waitFor();
  assert.equal(await deps.locator('[data-task-waiting]').count(), 0, 'no line repeats the rows');
  await dependencyRowFits(deps, upstream);
  const live = (await tasks(page)).find((t) => t.phase === 'ready' || t.phase === 'running')!;
  assert(live, 'a running or ready task to wait for');
  assert.equal(cli(['deps', String(downstream), String(upstream), String(live.id)]).status, 0);
  const liveGroup = await page
    .locator(`[data-task-row="${live.id}"]`)
    .evaluate((el) => el.closest('[data-task-group]')!.getAttribute('data-task-group')!);
  const liveLabel = {
    running: 'Running',
    checks: 'Running checks',
    merging: 'Merging',
    ready: 'Ready to merge',
    cleanup: 'Ready to clean up',
    attention: 'Needs you',
  }[liveGroup];
  assert(liveLabel, `an unexpected group ${liveGroup}`);
  const liveRow = deps.locator(`[data-task-dependency="${live.id}"]`);
  await liveRow.locator('[data-task-dependency-status]').getByText(liveLabel, { exact: true }).waitFor();
  await deps.locator('[data-task-waiting-count]').getByText('· waiting for 2').waitFor();
  await dependencyRowFits(deps, live.id);
  // Narrow, the second line may wrap, but stays in the row.
  await phone.evaluate(async (route) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn(route);
  }, `/agents/tasks/${downstream}`);
  const phoneDeps = phone.locator(`[data-task-deps="${downstream}"]`);
  await phoneDeps.locator(`[data-task-dependency="${live.id}"]`).waitFor();
  for (const id of [upstream, live.id]) await dependencyRowFits(phoneDeps, id, 390);
  // The title goes to the task.
  await liveRow.getByRole('link', { name: new RegExp(`^#${live.id} `) }).click();
  await page.waitForURL(new RegExp(`/agents/tasks/${live.id}$`));
  await page
    .locator(`[data-task-detail="${live.id}"] [data-task-blocks]`)
    .getByRole('link', { name: `#${downstream}` })
    .click();
  await page.waitForURL(new RegExp(`/agents/tasks/${downstream}$`));
  assert.equal(cli(['deps', String(downstream), String(upstream)]).status, 0);
  await deps.locator(`[data-task-dependency="${live.id}"]`).waitFor({ state: 'detached' });
  // Cycles are refused, naming them; rules change while blocked.
  const cycle = cli(['deps', String(upstream), String(downstream)]);
  assert.notEqual(cycle.status, 0);
  assert.match(cycle.stderr, new RegExp(`#${upstream} → #${downstream} → #${upstream}`));
  assert.equal(cli(['deps', String(downstream), `${upstream}:unblock`]).status, 0);
  assert.equal(downstreamOf().dependencies[0].on_cancel, 'unblock');
  assert.equal(cli(['deps', String(downstream), String(upstream)]).status, 0);
  // Back to a draft, and started again.
  await blockedRow.click();
  const blockedDetail = page.locator(`[data-task-detail="${downstream}"]`);
  await blockedDetail.getByRole('button', { name: 'Back to draft' }).click();
  await page.locator(`[data-task-group="draft"] [data-task-row="${downstream}"]`).waitFor();
  assert.equal(cli(['start', String(downstream)]).status, 0);
  await blockedRow.waitFor();
  // Deleting the draft it waits for cancels it, after a confirmation naming it.
  await editDraft(upstream);
  const upstreamForm = page.getByRole('dialog', { name: `Draft #${upstream}` });
  await upstreamForm.getByRole('button', { name: 'Delete', exact: true }).click();
  await confirmation.getByText(`#${downstream} is canceled too, as it waits for it.`).waitFor();
  await confirmation.getByRole('button', { name: 'Delete', exact: true }).click();
  const canceledRow = page.locator(`[data-task-group="finished"] [data-task-row="${downstream}"]`);
  await canceledRow.getByText(`Canceled because #${upstream} was deleted`).waitFor();
  assert.equal(downstreamOf().phase, 'canceled');
  // Duplicated as it ran, without the link that canceled it.
  await canceledRow.click();
  await page.locator(`[data-task-detail="${downstream}"]`).getByRole('button', { name: 'Duplicate' }).click();
  await until(
    async () => (await tasks(page)).filter((t) => t.title === 'Downstream').length === 2,
    'the duplicate never appeared',
  );
  const copy = (await tasks(page)).find((t) => t.title === 'Downstream' && t.phase === 'draft')!;
  const copyOf = JSON.parse(cli(['show', String(copy.id)]).stdout);
  assert.deepEqual(copyOf.dependencies, []);
  assert.equal(copyOf.request.repo, path.join(parent, 'missing-downstream'));
  assert.equal(copyOf.request.permissions, downstreamOf().permissions, 'settings are spelled out');
  const duplicated = cli(['duplicate', String(downstream)]);
  assert.equal(duplicated.status, 0, duplicated.stderr);
  assert.match(duplicated.stdout.trim(), /^\d+$/);
  for (const id of [copy.id, Number(duplicated.stdout.trim()), downstream]) {
    assert.equal(cli(['delete', String(id)]).status, 0);
  }

  // The list renders finished tasks 20 at a time, more as it scrolls or on Show more.
  const holdCreated = cli(['create', 'Hold', 'Held.', '--repo', './missing-hold', '--draft']);
  assert.equal(holdCreated.status, 0, holdCreated.stderr);
  const hold = holdCreated.stdout.trim();
  const manyIds: number[] = [];
  for (let i = 0; i < 45; i++) {
    const made = cli(['create', `Finished ${i}`, 'Done.', '--repo', './missing-many', '--after', hold]);
    assert.equal(made.status, 0, made.stderr);
    manyIds.push(Number(made.stdout.trim()));
  }
  assert.equal(cli(['delete', hold]).status, 0);
  await until(
    async () => (await tasks(page)).filter((t) => manyIds.includes(t.id) && t.phase === 'canceled').length === 45,
    'the held tasks were never canceled',
  );
  const finishedTotal = (await tasks(page)).filter((t) => t.phase === 'done' || t.phase === 'canceled').length;
  // Reopened, the view starts at 20 again.
  await setOpen(page, false);
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn('/agents/tasks');
  });
  const finishedGroup = page.locator('[data-task-group="finished"]');
  const finishedRows = finishedGroup.locator('[data-task-row]');
  await finishedRows.first().waitFor();
  assert.equal(await finishedRows.count(), 20);
  assert.equal(await page.locator('[data-task-group-count="finished"]').innerText(), String(finishedTotal));
  const showMoreFinished = page.getByRole('button', { name: `Show more (${finishedTotal - 20} hidden)` });
  await showMoreFinished.waitFor();
  await page.locator('[data-task-list]').evaluate((el) => (el.scrollTop = el.scrollHeight));
  await until(async () => (await finishedRows.count()) >= 40, 'scrolling never rendered more finished tasks');
  assert((await finishedRows.count()) < finishedTotal, 'scrolling rendered every finished task');
  const openTasks = async (route: string) => {
    await setOpen(page, false);
    await page.evaluate(async (route) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().navigateFn(route);
    }, route);
    await finishedRows.first().waitFor();
  };
  // Down from the last rendered finished task renders the next batch and moves into it.
  const finishedIds = (await tasks(page))
    .filter((t) => t.phase === 'done' || t.phase === 'canceled')
    .map((t) => t.id)
    .sort((a, b) => b - a);
  await openTasks(`/agents/tasks/${finishedIds[19]}`);
  assert.equal(await finishedRows.count(), 20);
  await page.locator('[data-agents-view]').focus();
  await page.keyboard.press('j');
  await until(async () => (await finishedRows.count()) >= 40, 'Down never rendered more finished tasks');
  await waitForAsync(page, async (id) => !!document.activeElement?.closest(`[data-task-row="${id}"]`), finishedIds[20]);
  // A task opened from the timeline leaves the list's limit alone.
  await openTasks('/agents/tasks');
  await page.getByRole('radio', { name: 'Timeline', exact: true }).click();
  await page.locator(`[data-timeline-row="${manyIds[0]}"]`).getByRole('button', { name: /^#/ }).click();
  await page.waitForURL(new RegExp(`/agents/tasks/${manyIds[0]}$`));
  await page.getByRole('button', { name: 'Timeline', exact: true }).click();
  await page.getByRole('radio', { name: 'List', exact: true }).click();
  await finishedRows.first().waitFor();
  assert.equal(await finishedRows.count(), 20, 'the timeline selection grew the list');
  // A selected task past the limit is rendered.
  await openTasks(`/agents/tasks/${manyIds[0]}`);
  await finishedGroup.locator(`[data-task-row="${manyIds[0]}"]`).waitFor();
  for (const id of manyIds) assert.equal(cli(['delete', String(id)]).status, 0);

  // A reviewer that may be asking something: dismissed until it works again, from any tab.
  writeFileSync(path.join(agents, 'stall'), '');
  const stallCreated = cli(
    ['create', 'Stall', '--repo', repo, '--interface', 'tui', '--review', 'claude', '--reviewer-questions', 'ask'],
    'Hi.',
  );
  assert.equal(stallCreated.status, 0, stallCreated.stderr);
  const stallId = stallCreated.stdout.trim();
  const stallTask = () => JSON.parse(cli(['show', stallId]).stdout) as Task & { steps: { dismissed: boolean }[] };
  await openTasks(`/agents/tasks/${stallId}`);
  const stallDetail = page.locator(`[data-task-detail="${stallId}"]`);
  const dismiss = stallDetail.getByRole('button', { name: 'Dismiss', exact: true });
  await dismiss.waitFor({ timeout: 60_000 });
  assert.equal(stallTask().attention?.reason, 'question');
  await dismiss.click();
  await dismiss.waitFor({ state: 'detached' });
  await stallDetail.getByRole('button', { name: 'Remind to report', exact: true }).waitFor({ state: 'detached' });
  const dismissed = stallTask();
  assert.equal(dismissed.attention, null);
  assert(dismissed.steps.at(-1)!.dismissed);
  assert(dismissed.steps.every((step) => step.waits.every((wait) => wait.until !== null)));
  assert.match(cli(['dismiss', stallId]).stderr, /Nothing to dismiss/);
  // Reminded, it works again and reports.
  assert.equal(cli(['nudge', stallId]).status, 0);
  await until(() => stallTask().phase === 'ready', 'the reminded reviewer never reported');

  // Agents as chats: the self review is a prompt to the implementer's chat, with the task's approval mode.
  const chatCreated = cli(
    ['create', 'Chat task', '--repo', repo, '--interface', 'chat', '--review', 'self', '--permissions', 'accept-edits'],
    'Hi.',
  );
  assert.equal(chatCreated.status, 0, chatCreated.stderr);
  const chatTaskId = chatCreated.stdout.trim();
  type ChatStep = { kind: string; pane_id: string | null; chat: { id: string; agent: string } | null };
  const showChatTask = () =>
    JSON.parse(cli(['show', chatTaskId]).stdout) as {
      phase: string;
      interface: string;
      permissions: string;
      steps: ChatStep[];
    };
  await poll(() => showChatTask().phase === 'ready', { timeout: 60_000, interval: 250 }).catch(() =>
    assert.fail(`the chat task never got ready: ${JSON.stringify(showChatTask())}`),
  );
  const chatTask = showChatTask();
  assert.equal(chatTask.interface, 'chat');
  assert.equal(chatTask.permissions, 'accept-edits');
  assert.deepEqual(
    chatTask.steps.map((step) => step.kind),
    ['implement', 'self_review'],
  );
  const [implemented, reviewed] = chatTask.steps;
  assert(implemented.chat && implemented.chat.agent === 'claude', JSON.stringify(implemented));
  assert.equal(reviewed.pane_id, implemented.pane_id);
  assert.equal(reviewed.chat?.id, implemented.chat.id);
  const chatLog = readFileSync(path.join(agents, 'chat-claude.log'), 'utf8')
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line) as { args?: string[]; prompt?: string });
  const chatStart = chatLog.findLastIndex((entry) => entry.args);
  const chatArgs = chatLog[chatStart].args!;
  assert.equal(chatArgs[chatArgs.indexOf('--permission-mode') + 1], 'acceptEdits', chatArgs.join(' '));
  const chatPrompts = chatLog.slice(chatStart).flatMap((entry) => (entry.prompt ? [entry.prompt] : []));
  assert(chatPrompts[0].includes('You are the implementer'), chatPrompts[0]);
  assert(
    chatPrompts.some((prompt) => prompt.includes('As its implementer, review the work')),
    chatPrompts.join('\n'),
  );
  const transcript = (await (await page.request.get(`${url}/api/panes/${implemented.pane_id}/chat`)).json()) as {
    events: { type: string; text?: string }[];
  };
  assert(transcript.events.some((event) => event.type === 'assistant_message'));
  // Its details show the chat, whose terminal the tab can show instead.
  await page.evaluate(async (id) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn(`/agents/tasks/${id}`);
  }, chatTaskId);
  const chatAgent = page.locator(`[data-task-detail="${chatTaskId}"] [data-task-agent="${implemented.pane_id}"]`);
  await chatAgent.locator(`[data-chat-pane="${implemented.pane_id}"]`).waitFor();
  assert.equal(await chatAgent.locator('[data-pane-terminal]').count(), 0);
  // Stacked, the wheel over the chat scrolls the details until it has focus.
  const chatDetail = page.locator(`[data-task-detail="${chatTaskId}"]`);
  const chatPane = chatAgent.locator(`[data-chat-pane="${implemented.pane_id}"]`);
  await chatPane.evaluate((el) => {
    (window as any).__chatWheels = 0;
    el.addEventListener('wheel', () => (window as any).__chatWheels++, true);
  });
  const chatWheels = () => page.evaluate(() => (window as any).__chatWheels as number);
  await chatDetail.evaluate((el) => (el.scrollTop = 0));
  await chatAgent.hover();
  await page.mouse.wheel(0, 120);
  await until(
    () => chatDetail.evaluate((el) => el.scrollTop > 0),
    'the wheel over the chat never scrolled the details',
  );
  assert.equal(await chatWheels(), 0, 'an unfocused chat took the wheel');
  await chatAgent.hover();
  await page.mouse.down();
  await page.mouse.up();
  await page.mouse.wheel(0, 120);
  await until(async () => (await chatWheels()) > 0, 'the focused chat never took the wheel');
  await chatAgent.getByRole('button', { name: 'Show the terminal' }).click();
  await chatAgent.locator('[data-pane-terminal]').waitFor();
  const chatPanel = page.locator(`[data-task-agent-panel="${implemented.pane_id}"]`);
  assert.equal(await chatPanel.locator('[data-task-agent-role]').innerText(), 'Implementer');
  await chatPanel.getByRole('button', { name: 'Show the chat' }).click();
  await chatAgent.locator(`[data-chat-pane="${implemented.pane_id}"]`).waitFor();

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
console.log('Task browser tests passed.');
process.exit(0);
