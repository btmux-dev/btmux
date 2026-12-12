/** Run with `bun browser-test-stack.ts sandbox-browser-test.ts`, which puts a fake `multipass` on the server's PATH. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { launchBrowser, poll, waitForAsync } from './browser-test-utils';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const backendUrl = process.env.OODI_TEST_BACKEND_URL;
const token = process.env.OODI_AUTH_TOKEN;
const fake = process.env.OODI_TEST_MULTIPASS;
const releases = process.env.OODI_TEST_RELEASES;
assert(token && backendUrl && fake, 'run through browser-test-stack.ts');

const parent = realpathSync(mkdtempSync(path.join(tmpdir(), 'oodi-sandbox-')));
const repo = path.join(parent, 'proj');
const feat = path.join(parent, 'proj-feat');
const elsewhere = path.join(parent, 'elsewhere');
const gitEnv = { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' };
const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', ['-c', 'user.name=oodi', '-c', 'user.email=oodi@example.invalid', ...args], {
    cwd,
    env: gitEnv,
  });
execFileSync('git', ['init', '-q', '--initial-branch=main', repo], { env: gitEnv });
git(repo, 'commit', '-q', '--allow-empty', '-m', 'Initial');
git(repo, 'worktree', 'add', '-q', '-b', 'feat', feat);
execFileSync('git', ['init', '-q', '--initial-branch=main', elsewhere], { env: gitEnv });

const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };
const api = async (route: string, init: RequestInit = {}) => {
  const response = await fetch(`${backendUrl}${route}`, { ...init, headers: { ...headers, ...init.headers } });
  assert(response.ok, `${route}: ${response.status} ${await response.clone().text()}`);
  return response;
};
const sessions = async () =>
  (await (await api('/api/sessions')).json()) as { id: string; name: string; runtime: any }[];
const snapshot = async (id: string) => (await api(`/api/sessions/${id}`)).json();
/** The fake's calls, each as its arguments. */
const calls = () =>
  existsSync(path.join(fake, 'log'))
    ? readFileSync(path.join(fake, 'log'), 'utf8')
        .split('\n')
        .filter(Boolean)
        .map((line) => line.split('\t'))
    : [];
const shellExecs = () =>
  calls().filter((args) => args[0] === 'exec' && args.some((arg) => arg.startsWith('OODI_PANE_ID=')));
const until = <T>(what: string, check: () => Promise<T | undefined | false>, timeout = 15_000) =>
  poll(check, { timeout, interval: 100, message: what }) as Promise<T>;

// A local session in the linked worktree, whose pane the dialog defaults to.
const local = await (
  await api('/api/sessions', { method: 'POST', body: JSON.stringify({ name: 'local', cwd: feat }) })
).json();

