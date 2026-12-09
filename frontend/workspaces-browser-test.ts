/** Run with `bun browser-test-stack.ts workspaces-browser-test.ts`. */
// browser-test-stack: restarts
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { Page } from 'playwright';
import { command, launchBrowser, poll, settled, step, waitForAsync, writeConfig } from './browser-test-utils';
import type { Workspace } from './src/generated/protocol';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const token = process.env.BTMUX_AUTH_TOKEN;
assert(token, 'BTMUX_AUTH_TOKEN is required');
const headers = { Authorization: `Bearer ${token}` };

// A repository with no remote: a workspace whose branch has no commits of its own counts as merged.
const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'btmux-workspace-test-')));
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
const branches = () => git('branch', '--format=%(refname:short)').split('\n');

// Stale 9 s after a workspace is merged and clean.
writeConfig('[workspaces]\nstale-after-days = 0.0001\n');

const workspaces = (page: Page) =>
  page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().workspaces as Workspace[];
  });
const workspace = async (page: Page, id: number) => (await workspaces(page)).find((ws) => ws.id === id);
const untilWorkspace = (page: Page, id: number, check: (ws: Workspace) => boolean, what: string, timeout = 30_000) =>
  poll(
    async () => {
      const ws = await workspace(page, id);
      return !!ws && check(ws);
    },
    { timeout, message: `W${id}: ${what}` },
  );
