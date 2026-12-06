/**
 * Records one of the docs' demos with rrweb from a fresh stack, in dark or
 * light: DOCS_DEMO (panes, files, editor, agents, latex, tasks) and
 * DOCS_DEMO_SCHEME. Run all with `just docs-demos`; writes
 * docs/public/demos/<demo>-<scheme>.json.gz and the fonts and images it uses as
 * asset-<hash>.<ext>, which the recording names as `@demos@/asset-…` for the
 * docs' player to resolve.
 *
 * A recording carries the whole DOM, not only what is visible, so text naming
 * the user's home or the playground's is rewritten, and it fails if the home,
 * the user's name, or the token remain. Waits marked as gaps (`skip`) are cut
 * from it, all but a second.
 */
import assert from 'node:assert/strict';
import { chromium, type Locator, type Page } from 'playwright';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { homedir, userInfo } from 'node:os';
import path from 'node:path';
import { gzipSync } from 'node:zlib';
import { waitForAsync } from './browser-test-utils';
import { createPlayground, stackCli } from './demo-playground';

const url = process.env.BTMUX_TEST_URL!;
const token = process.env.BTMUX_AUTH_TOKEN!;
const configHome = process.env.BTMUX_TEST_CONFIG_HOME!;
assert(url && token && configHome, 'run through browser-test-stack.ts');
const demos = ['panes', 'files', 'editor', 'agents', 'latex', 'tasks'] as const;
type Demo = (typeof demos)[number];
const demo = process.env.DOCS_DEMO as Demo;
const scheme = process.env.DOCS_DEMO_SCHEME ?? 'dark';
assert(demos.includes(demo), `DOCS_DEMO must be one of ${demos.join(', ')}`);
assert(scheme === 'dark' || scheme === 'light', 'DOCS_DEMO_SCHEME must be dark or light');
const root = path.dirname(import.meta.dir);
const out = path.join(root, 'docs', 'public', 'demos');
mkdirSync(out, { recursive: true });
if (demo === 'editor')
  assert(process.env.RUST_SRC_PATH, 'RUST_SRC_PATH is required (the Rust standard library sources)');

const { repo, router, site, ...playground } = createPlayground();
// Resolved, as shells report it: /tmp is a link on macOS.
const home = realpathSync(playground.home);
const btmux = stackCli(root, configHome, token);
const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };

// Shells, including those the demos open, read this: a short prompt, the
// playground as HOME (new windows start in the real one), and the demo agents
// and btmux on PATH.
const work = path.join(path.dirname(configHome), 'demo');
const bin = path.join(work, 'bin');
const sync = path.join(work, 'sync');
mkdirSync(bin, { recursive: true });
mkdirSync(sync, { recursive: true });
symlinkSync(path.join(root, 'target', 'debug', 'btmux'), path.join(bin, 'btmux'));
for (const agent of ['claude', 'codex', 'agy']) {
  writeFileSync(
    path.join(bin, agent),
    `#!/bin/bash\nexec -a ${agent} /bin/bash ${JSON.stringify(path.join(import.meta.dir, 'demo-agent.sh'))} ${agent} "$@"\n`,
    { mode: 0o755 },
  );
}
writeFileSync(
  path.join(configHome, 'shrc'),
  [
    `HOME=${JSON.stringify(home)}`,
    `PATH=${JSON.stringify(bin)}:$PATH`,
    `BTMUX_DEMO=${demo}`,
    `BTMUX_DEMO_SYNC=${JSON.stringify(sync)}`,
    'export HOME PATH BTMUX_DEMO BTMUX_DEMO_SYNC',
    `[ "$PWD" = ${JSON.stringify(homedir())} ] && cd "$HOME"`,
    `PS1='~\${PWD#"$HOME"} $ '`,
    '',
  ].join('\n'),
);