const browser = await launchBrowser();
const page = await (await browser.newContext({ viewport: { width: 1280, height: 800 } })).newPage();
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${url}/s/local`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    const session = state.allSessions.find((s: { name: string }) => s.name === 'local');
    return !!state.config?.multipass && !!session?.windows[0]?.panes[0]?.git;
  });

  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().setOverlay({ mode: 'prompt', title: 'new-session', value: '', action: 'new-session' });
  });
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Name').fill('sandboxed');
  await dialog.getByRole('combobox', { name: 'Runs on' }).click();
  await page.getByRole('option', { name: /Multipass sandbox/ }).click();
  assert.equal(await dialog.getByLabel('Mount', { exact: true }).inputValue(), feat);
  await dialog.getByText('The sandbox can change files in this directory on the host.', { exact: true }).waitFor();
  await dialog.getByRole('combobox', { name: 'Shell' }).click();
  await page.getByRole('option', { name: 'bash', exact: true }).click();
  const guestBin = path.join(fake, 'home', '.local', 'bin');
  mkdirSync(guestBin, { recursive: true });
  writeFileSync(path.join(guestBin, 'agy'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
  writeFileSync(path.join(guestBin, 'codex'), '#!/bin/sh\nexit 0\n');
  // The agent image only the latest release has (this version's 404s).
  const imageName = `oodi-agent-ubuntu-26.04-${process.arch === 'x64' ? 'amd64' : 'arm64'}.qcow2`;
  mkdirSync(path.join(releases!, 'latest', 'download'), { recursive: true });
  writeFileSync(path.join(releases!, 'latest', 'download', imageName), '');
  await dialog.getByRole('button', { name: 'Create' }).click();
  const sandboxed = await until('the sandboxed session', async () =>
    (await sessions()).find((s) => s.name === 'sandboxed'),
  );
  assert.deepEqual(sandboxed.runtime, { type: 'multipass', mounts: [feat, path.join(repo, '.git')], shell: 'bash' });
  console.log("PASS the dialog creates a sandboxed session that mounts the worktree and its repository's .git");

  await page.goto(`${url}/s/sandboxed`);
  const [shell] = await until('the guest shell', async () => shellExecs().length > 0 && shellExecs());
  const launches = calls().filter((args) => args[0] === 'launch');
  assert.equal(launches.length, 1);
  assert.equal(launches[0][launches[0].indexOf('--cloud-init') + 1], '-', 'cloud-init comes on stdin');
  const image = launches[0][1];
  assert.match(image, new RegExp(`^http://127\\.0\\.0\\.1:\\d+/latest/download/${imageName.replaceAll('.', '\\.')}$`));
  const cloudInit = readFileSync(path.join(fake, 'cloud-init.yaml'), 'utf8');
  assert.match(cloudInit, /^#cloud-config/);
  assert.match(cloudInit, /path: \/etc\/oodi\/firstboot\.disabled/, "the image's own server stays off");
  for (const mount of [feat, path.join(repo, '.git')]) {
    assert(
      calls().some((args) => args[0] === 'mount' && args[1] === mount && args[2] === `oodi-sandbox:${mount}`),
      `mounts ${mount}`,
    );
  }
  assert.deepEqual(shell.slice(0, 5), ['exec', 'oodi-sandbox', '-d', feat, '--']);
  assert.equal(shell.at(-2), 'bash');
  const env = Object.fromEntries(
    shell
      .filter((arg) => /^[A-Z_]+=/.test(arg))
      .map((arg) => [arg.slice(0, arg.indexOf('=')), arg.slice(arg.indexOf('=') + 1)]),
  );
  const paneId = (await snapshot(sandboxed.id)).windows[0].panes[0].id;
  assert.equal(env.OODI_PANE_ID, paneId);
  assert.equal(env.OODI_API_URL, backendUrl);
  assert.equal(env.OODI_OTEL_ENDPOINT, `${backendUrl}/api/panes/${paneId}/telemetry`);
  assert.equal(env.OODI_BIN, '/usr/local/bin/oodi');
  const guestToken = readFileSync(path.join(fake, 'home/.config/oodi/guest-token'), 'utf8');
  assert(guestToken && guestToken !== token, 'the guest gets its own token');
  assert(!calls().some((args) => args.some((arg) => arg.includes(guestToken))), 'in a file, not arguments');
  const screen = await (await api(`/api/panes/${paneId}/capture?scrollback=true`)).text();
  assert.match(screen, /creating the Multipass instance oodi-sandbox/);
  assert.match(screen, /launching oodi's agent image, http:\/\/127\.0\.0\.1:\d+\/latest\/download\//);
  assert.match(screen, /oodi-sandbox is ready after \d+s/);
  assert.doesNotMatch(screen, /fake cloud-init|Waiting for initialization/, 'the log window clears');
  assert.doesNotMatch(screen, /cloud-init ended/);
  assert(
    calls().some((args) => args[0] === 'exec' && args.at(-1)?.includes('tail -F -n +1 /var/log/cloud-init-output.log')),
    'reads the cloud-init log while launch waits',
  );
  console.log('PASS the pane creates the instance, mounts, and enters it with the guest token');

  const chatButton = page
    .getByRole('toolbar', { name: 'Terminal controls' })
    .getByRole('button', { name: 'Chat', exact: true });
  await chatButton.click({ timeout: 30_000 });
  const chatMenu = page.getByRole('menu');
  await chatMenu.getByRole('menuitem', { name: 'Antigravity CLI', exact: true }).waitFor();
  assert.equal(await chatMenu.getByRole('menuitem').count(), 1);
  await page.keyboard.press('Escape');
  await chatMenu.waitFor({ state: 'hidden' });
  console.log("PASS the chat menu uses the guest's executable agents");

  const pane = async () => (await snapshot(sandboxed.id)).windows[0].panes[0];
  const input = (text: string) =>
    api(`/api/panes/${paneId}/input`, { method: 'POST', body: JSON.stringify({ text, keys: ['Enter'] }) });
  await until('the mounted worktree', async () => (await pane()).git?.branch === 'feat');
  await input(`cd ${elsewhere}`);
  await until('a cwd outside the mounts', async () => {
    const current = await pane();
    return current.cwd === elsewhere && current.git === null;
  });
  await input(`cd ${feat}`);
  await until('the worktree again', async () => (await pane()).git?.branch === 'feat');
  console.log("PASS guest cwds under a mount are local; others aren't, though the host has them");

  const guest = (route: string, method = 'POST', extra: Record<string, string> = {}) =>
    fetch(`${env.OODI_API_URL}${route}`, {
      method,
      headers: { Authorization: `Bearer ${guestToken}`, 'Content-Type': 'application/json', ...extra },
      body:
        method === 'GET' ? undefined : JSON.stringify({ hook_event_name: 'Notification', message: 'from the guest' }),
    }).then((response) => response.status);
  const localPane = (await snapshot(local.id)).windows[0].panes[0].id;
  assert.equal(await guest(`/api/panes/${paneId}/notify`, 'POST', { 'X-Oodi-Agent-Pid': '1234' }), 204);
  assert.equal((await pane()).unread?.body, 'from the guest');
  assert.equal(await guest(`/api/panes/${localPane}/notify`), 403);
  assert.equal(await guest(`/api/panes/${paneId}/input`), 403);
  assert.equal(await guest('/api/sessions', 'GET'), 403);
  assert.equal(await guest('/api/multipass/bridge'), 403);
  assert.equal(await guest('/ws/control', 'GET'), 403);
  console.log("PASS the guest token reaches only its panes' reports");

  const pasted = await (
    await api(`/api/panes/${paneId}/paste-image`, {
      method: 'POST',
      headers: { 'Content-Type': 'image/png' },
      body: new Uint8Array([0x89, 0x50, 0x4e, 0x47]),
    })
  ).json();
  assert.match(pasted.path, /^\/tmp\/oodi-paste-[0-9a-f]+\.png$/);
  assert.deepEqual([...readFileSync(path.join(fake, 'guest', pasted.path))], [0x89, 0x50, 0x4e, 0x47]);
  assert(
    calls().some((args) => args[0] === 'exec' && args.at(-1) === pasted.path),
    'streams the image into the instance',
  );
  console.log('PASS a pasted image is copied into the guest, and its guest path pasted');

  await api(`/api/panes/${paneId}/split`, { method: 'POST', body: JSON.stringify({ direction: 'right' }) });
  await until('the second guest shell', async () => shellExecs().length === 2);
  assert.equal(calls().filter((args) => args[0] === 'launch').length, 1);
  assert.equal(shellExecs()[1][3], feat, 'the split starts in its source pane directory');
  console.log('PASS a second pane reuses the instance and its mounts');

  const other = path.join(parent, 'proj-other');
  const created = await (
    await api(`/api/panes/${paneId}/worktree`, {
      method: 'POST',
      body: JSON.stringify({ branch: 'other', select: false }),
    })
  ).json();
  assert.equal(created.path, other);
  assert.deepEqual((await sessions()).find((s) => s.name === 'sandboxed')?.runtime.mounts, [
    feat,
    path.join(repo, '.git'),
    other,
  ]);
  await page.goto(`${url}/s/sandboxed/w/other`);
  await until('the worktree window shell', async () => shellExecs().length === 3);
  assert.equal(shellExecs()[2][3], other, 'starts in the new worktree');
  assert(calls().some((args) => args[0] === 'mount' && args[1] === other));
  console.log('PASS a worktree made from a sandboxed session is mounted there');

  await page.getByRole('button', { name: 'Multipass sandbox' }).click();
  const popover = page.getByRole('dialog', { name: 'Multipass sandbox' });
  await popover.getByText('Ubuntu 26.04 LTS · 4 CPUs · memory 1.0G of 8.0G · disk 5.0G of 40.0G').waitFor();
  await popover.getByRole('button', { name: 'Delete' }).click();
  const confirm = page.getByRole('alertdialog');
  await confirm.getByText(/3 sandboxed panes offer to create it again/).waitFor();
  await confirm.getByRole('button', { name: 'Confirm' }).click();
  const paneScreen = async () => (await api(`/api/panes/${paneId}/capture`)).text();
  await until('the offer to create it again', async () =>
    /oodi-sandbox was deleted\. Press Enter to create it again/.test(await paneScreen()),
  );
  assert(
    (await sessions()).some((s) => s.name === 'sandboxed'),
    'the session survives',
  );
  // This time the agent image doesn't boot, leaving its instance behind.
  writeFileSync(path.join(fake, 'fail-image'), image);
  await api(`/api/panes/${paneId}/input`, { method: 'POST', body: JSON.stringify({ keys: ['Enter'] }) });
  await until('the shell in a new instance', async () => shellExecs().length === 4, 30_000);
  const relaunches = calls().filter((args) => args[0] === 'launch');
  assert.deepEqual(
    relaunches.slice(1).map((args) => args[1]),
    [image, '26.04'],
    'falls back to the stock image',
  );
  const log = calls();
  const launchAt = log.flatMap((args, i) => (args[0] === 'launch' ? [i] : []));
  assert(
    log
      .slice(launchAt[1], launchAt[2])
      .some((args) => args[0] === 'delete' && args.includes('--purge') && args.at(-1) === 'oodi-sandbox'),
    'deletes the instance that never booted before the stock launch',
  );
  assert.match(
    await (await api(`/api/panes/${paneId}/capture?scrollback=true`)).text(),
    /couldn't launch oodi's agent image \(multipass launch: launch failed: Instance shutdown/,
  );
  console.log(
    'PASS the status bar deletes the instance, and panes create it again, on the stock image if the agent image fails',
  );

  // A popup runs in the guest, in the directory asked for even outside the mounts.
  const otherPane = (await snapshot(sandboxed.id)).windows.find((w: { name: string }) => w.name === 'other').panes[0]
    .id;
  const opened = await (
    await api(`/api/panes/${otherPane}/popup`, {
      method: 'POST',
      body: JSON.stringify({ command: { shell: 'pwd; read line' }, cwd: '/tmp' }),
    })
  ).json();
  const popupExec = await until('the popup in the guest', async () =>
    calls().find((args) => args[0] === 'exec' && args.includes('pwd; read line')),
  );
  assert.equal(popupExec[popupExec.indexOf('-d') + 1], '/tmp');
  assert(popupExec.includes(`OODI_POPUP_ID=${opened.id}`), 'its widgets show in it');
  assert.equal(await guest(`/api/panes/${opened.id}/widget`), 422, 'the guest reaches its widget route');
  const popupImage = await (
    await api(`/api/panes/${opened.id}/paste-image`, {
      method: 'POST',
      headers: { 'Content-Type': 'image/png' },
      body: new Uint8Array([0x89, 0x50, 0x4e, 0x47]),
    })
  ).json();
  assert.match(popupImage.path, /^\/tmp\/oodi-paste-[0-9a-f]+\.png$/, 'its images are copied into the guest');
  await page.locator('[data-popup]').getByRole('button', { name: 'Close popup' }).click();
  await page.locator('[data-popup]').waitFor({ state: 'detached' });
  console.log('PASS a popup runs in the guest in its own directory, with widgets and pasted images');

  // A VM that crashed while Multipass still calls it running: a red dot, and
  // Force stop in place of Restart and Stop.
  writeFileSync(path.join(fake, 'instances', 'oodi-sandbox', 'crashed'), '');
  const sandboxButton = page.getByRole('button', { name: /^Multipass sandbox/ });
  const sandboxLabel = async () => (await sandboxButton.getAttribute('aria-label')) ?? '';
  await until('the red dot', async () => /: not answering: exec failed/.test(await sandboxLabel()), 60_000);
  await sandboxButton.click();
  await popover.getByText(/IP not available\. It may have crashed/).waitFor();
  assert.equal(await popover.getByRole('button', { name: 'Restart' }).count(), 0);
  assert.equal(await popover.getByRole('button', { name: 'Stop', exact: true }).count(), 0);
  await popover.getByRole('button', { name: 'Force stop' }).click();
  await confirm.getByText(/killed without shutting down/).waitFor();
  await confirm.getByRole('button', { name: 'Confirm' }).click();
  await until('the force stop', async () => calls().some((args) => args.join(' ') === 'stop --force oodi-sandbox'));
  await until('the gray dot', async () => /: stopped$/.test(await sandboxLabel()));
  console.log("PASS a sandbox that doesn't answer shows a red dot and can be force stopped");

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  rmSync(parent, { recursive: true, force: true });
}
