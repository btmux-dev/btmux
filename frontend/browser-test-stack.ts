/**
 * Run each browser test file against its own fresh oodi stack: a debug
 * backend and Vite on free ports, with a random token, `/bin/sh`, and
 * temporary XDG and Git config, so neither the user's config, profiles, shell,
 * nor a running `just dev` affects it. Shells read `shrc` in the config
 * directory (`ENV`) if a test writes one. A fake `multipass` (`test-bin`) logs to
 * the stack's `multipass` directory, and a fake `gh` answers from its `gh`
 * directory. Fake `claude` and `codex` carry out task steps, saving their
 * arguments in its `agents` directory. Its config.toml sets `animations = false`
 * unless the file has a `// browser-test-stack: animations` line or
 * `OODI_TEST_ANIMATIONS=1` is set; tests rewrite it with `writeConfig`
 * (`browser-test-utils.ts`), which keeps that. Vite gets `VITE_OODI_TEST`, which
 * installs the page's test hook (`settled`, `command`). A file with a
 * `// browser-test-stack: restarts` line (and the chat test) gets its backend
 * started again after `POST /api/server/shutdown`. A file with a
 * `// browser-test-stack: team` line gets team mode at the Vite origin with
 * two members, Ada (admin) and Bob (member), whose passkeys tests put in
 * Chromium's virtual authenticator (`signInAs` in `browser-test-utils.ts`);
 * `team bootstrap` makes both plain members, so no admin can sign in yet.
 *
 * Usage: bun browser-test-stack.ts [--jobs N] [--shard I/N] [--repeat N] <test.ts>...
 * `--jobs` runs that many files at once (default `OODI_TEST_JOBS`, else 1 in
 * CI and up to 4 by core count elsewhere), printing each file's output when it
 * ends. `--repeat N` runs each file N times, each on a fresh stack, and prints
 * per-file pass counts. `--shard I/N` runs every Nth run, starting with the
 * Ith, so one file's repeats spread over shards.
 *
 * Tests' browsers (`launchBrowser` in `browser-test-utils.ts`) record a
 * Playwright trace per context into the stack's `traces` dir, kept with the
 * stack logs when the file fails. A failure names the step that failed: the
 * last `STEP <name>` (`step()`) without its `PASS <name>`, else the step after
 * the last `PASS <name>`.
 */
