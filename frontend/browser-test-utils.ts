import { mkdirSync } from 'node:fs';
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

// The stack's trace dir; the stack deletes it with its logs when the file passes.
const traceDir = process.env.BTMUX_TEST_TRACES;
const traceName = path.basename(process.argv[1] ?? 'test', '.ts');
let traces = 0;

/**
 * Launch a browser (headless; Chromium honors `BTMUX_TEST_BROWSER`) whose
 * contexts record a Playwright trace, including those `newPage` makes. Each
 * trace is saved to the stack's `traces` dir when its context or the browser
 * closes, so tests must close the browser in a `finally`. Open one with
 * `bunx playwright show-trace <zip>`. WebKit traces have screenshots but no
 * DOM snapshots.
 */
export async function launchBrowser(type: BrowserType = chromium, options: LaunchOptions = {}): Promise<Browser> {
  const browser = await type.launch({
    headless: true,
    channel: type === chromium ? process.env.BTMUX_TEST_BROWSER : undefined,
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
