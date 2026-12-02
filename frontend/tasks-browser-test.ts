/** Run with `bun browser-test-stack.ts tasks-browser-test.ts`. */
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { chromium, type Page } from 'playwright';
import { waitForAsync } from './browser-test-utils';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const token = process.env.BTMUX_AUTH_TOKEN;
const agents = process.env.BTMUX_TEST_AGENTS;
assert(token, 'BTMUX_AUTH_TOKEN is required');
assert(agents, 'BTMUX_TEST_AGENTS is required (run through browser-test-stack.ts)');

// A repository with no remote, so the task opens no pull request.
const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'btmux-task-test-')));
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
// The second stops without reporting, so btmux reminds it to decide.
writeFileSync(path.join(agents, 'stall'), '');

type Task = { id: number; phase: string; attention: { reason: string } | null; worktree: string | null; steps: { reminded: boolean }[] };
const tasks = (page: Page) =>
  page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().tasks as Task[];
  });

const setOpen = (page: Page, open: boolean) =>
  page.evaluate(async (open) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().setAgentGridOpen(open);
  }, open);

const waitForFile = async (file: string, timeout = 60_000) => {
  const deadline = Date.now() + timeout;
  while (!existsSync(file)) {
    assert(Date.now() < deadline, `${file} never appeared`);
    await Bun.sleep(100);
  }
};

const connect = async (pane: string, query: string) => {
  const ws = new WebSocket(`${url.replace(/^http/, 'ws')}/ws/pane/${pane}?${query}`, {
    headers: { Authorization: `Bearer ${token}` },
  } as any);
  ws.binaryType = 'arraybuffer';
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
  const ws = await connect(pane, 'mirror=1');
  ws.onmessage = (event) => {
    if (typeof event.data !== 'string') return;
    const msg = JSON.parse(event.data);
    if (msg.type === 'ready') ready = true;
    if (msg.type === 'current_size' || (msg.type === 'size' && ready)) {
      size = `${msg.cols}x${msg.rows}`;
      history.push(size);
    }
  };
  return {
    size: () => size,
    history,
    ws,
    until: async (expected: string, what: string) => {
      const deadline = Date.now() + 15_000;
      while (size !== expected) {
        assert(Date.now() < deadline, `${what}: the pane is ${size}, not ${expected}`);
        await Bun.sleep(50);
      }
    },
  };
};

/** The grid the preview's box should give its pane. */
const previewGrid = (page: Page, pane: string) =>
  page.evaluate((pane) => {
    const box = document.querySelector<HTMLElement>(`[data-task-preview="${pane}"]`)!;
    const style = getComputedStyle(box.querySelector('.btm-wterm')!);
    const width = parseFloat(style.getPropertyValue('--term-cell-width'));
    const height = parseFloat(style.getPropertyValue('--term-row-height'));
    const scale = Math.min(1, box.clientWidth / (80 * width), box.clientHeight / (24 * height));
    const cols = Math.min(500, Math.max(80, Math.floor(box.clientWidth / (width * scale))));
    const rows = Math.min(200, Math.max(24, Math.floor(box.clientHeight / (height * scale))));
    return `${cols}x${rows}`;
  }, pane);

/** The preview's replay is shown, after which it claims the size 300 ms later. */
const previewShown = (page: Page, pane: string) =>
  waitForAsync(
    page,
    (pane) => {
      const term = document.querySelector(`[data-task-preview="${pane}"] .btm-wterm`);
      return !!term && getComputedStyle(term.parentElement!).visibility === 'visible';
    },
    pane,
  );