// The tasks demo's pull request: the repository's origin is a GitHub URL
// rewritten to a local bare repository, so btmux pushes there and opens the
// pull request with the fake `gh` (test-bin), whose checks run until the demo
// lets them pass. The fake agents behind the new task form's model menus list
// none, so the menus say Default.
const stack = path.dirname(configHome);
const pr = path.join(stack, 'gh', 'pr');
if (demo === 'tasks') {
  const origin = path.join(work, 'acme-api.git');
  const originUrl = 'https://github.com/acme/acme-api.git';
  const git = (dir: string, ...args: string[]) =>
    execFileSync('git', ['-C', dir, ...args], {
      env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
    });
  git(work, 'init', '-q', '--bare', '-b', 'main', origin);
  git(repo, 'config', 'user.name', 'Ada');
  git(repo, 'config', 'user.email', 'ada@example.invalid');
  // A passing baseline for the task: the work in progress, with a health
  // test that allows uptime.
  writeFileSync(
    path.join(repo, 'tests', 'server.test.ts'),
    `import { expect, test } from 'bun:test';\nimport { handle } from '../src/server';\n\ntest('health', async () => {\n  const response = handle(new Request('http://x/health'));\n  expect(await response.json()).toMatchObject({ ok: true });\n});\n`,
  );
  git(repo, 'add', '-A');
  git(repo, 'commit', '-qm', 'Route /orders');
  git(repo, 'remote', 'add', 'origin', originUrl);
  git(repo, 'config', `url.${origin}.insteadOf`, originUrl);
  git(repo, 'push', '-q', 'origin', 'main');
  mkdirSync(pr, { recursive: true });
  writeFileSync(path.join(pr, 'url'), 'https://github.com/acme/acme-api/pull/42\n');
  writeFileSync(path.join(pr, 'pass'), '');
  writeFileSync(path.join(pr, 'pending'), '');
  mkdirSync(path.join(stack, 'agents'), { recursive: true });
  writeFileSync(path.join(stack, 'agents', 'no-models'), '');
}

// Pressed key bindings and chords show on screen (`?keys` below); typing doesn't.
mkdirSync(path.join(configHome, 'btmux'), { recursive: true });
appendFileSync(path.join(configHome, 'btmux', 'config.toml'), '[key-overlay]\nmode = "chords"\n');

// The demo's sessions; the stack's default one goes.
const first = demo === 'editor' ? router : repo;
const firstPane = btmux('new-session', '-s', path.basename(first), '-n', 'main', '-c', first);
if (demo === 'panes') btmux('new-session', '-s', 'website', '-n', 'main', '-c', site);
btmux('kill-session', '-t', '0');
const startedAt = Date.now();
await Bun.sleep(800);

const browser = await chromium.launch({ headless: true, channel: process.env.BTMUX_TEST_BROWSER });
const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: scheme });
const page = await context.newPage();
// The fonts and images the page loads; the replay needs no others.
const loaded = new Set<string>();
page.on('requestfinished', (request) => {
  if (['font', 'image'].includes(request.resourceType())) loaded.add(request.url());
});
const recorder = readFileSync(path.join(path.dirname(require.resolve('@rrweb/record')), 'record.umd.min.cjs'), 'utf8');
// As a global, whatever module system the page has.
await page.addInitScript(`(function(){var module,exports,define;${recorder}\n})()`);
await page.goto(`${url}/s/${path.basename(first)}?keys`);
await page.getByLabel('Access token').fill(token);
await page.getByRole('button', { name: 'Connect', exact: true }).click();
await waitForAsync(page, async () => {
  const { useStore } = await import('/src/state/store.tsx' as string);
  return !!useStore.getState().config;
});
await page.waitForTimeout(2500);
await page.getByLabel('Terminal').first().focus();
await page.keyboard.type('clear\n');
if (demo === 'editor') await warmEditor(page);
await page.waitForTimeout(500);

