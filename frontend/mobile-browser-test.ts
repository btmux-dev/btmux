/** Touch-device regressions (key bar, swipes, narrow layout) in WebKit with iPhone emulation. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { devices, webkit, type Page, type WebSocketRoute } from 'playwright';
import { launchBrowser, poll, settled, waitForAsync } from './browser-test-utils';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const token = process.env.OODI_AUTH_TOKEN;
assert(token, 'OODI_AUTH_TOKEN is required');
const api = (path: string, init: RequestInit = {}) =>
  fetch(url + path, { ...init, headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' } });

async function sessionWindows(): Promise<{ zoomed_pane: string | null }[]> {
  const [session] = await (await api('/api/sessions')).json();
  return (await (await api(`/api/sessions/${session.id}`)).json()).windows;
}

async function until(check: () => boolean, message: string) {
  await poll(check, { message });
}

// The first terminal's grid, the active pane's at startup.
async function termSize(page: Page): Promise<number[]> {
  return page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    const term = state.terminals.get(state.getActivePaneId(state.allSessions[0].id));
    return [term.cols, term.rows];
  });
}

async function waitForSize(page: Page, size: number[], message: string) {
  await waitForAsync(
    page,
    async (size) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const state = useStore.getState();
      const term = state.terminals.get(state.getActivePaneId(state.allSessions[0].id));
      return term?.cols === size[0] && term?.rows === size[1];
    },
    size,
  ).catch(async () => assert.fail(`${message}: ${await termSize(page)}, not ${size}`));
}

// The phone owns the size: the other viewer follows its grid, not its own.
async function waitForOwner(phone: Page, other: Page, otherSize: number[], message: string) {
  let sizes: number[][] = [];
  await poll(async () => {
    sizes = [await termSize(phone), await termSize(other)];
    return sizes[0].join() === sizes[1].join() && sizes[0].join() !== otherSize.join();
  }).catch(() => assert.fail(`${message}: the phone is ${sizes[0]}, the other viewer ${sizes[1]}`));
}

async function connect(page: Page) {
  await page.goto(url);
  await page.getByLabel('Access token').fill(token!);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().terminals.size > 0;
  });
}

// Records the active pane's input bytes as a string.
async function recordInput(page: Page) {
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    const session = state.allSessions[0];
    const term = state.terminals.get(state.getActivePaneId(session.id));
    const record = window as unknown as { input: string; term: unknown };
    record.input = '';
    record.term = term;
    term.onData((bytes: Uint8Array) => (record.input += new TextDecoder().decode(bytes)));
  });
}

async function takeInput(page: Page) {
  return page.evaluate(() => {
    const record = window as unknown as { input: string };
    const input = record.input;
    record.input = '';
    return input;
  });
}

async function write(page: Page, data: string) {
  await page.evaluate((data) => {
    (window as unknown as { term: { write(data: string): void } }).term.write(data);
  }, data);
}

const browser = await launchBrowser(webkit);
try {
  const desktop = await browser.newPage({ viewport: { width: 1200, height: 800 } });
  await connect(desktop);
  assert.equal(await desktop.getByRole('button', { name: 'Esc', exact: true }).count(), 0);

  // The tailnet popover's QR code and copied link sign a device in once, without the token.
  await desktop.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().setTailscale({ state: 'serving', url: location.origin });
    // WebKit grants tests no clipboard; keep what the page writes.
    const copied: string[] = ((window as any).copied = []);
    Object.defineProperty(navigator.clipboard, 'write', {
      value: async (items: ClipboardItem[]) => copied.push(await (await items[0].getType('text/plain')).text()),
    });
  });
  let pairRequests = 0;
  desktop.on('request', (request) => request.url().endsWith('/api/pair') && pairRequests++);
  await desktop.getByRole('button', { name: 'Tailnet', exact: true }).waitFor();
  assert.equal(pairRequests, 0);
  const issued = desktop.waitForResponse((response) => response.url().endsWith('/api/pair'));
  await desktop.getByRole('button', { name: 'Tailnet', exact: true }).click();
  const { code } = await (await issued).json();
  await desktop.locator('svg.bg-white path').waitFor();
  // Each copy issues its own code, so a scanned QR code is never copied.
  const copyLink = desktop.getByRole('button', { name: 'Copy sign-in link', exact: true });
  const copied = () => desktop.evaluate(() => (window as any).copied as string[]);
  await copyLink.click();
  await copyLink.click();
  await desktop.waitForFunction(() => (window as any).copied.length === 2);
  const [link, other] = await copied();
  assert.match(link, new RegExp(`^${url}/pair\\?code=[0-9a-f]+$`));
  assert.notEqual(link, other);
  assert.ok(!link.endsWith(code) && !other.endsWith(code));
  await desktop.close();
  const pairing = await browser.newContext({ ...devices['iPhone 15'] });
  // Fetching the link, as a chat's link preview does, leaves it usable.
  for (let i = 0; i < 2; i++) {
    const preview = await pairing.request.get(link, { maxRedirects: 0 });
    assert.equal(preview.status(), 200);
    assert.equal(preview.headers()['set-cookie'], undefined);
  }
  const paired = await pairing.newPage();
  await paired.goto(link);
  await paired.getByRole('button', { name: 'Sign in' }).click();
  await waitForAsync(paired, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().terminals.size > 0;
  });
  assert.equal((await paired.goto(link))!.status(), 401);
  await pairing.close();

  // A link from another site (a web QR scanner) signs in too: the sign-in
  // post comes from this site, so SameSite=Strict sends the cookie after it.
  const backend = process.env.OODI_TEST_BACKEND_URL ?? 'http://127.0.0.1:8044';
  const scanning = await browser.newContext({ ...devices['iPhone 15'] });
  const scanner = await scanning.newPage();
  await scanner.route('https://scanner.test/', (route) =>
    route.fulfill({ contentType: 'text/html', body: `<a href="${backend}/pair?code=${code}">open</a>` }),
  );
  await scanner.goto('https://scanner.test/');
  await scanner.getByRole('link', { name: 'open' }).click();
  const app = scanner.waitForResponse((response) => response.url() === `${backend}/`);
  await scanner.getByRole('button', { name: 'Sign in' }).click();
  // The redirect carries the cookie and is let in: 200, or 404 when a build of
  // the checkout has emptied `frontend/dist`, which a debug server reads from disk.
  const landed = await app;
  assert.match((await landed.request().headerValue('cookie')) ?? '', /(^|; )oodi_auth_\d+=/);
  assert.ok([200, 404].includes(landed.status()), `landed with ${landed.status()}`);
  await scanning.close();

  const context = await browser.newContext({ ...devices['iPhone 15'] });
  const page = await context.newPage();
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.stack || error.message));
  // Model the server coalescing ownership updates when two viewers claim in succession.
  let coalesceOwnership = false;
  let coalescedOwner: boolean | undefined;
  // Open pane sockets, to drop them, and replays finished.
  const paneSockets: { close(): Promise<void> }[] = [];
  let replays = 0;
  // Resize frames the page sent, by pane.
  const resizes = new Map<string, string[]>();
  await page.routeWebSocket(/\/ws\/pane\//, (socket) => {
    const server = socket.connectToServer();
    paneSockets.push(socket, server);
    const pane = new URL(socket.url()).pathname.split('/').pop()!;
    socket.onMessage((message) => {
      if (typeof message === 'string' && JSON.parse(message).type === 'resize') {
        const { cols, rows } = JSON.parse(message);
        resizes.set(pane, [...(resizes.get(pane) ?? []), `${cols}x${rows}`]);
      }
      server.send(message);
    });
    server.onMessage((message) => {
      if (typeof message === 'string' && JSON.parse(message).type === 'ready') replays++;
      if (coalesceOwnership && typeof message === 'string') {
        const frame = JSON.parse(message);
        if (frame.type === 'owner') {
          coalescedOwner = frame.owner;
          return;
        }
      }
      socket.send(message);
    });
  });
  // A wider viewer owns the pane's size; the phone takes it once shown, without input.
  const owner = await browser.newPage({ viewport: { width: 1200, height: 800 } });
  await connect(owner);
  await waitForAsync(owner, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    return state.terminals.get(state.getActivePaneId(state.allSessions[0].id))?.cols > 100;
  });
  const ownerSize = await termSize(owner);
  await connect(page);
  await waitForOwner(page, owner, ownerSize, 'the phone took the size after its replay');
  const fitHere = page.getByRole('button', { name: 'Fit to this screen' });
  // One-pane mode claims instead of offering to fit.
  assert.equal(await fitHere.count(), 0);
  // The viewer in use claims back; the idle phone leaves it, with no button.
  await owner.locator('textarea[aria-label="Terminal"]').first().press('Shift');
  await waitForSize(page, ownerSize, 'the owner claimed back');
  // absence: the idle phone doesn't claim it back.
  await page.waitForTimeout(500);
  assert.deepEqual(await termSize(page), ownerSize, 'the idle phone took the size back');
  assert.equal(await fitHere.count(), 0);
  // Blur, then focus after a frame, so the page renders in between as it would.
  const focusPhone = async () => {
    await page.evaluate(async () => {
      Object.defineProperty(document, 'hasFocus', { value: () => false, configurable: true });
      window.dispatchEvent(new Event('blur'));
      await new Promise(requestAnimationFrame);
    });
    await page.evaluate(() => {
      delete (document as { hasFocus?: unknown }).hasFocus;
      window.dispatchEvent(new Event('focus'));
    });
  };
  // Regaining focus is a shown event, even if the phone never learned about a brief claim.
  coalesceOwnership = true;
  await focusPhone();
  await waitForOwner(page, owner, ownerSize, 'the phone took the size on focus');
  await until(() => coalescedOwner === true, 'the server did not report the phone claiming');
  await owner.locator('textarea[aria-label="Terminal"]').first().press('Shift');
  await waitForSize(page, ownerSize, 'the owner claimed back before the phone received its ownership update');
  await until(() => coalescedOwner === false, 'the server did not report the desktop claiming back');
  coalesceOwnership = false;
  await focusPhone();
  await waitForOwner(page, owner, ownerSize, 'the phone claimed on the next focus after coalesced ownership updates');
  // A page that has lost focus doesn't claim.
  await owner.locator('textarea[aria-label="Terminal"]').first().press('Shift');
  await waitForSize(page, ownerSize, 'the owner claimed back');
  await page.evaluate(() => {
    Object.defineProperty(document, 'hasFocus', { value: () => false, configurable: true });
    window.dispatchEvent(new Event('focus'));
    document.dispatchEvent(new Event('visibilitychange'));
  });
  // absence: an unfocused phone doesn't claim.
  await page.waitForTimeout(500);
  assert.deepEqual(await termSize(page), ownerSize, 'an unfocused phone took the size');
  // The visibility guard also applies when the document reports focus.
  await page.evaluate(() => {
    Object.defineProperty(document, 'hidden', { value: true, configurable: true });
    Object.defineProperty(document, 'visibilityState', { value: 'hidden', configurable: true });
    delete (document as { hasFocus?: unknown }).hasFocus;
    window.dispatchEvent(new Event('focus'));
  });
  // absence: a hidden phone doesn't claim.
  await page.waitForTimeout(500);
  assert.deepEqual(await termSize(page), ownerSize, 'a hidden phone took the size');
  await page.evaluate(() => {
    delete (document as { hidden?: unknown }).hidden;
    delete (document as { visibilityState?: unknown }).visibilityState;
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await waitForOwner(page, owner, ownerSize, 'the phone took the size when it became visible');
  await owner.locator('textarea[aria-label="Terminal"]').first().press('Shift');
  await waitForSize(page, ownerSize, 'the owner claimed back');
  // A reconnect isn't a shown event: an idle follower stays one, an owner takes the size back.
  const reconnect = async () => {
    const before = replays;
    await Promise.all(paneSockets.splice(0).map((socket) => socket.close()));
    await until(() => replays > before, 'the phone did not reconnect');
  };
  await reconnect();
  // absence: an idle follower doesn't claim on reconnect.
  await page.waitForTimeout(500);
  assert.deepEqual(await termSize(page), ownerSize, 'the idle phone took the size on reconnect');
  await focusPhone();
  await waitForOwner(page, owner, ownerSize, 'the phone took the size on focus');
  await reconnect();
  await waitForOwner(page, owner, ownerSize, 'the phone took the size back after a reconnect');
  await owner.locator('textarea[aria-label="Terminal"]').first().press('Shift');
  await waitForSize(page, ownerSize, 'the owner claimed back');
  const keys = (name: string) => page.getByRole('button', { name, exact: true });
  // Phones have no key bar or status bar: the Keys button opens the keys, which stay open.
  await keys('Keys').tap();
  await keys('Esc').waitFor();
  assert.equal(await page.getByRole('toolbar', { name: 'Terminal controls' }).count(), 0);
  // Split layouts on touchscreens (tablets) still offer to fit.
  const portrait = page.viewportSize()!;
  await page.setViewportSize({ width: 1000, height: 800 });
  // Glass, so the terminal's text doesn't show through it.
  const fitStyle = await fitHere.evaluate((button) => {
    const style = getComputedStyle(button);
    const probe = document.createElement('canvas').getContext('2d')!;
    probe.fillStyle = style.backgroundColor;
    probe.fillRect(0, 0, 1, 1);
    return { alpha: probe.getImageData(0, 0, 1, 1).data[3] / 255, blur: style.webkitBackdropFilter };
  });
  assert(fitStyle.alpha >= 0.8, `the fit button's background is ${fitStyle.alpha} opaque`);
  assert.match(fitStyle.blur, /^blur\(/);
  await fitHere.tap();
  await fitHere.waitFor({ state: 'detached' });
  await waitForOwner(page, owner, ownerSize, 'the tablet took the size on request');
  await page.setViewportSize(portrait);
  await owner.close();
  await keys('Keys').waitFor();
  if (!(await keys('Esc').isVisible())) await keys('Keys').tap();
  await keys('Esc').waitFor();

  // The app fits the visual viewport.
  const fit = await page.evaluate(() => ({
    root: document.getElementById('root')!.getBoundingClientRect().height,
    viewport: window.visualViewport!.height,
  }));
  assert.equal(Math.round(fit.root), Math.round(fit.viewport));
  // The buttons stay above the keyboard, which shrinks the visual viewport.
  const setViewportHeight = (height: string) =>
    page.evaluate((height) => document.documentElement.style.setProperty('--btm-viewport-height', height), height);
  // A dock menu's sheet keeps its own row size: the dock's button sizing (44px, 40px when compact)
  // stops at the sheet, and each label stays level with its icon.
  const checkChatSheet = async (size: number) => {
    const chatButton = page.getByRole('toolbar', { name: 'Quick actions' }).getByRole('button', { name: 'Chat' });
    const chatBox = (await chatButton.boundingBox())!;
    assert.deepEqual([chatBox.width, chatBox.height], [size, size], `dock buttons are ${size}px`);
    await chatButton.tap();
    const chatSheet = page.locator('[data-phone-dock] dialog[open]');
    await chatSheet.getByRole('button', { name: 'Claude Code' }).waitFor();
    await settled(page);
    // Each row is an icon beside its action button, which holds the label.
    const rows = await chatSheet.evaluate((sheet) =>
      [...sheet.querySelectorAll('button')]
        .filter((button) => button.textContent?.trim())
        .map((button) => {
          let row: Element = button;
          while (!row.querySelector('svg') && row.parentElement && row !== sheet) row = row.parentElement;
          const icon = row.querySelector('svg')!.getBoundingClientRect();
          const label = button.querySelector('span')!.getBoundingClientRect();
          return {
            name: button.textContent!.trim(),
            height: button.getBoundingClientRect().height,
            offIcon: Math.abs(label.top + label.height / 2 - (icon.top + icon.height / 2)),
          };
        }),
    );
    assert(rows.length > 0, 'the sheet has rows');
    for (const row of rows) {
      assert(row.height < size, `${row.name}: the row is ${row.height}px tall, as tall as a ${size}px dock button`);
      assert(row.offIcon <= 2, `${row.name}: the label is ${row.offIcon}px off the icon's center`);
    }
    await page.keyboard.press('Escape');
    await chatSheet.waitFor({ state: 'detached' });
  };
  // An armed Ctrl stays armed as the dock compacts.
  await keys('Ctrl').tap();
  await setViewportHeight('300px');
  // The dock compacts to one row, so the terminal keeps usable rows.
  const terminalHeight = () =>
    page.evaluate(() =>
      Math.max(
        ...[...document.querySelectorAll('[data-pane-terminal]')]
          .filter((element) => element.checkVisibility())
          .map((element) => element.getBoundingClientRect().height),
      ),
    );
  await page
    .waitForFunction(
      () =>
        Math.max(
          ...[...document.querySelectorAll('[data-pane-terminal]')]
            .filter((element) => element.checkVisibility())
            .map((element) => element.getBoundingClientRect().height),
        ) >= 150,
    )
    .catch(async () => assert.fail(`the terminal is ${await terminalHeight()}px tall at 300px`));
  const hide = (await keys('Hide keyboard').boundingBox())!;
  assert(hide.y + hide.height <= 300, `buttons end at ${hide.y + hide.height}px`);
  assert.equal(await keys('Ctrl').getAttribute('aria-pressed'), 'true');
  await keys('Ctrl').tap();
  await checkChatSheet(40);
  await setViewportHeight(`${fit.viewport}px`);

  // Taps keep the terminal focused, so the keyboard stays open.
  await recordInput(page);
  await page.getByLabel('Terminal').first().tap();
  const focusedInput = () => page.evaluate(() => document.activeElement?.closest('[data-pane-terminal]') !== null);
  assert(await focusedInput());
  // First, on an empty line: after Up, it would run the shell's last command.
  await keys('Enter').tap();
  await keys('Esc').tap();
  await keys('Tab').tap();
  await keys('Up').tap();
  assert(await focusedInput());
  // Escape then Tab would leave the terminal; the key bar's Tab reaches it.
  assert.equal(await takeInput(page), '\r\x1b\t\x1b[A');

  // Ctrl and Alt apply once, to a key-bar key or the next typed key.
  await keys('Ctrl').tap();
  assert.equal(await keys('Ctrl').getAttribute('aria-pressed'), 'true');
  await page.keyboard.type('c');
  await keys('Alt').tap();
  await keys('Left').tap();
  await page.keyboard.type('x');
  assert.equal(await takeInput(page), '\x03\x1b[1;3Dx');
  assert.equal(await keys('Ctrl').getAttribute('aria-pressed'), 'false');
  // Also to text that keyboards send without key events (Android) or compose.
  await keys('Ctrl').tap();
  await page.keyboard.insertText('c');
  await keys('Ctrl').tap();
  await page.evaluate(() => {
    const input = document.activeElement as HTMLTextAreaElement;
    input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    input.value = 'e';
    input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: 'e' }));
  });
  // Longer text, like a suggestion, goes through and disarms them.
  await keys('Ctrl').tap();
  await page.keyboard.insertText('cat');
  assert.equal(await takeInput(page), '\x03\x05cat');
  assert.equal(await keys('Ctrl').getAttribute('aria-pressed'), 'false');

  // Keys go through wterm's encoder, including the kitty keyboard protocol.
  await write(page, '\x1b[>1u');
  await keys('Esc').tap();
  await write(page, '\x1b[<u');
  assert.equal(await takeInput(page), '\x1b[27u');

  // Dictation replaces its guesses in place, so the textarea keeps them.
  const field = await page.evaluate(() => {
    const input = document.activeElement as HTMLTextAreaElement;
    const dictate = (text: string) => {
      input.dispatchEvent(new InputEvent('beforeinput', { bubbles: true, cancelable: true, inputType: 'insertText' }));
      input.value = '​' + text;
      input.setSelectionRange(input.value.length, input.value.length);
      input.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText' }));
    };
    dictate('He');
    dictate('Hello world');
    dictate('Hello, world.');
    return input.value;
  });
  assert.equal(field, '​Hello, world.');
  assert.equal(await takeInput(page), 'Hello world' + '\x7f'.repeat(6) + ', world.');
  // Other keys end the dictated line.
  await page.keyboard.press('Enter');
  assert.equal(await takeInput(page), '\r');
  const fieldValue = () => page.evaluate(() => (document.activeElement as HTMLTextAreaElement).value);
  const select = (start: number, end: number) =>
    page.evaluate(
      ([start, end]) => (document.activeElement as HTMLTextAreaElement).setSelectionRange(start, end),
      [start, end],
    );
  assert.equal(await fieldValue(), '​');
  // Backspace over a selection of retained text deletes all of it.
  await page.keyboard.insertText('hello world');
  assert.equal(await takeInput(page), 'hello world');
  await select(7, 12);
  await page.keyboard.press('Backspace');
  assert.equal(await takeInput(page), '\x7f'.repeat(5));
  assert.equal(await fieldValue(), '​hello ');
  // So does a paste over one, without clipboard data.
  await select(1, 7);
  await page.evaluate(() => {
    const input = document.activeElement as HTMLTextAreaElement;
    input.dispatchEvent(
      new InputEvent('beforeinput', { bubbles: true, cancelable: true, inputType: 'insertFromPaste' }),
    );
    input.value = '​hey';
    input.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertFromPaste' }));
  });
  assert.equal(await takeInput(page), '\x7f'.repeat(4) + 'y');
  assert.equal(await fieldValue(), '​');
  // Deleting a grapheme of several code points is left undone.
  await page.keyboard.insertText('ok 👍🏽');
  assert.equal(await takeInput(page), 'ok 👍🏽');
  await page.keyboard.press('Backspace');
  assert.equal(await takeInput(page), '');
  assert.equal(await fieldValue(), '​ok 👍🏽');
  // Accepted text disarms Escape → Tab leaving the terminal.
  await page.keyboard.press('Escape');
  await page.keyboard.insertText('hi');
  await page.keyboard.press('Tab');
  assert.equal(await takeInput(page), '\x1bhi\t');
  assert(await focusedInput());
  await page.keyboard.press('Enter');
  await takeInput(page);

  // Swipes scroll full-screen applications like the wheel, even after a redraw
  // detaches the touched node, which then alone receives the touch's events.
  await write(page, '\x1b[?1049h\x1b[H\x1b[31mred\x1b[m');
  await page.locator('[data-pane-terminal] .term-row span', { hasText: 'red' }).waitFor();
  const lines = await page.evaluate(async () => {
    const term = (window as unknown as { term: { measureCell(): { height: number }; write(data: string): void } }).term;
    const element = document.querySelector('[data-pane-terminal]')!;
    const target = [...element.querySelectorAll('.term-row span')].find((span) => span.textContent === 'red')!;
    const rect = element.getBoundingClientRect();
    // WebKit only constructs Touch on iOS; the handlers read clientX/Y.
    const send = (type: string, y: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      const touches = type === 'touchend' ? [] : [{ identifier: 1, clientX: rect.left + 50, clientY: y }];
      Object.defineProperty(event, 'touches', { value: touches });
      target.dispatchEvent(event);
    };
    send('touchstart', rect.top + 300);
    for (let y = rect.top + 290; y >= rect.top + 200; y -= 10) {
      send('touchmove', y);
      // Recolored, wterm replaces the span on its next frame. Removing it here
      // instead would desync wterm's row parts, and a later paint would throw.
      if (y === rect.top + 280) {
        term.write('\x1b[H\x1b[32mred\x1b[m');
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        if (target.isConnected) throw new Error('the redraw kept the touched node');
      }
    }
    send('touchend', rect.top + 200);
    return Math.trunc(100 / term.measureCell().height);
  });
  assert(lines > 0);
  assert.equal(await takeInput(page), '\x1b[B'.repeat(lines));
  await write(page, '\x1b[?1049l');

  // The prefix button arms oodi's prefix for the next typed key.
  const windows = async () => (await sessionWindows()).length;
  const before = await windows();
  await page.getByRole('button', { name: /^Prefix/ }).tap();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().prefixActive;
  });
  await page.keyboard.type('c');
  await poll(async () => (await windows()) !== before);
  assert.equal(await windows(), before + 1);
  // Also when the key arrives as text after an unidentified key (Android).
  // The new window's pane takes focus once its replay is shown.
  await page.waitForFunction(() => document.activeElement?.closest('[data-pane-terminal]') != null);
  await page.getByRole('button', { name: /^Prefix/ }).tap();
  // Armed only once the key bar has rendered it.
  await page.getByRole('button', { name: /^Prefix/, pressed: true }).waitFor();
  await page.evaluate(() =>
    document.activeElement!.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Unidentified', keyCode: 229, bubbles: true, cancelable: true }),
    ),
  );
  await page.keyboard.insertText('c');
  await poll(async () => (await windows()) !== before + 1);
  assert.equal(await windows(), before + 2);
  // Tapping it again disarms it rather than sending the prefix.
  await page.evaluate(() => {
    const record = window as unknown as { sent: string[] };
    const send = WebSocket.prototype.send;
    record.sent = [];
    WebSocket.prototype.send = function (data) {
      if (typeof data === 'string') record.sent.push(data);
      return send.call(this, data);
    };
  });
  await page.getByRole('button', { name: /^Prefix/, pressed: false }).tap();
  await page.getByRole('button', { name: /^Prefix/, pressed: true }).tap();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return !useStore.getState().prefixActive;
  });
  const sent = await page.evaluate(() => (window as unknown as { sent: string[] }).sent);
  assert(!sent.some((message) => message.includes('write_pane_input')), 'the prefix was sent');

  // Narrow screens show only the active pane; the minimap selects another.
  const panes = await (await api('/api/panes')).json();
  const paneId = panes.find(
    (pane: { window_active: boolean; pane_active: boolean }) => pane.window_active && pane.pane_active,
  ).pane_id;
  assert((await api(`/api/panes/${paneId}/split`, { method: 'POST', body: '{"direction":"right"}' })).ok);
  const minimap = page.getByRole('navigation', { name: 'Panes' });
  await minimap.waitFor();
  const shown = () =>
    page.evaluate(
      () =>
        [...document.querySelectorAll('[data-pane-terminal]')].filter((element) => {
          const rect = element.getBoundingClientRect();
          return rect.width > 0 && rect.height > 0 && element.checkVisibility();
        }).length,
    );
  // The new pane's emulator opens asynchronously; until then nothing is shown.
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    const session = state.allSessions[0];
    const panes = session.windows[session.active_window].panes;
    return panes.length === 2 && panes.every((pane: { id: string }) => state.terminals.has(pane.id));
  });
  assert.equal(await shown(), 1);
  const activePane = () =>
    page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const state = useStore.getState();
      return state.getActivePaneId(state.allSessions[0].id);
    });
  const first = await activePane();
  // Another viewer owns the hidden pane's size; showing it claims.
  const hidden = await page.evaluate(async (first) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const session = useStore.getState().allSessions[0];
    return session.windows[session.active_window].panes.find((pane: { id: string }) => pane.id !== first).id;
  }, first);
  const owners: boolean[] = [];
  const viewer = new WebSocket(`${url.replace(/^http/, 'ws')}/ws/pane/${hidden}?cols=200&rows=60`, {
    headers: { Authorization: `Bearer ${token}` },
  } as any);
  viewer.onmessage = (event) => {
    if (typeof event.data !== 'string') return;
    const msg = JSON.parse(event.data);
    if (msg.type === 'owner') owners.push(msg.owner);
  };
  await new Promise((resolve, reject) => {
    viewer.onopen = resolve;
    viewer.onerror = reject;
  });
  viewer.send(JSON.stringify({ type: 'claim' }));
  await until(() => owners.at(-1) === true, 'the other viewer never owned the hidden pane');
  await minimap.locator('button:not([aria-current])').tap();
  await waitForAsync(
    page,
    async (first) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const state = useStore.getState();
      return state.getActivePaneId(state.allSessions[0].id) !== first;
    },
    first,
  );
  assert.equal(await shown(), 1);
  await until(() => owners.at(-1) === false, 'the pane shown by the minimap kept the other size');
  viewer.close();
  const zoomed = (await sessionWindows()).some((window) => window.zoomed_pane);
  assert(!zoomed, 'the narrow layout must not zoom on the server');
  // Landscape phones also show one pane, with the minimap.
  // As wide as an iPhone 15 in landscape, past the side nav's breakpoint.
  await page.setViewportSize({ width: 852, height: portrait.width });
  await minimap.waitFor();
  assert.equal(await shown(), 1);
  // The drawer, not an inline side nav, holds the sessions there too.
  await keys('Menu').waitFor();
  assert(
    await page.evaluate(() =>
      [...document.querySelectorAll('.btm-side-nav')].every(
        (nav) => nav.closest('dialog') || !nav.checkVisibility() || nav.getBoundingClientRect().width === 0,
      ),
    ),
    'landscape phones show an inline side nav',
  );
  // With the keyboard up in landscape, the terminal keeps three rows and the keyboard can be hidden.
  // First let the resize reach useVisualViewport, which would overwrite the height set here.
  await page.waitForFunction(
    () => document.documentElement.style.getPropertyValue('--btm-viewport-height') === `${visualViewport!.height}px`,
  );
  await setViewportHeight('150px');
  await page
    .waitForFunction(
      () =>
        Math.max(
          ...[...document.querySelectorAll('[data-pane-terminal]')]
            .filter((element) => element.checkVisibility())
            .map((element) => element.getBoundingClientRect().height),
        ) >=
        3 * 17,
    )
    .catch(async () => assert.fail(`the terminal is ${await terminalHeight()}px tall at 150px`));
  const hideLandscape = (await keys('Hide keyboard').boundingBox())!;
  assert(hideLandscape.y + hideLandscape.height <= 150, `buttons end at ${hideLandscape.y + hideLandscape.height}px`);
  await setViewportHeight(`${portrait.width}px`);
  await page.setViewportSize(portrait);

  // File browser hints type their keys when tapped.
  const dir = mkdtempSync(path.join(tmpdir(), 'oodi-mobile-'));
  mkdirSync(path.join(dir, 'a-dir'));
  writeFileSync(path.join(dir, 'b.txt'), 'b\n');
  writeFileSync(path.join(dir, '.hidden'), '');
  await page.evaluate(async (dir) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    state.setFileBrowserOpen(true, dir, state.getActivePaneId(state.allSessions[0].id), 'files');
  }, dir);
  const row = (name: string) => page.locator('[data-index]', { hasText: name });
  await row('b.txt').waitFor();
  await page.getByRole('button', { name: 'G: top/bottom', exact: true }).tap();
  await waitForAsync(page, async () =>
    /\bbg-accent-bg\b/.test(document.querySelector('[data-index="1"]')?.className ?? ''),
  );
  assert.match((await row('b.txt').getAttribute('class')) ?? '', /\bbg-accent-bg\b/);
  await page.getByRole('button', { name: '.: dotfiles', exact: true }).tap();
  await row('.hidden').waitFor();
  // Narrow screens fill the screen, keep the path on one line, and show the
  // list or, after a tap, the preview.
  const layout = await page.evaluate(() => {
    const items = [...document.querySelectorAll('nav[aria-label="Current directory"] li')];
    return {
      dialog: document.querySelector('dialog[open]')!.getBoundingClientRect().height,
      viewport: window.visualViewport!.height,
      // Items differ in size, so compare their spread to their height.
      crumbSpread:
        Math.max(...items.map((item) => item.getBoundingClientRect().top)) -
        Math.min(...items.map((item) => item.getBoundingClientRect().top)),
      crumbHeight: Math.min(...items.map((item) => item.getBoundingClientRect().height)),
    };
  });
  assert.equal(Math.round(layout.dialog), Math.round(layout.viewport));
  assert(layout.crumbSpread < layout.crumbHeight / 2, 'the path wraps');
  await row('b.txt').tap();
  const back = page.getByRole('button', { name: 'Back to list' });
  await back.waitFor();
  assert(!(await row('b.txt').isVisible()));
  await page.getByRole('button', { name: 'esc: close', exact: true }).tap();
  await row('b.txt').waitFor();
  assert(!(await back.isVisible()));
  await row('b.txt').tap();
  await back.tap();
  await row('b.txt').waitFor();
  // A hint that opens a text field focuses it during the tap, so the keyboard
  // opens; search results open their preview when tapped.
  const focusedInTap = await page.getByRole('button', { name: 'f: search', exact: true }).evaluate((button) => {
    (button as HTMLElement).click();
    return document.activeElement?.tagName;
  });
  assert.equal(focusedInTap, 'INPUT');
  const search = page.getByRole('textbox', { name: 'Search files' });
  // Smart case: the keyboard mustn't capitalize queries.
  assert.equal(await search.getAttribute('autocapitalize'), 'off');
  await page.keyboard.type('b.t');
  const result = page.getByLabel('Search results').locator('[data-index]', { hasText: 'b.txt' });
  await result.tap();
  await back.waitFor();
  await back.tap();
  await result.waitFor();
  await page.getByRole('button', { name: 'esc: exit search', exact: true }).tap();
  await search.waitFor({ state: 'detached' });
  await page.getByRole('button', { name: 'esc: close', exact: true }).tap();
  await page.getByRole('button', { name: 'Close file browser' }).waitFor({ state: 'hidden' });

  // Tapping a Git section header folds it.
  execFileSync('git', ['init', '-q'], { cwd: dir });
  await page.evaluate(async (dir) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    state.setFileBrowserOpen(true, dir, state.getActivePaneId(state.allSessions[0].id), 'git');
  }, dir);
  const untracked = page.locator('[data-git-index]', { hasText: 'b.txt' });
  await untracked.waitFor();
  await page.getByText('UNTRACKED FILES', { exact: true }).tap();
  await untracked.waitFor({ state: 'detached' });
  await page.getByText('UNTRACKED FILES', { exact: true }).tap();
  await untracked.waitFor();
  // Filters take text through an input, focused by the tap so the keyboard opens.
  await page.getByRole('button', { name: '/: filter', exact: true }).tap();
  const filter = page.getByRole('textbox', { name: 'Filter' });
  assert(await filter.evaluate((input) => input === document.activeElement));
  await page.keyboard.type('zz');
  await untracked.waitFor({ state: 'detached' });
  assert.equal(await filter.inputValue(), 'zz');
  await page.keyboard.press('Backspace');
  await page.keyboard.press('Backspace');
  await untracked.waitFor();
  await page.getByRole('button', { name: 'esc: close filter', exact: true }).tap();
  await filter.waitFor({ state: 'detached' });
  // The browser keeps focus for its keys.
  assert(await page.evaluate(() => document.activeElement?.closest('dialog') !== null));
  await page.getByRole('button', { name: 'Close file browser' }).tap();
  await page.getByRole('button', { name: 'Close file browser' }).waitFor({ state: 'hidden' });
  rmSync(dir, { recursive: true, force: true });

  // The process viewer: hints type their keys, the list or a row's details fill
  // the screen, and the filter takes text through an input.
  await keys('Process viewer').tap();
  const processRow = page.locator('[data-process-pid]').first();
  await processRow.waitFor();
  // Moving up from the bottom keeps the selection clear of the sticky header.
  assert(
    await page.locator('[aria-label="Process list"]').evaluate((list) => list.scrollHeight > list.clientHeight),
    'too few processes to scroll the list',
  );
  await page.keyboard.press('G');
  const visibleRows = await page.evaluate(() => {
    const list = document.querySelector('[aria-label="Process list"]')!;
    const row = document.querySelector('[data-process-pid]')!;
    return Math.ceil(list.clientHeight / row.getBoundingClientRect().height);
  });
  for (let i = 0; i < visibleRows + 2; i++) {
    await page.keyboard.press('k');
    const overlap = await page.evaluate(() => {
      const header = document.querySelector('[aria-label="Process list"] .sticky')!.getBoundingClientRect();
      const row = document.querySelector('[data-process-pid][aria-selected="true"]')!.getBoundingClientRect();
      return header.bottom - row.top;
    });
    assert(overlap <= 0.5, `the header covers the selected row by ${overlap}px`);
  }
  assert.equal(await page.getByRole('button', { name: 'USER', exact: true }).count(), 0);
  // Keys of a multi-key hint are padded to a usable size.
  const keyBox = (await page.getByRole('button', { name: 'j: navigate', exact: true }).boundingBox())!;
  assert(keyBox.width >= 32 && keyBox.height >= 32, `small hint key: ${JSON.stringify(keyBox)}`);
  // Pane usage takes the screen in place of the list.
  await page.getByRole('button', { name: 'tab: panes', exact: true }).tap();
  await page.getByRole('treegrid', { name: 'Pane usage', exact: true }).waitFor();
  assert(!(await processRow.isVisible()));
  await page.getByRole('button', { name: 'tab: processes', exact: true }).tap();
  await processRow.waitFor();
  // The list's scope stays readable, as usage is hidden, and can be cleared.
  const scopeLabel = page.getByText(/^session: /);
  const scopeBox = await scopeLabel.evaluate((label) => {
    const token = label.parentElement!.getBoundingClientRect();
    const remove = label.parentElement!.querySelector('button')!.getBoundingClientRect();
    return {
      shown: label.getBoundingClientRect().width,
      text: label.scrollWidth,
      clipped: remove.right > token.right || remove.width === 0 || token.right > window.innerWidth,
    };
  });
  assert(scopeBox.shown > 0 && scopeBox.shown >= scopeBox.text, `scope label cut: ${JSON.stringify(scopeBox)}`);
  assert(!scopeBox.clipped, `scope token clipped: ${JSON.stringify(scopeBox)}`);
  await page.getByRole('button', { name: /^Remove session: / }).tap();
  await scopeLabel.waitFor({ state: 'detached' });
  await page.getByRole('button', { name: 'V: tree', exact: true }).tap();
  await page.getByRole('tree', { name: 'Processes', exact: true }).waitFor();
  // At the PID: WebKit moves taps near the fold button onto it.
  await processRow.tap({ position: { x: 16, y: 8 } });
  const processBack = page.getByRole('button', { name: 'Back to list' });
  await processBack.waitFor();
  assert(!(await processRow.isVisible()));
  // Filtering from pane usage shows the list, not the details left behind it.
  await page.getByRole('button', { name: 'tab: panes', exact: true }).tap();
  await page.getByRole('button', { name: '/: filter processes', exact: true }).tap();
  await page.getByRole('textbox', { name: 'Filter' }).waitFor();
  await processRow.waitFor();
  assert(!(await processBack.isVisible()));
  await page.getByRole('button', { name: 'esc: close filter', exact: true }).tap();
  await processRow.tap({ position: { x: 16, y: 8 } });
  await processBack.waitFor();
  await page.getByRole('button', { name: 'esc: close', exact: true }).tap();
  await processRow.waitFor();
  await page.getByRole('button', { name: '/: filter', exact: true }).tap();
  const processFilter = page.getByRole('textbox', { name: 'Filter' });
  assert(await processFilter.evaluate((input) => input === document.activeElement));
  await page.keyboard.type('zzzzzz');
  await processRow.waitFor({ state: 'detached' });
  assert.equal(await processFilter.inputValue(), 'zzzzzz');
  await page.getByRole('button', { name: 'esc: close filter', exact: true }).tap();
  await processFilter.waitFor({ state: 'detached' });
  await processRow.waitFor();
  assert(await page.evaluate(() => document.activeElement?.closest('dialog') !== null));
  // Escape from pane usage closes the viewer, whatever details are behind it.
  await processRow.tap({ position: { x: 16, y: 8 } });
  await processBack.waitFor();
  await page.getByRole('button', { name: 'tab: panes', exact: true }).tap();
  await page.getByRole('button', { name: 'esc: close', exact: true }).tap();
  await page.getByRole('button', { name: 'Close process viewer' }).waitFor({ state: 'hidden' });
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    state.setFileBrowserOpen(true, null, state.getActivePaneId(state.allSessions[0].id), 'process');
  });
  await page.getByRole('button', { name: 'Close process viewer' }).tap();
  await page.getByRole('button', { name: 'Close process viewer' }).waitFor({ state: 'hidden' });

  // Switcher hints type their keys, and tapping a window switches to it.
  const [firstSession] = await (await api('/api/sessions')).json();
  assert(
    (
      await api(`/api/sessions/${firstSession.id}/windows`, {
        method: 'POST',
        body: '{"name":"tapme","select":false}',
      })
    ).ok,
  );
  // The dock's Recent windows button opens the recent windows view and closes it again.
  const recentWindowsButton = page.getByRole('toolbar', { name: 'Quick actions' }).getByRole('button', { name: 'Recent windows' });
  await recentWindowsButton.tap();
  await page.locator('[data-recent-windows]').waitFor();
  assert.equal(await recentWindowsButton.getAttribute('aria-pressed'), 'true');
  await recentWindowsButton.tap();
  await page.locator('[data-recent-windows]').waitFor({ state: 'detached' });
  assert.equal(await recentWindowsButton.getAttribute('aria-pressed'), 'false');
  await checkChatSheet(44);
  // Phones open it from the quick actions, opposite the minimap.
  await page.getByRole('toolbar', { name: 'Quick actions' }).getByRole('button', { name: 'Switch session' }).tap();
  const switcher = page.getByRole('dialog', { name: 'Sessions', exact: true });
  await switcher.waitFor();
  await page.getByRole('button', { name: '/: filter', exact: true }).tap();
  const switcherFilter = page.getByRole('textbox', { name: 'Filter sessions' });
  assert(await switcherFilter.evaluate((input) => input === document.activeElement));
  await page.getByRole('button', { name: 'esc: close filter', exact: true }).tap();
  await switcherFilter.waitFor({ state: 'detached' });
  await page.getByRole('button', { name: 'right: fold', exact: true }).tap();
  await switcher.getByText('tapme', { exact: true }).tap();
  await switcher.waitFor({ state: 'hidden' });
  await page.waitForURL(/\/w\/tapme$/);

  // Pane search opened before the replay keeps focus when the pane shows it,
  // and the key bar's Esc reaches it, not the shell.
  await page.reload();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    const paneId = state.allSessions[0] && state.getActivePaneId(state.allSessions[0].id);
    if (!paneId) return false;
    state.setSearchPaneId(paneId);
    return true;
  });
  const paneSearch = page.getByRole('textbox', { name: 'Search scrollback' });
  await paneSearch.waitFor();
  await waitForAsync(page, async () =>
    [...document.querySelectorAll('[data-pane-terminal]')].some(
      (element) => element.checkVisibility({ visibilityProperty: true }) && element.getBoundingClientRect().width > 0,
    ),
  );
  // absence: the replay, now shown, doesn't take focus from search.
  await page.waitForTimeout(300);
  assert(await paneSearch.evaluate((input) => input === document.activeElement), 'the replay took focus from search');
  // Match buttons leave focus in the input.
  await page.getByRole('button', { name: 'Older match' }).tap();
  await page.getByRole('button', { name: 'Newer match' }).tap();
  assert(await paneSearch.evaluate((input) => input === document.activeElement), 'a match button took focus');
  await keys('Esc').tap();
  await paneSearch.waitFor({ state: 'detached' });

  // Settings fill the screen, and a binding takes a key typed into an input.
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().setSettingsOpen(true);
  });
  const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
  await settings.waitFor();
  assert.equal(
    Math.round((await settings.boundingBox())!.height),
    Math.round(await page.evaluate(() => window.visualViewport!.height)),
  );
  await settings.getByRole('tab', { name: 'Logging', exact: true }).tap();
  const logHelp = settings.getByRole('button', { name: 'About Console level', exact: true });
  const logTip = page.getByRole('tooltip').filter({ hasText: 'tracing directive' });
  await logHelp.tap();
  await logTip.waitFor();
  await logHelp.tap();
  await logTip.waitFor({ state: 'hidden' });
  await settings.getByRole('tab', { name: 'Key binds', exact: true }).tap();
  const bindButton = settings.getByRole('button', { name: 'Change key for Command palette', exact: true });
  await bindButton.tap();
  const bindInput = settings.getByRole('textbox', { name: 'Type a key for Command palette', exact: true });
  assert(await bindInput.evaluate((input) => input === document.activeElement));
  await page.keyboard.type('Z');
  await bindButton.filter({ hasText: 'Z' }).waitFor();
  await settings.getByRole('button', { name: 'Close', exact: true }).last().tap();
  await settings.waitFor({ state: 'hidden' });

  // The navigation drawer fills the screen.
  // No top bar: the Menu button opens it.
  assert.equal(await page.getByRole('button', { name: 'Open navigation' }).count(), 0);
  await keys('Menu').tap();
  const drawer = page.locator('dialog.btm-side-nav > div');
  await waitForAsync(page, async () => {
    const box = document.querySelector('dialog.btm-side-nav > div')!.getBoundingClientRect();
    return box.left === 0 && box.width === innerWidth;
  });
  await drawer.getByRole('button', { name: 'Close navigation' }).tap();
  await page.locator('dialog.btm-side-nav').waitFor({ state: 'hidden' });

  // The dock and the drawer switch views; the Agents view is fullscreen, with no dock.
  const panesUrl = new URL(page.url()).pathname;
  const quick = page.getByRole('toolbar', { name: 'Quick actions' });
  await quick.getByRole('button', { name: /^Agents/ }).tap();
  await page.waitForURL(/\/agents\/tasks$/);
  const agentsView = page.locator('[data-agents-view]');
  const viewBox = (await agentsView.boundingBox())!;
  assert(viewBox.width >= (await page.evaluate(() => innerWidth)) - 16, 'the Agents view takes the width');
  assert.equal(await quick.count(), 0, 'no dock in the Agents view');
  assert(viewBox.y + viewBox.height >= (await page.evaluate(() => innerHeight)) - 16, 'the Agents view takes the height');
  // Its key hints are one row at the bottom that scrolls sideways; a tap presses the key on the page.
  const hints = agentsView.locator('[data-agents-hints]');
  const hintsLayout = await hints.evaluate((el) => {
    const style = getComputedStyle(el);
    const tops = new Set([...el.children].map((child) => Math.round(child.getBoundingClientRect().top)));
    return { wrap: style.flexWrap, overflow: style.overflowX, rows: tops.size };
  });
  assert.deepEqual(hintsLayout, { wrap: 'nowrap', overflow: 'auto', rows: 1 }, JSON.stringify(hintsLayout));
  const hintsBox = (await hints.boundingBox())!;
  assert(hintsBox.y + hintsBox.height > viewBox.y + viewBox.height - 60, 'the hints are at the bottom');
  await hints.getByRole('button', { name: 'tab: next page' }).tap();
  await page.waitForURL(/\/agents\/workspaces$/);
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn('/agents/tasks');
  });
  await page.waitForURL(/\/agents\/tasks$/);
  // The task timeline stacks each title over a full-width track, with no sideways scrolling; a tap on a row opens its task.
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const agent = { cli: 'claude', model: null, effort: null };
    const step = (kind: string, start: number, end: number) => ({
      kind, stage: null, agent, pane_id: null, launched: true, started_at: start, ended_at: end, report: null,
      reported_at: null, head: null, restarted: false, reminded: false, models: [], chat: null, usage: null,
      attempts: [], waits: [], model_window: null,
    });
    // Local midnight `days` days ago, plus `hours`.
    const at = (days: number, hours: number) => {
      const d = new Date();
      d.setDate(d.getDate() - days);
      d.setHours(0, 0, 0, 0);
      return d.getTime() / 1000 + hours * 3600;
    };
    // Four tasks a day from yesterday back four days, with idle gaps between them; #1 is the newest.
    const tasks = [];
    for (let i = 0; i < 16; i++) {
      const end = at(1 + Math.floor(i / 4), 16 - (i % 4) * 2);
      tasks.push({
        id: i + 1, title: `A task with a title too long for a phone ${i + 1}`, body: '', repo: '/r', repo_name: 'r',
        requested_base: 'main', plan: null, implementer: agent, planner_implements: false, stages: [],
        merge: 'manual', planner_questions: 'ask', implementer_questions: 'ask', reviewer_questions: 'decide',
        interface: 'tui', permissions: 'auto', created_at: end - 3600, finished_at: end, phase: 'done',
        steps: [step('implement', end - 3500, end - 1800), step('review', end - 1800, end - 60)],
        workspace: null, planner_pane: null, implementer_pane: null, pr: null, merge_requested_at: null,
        merge_duration: null, merge_armed: false, marked_ready: null, attention: null, waits: [], usage: null,
        check_rounds: [], request: null, dependencies: [], cancel_reason: null,
      });
    }
    // One waited on you across two nights, so it shows on three days and breaks show on its row, behind its wait.
    const long = structuredClone(tasks[1]);
    const begin = at(3, 22);
    const finish = at(1, 20);
    Object.assign(long, { id: 17, title: 'A task waiting for days', created_at: begin, finished_at: finish });
    long.steps = [step('implement', begin, finish - 600)];
    Object.assign(long.steps[0], { waits: [{ since: begin + 1800, until: finish - 3000, reason: 'question' }] });
    tasks.push(long);
    useStore.setState({ tasks });
  });
  await page.getByRole('radio', { name: 'Timeline', exact: true }).tap();
  const timelineLabel = page.locator('[data-timeline-row="1"]').getByRole('button', { name: /^#1 / });
  await timelineLabel.waitFor();
  const checkTimeline = async (what: string) => {
    const problems = await page.evaluate(() => {
      const out: string[] = [];
      const scroller = document.querySelector('[data-task-timeline-all] [data-timeline-scroller]')!;
      if (scroller.scrollWidth > scroller.clientWidth) out.push(`scrolls sideways: ${scroller.scrollWidth} > ${scroller.clientWidth}`);
      // Labels don't overlap.
      const labels = [...document.querySelectorAll('[data-task-timeline-all] [data-timeline-tick]')]
        .map((el) => el.getBoundingClientRect())
        .sort((a, b) => a.left - b.left);
      if (labels.length < 2) out.push(`${labels.length} tick labels`);
      const axis = document.querySelector('[data-task-timeline-all] [data-timeline-axis]')!.getBoundingClientRect();
      for (const r of labels) {
        if (r.left < axis.left - 0.5 || r.right > axis.right + 0.5) out.push(`a tick label outside the axis: ${r.left}–${r.right}`);
      }
      labels.slice(1).forEach((r, i) => {
        if (r.left < labels[i].right) out.push(`tick labels overlap at ${r.left}`);
      });
      // Titles sit above their tracks, which take the width.
      for (const row of document.querySelectorAll('[data-task-timeline-all] [data-timeline-row]')) {
        const title = row.querySelector('button')!.getBoundingClientRect();
        const track = row.querySelector('[data-timeline-track]')?.getBoundingClientRect();
        if (track && track.top < title.bottom - 1) out.push('a title beside its track');
        if (track && track.width < scroller.clientWidth - 2) out.push(`a track ${track.width}px wide`);
      }
      // Nothing covers a bar's center, not even a break hit-tested, and breaks stay in their track.
      const breaks = [...document.querySelectorAll<HTMLElement>('[data-task-timeline-all] [data-timeline-break]')];
      for (const b of breaks) {
        b.style.pointerEvents = 'auto';
        const box = b.getBoundingClientRect();
        const track = b.closest('[data-timeline-track]')!.getBoundingClientRect();
        if (box.top < track.top || box.bottom > track.bottom) out.push('a break leaks out of its track');
      }
      for (const seg of document.querySelectorAll('[data-task-timeline-all] [data-timeline-segment]:not([data-timeline-segment="setup"])')) {
        const r = seg.getBoundingClientRect();
        const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        if (r.width < 2) out.push(`a bar ${r.width}px wide`);
        const view = scroller.getBoundingClientRect();
        // Below the sticky axis.
        const top = Math.max(view.top, document.querySelector('[data-task-timeline-all] [data-timeline-axis]')!.getBoundingClientRect().bottom);
        const shown = r.top + r.height / 2 > top && r.top + r.height / 2 < Math.min(view.bottom, innerHeight);
        if (shown && !hit?.closest('[data-timeline-segment]')) out.push(`a bar's center is covered by ${hit?.outerHTML.slice(0, 80)}`);
      }
      for (const b of breaks) b.style.pointerEvents = '';
      return out;
    });
    assert.deepEqual(problems, [], what);
  };
  // One calendar day at a time, the latest with tasks first: yesterday's four, and the long one ending then.
  const timelineAll = page.locator('[data-task-timeline-all]');
  const dayLabel = timelineAll.locator('[data-timeline-day-label]');
  const rowIds = () =>
    timelineAll.locator('[data-timeline-row]').evaluateAll((rows) => rows.map((r) => Number(r.getAttribute('data-timeline-row'))));
  assert.equal(await dayLabel.textContent(), 'Yesterday');
  assert.deepEqual(await rowIds(), [1, 2, 3, 4, 17]);
  assert(await timelineAll.getByRole('button', { name: 'Next day', exact: true }).isDisabled());
  assert.equal(await page.locator('[data-timeline-track="17"] [data-timeline-continues]').getAttribute('data-timeline-continues'), 'before');
  await checkTimeline('the latest day');
  // A day the long task ran through: marked as going on at both edges.
  await timelineAll.getByRole('button', { name: 'Previous day', exact: true }).tap();
  await page.locator('[data-timeline-row="5"]').waitFor();
  assert.deepEqual(await rowIds(), [5, 6, 7, 8, 17]);
  assert.equal(await page.locator('[data-timeline-track="17"] [data-timeline-continues]').count(), 2);
  await checkTimeline('a day before');
  // Left and Right page too; at the first day, Previous is disabled.
  await page.keyboard.press('ArrowLeft');
  await page.locator('[data-timeline-row="9"]').waitFor();
  await page.keyboard.press('ArrowLeft');
  await page.locator('[data-timeline-row="13"]').waitFor();
  assert.deepEqual(await rowIds(), [13, 14, 15, 16]);
  assert(await timelineAll.getByRole('button', { name: 'Previous day', exact: true }).isDisabled());
  await page.keyboard.press('ArrowRight');
  await page.locator('[data-timeline-row="9"]').waitFor();
  await timelineAll.getByRole('button', { name: 'Latest', exact: true }).tap();
  await page.locator('[data-timeline-row="1"]').waitFor();
  assert.equal(await dayLabel.textContent(), 'Yesterday');
  assert.equal(await timelineAll.getByRole('button', { name: 'Latest', exact: true }).count(), 0);
  // Focus stays in the timeline when paging removes the focused row or Latest, so the keys go on paging.
  const focusedIn = () => page.evaluate(() => !!document.activeElement?.closest('[data-task-timeline-all]'));
  await page.locator('[data-timeline-row="1"]').getByRole('button', { name: /^#1 / }).focus();
  await page.keyboard.press('ArrowLeft');
  await page.locator('[data-timeline-row="5"]').waitFor();
  assert(await focusedIn(), 'focus after paging from a row');
  await page.keyboard.press('ArrowLeft');
  await page.locator('[data-timeline-row="9"]').waitFor();
  await timelineAll.getByRole('button', { name: 'Latest', exact: true }).focus();
  await page.keyboard.press('Enter');
  await page.locator('[data-timeline-row="1"]').waitFor();
  assert(await focusedIn(), 'focus after Latest');
  await page.keyboard.press('ArrowLeft');
  await page.locator('[data-timeline-row="5"]').waitFor();
  const breakCount = await page.locator('[data-task-timeline-all] [data-timeline-break]').count();
  assert(breakCount > 0 && breakCount <= 8, `${breakCount} breaks`);
  assert.equal(await page.locator('[data-timeline-track="17"] [data-timeline-break]').count(), breakCount, 'only the long task spans breaks');
  await page.getByRole('radio', { name: 'Wall clock', exact: true }).tap();
  await checkTimeline('wall clock');
  await page.getByRole('radio', { name: 'Active time', exact: true }).tap();
  await timelineAll.getByRole('button', { name: 'Next day', exact: true }).tap();
  await timelineLabel.tap();
  await page.waitForURL(/\/agents\/tasks\/1$/);
  await page.locator('[data-task-timeline="1"] [data-timeline-track="1"]').waitFor();
  await page.getByRole('button', { name: 'Timeline', exact: true }).tap();
  await page.getByRole('radio', { name: 'List', exact: true }).tap();

  // Stacked among the details, a task's agent fills the detail area once scrolled to, chat or terminal.
  const shownWindow = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const [session] = useStore.getState().allSessions;
    return session.windows[session.active_window].id;
  });
  const chatResponse = await api('/api/chats', {
    method: 'POST',
    body: JSON.stringify({ session_id: firstSession.id, agent: 'claude', prompt: 'hello there' }),
  });
  if (!chatResponse.ok) assert.fail(await chatResponse.text());
  const { pane_id: chatAgent } = await chatResponse.json();
  const terminalResponse = await api(`/api/sessions/${firstSession.id}/windows`, {
    method: 'POST',
    body: '{"name":"task-terminal","select":false}',
  });
  if (!terminalResponse.ok) assert.fail(await terminalResponse.text());
  const { pane_id: terminalAgent } = await terminalResponse.json();
  const showTask = async (id: number, pane: string) => {
    await page.evaluate(
      async ({ id, pane }) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        const agent = { cli: 'claude', model: null, effort: null };
        const now = Date.now() / 1000;
        const step = {
          kind: 'implement', stage: null, agent, pane_id: pane, launched: true, started_at: now - 60, ended_at: null,
          report: null, reported_at: null, head: null, restarted: false, reminded: false, models: [], chat: null,
          usage: null, attempts: [], waits: [], model_window: null,
        };
        const task = {
          id, title: `An agent on a phone ${id}`, body: 'Its description.', repo: '/r', repo_name: 'r',
          requested_base: 'main', plan: null, implementer: agent, planner_implements: false, stages: [],
          merge: 'manual', planner_questions: 'ask', implementer_questions: 'ask', reviewer_questions: 'decide',
          interface: 'tui', permissions: 'auto', created_at: now - 120, finished_at: null, phase: 'running',
          steps: [step], workspace: null, planner_pane: null, implementer_pane: pane, pr: null,
          merge_requested_at: null, merge_duration: null, merge_armed: false, marked_ready: null, attention: null,
          waits: [], usage: null, check_rounds: [], request: null, dependencies: [],
          cancel_reason: null,
        };
        const state = useStore.getState();
        useStore.setState({ tasks: [task] });
        state.navigateFn(`/agents/tasks/${id}`);
      },
      { id, pane },
    );
    await page.waitForURL(new RegExp(`/agents/tasks/${id}$`));
    await page.locator(`[data-task-agent="${pane}"]`).waitFor();
    await settled(page);
  };
  // The agent's panel scrolled to the detail's top, or its box to the bottom; the box and the area, in CSS pixels.
  const agentGeometry = (pane: string) =>
    page.evaluate((pane) => {
      const box = document.querySelector<HTMLElement>(`[data-task-agent="${pane}"]`)!;
      const panel = box.closest<HTMLElement>('[data-task-agent-panel]')!;
      const detail = box.closest<HTMLElement>('[data-task-detail]')!;
      detail.scrollTop += panel.getBoundingClientRect().top - detail.getBoundingClientRect().top;
      const area = detail.parentElement!.getBoundingClientRect();
      // In a short area, as much of the role row as fits.
      detail.scrollTop += Math.max(0, box.getBoundingClientRect().bottom - area.bottom);
      const rect = box.getBoundingClientRect();
      const scroller = box.querySelector('[data-chat-scroller]')?.getBoundingClientRect();
      const input = box.querySelector('textarea')?.getBoundingClientRect();
      return {
        area: { top: area.top, bottom: area.bottom, height: area.height },
        box: { top: rect.top, bottom: rect.bottom, height: rect.height },
        messages: scroller?.height ?? null,
        inputBottom: input?.bottom ?? null,
        scrollTop: detail.scrollTop,
      };
    }, pane);
  const checkFills = (geometry: Awaited<ReturnType<typeof agentGeometry>>, what: string) => {
    const { area, box } = geometry;
    assert(box.height >= area.height * 0.8, `${what}: the agent is ${box.height}px tall in a ${area.height}px area`);
    assert(box.top >= area.top && box.bottom <= area.bottom + 1, `${what}: the agent spans ${box.top}-${box.bottom}px, outside the area's ${area.top}-${area.bottom}px`);
  };
  await showTask(1, chatAgent);
  await page.locator(`[data-task-agent="${chatAgent}"]`).getByRole('textbox', { name: 'Message' }).waitFor();
  const chatGeometry = await agentGeometry(chatAgent);
  checkFills(chatGeometry, 'chat');
  const { messages, box: chatBox } = chatGeometry;
  assert(messages! >= chatBox.height / 2, `the chat's messages get ${messages}px of ${chatBox.height}px`);
  // The iOS keyboard shrinks the visual viewport in steps, and the agent with it.
  const keyboardSteps = (heights: number[]) =>
    page.evaluate(async (heights) => {
      for (const height of heights) {
        document.documentElement.style.setProperty('--btm-viewport-height', `${height}px`);
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      }
    }, heights);
  // What shows as is, without scrolling.
  const agentShown = (pane: string) =>
    page.evaluate((pane) => {
      const box = document.querySelector<HTMLElement>(`[data-task-agent="${pane}"]`)!;
      const rect = (el: Element | null | undefined) => {
        const r = el?.getBoundingClientRect();
        return r && { top: r.top, bottom: r.bottom, height: r.height };
      };
      const input = box.querySelector('textarea');
      const inputRect = input?.getBoundingClientRect();
      const hit =
        inputRect &&
        input!.contains(
          document.elementFromPoint(inputRect.left + inputRect.width / 2, inputRect.top + inputRect.height / 2),
        );
      return {
        area: rect(box.closest('[data-task-detail]'))!,
        box: rect(box)!,
        input: rect(input),
        hit,
        messages: rect(box.querySelector('[data-chat-scroller]'))?.height ?? null,
      };
    }, pane);
  // The focused composer stays in view, where a tap reaches it, and the transcript keeps some room.
  const checkComposer = async (what: string) => {
    const geometry = await agentShown(chatAgent);
    const { area, input, hit, messages } = geometry;
    assert(input!.top >= area.top && input!.bottom <= area.bottom + 1, `${what}: ${JSON.stringify(geometry)}`);
    assert(hit, `${what}: the composer is covered: ${JSON.stringify(geometry)}`);
    assert(messages! >= 40, `${what}: the chat's messages get ${messages}px`);
  };
  const composer = page.locator(`[data-task-agent="${chatAgent}"]`).getByRole('textbox', { name: 'Message' });
  await composer.tap();
  assert(await composer.evaluate((input) => input === document.activeElement), 'the composer has focus');
  await keyboardSteps([600, 550, 500, 450]);
  await settled(page);
  await checkComposer('the keyboard up');
  // A shorter screen still has room for the chat's header, a message, and the composer.
  await keyboardSteps([400, 350]);
  await settled(page);
  await checkComposer('a short screen with the keyboard up');
  await keyboardSteps([fit.viewport]);
  await composer.evaluate((input) => input.blur());

  await showTask(2, terminalAgent);
  await page.locator(`[data-task-agent="${terminalAgent}"] [data-pane-terminal]`).waitFor();
  await waitForAsync(page, (pane) => !!document.querySelector(`[data-task-agent="${pane}"] [data-task-terminal]`)?.checkVisibility(), terminalAgent);
  await settled(page);
  checkFills(await agentGeometry(terminalAgent), 'terminal');
  const terminalRows = () =>
    page.evaluate(async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().terminals.get(pane).rows as number;
    }, terminalAgent);
  const tallRows = await terminalRows();
  assert(tallRows >= 15, `the terminal has ${tallRows} rows`);
  // One fit for the keyboard, to the smaller box, not one per step on the way; the focused terminal's
  // bottom, where agents prompt, stays in view.
  const terminal = page.locator(`[data-task-agent="${terminalAgent}"] [data-pane-terminal]`);
  await terminal.tap();
  await waitForAsync(page, (pane) => !!document.activeElement?.closest(`[data-task-agent="${pane}"]`), terminalAgent);
  const reportedBefore = resizes.get(terminalAgent)?.length ?? 0;
  await keyboardSteps([600, 550, 500, 450]);
  await waitForAsync(page, async ({ pane, rows }) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().terminals.get(pane).rows < rows;
  }, { pane: terminalAgent, rows: tallRows });
  await settled(page);
  assert.equal(resizes.get(terminalAgent)!.slice(reportedBefore).length, 1, `resizes: ${resizes.get(terminalAgent)}`);
  const terminalShown = await agentShown(terminalAgent);
  assert(terminalShown.box.bottom <= terminalShown.area.bottom + 1, `the terminal's bottom is cut off: ${JSON.stringify(terminalShown)}`);
  await keyboardSteps([fit.viewport]);
  await waitForAsync(page, async ({ pane, rows }) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().terminals.get(pane).rows === rows;
  }, { pane: terminalAgent, rows: tallRows });
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  // A swipe over an unfocused full-screen agent scrolls the details, not the agent.
  // Full screen locally, as the swipe test above does, with the agent's input recorded.
  await page.evaluate(async (pane) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const term = useStore.getState().terminals.get(pane);
    const record = window as unknown as { input: string; term: unknown };
    record.input = '';
    record.term = term;
    term.onData((bytes: Uint8Array) => (record.input += new TextDecoder().decode(bytes)));
  }, terminalAgent);
  await write(page, '\x1b[?1049h');
  const swiped = await page.evaluate((pane) => {
    const detail = document.querySelector<HTMLElement>('[data-task-detail]')!;
    detail.scrollTop = detail.scrollHeight;
    const before = detail.scrollTop;
    const element = document.querySelector(`[data-task-agent="${pane}"] [data-pane-terminal]`)!;
    const target = element.querySelector('.term-row') ?? element;
    const rect = element.getBoundingClientRect();
    const send = (type: string, y: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      const touches = type === 'touchend' ? [] : [{ identifier: 1, clientX: rect.left + 50, clientY: y }];
      Object.defineProperty(event, 'touches', { value: touches });
      target.dispatchEvent(event);
    };
    const start = Math.max(rect.top, detail.getBoundingClientRect().top) + 20;
    send('touchstart', start);
    for (let y = start + 10; y <= start + 100; y += 10) send('touchmove', y);
    send('touchend', start + 100);
    return before - detail.scrollTop;
  }, terminalAgent);
  assert(swiped >= 90, `the swipe scrolled the details by ${swiped}px`);
  assert.equal(await takeInput(page), '', 'the agent got no keys from the swipe');
  await write(page, '\x1b[?1049l');
  await api(`/api/panes/${terminalAgent}`, { method: 'DELETE' });
  await api(`/api/panes/${chatAgent}`, { method: 'DELETE' });
  assert((await api(`/api/windows/${shownWindow}/select`, { method: 'POST' })).ok);
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.setState({ tasks: [] });
    useStore.getState().navigateFn('/agents/tasks');
  });
  await page.waitForURL(/\/agents\/tasks$/);
  // A page picked in the drawer by keyboard takes the keyboard once the drawer closes.
  await keys('Menu').tap();
  await drawer.locator('a[data-agents-page="epics"]').focus();
  await page.keyboard.press('Enter');
  await page.waitForURL(/\/agents\/epics$/);
  await page.locator('dialog.btm-side-nav').waitFor({ state: 'hidden' });
  await waitForAsync(page, () => document.activeElement?.matches('[data-agents-view]') ?? false);
  await page.keyboard.press('Tab');
  await page.waitForURL(/\/agents\/tasks$/);
  // Its header's Menu opens the drawer, as the dock's does in Panes.
  await keys('Menu').tap();
  await drawer.getByRole('link', { name: 'Panes', exact: true }).tap();
  await page.waitForURL((u) => u.pathname === panesUrl);
  await page.locator('dialog.btm-side-nav').waitFor({ state: 'hidden' });
  await agentsView.waitFor({ state: 'detached' });
  // The drawer is expanded even with the rail saved collapsed: the count sits at the row's end.
  const blockedPane = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    return state.getActivePaneId(state.sessions[0].id);
  });
  const notify = (hook_event_name: string) =>
    api(`/api/panes/${blockedPane}/notify`, {
      method: 'POST',
      body: JSON.stringify({ hook_event_name, session_id: 'mobile-agent', tool_name: 'Bash' }),
    });
  assert((await notify('PermissionRequest')).ok);
  await keys('Menu').tap();
  const agentsItem = drawer.getByRole('link', { name: /^Agents/ });
  await agentsItem.locator('[data-needs-you]').filter({ hasText: '1' }).waitFor({ timeout: 5000 });
  assert.equal((await agentsItem.innerText()).split('\n')[0].trim(), 'Agents', 'the drawer shows the plain label');
  const badgeInRow = await agentsItem.evaluate((item) => {
    const badge = item.querySelector('[data-needs-you]')!.getBoundingClientRect();
    const label = [...item.querySelectorAll('*')].find((el) => el.textContent === 'Agents')!.getBoundingClientRect();
    return badge.left > label.right;
  });
  assert(badgeInRow, 'the drawer puts the count after the label, not on the icon');
  assert((await notify('Stop')).ok);
  await agentsItem.tap();
  await page.waitForURL(/\/agents\/tasks$/);
  await page.locator('dialog.btm-side-nav').waitFor({ state: 'hidden' });
  // In landscape the nav is still a drawer, so Live panes' many hints stay one row that scrolls to its last.
  await page.setViewportSize({ width: 844, height: portrait.width });
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn('/agents/live');
  });
  await page.waitForURL(/\/agents\/live$/);
  const liveHints = agentsView.locator('[data-agents-hints]');
  const kill = liveHints.getByRole('button', { name: 'x: kill agent session' });
  await kill.waitFor();
  await keys('Menu').waitFor();
  const liveLayout = await liveHints.evaluate((el) => ({
    rows: new Set([...el.children].map((child) => Math.round(child.getBoundingClientRect().top))).size,
    overflows: el.scrollWidth > el.clientWidth,
  }));
  assert.deepEqual(liveLayout, { rows: 1, overflows: true }, JSON.stringify(liveLayout));
  await kill.scrollIntoViewIfNeeded();
  await kill.tap();
  const killDialog = page.getByRole('alertdialog', { name: 'Kill agent session?' });
  await killDialog.waitFor();
  await killDialog.getByRole('button', { name: 'Cancel' }).tap();
  await killDialog.waitFor({ state: 'hidden' });
  await page.setViewportSize(portrait);
  await keys('Menu').tap();
  await drawer.getByRole('link', { name: 'Panes', exact: true }).tap();
  await page.waitForURL((u) => u.pathname === panesUrl);
  await page.locator('dialog.btm-side-nav').waitFor({ state: 'hidden' });

  // `oodi pick` fits the screen and takes taps and the key bar's keys.
  const pickPane = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    return state.getActivePaneId(state.allSessions[0].id) as string;
  });
  const picker = page.locator('[data-pane-widget]');
  const pick = async () => {
    const list = `for i in 1 2 3 4; do printf 'choice-%s\\tA description much too long to fit on the screen of a phone\\n' "$i"; done`;
    await api(`/api/panes/${pickPane}/input`, {
      method: 'POST',
      body: JSON.stringify({ text: `clear; ${list} | "$OODI_BIN" pick; echo "rc=$?"`, keys: ['Enter'] }),
    });
    await page.waitForSelector('[data-pane-widget]:not(.opacity-0)');
  };
  const pickFilter = picker.locator('input');
  const pickOutput = async (expected: RegExp) => {
    let text = '';
    await poll(
      async () => {
        text = await (await api(`/api/panes/${pickPane}/capture`)).text();
        return expected.test(text);
      },
      { timeout: 15_000 },
    ).catch(() => assert.fail(`never saw ${expected} in:\n${text}`));
  };
  const selectedChoice = () => picker.locator('[aria-current="true"]').innerText();

  await pick();
  const box = (await picker.boundingBox())!;
  const screenWidth = await page.evaluate(() => innerWidth);
  assert(box.x >= 0 && box.x + box.width <= screenWidth, `menu fits: ${box.x}+${box.width} of ${screenWidth}`);
  assert(await pickFilter.evaluate((input) => input === document.activeElement), 'the filter has focus');
  for (const label of ['choice-1', 'choice-4']) {
    const row = picker.getByText(label, { exact: true });
    assert(await row.evaluate((el) => el.scrollWidth <= el.clientWidth), `${label} is not truncated`);
  }

  // The key bar moves the selection and keeps focus in the filter.
  await keys('Tab').tap();
  assert((await selectedChoice()).includes('choice-2'));
  await keys('Up').tap();
  assert((await selectedChoice()).includes('choice-1'));
  await keys('Ctrl').tap();
  await page.keyboard.type('n');
  assert((await selectedChoice()).includes('choice-2'), 'armed Ctrl reaches the menu');
  assert.equal(await pickFilter.inputValue(), '', 'armed Ctrl does not type');
  assert.equal(await keys('Ctrl').getAttribute('aria-pressed'), 'false', 'Ctrl applies once');
  assert(await pickFilter.evaluate((input) => input === document.activeElement), 'the filter keeps focus');

  // Esc on the key bar cancels.
  await keys('Esc').tap();
  await picker.waitFor({ state: 'detached' });
  await pickOutput(/rc=130/);

  // A tap chooses, and returns focus to the terminal.
  await pick();
  await picker.getByText('choice-3', { exact: true }).tap();
  await picker.waitFor({ state: 'detached' });
  await pickOutput(/^choice-3$/m);
  await pickOutput(/rc=0/);
  assert(
    await page.evaluate(() => document.activeElement?.closest('[data-pane-terminal]') !== null),
    'the terminal has focus again',
  );

  // With the keyboard hidden, Enter answers at once and leaves it hidden.
  await pick();
  await keys('Hide keyboard').tap();
  await keys('Down').tap();
  assert((await selectedChoice()).includes('choice-2'));
  assert(await pickFilter.evaluate((input) => input !== document.activeElement), 'the keyboard stays hidden');
  await keys('Enter').tap();
  await picker.waitFor({ state: 'detached' });
  await pickOutput(/^choice-2$/m);

  // Tapping the terminal doesn't take typing from the menu.
  await pick();
  await page.getByLabel('Terminal').first().tap({ force: true });
  await page.keyboard.type('choice-4');
  await waitForAsync(
    page,
    () => document.querySelector('[data-pane-widget] input')?.getAttribute('value') === 'choice-4',
  );
  assert((await picker.innerText()).includes('1/4'));
  await keys('Esc').tap();
  await picker.waitFor({ state: 'detached' });
  await pickOutput(/rc=130/);

  // `oodi confirm` and `input` fit too, and take taps and the key bar's keys.
  const ask = async (command: string) => {
    await api(`/api/panes/${pickPane}/input`, {
      method: 'POST',
      body: JSON.stringify({ text: `clear; "$OODI_BIN" ${command}; echo "rc=$?"`, keys: ['Enter'] }),
    });
    await page.waitForSelector('[data-pane-widget]:not(.opacity-0)');
  };
  const fits = async () => {
    const box = (await picker.boundingBox())!;
    assert(box.x >= 0 && box.x + box.width <= page.viewportSize()!.width, `it fits: ${JSON.stringify(box)}`);
  };
  await ask(`confirm 'Sure?'`);
  await fits();
  await picker.getByRole('button', { name: 'Yes' }).tap();
  await picker.waitFor({ state: 'detached' });
  await pickOutput(/rc=0/);
  await ask(`confirm 'Sure?'`);
  await keys('Left').tap();
  await waitForAsync(page, () => document.activeElement?.textContent === 'Yes');
  await keys('Esc').tap();
  await picker.waitFor({ state: 'detached' });
  await pickOutput(/rc=130/);
  await ask(`input --default typed`);
  await fits();
  assert.equal(await picker.locator('input').inputValue(), 'typed');
  await keys('Esc').tap();
  await picker.waitFor({ state: 'detached' });
  await pickOutput(/rc=130/);

  // A popup fills the screen and brings its own key bar, whose keys reach the program.
  await api(`/api/panes/${pickPane}/input`, {
    method: 'POST',
    body: JSON.stringify({
      text: `clear; "$OODI_BIN" popup sh -c 'echo popup-ready; od -An -c; read x'; echo "rc=$?"`,
      keys: ['Enter'],
    }),
  });
  const popup = page.locator('[data-popup]');
  await popup.getByText('popup-ready').waitFor();
  const popupBox = (await page.locator('dialog[open]').boundingBox())!;
  assert.equal(Math.round(popupBox.width), page.viewportSize()!.width, 'the popup fills the screen');
  const popupKeys = (name: string) => popup.getByRole('button', { name, exact: true });
  // A dialog takes no touches while it animates in (the connection's pulse never ends).
  await page.waitForFunction(() =>
    document
      .querySelector('dialog[open]')!
      .getAnimations({ subtree: true })
      .every((a) => a.playState !== 'running' || a.effect?.getComputedTiming().endTime === Infinity),
  );
  // The keys fit without scrolling.
  const overflow = await popupKeys('Esc').evaluate((button) => {
    const bar = button.parentElement!;
    return bar.scrollWidth - bar.clientWidth;
  });
  assert(overflow <= 0, `the keys overflow the bar by ${overflow}px`);
  await popupKeys('Esc').tap();
  for (let eof = 0; eof < 2; eof++) {
    await popupKeys('Ctrl').tap();
    await page.keyboard.type('d');
  }
  await popup.getByText('033').waitFor();
  await popupKeys('Enter').tap();
  await popup.waitFor({ state: 'detached' });
  await pickOutput(/rc=0/);

  // Touch screens show inactive tabs' close icons, but not over a hidden editor.
  const editorDir = mkdtempSync(path.join(tmpdir(), 'oodi-mobile-editor-'));
  const editorFiles = ['one.txt', 'two.txt'].map((name) => path.join(editorDir, name));
  for (const file of editorFiles) {
    writeFileSync(file, 'x\ny\n');
    const opened = await api(`/api/panes/${pickPane}/open-editor`, {
      method: 'POST',
      body: JSON.stringify({ path: file, line: null, editor: 'native' }),
    });
    assert(opened.ok);
  }
  // The visibility override is on the icon, so check it, not the editor or the span.
  // CSS, not roles: a hidden editor is aria-hidden.
  const closeIcon = page.locator('[role="tab"]', { hasText: 'one.txt' }).locator('[data-tab-close] svg');
  await closeIcon.waitFor();
  const iconVisibility = () => closeIcon.evaluate((icon) => getComputedStyle(icon).visibility);
  assert.equal(await iconVisibility(), 'visible');
  // Enter reaches the editor's text and its panels, which don't pass it on to the text.
  const editorText = page.locator('[data-native-editor]');
  const editorLines = () => editorText.locator('.cm-line').allInnerTexts();
  await editorText.getByText('x', { exact: true }).waitFor();
  const linesBefore = await editorLines();
  await editorText.focus();
  await keys('Ctrl').tap();
  await page.keyboard.type('g');
  const gotoLine = page.locator('.cm-dialog input');
  await gotoLine.waitFor();
  await gotoLine.fill('2');
  await page.locator('.cm-dialog-close').focus();
  await keys('Enter').tap();
  assert.deepEqual(await editorLines(), linesBefore, 'Enter in a panel does not edit the text');
  await gotoLine.focus();
  await keys('Enter').tap();
  await gotoLine.waitFor({ state: 'detached' });
  await page.getByText(/Ln 2,/).waitFor();
  await editorText.focus();
  await keys('Enter').tap();
  await waitForAsync(
    page,
    (lines) => document.querySelectorAll('[data-native-editor] .cm-line').length === lines + 1,
    linesBefore.length,
  );
  const editorView = (op: object) =>
    page.evaluate(
      async ({ pane, op }) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        useStore.getState().controlSendFn({ type: 'editor_view', pane_id: pane, op });
      },
      { pane: pickPane, op },
    );
  await editorView({ kind: 'hide' });
  await waitForAsync(
    page,
    () => getComputedStyle(document.querySelector('[data-editor-pane]')!).visibility === 'hidden',
  );
  assert.equal(await iconVisibility(), 'hidden');
  for (const file of editorFiles) await editorView({ kind: 'close', path: file });
  await page.locator('[data-editor-pane]').waitFor({ state: 'detached' });
  rmSync(editorDir, { recursive: true, force: true });

  // Installable: the manifest loads with the session cookie.
  const manifest = await page.evaluate(async () =>
    (await fetch('/manifest.webmanifest', { credentials: 'include' })).json(),
  );
  assert.equal(manifest.display, 'standalone');

  // A locked phone: iOS closes sockets while the page is suspended, and the
  // close can come after the page is shown again. That reconnects at once,
  // without the blocking dialog unless reconnecting takes long.
  const resumeContext = await browser.newContext({ ...devices['iPhone 15'] });
  await resumeContext.addInitScript(() => {
    let hidden = false;
    Object.defineProperty(document, 'visibilityState', { get: () => (hidden ? 'hidden' : 'visible') });
    Object.defineProperty(document, 'hidden', { get: () => hidden });
    const page = window as unknown as { setHidden(value: boolean): void; dialogs: string[] };
    page.setHidden = (value) => {
      hidden = value;
      document.dispatchEvent(new Event('visibilitychange'));
    };
    // Record even a dialog that opens and closes between assertions.
    page.dialogs = [];
    new MutationObserver(() => {
      for (const dialog of document.querySelectorAll('dialog[open]')) {
        const text = dialog.textContent ?? '';
        if (/Connection lost|Reconnecting/.test(text) && !page.dialogs.includes(text)) page.dialogs.push(text);
      }
    }).observe(document, { subtree: true, childList: true, attributes: true });
  });
  // While held, control sockets open but get no state, as when the network is slow to return.
  let holdControl = false;
  const controlSockets: { page: WebSocketRoute; server: WebSocketRoute | null }[] = [];
  await resumeContext.routeWebSocket(/\/ws\/control/, (socket) => {
    if (!holdControl) {
      controlSockets.push({ page: socket, server: socket.connectToServer() });
      return;
    }
    controlSockets.push({ page: socket, server: null });
    // Answer liveness probes, so only the missing state holds the reconnect up.
    socket.onMessage((message) => {
      if (typeof message === 'string' && JSON.parse(message).type === 'ping')
        socket.send(JSON.stringify({ type: 'command_result', request_id: null, error: null }));
    });
  });
  let panePath: string | undefined;
  let attachedPane: WebSocketRoute | undefined;
  const paneAttempts: number[] = [];
  let rejectedPaneAttempts = 0;
  await resumeContext.routeWebSocket(/\/ws\/pane\//, async (socket) => {
    const url = new URL(socket.url());
    if (!url.searchParams.has('mirror')) panePath ??= url.pathname;
    if (url.pathname !== panePath || url.searchParams.has('mirror')) {
      socket.connectToServer();
      return;
    }
    paneAttempts.push(Date.now());
    if (rejectedPaneAttempts > 0) {
      rejectedPaneAttempts--;
      socket.send(JSON.stringify({ type: 'error', message: 'Pane no longer exists' }));
      await socket.close();
      return;
    }
    socket.connectToServer().onMessage((message) => {
      socket.send(message);
      if (typeof message === 'string' && JSON.parse(message).type === 'ready') attachedPane = socket;
    });
  });
  const resumed = await resumeContext.newPage();
  resumed.on('pageerror', (error) => errors.push(error.stack || error.message));
  await connect(resumed);
  const dropControl = async () => {
    const next = controlSockets.length;
    const socket = controlSockets.at(-1)!;
    await socket.server?.close();
    await socket.page.close();
    return next;
  };
  const setHidden = (hidden: boolean) =>
    resumed.evaluate((hidden) => (window as unknown as { setHidden(value: boolean): void }).setHidden(hidden), hidden);
  const waitForControlAttempt = async (index: number) => {
    await poll(() => controlSockets[index], { message: 'the control socket should make another attempt' });
  };
  const controlConnected = async (index = 0) => {
    await waitForControlAttempt(index);
    await waitForAsync(resumed, async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().controlConnectionState === 'connected';
    });
  };
  const dialogs = () => resumed.evaluate(() => (window as unknown as { dialogs: string[] }).dialogs.splice(0));
  const connectionDialog = resumed.locator('dialog[open]', { hasText: /Connection lost|Reconnecting/ });
  const indicator = resumed.getByRole('progressbar', { name: 'Reconnecting…', exact: true });
  // A command sent while no socket is open isn't, and the toast saying so is worded like the dialog.
  const notSent = async (wording: string) => {
    await resumed.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().controlSendFn({ type: 'focus_client' });
    });
    await resumed.getByText(`${wording} The command was not sent.`, { exact: true }).first().waitFor();
  };
  const waitForPane = async () => {
    return (await poll(() => attachedPane, { message: 'the pane should finish attaching' }))!;
  };
  await controlConnected();

  // A pane that was ready gets an immediate retry after wake, even if its
  // replacement fails to attach after the WebSocket upgrade.
  const firstPane = await waitForPane();
  attachedPane = undefined;
  paneAttempts.length = 0;
  await setHidden(true);
  await setHidden(false);
  rejectedPaneAttempts = 2;
  const paneLostAt = Date.now();
  await firstPane.close();
  await waitForPane();
  assert.equal(paneAttempts.length, 3);
  assert(paneAttempts[0] - paneLostAt < 850, 'the attached pane should retry immediately after wake');
  assert(paneAttempts[1] - paneAttempts[0] >= 900, 'a rejected attachment should back off');
  assert(paneAttempts[2] - paneAttempts[1] >= 1900, 'consecutive attachment failures should increase the backoff');

  // Closed while hidden: back before the page is shown.
  await setHidden(true);
  await controlConnected(await dropControl());
  await setHidden(false);
  // Closed just after being shown (the wake came first): no 2 s wait.
  await setHidden(true);
  await setHidden(false);
  let lostAt = Date.now();
  await controlConnected(await dropControl());
  assert(Date.now() - lostAt < 1500, `reconnected in ${Date.now() - lostAt} ms`);
  assert.deepEqual(await dialogs(), [], 'a quick reconnect shows no dialog');

  // A slow reconnect after a resume gets a full grace period from when the page is shown.
  holdControl = true;
  await setHidden(true);
  await waitForControlAttempt(await dropControl());
  // A retry can fail before the network returns while the phone is still locked.
  await dropControl();
  // Delay: the time spent hidden, past the 3 s grace, is what's tested.
  await resumed.waitForTimeout(3200);
  lostAt = Date.now();
  await setHidden(false);
  assert.deepEqual(await dialogs(), [], 'time spent hidden must not show the reconnect dialog');
  await indicator.waitFor();
  assert.equal(await connectionDialog.count(), 0, 'no dialog during the grace period');
  await connectionDialog.waitFor({ timeout: 4500 });
  assert(Date.now() - lostAt > 2500, `dialog after ${Date.now() - lostAt} ms`);
  await indicator.waitFor({ state: 'detached' });
  assert.match((await connectionDialog.textContent()) ?? '', /Reconnecting…/);
  assert.doesNotMatch((await connectionDialog.textContent()) ?? '', /Connection lost/);
  holdControl = false;
  await controlConnected(await dropControl());
  await connectionDialog.waitFor({ state: 'detached' });

  // Once visible, one failed attempt is enough to block. Repeated failures change the title.
  holdControl = true;
  await setHidden(true);
  await setHidden(false);
  await waitForControlAttempt(await dropControl());
  await indicator.waitFor();
  const secondAttempt = await dropControl();
  await connectionDialog.waitFor({ timeout: 1500 });
  await notSent('Reconnecting…');
  assert.equal(await connectionDialog.getByText('Connection lost', { exact: true }).count(), 0);
  await waitForControlAttempt(secondAttempt);
  holdControl = false;
  const recovery = await dropControl();
  await connectionDialog.getByText('Connection lost', { exact: true }).waitFor();
  await controlConnected(recovery);
  await connectionDialog.waitFor({ state: 'detached' });

  // A socket that dies while the page is shown is lost, once reconnecting takes long.
  await waitForAsync(resumed, async () => {
    const { resuming } = await import('/src/lib/liveness.ts' as string);
    return !resuming();
  });
  holdControl = true;
  lostAt = Date.now();
  await dropControl();
  await indicator.waitFor();
  await notSent('Connection lost.');
  await connectionDialog.waitFor({ timeout: 4500 });
  assert(Date.now() - lostAt > 2500, `dialog after ${Date.now() - lostAt} ms`);
  assert.match((await connectionDialog.textContent()) ?? '', /Connection lost/);
  holdControl = false;
  await controlConnected(await dropControl());
  await connectionDialog.waitFor({ state: 'detached' });
  await resumeContext.close();

  assert.deepEqual(errors, []);
  console.log(
    'PASS mobile key bar, sticky modifiers, kitty encoding, swipes, prefix, narrow layout, viewport, process viewer, switcher, pane search, settings, nav drawer, task agents, pane widgets, popups, pairing, manifest, and quiet reconnects after a resume',
  );
} finally {
  await browser.close();
}