import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { generateKeyPairSync, randomBytes, randomUUID } from 'node:crypto';
import {
  createWriteStream,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:net';
import { availableParallelism, tmpdir } from 'node:os';
import path from 'node:path';

const frontend = import.meta.dir;
const root = path.dirname(frontend);

function usage(message?: string): never {
  if (message) console.error(message);
  console.error('usage: bun browser-test-stack.ts [--jobs N] [--shard I/N] [--repeat N] <test.ts>...');
  process.exit(2);
}

let jobs =
  Number(process.env.OODI_TEST_JOBS) ||
  (process.env.CI ? 1 : Math.min(4, Math.max(1, Math.floor(availableParallelism() / 4))));
let shard = { index: 1, count: 1 };
let repeat = 1;
let tests: string[] = [];
const args = process.argv.slice(2);
for (let i = 0; i < args.length; i++) {
  if (args[i] === '--jobs') jobs = Number(args[++i]);
  else if (args[i] === '--repeat') repeat = Number(args[++i]);
  else if (args[i] === '--shard') {
    const match = /^(\d+)\/(\d+)$/.exec(args[++i] ?? '');
    if (!match) usage();
    shard = { index: Number(match[1]), count: Number(match[2]) };
  } else tests.push(args[i].replace(/^(\.\/)?frontend\//, ''));
}
if (
  !tests.length ||
  !Number.isInteger(jobs) ||
  jobs < 1 ||
  !Number.isInteger(repeat) ||
  repeat < 1 ||
  shard.index < 1 ||
  shard.index > shard.count
) {
  usage();
}
type Run = { test: string; run: number };
const runs: Run[] = tests
  .flatMap((test) => Array.from({ length: repeat }, (_, run) => ({ test, run: run + 1 })))
  .filter((_, i) => i % shard.count === shard.index - 1);

let interrupted = false;
const live = new Set<ChildProcess>();
for (const signal of ['SIGINT', 'SIGTERM'] as const) {
  process.on(signal, () => {
    interrupted = true;
    for (const child of live) kill(child, 'SIGTERM');
  });
}

function kill(child: ChildProcess, signal: NodeJS.Signals) {
  try {
    // Detached children lead their own process group (Vite runs under bunx).
    process.kill(-child.pid!, signal);
  } catch {
    child.kill(signal);
  }
}

function exited(child: ChildProcess) {
  return new Promise<number>((resolve) => {
    if (child.exitCode !== null || child.signalCode !== null) resolve(child.exitCode ?? 1);
    else child.once('exit', (code) => resolve(code ?? 1));
  });
}

async function stop(child: ChildProcess) {
  kill(child, 'SIGTERM');
  const timeout = Bun.sleep(5000).then(() => 'timeout' as const);
  if ((await Promise.race([exited(child), timeout])) === 'timeout') kill(child, 'SIGKILL');
  await exited(child);
  live.delete(child);
}

function start(command: string, args: string[], options: { cwd: string; env: NodeJS.ProcessEnv; log?: string }) {
  const output = options.log ? openSync(options.log, 'a') : 'inherit';
  const child = spawn(command, args, {
    cwd: options.cwd,
    env: options.env,
    detached: !!options.log,
    stdio: ['ignore', output, output],
  });
  live.add(child);
  return child;
}

/** Ports handed to running stacks, so no two of their servers get one. */
const claimed = new Set<number>();

/** A free port no running stack holds, claimed until `withStack` ends. */
async function claimPort() {
  for (;;) {
    const port = await new Promise<number>((resolve, reject) => {
      const server = createServer();
      server.once('error', reject);
      server.listen(0, '127.0.0.1', () => {
        const { port } = server.address() as { port: number };
        server.close(() => resolve(port));
      });
    });
    // The OS may hand out a port again once it's closed, before its server binds it.
    if (!claimed.has(port)) {
      claimed.add(port);
      return port;
    }
  }
}

/** The caller's environment without oodi pane variables or shell/editor config. */
function baseEnv() {
  const env = { ...process.env };
  for (const key of Object.keys(env)) if (key.startsWith('OODI_') && key !== 'OODI_TEST_BROWSER') delete env[key];
  delete env.ENV;
  delete env.BASH_ENV;
  // `test-editor` (`test-bin`) is the server's `$EDITOR`.
  delete env.VISUAL;
  env.EDITOR = 'test-editor';
  return env;
}

type Team = 'admin' | 'bootstrap' | undefined;
type StackRun = (url: string, backendUrl: string, token: string, configHome: string, team?: string) => Promise<number>;

/**
 * Team members for a stack at `url`: each a P-256 key pair whose public half
 * `oodi team-seed` enrolls and whose private half tests give the virtual
 * authenticator, with the member's ID as the credential's user handle.
 */
function teamMembers(url: string, team: 'admin' | 'bootstrap') {
  return [
    { name: 'Ada', role: team === 'admin' ? 'admin' : 'member' },
    { name: 'Bob', role: 'member' },
  ].map(({ name, role }) => {
    const id = randomUUID();
    const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
    const jwk = publicKey.export({ format: 'jwk' });
    const credentialId = randomBytes(16);
    return {
      seed: { id, name, role, credential_id: credentialId.toString('base64url'), x: jwk.x, y: jwk.y },
      // CDP's WebAuthn.addCredential, which takes standard base64.
      test: {
        name,
        role,
        id,
        rpId: new URL(url).hostname,
        credentialId: credentialId.toString('base64'),
        privateKey: privateKey.export({ format: 'der', type: 'pkcs8' }).toString('base64'),
        userHandle: Buffer.from(id.replaceAll('-', ''), 'hex').toString('base64'),
      },
    };
  });
}

async function withStack(
  dir: string,
  run: StackRun,
  chatTest: boolean,
  baseConfig: string,
  /** Start the backend again after it exits cleanly (`POST /api/server/shutdown`). */
  restarts: boolean,
  team: Team,
) {
  const backendPort = await claimPort();
  const vitePort = await claimPort();
  try {
    return await withPorts(dir, run, chatTest, baseConfig, restarts, backendPort, vitePort, team);
  } finally {
    claimed.delete(backendPort);
    claimed.delete(vitePort);
  }
}

async function withPorts(
  dir: string,
  run: StackRun,
  chatTest: boolean,
  baseConfig: string,
  restarts: boolean,
  backendPort: number,
  vitePort: number,
  team: Team,
) {
  const token = randomBytes(18).toString('base64url');
  const url = `http://localhost:${vitePort}`;
  const xdg = Object.fromEntries(
    ['CONFIG', 'STATE', 'DATA', 'CACHE'].map((name) => {
      const home = path.join(dir, name.toLowerCase());
      mkdirSync(home, { recursive: true });
      return [`XDG_${name}_HOME`, home];
    }),
  );
  const testBin = path.join(frontend, 'test-bin');
  const backendEnv = baseEnv();
  let serverPath = `${testBin}${path.delimiter}${process.env.PATH}`;
  const shrc = path.join(xdg.XDG_CONFIG_HOME, 'shrc');
  if (chatTest) {
    // Find agy only through the interactive pane shell's PATH.
    delete backendEnv.TERM_PROGRAM;
    const serverBin = path.join(dir, 'server-bin');
    const shellBin = path.join(dir, 'shell-bin');
    mkdirSync(serverBin);
    mkdirSync(shellBin);
    for (const name of readdirSync(testBin)) {
      symlinkSync(path.join(testBin, name), path.join(name === 'agy' ? shellBin : serverBin, name));
    }
    symlinkSync(path.join(testBin, 'lib'), path.join(shellBin, 'lib'));
    symlinkSync(process.execPath, path.join(serverBin, 'bun'));
    serverPath = [serverBin, '/usr/bin', '/bin', '/usr/sbin', '/sbin'].join(path.delimiter);
    writeFileSync(shrc, `if [ "$TERM_PROGRAM" = oodi ]; then export PATH="${shellBin}:$PATH"; fi\n`);
  }
  mkdirSync(path.join(xdg.XDG_CONFIG_HOME, 'oodi'));
  const teamConfig = team ? `[team]\nurl = "${url}"\n` : '';
  writeFileSync(
    path.join(xdg.XDG_CONFIG_HOME, 'oodi', 'config.toml'),
    (chatTest ? `${baseConfig}[chat]\ndefault-agent = "codex"\n` : baseConfig) + teamConfig,
  );
  const members = team ? teamMembers(url, team) : [];
  if (team) {
    const seeded = spawnSync(binary, ['team-seed', '--url', url], {
      env: { ...baseEnv(), ...xdg },
      input: JSON.stringify(members.map((member) => member.seed)),
      encoding: 'utf8',
    });
    if (seeded.status !== 0) throw new Error(`oodi team-seed: ${seeded.stderr}`);
  }
  // Release assets for the sandbox's agent image: files a test writes under
  // `releases` exist; other paths 404. So no stack asks GitHub.
  const releasesDir = path.join(dir, 'releases');
  mkdirSync(releasesDir);
  const releases = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch(request) {
      const file = path.join(releasesDir, decodeURIComponent(new URL(request.url).pathname));
      const found = file.startsWith(releasesDir + path.sep) && existsSync(file);
      return new Response(null, { status: found ? 200 : 404 });
    },
  });
  const launchBackend = () =>
    start(
      binary,
      [
        '--no-browser',
        '--host',
        '127.0.0.1',
        '--port',
        String(backendPort),
        '--shell',
        '/bin/sh',
        '--public-url',
        url,
        '--public-url',
        `http://127.0.0.1:${vitePort}`,
      ],
      {
        cwd: dir,
        env: {
          ...backendEnv,
          ...xdg,
          PATH: serverPath,
          OODI_FAKE_MULTIPASS: path.join(dir, 'multipass'),
          OODI_FAKE_GH: path.join(dir, 'gh'),
          OODI_FAKE_GLAB: path.join(dir, 'glab'),
          OODI_FAKE_GT: path.join(dir, 'gt'),
          OODI_FAKE_AGY: path.join(dir, 'agy'),
          OODI_FAKE_GROK: path.join(dir, 'grok'),
          OODI_FAKE_AGENTS: path.join(dir, 'agents'),
          OODI_FAKE_LSP: path.join(dir, 'lsp'),
          OODI_AUTH_TOKEN: token,
          // Never ask GitHub for releases; tests fake update status.
          OODI_NO_UPDATE_CHECK: '1',
          OODI_AGENT_IMAGE_RELEASES: `http://127.0.0.1:${releases.port}`,
          ENV: shrc,
          GIT_CONFIG_GLOBAL: '/dev/null',
          GIT_CONFIG_NOSYSTEM: '1',
        },
        log: path.join(dir, 'backend.log'),
      },
    );
  let backend = launchBackend();
  let stopping = false;
  const restart = (current: ChildProcess) =>
    void exited(current).then((code) => {
      if (!stopping && !interrupted && code === 0) {
        live.delete(current);
        backend = launchBackend();
        restart(backend);
      }
    });
  if (restarts) restart(backend);
  const vite = start('bunx', ['vite', '--port', String(vitePort), '--strictPort', '--bypass-lock'], {
    cwd: frontend,
    // `VITE_OODI_TEST` installs the page's test hook (`settled`).
    env: { ...baseEnv(), OODI_BACKEND_PORT: String(backendPort), VITE_OODI_TEST: '1' },
    log: path.join(dir, 'vite.log'),
  });
  try {
    const deadline = Date.now() + 60_000;
    for (;;) {
      if (backend.exitCode !== null || vite.exitCode !== null) throw new Error('stack exited during startup');
      // Vite itself must answer, and proxy to this stack's backend (the token is
      // its own): a backend on Vite's port would pass the second check alone.
      try {
        const client = await fetch(`${url}/@vite/client`);
        const vited = client.ok && (await client.text()).includes('[vite]');
        const response = await fetch(`${url}/api/sessions`, { headers: { Authorization: `Bearer ${token}` } });
        if (vited && response.ok) break;
      } catch {}
      if (Date.now() > deadline) throw new Error('stack did not become ready within 60s');
      if (interrupted) return 130;
      await Bun.sleep(200);
    }
    const teamJson = team ? JSON.stringify(members.map((member) => member.test)) : undefined;
    return await run(url, `http://127.0.0.1:${backendPort}`, token, xdg.XDG_CONFIG_HOME, teamJson);
  } finally {
    stopping = true;
    await Promise.all([stop(vite), stop(backend)]);
    releases.stop(true);
  }
}

// WebKit on macOS can't click while the display sleeps ("<html> intercepts
// pointer events"), so wake it and keep it on until this process exits.
if (process.platform === 'darwin') {
  spawn('caffeinate', ['-d', '-u', '-w', String(process.pid)], { stdio: 'ignore' })
    .on('error', () => {})
    .unref();
}

const temp = mkdtempSync(path.join(tmpdir(), 'oodi-browser-test-'));
// Vite's dependency cache is shared, so it's built once before stacks start.
const optimizeLog = path.join(temp, 'vite-optimize.log');
const optimize = start('bunx', ['vite', 'optimize'], { cwd: frontend, env: baseEnv(), log: optimizeLog });
const build = start('cargo', ['build'], { cwd: root, env: process.env });
const [built, optimized] = await Promise.all([exited(build), exited(optimize)]);
live.delete(build);
live.delete(optimize);
if (built !== 0) process.exit(1);
if (optimized !== 0) {
  console.error(readFileSync(optimizeLog, 'utf8'));
  process.exit(1);
}
const binary = path.resolve(root, process.env.CARGO_TARGET_DIR ?? 'target', 'debug', 'oodi');

type Result = { file: string; run: number; ok: boolean; step?: string };
const results: Result[] = [];

/** Where a failed test's output says it stopped: its step, and its line in the test file. */
function failedStep(test: string, output: string) {
  const where = whereStep(output);
  const file = path.basename(test);
  const escaped = file.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const line = new RegExp(`at (?:.*[/\\\\])?${escaped}:(\\d+)`).exec(output)?.[1];
  return line ? `${where} (${file}:${line})` : where;
}

function whereStep(output: string) {
  let current: string | undefined;
  let passed: string | undefined;
  for (const line of output.split('\n')) {
    const match = /^(STEP|PASS) (.+)$/.exec(line.trimEnd());
    if (!match) continue;
    if (match[1] === 'STEP') current = match[2];
    else {
      passed = match[2];
      if (current === passed) current = undefined;
    }
  }
  if (current) return `at step "${current}"`;
  if (passed) return `in the step after "${passed}"`;
  return 'before the first PASS';
}

function label({ test, run }: Run) {
  return repeat > 1 ? `${test} (run ${run}/${repeat})` : test;
}

async function runFile(index: number, entry: Run) {
  const { test } = entry;
  const name = path.basename(test, '.ts');
  const dir = path.join(temp, `${index + 1}-${name}${repeat > 1 ? `-run${entry.run}` : ''}`);
  mkdirSync(dir);
  // Run alone, output streams; otherwise it's printed whole at the end.
  const streaming = jobs === 1;
  const log = path.join(dir, 'test.log');
  if (streaming) console.log(`\n=== ${label(entry)}`);
  const startedAt = Date.now();
  // Motion is off unless the file asks for it, or `OODI_TEST_ANIMATIONS=1` for every file.
  const source = readFileSync(path.resolve(frontend, test), 'utf8');
  const animations = process.env.OODI_TEST_ANIMATIONS === '1' || /^\/\/ browser-test-stack: animations$/m.test(source);
  const baseConfig = animations ? '' : 'animations = false\n';
  const teamLine = /^\/\/ browser-test-stack: team( bootstrap)?$/m.exec(source);
  const team: Team = teamLine ? (teamLine[1] ? 'bootstrap' : 'admin') : undefined;
  let code: number;
  let error = '';
  try {
    code = await withStack(
      dir,
      async (url, backendUrl, token, configHome, teamJson) => {
        const child = spawn('bun', [test], {
          cwd: frontend,
          detached: true,
          stdio: ['ignore', 'pipe', 'pipe'],
          env: {
            ...process.env,
            OODI_TEST_URL: url,
            OODI_TEST_BACKEND_URL: backendUrl,
            OODI_AUTH_TOKEN: token,
            OODI_TEST_CONFIG_HOME: configHome,
            OODI_TEST_MULTIPASS: path.join(dir, 'multipass'),
            OODI_TEST_RELEASES: path.join(dir, 'releases'),
            OODI_TEST_GH: path.join(dir, 'gh'),
            OODI_TEST_GLAB: path.join(dir, 'glab'),
            OODI_TEST_GT: path.join(dir, 'gt'),
            OODI_TEST_AGY: path.join(dir, 'agy'),
            OODI_TEST_GROK: path.join(dir, 'grok'),
            OODI_TEST_AGENTS: path.join(dir, 'agents'),
            OODI_TEST_LSP: path.join(dir, 'lsp'),
            OODI_TEST_TRACES: path.join(dir, 'traces'),
            OODI_TEST_BASE_CONFIG: baseConfig,
            ...(teamJson ? { OODI_TEST_TEAM: teamJson } : {}),
          },
        });
        live.add(child);
        const file = createWriteStream(log);
        for (const [stream, out] of [
          [child.stdout!, process.stdout],
          [child.stderr!, process.stderr],
        ] as const) {
          stream.on('data', (chunk: Buffer) => {
            file.write(chunk);
            if (streaming) out.write(chunk);
          });
        }
        const code = await exited(child);
        // Drain the pipes, but not forever: a process the test left behind may hold them.
        await Promise.race([
          Promise.all(
            [child.stdout!, child.stderr!].map((stream) => new Promise((resolve) => stream.once('close', resolve))),
          ),
          Bun.sleep(2000),
        ]);
        child.stdout!.destroy();
        child.stderr!.destroy();
        await new Promise((resolve) => file.end(resolve));
        live.delete(child);
        return code;
      },
      path.basename(test) === 'chat-browser-test.ts',
      baseConfig,
      path.basename(test) === 'chat-browser-test.ts' || /^\/\/ browser-test-stack: restarts$/m.test(source),
      team,
    );
  } catch (caught) {
    error = String(caught);
    code = 1;
  }
  let output = '';
  try {
    output = readFileSync(log, 'utf8');
  } catch {}
  if (!streaming) {
    console.log(`\n=== ${label(entry)}`);
    process.stdout.write(output);
  }
  if (error) console.error(error);
  const seconds = Math.round((Date.now() - startedAt) / 1000);
  if (code !== 0 && interrupted) {
    console.error(`interrupted ${label(entry)}; stack logs in ${dir}`);
  } else if (code !== 0) {
    const step = error ? `with a stack error (${error})` : failedStep(test, output);
    results.push({ file: test, run: entry.run, ok: false, step });
    console.error(`FAIL ${label(entry)} ${step} (${seconds}s); stack logs in ${dir}`);
    try {
      for (const trace of readdirSync(path.join(dir, 'traces'))) {
        console.error(`  trace: bunx playwright show-trace ${path.join(dir, 'traces', trace)}`);
      }
    } catch {}
  } else {
    results.push({ file: test, run: entry.run, ok: true });
    console.log(`ok ${label(entry)} (${seconds}s)`);
    rmSync(dir, { recursive: true, force: true });
  }
}

let next = 0;
await Promise.all(
  Array.from({ length: Math.min(jobs, runs.length) }, async () => {
    while (!interrupted && next < runs.length) {
      const index = next++;
      await runFile(index, runs[index]);
    }
  }),
);

const failed = results.filter((result) => !result.ok);
if (repeat > 1) {
  console.log('\nRuns per file:');
  for (const test of tests) {
    const mine = results.filter((result) => result.file === test);
    if (!mine.length) continue;
    const bad = mine.filter((result) => !result.ok).sort((a, b) => a.run - b.run);
    const detail = bad.map((result) => `run ${result.run} ${result.step}`).join('; ');
    const line = `  ${bad.length === mine.length ? 'FAIL ' : bad.length ? 'FLAKY' : 'ok   '} ${test}: ${mine.length - bad.length}/${mine.length} passed`;
    (bad.length ? console.error : console.log)(detail ? `${line} (${detail})` : line);
  }
}
if (failed.length || interrupted) {
  if (failed.length) {
    failed.sort((a, b) => a.file.localeCompare(b.file) || a.run - b.run);
    console.error(`\n${failed.length} of ${results.length} runs failed:`);
    for (const result of failed) {
      console.error(`  ${label({ test: result.file, run: result.run })} ${result.step}`);
    }
  }
  process.exit(1);
}
rmSync(temp, { recursive: true, force: true });
console.log(
  repeat > 1
    ? `\nAll ${results.length} runs of ${new Set(results.map((result) => result.file)).size} browser test files passed.`
    : `\nAll ${results.length} browser test files passed.`,
);
