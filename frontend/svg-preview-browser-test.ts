/** Run with `bun browser-test-stack.ts svg-preview-browser-test.ts`. */
import assert from 'node:assert/strict';
import { chromium, webkit } from 'playwright';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { Page } from 'playwright';
import { launchBrowser, waitForAsync } from './browser-test-utils';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
assert(token, 'OODI_AUTH_TOKEN is required');
const dir = mkdtempSync(path.join(tmpdir(), 'oodi svg preview '));
const svg = (attrs: string, body: string) =>
  `<svg xmlns="http://www.w3.org/2000/svg" ${attrs}><rect width="100" height="50" fill="red"/>${body}</svg>`;
writeFileSync(path.join(dir, 'a-viewbox.svg'), svg('viewBox="0 0 100 50"', ''));
writeFileSync(path.join(dir, 'b-sized.svg'), svg('width="40" height="20" viewBox="0 0 100 50"', '\n<!-- needle -->\n'));
writeFileSync(
  path.join(dir, 'c-script.svg'),
  svg(
    'viewBox="0 0 100 50"',
    '<animate attributeName="x" dur="0.01s" onbegin="window.pwned=1"/><script>window.pwned=1</script><rect onload="window.pwned=1"/>',
  ),
);
writeFileSync(
  path.join(dir, 'd-style.svg'),
  svg('viewBox="0 0 100 50"', '<style>body, * { outline: 5px solid rgb(1, 2, 3) !important; }</style>'),
);
// Past the 512 KiB the file browser reads, so only the image has its end.
writeFileSync(path.join(dir, 'e-large.svg'), svg('viewBox="0 0 100 50"', `<!-- ${'x'.repeat(530_000)} -->`));
// Not UTF-8, so there is no source to show.
writeFileSync(
  path.join(dir, 'f-utf16.svg'),
  Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(svg('viewBox="0 0 100 50"', ''), 'utf16le')]),
);
writeFileSync(path.join(dir, 'g-broken.svg'), '<svg xmlns="http://www.w3.org/2000/svg"><rect');
const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };
const response = await fetch(`${url}/api/sessions`, {
  method: 'POST',
  headers,
  body: JSON.stringify({ name: `svg-${Date.now()}` }),
});
assert(response.ok);
const session = await response.json();
const snapshot = await (await fetch(`${url}/api/sessions/${session.id}`, { headers })).json();
const pane = snapshot.windows[0].panes[0].id;

/** Waits for the preview's image of `name` to load, and returns its rendered size. */
async function shownImage(page: Page, name: string) {
  const image = page.getByRole('group', { name: 'File preview' }).locator(`img[alt$="/${name}"]`);
  await image.waitFor();
  await waitForAsync(
    page,
    (name) => {
      const img = document.querySelector<HTMLImageElement>(`[aria-label="File preview"] img[alt$="/${name}"]`);
      return !!img && img.complete && img.naturalWidth > 0;
    },
    name,
  );
  return image.evaluate((img) => img.getBoundingClientRect().toJSON() as DOMRect);
}

try {
  for (const engine of [chromium, webkit]) {
    const browser = await launchBrowser(engine);
    const page = await (await browser.newContext({ viewport: { width: 1440, height: 900 } })).newPage();
    try {
      const errors: string[] = [];
      page.on('pageerror', (error) => errors.push(error.message));
      await page.goto(`${url}/s/${encodeURIComponent(session.name)}`);
      await page.getByLabel('Access token').fill(token);
      await page.getByRole('button', { name: 'Connect', exact: true }).click();
      await waitForAsync(page, async () => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        return !!useStore.getState().config;
      });
      const outline = () => page.evaluate(() => getComputedStyle(document.body).outlineColor);
      const outlineBefore = await outline();
      await page.evaluate(
        async ({ pane, dir }) => {
          const { useStore } = await import('/src/state/store.tsx' as string);
          useStore.getState().setFileBrowserOpen(true, dir, pane, 'files');
        },
        { pane, dir },
      );
      await page.getByText('d-style.svg', { exact: true }).first().waitFor();
      await page
        .getByRole('button', { name: 'Close file browser' })
        .evaluate((button) => (button.closest('[tabindex="-1"]') as HTMLElement).focus());

      // Only a viewBox: fills the preview, not 0×0.
      const viewBox = await shownImage(page, 'a-viewbox.svg');
      assert(viewBox.width > 100 && viewBox.height > 100, `viewBox-only SVG is ${viewBox.width}×${viewBox.height}`);

      // `v` shows the source and back.
      await page.getByText('svg: rendered').waitFor();
      await page.keyboard.press('v');
      await page.locator('[data-preview-viewport]').getByText('viewBox').first().waitFor();
      await page.keyboard.press('v');
      await shownImage(page, 'a-viewbox.svg');

      await page.keyboard.press('j');
      const sized = await shownImage(page, 'b-sized.svg');
      assert(sized.width > 0 && sized.height > 0);

      // Script in an SVG never runs.
      await page.keyboard.press('j');
      await shownImage(page, 'c-script.svg');
      // absence: the animation would have begun.
      await new Promise((resolve) => setTimeout(resolve, 300));
      assert.equal(await page.evaluate(() => 'pwned' in window), false);

      // Its styles stay inside it.
      await page.keyboard.press('j');
      await shownImage(page, 'd-style.svg');
      assert.equal(await outline(), outlineBefore);
      assert.notEqual(await outline(), 'rgb(1, 2, 3)');

      // A large SVG shows whole.
      await page.keyboard.press('j');
      await shownImage(page, 'e-large.svg');

      // No source toggle without UTF-8 source.
      await page.keyboard.press('j');
      await shownImage(page, 'f-utf16.svg');
      assert.equal(await page.getByText('svg: rendered').count(), 0);
      await page.keyboard.press('v');
      await shownImage(page, 'f-utf16.svg');

      // A broken SVG says so.
      await page.keyboard.press('j');
      await page.getByText('Cannot preview image').waitFor();

      // Content search shows the matching line of the source.
      await page.keyboard.press('s');
      await page.getByPlaceholder('Search content…').fill('needle');
      await page.locator('.file-preview-scroll [data-preview-viewport]').getByText('needle').first().waitFor();
      assert.equal(await page.locator('[aria-label="File preview"] img').count(), 0);
      assert.deepEqual(errors, []);
    } finally {
      await browser.close();
    }
  }
  console.log('svg preview browser test passed');
} finally {
  rmSync(dir, { recursive: true, force: true });
  await fetch(`${url}/api/sessions/${session.id}`, { method: 'DELETE', headers }).catch(() => {});
}
