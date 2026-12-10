/** Pane layout regressions: divider drags and layout motion, against the isolated browser-test stack. */
// browser-test-stack: animations
import assert from 'node:assert/strict';
import { launchBrowser, settled as pageSettled, waitForAsync } from './browser-test-utils';

const url = process.env.BTMUX_TEST_URL ?? 'http://localhost:5173';
const token = process.env.BTMUX_AUTH_TOKEN;
assert(token, 'BTMUX_AUTH_TOKEN is required');
const browser = await launchBrowser();
try {
  const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
  // Pauses motions with `__pauseMotion`'s id as they start, at its progress
  // if given, so checks mid-motion don't depend on frame timing.
  await page.addInitScript(() => {
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (keyframes, options) {
      const animation = animate.call(this, keyframes, options);
      const pause = (window as any).__pauseMotion;
      if (pause && options && typeof options === 'object' && options.id === pause.id) {
        animation.pause();
        const duration = animation.effect?.getComputedTiming().duration;
        if (pause.progress !== undefined && typeof duration === 'number') {
          animation.currentTime = duration * pause.progress;
        }
      }
      return animation;
    };
  });
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  // The control socket's replies can be held, and new pane connections slowed.
  let holdReplies = false;
  const held: (string | Buffer)[] = [];
  let control: { send: (message: string | Buffer) => void } | null = null;
  await page.routeWebSocket(/\/ws\/control/, (ws) => {
    control = ws;
    ws.connectToServer().onMessage((message) => (holdReplies ? held.push(message) : ws.send(message)));
  });
  let slowPanes = false;
  // Pane connections, not counting mirrors.
  let paneSockets = 0;
  await page.routeWebSocket(/\/ws\/pane\//, async (ws) => {
    if (!ws.url().includes('mirror=1')) paneSockets++;
    // delay: a slow pane connection.
    if (slowPanes) await new Promise((resolve) => setTimeout(resolve, 1500));
    ws.connectToServer();
  });
  await page.goto(url);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().terminals.size > 0;
  });

  /** The shown window: its session, index, and pane ids. */
  const shown = () =>
    page.evaluate(async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const session = useStore.getState().allSessions[0];
      const window = session.windows[session.active_window];
      return {
        sessionId: session.id as string,
        index: session.active_window as number,
        windowId: window.id as string,
        panes: window.panes.map((pane: { id: string }) => pane.id) as string[],
      };
    });
  const switchWindow = (sessionId: string, index: number) =>
    page.request.post(`${url}/api/sessions/${sessionId}/windows/switch`, {
      headers: { Authorization: `Bearer ${token}` },
      data: { index },
    });
  const box = (id: string) => page.locator(`[data-pane-id="${id}"][style]`);
  const width = async (id: string) => (await box(id).boundingBox())!.width;
  const cols = (id: string) =>
    page.evaluate(async (id) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().terminals.get(id).cols as number;
    }, id);
  /** Counts `id`'s grid resizes from now; read with `resizes(id)`. */
  const countResizes = (id: string) =>
    page.evaluate(async (id) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const counts = ((window as any).__resizes ??= {});
      const offs = ((window as any).__resizeOffs ??= {});
      offs[id]?.();
      counts[id] = 0;
      offs[id] = useStore
        .getState()
        .terminals.get(id)
        .onResize(() => counts[id]++);
    }, id);
  const resizes = (id: string) => page.evaluate((id) => (window as any).__resizes[id] as number, id);
  const dragEnded = () =>
    waitForAsync(page, async () => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return !useStore.getState().dividerDragging;
    });
  const settled = () => pageSettled(page);
  const split = async (key: '%' | '"') => {
    const before = (await shown()).panes.length;
    await page.keyboard.press('Control+a');
    await page.keyboard.press(key);
    await waitForAsync(
      page,
      async (before) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        const session = useStore.getState().allSessions[0];
        const panes = session.windows[session.active_window].panes;
        return (
          panes.length > before && panes.every((pane: { id: string }) => useStore.getState().terminals.has(pane.id))
        );
      },
      before,
    );
  };
  /** Open a window with one pane and focus it. */
  const newWindow = async () => {
    const before = await shown();
    await page.keyboard.press('Control+a');
    await page.keyboard.press('c');
    const id = await waitForAsync(
      page,
      async (before) => {
        const { useStore } = await import('/src/state/store.tsx' as string);
        const session = useStore.getState().allSessions[0];
        const window = session.windows[session.active_window];
        const id = window.panes[0]?.id;
        return window.id !== before && window.panes.length === 1 && useStore.getState().terminals.has(id)
          ? (id as string)
          : null;
      },
      before.windowId,
    );
    await box(id!).locator('[data-pane-terminal]').click();
    return id!;
  };
  /** Pauses motions with `id` as they start, at `progress` of their duration if given. */
  const pauseNext = (id: 'pane-motion' | 'recent-windows-zoom', progress?: number) =>
    page.evaluate(([id, progress]) => ((window as any).__pauseMotion = { id, progress }), [id, progress] as const);
  /** Waits for a paused motion with `id`, on `selector`'s element if given. */
  const motionPaused = (id: string, selector?: string) =>
    page.waitForFunction(
      ([id, selector]) =>
        (selector ? document.querySelector(selector)?.getAnimations() : document.getAnimations())?.some(
          (animation) => animation.id === id && animation.playState === 'paused',
        ),
      [id, selector] as const,
    );
  /** Stops pausing motions and plays those paused, giving how many now run. */
  const resumeMotion = () =>
    page.evaluate(() => {
      (window as any).__pauseMotion = null;
      const paused = document.getAnimations().filter((animation) => animation.playState === 'paused');
      paused.forEach((animation) => animation.play());
      return paused.filter((animation) => animation.playState === 'running').length;
    });
  const divider = async () => (await page.locator('[style*="col-resize"]').last().boundingBox())!;

  // A split animates the box while the terminal resizes once, at the start,
  // and the new pane shows no connection label. Dividers sit at their final
  // positions, so they take no input until the boxes get there.
  await page.locator('[data-pane-terminal]').first().click();
  const left = await newWindow();
  const fullWidth = await width(left);
  await countResizes(left);
  const frames = page.evaluate(
    () =>
      new Promise<{ labels: number; hits: number; settling: number }>((resolve) => {
        const result = { labels: 0, hits: 0, settling: 0 };
        const end = performance.now() + 800;
        const tick = () => {
          if (document.querySelector('[data-pane-id] > [role="status"]')) result.labels++;
          const divider = document.querySelector<HTMLElement>('[style*="col-resize"][data-settling]');
          if (divider) {
            result.settling++;
            const r = divider.getBoundingClientRect();
            if (document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2) === divider) result.hits++;
          }
          if (performance.now() < end) requestAnimationFrame(tick);
          else resolve(result);
        };
        requestAnimationFrame(tick);
      }),
  );
  // The easing is steep: a tenth of the duration moves the box over a third of the way.
  await pauseNext('pane-motion', 0.1);
  await split('%');
  await motionPaused('pane-motion', `[data-pane-id="${left}"][style]`);
  const splitFrames = await frames;
  const midWidth = await width(left);
  assert((await resumeMotion()) > 0, 'the motion plays on');
  await settled();
  const halfWidth = await width(left);
  assert.equal(await resizes(left), 1, 'the terminal resizes once');
  assert.equal(splitFrames.labels, 0, 'the new pane shows no connection label');
  assert(
    midWidth < fullWidth - 50 && midWidth > halfWidth + 50,
    `the box animates: ${midWidth} (${halfWidth}–${fullWidth})`,
  );
  assert(splitFrames.settling > 0 && splitFrames.hits === 0, 'the divider takes no input while boxes move');
  const settledDivider = await divider();
  assert.equal(
    await page.evaluate(
      ([x, y]) => !!document.elementFromPoint(x, y)?.matches('[style*="col-resize"]'),
      [settledDivider.x + settledDivider.width / 2, settledDivider.y + settledDivider.height / 2],
    ),
    true,
    'the divider takes input once they settle',
  );
  console.log('PASS a split animates, resizing the terminal once, and enables its divider once settled');

  // Dragging keeps the grid until the release, which the layout keeps while
  // the server confirms it, and the release resizes the grid once even where
  // the pointer moved since its last move event.
  const startWidth = await width(left);
  const startCols = await cols(left);
  let d = await divider();
  const y = d.y + d.height / 2;
  await countResizes(left);
  await page.mouse.move(d.x + d.width / 2, y);
  await page.mouse.down();
  for (let i = 1; i <= 10; i++) {
    await page.mouse.move(d.x + d.width / 2 - i * 20, y);
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(resolve)));
  }
  assert((await width(left)) < startWidth - 150, 'the pane follows the drag');
  assert.equal(await cols(left), startCols, 'the grid keeps its size while dragging');
  holdReplies = true;
  const releaseX = d.x + d.width / 2 - 260;
  const widths = box(left).evaluate(
    (el) =>
      new Promise<number[]>((resolve) => {
        const seen: number[] = [];
        const end = performance.now() + 300;
        const tick = () => {
          seen.push(el.getBoundingClientRect().width);
          if (performance.now() < end) requestAnimationFrame(tick);
          else resolve(seen);
        };
        requestAnimationFrame(tick);
      }),
  );
  await page.locator('[style*="col-resize"]').last().dispatchEvent('pointerup', { clientX: releaseX, clientY: y });
  await page.mouse.up();
  const released = await widths;
  holdReplies = false;
  for (const message of held.splice(0)) control!.send(message);
  assert(Math.max(...released) < startWidth - 200, 'the released layout never jumps back');
  await dragEnded();
  await settled();
  await waitForAsync(page, (id) => (window as any).__resizes[id] > 0, left);
  assert.equal(await resizes(left), 1, 'the release resizes the grid once');
  assert((await cols(left)) < startCols);
  assert((await width(left)) < startWidth - 200, 'the server keeps the released layout');
  console.log('PASS a divider drag resizes the terminal once, at its release, and never jumps back');

  // A canceled drag puts the layout back without resizing.
  const beforeCancel = await width(left);
  d = await divider();
  await countResizes(left);
  await page.mouse.move(d.x + d.width / 2, y);
  await page.mouse.down();
  await page.mouse.move(d.x + d.width / 2 + 120, y, { steps: 4 });
  await page.locator('[style*="col-resize"]').last().dispatchEvent('pointercancel');
  await page.mouse.up();
  await dragEnded();
  // absence: no resize follows.
  await settled();
  assert.equal(Math.round(await width(left)), Math.round(beforeCancel));
  assert.equal(await resizes(left), 0, 'a canceled drag never resizes the grid');
  console.log('PASS a canceled drag keeps the layout and the grid');

  // A drag whose window stops being shown ends, rather than leaving terminals
  // unfitted.
  const dragWindow = await shown();
  d = await divider();
  await page.mouse.move(d.x + d.width / 2, y);
  await page.mouse.down();
  await page.mouse.move(d.x + d.width / 2 - 150, y, { steps: 4 });
  await switchWindow(dragWindow.sessionId, 0);
  await dragEnded();
  await page.mouse.up();
  await switchWindow(dragWindow.sessionId, dragWindow.index);
  await waitForAsync(
    page,
    async (id) =>
      (await import('/src/state/store.tsx' as string)).useStore
        .getState()
        .allSessions[0].windows.some((w: { id: string }) => w.id === id),
    dragWindow.windowId,
  );
  await page.waitForFunction((id) => !!document.querySelector(`[data-pane-id="${id}"][style*="display: flex"]`), left);
  assert.equal(Math.round(await width(left)), Math.round(beforeCancel), 'the drag left no ratio behind');
  const narrowCols = await cols(left);
  await page.setViewportSize({ width: 1800, height: 900 });
  await waitForAsync(
    page,
    async ([id, before]) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return useStore.getState().terminals.get(id).cols > before;
    },
    [left, narrowCols] as const,
  );
  await page.setViewportSize({ width: 1400, height: 900 });
  console.log('PASS a drag ends when its window stops being shown');

  // A change during a motion starts from where the boxes show.
  await settled();
  await countResizes(left);
  const right = (await shown()).panes.find((id) => id !== left)!;
  await box(right).locator('[data-pane-terminal]').click();
  // Pause the close's motion partway, then split the growing pane.
  await pauseNext('pane-motion', 0.2);
  await page.keyboard.type('exit');
  await page.keyboard.press('Enter');
  await motionPaused('pane-motion', `[data-pane-id="${left}"][style]`);
  await page.evaluate(() => ((window as any).__pauseMotion = null));
  const paused = await width(left);
  assert(paused > beforeCancel + 50 && paused < fullWidth - 50, `paused mid-motion at ${paused} (${beforeCancel}–${fullWidth})`);
  // Right after the commit that adds a pane, its animations have started.
  const interrupted = box(left).evaluate(
    (el) =>
      new Promise<number>((resolve) => {
        const observer = new MutationObserver(() => {
          if (document.querySelectorAll('[data-pane-id][style*="display: flex"]').length < 2) return;
          observer.disconnect();
          resolve(el.getBoundingClientRect().width);
        });
        observer.observe(document.body, { childList: true, subtree: true, attributeFilter: ['style'] });
        setTimeout(() => resolve(-1), 3000);
      }),
  );
  await box(left).locator('[data-pane-terminal]').click();
  await page.keyboard.press('Control+a');
  await page.keyboard.press('"');
  const firstFrame = await interrupted;
  assert(Math.abs(firstFrame - paused) < 2, `the next motion starts at ${firstFrame}, not ${paused}`);
  // The closed pane's box, paused with the rest.
  await resumeMotion();
  await settled();
  console.log('PASS a change during a motion starts from where the boxes show');

  // Closing a pane shrinks its empty box away while the other grows; switching
  // windows meanwhile takes it along.
  const bottom = (await shown()).panes.find((id) => id !== left)!;
  await box(bottom).locator('[data-pane-terminal]').click();
  await pauseNext('pane-motion');
  await page.keyboard.type('exit');
  await page.keyboard.press('Enter');
  await motionPaused('pane-motion', '[data-pane-ghost]');
  await resumeMotion();
  await page.locator('[data-pane-ghost]').waitFor({ state: 'detached' });
  await settled();
  assert.equal(Math.round(await width(left)), Math.round(fullWidth));
  await split('%');
  await settled();
  const closing = (await shown()).panes.find((id) => id !== left)!;
  await box(closing).locator('[data-pane-terminal]').click();
  await pauseNext('pane-motion');
  await page.keyboard.type('exit');
  await page.keyboard.press('Enter');
  await page.locator('[data-pane-ghost]').waitFor();
  await motionPaused('pane-motion', '[data-pane-ghost]');
  const ghostWindow = await shown();
  await switchWindow(ghostWindow.sessionId, 0);
  await page.locator('[data-pane-ghost]').waitFor({ state: 'detached' });
  await resumeMotion();
  await switchWindow(ghostWindow.sessionId, ghostWindow.index);
  await page.waitForFunction((id) => !!document.querySelector(`[data-pane-id="${id}"][style*="display: flex"]`), left);
  console.log("PASS a close's box shrinks away, and only over its window");

  // A slow connection still says so.
  await settled();
  slowPanes = true;
  await page.keyboard.press('Control+a');
  await page.keyboard.press('"');
  const connecting = page.locator('[data-pane-id] > [role="status"]', { hasText: 'Connecting…' });
  await connecting.waitFor();
  slowPanes = false;
  await connecting.waitFor({ state: 'detached' });
  await settled();
  console.log('PASS a slow pane connection shows its label');

  // The recent windows view shrinks the shown window into its tile and grows the picked
  // one out of its own, keeping terminals: no new connection, replay, or resize.
  await settled();
  const stage = page.locator('[data-panes-stage]');
  const recentWindows = page.locator('[data-recent-windows]');
  const toggle = page
    .getByRole('navigation')
    .getByRole('button', { name: 'Recent windows', exact: true });
  const zoomed = await shown();
  for (const id of zoomed.panes) await countResizes(id);
  await page.evaluate(async (ids) => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    (window as any).__terms = ids.map((id) => useStore.getState().terminals.get(id));
  }, zoomed.panes);
  const sameTerminals = () =>
    page.evaluate(async (ids) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      return ids.every((id, i) => useStore.getState().terminals.get(id) === (window as any).__terms[i]);
    }, zoomed.panes);
  const socketsBefore = paneSockets;
  const fullStage = (await stage.boundingBox())!;
  /** Seeks the stage's paused zoom to `progress`, giving its width there. */
  const zoomWidthAt = (progress: number) =>
    stage.evaluate((el, progress) => {
      const zoom = el.getAnimations().find((animation) => animation.id === 'recent-windows-zoom')!;
      zoom.currentTime = (zoom.effect!.getComputedTiming().duration as number) * progress;
      return el.getBoundingClientRect().width;
    }, progress);
  await pauseNext('recent-windows-zoom');
  await toggle.click();
  await recentWindows.waitFor();
  await motionPaused('recent-windows-zoom');
  const tile = (await page.locator(`[data-recent-window="${zoomed.windowId}"]`).boundingBox())!;
  const out = await zoomWidthAt(0.1);
  const end = await zoomWidthAt(0.999);
  assert((await resumeMotion()) > 0, "the zoom plays on");
  await settled();
  assert(
    out < fullStage.width - 50 && out > tile.width + 20,
    `the window shrinks into its tile: ${Math.round(out)} (${Math.round(tile.width)}–${Math.round(fullStage.width)})`,
  );
  assert(end <= tile.width + 1 && end > tile.width / 2, `it ends on its tile: ${Math.round(end)}`);
  assert.equal(await stage.getAttribute('inert'), '', 'the panes are hidden behind the recent windows view');
  assert.equal(await toggle.getAttribute('aria-pressed'), 'true');
  // A toggle, not a page: Panes stays the current page, and it looks selected.
  assert.equal(await toggle.getAttribute('aria-current'), null);
  const panesLink = page.getByRole('navigation').getByRole('link', { name: 'Panes', exact: true });
  assert.equal(await panesLink.getAttribute('aria-current'), 'page');
  const background = (el: Element) => getComputedStyle(el).backgroundColor;
  assert.equal(await toggle.evaluate(background), await panesLink.evaluate(background));
  // Arrows move from the shown window, first, to the one before it.
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('Enter');
  await recentWindows.waitFor({ state: 'detached' });
  await waitForAsync(
    page,
    async (id) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      const session = useStore.getState().allSessions[0];
      return session.windows[session.active_window].id !== id;
    },
    zoomed.windowId,
  );
  await settled();
  assert.equal(await stage.getAttribute('inert'), null);
  assert.equal(await toggle.getAttribute('aria-pressed'), 'false');
  // The picked window's pane takes focus once it shows.
  await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Terminal');
  // Back with a digit, from the key binding.
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await recentWindows.waitFor();
  await settled();
  await page.keyboard.press('2');
  await pauseNext('recent-windows-zoom');
  await page.keyboard.press('Enter');
  await motionPaused('recent-windows-zoom');
  const back = await zoomWidthAt(0.1);
  await resumeMotion();
  await recentWindows.waitFor({ state: 'detached' });
  await settled();
  assert.equal((await shown()).windowId, zoomed.windowId);
  assert(
    back < fullStage.width - 50 && back > tile.width + 20,
    `the window grows out of its tile: ${Math.round(back)}`,
  );
  // Esc zooms back into the shown window.
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await recentWindows.waitFor();
  await settled();
  await page.keyboard.press('Escape');
  await recentWindows.waitFor({ state: 'detached' });
  await settled();
  assert.equal((await shown()).windowId, zoomed.windowId);
  assert.equal(Math.round((await stage.boundingBox())!.width), Math.round(fullStage.width));
  assert(await sameTerminals(), 'the terminals are the same instances');
  assert.equal(paneSockets, socketsBefore, 'no pane reconnects');
  for (const id of zoomed.panes) assert.equal(await resizes(id), 0, 'no terminal resizes');
  console.log('PASS the recent windows view zooms windows out and in, keeping their terminals');

  // Mid-zoom, the shrinking window is over the recent windows view; after it, the first
  // terminal in the page is still a pane's, not a thumbnail's.
  await pauseNext('recent-windows-zoom', 0.5);
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await motionPaused('recent-windows-zoom');
  assert(
    await stage.evaluate((el) => {
      const box = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
    }),
    'the window shows over the recent windows view while it zooms',
  );
  await resumeMotion();
  await settled();
  await page.waitForFunction(() => document.querySelector('[data-recent-windows] [data-pane-terminal]'));
  assert(await page.evaluate(() => !!document.querySelector('[data-pane-terminal]')?.closest('[data-panes-stage]')));
  await page.keyboard.press('Escape');
  await recentWindows.waitFor({ state: 'detached' });
  await settled();
  console.log('PASS the zooming window shows over the recent windows view, which comes after the panes');

  // With focus in the side nav, Esc and prefix + w still close it.
  const terminalFocused = () =>
    page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Terminal');
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await recentWindows.waitFor();
  await settled();
  await page.getByRole('navigation').getByRole('button', { name: 'Key bindings' }).focus();
  // The first Esc dismisses the button's tooltip.
  await page.locator('[role="tooltip"]:popover-open').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('[role="tooltip"]:popover-open').waitFor({ state: 'detached' });
  await page.keyboard.press('Escape');
  await recentWindows.waitFor({ state: 'detached' });
  await terminalFocused();
  await toggle.click();
  await recentWindows.waitFor();
  await settled();
  await toggle.focus();
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await recentWindows.waitFor({ state: 'detached' });
  await terminalFocused();
  await settled();
  console.log('PASS Esc and prefix + w close the recent windows view from the side nav');

  // The file browser closes as the recent windows view opens; its modal would make the recent windows view inert.
  await page.keyboard.press('Control+a');
  await page.keyboard.press('f');
  await page.locator('dialog[open]').waitFor();
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await recentWindows.waitFor();
  await page.locator('dialog[open]').waitFor({ state: 'detached' });
  await page.waitForFunction(() => document.activeElement?.closest('[data-recent-windows]'));
  await page.keyboard.press('Escape');
  await recentWindows.waitFor({ state: 'detached' });
  await terminalFocused();
  await settled();
  console.log('PASS opening the recent windows view closes the file browser');

  // animations = false opens and closes it at once.
  const setAnimations = (on: boolean) =>
    page.evaluate(async (on) => {
      const { useStore } = await import('/src/state/store.tsx' as string);
      useStore.getState().controlSendFn({ type: 'update_config', update: { animations: on } });
    }, on);
  await setAnimations(false);
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().config.animations === false;
  });
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await recentWindows.waitFor();
  assert.equal(await stage.getAttribute('inert'), '');
  assert.equal(await page.evaluate(() => document.getAnimations().filter((a) => a.id === 'recent-windows-zoom').length), 0);
  await page.keyboard.press('Escape');
  await recentWindows.waitFor({ state: 'detached' });
  assert.equal(await stage.getAttribute('inert'), null);
  await setAnimations(true);
  await waitForAsync(page, async () => {
    const { useStore } = await import('/src/state/store.tsx' as string);
    return useStore.getState().config.animations !== false;
  });
  console.log('PASS animations = false opens and closes the recent windows view at once');

  // On narrow screens its tiles scroll, keeping the selected one in view.
  const narrowSession = (await shown()).sessionId;
  for (let i = 0; i < 4; i++)
    assert((await page.request.post(`${url}/api/sessions/${narrowSession}/windows`, { headers: { Authorization: `Bearer ${token}` }, data: {} })).ok());
  await page.setViewportSize({ width: 600, height: 380 });
  await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Terminal');
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await recentWindows.waitFor();
  await settled();
  const inView = (index: number) =>
    page.evaluate((index) => {
      const tiles = [...document.querySelectorAll('[data-recent-windows] [data-recent-window]')];
      const tile = tiles[index]!.getBoundingClientRect();
      const area = tiles[index]!.closest('[data-recent-windows]')!.getBoundingClientRect();
      return tiles.length > index && tile.top >= area.top && tile.bottom <= area.bottom;
    }, index);
  assert(await inView(0));
  assert.equal(await inView(3), false, 'the tiles overflow');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowRight');
  assert(await inView(3), 'the selected tile scrolls into view');
  await page.keyboard.press('Escape');
  await recentWindows.waitFor({ state: 'detached' });
  await settled();
  await page.setViewportSize({ width: 1400, height: 900 });
  console.log('PASS narrow screens keep the selected tile in view');

  // Reduced motion changes the layout at once.
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await split('%');
  assert.equal(
    await page.evaluate(() => document.getAnimations().filter((a) => a.constructor === Animation).length),
    0,
  );
  console.log('PASS reduced motion changes the layout at once');

  // So does the recent windows view.
  await page.keyboard.press('Control+a');
  await page.keyboard.press('w');
  await recentWindows.waitFor();
  assert.equal(await stage.getAttribute('inert'), '');
  assert.equal(await page.evaluate(() => document.getAnimations().filter((a) => a.id === 'recent-windows-zoom').length), 0);
  await page.keyboard.press('Escape');
  await recentWindows.waitFor({ state: 'detached' });
  assert.equal(await stage.getAttribute('inert'), null);
  console.log('PASS reduced motion opens and closes the recent windows view at once');

  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