await page.evaluate(
  ({ home, user, playgrounds }) => {
    const w = window as any;
    w.demoEvents = [];
    // The playground's paths, such as a task's worktree, read as the shells show them.
    const scrub = (text: string) =>
      playgrounds
        .reduce((text, playground) => text.replaceAll(playground, '~'), text)
        .replaceAll(home, '~')
        .replaceAll(`/${user}/`, '/ada/');
    w.stopDemo = w.rrwebRecord.record({
      emit: (event: unknown) => w.demoEvents.push(event),
      inlineStylesheet: true,
      recordCanvas: false,
      collectFonts: true,
      slimDOMOptions: 'all',
      maskTextSelector: '*',
      maskTextFn: scrub,
      // Fields, such as the new task form's repository.
      maskInputOptions: { password: true, text: true, textarea: true },
      maskInputFn: (text: string, element: HTMLElement) =>
        (element as HTMLInputElement).type === 'password' ? '*'.repeat(text.length) : scrub(text),
      sampling: { mousemove: 40, scroll: 100, input: 'all' },
    });
    // rrweb records no Web Animations (pane motion), so each becomes an
    // `animate` event, which the players start again (`animate-cancel` stops
    // it). Emitted after rrweb's mutations, which give a new pane's node its
    // id; `atLayout` moves it back onto the one it animates.
    const { record } = w.rrwebRecord;
    const animate = Element.prototype.animate;
    let next = 0;
    Element.prototype.animate = function (keyframes, options) {
      const animation = animate.call(this, keyframes, options);
      const key = next++;
      const started = Date.now();
      const after = w.demoEvents.length;
      let emitted = false;
      animation.addEventListener('finish', () => (emitted = false));
      setTimeout(() => {
        const id = record.mirror.getId(this);
        if (id < 0 || animation.playState === 'idle') return;
        const timing = typeof options === 'number' ? { duration: options } : options;
        record.addCustomEvent('animate', { id, key, keyframes, options: timing, started, after });
        emitted = true;
      });
      animation.addEventListener('cancel', () => emitted && record.addCustomEvent('animate-cancel', { key }));
      return animation;
    };
    // rrweb never opens popovers (Astryx menus, tooltips, toasts), so each
    // toggle becomes a `popover` event, which the players apply, with the
    // invoker (`source`) that nests an auto popover in another. Toggles
    // report the state when they fire, as a removal since may have closed it.
    // Removing an open popover (a move) closes it without a toggle, so
    // mutations recheck the open ones. The key overlay is no popover in
    // recordings (`keyOverlayOnTop`).
    const open = new Map<Element, number>();
    const popover = (element: Element, source?: Element | null) => {
      if (element.hasAttribute('data-key-overlay')) return;
      const id = record.mirror.getId(element);
      if (element.matches(':popover-open')) {
        if (id < 0) return;
        open.set(element, id);
        const invoker = source ? record.mirror.getId(source) : -1;
        record.addCustomEvent('popover', invoker >= 0 ? { id, open: true, source: invoker } : { id, open: true });
      } else if (open.has(element)) {
        record.addCustomEvent('popover', { id: open.get(element), open: false });
        open.delete(element);
      }
    };
    document.addEventListener(
      'toggle',
      (event) => {
        const target = event.target as Element;
        const { source } = event as ToggleEvent & { source?: Element | null };
        if (target.hasAttribute?.('popover')) popover(target, source);
      },
      true,
    );
    new MutationObserver(() => {
      for (const element of open.keys()) if (!element.matches(':popover-open')) popover(element);
    }).observe(document, { childList: true, subtree: true });
    for (const element of document.querySelectorAll(':popover-open')) popover(element);
  },
  {
    home: homedir(),
    user: userInfo().username,
    // Longest first: /private/tmp/… before /tmp/….
    playgrounds: [...new Set([home, playground.home])].sort((a, b) => b.length - a.length),
  },
);
await pace(1);

