/** Run with `bun browser-test-stack.ts agents-view-browser-test.ts`. */
import assert from 'node:assert/strict';
import type { Page } from 'playwright';
import { expectActionKeys, launchBrowser, poll, settled, waitForAsync } from './browser-test-utils';

const url = process.env.OODI_TEST_URL ?? 'http://localhost:5173';
const backend = process.env.OODI_TEST_BACKEND_URL ?? url;
const token = process.env.OODI_AUTH_TOKEN;
assert(token, 'OODI_AUTH_TOKEN is required');
const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };
const encoder = new TextEncoder();

interface Owner {
  id: string;
  ws: WebSocket;
}

const connect = async (pane: string, query: string) => {
  const ws = new (WebSocket as any)(`${backend.replace('http', 'ws')}/ws/pane/${pane}?${query}`, {
    headers: { Authorization: `Bearer ${token}` },
  }) as WebSocket;
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = reject;
  });
  return ws;
};

/** A viewer whose size has applied, if it is the pane's first: attaching sends a frame after that. */
const attach = async (pane: string, cols: number, rows: number) => {
  const ws = await connect(pane, `cols=${cols}&rows=${rows}`);
  await new Promise((resolve) => ws.addEventListener('message', resolve, { once: true }));
  return ws;
};

/**
 * Prints a burst of output at a size, with no viewer attached: `seq` can outrun
 * a socket, and the server drops a viewer that lags.
 */
const burst = async (pane: string, cols: number, rows: number, index: number) => {
  (await attach(pane, cols, rows)).close();
  // Computed, so the echoed command line doesn't match.
  const input = await fetch(`${url}/api/panes/${pane}/input`, {
    method: 'POST',
    headers,
    body: JSON.stringify({ text: `seq 1 20000; echo burst-$((${index}+1))`, keys: ['Enter'] }),
  });
  assert(input.ok);
  await poll(
    async () =>
      (await (await fetch(`${url}/api/panes/${pane}/output`, { headers })).text()).includes(`burst-${index + 1}`),
    { timeout: 30_000, message: `burst ${index} at ${cols}x${rows} did not finish` },
  );
};

/**
 * A hook-reported agent in a new session, whose resize history ends at `cols`×`rows`.
 * `beforeAnnounce` runs before tabs can learn of the agent.
 */
const startAgent = async (
  name: string,
  cols: number,
  rows: number,
  beforeAnnounce?: (pane: string) => Promise<unknown>,
  program = 'sleep 99999',
): Promise<Owner> => {
  const created = await fetch(`${url}/api/sessions`, { method: 'POST', headers, body: JSON.stringify({ name }) });
  assert(created.ok);
  const session = await created.json();
  const snapshot = await (await fetch(`${url}/api/sessions/${session.id}`, { headers })).json();
  const id = snapshot.windows[0].panes[0].id;
  // Enough output that the replay spans frames.
  const sizes = [
    [cols - 30, rows - 8],
    [cols + 40, rows + 6],
    [cols - 50, rows - 4],
  ];
  for (const [i, [c, r]] of sizes.entries()) await burst(id, c, r, i);
  const ws = await attach(id, cols, rows);
  // Hook-only agents end at a shell prompt: announce it once its program runs.
  const started = new Promise<void>((resolve, reject) => {
    const decoder = new TextDecoder();
    let output = '';
    const timer = setTimeout(() => reject(new Error(`${name}'s program never started`)), 15_000);
    const onMessage = (event: MessageEvent) => {
      if (typeof event.data === 'string') return;
      output += decoder.decode(event.data as ArrayBuffer, { stream: true });
      if (!output.includes('agent-started')) return;
      clearTimeout(timer);
      ws.removeEventListener('message', onMessage);
      resolve();
    };
    ws.addEventListener('message', onMessage);
  });
  // Formatted, so the echoed command line doesn't match.
  ws.send(encoder.encode(`clear; printf 'agent-%s\\n' started; ${program}\n`));
  await started;
  await beforeAnnounce?.(id);
  const hook = await fetch(`${url}/api/panes/${id}/notify`, {
    method: 'POST',
    headers,
    body: JSON.stringify({ hook_event_name: 'UserPromptSubmit', session_id: name }),
  });
  assert(hook.ok);
  return { id, ws };
};

/** A mirror's frames up to and including `ready`. */
const mirrorFrames = async (pane: string) => {
  const ws = await connect(pane, 'mirror=1');
  return new Promise<any[]>((resolve, reject) => {
    const frames: any[] = [];
    ws.onmessage = (event) => {
      frames.push(typeof event.data === 'string' ? JSON.parse(event.data) : { type: 'data' });
      if (frames.at(-1).type === 'ready') {
        ws.close();
        resolve(frames);
      }
    };
    setTimeout(() => reject(new Error('no ready frame')), 15_000);
  });
};

/** Shows the Agents view's Live panes, or goes back to the panes. */
const setOpen = async (page: Page, open: boolean) => {
  await page.evaluate(async (open) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const { panesPath } = await import('/src/lib/views.ts' as string);
    const state = useStore.getState();
    state.navigateFn(open ? '/agents/live' : panesPath(state.allSessions));
  }, open);
  await page.locator('[data-agents-view]').waitFor({ state: open ? 'visible' : 'detached', timeout: 5000 });
};

