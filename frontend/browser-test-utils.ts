import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import {
  chromium,
  type Browser,
  type BrowserContext,
  type BrowserType,
  type LaunchOptions,
  type Page,
} from 'playwright';

/**
 * Poll `predicate` in the page until it returns a truthy value.
 * `page.waitForFunction` treats a returned Promise as truthy, so it can't wait
 * on async predicates (e.g. ones that import app modules). Errors, including
 * those from navigations replacing the page context, count as falsy.
 */
export async function waitForAsync<Arg, R>(
  page: Page,
  predicate: (arg: Arg) => Promise<R> | R,
  arg?: Arg,
  timeout = 30_000,
): Promise<R> {
  const deadline = Date.now() + timeout;
  let lastError: unknown;
  for (;;) {
    try {
      const value = (await page.evaluate(predicate as any, arg)) as R;
      if (value) return value;
    } catch (error) {
      lastError = error;
    }
    if (Date.now() > deadline) {
      throw new Error(
        `waitForAsync timed out after ${timeout}ms${lastError ? ` (last error: ${lastError})` : ''}: ${predicate}`,
      );
    }
    await page.waitForTimeout(50);
  }
}

/**
 * Poll `predicate` in the test process until it returns a truthy value, for
 * conditions outside the page (files, REST replies, logs). The one sleep loop
 * the browser test lint (`scripts/lint-browser-tests.ts`) allows.
 */
export async function poll<R>(
  predicate: () => Promise<R> | R,
  {
    timeout = 10_000,
    interval = 50,
    message,
  }: { timeout?: number; interval?: number; message?: string | (() => string) } = {},
): Promise<R> {
  const deadline = Date.now() + timeout;
  for (;;) {
    const value = await predicate();
    if (value) return value;
    if (Date.now() > deadline)
      throw new Error(
        `poll timed out after ${timeout}ms: ${(typeof message === 'function' ? message() : message) ?? predicate}`,
      );
    await Bun.sleep(interval);
  }
}

type TestHook = {
  connected(): boolean;
  request(msg: { type: string; [key: string]: unknown }): Promise<string | null>;
};

/**
 * Wait until the page has caught up and stopped moving: every command it sent
 * has its result, and every broadcast before them is applied (a ping on its
 * control socket, whose result the server sends after them), React has
 * committed, and no finite, time-based animation runs. Use after an action, a REST call,
 * or an `update_config` command, instead of a sleep. `writeConfig` reloads
 * through the file watcher, later: wait for the config field in the store.
 */
export async function settled(page: Page, timeout = 30_000) {
  await waitForAsync(
    page,
    async () => {
      const hook = (window as unknown as { __oodiTest?: TestHook }).__oodiTest;
      // Requests on a closed socket fail with a toast.
      if (!hook?.connected()) return false;
      const answered = await Promise.race([
        hook.request({ type: 'ping' }).then((error) => error === null),
        new Promise<boolean>((resolve) => setTimeout(() => resolve(false), 3000)),
      ]);
      if (!answered) return false;
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      // Endless and scroll-driven ones never finish.
      return !document
        .getAnimations()
        .some(
          (animation) =>
            animation.playState === 'running' &&
            animation.timeline instanceof DocumentTimeline &&
            animation.effect?.getTiming().iterations !== Infinity,
        );
    },
    undefined,
    timeout,
  );
}

/**
 * Send a control command on the page's socket and wait for its result, whose
 * broadcasts the page has applied by then. Throws the command's error.
 */
export async function command(page: Page, msg: { type: string; [key: string]: unknown }) {
  await waitForAsync(page, () => !!(window as unknown as { __oodiTest?: TestHook }).__oodiTest?.connected());
  const error = await page.evaluate(
    (msg) => (window as unknown as { __oodiTest: TestHook }).__oodiTest.request(msg),
    msg,
  );
  if (error) throw new Error(`${msg.type} failed: ${error}`);
}

/**
 * Write the stack's config.toml: `toml` after the stack's base settings
 * (`animations = false` unless the file opts in), which `toml` may override.
 */