const prefix = async (key: string) => {
  await page.keyboard.press('Control+a');
  await page.keyboard.press(key);
};
const type = (text: string) => page.keyboard.type(text, { delay: 45 });
const line = async (text: string) => {
  await type(text);
  await page.keyboard.press('Enter');
};
const press = async (key: string, times = 1, pause = 0.4) => {
  for (let i = 0; i < times; i++) {
    await page.keyboard.press(key);
    await pace(pause);
  }
};
function pace(seconds: number) {
  return page.waitForTimeout(seconds * 1000);
}
// A still moment, marked with a `calm` event: `just readme-video` wipes
// between the dark and light recordings there.
async function calm(seconds = 2.8) {
  await page.evaluate(() => (window as any).rrwebRecord.record.addCustomEvent('calm', {}));
  await pace(seconds);
}
async function waitFor(marker: string, seconds: number) {
  const deadline = Date.now() + seconds * 1000;
  while (!existsSync(path.join(sync, marker))) {
    assert(Date.now() < deadline, `timed out waiting for ${marker}`);
    await Bun.sleep(200);
  }
}
// Waits until `done`, marking the wait as a gap, which `cutGaps` drops from
// the recording but for a second, after which the screen shows how it ended.
async function skip(what: string, done: () => Promise<boolean>, seconds: number) {
  await page.evaluate(() => (window as any).rrwebRecord.record.addCustomEvent('gap-start', {}));
  const deadline = Date.now() + seconds * 1000;
  while (!(await done())) {
    assert(Date.now() < deadline, `timed out waiting for ${what}`);
    await Bun.sleep(200);
  }
  await page.evaluate(() => (window as any).rrwebRecord.record.addCustomEvent('gap-end', {}));
}
// Moves the pointer to the middle of `target` over `seconds`, eased, and
// clicks it.
let pointer = { x: 640, y: 400 };
async function click(target: Locator, seconds = 0.6) {
  await target.scrollIntoViewIfNeeded();
  const box = (await target.boundingBox())!;
  await glide({ x: box.x + box.width / 2, y: box.y + box.height / 2 }, seconds);
  await pace(0.2);
  await page.mouse.down();
  await page.mouse.up();
}
async function glide(to: { x: number; y: number }, seconds = 0.6) {
  const steps = Math.max(1, Math.round(seconds * 30));
  for (let i = 1; i <= steps; i++) {
    const t = i / steps;
    const eased = t < 0.5 ? 2 * t * t : 1 - (-2 * t + 2) ** 2 / 2;
    await page.mouse.move(pointer.x + (to.x - pointer.x) * eased, pointer.y + (to.y - pointer.y) * eased);
    await page.waitForTimeout(1000 / 30);
  }
  pointer = to;
}
// Scrolls `target` by wheel, with the pointer over it, `by` pixels in steps.
async function wheel(target: Locator, by: number) {
  const box = (await target.boundingBox())!;
  await glide({ x: box.x + Math.min(box.width / 2, 200), y: box.y + Math.min(box.height / 2, 300) });
  for (let moved = 0; moved < by; moved += 60) {
    await page.mouse.wheel(0, 60);
    await pace(0.05);
  }
}

type Task = {
  id: number;
  phase: string;
  attention: { reason: string } | null;
  check_rounds: { state: string }[];
};
// The first task, as the page has it.
const firstTask = () =>
  page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return (useStore.getState().tasks as Task[]).find((task) => task.id === 1) ?? null;
  });
async function waitForTask(what: string, check: (task: Task) => boolean, seconds: number) {
  const deadline = Date.now() + seconds * 1000;
  for (;;) {
    const task = await firstTask();
    if (task && check(task)) return;
    assert(Date.now() < deadline, `timed out waiting for the task to be ${what}: ${JSON.stringify(task)}`);
    await Bun.sleep(200);
  }
}

// Opens main.rs through the API and waits for rust-analyzer, so the demo's
// completions come at once; then hides the editor again.
async function warmEditor(page: Page) {
  const opened = await fetch(`${url}/api/panes/${firstPane}/open-editor`, {
    method: 'POST',
    headers,
    body: JSON.stringify({ path: path.join(router, 'src', 'main.rs'), editor: 'native' }),
  });
  assert(opened.ok, `open-editor: ${opened.status}`);
  await page.locator('.cm-content').last().waitFor();
  // rust-analyzer loads the crate and the standard library.
  await page.waitForTimeout(Math.max(0, 25_000 - (Date.now() - startedAt)));
  await page.locator('.cm-content').last().focus();
  await page.keyboard.press('Escape');
  await page.waitForTimeout(100);
  await page.keyboard.press('Escape');
  await page.waitForTimeout(800);
  await page.getByLabel('Terminal').first().focus();
}

