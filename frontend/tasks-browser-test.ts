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

type Task = {
  id: number;
  title: string;
  phase: string;
  attention: { reason: string } | null;
  worktree: string | null;
  steps: {
    reminded: boolean;
    usage: { requests: number; tool_calls: number } | null;
    waits: { reason: string; until: number | null }[];
  }[];
  usage: { tool_calls: number } | null;
};
const tasks = (page: Page) =>
  page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().tasks as Task[];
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
  const deadline = Date.now() + 15_000;
  while (!(await check())) {
    if (Date.now() >= deadline) assert.fail(typeof message === 'string' ? message : message());
    await Bun.sleep(50);
  }
};

const waitForFile = async (file: string, timeout = 60_000) => {
  const deadline = Date.now() + timeout;
  while (!existsSync(file)) {
    assert(Date.now() < deadline, `${file} never appeared`);
    await Bun.sleep(100);
  }
};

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

/** The grid the preview's box should give its pane. */
const previewGrid = (page: Page, pane: string) =>
  page.evaluate((pane) => {
    const preview = document.querySelector<HTMLElement>(`[data-task-preview="${pane}"]`)!;
    // The mirror fills the gutter's inset area, not the whole box.
    const box = preview.firstElementChild as HTMLElement;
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
  const previews: { socket: WebSocket; ready: boolean; owner: boolean }[] = [];
  (window as any).__previews = previews;
  (window as any).WebSocket = new Proxy(window.WebSocket, {
    construct(target, args) {
      const socket: WebSocket = new (target as any)(...args);
      if (new URL(socket.url).searchParams.get('preview') === '1') {
        const preview = { socket, ready: false, owner: false };
        previews.push(preview);
        socket.addEventListener('message', ({ data }) => {
          if (typeof data !== 'string') return;
          const msg = JSON.parse(data);
          if (msg.type === 'ready') preview.ready = true;
          if (msg.type === 'owner') preview.owner = msg.owner;
        });
      }
      return socket;
    },
  });
});
const page = await context.newPage();
const headers = { Authorization: `Bearer ${token}` };
/** The page's replayed preview sockets, closing them if asked. */
const previewSockets = (options: { close?: boolean; owner?: boolean } = {}) =>
  page.evaluate(({ close, owner }) => {
    const previews = (window as any).__previews as { socket: WebSocket; ready: boolean; owner: boolean }[];
    const matches = previews.filter(
      (p) => p.ready && p.socket.readyState === WebSocket.OPEN && (owner === undefined || p.owner === owner),
    );
    if (close) for (const { socket } of matches) socket.close();
    return matches.length;
  }, options);
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const sessions = await (await fetch(`${url}/api/sessions`, { headers })).json();
  const initial = await (await fetch(`${url}/api/sessions/${sessions[0].id}`, { headers })).json();
  const firstPane = initial.windows[0].panes[0].id;
  let firstSize = '';
  const firstPreview = await connect(firstPane, 'mirror=1&preview=1&cols=120&rows=40', (event) => {
    if (typeof event.data !== 'string') return;
    const msg = JSON.parse(event.data);
    if (msg.type === 'current_size') firstSize = `${msg.cols}x${msg.rows}`;
  });
  await until(() => firstSize !== '', 'the preview did not report the initial size');
  firstPreview.close();
  assert.equal(firstSize, '80x24', 'an unclaimed preview spawns the pane at its default size');

  await page.goto(`${url}/s/0`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().allSessions.length > 0;
  });

  // Tasks is the Agents view's first tab, and /agents opens it.
  await setOpen(page, true);
  await page.waitForURL(/\/agents\/tasks$/);
  assert.equal(await page.locator('[data-agents-view] [data-tab-strip] [aria-current="true"]').innerText(), 'Tasks');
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
  // Sized to the area inside the gutter, the terminal fills it without clipping, clear of the box's edge.
  await waitForAsync(
    page,
    (pane) => {
      const box = document.querySelector<HTMLElement>(`[data-task-preview="${pane}"]`)!;
      const area = (box.firstElementChild as HTMLElement).getBoundingClientRect();
      const outer = box.getBoundingClientRect();
      const shown = box.querySelector('.btm-wterm')!.getBoundingClientRect();
      return (
        Math.abs(area.left - outer.left - 12) < 0.5 &&
        Math.abs(area.top - outer.top - 12) < 0.5 &&
        shown.left === area.left &&
        shown.top === area.top &&
        shown.width <= area.width + 1 &&
        shown.height <= area.height + 1 &&
        (Math.abs(shown.width - area.width) < 1 || Math.abs(shown.height - area.height) < 1)
      );
    },
    reviewer,
  );
  const resized = (await preview.boundingBox())!;
  assert.deepEqual([resized.width, resized.height], [previewBox.width, previewBox.height]);
  // A new cell measurement changes the grid even when the box stays put.
  const originalGrid = await previewGrid(page, reviewer);
  const terminal = preview.locator('.btm-wterm');
  const [originalFontSize, originalCellWidth] = await terminal.evaluate((el) => {
    const style = el.style;
    const size = style.getPropertyValue('--term-font-size');
    const cellWidth = parseFloat(getComputedStyle(el).getPropertyValue('--term-cell-width'));
    style.setProperty('--term-font-size', `${parseFloat(size) * 1.5}px`);
    return [size, cellWidth] as const;
  });
  await waitForAsync(
    page,
    ({ pane, cellWidth }) => {
      const box = document.querySelector<HTMLElement>(`[data-task-preview="${pane}"]`)!;
      return (
        parseFloat(getComputedStyle(box.querySelector('.btm-wterm')!).getPropertyValue('--term-cell-width')) > cellWidth
      );
    },
    { pane: reviewer, cellWidth: originalCellWidth },
  );
  const newFontGrid = await previewGrid(page, reviewer);
  assert.notEqual(newFontGrid, originalGrid);
  await pty.until(newFontGrid, 'the preview follows font measurements');
  await terminal.evaluate((el, size) => el.style.setProperty('--term-font-size', size), originalFontSize);
  await pty.until(originalGrid, 'the preview follows font measurements back');

  // A box resize is followed.
  const setPreviewMaxHeight = (height: string) =>
    preview.evaluate((el, height) => (el.style.maxHeight = height), height);
  await setPreviewMaxHeight('150px');
  const shortGrid = await previewGrid(page, reviewer);
  assert.notEqual(shortGrid, originalGrid);
  await pty.until(shortGrid, 'the preview follows its box');
  await setPreviewMaxHeight('');
  await pty.until(originalGrid, 'the preview follows its box back');

  // A preview socket never writes to the PTY, whose terminal would echo it.
  const replies: string[] = [];
  const typist = await connect(reviewer, 'mirror=1&preview=1', (event) => {
    if (typeof event.data !== 'string') return;
    const msg = JSON.parse(event.data);
    if (msg.type !== 'owner' || msg.owner) replies.push(msg.type);
  });
  const [cols, rows] = pty.size().split('x').map(Number);
  typist.send(JSON.stringify({ type: 'resize', cols, rows }));
  typist.send(JSON.stringify({ type: 'claim' }));
  await until(() => replies.includes('owner'), 'the input test preview never owned the size');
  typist.send(JSON.stringify({ type: 'watch_input', on: true }));
  typist.send(new TextEncoder().encode('typed-in-preview'));
  typist.send(JSON.stringify({ type: 'ping' }));
  await until(() => replies.includes('pong'), 'the input test preview did not pong');
  await page.waitForTimeout(300);
  const output = await fetch(`${url}/api/panes/${reviewer}/output`, { headers });
  assert(output.ok);
  const outputText = await output.text();
  assert.match(outputText, /Which greeting/);
  assert.doesNotMatch(outputText, /typed-in-preview/);
  assert(!replies.includes('input_mode'));
  typist.close();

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
  await page.locator('[data-tab-strip]').getByRole('link', { name: /Tasks/ }).getByText('1').waitFor();

  // A click on the preview, like Go to pane, shows the reviewer in the task's window, in the repo's session.
  await detail.locator(`[data-task-preview="${reviewer}"]`).click();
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
  const fitButton = page.getByRole('button', { name: 'Fit to this screen' });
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
  const splitGrid = await restored('a click on the preview restores the split');

  // A task's notification shows the task, closing what covers the view.
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    state.showToast('Task needs you', 'attention', { taskId: 1, persistent: true });
    state.setOverviewOpen(true);
  });
  await page.locator('[data-overview]').waitFor();
  // The task's own attention toast may still show too; this one is newest.
  await page.getByRole('button', { name: 'View task', exact: true }).last().click();
  await page.waitForURL(/\/agents\/tasks\/1$/);
  await page.locator('[data-overview]').waitFor({ state: 'detached' });
  await page.locator('[data-task-detail="1"]').waitFor();
  assert.equal(
    await page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().overviewOpen;
    }),
    false,
  );
  await setOpen(page, false);

  // Now with the pane's own terminal mounted, hidden, beside the Agents view.
  await setOpen(page, true);
  await previewShown(page, reviewer);
  const boxGrid = await previewGrid(page, reviewer);
  assert.notEqual(boxGrid, splitGrid);
  await pty.until(boxGrid, 'the preview takes the size from the split');
  await detail.getByRole('button', { name: 'Go to pane' }).click();
  await detail.waitFor({ state: 'hidden' });
  assert.equal(await restored('Go to pane restores the split'), splitGrid);

  // A dropped connection that owned the size takes it back; another tab of the Agents view gives it up.
  await setOpen(page, true);
  await pty.until(boxGrid, 'the preview takes the size again');
  const before = pty.history.length;
  await until(
    async () => (await previewSockets({ close: true, owner: true })) === 1,
    'the preview never owned the size',
  );
  await until(
    () => pty.history.slice(before).join() === [splitGrid, boxGrid].join(),
    () => `after a reconnect the sizes were ${pty.history.slice(before)}`,
  );

  // A reconnect can finish while the box cannot be measured.
  await preview.evaluate((el) => (el.style.display = 'none'));
  await until(
    async () => (await previewSockets({ close: true, owner: true })) === 1,
    'the preview never owned the size',
  );
  await pty.until(splitGrid, 'the split owns the size after the socket closes');
  await until(async () => (await previewSockets()) === 1, 'the preview did not reconnect');
  await previewShown(page, reviewer);
  await preview.evaluate((el) => (el.style.display = ''));
  await pty.until(boxGrid, 'the preview reclaims the size once the box can be measured');

  await page.locator('[data-tab-strip]').getByRole('link', { name: 'Usage' }).click();
  await pty.until(splitGrid, 'another tab of the Agents view restores the split');
  await page.locator('[data-tab-strip]').getByRole('link', { name: /Tasks/ }).click();
  await pty.until(boxGrid, 'the preview takes the size back in its tab');

  // Another viewer's claim wins, through box resizes and a reconnect.
  const other = await connect(reviewer, 'cols=100&rows=30');
  other.send(JSON.stringify({ type: 'claim' }));
  await pty.until('100x30', 'another viewer claims');
  const beforeOther = pty.history.length;
  await setPreviewMaxHeight('150px');
  await page.waitForTimeout(700);
  await setPreviewMaxHeight('');
  await page.waitForTimeout(700);
  // The preview scales the other viewer's grid into its box.
  await waitForAsync(
    page,
    (pane) => {
      const box = document.querySelector<HTMLElement>(`[data-task-preview="${pane}"]`)!;
      const scaler = box.querySelector('.btm-wterm')!.getBoundingClientRect();
      const outer = (box.firstElementChild as HTMLElement).getBoundingClientRect();
      return scaler.width <= outer.width + 1 && scaler.height <= outer.height + 1;
    },
    reviewer,
  );
  await until(
    async () => (await previewSockets({ close: true, owner: false })) === 1,
    'the preview never yielded the size',
  );
  await until(async () => (await previewSockets()) === 1, 'the preview did not reconnect');
  await previewShown(page, reviewer);
  await page.waitForTimeout(700);
  assert.deepEqual(pty.history.slice(beforeOther), [], "the preview doesn't take the size back");
  other.close();
  await pty.until(splitGrid, 'the split gets the size, as the preview owned none');
  await setOpen(page, false);
  await detail.waitFor({ state: 'hidden' });

  // A preview opened without focus stays passive.
  const beforeUnfocused = pty.history.length;
  await page.evaluate(() => {
    document.hasFocus = () => false;
  });
  await setOpen(page, true);
  await previewShown(page, reviewer);
  await page.waitForTimeout(700);
  await page.evaluate(() => {
    delete (document as any).hasFocus;
  });
  await setPreviewMaxHeight('150px');
  await page.waitForTimeout(700);
  await setPreviewMaxHeight('');
  await page.waitForTimeout(700);
  const passive = pty.history.slice(beforeUnfocused);
  assert.deepEqual(passive, [], 'an unfocused preview never changes the size');
  // The split's terminal is hidden under the Agents view; back in the panes it has its size.
  await setOpen(page, false);
  await detail.waitFor({ state: 'hidden' });
  assert.equal(await restored('a preview without focus leaves the split its size'), splitGrid);
  pty.ws.close();

  const cli = (args: string[], input?: string) =>
    spawnSync(path.join(import.meta.dir, '..', 'target', 'debug', 'btmux'), ['task', ...args], {
      cwd: parent,
      env: { ...process.env, BTMUX_API_URL: process.env.BTMUX_TEST_BACKEND_URL },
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
  await detail.locator('[data-task-step="implement"] [data-task-usage]').getByText(/0 in \/ 0 out/).waitFor();
  await detail.locator('[data-task-total-usage]').getByText(/K in \/ 0 out · \d+ tool calls · .* active/).waitFor();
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
  assert.equal(await ownRow.locator('[data-timeline-segment][data-timeline-step]:not([data-timeline-segment="waiting"])').count(), 5);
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
  assert.equal(await timelineRow.locator('[data-timeline-segment="waiting"]').count(), 1);
  assert.equal(await timelineRow.locator('[data-timeline-segment="implement"]').count(), 1);
  assert.equal(await timelineRow.locator('[data-timeline-segment="review"]').count(), 3);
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
  // As with `btmux codex`, telemetry's exporter comes first.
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
  const settled = cli(['wait', id, '--timeout', '0']);
  assert.equal(settled.status, 0, settled.stderr);
  assert.equal(JSON.parse(settled.stdout).task.phase, 'canceled');
  // Selecting a task is a step in history, which a reload keeps.
  await page.locator('[data-task-row="2"]').click();
  await page.waitForURL(/\/agents\/tasks\/2$/);
  await page.locator('[data-tab-strip]').getByRole('link', { name: 'Usage' }).click();
  await page.waitForURL(/\/agents\/usage$/);
  await page.goBack();
  await page.waitForURL(/\/agents\/tasks\/2$/);
  await page.locator('[data-task-detail="2"]').waitFor();
  await page.reload();
  await page.locator('[data-task-detail="2"]').waitFor({ timeout: 15_000 });
  assert.match(page.url(), /\/agents\/tasks\/2$/);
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
  await page.getByRole('button', { name: 'New task' }).first().click();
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

  // Profiles: saved with the CLI, applied and saved again in the form, deleted there.
  const savedProfile = cli(['profile', 'save', 'Quick', '--repo', repo, '--review=self', '--auto-merge']);
  assert.equal(savedProfile.status, 0, savedProfile.stderr);
  await page.getByRole('button', { name: 'New task' }).first().click();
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
  await form.getByRole('button', { name: 'Save as profile' }).click();
  const naming = page.getByRole('dialog', { name: 'Save as profile' });
  const profileName = naming.getByRole('textbox', { name: 'Profile name' });
  assert.equal(await profileName.inputValue(), 'Quick', 'the applied profile is offered to replace');
  await naming.getByRole('button', { name: 'Replace' }).waitFor();
  await profileName.fill('Twice');
  await naming.getByRole('switch', { name: 'Include repository and base branch' }).click();
  await naming.getByRole('button', { name: 'Save', exact: true }).click();
  await naming.waitFor({ state: 'hidden' });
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
  await draftRow.click();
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
  await draftRow.click();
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
  await page.getByRole('button', { name: 'New task' }).first().click();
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
  await page.locator(`[data-task-row="${second.id}"]`).click();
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
  await page.locator(`[data-task-row="${second.id}"]`).click();
  await secondForm.getByRole('button', { name: 'Delete', exact: true }).click();
  await confirmation.getByRole('button', { name: 'Delete', exact: true }).click();
  await page.locator(`[data-task-row="${second.id}"]`).waitFor({ state: 'detached' });

  // Started from the form, it keeps its number and runs; here its repository is missing.
  assert.equal(cli(['edit', draftId, 'Draft edited', '--repo', './missing-draft']).status, 0);
  await draftRow.click();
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
  await page.getByRole('button', { name: 'New task' }).first().click();
  await form.getByRole('textbox', { name: 'Title' }).fill('Downstream');
  await form.getByRole('textbox', { name: 'Repository' }).fill(path.join(parent, 'missing-downstream'));
  await form.getByRole('combobox', { name: 'Wait for' }).click();
  await page.getByRole('option', { name: `#${upstream} Upstream` }).click();
  const link = form.locator(`[data-task-dependency="${upstream}"]`);
  await link.getByText('Not started').waitFor();
  await link
    .getByRole('combobox', { name: `If #${upstream} is canceled` })
    .getByText('If canceled: cancel too')
    .waitFor();
  await form.getByRole('button', { name: 'Create task' }).click();
  await form.waitFor({ state: 'hidden' });
  const downstream = (await tasks(page)).find((t) => t.title === 'Downstream')!.id;
  const downstreamOf = () => JSON.parse(cli(['show', String(downstream)]).stdout);
  assert.equal(downstreamOf().phase, 'blocked');
  assert.deepEqual(downstreamOf().dependencies, [{ task: upstream, on_cancel: 'cancel' }]);
  const blockedRow = page.locator(`[data-task-group="blocked"] [data-task-row="${downstream}"]`);
  await blockedRow.getByText(`Blocked by #${upstream} (#${upstream} not started)`).waitFor();
  await page.locator(`[data-task-row="${upstream}"]`).getByText(`Blocks #${downstream}`).waitFor();
  const blockedWait = JSON.parse(cli(['wait', String(downstream), '--state', 'blocked']).stdout);
  assert.equal(blockedWait.task.state, 'blocked');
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
  await page.locator(`[data-task-row="${upstream}"]`).click();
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
  const chatDeadline = Date.now() + 60_000;
  while (showChatTask().phase !== 'ready') {
    assert(Date.now() < chatDeadline, `the chat task never got ready: ${JSON.stringify(showChatTask())}`);
    await page.waitForTimeout(250);
  }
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

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
console.log('Task browser tests passed.');
process.exit(0);
