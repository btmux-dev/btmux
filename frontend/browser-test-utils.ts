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
  const save = async (context: BrowserContext) => {
    if (!open.delete(context)) return;
    const file = path.join(traceDir, `${traceName}-${type.name()}-${++traces}.zip`);
    await context.tracing.stop({ path: file }).catch(() => {});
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
  // Like Playwright's: the page owns its context.
  browser.newPage = async (...args) => {
    const context = await browser.newContext(...args);
    const page = await context.newPage();
    page.once('close', () => void context.close().catch(() => {}));
    return page;
  };
  const close = browser.close.bind(browser);
  browser.close = async (...args) => {
    await Promise.all([...open].map(save));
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