const scripts: Record<Demo, () => Promise<void>> = {
  // Splits, resizing, zoom, layouts, windows, the window grid, the session
  // picker, and the key bindings.
  async panes() {
    await line('echo "hello from btmux"');
    await pace(1);
    await prefix('%');
    await pace(1.2);
    await line('ls');
    await pace(1);
    await prefix('"');
    await pace(1.2);
    await line('git log --oneline -8');
    await calm();
    await prefix('ArrowLeft');
    await pace(0.8);
    for (let i = 0; i < 2; i++) {
      await prefix('Alt+ArrowRight');
      await pace(0.5);
    }
    await prefix('z');
    await pace(1.2);
    await prefix('z');
    await pace(1);
    for (let i = 0; i < 5; i++) {
      await prefix('Space');
      await pace(1);
    }
    // Rename this window, then open another.
    await prefix(',');
    await pace(0.8);
    await press('Backspace', 4, 0.05);
    await type('code');
    await pace(0.5);
    await page.keyboard.press('Enter');
    await pace(1);
    await prefix('c');
    await pace(1.2);
    await line('ls');
    await pace(1);
    await line('cd acme-api');
    await pace(0.6);
    await line('git status --short');
    await pace(1.5);
    await prefix('p');
    await pace(1.2);
    await prefix('n');
    await pace(1.2);
    // The window grid, back to the first window.
    await prefix('w');
    await pace(2);
    await press('l', 1, 1);
    await page.keyboard.press('Enter');
    await pace(1.5);
    // The session picker, over to the website session.
    await prefix('s');
    await pace(1.5);
    await press('j', 1, 1);
    await page.keyboard.press('Enter');
    await pace(1.2);
    await line('cat notes.md');
    await pace(1.5);
    await prefix('L');
    await pace(1.5);
    // The key bindings, down and back up.
    await prefix('?');
    await pace(1.5);
    await press('Control+d', 4, 0.7);
    await press('Control+u', 4, 0.5);
    await pace(0.5);
    await page.keyboard.press('Escape');
    await pace(1.5);
  },

  // The file browser's filter, file search, and content search, then Git mode.
  async files() {
    await prefix('f');
    await pace(1.5);
    await page.keyboard.press('/');
    await pace(0.4);
    await type('read');
    await pace(1.5);
    await page.keyboard.press('Escape');
    await pace(0.8);
    await page.keyboard.press('f');
    await pace(0.6);
    await type('routes');
    await pace(1.5);
    await press('Control+n', 3, 1);
    await page.keyboard.press('Escape');
    await pace(0.6);
    await page.keyboard.press('s');
    await pace(0.6);
    await type('Response');
    await calm();
    await press('Control+n', 4, 1);
    await page.keyboard.press('Escape');
    await pace(0.3);
    await page.keyboard.press('Escape');
    await pace(0.8);
    // Git mode: the first Escape leaves it, the second closes.
    await prefix('g');
    await pace(2);
    await press('j', 3, 0.8);
    await pace(1.5);
    await page.keyboard.press('Escape');
    await pace(0.3);
    await page.keyboard.press('Escape');
    await pace(1);
  },

  // The native editor over a pane: quick open, a completion from
  // rust-analyzer, Git signs, saving, and the change in the shell.
  async editor() {
    await line('btmux open-editor src/main.rs');
    await pace(1.5);
    await page.keyboard.press('ControlOrMeta+p');
    await pace(0.6);
    await type('heal');
    await pace(1.2);
    await page.keyboard.press('Escape');
    await pace(0.6);
    // Below the /health arm in respond().
    await page.keyboard.press('ControlOrMeta+f');
    await pace(0.4);
    await type('"/health")');
    await page.keyboard.press('Enter');
    await page.keyboard.press('Escape');
    await pace(0.6);
    await page.keyboard.press('End');
    await page.keyboard.press('Enter');
    await type('("GET", "/path") => (200, request.');
    await pickCompletion(page, 'path');
    await type('.clone()),');
    await calm();
    await page.keyboard.press('ControlOrMeta+s');
    await pace(1.5);
    await page.keyboard.press('Escape');
    await page.waitForTimeout(100);
    await page.keyboard.press('Escape');
    await pace(1);
    await line('git diff');
    await pace(3);
  },

  // Three agents in split panes, then the Agents view once Claude waits for
  // permission and Codex is done.
  async agents() {
    await line('claude');
    await pace(1.5);
    await line('add pagination to GET /orders');
    await pace(1.5);
    await prefix('%');
    await pace(1.2);
    await line('codex');
    await pace(1.5);
    await line('why do the server tests flake?');
    await pace(1.5);
    await prefix('"');
    await pace(1.2);
    await line('agy');
    await pace(1.5);
    await line('explain the routing');
    await waitFor('claude-blocked', 30);
    await waitFor('codex-done', 30);
    await calm();
    // The Agents view's live panes, every one shown (o shows one, again all);
    // then jump to Claude and approve.
    await prefix('a');
    await pace(1);
    await press('Tab', 1, 1);
    await pace(1);
    await press('o', 2, 1);
    await pace(1.5);
    await press(await agentKey('Claude'), 1, 1);
    await page.keyboard.press('Enter');
    await pace(1.5);
    await page.keyboard.press('y');
    await waitFor('claude-done', 30);
    await pace(1.5);
    await waitFor('agy-done', 60);
    await pace(2.5);
    // Everyone is done; jump to Antigravity's answer.
    await prefix('a');
    await pace(2.5);
    await press(await agentKey('Antigravity'), 1, 1);
    await page.keyboard.press('Enter');
    await pace(2.5);
  },

  // A task from the new task form to its merge: the plan and the
  // implementation in the live preview, the implementer's question answered
  // in its pane, a review that fixes what it finds, and the pull request's
  // checks, after which btmux merges it.
  async tasks() {
    await prefix('a');
    await pace(1.5);
    await click(page.getByRole('button', { name: 'New task' }).first());
    await pace(1);
    const form = page.getByRole('dialog', { name: 'New task' });
    await type('Paginate GET /orders');
    await pace(0.6);
    await click(form.getByRole('textbox', { name: 'Description' }));
    await type('GET /orders returns every order at once. Page it with ?limit= and ?cursor=.');
    await pace(0.8);
    await click(form.getByRole('button', { name: /^Known repositories/ }));
    await pace(0.8);
    await click(page.getByRole('option', { name: /acme-api/ }).first());
    await pace(0.8);
    await click(form.getByRole('switch', { name: 'Plan first' }));
    await pace(1.2);
    // Down to the review stage and merging.
    await wheel(form.getByRole('group', { name: 'Content' }), 480);
    await pace(1);
    await click(form.getByRole('combobox', { name: 'Merging' }));
    await pace(0.8);
    await click(page.getByRole('option', { name: 'Merge once checks pass' }));
    await pace(1.5);
    await click(form.getByRole('button', { name: 'Create task' }));
    // The plan, in the live preview.
    await waitFor('claude-step-1', 60);
    await pace(2);
    // The implementer asks: the task needs the user, who answers in its pane.
    await waitForTask('waiting for the user', (task) => task.attention?.reason === 'blocked', 60);
    await pace(3);
    await click(page.getByRole('button', { name: 'Go to pane' }));
    await pace(1.5);
    await line('Cap it at 100');
    await waitFor('claude-step-2', 60);
    // The reviewer starts below it.
    await pace(4);
    await prefix('a');
    await pace(1);
    if ((await page.locator('[data-tab-strip]').getByRole('link', { name: 'Tasks' }).getAttribute('aria-current')) !== 'true')
      await press('Tab', 1, 1);
    // Down to the review, and later the pull request's steps.
    const steps = page.locator('[data-task-detail="1"]');
    await pace(1);
    await wheel(steps, 600);
    await waitFor('codex-step-3', 60);
    await pace(2);
    // The pull request's checks run, then pass, after which btmux merges it.
    await waitForTask('running checks', (task) => task.check_rounds.at(-1)?.state === 'running', 60);
    await wheel(steps, 600);
    await pace(3);
    rmSync(path.join(pr, 'pending'));
    await skip(
      'checks to pass',
      async () => {
        const task = await firstTask();
        return !!task && (task.check_rounds.at(-1)?.state === 'passed' || task.phase !== 'ready');
      },
      180,
    );
    await pace(1.5);
    await waitForTask('finished', (task) => task.phase === 'done', 60);
    await pace(0.5);
    await wheel(steps, 900);
    await calm(4);
  },

  // LaTeX in agent output, rendered in the side panel; hovering a formula
  // highlights its source.
  async latex() {
    await line('codex');
    await pace(1.5);
    await line('why is the Gaussian integral sqrt(pi)?');
    await waitFor('codex-done', 30);
    await pace(1.5);
    await prefix('m');
    await calm();
    const formulas = page.locator('div[title]').filter({ has: page.locator('.katex') });
    for (const formula of await formulas.all()) {
      const box = (await formula.boundingBox())!;
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 15 });
      await pace(1);
    }
    await page.mouse.move(1000, 620, { steps: 15 });
    await pace(1);
    await prefix('m');
    await pace(1.5);
  },
};