const rest = async (method: string, route: string, body?: unknown) => {
  const response = await fetch(`${url}${route}`, {
    method,
    headers: { ...headers, ...(body !== undefined && { 'Content-Type': 'application/json' }) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  return { status: response.status, body: text ? JSON.parse(text) : null };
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
    return config?.workspace_stale_after_days === 0.0001 && allSessions.length > 0;
  });

  await step('new-workspace starts from the active pane’s repository', async () => {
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
    await page.keyboard.type('New workspace');
    await page.keyboard.press('Enter');
    const form = page.getByRole('dialog', { name: 'New workspace' });
    await form.waitFor();
    assert.match(page.url(), /\/agents\/workspaces$/);
    assert.equal(await form.getByRole('textbox', { name: 'Repository' }).inputValue(), repo);
    await form.getByRole('textbox', { name: 'Prompt' }).fill('hello there');
    await form.getByRole('button', { name: 'Create workspace' }).click();
    await form.waitFor({ state: 'hidden' });
    await page.waitForURL(/\/agents\/workspaces\/1$/);
  });

  await step('setup checks out a branch and starts the agent as a chat', async () => {
    await untilWorkspace(page, 1, (ws) => ws.phase === 'active' && !!ws.agent?.chat_id, 'never set up');
    const ws = (await workspace(page, 1))!;
    assert.equal(ws.title, 'hello there');
    assert.equal(ws.branch, 'ws-1');
    assert(ws.own_branch);
    assert(existsSync(ws.worktree!), 'no worktree');
    assert(branches().includes('ws-1'));
    const detail = page.locator('[data-workspace-detail="1"]');
    await detail.locator('[data-workspace-prompt]').getByText('hello there').waitFor();
    const agent = page.locator(`[data-task-agent-panel="${ws.agent!.pane_id}"]`);
    await agent.getByText('You said: hello there').waitFor({ timeout: 20_000 });
    // The row shows its agent's status.
    await page.locator('[data-workspace-row="1"] [data-workspace-agent]:not([data-workspace-agent="closed"])').waitFor();
  });

  await step('its window opens again once closed', async () => {
    const ws = (await workspace(page, 1))!;
    await command(page, { type: 'kill_window', window_id: ws.window_id! });
    await untilWorkspace(page, 1, (ws) => ws.window_id == null && ws.shell_pane == null, 'kept the closed window');
    // Still active: the worktree stays.
    assert.equal((await workspace(page, 1))!.phase, 'active');
    await page.locator('[data-workspace-row="1"] [data-workspace-agent="closed"]').waitFor();
    await page.locator('[data-workspace-detail="1"]').getByRole('button', { name: 'Open', exact: true }).click();
    await page.waitForURL(/\/s\//);
    await untilWorkspace(page, 1, (ws) => ws.window_id != null && ws.shell_pane != null, 'no window');
    const reopened = (await workspace(page, 1))!;
    await waitForAsync(
      page,
      async (pane) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        const state = useStore.getState();
        return state.allSessions.some((s: { id: string }) => state.getActivePaneId(s.id) === pane);
      },
      reopened.shell_pane,
    );
  });

  await step('cleanup is refused while it would lose changes, and forced', async () => {
    const ws = (await workspace(page, 1))!;
    writeFileSync(path.join(ws.worktree!, 'notes.txt'), 'draft\n');
    await page.goto(`${url}/agents/workspaces/1`);
    const detail = page.locator('[data-workspace-detail="1"]');
    await detail.getByRole('button', { name: 'Clean up', exact: true }).click();
    await page.getByRole('alertdialog').getByRole('button', { name: 'Clean up', exact: true }).click();
    const refusal = page.locator('[data-workspace-refusal]');
    await refusal.locator('[data-workspace-reason="changes"]').waitFor();
    assert.match(await refusal.innerText(), /notes\.txt/);
    assert(existsSync(ws.worktree!), 'removed despite the refusal');
    await page.getByRole('button', { name: 'Clean up anyway' }).click();
    await untilWorkspace(page, 1, (ws) => ws.phase === 'cleaned_up', 'not cleaned up');
    assert(!existsSync(ws.worktree!), 'the worktree stayed');
    assert(!branches().includes('ws-1'), 'its own branch stayed');
    await detail.getByRole('button', { name: 'Delete', exact: true }).click();
    await poll(async () => !(await workspace(page, 1)), { message: 'never deleted' });
  });

  await step('a merged, clean workspace is marked stale and cleaned up', async () => {
    const created = await rest('POST', '/api/workspaces', { repo, interface: 'none', title: 'Quiet' });
    assert.equal(created.status, 200, JSON.stringify(created.body));
    const id = created.body.id as number;
    await untilWorkspace(page, id, (ws) => ws.phase === 'active' && ws.quiet_since != null, 'never quiet');
    await page.goto(`${url}/agents/workspaces`);
    const staleGroup = page.locator('[data-workspace-group="stale"]');
    await staleGroup.locator(`[data-workspace-row="${id}"]`).waitFor({ timeout: 30_000 });
    // The server counts whole seconds.
    await poll(async () => (await rest('GET', `/api/workspaces/${id}`)).body.stale === true, {
      message: 'the server never called it stale',
    });
    await staleGroup.getByRole('button', { name: 'Clean up stale' }).click();
    await page.getByRole('alertdialog').getByRole('button', { name: 'Clean up', exact: true }).click();
    await untilWorkspace(page, id, (ws) => ws.phase === 'cleaned_up', 'not cleaned up');
    await staleGroup.waitFor({ state: 'detached' });
  });

  await step('a commit or a staged change rechecks it unselected', async () => {
    const created = await rest('POST', '/api/workspaces', { repo, interface: 'none', title: 'Watched' });
    const id = created.body.id as number;
    await untilWorkspace(page, id, (ws) => ws.phase === 'active' && ws.git?.merged === true, 'never merged');
    const worktree = (await workspace(page, id))!.worktree!;
    const wt = (...args: string[]) =>
      execFileSync('git', ['-C', worktree, '-c', 'user.name=T', '-c', 'user.email=t@t', ...args]);
    writeFileSync(path.join(worktree, 'a'), 'a\n');
    wt('add', 'a');
    await untilWorkspace(page, id, (ws) => ws.git?.changed === 1, 'the staged file never showed');
    wt('commit', '-qm', 'a');
    await untilWorkspace(
      page,
      id,
      (ws) => ws.git?.changed === 0 && ws.git.merged === false && ws.quiet_since == null,
      'the commit never showed',
    );
    const cleaned = await rest('POST', `/api/workspaces/${id}/action`, { type: 'clean_up', force: true });
    assert.equal(cleaned.status, 200, JSON.stringify(cleaned.body));
  });

  await step('`btmux workspace rm` cleans up the workspace it runs in', async () => {
    const created = await rest('POST', '/api/workspaces', { repo, interface: 'none', title: 'From inside' });
    const id = created.body.id as number;
    await untilWorkspace(page, id, (ws) => ws.phase === 'active' && ws.shell_pane != null, 'never set up');
    await page.goto(`${url}/agents/workspaces/${id}`);
    await page.locator(`[data-workspace-detail="${id}"]`).getByRole('button', { name: 'Open', exact: true }).click();
    await page.waitForURL(/\/s\//);
    const pane = (await workspace(page, id))!.shell_pane!;
    const ran = await rest('POST', `/api/panes/${pane}/input`, {
      text: '"$BTMUX_BIN" workspace rm || echo refused',
      keys: ['Enter'],
    });
    assert(ran.status < 300, JSON.stringify(ran.body));
    await untilWorkspace(page, id, (ws) => ws.phase === 'cleaned_up', 'it refused itself');
  });

  await step('setup goes on after a restart', async () => {
    // Checkouts wait while `hold` exists, so the server restarts mid-setup.
    const hold = path.join(parent, 'hold');
    const started = path.join(parent, 'started');
    writeFileSync(hold, '');
    const hook = path.join(repo, '.git', 'hooks', 'post-checkout');
    writeFileSync(hook, `#!/bin/sh\ntouch '${started}'\nwhile [ -e '${hold}' ]; do sleep 0.1; done\n`);
    chmodSync(hook, 0o755);
    const info = (await rest('GET', '/api/info')).body;
    const created = await rest('POST', '/api/workspaces', { repo, interface: 'none', title: 'Restarted' });
    assert.equal(created.status, 200, JSON.stringify(created.body));
    const id = created.body.id as number;
    await poll(() => existsSync(started), { timeout: 30_000, message: 'the checkout never started' });
    assert.equal((await rest('GET', `/api/workspaces/${id}`)).body.phase, 'setup');
    const shutdown = await rest('POST', '/api/server/shutdown');
    assert(shutdown.status < 300, JSON.stringify(shutdown.body));
    rmSync(hold);
    await poll(
      async () => {
        try {
          return (await rest('GET', '/api/info')).body.pid !== info.pid;
        } catch {
          return false;
        }
      },
      { timeout: 30_000, message: 'the server never restarted' },
    );
    await poll(async () => (await rest('GET', `/api/workspaces/${id}`)).body?.phase === 'active', {
      timeout: 30_000,
      message: 'setup never finished after the restart',
    });
    const ws = (await rest('GET', `/api/workspaces/${id}`)).body as Workspace;
    assert.equal(ws.branch, `ws-${id}`);
    assert(existsSync(ws.worktree!), 'no worktree');
    assert(ws.window_id, 'no window');
    rmSync(hook);
    await page.goto(`${url}/agents/workspaces`);
    await settled(page);
    await page.locator(`[data-workspace-row="${id}"]`).waitFor();
  });

  await step('a retried setup goes on after a restart', async () => {
    // Where the next workspace's worktree goes, taken.
    const next = Math.max(...(await workspaces(page)).map((ws) => ws.id)) + 1;
    const taken = path.join(parent, `proj-ws-${next}`);
    mkdirSync(taken);
    const created = await rest('POST', '/api/workspaces', { repo, interface: 'none', title: 'Retried' });
    const id = created.body.id as number;
    assert.equal(id, next);
    await poll(async () => (await rest('GET', `/api/workspaces/${id}`)).body.phase === 'error', {
      message: 'setup took a directory it found',
    });
    rmSync(taken, { recursive: true });
    const hold = path.join(parent, 'hold');
    const started = path.join(parent, 'started-retry');
    writeFileSync(hold, '');
    const hook = path.join(repo, '.git', 'hooks', 'post-checkout');
    writeFileSync(hook, `#!/bin/sh\ntouch '${started}'\nwhile [ -e '${hold}' ]; do sleep 0.1; done\n`);
    chmodSync(hook, 0o755);
    const info = (await rest('GET', '/api/info')).body;
    const retried = await rest('POST', `/api/workspaces/${id}/action`, { type: 'retry' });
    assert.equal(retried.status, 200, JSON.stringify(retried.body));
    await poll(() => existsSync(started), { timeout: 30_000, message: 'the checkout never started' });
    assert.equal((await rest('GET', `/api/workspaces/${id}`)).body.phase, 'setup');
    const shutdown = await rest('POST', '/api/server/shutdown');
    assert(shutdown.status < 300, JSON.stringify(shutdown.body));
    rmSync(hold);
    await poll(
      async () => {
        try {
          return (await rest('GET', '/api/info')).body.pid !== info.pid;
        } catch {
          return false;
        }
      },
      { timeout: 30_000, message: 'the server never restarted' },
    );
    await poll(async () => (await rest('GET', `/api/workspaces/${id}`)).body?.phase === 'active', {
      timeout: 30_000,
      message: 'the retried setup never finished after the restart',
    });
    assert((await rest('GET', `/api/workspaces/${id}`)).body.window_id, 'no window');
    rmSync(hook);
  });

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
console.log('Workspace browser tests passed.');
process.exit(0);