const browser = await chromium.launch({ headless: true, channel: process.env.BTMUX_TEST_BROWSER });
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
await context.addInitScript(() => {
  const sockets: WebSocket[] = [];
  (window as any).__sockets = sockets;
  (window as any).WebSocket = new Proxy(window.WebSocket, {
    construct(target, args) {
      const socket: WebSocket = new (target as any)(...args);
      sockets.push(socket);
      return socket;
    },
  });
});
const page = await context.newPage();
/** The page's open preview sockets, closing them if asked. */
const previewSockets = (close = false) =>
  page.evaluate((close) => {
    const open = ((window as any).__sockets as WebSocket[]).filter(
      (s) => s.url.includes('preview=1') && s.readyState === WebSocket.OPEN,
    );
    if (close) for (const socket of open) socket.close();
    return open.length;
  }, close);
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/s/0`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().allSessions.length > 0;
  });

  await setOpen(page, true);
  await page.getByRole('tab', { name: 'Tasks' }).click();
  await page.getByRole('heading', { name: 'No tasks yet' }).waitFor();

  // A task with three review stages: the implementer fixes the first one's findings,
  // the second reviewer fixes its own, and the implementer does the third.
  await page.getByRole('button', { name: 'New task' }).first().click();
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
  await form.getByRole('button', { name: 'Create task' }).click();
  await form.waitFor({ state: 'hidden' });
  await page.locator('[data-task-row="1"]').waitFor();

  // The implementer is done once the first reviewer starts, which then waits.
  await waitForFile(path.join(agents, 'reviewer-pane'));
  const reviewer = readFileSync(path.join(agents, 'reviewer-pane'), 'utf8').trim();
  const detail = page.locator('[data-task-detail="1"]');
  await detail.getByText('Which greeting?').first().waitFor();
  // A live preview of the waiting reviewer's pane.
  const preview = detail.locator(`[data-task-preview="${reviewer}"]`);
  await preview.getByText('Which greeting?').waitFor();
  // Beside the details, at half the width.
  const [detailBox, previewBox] = [(await detail.boundingBox())!, (await preview.boundingBox())!];
  assert(previewBox.x > detailBox.x + detailBox.width / 3, 'the preview is beside the details');
  assert(previewBox.width < detailBox.width * 0.6, 'the preview takes about half the width');
  // The pane takes the grid of the preview's box, whose shape is fixed.
  assert(Math.abs(previewBox.width / previewBox.height - 1.6) < 0.02, 'the box is 16:10');
  const pty = await watchSize(reviewer);
  await pty.until(await previewGrid(page, reviewer), 'the preview sizes the pane');
  const resized = (await preview.boundingBox())!;
  assert.deepEqual([resized.width, resized.height], [previewBox.width, previewBox.height]);
  // A box resize is followed.
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.waitForTimeout(300);
  const wideGrid = await previewGrid(page, reviewer);
  assert.notEqual(wideGrid, pty.history.at(-2));
  await pty.until(wideGrid, 'the preview follows its box');
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.waitForTimeout(300);
  await pty.until(await previewGrid(page, reviewer), 'the preview follows its box back');

  // A preview socket never writes to the PTY, whose terminal would echo it.
  const typist = await connect(reviewer, 'mirror=1&preview=1');
  const replies: any[] = [];
  const ponged = new Promise<void>((resolve) => {
    typist.onmessage = (event) => {
      if (typeof event.data !== 'string') return;
      replies.push(JSON.parse(event.data));
      if (replies.at(-1).type === 'pong') resolve();
    };
  });
  typist.send(JSON.stringify({ type: 'watch_input', on: true }));
  typist.send(new TextEncoder().encode('typed-in-preview'));
  typist.send(JSON.stringify({ type: 'ping' }));
  await ponged;
  await page.waitForTimeout(300);
  const output = await fetch(`${url}/api/panes/${reviewer}/output`, { headers: { Authorization: `Bearer ${token}` } });
  assert(output.ok);
  const outputText = await output.text();
  assert.match(outputText, /Which greeting/);
  assert.doesNotMatch(outputText, /typed-in-preview/);
  // Unclaimed, it hears nothing of input or ownership either.
  assert(!replies.some((msg) => msg.type === 'input_mode' || msg.type === 'owner'));
  typist.close();

  // The description comes first, under the title.
  const description = (await detail.locator('[data-task-description]').boundingBox())!;
  const facts = (await detail.getByText('Repository', { exact: true }).boundingBox())!;
  assert(description.y < facts.y, 'the description is above the facts');
  await detail.getByRole('button', { name: 'About steps' }).click();
  await tip.waitFor();
  await page.keyboard.press('Escape');
  await tip.waitFor({ state: 'hidden' });
  assert(await detail.isVisible(), 'Escape on a pinned tip closed agent view');
  await page.locator('[data-task-group="attention"] [data-task-row="1"]').waitFor();
  await page.getByRole('tab', { name: /Tasks/ }).getByText('1').waitFor();

  // A click on the preview, like Go to pane, shows the reviewer in the task's window, in the repo's session.
  await detail.locator(`[data-task-preview="${reviewer}"]`).click();
  await page.waitForURL((u) => u.pathname.startsWith('/s/hello-repo/w/'));
  const shown = await waitForAsync(page, async (pane) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    if (state.agentGridOpen) return null;
    const session = state.allSessions.find((s: any) => s.name === 'hello-repo');
    const window = session?.windows[session.active_window];
    return window?.panes[window.active_pane]?.id === pane ? window.name : null;
  }, reviewer);
  assert.equal(shown, '1-hello', 'the window follows the branch the implementer named');

  // Its own terminal sizes the pane again, with nothing left to fit.
  const fitButton = page.getByRole('button', { name: 'Fit to this screen' });
  const restored = async (what: string) => {
    const grids = await waitForAsync(page, async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const term = useStore.getState().terminals.get(pane);
      const fit = term?.proposeDimensions();
      return fit && fit.cols === term.cols && fit.rows === term.rows ? `${fit.cols}x${fit.rows}` : null;
    }, reviewer);
    await pty.until(grids!, what);
    await fitButton.waitFor({ state: 'detached' });
    return grids!;
  };
  const splitGrid = await restored('a click on the preview restores the split');

  // Now with the pane's own terminal mounted under agent view.
  await setOpen(page, true);
  await previewShown(page, reviewer);
  const boxGrid = await previewGrid(page, reviewer);
  assert.notEqual(boxGrid, splitGrid);
  await pty.until(boxGrid, 'the preview takes the size from the split');
  await detail.getByRole('button', { name: 'Go to pane' }).click();
  await detail.waitFor({ state: 'hidden' });
  assert.equal(await restored('Go to pane restores the split'), splitGrid);

  // A dropped connection that owned the size takes it back; another tab of agent view gives it up.
  await setOpen(page, true);
  await pty.until(boxGrid, 'the preview takes the size again');
  let before = pty.history.length;
  assert.equal(await previewSockets(true), 1);
  const deadline = Date.now() + 15_000;
  while (pty.history.slice(before).join() !== [splitGrid, boxGrid].join()) {
    assert(Date.now() < deadline, `after a reconnect the sizes were ${pty.history.slice(before)}`);
    await Bun.sleep(50);
  }
  await page.getByRole('tab', { name: 'Usage' }).click();
  await pty.until(splitGrid, 'another tab of agent view restores the split');
  await page.getByRole('tab', { name: /Tasks/ }).click();
  await pty.until(boxGrid, 'the preview takes the size back in its tab');

  // Another viewer's claim wins, through box resizes and a reconnect.
  const other = await connect(reviewer, 'cols=100&rows=30');
  other.send(JSON.stringify({ type: 'claim' }));
  await pty.until('100x30', 'another viewer claims');
  before = pty.history.length;
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.waitForTimeout(700);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.waitForTimeout(700);
  // The preview scales the other viewer's grid into its box.
  await waitForAsync(page, (pane) => {
    const box = document.querySelector<HTMLElement>(`[data-task-preview="${pane}"]`)!;
    const scaler = box.querySelector('.btm-wterm')!.parentElement!.getBoundingClientRect();
    const outer = box.getBoundingClientRect();
    return scaler.width <= outer.width + 1 && scaler.height <= outer.height + 1;
  }, reviewer);
  assert.equal(await previewSockets(true), 1);
  while ((await previewSockets()) === 0) await page.waitForTimeout(50);
  await previewShown(page, reviewer);
  await page.waitForTimeout(700);
  assert.deepEqual(pty.history.slice(before), [], "the preview doesn't take the size back");
  other.close();
  await pty.until(splitGrid, 'the split gets the size, as the preview owned none');
  await setOpen(page, false);
  await detail.waitFor({ state: 'hidden' });

  // A preview opened without focus stays passive.
  before = pty.history.length;
  await page.evaluate(() => {
    document.hasFocus = () => false;
  });
  await setOpen(page, true);
  await previewShown(page, reviewer);
  await page.waitForTimeout(700);
  await page.evaluate(() => {
    delete (document as any).hasFocus;
  });
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.waitForTimeout(700);
  await page.setViewportSize({ width: 1440, height: 900 });
  // The split itself follows the window, so compare with it once settled.
  assert.equal(await restored('a preview without focus leaves the split its size'), splitGrid);
  const passive = pty.history.slice(before);
  assert(!passive.includes(boxGrid) && !passive.includes(wideGrid), `an unfocused preview claimed: ${passive}`);
  await setOpen(page, false);
  await detail.waitFor({ state: 'hidden' });
  pty.ws.close();

  // Answered: the review goes on, its findings go to the implementer, then the second stage.
  rmSync(path.join(agents, 'ask'));
  await setOpen(page, true);
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().tasks[0]?.phase === 'ready';
  }, undefined, 90_000);
  await detail.getByText('Done; no pull request').first().waitFor();
  for (const step of ['Implement', 'Review 1', 'Fix review 1', 'Review 2', 'Review 3']) {
    await detail.getByText(step, { exact: true }).waitFor();
  }
  await detail.getByText('1. hello.txt:1 greets nobody; say hello to the world.').waitFor();
  await detail.getByText('Decided and noted it.').waitFor();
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

  // Each step's work is on the branch: the agents' commits, and btmux's for what was left.
  const [task] = await tasks(page);
  assert(task.worktree);
  assert.deepEqual(git('log', '--format=%s', 'main..1-hello').split('\n'), [
    'Check the greeting',
    'Task 1: review 2',
    'Greet the world',
    'Add hello.txt',
  ]);
  assert.equal(readFileSync(path.join(task.worktree, 'hello.txt'), 'utf8'), 'Hello, world.\nReviewed.\nChecked.\n');

  // Each CLI got its default permission flags, the chosen model and effort, and the prompt last.
  const calls = readdirSync(agents)
    .filter((file) => file.endsWith('.args'))
    .map((file) => readFileSync(path.join(agents, file), 'utf8').split('\n'));
  const claude = calls.filter((args) => args[0] === 'claude');
  const codex = calls.filter((args) => args[0] === 'codex');
  assert.equal(claude.length, 1, 'the implementer fixes the findings and reviews in its own session');
  assert.equal(codex.length, 2, 'a reviewer per stage, but for the implementer’s own');
  assert.deepEqual(claude[0].slice(1, 8), ['--permission-mode', 'auto', '--model', 'fake-opus', '--effort', 'max', '--']);
  // Each is told what to do with questions, and reviewers what the implementer reported.
  assert.match(claude[0].join('\n'), /decide it yourself/);
  assert(codex.some((args) => /put them in your findings/.test(args.join('\n'))));
  for (const args of codex) assert.match(args.join('\n'), /<summary>\nAdds hello\.txt\.\n<\/summary>/);
  // As with `btmux codex`, telemetry's exporter comes first.
  assert.equal(codex[0][1], '-c');
  assert.match(codex[0][2], /^otel\.exporter=.*\/telemetry\/v1\/logs/);
  // The second stage copied the first's agent.
  for (const args of codex) assert.deepEqual(args.slice(3, 7), ['--approve-for-me', '--model', 'fake-gpt-mini', '--']);

  // Cleaning up removes the worktree and its window, keeping the branch.
  await detail.getByRole('button', { name: 'Clean up' }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove worktree' }).click();
  await page.locator('[data-task-group="finished"] [data-task-row="1"]').waitFor();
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
    state.setAgentGridOpen(true);
    return true;
  });
  await phone.getByRole('tab', { name: /Tasks/ }).click();
  await phone.locator('[data-task-row="1"]').click();
  const phoneDetail = phone.locator('[data-task-detail="1"]');
  assert.equal(await phone.locator('[data-task-row="1"]').count(), 0, 'the list gives way to the task');
  assert((await phoneDetail.boundingBox())!.width > 300, 'the task takes the width');
  await phoneDetail.getByRole('button', { name: 'Delete' }).click();
  await phone.getByRole('alertdialog').getByRole('button', { name: 'Delete' }).click();
  await phone.getByRole('heading', { name: 'No tasks yet' }).waitFor();
  await page.getByRole('heading', { name: 'No tasks yet' }).waitFor();

  const cli = (args: string[], input?: string) =>
    spawnSync(path.join(import.meta.dir, '..', 'target', 'debug', 'btmux'), ['task', ...args], {
      cwd: parent,
      env: { ...process.env, BTMUX_API_URL: process.env.BTMUX_TEST_BACKEND_URL },
      encoding: 'utf8',
      input,
      timeout: 15_000,
    });
  const created = cli(['create', 'Try a missing repo', '--repo', './missing'], 'Description from stdin.');
  assert.equal(created.status, 0, created.stderr);
  const id = created.stdout.trim();
  assert.equal(id, '2');
  const shownTask = JSON.parse(cli(['show', id]).stdout);
  assert.equal(shownTask.repo, path.join(parent, 'missing'));
  assert.equal(shownTask.body, 'Description from stdin.');
  const timedOut = cli(['wait', id, '--state', 'finished', '--timeout', '0']);
  assert.equal(timedOut.status, 2, timedOut.stderr);
  assert.equal(JSON.parse(timedOut.stdout).timed_out, true);
  const canceled = cli(['cancel', id]);
  assert.equal(canceled.status, 0, canceled.stderr);
  const settled = cli(['wait', id, '--timeout', '0']);
  assert.equal(settled.status, 0, settled.stderr);
  assert.equal(JSON.parse(settled.stdout).task.phase, 'canceled');

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
console.log('Task browser tests passed.');
process.exit(0);
