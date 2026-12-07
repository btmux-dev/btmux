/**
 * Run each browser test file against its own fresh btmux stack: a debug
 * backend and Vite on free ports, with a random token, `/bin/sh`, and
 * temporary XDG and Git config, so neither the user's config, profiles, shell,
 * nor a running `just dev` affects it. Shells read `shrc` in the config
 * directory (`ENV`) if a test writes one. A fake `multipass` (`test-bin`) logs to
 * the stack's `multipass` directory, and a fake `gh` answers from its `gh`
 * directory. Fake `claude` and `codex` carry out task steps, saving their
 * arguments in its `agents` directory. Its config.toml sets `animations = false`
 * unless the file has a `// browser-test-stack: animations` line or
 * `BTMUX_TEST_ANIMATIONS=1` is set; tests rewrite it with `writeConfig`
 * (`browser-test-utils.ts`), which keeps that. Vite gets `VITE_BTMUX_TEST`, which
 * installs the page's test hook (`settled`, `command`).
 *
 * Usage: bun browser-test-stack.ts [--jobs N] [--shard I/N] [--repeat N]
 *   [--stress] [--results FILE] <test.ts>...
 * `--jobs` runs that many files at once (default `BTMUX_TEST_JOBS`, else 1 in
 * CI and up to 4 by core count elsewhere), printing each file's output when it
 * ends. `--repeat N` runs each file N times, each on a fresh stack, and prints
 * per-file pass counts. `--shard I/N` runs every Nth run, starting with the
 * Ith, so one file's repeats spread over shards. `--stress` (local only) keeps
 * half the cores busy while tests run, so timing races surface. `--results`
 * writes each run's outcome as JSON (`browser-test-summary.ts` merges them).
 *
 * Tests' browsers (`launchBrowser` in `browser-test-utils.ts`) record a
 * Playwright trace per context into the stack's `traces` dir, kept with the
 * stack logs when the file fails. A failure names the step that failed: the
 * last `STEP <name>` (`step()`) without its `PASS <name>`, else the step after
 * the last `PASS <name>`.
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import {
  createWriteStream,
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
  console.error(
    'usage: bun browser-test-stack.ts [--jobs N] [--shard I/N] [--repeat N] [--stress] [--results FILE] <test.ts>...',
  );
  process.exit(2);
}

let jobs =
  Number(process.env.BTMUX_TEST_JOBS) ||
  (process.env.CI ? 1 : Math.min(4, Math.max(1, Math.floor(availableParallelism() / 4))));
let shard = { index: 1, count: 1 };
let repeat = 1;
let stress = false;
let resultsFile: string | undefined;
let tests: string[] = [];
const args = process.argv.slice(2);
for (let i = 0; i < args.length; i++) {
  if (args[i] === '--jobs') jobs = Number(args[++i]);
  else if (args[i] === '--repeat') repeat = Number(args[++i]);
  else if (args[i] === '--stress') stress = true;
  else if (args[i] === '--results') resultsFile = path.resolve(args[++i] ?? usage());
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
if (stress && process.env.CI) usage('--stress is for local runs only');
type Run = { test: string; run: number };
const runs: Run[] = tests
  .flatMap((test) => Array.from({ length: repeat }, (_, run) => ({ test, run: run + 1 })))
  .filter((_, i) => i % shard.count === shard.index - 1);

let interrupted = false;
const live = new Set<ChildProcess>();
for (const signal of ['SIGINT', 'SIGTERM'] as const) {
  process.on(signal, () => {
    interrupted = true;
    stopStress();
    for (const child of live) kill(child, 'SIGTERM');
  });
}

// Busy loops, one per worker; each also exits once its parent is gone.
const STRESS_LOOP = `const parent = ${process.pid}; for (;;) { for (let i = 0; i < 5e7; i++); if (process.ppid !== parent) process.exit(); }`;
const stressWorkers: ChildProcess[] = [];
function startStress() {
  const count = Math.max(1, Math.floor(availableParallelism() / 2));
  for (let i = 0; i < count; i++) {
    stressWorkers.push(spawn(process.execPath, ['-e', STRESS_LOOP], { stdio: 'ignore' }));
  }
  console.log(`Stress: ${count} busy workers (half of ${availableParallelism()} cores).`);
}
function stopStress() {
  for (const worker of stressWorkers.splice(0)) worker.kill('SIGKILL');
}
process.on('exit', stopStress);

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

function freePort() {
  return new Promise<number>((resolve, reject) => {
    const server = createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address() as { port: number };
      server.close(() => resolve(port));
    });
  });
}

/** The caller's environment without btmux pane variables or shell/editor config. */
function baseEnv() {
  const env = { ...process.env };
  for (const key of Object.keys(env)) if (key.startsWith('BTMUX_') && key !== 'BTMUX_TEST_BROWSER') delete env[key];
  delete env.ENV;
  delete env.BASH_ENV;
  // `test-editor` (`test-bin`) is the server's `$EDITOR`.
  delete env.VISUAL;
  env.EDITOR = 'test-editor';
  return env;
}