/** Logs tile rects each frame in `__layouts`, from the moment any are visible. */
const watchLayouts = (page: Page) =>
  page.evaluate(() => {
    const state = { layouts: [] as { x: number; y: number; w: number; h: number }[][], stop: false };
    (window as any).__watch = state;
    const tick = () => {
      const area = document.querySelector<HTMLElement>('[data-agent-tiles]');
      // Not while the dialog is still closed (`display: none`) or the tiles transparent.
      if (area?.checkVisibility({ opacityProperty: true })) {
        const tiles = [...area.querySelectorAll<HTMLElement>(':scope > [data-agent-tile]')]
          .filter((tile) => getComputedStyle(tile).opacity !== '0')
          .map((tile) => ({ x: tile.offsetLeft, y: tile.offsetTop, w: tile.offsetWidth, h: tile.offsetHeight }));
        if (tiles.length) {
          const last = state.layouts.at(-1);
          // Ignore cell measurement rounding.
          const moved =
            !last ||
            last.length !== tiles.length ||
            tiles.some((tile, i) =>
              (['x', 'y', 'w', 'h'] as const).some((key) => Math.abs(tile[key] - last[i][key]) > 2),
            );
          if (moved) state.layouts.push(tiles);
        }
      }
      if (!state.stop) requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  });

/** Waits for the current layout, so what follows can't land before the first sample. */
const baseline = (page: Page) => waitForAsync(page, () => (window as any).__watch.layouts.length > 0);

const stopWatching = (page: Page) =>
  page.evaluate(() => {
    const state = (window as any).__watch;
    state.stop = true;
    return state.layouts as { x: number; y: number; w: number; h: number }[][];
  });

// Session menu options are named by session, then their agents' states.
const optionName = (session: string) => new RegExp(`^${session.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\(`);

/** All of a tile count's mirrors have shown their replay. */
const replaysShown = (page: Page, count: number) =>
  waitForAsync(
    page,
    (count) =>
      [...document.querySelectorAll<HTMLElement>('[data-agent-mirror] .btm-wterm')].filter(
        (term) => getComputedStyle(term.parentElement!).visibility === 'visible',
      ).length === count,
    count,
  );

const agents = await Promise.all([
  startAgent('agent-a', 200, 50),
  startAgent('agent-b', 120, 40),
  startAgent('agent-c', 90, 24),
  startAgent('agent-d', 160, 45),
]);

const browser = await launchBrowser();
const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
await context.addInitScript(() => {
  const sockets: WebSocket[] = [];
  // Pane id -> ms to delay its mirrors' current_size frames, or null to drop them.
  const holds = new Map<string, number | null>();
  (window as any).__sockets = sockets;
  (window as any).__currentSizeHolds = holds;
  const onmessage = Object.getOwnPropertyDescriptor(WebSocket.prototype, 'onmessage')!;
  (window as any).WebSocket = new Proxy(window.WebSocket, {
    construct(target, args) {
      const socket: WebSocket = new (target as any)(...args);
      sockets.push(socket);
      const pane = /\/ws\/pane\/([^?]+)\?mirror=1/.exec(socket.url)?.[1];
      if (pane) {
        Object.defineProperty(socket, 'onmessage', {
          set(handler: (event: MessageEvent) => void) {
            onmessage.set!.call(socket, (event: MessageEvent) => {
              const held = typeof event.data === 'string' && event.data.includes('"current_size"') && holds.has(pane);
              if (!held) handler(event);
              else if (holds.get(pane) !== null) setTimeout(() => handler(event), holds.get(pane)!);
              if (typeof event.data === 'string' && event.data.includes('"type":"ready"'))
                (socket as any).__ready = true;
            });
          },
        });
      }
      return socket;
    },
  });
});
const page = await context.newPage();
try {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));

  // The current size precedes a replay that walks older sizes.
  const frames = await mirrorFrames(agents[0].id);
  assert.deepEqual(frames[0], { type: 'current_size', cols: 200, rows: 50 });
  const replayed = frames.filter((frame) => frame.type === 'size').map((frame) => [frame.cols, frame.rows]);
  assert(replayed.length > 1, `expected resize history, got ${JSON.stringify(replayed)}`);
  assert.deepEqual(replayed.at(-1), [200, 50]);

  await page.goto(`${url}/s/agent-a`);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().agentPanes.size === 4;
  });

  // Live panes are hidden at first; every agent is listed, grouped by state.
  const rows = page.locator('[data-agent-row]');
  const mirrorCount = () =>
    page.evaluate(() => ((window as any).__sockets as WebSocket[]).filter((s) => s.url.includes('mirror=1')).length);
  // The panes' own sockets, which a replay would open again.
  const paneSockets = () =>
    page.evaluate(
      () =>
        ((window as any).__sockets as WebSocket[]).filter(
          (s) => s.url.includes('/ws/pane/') && !s.url.includes('mirror=1'),
        ).length,
    );
  await page.locator('[data-pane-id] .btm-wterm').first().waitFor();
  const panesBefore = await paneSockets();
  await setOpen(page, true);
  await page.getByRole('heading', { name: 'No live panes shown' }).waitFor();
  assert.equal(await rows.count(), 4);
  assert.deepEqual(
    await page.$$eval('[data-agent-group]', (lists) => lists.map((list) => list.getAttribute('data-agent-group'))),
    ['working'],
  );
  assert.equal(await mirrorCount(), 0, 'hidden agents open no mirrors');

  // Show all: tiles appear once, at their final layout.
  await watchLayouts(page);
  await page.getByRole('button', { name: 'Show all', exact: true }).click();
  await replaysShown(page, 4);
  await settled(page);
  // absence: no later layout change.
  await page.waitForTimeout(300);
  const first = await stopWatching(page);
  assert.equal(first.length, 1, `showing all moved tiles: ${JSON.stringify(first)}`);
  const shown = first[0];
  assert.equal(shown.length, 4);
  // The card rows take exactly the height packing reserves (CHROME_H in AgentsView.tsx), so terminals aren't clipped.
  assert.deepEqual(
    await page.$$eval('[data-agent-tile]', (tiles) =>
      tiles.map((tile) => tile.clientHeight - tile.querySelector<HTMLElement>('[data-agent-mirror]')!.offsetHeight),
    ),
    [84, 84, 84, 84],
  );
  // Mirrors keep an 8px gutter inside their box, and their terminals fit inside it.
  assert.deepEqual(
    await page.$$eval('[data-agent-mirror]', (boxes) =>
      boxes.map((box) => {
        const outer = box.getBoundingClientRect();
        const term = box.querySelector('.btm-wterm')!.getBoundingClientRect();
        return (
          Math.abs(term.left - outer.left - 8) < 0.5 &&
          Math.abs(term.top - outer.top - 8) < 0.5 &&
          term.right <= outer.right - 8 + 1 &&
          term.bottom <= outer.bottom - 8 + 1
        );
      }),
    ),
    [true, true, true, true],
  );
  // Tile widths follow the panes' current columns, not the fallback.
  const widths = shown.map((tile) => tile.w).sort((a, b) => b - a);
  const perColumn = [200, 160, 120, 90].map((cols, i) => widths[i] / cols);
  assert(Math.max(...perColumn) / Math.min(...perColumn) < 1.1, JSON.stringify(shown));

  // The Agents view is a page beside the side nav, not a dialog.
  assert.equal(await page.evaluate(() => document.querySelectorAll(':modal').length), 0);
  // Going back to the panes shows the same terminals, without a new socket or replay.
  await setOpen(page, false);
  await page.locator('[data-pane-id] .btm-wterm').first().waitFor({ state: 'visible' });
  assert.equal(await paneSockets(), panesBefore, 'switching views must keep the pane sockets');
  // Reopening keeps the mirrors at the same layout.
  await settled(page);
  await watchLayouts(page);
  await setOpen(page, true);
  await replaysShown(page, 4);
  await settled(page);
  // absence: no later layout change.
  await page.waitForTimeout(300);
  const reopened = await stopWatching(page);
  assert.equal(reopened.length, 1, `reopen moved tiles: ${JSON.stringify(reopened)}`);

  const connectionsBeforeUsage = await page.evaluate(
    () => ((window as any).__sockets as WebSocket[]).filter((socket) => socket.url.includes('mirror=1')).length,
  );
  // Pages are routes: back returns to the last, and /agents opens the page shown last.
  const pageLink = (name: string) => page.locator(`a[data-agents-page="${name}"]`);
  const usageTab = pageLink('usage');
  assert.equal(await usageTab.getAttribute('href'), '/agents/usage');
  // A modified click is the browser's (a new tab), and leaves this one where it is.
  await page.evaluate(() => {
    const link = document.querySelector<HTMLElement>('a[data-agents-page="usage"]')!;
    // After React's handlers: keeps the browser from opening the new tab.
    window.addEventListener('click', (e) => e.preventDefault(), { once: true });
    link.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, metaKey: true, ctrlKey: true }));
  });
  // Navigating would be synchronous.
  await settled(page);
  assert.match(page.url(), /\/agents\/live$/, 'a modified click on a nav item must not navigate this tab');
  await usageTab.click();
  await page.getByRole('heading', { name: 'No usage received yet' }).waitFor();
  await page.waitForURL(/\/agents\/usage$/);
  await page.goBack();
  await page.waitForURL(/\/agents\/live$/);
  await page.goForward();
  await page.waitForURL(/\/agents\/usage$/);
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().navigateFn('/agents');
  });
  await page.waitForURL(/\/agents\/usage$/);
  await page.getByRole('heading', { name: 'No usage received yet' }).waitFor();
  await pageLink('live').click();
  await page.waitForURL(/\/agents\/live$/);
  await replaysShown(page, 4);
  assert.equal(
    await page.evaluate(
      () => ((window as any).__sockets as WebSocket[]).filter((socket) => socket.url.includes('mirror=1')).length,
    ),
    connectionsBeforeUsage,
    'switching to usage must preserve mirror sockets',
  );

  // The grid's keys work after switching pages with the mouse or the keyboard.
  // Numbers and Up/Down follow the list (by urgency), Left/Right the tiles.
  const ids = (selector: string, attribute: string) =>
    page.$$eval(selector, (els, attribute) => els.map((el) => el.getAttribute(attribute)!), attribute);
  const rowIds = await ids('[data-agent-row]', 'data-agent-row');
  const tileIds = await ids('[data-agent-tile]', 'data-agent-tile');
  const selectedTile = () =>
    page.evaluate(
      () => document.querySelector('[data-agent-tile]:has(input:checked)')?.getAttribute('data-agent-tile') ?? null,
    );
  const pressAndExpect = async (key: string, expected: string) => {
    await page.keyboard.press(key);
    await waitForAsync(
      page,
      (expected) =>
        document.querySelector('[data-agent-tile]:has(input:checked)')?.getAttribute('data-agent-tile') === expected,
      expected,
    );
  };
  const numberOf = (id: string) => String(rowIds.indexOf(id) + 1);
  // The grid opens on the active pane.
  await pressAndExpect('1', rowIds[0]);
  await pressAndExpect('2', rowIds[1]);
  await pressAndExpect('j', rowIds[2]);
  await pressAndExpect('k', rowIds[1]);
  await pressAndExpect(numberOf(tileIds[0]), tileIds[0]);
  await pressAndExpect('l', tileIds[1]);
  await pressAndExpect('l', tileIds[2]);
  await pressAndExpect('h', tileIds[1]);
  // A nav item opened from the keyboard hands the keyboard to its page.
  await pressAndExpect('1', rowIds[0]);
  await pageLink('workspaces').focus();
  await page.keyboard.press('Enter');
  await page.getByRole('heading', { name: 'No workspaces yet' }).waitFor();
  await page.waitForURL(/\/agents\/workspaces$/);
  await page.keyboard.press('2');
  assert.equal(await selectedTile(), rowIds[0], 'grid keys must not move the hidden selection');
  await pageLink('live').focus();
  await page.keyboard.press('Enter');
  await replaysShown(page, 4);
  await pressAndExpect('2', rowIds[1]);
  await pressAndExpect('1', rowIds[0]);

  // Tab cycles the pages, in the nav's order, and leaves the grid its keys.
  const selectedView = () => page.locator('[data-agents-page][aria-current="page"]').getAttribute('data-agents-page');
  await page.keyboard.press('Tab');
  await page.getByRole('heading', { name: 'No usage received yet' }).waitFor();
  assert.equal(await selectedView(), 'usage');
  // Empty states center on the page: no empty list column beside them.
  const centered = async (name: string) => {
    const heading = page.getByRole('heading', { name });
    await heading.waitFor();
    await settled(page);
    const [h, p] = await Promise.all([heading.boundingBox(), page.locator('#agents-tasks').boundingBox()]);
    assert(h && p, `${name} has no box`);
    const off = h.x + h.width / 2 - (p.x + p.width / 2);
    assert(Math.abs(off) <= 2, `${name} is ${off}px off center`);
  };
  await page.keyboard.press('Tab');
  await centered('Nothing needs you');
  assert.equal(await selectedView(), 'needs-you');
  await page.keyboard.press('Tab');
  await page.getByRole('heading', { name: 'No epics yet' }).waitFor();
  assert.equal(await selectedView(), 'epics');
  await page.keyboard.press('Tab');
  await centered('No tasks yet');
  assert.equal(await selectedView(), 'tasks');
  await page.keyboard.press('Tab');
  await page.getByRole('heading', { name: 'No workspaces yet' }).waitFor();
  assert.equal(await selectedView(), 'workspaces');
  await page.keyboard.press('Tab');
  await replaysShown(page, 4);
  assert.equal(await selectedView(), 'live');
  await page.keyboard.press('Shift+Tab');
  await page.getByRole('heading', { name: 'No workspaces yet' }).waitFor();
  await page.keyboard.press('Shift+Tab');
  await page.getByRole('heading', { name: 'No tasks yet' }).waitFor();
  assert.equal(await selectedView(), 'tasks');
  await page.keyboard.press('Shift+Tab');
  await page.getByRole('heading', { name: 'No epics yet' }).waitFor();
  assert.equal(await selectedView(), 'epics');
  await page.keyboard.press('Shift+Tab');
  await page.getByRole('heading', { name: 'Nothing needs you' }).waitFor();
  await page.keyboard.press('Shift+Tab');
  await page.getByRole('heading', { name: 'No usage received yet' }).waitFor();
  await page.keyboard.press('Shift+Tab');
  await replaysShown(page, 4);
  await pressAndExpect('2', rowIds[1]);
  await pressAndExpect('1', rowIds[0]);

  // Hidden agents leave the tiles, drop their mirror, and stay in the list.
  const tileCountNow = () => page.locator('[data-agent-tiles] [data-agent-mirror]').count();
  const openMirrors = () =>
    page.evaluate(
      () =>
        ((window as any).__sockets as WebSocket[]).filter(
          (socket) => socket.url.includes('mirror=1') && socket.readyState === WebSocket.OPEN,
        ).length,
    );
  const tilesAre = (count: number) =>
    waitForAsync(
      page,
      (count) => document.querySelectorAll('[data-agent-tiles] [data-agent-mirror]').length === count,
      count,
    );
  await page.keyboard.press(' ');
  await tilesAre(3);
  await waitForAsync(page, () => document.querySelectorAll('[data-agent-row][data-shown]').length === 3);
  await waitForAsync(
    page,
    () =>
      ((window as any).__sockets as WebSocket[]).filter(
        (socket) => socket.url.includes('mirror=1') && socket.readyState === WebSocket.OPEN,
      ).length === 3,
  );
  assert.equal(await rows.count(), 4, 'hidden agents stay listed');
  // Space again shows it.
  await page.keyboard.press(' ');
  await replaysShown(page, 4);
  // Only the eye toggles; it keeps the grid open.
  const eye = (id: string) => page.locator(`[data-agent-row="${id}"] [data-agent-eye]`);
  await eye(rowIds[2]).click();
  await tilesAre(3);
  assert.equal(await page.locator('[data-agents-view]').count(), 1, 'the eye must not leave the grid');
  await eye(rowIds[2]).click();
  await replaysShown(page, 4);
  // `o` shows only the selected agent, and again shows all.
  await page.keyboard.press('2');
  await page.keyboard.press('o');
  await tilesAre(1);
  assert.equal(await selectedTile(), rowIds[1]);
  await page.keyboard.press('o');
  await replaysShown(page, 4);
  assert.equal(await tileCountNow(), 4);
  assert.equal(await openMirrors(), 4);
  await pressAndExpect('1', rowIds[0]);
  // Enter on a focused sidebar control activates it, not the selected agent.
  await page.keyboard.press('o');
  await tilesAre(1);
  await page.getByRole('button', { name: 'Show all' }).focus();
  await page.keyboard.press('Enter');
  await replaysShown(page, 4);
  assert.equal(await page.locator('[data-agents-view]').count(), 1, 'Show all must not leave the grid');
  await eye(rowIds[2]).focus();
  await page.keyboard.press('Enter');
  await waitForAsync(
    page,
    (id) => !document.querySelector(`[data-agent-row="${id}"]`)!.hasAttribute('data-shown'),
    rowIds[2],
  );
  assert.equal(await page.locator('[data-agents-view]').count(), 1, 'an eye must not leave the grid');
  await eye(rowIds[2]).focus();
  await page.keyboard.press('Enter');
  await replaysShown(page, 4);
  await pressAndExpect('1', rowIds[0]);

  // Space on a focused row shows or hides it rather than going to the pane.
  await page.locator(`[data-agent-row="${rowIds[2]}"] button:not([aria-pressed])`).focus();
  await page.keyboard.press(' ');
  await tilesAre(3);
  assert.equal(await page.locator('[data-agents-view]').count(), 1, 'Space on a row must not leave the grid');
  await page.keyboard.press(' ');
  await replaysShown(page, 4);
  await page.locator('[data-agents-view]').focus();

  // Clicking a row goes to its pane, shown or not; so does Enter on a focused row,
  // which arrows keep on the selected one.
  const sessionOf = (pane: string) =>
    page.evaluate(async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore
        .getState()
        .allSessions.find((s: any) => s.windows.some((w: any) => w.panes.some((p: any) => p.id === pane)))
        .name as string;
    }, pane);
  // The session menu lists one session's agents; `s` cycles all → each session → all.
  const sessionMenu = page.getByRole('combobox', { name: 'Session' });
  const storedSession = () => page.evaluate(() => localStorage.getItem('oodi-agent-session'));
  const sessionIdOf = (pane: string) =>
    page.evaluate(async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore
        .getState()
        .allSessions.find((s: any) => s.windows.some((w: any) => w.panes.some((p: any) => p.id === pane))).id as string;
    }, pane);
  const rowsAre = (count: number) =>
    waitForAsync(page, (count) => document.querySelectorAll('[data-agent-row]').length === count, count);
  assert.match((await sessionMenu.textContent())!, /All sessions/);
  const filtered = await sessionIdOf(rowIds[1]);
  const filteredName = await sessionOf(rowIds[1]);
  // Options are named by session, then their agents' states.
  const sessionOption = (name: string) => page.getByRole('option', { name: optionName(name) });
  const agentCount = (summary: string) =>
    [...summary.matchAll(/(\d+) (?:blocked|done|working|waiting|idle)/g)].reduce((n, [, count]) => n + +count, 0);
  await sessionMenu.click();
  // Session names are identifiers, in the terminal font; All sessions isn't.
  assert.equal(await sessionOption(filteredName).locator('.btm-mono').count(), 1);
  assert.equal(await sessionOption('All sessions').locator('.btm-mono').count(), 0);
  // Each session sums its agents' states, and All sessions every agent's.
  assert.equal(agentCount((await sessionOption(filteredName).textContent())!), 1);
  assert.equal(agentCount((await sessionOption('All sessions').textContent())!), 4);
  assert.match((await sessionMenu.textContent())!, /All sessions\s*\(\d+ working\)/);
  await sessionOption(filteredName).click();
  assert.equal(await sessionMenu.locator('.btm-mono').count(), 1);
  assert.equal(agentCount((await sessionMenu.textContent())!), 1);
  await rowsAre(1);
  await tilesAre(1);
  assert.equal(await page.locator('[data-agent-row]').getAttribute('data-agent-row'), rowIds[1]);
  assert.equal(await storedSession(), filtered);
  assert.equal(await page.locator('[data-agents-view]').count(), 1, 'choosing a session must not leave the grid');
  // The grid gets its keys back from the menu, without a refocus: Space hides and shows the tile.
  const focusIsDialog = () => waitForAsync(page, () => document.activeElement?.matches('[data-agents-view]') ?? false);
  await focusIsDialog();
  await page.keyboard.press(' ');
  await tilesAre(0);
  await page.keyboard.press(' ');
  await tilesAre(1);
  // Hide all hides only the listed agents.
  await page.getByRole('button', { name: 'Hide all', exact: true }).click();
  await tilesAre(0);
  // A renamed session stays chosen.
  const rename = (name: string) =>
    fetch(`${url}/api/sessions/${filtered}/rename`, { method: 'POST', headers, body: JSON.stringify({ name }) });
  assert((await rename('renamed-b')).ok);
  await waitForAsync(page, () => /renamed-b/.test(document.querySelector('[role="combobox"]')?.textContent ?? ''));
  // A long name ellipsizes, keeping at least half the row, and the short summary stays whole.
  const long = 'renamed-b-with-a-much-longer-name-than-the-menu-fits';
  assert((await rename(long)).ok);
  await waitForAsync(page, (long) => document.querySelector('[role="combobox"]')?.textContent?.includes(long), long);
  const fit = await sessionMenu.evaluate((menu) => {
    const name = menu.querySelector<HTMLElement>('.btm-mono')!;
    const summary = [...menu.querySelectorAll<HTMLElement>('*')].find((el) => el.textContent === '(1 working)')!;
    const row = name.parentElement!.parentElement!;
    return {
      row: row.clientWidth,
      name: name.clientWidth,
      cut: name.scrollWidth > name.clientWidth,
      summary: summary.clientWidth,
      summaryCut: summary.scrollWidth > summary.clientWidth,
      inside: row.getBoundingClientRect().right <= menu.getBoundingClientRect().right,
    };
  });
  assert(fit.cut && fit.inside && fit.name >= fit.row / 2 - 1, JSON.stringify(fit));
  assert(fit.summary > 0 && !fit.summaryCut, JSON.stringify(fit));
  await rowsAre(1);
  assert((await rename(filteredName)).ok);
  // Cycling ends back at all sessions, with the others' tiles kept.
  const sessionCount = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().allSessions.length as number;
  });
  // `s` from a row that leaves the list keeps focus in the grid.
  await page.locator(`[data-agent-row="${rowIds[1]}"] button:not([aria-pressed])`).focus();
  await page.keyboard.press('s');
  await focusIsDialog();
  for (let i = 0; i <= sessionCount && !/All sessions/.test((await sessionMenu.textContent())!); i++)
    await page.keyboard.press('s');
  await rowsAre(4);
  assert.equal(await storedSession(), null);
  await tilesAre(3);
  await page.getByRole('button', { name: 'Show all', exact: true }).click();
  await replaysShown(page, 4);
  // A chosen session that closes falls back to all sessions.
  const created = await fetch(`${url}/api/sessions`, {
    method: 'POST',
    headers,
    body: JSON.stringify({ name: 'agentless' }),
  });
  assert(created.ok);
  const agentless = (await created.json()).id as string;
  // The chevron opens the menu with focus on it, so Esc closes only the menu.
  const box = (await sessionMenu.locator('..').boundingBox())!;
  await page.mouse.click(box.x + box.width - 8, box.y + box.height / 2);
  await page.getByRole('listbox').waitFor();
  await waitForAsync(page, () => document.activeElement?.getAttribute('role') === 'combobox');
  await page.keyboard.press('Escape');
  await page.getByRole('listbox').waitFor({ state: 'hidden' });
  assert.equal(await page.locator('[data-agents-view]').count(), 1, 'Esc in the menu must not close the grid');
  // Choosing by keyboard also gives the grid its keys back.
  await page.keyboard.press('Enter');
  await page.getByRole('listbox').waitFor();
  await page.keyboard.type('agentless');
  await page.keyboard.press('Enter');
  await rowsAre(0);
  await focusIsDialog();
  assert.match((await sessionMenu.textContent())!, /agentless\s*\(no agents\)/);
  await page.getByText('No agents in this session', { exact: false }).first().waitFor();
  // The footer offers only the keys that still do something.
  assert.equal(await page.getByText('go to pane', { exact: true }).count(), 0);
  assert.equal(await page.getByText('next session', { exact: true }).count(), 1);
  assert((await fetch(`${url}/api/sessions/${agentless}`, { method: 'DELETE', headers })).ok);
  await rowsAre(4);
  await waitForAsync(page, () => /All sessions/.test(document.querySelector('[role="combobox"]')?.textContent ?? ''));
  await replaysShown(page, 4);
  await pressAndExpect('1', rowIds[0]);

  const leavesFor = async (pane: string, go: () => Promise<unknown>) => {
    const session = await sessionOf(pane);
    await go();
    await page.waitForURL(new RegExp(`/s/${session}\\b`), { timeout: 5000 });
    await page.locator('[data-agents-view]').waitFor({ state: 'detached', timeout: 5000 });
    await setOpen(page, true);
    await replaysShown(page, 4);
    await pressAndExpect('1', rowIds[0]);
  };
  await leavesFor(rowIds[3], () =>
    page.locator(`[data-agent-row="${rowIds[3]}"]`).click({ position: { x: 60, y: 12 } }),
  );
  await leavesFor(rowIds[1], async () => {
    await page.locator(`[data-agent-row="${rowIds[0]}"] button:not([aria-pressed])`).focus();
    await pressAndExpect('ArrowDown', rowIds[1]);
    await waitForAsync(
      page,
      (id) => document.activeElement?.closest('[data-agent-row]')?.getAttribute('data-agent-row') === id,
      rowIds[1],
    );
    await page.keyboard.press('Enter');
  });

  // Reconnecting mirrors replay old sizes without moving tiles.
  await watchLayouts(page);
  await baseline(page);
  const mirrorSockets = () =>
    page.evaluate(
      () => ((window as any).__sockets as WebSocket[]).filter((socket) => socket.url.includes('mirror=1')).length,
    );
  const before = await mirrorSockets();
  await page.evaluate(() => {
    for (const socket of (window as any).__sockets as WebSocket[]) {
      if (socket.url.includes('mirror=1') && socket.readyState === WebSocket.OPEN) socket.close();
    }
  });
  await waitForAsync(
    page,
    (count) =>
      ((window as any).__sockets as WebSocket[]).filter((socket) => socket.url.includes('mirror=1')).length >= count,
    before + 4,
  );
  await waitForAsync(page, () =>
    ((window as any).__sockets as WebSocket[])
      .filter((socket) => socket.url.includes('mirror=1'))
      .slice(-4)
      .every((socket) => (socket as any).__ready),
  );
  await replaysShown(page, 4);
  await settled(page);
  // absence: no later layout change.
  await page.waitForTimeout(300);
  const reconnected = await stopWatching(page);
  assert.equal(reconnected.length, 1, `reconnect moved tiles: ${JSON.stringify(reconnected)}`);

  // A live resize still changes the layout, once.
  await watchLayouts(page);
  await baseline(page);
  agents[2].ws.send(JSON.stringify({ type: 'resize', cols: 180, rows: 48 }));
  await waitForAsync(page, () => (window as any).__watch.layouts.length > 1);
  await settled(page);
  // absence: no third layout.
  await page.waitForTimeout(300);
  const resized = await stopWatching(page);
  assert.equal(resized.length, 2, `live resize: ${JSON.stringify(resized)}`);
  const narrowest = (layout: { w: number }[]) => Math.min(...layout.map((tile) => tile.w));
  assert(narrowest(resized[1]) > narrowest(resized[0]), JSON.stringify(resized));

  // A new agent is listed, hidden; shown, it joins in one layout change, without a placeholder size.
  const late = await startAgent('agent-e', 100, 30);
  agents.push(late);
  await waitForAsync(page, () => document.querySelectorAll('[data-agent-row]').length === 5);
  assert.equal(await tileCountNow(), 4, 'new agents start hidden');
  await watchLayouts(page);
  await baseline(page);
  await eye(late.id).click();
  await replaysShown(page, 5);
  await settled(page);
  // absence: no third layout.
  await page.waitForTimeout(300);
  const joined = await stopWatching(page);
  assert.equal(joined.length, 2, `new agent: ${JSON.stringify(joined)}`);
  assert.equal(joined[1].length, 5);

  // A mirror that never reports its size gets the fallback, on its own timer.
  const hold = (delay: number | null) => (pane: string) =>
    page.evaluate(([pane, delay]) => (window as any).__currentSizeHolds.set(pane, delay), [pane, delay] as const);
  const tileCount = (count: number) =>
    waitForAsync(page, (count) => (window as any).__watch.layouts.at(-1).length === count, count);
  await watchLayouts(page);
  await baseline(page);
  const stuck = await startAgent('agent-stuck', 110, 30, hold(null));
  agents.push(stuck);
  await eye(stuck.id).click();
  await tileCount(6);
  await stopWatching(page);

  // Meanwhile, a slow agent still joins at its own size, not the fallback.
  await watchLayouts(page);
  await baseline(page);
  const slow = await startAgent('agent-slow', 70, 20, hold(300));
  agents.push(slow);
  await eye(slow.id).click();
  await tileCount(7);
  await settled(page);
  // absence: no fallback-size layout, past its held (300 ms) size.
  await page.waitForTimeout(1000);
  const slowLayouts = await stopWatching(page);
  assert.equal(slowLayouts.length, 2, `slow agent beside a stuck one: ${JSON.stringify(slowLayouts)}`);

  // An agent that starts while the view is closed is listed on reopening and shows at its own size.
  await setOpen(page, false);
  await settled(page);
  const closedAgent = await startAgent('agent-closed', 130, 35);
  agents.push(closedAgent);
  await waitForAsync(
    page,
    async (id) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().agentPanes.has(id);
    },
    closedAgent.id,
  );
  await setOpen(page, true);
  await eye(closedAgent.id).click();
  await replaysShown(page, 8);
  await waitForAsync(page, () => getComputedStyle(document.querySelector('[data-agent-tiles]')!).opacity === '1');
  const tileWidthPerColumn = (name: string, cols: number) =>
    page.evaluate(
      ([name, cols]) => {
        const tile = [...document.querySelector('[data-agent-tiles]')!.children].find((tile) =>
          tile.textContent!.includes(name as string),
        ) as HTMLElement;
        return tile.offsetWidth / (cols as number);
      },
      [name, cols] as const,
    );
  const ratio = (await tileWidthPerColumn('agent-closed', 130)) / (await tileWidthPerColumn('agent-a', 200));
  assert(ratio > 0.9 && ratio < 1.1, `closed-start agent's size: ${ratio}`);

  // The kill button sends two separate Ctrl-Cs.
  const victim = await startAgent(
    'agent-kill',
    100,
    30,
    undefined,
    // Its own process group, so the agent doesn't end at a prompt. Raw mode
    // counts each Ctrl-C byte, as agents read them; SIGINTs can merge under load.
    String.raw`sh -c 'stty raw -echo opost; n=0; x=$(printf "\003"); while c=$(dd bs=1 count=1 2>/dev/null); [ -n "$c" ]; do if [ "$c" = "$x" ]; then n=$((n+1)); echo int-$n; fi; done'`,
  );
  agents.push(victim);
  await eye(victim.id).click();
  await replaysShown(page, 9);
  const killButton = page
    .locator('[data-agent-tiles] > div', { hasText: 'agent-kill' })
    // The card's role makes its buttons presentational.
    .locator('button[aria-label="Kill agent session"]');
  await killButton.hover();
  await page.getByRole('tooltip').filter({ hasText: 'Kill agent session (x)' }).waitFor({ timeout: 5000 });
  const interrupts = async () => {
    const output = await (await fetch(`${url}/api/panes/${victim.id}/output`, { headers })).text();
    // The echoed command has `int-$n`.
    return Math.max(0, ...[...output.matchAll(/int-(\d+)/g)].map((match) => Number(match[1])));
  };
  // It asks first; Escape and `n` cancel, leaving the grid open with its keys.
  const alert = page.getByRole('alertdialog');
  for (const cancelKey of ['Escape', 'n']) {
    await killButton.click();
    await alert.waitFor({ timeout: 5000 });
    assert.match(await alert.innerText(), /agent-kill/);
    await page.keyboard.press(cancelKey);
    await alert.waitFor({ state: 'hidden', timeout: 5000 });
    assert.equal(await page.locator('[data-agents-view]').count(), 1, `${cancelKey} must not close the grid`);
    await waitForAsync(page, () => document.activeElement === document.querySelector('[data-agents-view]'));
  }
  await settled(page);
  // absence: no Ctrl-C reaches the program.
  await page.waitForTimeout(400);
  assert.equal(await interrupts(), 0, 'a canceled kill sends nothing');
  await killButton.click();
  await alert.getByRole('button', { name: 'Kill session', exact: true }).click();
  await alert.waitFor({ state: 'hidden', timeout: 5000 });
  await poll(async () => (await interrupts()) >= 2, { timeout: 5000 }).catch(async () =>
    assert.fail(`kill sent ${await interrupts()} interrupts`),
  );
  // absence: no third Ctrl-C.
  await Bun.sleep(500);
  assert.equal(await interrupts(), 2);

  // A confirmation for an agent that exits is dismissed.
  const agentId = () =>
    page.evaluate(async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const panes = useStore.getState().allSessions.flatMap((s: any) => s.windows.flatMap((w: any) => w.panes));
      return panes.find((p: any) => p.id === pane)?.agent_id as number | null;
    }, victim.id);
  const exited = await agentId();
  assert(exited != null);
  const notify = (pane: string, event: string, session: string) =>
    fetch(`${url}/api/panes/${pane}/notify`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ hook_event_name: event, session_id: session }),
    }).then((res) => assert(res.ok));
  await killButton.click();
  await alert.waitFor({ timeout: 5000 });
  await notify(victim.id, 'SessionEnd', 'agent-kill');
  await alert.waitFor({ state: 'hidden', timeout: 5000 });
  assert.equal(await page.locator('[data-agents-view]').count(), 1, 'an exited agent must not close the grid');
  await page.keyboard.press('y');
  // The server sends nothing for that agent, even to one replacing it.
  await notify(victim.id, 'UserPromptSubmit', 'agent-kill-2');
  await waitForAsync(
    page,
    async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().agentPanes.has(pane);
    },
    victim.id,
  );
  assert.notEqual(await agentId(), exited);
  const control = new (WebSocket as any)(`${backend.replace('http', 'ws')}/ws/control`, {
    headers: { Authorization: `Bearer ${token}` },
  }) as WebSocket;
  const result = new Promise<any>((resolve) => {
    control.onmessage = (event) => {
      const msg = JSON.parse(event.data as string);
      if (msg.type === 'command_result' && msg.request_id === 'stale-kill') resolve(msg);
    };
  });
  await new Promise((resolve) => (control.onopen = resolve));
  control.send(JSON.stringify({ type: 'kill_agent', pane_id: victim.id, agent_id: exited, request_id: 'stale-kill' }));
  assert.match((await result).error ?? '', /already exited/);
  control.close();
  // absence: no Ctrl-C reaches the program.
  await Bun.sleep(400);
  assert.equal(await interrupts(), 2, 'a stale kill sends nothing');

  // A notification's View pane leaves the grid for that pane, closing a confirmation.
  await killButton.click();
  await alert.waitFor({ timeout: 5000 });
  await notify(closedAgent.id, 'Stop', 'agent-closed');
  await page.getByRole('button', { name: 'View pane', exact: true }).click({ timeout: 5000 });
  await page.waitForURL(/\/s\/agent-closed\b/, { timeout: 5000 });
  await page.locator('[data-agents-view]').waitFor({ state: 'detached', timeout: 5000 });
  assert.equal(await page.evaluate(() => document.querySelectorAll(':modal').length), 0, 'no modal is left');
  await page.locator(`[data-pane-id="${closedAgent.id}"]`).click({ timeout: 5000 });

  // `b` sends one prompt to the agents ticked, and closes back to the grid.
  await setOpen(page, true);
  await page.locator('[data-agents-view]').waitFor({ timeout: 5000 });
  await waitForAsync(page, () => !!document.querySelector('[data-agents-view]')?.contains(document.activeElement));
  const broadcast = page.getByRole('dialog', { name: 'Broadcast prompt' });
  const promptBox = broadcast.getByRole('textbox', { name: 'Prompt' });
  const row = (name: string) => broadcast.locator('li', { hasText: `${name} ›` }).getByRole('checkbox');
  const checkedRows = () => broadcast.getByRole('checkbox', { checked: true }).count();
  const openBroadcast = async () => {
    await page.keyboard.press('b');
    await broadcast.waitFor({ timeout: 5000 });
    await waitForAsync(page, () => document.activeElement?.tagName === 'TEXTAREA');
  };
  const received = async (pane: string) =>
    (await (await fetch(`${url}/api/panes/${pane}/output`, { headers })).text()).includes('broadcast-$');
  await openBroadcast();
  await broadcast.getByRole('button', { name: 'Select none', exact: true }).click();
  await row('agent-a').check();
  await row('agent-b').check();
  await promptBox.fill('broadcast-$((6*7))');
  // Closing keeps the draft with its recipients.
  await page.keyboard.press('Escape');
  await broadcast.waitFor({ state: 'hidden', timeout: 5000 });
  await openBroadcast();
  assert.equal(await promptBox.inputValue(), 'broadcast-$((6*7))');
  assert.equal(await checkedRows(), 2, 'reopening keeps the ticks');
  // A new agent in a ticked pane isn't ticked for the old one.
  for (const [event, session] of [
    ['SessionEnd', 'agent-b'],
    ['UserPromptSubmit', 'agent-b-2'],
  ]) {
    const hook = await fetch(`${url}/api/panes/${agents[1].id}/notify`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ hook_event_name: event, session_id: session }),
    });
    assert(hook.ok);
  }
  await poll(async () => (await checkedRows()) === 1, { timeout: 5000, message: 'a replaced agent stays ticked' });
  assert(await row('agent-a').isChecked());
  await page.keyboard.press('Enter');
  await broadcast.waitFor({ state: 'hidden', timeout: 5000 });
  assert.equal(await page.locator('[data-agents-view]').count(), 1, 'the grid stays open');
  await poll(() => received(agents[0].id), { timeout: 5000, message: 'agent-a got no prompt' });
  for (const agent of [agents[1], agents[2]]) assert(!(await received(agent.id)), 'an unticked agent gets nothing');
  // Sending clears the draft.
  await openBroadcast();
  assert.equal(await promptBox.inputValue(), '');
  await page.keyboard.press('Escape');
  await broadcast.waitFor({ state: 'hidden', timeout: 5000 });
  // Changing the session filter ticks every eligible agent again, keeping the draft's text.
  const eligibleRows = () => broadcast.getByRole('checkbox', { disabled: false }).count();
  const chooseSession = async (name: string) => {
    await page.getByRole('combobox', { name: 'Session' }).click();
    await page.getByRole('option', { name: optionName(name) }).click();
    await waitForAsync(page, () => document.activeElement?.matches('[data-agents-view]') ?? false);
  };
  await openBroadcast();
  await broadcast.getByRole('button', { name: 'Select none', exact: true }).click();
  assert.equal(await checkedRows(), 0);
  await promptBox.fill('kept draft');
  await page.keyboard.press('Escape');
  await broadcast.waitFor({ state: 'hidden', timeout: 5000 });
  await chooseSession('agent-c');
  await openBroadcast();
  assert.equal(await promptBox.inputValue(), 'kept draft');
  assert.equal(await broadcast.getByRole('checkbox').count(), 1);
  assert.equal(await checkedRows(), 1, 'the filtered session is ticked');
  await page.keyboard.press('Escape');
  await broadcast.waitFor({ state: 'hidden', timeout: 5000 });
  await chooseSession('All sessions');
  await openBroadcast();
  assert.equal(await promptBox.inputValue(), 'kept draft');
  assert((await eligibleRows()) > 1);
  assert.equal(await checkedRows(), await eligibleRows(), 'all sessions are ticked');
  await promptBox.fill('');
  await page.keyboard.press('Escape');
  await broadcast.waitFor({ state: 'hidden', timeout: 5000 });
  await setOpen(page, false);

  // Tiles of mixed heights take the largest scale any ordered rows allow, where greedy
  // wrapping can settle smaller, and an overflowing layout scrolls back to its first row.
  await setOpen(page, true);
  await page.getByRole('button', { name: 'Hide all', exact: true }).click();
  await tilesAre(0);
  const mixed = [];
  for (const [i, rows] of [12, 24, 48, 48].entries()) mixed.push(await startAgent(`agent-mixed-${i}`, 100, rows));
  agents.push(...mixed);
  for (const agent of mixed) {
    await eye(agent.id).waitFor({ timeout: 5000 });
    await eye(agent.id).click();
  }
  await replaysShown(page, 4);
  const tileLayout = () =>
    page.evaluate(() => {
      const area = document.querySelector<HTMLElement>('[data-agent-tiles]')!;
      area.scrollTo(0, 0);
      const box = area.getBoundingClientRect();
      const tiles = [...area.querySelectorAll<HTMLElement>(':scope > [data-agent-tile]')].map((tile) => {
        const rect = tile.getBoundingClientRect();
        return { w: rect.width, h: rect.height, top: rect.top - box.top, left: rect.left - box.left };
      });
      return {
        w: area.clientWidth,
        h: area.clientHeight,
        scrollH: area.scrollHeight,
        gap: parseFloat(getComputedStyle(area).columnGap),
        tiles,
      };
    });
  // The largest factor by which the terminals could grow and still fit, over every ordered split into rows.
  const headroom = ({ w, h, gap, tiles }: Awaited<ReturnType<typeof tileLayout>>) => {
    const fits = (f: number, breaks: boolean[]) => {
      let height = -gap;
      for (let i = 0; i < tiles.length;) {
        let j = i + 1;
        while (j < tiles.length && !breaks[j]) j++;
        const row = tiles.slice(i, j);
        const width = row.reduce((sum, t) => sum + (t.w - 24) * f + 24, 0) + gap * (row.length - 1);
        if (width > w + 0.5) return false;
        height += gap + Math.max(...row.map((t) => (t.h - 84) * f + 84));
        i = j;
      }
      return height <= h + 0.5;
    };
    let best = 0;
    for (let mask = 0; mask < 1 << (tiles.length - 1); mask++) {
      const breaks = tiles.map((_, i) => i > 0 && (mask & (1 << (i - 1))) !== 0);
      let lo = 0;
      let hi = 10;
      for (let k = 0; k < 40; k++) {
        const mid = (lo + hi) / 2;
        if (fits(mid, breaks)) lo = mid;
        else hi = mid;
      }
      best = Math.max(best, lo);
    }
    return best;
  };
  // Waits for the tiles to repack at a new viewport and hold still for 10 frames.
  const resizeTo = async (viewport: { width: number; height: number }) => {
    const before = await page.evaluate(() => document.querySelector('[data-agent-tiles]')!.clientWidth);
    await page.setViewportSize(viewport);
    await waitForAsync(
      page,
      async (before) => {
        const area = document.querySelector<HTMLElement>('[data-agent-tiles]')!;
        const sample = () =>
          area.clientWidth +
          [...area.querySelectorAll('[data-agent-tile]')]
            .map((tile) => JSON.stringify(tile.getBoundingClientRect()))
            .join();
        if (area.clientWidth === before) return false;
        const first = sample();
        for (let i = 0; i < 10; i++) {
          await new Promise(requestAnimationFrame);
          if (sample() !== first) return false;
        }
        return true;
      },
      before,
    );
  };
  for (const viewport of [
    { width: 1024, height: 778 },
    { width: 768, height: 587 },
  ]) {
    await resizeTo(viewport);
    const layout = await tileLayout();
    assert(layout.scrollH <= layout.h, `tiles overflow at ${viewport.width}: ${JSON.stringify(layout)}`);
    const factor = headroom(layout);
    assert(factor > 0.98 && factor < 1.02, `tiles could be ${factor}x at ${viewport.width}: ${JSON.stringify(layout)}`);
  }
  await resizeTo({ width: 390, height: 600 });
  const overflowing = await tileLayout();
  assert(overflowing.scrollH > overflowing.h, `expected overflow: ${JSON.stringify(overflowing)}`);
  for (const tile of overflowing.tiles) {
    assert(tile.top >= -0.5 && tile.left >= -0.5, `a tile starts out of reach: ${JSON.stringify(overflowing)}`);
  }
  await page.setViewportSize({ width: 1440, height: 900 });

  // The side nav's Views: Agents is selected here, and counts agents waiting on the user.
  const nav = page.getByRole('navigation', { name: 'Navigation' });
  const expanded = async (on: boolean) => {
    const toggle = nav.getByRole('button', { name: on ? 'Expand sidebar' : 'Collapse sidebar' });
    if (await toggle.count()) await toggle.click();
  };
  await expanded(true);
  const agentsLink = nav.getByRole('link', { name: /^Agents/ });
  assert.equal(await agentsLink.getAttribute('aria-current'), 'page');
  assert.equal(await nav.locator('[data-needs-you]').count(), 0);
  const blocked = agents.at(-1)!.id;
  const hook = await fetch(`${url}/api/panes/${blocked}/notify`, {
    method: 'POST',
    headers,
    body: JSON.stringify({ hook_event_name: 'PermissionRequest', session_id: 'agent-mixed-3', tool_name: 'Bash' }),
  });
  assert(hook.ok);
  await nav.locator('[data-needs-you]').filter({ hasText: '1' }).waitFor({ timeout: 5000 });
  // Collapsed, the count rides on the icon.
  await expanded(false);
  await nav.locator('[data-needs-you]').filter({ hasText: '1' }).waitFor({ timeout: 5000 });
  const clipped = await nav
    .locator('[data-needs-you] > span')
    .evaluate((label) => label.clientWidth === 0 || label.scrollWidth > label.clientWidth);
  assert(!clipped, 'the rail badge clips its count');
  await expanded(true);
  // Panes goes back to this tab's last session, as prefix + a does.
  await nav.getByRole('link', { name: 'Panes', exact: true }).click();
  await page.waitForURL(/\/s\//);
  await page.locator('[data-agents-view]').waitFor({ state: 'detached' });
  await agentsLink.click();
  await page.waitForURL(/\/agents\/live$/);

  // Panes and Agents are peers in one frame: only Panes has a status bar, and switching
  // between them keeps the shown pane's terminal and its socket.
  const toolbar = page.getByRole('toolbar', { name: 'Terminal controls' });
  assert.equal(await toolbar.count(), 0, 'the Agents view has a status bar');
  await nav.getByRole('link', { name: 'Panes', exact: true }).click();
  await page.waitForURL(/\/s\//);
  await toolbar.waitFor();
  const keptPane = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    const state = useStore.getState();
    const name = decodeURIComponent(location.pathname.split('/')[2]);
    const session = state.allSessions.find((s: { name: string }) => s.name === name);
    const pane = state.getActivePaneId(session.id);
    (window as any).__keptTerminal = state.terminals.get(pane);
    if (!(window as any).__keptTerminal) throw new Error(`no terminal for ${name}'s pane`);
    return pane as string;
  });
  const keptPaneSockets = () =>
    page.evaluate(
      (pane) =>
        ((window as any).__sockets as WebSocket[]).filter(
          (socket) => socket.url.includes(`/ws/pane/${pane}`) && !socket.url.includes('mirror=1'),
        ).length,
      keptPane,
    );
  const socketsBefore = await keptPaneSockets();
  for (let i = 0; i < 2; i++) {
    await agentsLink.click();
    await page.waitForURL(/\/agents\//);
    await toolbar.waitFor({ state: 'detached' });
    await nav.getByRole('link', { name: 'Panes', exact: true }).click();
    await toolbar.waitFor();
  }
  await settled(page);
  assert(
    await page.evaluate(async (pane) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const terminal = useStore.getState().terminals.get(pane);
      return !!terminal && terminal === (window as any).__keptTerminal;
    }, keptPane),
    'switching views remounted the pane terminal',
  );
  assert.equal(await keptPaneSockets(), socketsBefore, 'switching views reconnected the pane');

  // The Agents nav: each page with its count, routed, the selected one following the route.
  await agentsLink.click();
  await page.waitForURL(/\/agents\/live$/);
  const liveAgents = await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return String(useStore.getState().agentPanes.size);
  });
  assert.notEqual(liveAgents, '0');
  await nav.locator('[data-page-count="live"]').getByText(liveAgents, { exact: true }).waitFor();
  // Needs you lists tasks only, so the blocked agent counts on the Agents item alone.
  assert.equal(await nav.locator('[data-page-count="needs-you"]').count(), 0, 'Needs you counts a standalone agent');
  assert.equal(await nav.getByRole('link', { name: 'Needs you, 0' }).count(), 1);
  await nav.locator('[data-needs-you]').filter({ hasText: '1' }).waitFor();
  for (const [name, path, title] of [
    ['needs-you', '/agents/needs-you', 'Needs you'],
    ['epics', '/agents/epics', 'Epics'],
    ['tasks', '/agents/tasks', 'Tasks'],
    ['workspaces', '/agents/workspaces', 'Workspaces'],
    ['usage', '/agents/usage', 'Usage'],
    ['live', '/agents/live', 'Live panes'],
  ] as const) {
    await nav.locator(`a[data-agents-page="${name}"]`).click();
    await page.waitForURL((u) => u.pathname === path);
    assert.equal(await page.locator('[data-agents-title]').innerText(), title);
    // The view's own footer holds the page's key hints, at its bottom; the app's footer (status bar) is Panes'.
    const footers = await page.evaluate(() => {
      const view = document.querySelector('[data-agents-view]')!.getBoundingClientRect();
      const shown = (el: Element) => el.getBoundingClientRect().height > 0;
      const own = [...document.querySelectorAll('[data-agents-view] .astryx-layout-footer')].filter(shown);
      const app = [...document.querySelectorAll('.astryx-layout-footer')].filter(
        (el) => shown(el) && !el.closest('[data-agents-view]'),
      );
      return {
        own: own.length,
        hints: own.some((el) => !!el.querySelector('[data-agents-hints]')),
        atBottom: own.some((el) => view.bottom - el.getBoundingClientRect().bottom < 8),
        app: app.length,
      };
    });
    assert.deepEqual(footers, { own: 1, hints: true, atBottom: true, app: 0 }, `${name}: ${JSON.stringify(footers)}`);
    assert.equal(await nav.locator(`a[data-agents-page="${name}"]`).getAttribute('aria-current'), 'page');
  }
  // The section's + opens the New dialog on what the page creates.
  for (const [name, kind] of [
    ['needs-you', 'Task'],
    ['epics', 'Epic'],
    ['tasks', 'Task'],
    ['workspaces', 'Workspace'],
    ['live', 'Task'],
    ['usage', 'Task'],
  ] as const) {
    await nav.locator(`a[data-agents-page="${name}"]`).click();
    await nav.getByRole('button', { name: `New ${kind.toLowerCase()}`, exact: true }).click();
    const dialog = page.getByRole('dialog', { name: `New ${kind.toLowerCase()}` });
    await dialog.getByRole('tab', { name: kind, selected: true }).waitFor();
    await dialog.locator(`[data-new-form="${kind.toLowerCase()}"]`).waitFor();
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'hidden' });
    assert.equal(await nav.locator(`a[data-agents-page="${name}"]`).getAttribute('aria-current'), 'page');
  }
  // Switching kinds keeps each form's text and the dialog's height.
  await nav.locator('a[data-agents-page="epics"]').click();
  await nav.getByRole('button', { name: 'New epic', exact: true }).click();
  const newDialog = page.getByRole('dialog', { name: 'New epic' });
  await newDialog.getByRole('textbox', { name: 'Title' }).fill('An epic');
  await settled(page);
  const height = (await newDialog.boundingBox())!.height;
  await newDialog.getByRole('tab', { name: 'Workspace' }).click();
  await page
    .getByRole('dialog', { name: 'New workspace' })
    .getByRole('textbox', { name: 'Prompt' })
    .fill('Look around');
  await page.getByRole('dialog', { name: 'New workspace' }).getByRole('tab', { name: 'Task' }).click();
  const taskForm = page.getByRole('dialog', { name: 'New task' });
  await taskForm.getByRole('textbox', { name: 'Title' }).fill('A task');
  await settled(page);
  assert.equal((await taskForm.boundingBox())!.height, height);
  await taskForm.getByRole('tab', { name: 'Epic' }).click();
  assert.equal(await newDialog.getByRole('textbox', { name: 'Title' }).inputValue(), 'An epic');
  await newDialog.getByRole('tab', { name: 'Workspace' }).click();
  assert.equal(
    await page.getByRole('dialog', { name: 'New workspace' }).getByRole('textbox', { name: 'Prompt' }).inputValue(),
    'Look around',
  );
  await page.getByRole('dialog', { name: 'New workspace' }).getByRole('tab', { name: 'Task' }).click();
  assert.equal(await taskForm.getByRole('textbox', { name: 'Title' }).inputValue(), 'A task');
  await page.keyboard.press('Escape');
  await taskForm.waitFor({ state: 'hidden' });
  // Each opening starts over.
  await nav.getByRole('button', { name: 'New epic', exact: true }).click();
  assert.equal(await newDialog.getByRole('textbox', { name: 'Title' }).inputValue(), '');
  await newDialog.getByRole('tab', { name: 'Task' }).click();
  assert.equal(await taskForm.getByRole('textbox', { name: 'Title' }).inputValue(), '');
  // While an epic is created, the dialog stays on its form and open.
  await taskForm.getByRole('tab', { name: 'Epic' }).click();
  await newDialog.getByRole('textbox', { name: 'Title' }).fill('Held');
  let release!: () => void;
  const held = new Promise<void>((resolve) => (release = resolve));
  await page.route('**/api/epics', async (route) => {
    if (route.request().method() !== 'POST') return route.fallback();
    await held;
    await route.fulfill({ status: 500, body: 'held, then refused' });
  });
  const posted = page.waitForRequest((r) => r.url().endsWith('/api/epics') && r.method() === 'POST');
  await newDialog.getByRole('button', { name: 'Create epic' }).click();
  await posted;
  await newDialog.getByRole('tab', { name: 'Task' }).click();
  await page.keyboard.press('Escape');
  await newDialog.getByRole('button', { name: 'Close' }).click();
  await settled(page);
  await newDialog.getByRole('tab', { name: 'Epic', selected: true }).waitFor();
  release();
  await newDialog.getByText('held, then refused').waitFor();
  await page.unroute('**/api/epics');
  await newDialog.getByRole('tab', { name: 'Task' }).click();
  await taskForm.getByRole('button', { name: 'Cancel' }).click();
  await taskForm.waitFor({ state: 'hidden' });
  // Collapsed, the + is a nav item after Usage, as New session is after the sessions, and the stats
  // are a column of icons over small bars, each with its full numbers.
  await expanded(false);
  await nav.getByRole('button', { name: 'New epic', exact: true }).click();
  await page.getByRole('dialog', { name: 'New epic' }).getByRole('tab', { name: 'Epic', selected: true }).waitFor();
  await page.keyboard.press('Escape');
  await page.getByRole('dialog', { name: 'New epic' }).waitFor({ state: 'hidden' });
  // Chromium can leave the page unclickable after a dialog opened from the rail, as before
  // the New dialog; start over.
  await page.reload();
  await nav.getByRole('button', { name: 'New epic', exact: true }).waitFor();
  assert.equal(await nav.locator('[data-page-count]').count(), 0, 'the rail shows counts');
  for (const name of ['Memory', 'Server home volume'])
    assert.match((await nav.getByRole('meter', { name, exact: true }).getAttribute('aria-valuetext')) ?? '', /^\d+%, /);
  await nav.getByRole('img', { name: /^CPU: \d+%/ }).waitFor();
  await nav.getByRole('img', { name: /^Network: / }).waitFor();
  await nav.getByRole('link', { name: 'Panes', exact: true }).click();
  await nav.getByRole('button', { name: 'New session', exact: true }).waitFor();
  await agentsLink.click();
  await expanded(true);
  await nav.locator('a[data-agents-page="live"]').click();
  await page.waitForURL(/\/agents\/live$/);

  // The page's keys are in the view's footer, beside the nav, and clicking one presses it.
  const hints = page.locator('[data-agents-view] [data-agents-hints]');
  await hints.getByText('select agent').waitFor();
  await settled(page);
  // Live's hints come from its key table, in its order, and every tile button has a key there.
  assert.deepEqual(
    await hints.locator('button').evaluateAll((keys) => keys.map((key) => key.getAttribute('aria-label'))),
    [
      'tab: next page',
      'up: list',
      'down: list',
      'left: tiles',
      'right: tiles',
      '1: select agent',
      '9: select agent',
      'enter: go to pane',
      'space: show/hide',
      'o: only',
      's: next session',
      'b: broadcast prompt',
      'r: reset agent state',
      'x: kill agent session',
    ],
  );
  const table = await page.evaluate(() =>
    (window as unknown as { __oodiPageKeys: () => { action: string }[] }).__oodiPageKeys().map((e) => e.action),
  );
  for (const action of ['agent-go-to-pane', 'agent-show', 'agent-only', 'agent-kill', 'agent-reset'])
    assert(table.includes(action), `${action} in ${table}`);
  // Opening a chat has no key on Live.
  await expectActionKeys(page, { exempt: ['[aria-label="Open chat"]'] });
  const footerBox = (await hints.boundingBox())!;
  const navRight = (await nav.boundingBox())!;
  assert(footerBox.x >= navRight.x + navRight.width - 1, 'the hints are beside the nav');
  assert.equal(await page.getByRole('button', { name: 'Keyboard shortcuts' }).count(), 0, 'no hints button');
  await hints.getByRole('button', { name: 'tab: next page' }).click();
  await page.waitForURL(/\/agents\/usage$/);
  await hints.getByText('select agent').waitFor({ state: 'detached' });
  assert(await page.evaluate(() => document.activeElement?.matches('[data-agents-view]')), 'the view keeps the keys');
  await nav.locator('a[data-agents-page="live"]').click();
  await page.waitForURL(/\/agents\/live$/);

  // The tailnet button is a footer icon between Pause/Resume animations and Settings, one row
  // expanded and one column on the rail; its warning dot sits on its corner.
  const setTailscale = (status: object | null) =>
    page.evaluate(async (status) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().setTailscale(status);
    }, status);
  await setTailscale({ state: 'error', message: 'tailscale is not running' });
  const tailnet = nav.getByRole('button', { name: 'Tailnet: not serving', exact: true });
  for (const collapsedNav of [false, true]) {
    await expanded(!collapsedNav);
    await tailnet.waitFor();
    await settled(page);
    const footer = await tailnet.evaluate((button) => {
      const row = button.closest('nav')!.querySelectorAll('button');
      const names = [...row].map((b) => b.getAttribute('aria-label'));
      const at = names.indexOf('Tailnet: not serving');
      const box = (el: Element) => el.getBoundingClientRect().toJSON() as DOMRect;
      const neighbors = [...row].slice(at - 1, at + 2).map(box);
      const dot = box(button.closest('nav')!.querySelector('[data-tailscale-dot]')!);
      // The footer row: the sidebar toggle's parent.
      const toggle = [...row].find((b) => / sidebar$/.test(b.getAttribute('aria-label') ?? ''))!;
      // Less the tailnet popover's close button, kept mounted while closed.
      const icons = [...toggle.parentElement!.querySelectorAll('button')].filter(
        (b) => !b.closest('[data-astryx-popover-fallback-close]'),
      );
      return {
        around: names.slice(at - 1, at + 2),
        neighbors,
        icons: icons.map(box),
        names: icons.map((b) => b.getAttribute('aria-label')),
        dot,
        nav: box(button.closest('nav')!),
      };
    });
    assert.deepEqual(
      footer.around,
      ['Resume animations', 'Tailnet: not serving', 'Settings'],
      `footer order (collapsed: ${collapsedNav})`,
    );
    const [before, button, after] = footer.neighbors;
    for (const other of [before, after]) {
      assert(Math.abs(other.width - button.width) < 0.5 && Math.abs(other.height - button.height) < 0.5, 'sized alike');
      assert(collapsedNav ? Math.abs(other.x - button.x) < 0.5 : Math.abs(other.y - button.y) < 0.5, 'in line');
    }
    assert.equal(footer.icons.length, 7, `the toggle and six icons: ${JSON.stringify(footer.names)}`);
    for (const icon of footer.icons)
      assert(
        icon.left >= footer.nav.left && icon.right <= footer.nav.right && icon.bottom <= footer.nav.bottom,
        `the footer fits the nav: ${JSON.stringify(footer)}`,
      );
    const { dot } = footer;
    assert(
      dot.left >= button.left && dot.right <= button.right && dot.top >= button.top && dot.bottom <= button.bottom,
      `the dot is on the button: ${JSON.stringify(footer)}`,
    );
  }
  await setTailscale({ state: 'starting' });
  await nav.getByRole('button', { name: 'Tailnet: starting', exact: true }).waitFor();
  assert.equal(await nav.locator('[data-tailscale-dot]').count(), 0, 'no dot while starting');
  await setTailscale({ state: 'serving', url });
  await nav.getByRole('button', { name: 'Tailnet', exact: true }).click();
  await page.getByRole('dialog', { name: 'Tailnet' }).getByText(url, { exact: true }).waitFor();
  const popover = (await page.getByRole('dialog', { name: 'Tailnet' }).boundingBox())!;
  const trigger = (await nav.getByRole('button', { name: 'Tailnet', exact: true }).boundingBox())!;
  assert(popover.y + popover.height <= trigger.y + 1, 'the popover opens above the button');
  await page.keyboard.press('Escape');
  await page.getByRole('dialog', { name: 'Tailnet' }).waitFor({ state: 'hidden' });
  await expanded(true);

  // In a short window the global status scrolls with the nav body, which would
  // otherwise be squeezed between it and the footer icons.
  const navBody = nav.locator('div:has(> .btm-nav-body)');
  for (const collapsedNav of [true, false]) {
    await expanded(!collapsedNav);
    await page.setViewportSize({ width: 1000, height: 320 });
    await waitForAsync(page, () => {
      const status = document.querySelector('[data-frame-status]');
      return !!status && !!status.parentElement?.querySelector(':scope > .btm-nav-body');
    });
    // The tailnet button, a footer icon, takes one more row on the rail.
    for (const tailscale of [null, { state: 'serving', url }]) {
      await setTailscale(tailscale);
      await settled(page);
      const room = await navBody.evaluate((el) => el.clientHeight);
      const least = collapsedNav && tailscale ? 88 : 120;
      assert(
        room >= least,
        `the nav body has ${room}px at 1000x320 (collapsed: ${collapsedNav}, tailnet: ${!!tailscale})`,
      );
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    await waitForAsync(page, () => {
      const status = document.querySelector('[data-frame-status]');
      return !!status && !status.parentElement?.querySelector(':scope > .btm-nav-body');
    });
  }
  await setTailscale(null);
  await expanded(true);

  // Many cores: the CPU plot groups them so its bars stay left of the average.
  const cores = await context.newPage();
  await cores.routeWebSocket(/\/ws\/sysstat/, (ws) => {
    const frame = JSON.stringify({
      cpu: Array.from({ length: 128 }, (_, i) => (i * 37) % 100),
      mem_used: 8e9,
      mem_total: 16e9,
      net_rx: 1000,
      net_tx: 1000,
      disk: null,
    });
    ws.send(frame);
    const id = setInterval(() => ws.send(frame), 1000);
    ws.onClose(() => clearInterval(id));
  });
  await cores.goto(`${url}/agents/live`);
  await cores.locator('[data-cpu-plot]').waitFor();
  const plot = await cores.evaluate(() => {
    const plot = document.querySelector('[data-cpu-plot]')!;
    const bars = [...plot.children].map((bar) => bar.getBoundingClientRect());
    return {
      bars: bars.length,
      right: Math.max(...bars.map((bar) => bar.right)),
      narrowest: Math.min(...bars.map((bar) => bar.width)),
      tightest: Math.min(...bars.slice(1).map((bar, i) => bar.left - bars[i].right)),
      average: document.querySelector('[data-cpu-average]')!.getBoundingClientRect().left,
      nav: document.querySelector('nav.btm-side-nav')!.getBoundingClientRect().right,
    };
  });
  assert(plot.bars > 0 && plot.bars <= 48, `the CPU plot draws ${plot.bars} bars`);
  assert(plot.narrowest >= 1, `a CPU bar is ${plot.narrowest}px wide`);
  // Equal loads stay separate bars rather than one strip.
  assert(plot.tightest >= 0.9, `CPU bars ${plot.tightest}px apart`);
  assert(plot.right <= plot.average && plot.right <= plot.nav, `CPU bars overflow: ${JSON.stringify(plot)}`);
  await cores.close();

  // Few cores: the plot still spans its row, ending where the memory meter does.
  const few = await context.newPage();
  await few.routeWebSocket(/\/ws\/sysstat/, (ws) => {
    const frame = JSON.stringify({
      cpu: [5, 80, 0, 40, 100, 20, 60, 10],
      mem_used: 8e9,
      mem_total: 16e9,
      net_rx: 1000,
      net_tx: 1000,
      disk: null,
    });
    ws.send(frame);
    const id = setInterval(() => ws.send(frame), 1000);
    ws.onClose(() => clearInterval(id));
  });
  await few.goto(`${url}/agents/live`);
  await few.locator('[data-cpu-plot]').waitFor();
  const fewPlot = await few.evaluate(() => {
    const bars = [...document.querySelector('[data-cpu-plot]')!.children].map((bar) => bar.getBoundingClientRect());
    return {
      bars: bars.length,
      right: Math.max(...bars.map((bar) => bar.right)),
      memory: document.querySelector('[role="meter"][aria-label="Memory"] div[aria-hidden]')!.getBoundingClientRect()
        .right,
    };
  });
  assert.equal(fewPlot.bars, 8);
  assert(
    Math.abs(fewPlot.right - fewPlot.memory) <= 2,
    `the CPU plot ends short of the memory meter: ${JSON.stringify(fewPlot)}`,
  );
  await few.close();

  // On narrow screens the nav is a drawer: a page picked there takes the keyboard
  // once it closes, so Tab moves on to the next page.
  // The drawer is expanded even with the rail saved, so at a height the rail's status
  // would scroll at, it stays pinned.
  await expanded(false);
  await page.setViewportSize({ width: 700, height: 600 });
  const menu = page.locator('[data-agents-view]').getByRole('button', { name: 'Menu' });
  const drawer = page.locator('dialog.btm-side-nav');
  await menu.click();
  await drawer.locator('[data-frame-status]').waitFor();
  assert.equal(
    await drawer.locator('[data-frame-status] + .btm-nav-body, .btm-nav-body ~ [data-frame-status]').count(),
    0,
    'the drawer scrolls the status',
  );
  await drawer.locator('a[data-agents-page="epics"]').focus();
  await page.keyboard.press('Enter');
  await page.waitForURL(/\/agents\/epics$/);
  await drawer.waitFor({ state: 'hidden' });
  await waitForAsync(page, () => document.activeElement?.matches('[data-agents-view]') ?? false);
  await page.keyboard.press('Tab');
  await page.waitForURL(/\/agents\/tasks$/);
  // Closed without picking one, the drawer gives focus back to Menu.
  await menu.click();
  await drawer.waitFor();
  await page.keyboard.press('Escape');
  await drawer.waitFor({ state: 'hidden' });
  await waitForAsync(page, () => document.activeElement?.getAttribute('aria-label') === 'Menu');
  await page.setViewportSize({ width: 1440, height: 900 });
  await expanded(true);
  await nav.locator('a[data-agents-page="live"]').click();
  await page.waitForURL(/\/agents\/live$/);

  // `start-view` decides what / opens.
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().controlSendFn({ type: 'update_config', update: { start_view: 'agents' } });
  });
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().config.start_view === 'agents';
  });
  await page.goto(url);
  await page.waitForURL(/\/agents\/live$/);
  await page.evaluate(async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    useStore.getState().controlSendFn({ type: 'update_config', update: { start_view: 'panes' } });
  });
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().config.start_view === 'panes';
  });
  await page.goto(url);
  await page.waitForURL(/\/s\//);

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  for (const agent of agents) agent.ws.close();
}
console.log('Agents view browser tests passed.');
process.exit(0);