// The Agents view's number key for an agent: rows are grouped by state.
async function agentKey(name: string) {
  const rows = await page.locator('[data-agent-row]').allTextContents();
  const index = rows.findIndex((text) => text.includes(name));
  assert(index >= 0 && index < 9, `no ${name} row in the Agents view`);
  return String(index + 1);
}

// Picks the completion whose label starts with `label`, asking again until
// rust-analyzer answers.
async function pickCompletion(page: Page, label: string) {
  const menu = page.locator('.cm-tooltip-autocomplete');
  const selected = menu.locator('[aria-selected="true"]');
  for (let step = 0; step < 30; step++) {
    if ((await selected.count()) === 0) {
      await page.keyboard.press('Control+Space');
      await pace(1.5);
      continue;
    }
    const current = await selected.textContent({ timeout: 1000 }).catch(() => null);
    if (current?.startsWith(label)) {
      await pace(0.8);
      await page.keyboard.press('Enter');
      await pace(0.5);
      return;
    }
    await page.keyboard.press('ArrowDown');
    await pace(0.35);
  }
  assert.fail(`no ${label} completion from rust-analyzer`);
}

await scripts[demo]();

let events: any[] = await page.evaluate(() => {
  const w = window as any;
  w.stopDemo();
  return w.demoEvents;
});
await browser.close();
// Vite tags its dev styles with their source paths.
const strip = (value: any) => {
  if (!value || typeof value !== 'object') return;
  if (value.attributes && typeof value.attributes === 'object') delete value.attributes['data-vite-dev-id'];
  for (const child of Object.values(value)) strip(child);
};
strip(events);