export function writeConfig(toml: string) {
  const home = process.env.OODI_TEST_CONFIG_HOME;
  if (!home) throw new Error('OODI_TEST_CONFIG_HOME is not set');
  const base = (process.env.OODI_TEST_BASE_CONFIG ?? '').split('\n').filter((line) => {
    const key = /^([\w-]+)\s*=/.exec(line)?.[1];
    return line && !(key && new RegExp(`^${key}\\s*=`, 'm').test(toml.split(/^\[/m)[0]));
  });
  writeFileSync(path.join(home, 'oodi', 'config.toml'), [...base, toml].join('\n'));
}

// The stack's trace dir; the stack deletes it with its logs when the file passes.
const traceDir = process.env.OODI_TEST_TRACES;
const traceName = path.basename(process.argv[1] ?? 'test', '.ts');
let traces = 0;

/**
 * Launch a browser (headless; Chromium honors `OODI_TEST_BROWSER`) whose
 * contexts record a Playwright trace, including those `newPage` makes. Each
 * trace is saved to the stack's `traces` dir when its context or the browser
 * closes, so tests must close the browser in a `finally`. Open one with
 * `bunx playwright show-trace <zip>`. WebKit traces have screenshots but no
 * DOM snapshots.
 */
export async function launchBrowser(type: BrowserType = chromium, options: LaunchOptions = {}): Promise<Browser> {
  const browser = await type.launch({
    headless: true,
    channel: type === chromium ? process.env.OODI_TEST_BROWSER : undefined,
    ...options,
  });
  if (!traceDir) return browser;
  mkdirSync(traceDir, { recursive: true });
  const open = new Set<BrowserContext>();
  // One save per context; the browser waits for every save before it closes.
  const saves = new Map<BrowserContext, Promise<void>>();
  const save = (context: BrowserContext) => {
    let saving = saves.get(context);
    if (!saving) {
      if (!open.delete(context)) return Promise.resolve();
      const file = path.join(traceDir, `${traceName}-${type.name()}-${++traces}.zip`);
      saving = context.tracing.stop({ path: file }).catch(() => {});
      saves.set(context, saving);
    }
    return saving;
  };
  const newContext = browser.newContext.bind(browser);
  browser.newContext = async (...args) => {
    const context = await newContext(...args);
    // DOM snapshots break mobile-browser-test.ts in WebKit (its minimap never shows).
    const snapshots = type.name() !== 'webkit';
    await context.tracing.start({ screenshots: true, snapshots, title: traceName });
    open.add(context);
    const close = context.close.bind(context);
    context.close = async (...closeArgs) => {
      await save(context);
      return close(...closeArgs);
    };
    return context;
  };
  // Like Playwright's: the page owns its context, and closing it closes the context.
  browser.newPage = async (...args) => {
    const context = await browser.newContext(...args);
    let page: Page;
    try {
      page = await context.newPage();
    } catch (error) {
      await context.close().catch(() => {});
      throw error;
    }
    const closeContext = () => context.close().catch(() => {});
    const closePage = page.close.bind(page);
    page.close = async (...closeArgs) => {
      await closePage(...closeArgs);
      // With `runBeforeUnload` the page may stay open; the close event handles it.
      if (!closeArgs[0]?.runBeforeUnload) await closeContext();
    };
    // A page closing itself (`window.close()`).
    page.once('close', () => void closeContext());
    return page;
  };
  const close = browser.close.bind(browser);
  browser.close = async (...args) => {
    await Promise.all([...[...open].map(save), ...saves.values()]);
    return close(...args);
  };
  return browser;
}

/**
 * Run one named step: prints `STEP <name>` before and `PASS <name>` after,
 * so the stack names it when it fails.
 */
export async function step<T>(name: string, run: () => Promise<T> | T): Promise<T> {
  console.log(`STEP ${name}`);
  const value = await run();
  console.log(`PASS ${name}`);
  return value;
}

/** A team member a `// browser-test-stack: team` stack seeded. */
export type TeamMember = {
  name: string;
  role: 'admin' | 'member';
  id: string;
  rpId: string;
  credentialId: string;
  privateKey: string;
  userHandle: string;
};

/** The stack's team members, by name (Ada, Bob). */
export function teamMembers(): Record<string, TeamMember> {
  const json = process.env.OODI_TEST_TEAM;
  if (!json) throw new Error('OODI_TEST_TEAM is not set: add a `// browser-test-stack: team` line');
  return Object.fromEntries((JSON.parse(json) as TeamMember[]).map((member) => [member.name, member]));
}

/**
 * Gives `page` a virtual authenticator (Chromium only), holding `member`'s
 * passkey if given; returns its ID.
 */
export async function addAuthenticator(page: Page, member?: TeamMember): Promise<string> {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', {
    options: {
      protocol: 'ctap2',
      transport: 'internal',
      hasResidentKey: true,
      hasUserVerification: true,
      isUserVerified: true,
      automaticPresenceSimulation: true,
    },
  });
  if (member) {
    await cdp.send('WebAuthn.addCredential', {
      authenticatorId,
      credential: {
        credentialId: member.credentialId,
        isResidentCredential: true,
        rpId: member.rpId,
        privateKey: member.privateKey,
        userHandle: member.userHandle,
        signCount: 0,
      },
    });
  }
  return authenticatorId;
}

/** A new page signed in as `member` with their passkey, showing the app at `url`. */
export async function signInAs(browser: Browser, url: string, member: TeamMember): Promise<Page> {
  const context = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const page = await context.newPage();
  await addAuthenticator(page, member);
  await page.goto(url);
  await page.getByRole('button', { name: 'Sign in with a passkey' }).click();
  await page.getByLabel('Terminal').first().waitFor({ state: 'attached', timeout: 15_000 });
  return page;
}
