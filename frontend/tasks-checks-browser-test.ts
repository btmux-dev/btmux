/** Run with `bun browser-test-stack.ts tasks-checks-browser-test.ts`. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { chromium, type Page } from 'playwright';
import { waitForAsync } from './browser-test-utils';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const token = process.env.BTMUX_AUTH_TOKEN;
const agents = process.env.BTMUX_TEST_AGENTS;
const gh = process.env.BTMUX_TEST_GH;
assert(token, 'BTMUX_AUTH_TOKEN is required');
assert(agents && gh, 'BTMUX_TEST_AGENTS and BTMUX_TEST_GH are required (run through browser-test-stack.ts)');

// A repository whose origin's path names github.com, so btmux opens pull requests
// with the fake `gh`, which fails the checks until a commit adds ci-fixed.txt.
const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'btmux-task-checks-test-')));
const origin = path.join(parent, 'github.com', 'test', 'hello-ci.git');
const repo = path.join(parent, 'hello-ci');
const git = (dir: string, ...args: string[]) =>
  execFileSync('git', ['-C', dir, ...args], {
    encoding: 'utf8',
    env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
  }).trim();
mkdirSync(origin, { recursive: true });
git(origin, 'init', '-q', '--bare', '-b', 'main');
mkdirSync(repo);
git(repo, 'init', '-q', '-b', 'main');
git(repo, 'config', 'user.name', 'Test');
git(repo, 'config', 'user.email', 'test@example.com');
writeFileSync(path.join(repo, 'README.md'), '# Hello\n');
git(repo, 'add', '.');
git(repo, 'commit', '-qm', 'Initial');
git(repo, 'remote', 'add', 'origin', origin);
git(repo, 'push', '-q', 'origin', 'main');
mkdirSync(path.join(gh, 'pr'), { recursive: true });
mkdirSync(agents, { recursive: true });

type Task = { id: number; phase: string; attention: { reason: string; message: string | null } | null; steps: { kind: string }[] };
const taskOf = (page: Page, id: number) =>
  page.evaluate(async (id) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return (useStore.getState().tasks as Task[]).find((task) => task.id === id) ?? null;
  }, id);

const browser = await chromium.launch({ headless: true, channel: process.env.BTMUX_TEST_BROWSER });
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await context.newPage();
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/s/0`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    if (state.allSessions.length === 0) return false;
    state.setAgentGridOpen(true);
    return true;
  });
  await page.getByRole('tab', { name: 'Tasks' }).click();

  const create = async (title: string, merge: 'Merge once checks pass' | 'I merge the pull request') => {
    await page.getByRole('button', { name: 'New task' }).first().click();
    const form = page.getByRole('dialog', { name: 'New task' });
    await form.getByRole('textbox', { name: 'Title' }).fill(title);
    await form.getByRole('textbox', { name: 'Repository' }).fill(repo);
    const remove = form.getByRole('button', { name: 'Remove stage 1' });
    if (await remove.isVisible()) await remove.click();
    await form.getByRole('combobox', { name: 'Merging' }).click();
    await page.getByRole('option', { name: merge }).click();
    await form.getByRole('button', { name: 'Create task' }).click();
    await form.waitFor({ state: 'hidden' });
  };

  // Failed checks go to the implementer, whose fix passes them; then it merges.
  await create('Say hello', 'Merge once checks pass');
  const done = await waitForAsync(
    page,
    async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const task = useStore.getState().tasks.find((t: Task) => t.id === 1);
      return task?.phase === 'done' ? task : null;
    },
    undefined,
    90_000,
  );
  assert.deepEqual(
    done.steps.map((s: { kind: string }) => s.kind),
    ['implement', 'fix_checks'],
  );
  const detail = page.locator('[data-task-detail="1"]');
  await detail.getByText('Fix checks', { exact: true }).waitFor();
  await detail.getByText('Fixed the build.').waitFor();
  const calls = readFileSync(path.join(gh, 'log'), 'utf8');
  assert.match(calls, /^pr create --draft --head 1-hello --base main /m);
  assert.match(calls, /^pr ready 7$/m);
  assert.match(calls, /^pr merge 7 --squash$/m);
  assert.equal(git(origin, 'branch', '--list', '1-hello'), '', 'the merged branch is deleted');

  // A fix that changes nothing leaves the failure to the user, who can ask again.
  writeFileSync(path.join(agents, 'flaky'), '');
  await create('Say hello again', 'I merge the pull request');
  await page.locator('[data-task-group="attention"] [data-task-row="2"]').click();
  const second = page.locator('[data-task-detail="2"]');
  await second.getByText(/changed nothing: The failure is flaky\./).first().waitFor({ timeout: 90_000 });
  const task = (await taskOf(page, 2))!;
  assert.equal(task.attention?.reason, 'checks_failed');
  assert.equal(task.phase, 'ready');
  const failedCheck = second.getByRole('link', { name: 'CI / test' });
  assert.equal(await failedCheck.getAttribute('href'), 'https://github.com/test/repo/actions/runs/1');
  await second.getByRole('button', { name: 'Fix checks' }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const task = useStore.getState().tasks.find((t: Task) => t.id === 2);
    return task?.phase === 'ready' && task.attention && task.steps.filter((s: { kind: string }) => s.kind === 'fix_checks').length === 2;
  }, undefined, 60_000);

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
console.log('Task checks browser tests passed.');
process.exit(0);