// rrweb snapshots a <style> as `_cssText`, without a child node. When the page
// later replaces its text (CodeMirror adds a theme), live playback copies the
// old CSS into the new text node (rrweb's `appendNode`), so the new rules are
// lost, though seeking applies them. Such styles get their CSS as a child the
// first replacement removes.
function trackStyleText(events: any[]) {
  const rewritten = new Set<number>();
  let nextId = 0;
  const walk = (node: any, visit: (node: any) => void) => {
    visit(node);
    for (const child of node.childNodes ?? []) walk(child, visit);
  };
  for (const event of events) {
    if (event.type === 2) walk(event.data.node, (node) => (nextId = Math.max(nextId, node.id + 1)));
    if (event.type !== 3 || event.data.source !== 0) continue;
    for (const add of event.data.adds) {
      walk(add.node, (node) => (nextId = Math.max(nextId, node.id + 1)));
      if (add.node.type === 3) rewritten.add(add.parentId);
    }
  }
  const child = new Map<number, number>();
  for (const event of events) {
    if (event.type === 2)
      walk(event.data.node, (node) => {
        if (node.tagName !== 'style' || !rewritten.has(node.id) || node.childNodes.length > 0) return;
        if (typeof node.attributes._cssText !== 'string') return;
        const id = nextId++;
        node.childNodes = [{ type: 3, id, textContent: node.attributes._cssText, isStyle: true }];
        delete node.attributes._cssText;
        child.set(node.id, id);
      });
    if (event.type !== 3 || event.data.source !== 0) continue;
    for (const add of event.data.adds) {
      const id = child.get(add.parentId);
      if (add.node.type !== 3 || id === undefined) continue;
      event.data.removes.push({ parentId: add.parentId, id });
      child.delete(add.parentId);
    }
  }
}
trackStyleText(events);

// Each `animate` event moves to just after the first mutation recorded after
// its animation started (the layout change it animates), at its timestamp, so
// players never show the new layout for a frame before animating to it.
function atLayout(events: any[]) {
  const moved = new Map<any, any[]>();
  events.forEach((event, index) => {
    if (event.type !== 5 || event.data.tag !== 'animate') return;
    const { started, after } = event.data.payload;
    delete event.data.payload.started;
    delete event.data.payload.after;
    const layout = events.slice(after, index).find((e) => e.type === 3 && e.data.source === 0);
    if (layout) {
      event.timestamp = layout.timestamp;
      moved.set(layout, [...(moved.get(layout) ?? []), event]);
    }
    event.data.payload.elapsed = Math.max(0, event.timestamp - started);
  });
  const placed = new Set([...moved.values()].flat());
  return events.flatMap((event) => (placed.has(event) ? [] : [event, ...(moved.get(event) ?? [])]));
}
events = atLayout(events);