async function withStack(
  dir: string,
  run: (url: string, backendUrl: string, token: string, configHome: string) => Promise<number>,
  chatTest: boolean,
  baseConfig: string,
) {
  const [backendPort, vitePort] = [await freePort(), await freePort()];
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
    writeFileSync(shrc, `if [ "$TERM_PROGRAM" = btmux ]; then export PATH="${shellBin}:$PATH"; fi\n`);
  }
  mkdirSync(path.join(xdg.XDG_CONFIG_HOME, 'btmux'));
  writeFileSync(
    path.join(xdg.XDG_CONFIG_HOME, 'btmux', 'config.toml'),
    chatTest ? `${baseConfig}[chat]\ndefault-agent = "codex"\n` : baseConfig,
  );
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
          BTMUX_FAKE_MULTIPASS: path.join(dir, 'multipass'),
          BTMUX_FAKE_GH: path.join(dir, 'gh'),
          BTMUX_FAKE_GLAB: path.join(dir, 'glab'),
          BTMUX_FAKE_GT: path.join(dir, 'gt'),
          BTMUX_FAKE_AGY: path.join(dir, 'agy'),
          BTMUX_FAKE_GROK: path.join(dir, 'grok'),
          BTMUX_FAKE_AGENTS: path.join(dir, 'agents'),
          BTMUX_FAKE_LSP: path.join(dir, 'lsp'),
          BTMUX_AUTH_TOKEN: token,
          // Never ask GitHub for releases; tests fake update status.
          BTMUX_NO_UPDATE_CHECK: '1',
          ENV: shrc,
          GIT_CONFIG_GLOBAL: '/dev/null',
          GIT_CONFIG_NOSYSTEM: '1',
        },
        log: path.join(dir, 'backend.log'),
      },
    );
  let backend = launchBackend();
  let stopping = false;
  if (chatTest) {
    const initial = backend;
    void exited(initial).then((code) => {
      if (!stopping && !interrupted && code === 0) {
        live.delete(initial);
        backend = launchBackend();
      }
    });
  }
  const vite = start('bunx', ['vite', '--port', String(vitePort), '--strictPort', '--bypass-lock'], {
    cwd: frontend,
    // `VITE_BTMUX_TEST` installs the page's test hook (`settled`).
    env: { ...baseEnv(), BTMUX_BACKEND_PORT: String(backendPort), VITE_BTMUX_TEST: '1' },
    log: path.join(dir, 'vite.log'),
  });
  try {
    const deadline = Date.now() + 60_000;
    for (;;) {
      if (backend.exitCode !== null || vite.exitCode !== null) throw new Error('stack exited during startup');
      try {
        const response = await fetch(`${url}/api/sessions`, { headers: { Authorization: `Bearer ${token}` } });
        if (response.ok) break;
      } catch {}
      if (Date.now() > deadline) throw new Error('stack did not become ready within 60s');
      if (interrupted) return 130;
      await Bun.sleep(200);
    }
    return await run(url, `http://127.0.0.1:${backendPort}`, token, xdg.XDG_CONFIG_HOME);
  } finally {
    stopping = true;
    await Promise.all([stop(vite), stop(backend)]);
  }
}

const temp = mkdtempSync(path.join(tmpdir(), 'btmux-browser-test-'));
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
const binary = path.resolve(root, process.env.CARGO_TARGET_DIR ?? 'target', 'debug', 'btmux');

type Result = { file: string; run: number; ok: boolean; seconds: number; step?: string; dir?: string };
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
  // Motion is off unless the file asks for it, or `BTMUX_TEST_ANIMATIONS=1` for every file.
  const animations =
    process.env.BTMUX_TEST_ANIMATIONS === '1' ||
    /^\/\/ browser-test-stack: animations$/m.test(readFileSync(path.resolve(frontend, test), 'utf8'));
  const baseConfig = animations ? '' : 'animations = false\n';
  let code: number;
  let error = '';
  try {
    code = await withStack(
      dir,
      async (url, backendUrl, token, configHome) => {
        const child = spawn('bun', [test], {
          cwd: frontend,
          detached: true,
          stdio: ['ignore', 'pipe', 'pipe'],
          env: {
            ...process.env,
            BTMUX_TEST_URL: url,
            BTMUX_TEST_BACKEND_URL: backendUrl,
            BTMUX_AUTH_TOKEN: token,
            BTMUX_TEST_CONFIG_HOME: configHome,
            BTMUX_TEST_MULTIPASS: path.join(dir, 'multipass'),
            BTMUX_TEST_GH: path.join(dir, 'gh'),
            BTMUX_TEST_GLAB: path.join(dir, 'glab'),
            BTMUX_TEST_GT: path.join(dir, 'gt'),
            BTMUX_TEST_AGY: path.join(dir, 'agy'),
            BTMUX_TEST_GROK: path.join(dir, 'grok'),
            BTMUX_TEST_AGENTS: path.join(dir, 'agents'),
            BTMUX_TEST_LSP: path.join(dir, 'lsp'),
            BTMUX_TEST_TRACES: path.join(dir, 'traces'),
            BTMUX_TEST_BASE_CONFIG: baseConfig,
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
    results.push({ file: test, run: entry.run, ok: false, seconds, step, dir });
    console.error(`FAIL ${label(entry)} ${step} (${seconds}s); stack logs in ${dir}`);
    try {
      for (const trace of readdirSync(path.join(dir, 'traces'))) {
        console.error(`  trace: bunx playwright show-trace ${path.join(dir, 'traces', trace)}`);
      }
    } catch {}
  } else {
    results.push({ file: test, run: entry.run, ok: true, seconds });
    console.log(`ok ${label(entry)} (${seconds}s)`);
    rmSync(dir, { recursive: true, force: true });
  }
}

if (stress) startStress();
let next = 0;
await Promise.all(
  Array.from({ length: Math.min(jobs, runs.length) }, async () => {
    while (!interrupted && next < runs.length) {
      const index = next++;
      await runFile(index, runs[index]);
    }
  }),
);
stopStress();

if (resultsFile) writeFileSync(resultsFile, JSON.stringify({ repeat, shard, results }, null, 2));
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
