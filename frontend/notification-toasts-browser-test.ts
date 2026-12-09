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
  const open = async (phone = false) => {
    const context = await browser.newContext(
      phone
        ? { viewport: { width: 375, height: 667 }, isMobile: true, hasTouch: true }
        : { viewport: { width: 1200, height: 800 } },
    );
    // While `holdControl` is set, control sockets fail to connect.
    await context.addInitScript(() => {
      const Original = window.WebSocket;
      window.WebSocket = class extends Original {
        constructor(url: string | URL, protocols?: string | string[]) {
          const held = (window as any).holdControl && new URL(url, location.href).pathname === '/ws/control';
          super(held ? 'ws://127.0.0.1:1/' : url, protocols);
          if (!held && new URL(url, location.href).pathname === '/ws/control') (window as any).controlSocket = this;
        }
      };
    });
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
  const setFocused = (page: Page, focused: boolean) =>
    page.evaluate((focused) => {
      if (focused) delete (document as { hasFocus?: unknown }).hasFocus;
      else Object.defineProperty(document, 'hasFocus', { value: () => false, configurable: true });
      window.dispatchEvent(new Event(focused ? 'focus' : 'blur'));
    }, focused);
  const viewPane = (page: Page, text: string) =>
    // The body is beside the card's buttons.
    page
      .locator('[data-toast-id]', { has: toasts(page).filter({ hasText: text }) })
      .getByRole('button', { name: 'View pane' })
      .click();
  let otherPaneId = '';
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
    otherPaneId = await active.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const session = useStore.getState().allSessions[0];
      const window = session.windows[session.active_window];
      return window.panes[window.active_pane].id as string;
    });
    // Only one client is in use: the other is unfocused, so it acknowledges nothing.
    await setFocused(idle, false);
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
    await viewPane(active, 'Second alert');
    await toasts(idle).first().waitFor({ state: 'detached', timeout: 5000 });
    await settled(active);
    assert.equal(await toasts(active).count(), 0);
  });

  await step('a toast acknowledged while a client was away goes on reconnect, despite a newer alert', async () => {
    const notify = (title: string) =>
      fetch(`${url}/api/panes/${otherPaneId}/notify`, {
        method: 'POST',
        headers,
        body: JSON.stringify({ level: 'error', title, body: 'Failed' }),
      }).then((res) => assert(res.ok, `notify: ${res.status}`));
    await notify('Old error');
    for (const page of [active, idle]) await toasts(page).filter({ hasText: 'Old error' }).waitFor({ timeout: 5000 });
    const connected = (page: Page, on: boolean) =>
      waitForAsync(
        page,
        async (on) => {
          const { useStore } = await import('/src/state/store.tsx' as string);
          return (useStore.getState().controlConnectionState === 'connected') === on;
        },
        on,
      );
    await idle.evaluate(() => {
      (window as any).holdControl = true;
      (window as any).controlSocket.close();
    });
    await connected(idle, false);
    // Acknowledged on the active client, which then looks away before the next alert.
    await viewPane(active, 'Old error');
    await settled(active);
    await setFocused(active, false);
    await notify('New error');
    await toasts(active).filter({ hasText: 'New error' }).waitFor({ timeout: 5000 });
    await idle.evaluate(() => ((window as any).holdControl = false));
    await connected(idle, true);
    await settled(idle);
    await toasts(idle).filter({ hasText: 'Old error' }).waitFor({ state: 'detached', timeout: 5000 });
    // Clear the new one everywhere, by looking at its pane.
    await setFocused(active, true);
    await toasts(active).first().waitFor({ state: 'detached', timeout: 5000 });
    await settled(idle);
    await setFocused(idle, true);
  });

  const notifyAll = async (count: number, tag: string, page = active, body?: string) => {
    for (let i = 0; i < count; i++) {
      const res = await fetch(`${url}/api/notify`, {
        method: 'POST',
        headers,
        // Errors stay until dismissed.
        body: JSON.stringify({ level: 'error', title: `${tag} ${i}`, body }),
      });
      assert(res.ok, `notify: ${res.status}`);
    }
    await toasts(page).filter({ hasText: `${tag} ${count - 1}` }).waitFor({ timeout: 5000 });
    await settled(page);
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
    // Above the stack, so a tall stack can't push it off screen.
    const stack = await toasts(active).first().boundingBox();
    const box = await button.boundingBox();
    assert(stack && box && box.y >= 0 && box.y + box.height <= stack.y, 'Dismiss all is misplaced');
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

  await step('Dismiss all from the keyboard gives focus back', async () => {
    await notifyAll(3, 'Focus');
    const terminal = active.locator('textarea[aria-label="Terminal"]:focus');
    await active.locator('[data-pane-terminal]').first().click();
    await terminal.waitFor();
    await dismissAll(active).focus();
    await active.keyboard.press('Enter');
    await toasts(active).first().waitFor({ state: 'detached', timeout: 5000 });
    await settled(active);
    assert.equal(await terminal.count(), 1, 'focus did not return to the terminal');
    await active.keyboard.type('echo focus-came-back');
    await active.waitForFunction(() =>
      [...document.querySelectorAll('[data-pane-terminal]')].some((el) => el.textContent?.includes('focus-came-back')),
    );
  });

  await step('on a short phone screen, Dismiss all stays reachable over tall toasts', async () => {
    const phone = await open(true);
    const long = 'A long error message that wraps onto several lines on a narrow phone screen. '.repeat(3);
    await notifyAll(8, 'Tall', phone, long);
    assert.equal(await toasts(phone).count(), 5);
    const button = dismissAll(phone);
    const box = await button.boundingBox();
    assert(box && box.y >= 0 && box.y + box.height <= 667, `Dismiss all is off screen: ${JSON.stringify(box)}`);
    await button.tap();
    await toasts(phone).first().waitFor({ state: 'detached', timeout: 5000 });
    await settled(phone);
    assert.equal(await toasts(phone).count(), 0, 'queued toasts surfaced');
  });

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