// Each gap (`skip`) is cut to a second, at whose end everything it changed
// shows at once; later events move back by what was cut.
function cutGaps(events: any[]) {
  const kept = 1000;
  const marks = events.filter((e) => e.type === 5 && ['gap-start', 'gap-end'].includes(e.data.tag));
  assert(marks.length % 2 === 0, 'unpaired gap marks');
  const gaps: { start: number; end: number }[] = [];
  for (let i = 0; i < marks.length; i += 2) {
    assert(marks[i].data.tag === 'gap-start' && marks[i + 1].data.tag === 'gap-end', 'unpaired gap marks');
    gaps.push({ start: marks[i].timestamp, end: marks[i + 1].timestamp });
  }
  const shown = events.filter((e) => !marks.includes(e));
  for (const event of shown) {
    let cut = 0;
    for (const { start, end } of gaps) {
      const at = Math.min(start + kept, end);
      if (event.timestamp >= end) cut += end - at;
      else if (event.timestamp > start) event.timestamp = at;
    }
    event.timestamp -= cut;
  }
  return shown;
}
events = cutGaps(events);

// Replays never open popovers, so the key overlay (a manual popover) would
// stay hidden: it becomes a plain fixed element above everything but modal
// dialogs instead.
function keyOverlayOnTop(events: any[]) {
  const hosts = new Set<number>();
  const visit = (node: any) => {
    if (node.attributes && 'data-key-overlay' in node.attributes) {
      hosts.add(node.id);
      delete node.attributes.popover;
      node.attributes.style = `${node.attributes.style ?? ''};z-index:2147483647`;
    }
    for (const child of node.childNodes ?? []) visit(child);
  };
  for (const event of events) {
    if (event.type === 2) visit(event.data.node);
    if (event.type !== 3 || event.data.source !== 0) continue;
    for (const add of event.data.adds) visit(add.node);
    for (const change of event.data.attributes) {
      if (!hosts.has(change.id)) continue;
      delete change.attributes.popover;
      if (typeof change.attributes.style === 'string') change.attributes.style += ';z-index:2147483647';
    }
  }
}
keyOverlayOnTop(events);
let json = JSON.stringify(events);

// Fonts and images the page loaded from the stack become files beside the
// recording; other stack URLs go nowhere, so the docs never ask a viewer's
// localhost.
const port = new URL(url).port;
const stackUrl = new RegExp(`https?://(?:localhost|127\\.0\\.0\\.1):${port}(/[^"'()\\s\\\\]*)?`, 'g');
const assetTypes = /\.(woff2?|ttf|otf|png|jpe?g|gif|svg|webp|avif)$/;
const assets = new Map<string, string>();
for (const [found, pathname = '/'] of json.matchAll(stackUrl)) {
  if (assets.has(found)) continue;
  const ext = new URL(pathname, url).pathname.match(assetTypes)?.[1];
  if (!ext || !loaded.has(new URL(pathname, url).href)) {
    assets.set(found, 'about:invalid');
    continue;
  }
  const response = await fetch(new URL(pathname, url), { headers });
  assert(response.ok, `asset ${pathname}: ${response.status}`);
  const bytes = new Uint8Array(await response.arrayBuffer());
  const name = `asset-${createHash('sha256').update(bytes).digest('hex').slice(0, 16)}.${ext}`;
  writeFileSync(path.join(out, name), bytes);
  assets.set(found, `@demos@/${name}`);
}
json = json.replace(stackUrl, (found) => assets.get(found)!);
// Vite's inline source maps.
json = json.replace(/\/\*# sourceMappingURL=data:[^*]*\*\//g, '');

for (const [secret, what] of [
  [token, 'the access token'],
  [homedir(), 'the home directory'],
  [new RegExp(`\\b${userInfo().username}\\b`), "the user's name"],
] as const) {
  const at = typeof secret === 'string' ? json.indexOf(secret) : json.search(secret);
  assert(at < 0, `the recording contains ${what}: …${json.slice(Math.max(0, at - 300), at)}…`);
}

const file = path.join(out, `${demo}-${scheme}.json.gz`);
writeFileSync(file, gzipSync(json, { level: 9 }));
const seconds = (events.at(-1).timestamp - events[0].timestamp) / 1000;
console.log(
  `${path.relative(root, file)}: ${seconds.toFixed(1)} s, ${events.length} events, ` +
    `${(json.length / 1024).toFixed(0)} KiB, ${(readFileSync(file).length / 1024).toFixed(0)} KiB gzipped, ` +
    `${[...assets.values()].filter((v) => v.startsWith('@')).length} assets`,
);
