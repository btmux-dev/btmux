/** Notification toasts across clients, and Dismiss all, against the isolated browser-test stack. */
import assert from 'node:assert/strict';
import type { Page } from 'playwright';
import { command, launchBrowser, settled, step, waitForAsync } from './browser-test-utils';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const token = process.env.BTMUX_AUTH_TOKEN;
assert(token, 'BTMUX_AUTH_TOKEN is required');
const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };

const browser = await launchBrowser();
try {
  const errors: string[] = [];
  const open = async () => {
    const context = await browser.newContext({ viewport: { width: 1200, height: 800 } });
    const page = await context.newPage();
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(url);
    await page.getByLabel('Access token').fill(token);
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await waitForAsync(page, async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().terminals.size > 0;
    });
    return page;
  };
  const active = await open();
  const idle = await open();
  const toasts = (page: Page) => page.locator('[data-btm-toast]');
  const dismissAll = (page: Page) => page.locator('[data-btm-dismiss-all]').getByRole('button');

  await step('acknowledging a pane in one client clears its toast in another', async () => {
    const { sessionId, paneId } = await active.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const session = useStore.getState().allSessions[0];
      const window = session.windows[session.active_window];
      return { sessionId: session.id as string, paneId: window.panes[window.active_pane].id as string };
    });
    // The split is selected, so the notified pane isn't focused in either client.
    await command(active, { type: 'split', session_id: sessionId, pane_id: paneId, direction: 'v' });
    await settled(idle);
    // Only one client is in use: the other is unfocused, so it acknowledges nothing.
    await idle.evaluate(() => {
      Object.defineProperty(document, 'hasFocus', { value: () => false, configurable: true });
      window.dispatchEvent(new Event('blur'));
    });
    const notify = (title: string) =>
      fetch(`${url}/api/panes/${paneId}/notify`, {
        method: 'POST',
        headers,
        body: JSON.stringify({ level: 'attention', title, body: 'Needs a look' }),
      }).then((res) => assert(res.ok, `notify: ${res.status}`));
    await notify('First alert');
    await notify('Second alert');
    for (const page of [active, idle]) {
      await toasts(page).filter({ hasText: 'Second alert' }).waitFor({ timeout: 5000 });
      await settled(page);
      // A newer toast of the same pane replaces the older one.
      assert.equal(await toasts(page).count(), 1, 'toasts of one pane stack');
    }
    // The body is beside the card's buttons.
    await active.locator('[data-toast-id]', { has: toasts(active) }).getByRole('button', { name: 'View pane' }).click();
    await toasts(idle).first().waitFor({ state: 'detached', timeout: 5000 });
    await settled(active);
    assert.equal(await toasts(active).count(), 0);
    await idle.evaluate(() => {
      delete (document as { hasFocus?: unknown }).hasFocus;
      window.dispatchEvent(new Event('focus'));
    });
  });

  const notifyAll = async (count: number, tag: string) => {
    for (let i = 0; i < count; i++) {
      const res = await fetch(`${url}/api/notify`, {
        method: 'POST',
        headers,
        // Errors stay until dismissed.
        body: JSON.stringify({ level: 'error', title: `${tag} ${i}` }),
      });
      assert(res.ok, `notify: ${res.status}`);
    }
    await toasts(active).filter({ hasText: `${tag} ${count - 1}` }).waitFor({ timeout: 5000 });
    await settled(active);
  };

  await step('Dismiss all clears shown and queued toasts', async () => {
    await notifyAll(1, 'Lone');
    // absence: one toast has no Dismiss all.
    assert.equal(await dismissAll(active).count(), 0);
    await notifyAll(7, 'Many');
    // Five show; the rest wait.
    assert.equal(await toasts(active).count(), 5);
    const button = dismissAll(active);
    assert.equal(await button.textContent(), 'Dismiss all (8)');
    // Below the stack, inside the window.
    const stack = await toasts(active).first().boundingBox();
    const box = await button.boundingBox();
    assert(stack && box && box.y > stack.y && box.y + box.height <= 800, 'Dismiss all is misplaced');
    await button.click();
    await toasts(active).first().waitFor({ state: 'detached', timeout: 5000 });
    await settled(active);
    assert.equal(await toasts(active).count(), 0, 'queued toasts surfaced');
    assert.equal(await dismissAll(active).count(), 0);
  });

  await step('the dismiss-notifications action clears every toast', async () => {
    await notifyAll(3, 'Action');
    await active.locator('[data-pane-terminal]').first().click();
    await active.keyboard.press('Control+a');
    await active.keyboard.type(':');
    const palette = active.getByRole('dialog');
    await palette.getByRole('combobox').first().fill('dismiss notifications');
    await palette.getByRole('option').first().filter({ hasText: 'Dismiss notifications' }).waitFor();
    await active.keyboard.press('Enter');
    await palette.waitFor({ state: 'detached' });
    await toasts(active).first().waitFor({ state: 'detached', timeout: 5000 });
    await settled(active);
    assert.equal(await toasts(active).count(), 0);
  });

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
