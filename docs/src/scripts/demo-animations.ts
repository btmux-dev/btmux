// Recordings carry Web Animations (pane motion) as `animate` custom events,
// with `animate-cancel` when one is interrupted (see frontend/docs-demos.ts).
// This plays them on the replayed nodes: live as they are cast, and, after
// every start, seek, or pause, those spanning the replay's time, at their
// progress then, paused with the replay. The top layer likewise (`replayTopLayer`).
// Shared with frontend/readme-video.ts.

interface Span {
  key: number;
  id: number;
  keyframes: Keyframe[] | PropertyIndexedKeyframes;
  options: KeyframeAnimationOptions;
  /** Replay time at which the animation's own time is 0. */
  origin: number;
  /** Replay time at which it ends or is canceled. */
  end: number;
}

interface Replayer {
  config: { speed: number };
  getCurrentTime(): number;
  getMetaData(): { startTime: number };
  getMirror(): { getNode(id: number): Node | null };
  on(event: string, handler: (event?: any) => void): unknown;
}

export function replayAnimations(replayer: Replayer, events: any[]) {
  const start = replayer.getMetaData().startTime;
  const spans = new Map<number, Span>();
  for (const event of events) {
    if (event.type !== 5) continue;
    const { tag, payload } = event.data;
    const at = event.timestamp - start;
    if (tag === "animate") {
      const { duration = 0, delay = 0 } = payload.options ?? {};
      const origin = at - payload.elapsed;
      spans.set(payload.key, { ...payload, origin, end: origin + delay + duration });
    } else if (tag === "animate-cancel") {
      const span = spans.get(payload.key);
      if (span) span.end = Math.min(span.end, at);
    }
  }
  const running = new Map<number, Animation>();
  const stop = (key: number) => {
    running.get(key)?.cancel();
    running.delete(key);
  };
  const run = (span: Span, time: number, playing: boolean) => {
    const node = replayer.getMirror().getNode(span.id) as Element | null;
    if (typeof node?.animate !== "function") return;
    const animation = node.animate(span.keyframes, span.options);
    animation.playbackRate = replayer.config.speed;
    animation.currentTime = time - span.origin;
    if (!playing) animation.pause();
    animation.onfinish = () => running.get(span.key) === animation && running.delete(span.key);
    running.set(span.key, animation);
  };
  // Seeks cast earlier events before their nodes reach the DOM, so spanning
  // animations start once the replay has flushed it.
  const sync = (playing: boolean) => {
    const time = replayer.getCurrentTime();
    for (const key of [...running.keys()]) stop(key);
    for (const span of spans.values())
      if (span.origin <= time && time < span.end) run(span, time, playing);
  };
  replayer.on("custom-event", (event) => {
    const { tag, payload } = event.data;
    if (tag === "animate-cancel") stop(payload.key);
    const span = tag === "animate" && spans.get(payload.key);
    const time = replayer.getCurrentTime();
    if (span && !running.has(span.key) && time < span.end) run(span, time, true);
  });
  replayer.on("start", () => sync(true));
  replayer.on("pause", () => sync(false));
}

// The top layer stacks modal dialogs and popovers in the order they opened.
// Popovers (menus, tooltips, toasts, the key overlay) are recorded as
// `popover` custom events, since rrweb never opens them, and shown and hidden
// here as they are cast; the key overlay is shown again over each dialog.
// rrweb opens dialogs itself, in order while playing, but a seek applies
// earlier events by diffing the page, which opens a dialog after those inside
// it: the agent view would cover its New task dialog, and scrolls inside a
// dialog are applied before it is modal, clamped to its smaller box. So after
// every start, seek, or pause, the popovers and modal dialogs open at the
// replay's time are shown again in the order they last opened, and scrolls in
// modal dialogs are applied again.
export function replayTopLayer(replayer: Replayer, events: any[]) {
  const start = replayer.getMetaData().startTime;
  interface Change {
    id: number;
    open: boolean;
    /** The invoker, which nests an auto popover in another. */
    source?: number;
  }
  interface Toggle {
    at: number;
    id: number;
    /** A popover's change, else a modal dialog's opening. */
    change?: Change;
  }
  const toggles: Toggle[] = [];
  const scrolls: { at: number; id: number; x: number; y: number }[] = [];
  const dialogs = (node: any, at: number) => {
    const { tagName, attributes, id } = node;
    if (tagName === "dialog" && typeof attributes?.open === "string" && attributes.rr_open_mode === "modal")
      toggles.push({ at, id });
    for (const child of node.childNodes ?? []) dialogs(child, at);
  };
  for (const event of events) {
    const at = event.timestamp - start;
    if (event.type === 2) dialogs(event.data.node, at);
    else if (event.type === 3 && event.data.source === 3) {
      const { id, x, y } = event.data;
      scrolls.push({ at, id, x, y });
    } else if (event.type === 3 && event.data.source === 0) {
      for (const { node } of event.data.adds) dialogs(node, at);
      // rrweb adds rr_open_mode when `open` changes.
      for (const { id, attributes } of event.data.attributes)
        if (typeof attributes.open === "string" && attributes.rr_open_mode === "modal")
          toggles.push({ at, id });
    } else if (event.type === 5 && event.data.tag === "popover") {
      const change: Change = event.data.payload;
      toggles.push({ at, id: change.id, change });
    }
  }
  toggles.sort((a, b) => a.at - b.at);
  scrolls.sort((a, b) => a.at - b.at);
  const set = ({ id, open, source }: Change) => {
    const mirror = replayer.getMirror();
    const node = mirror.getNode(id) as HTMLElement | null;
    if (!node?.isConnected || !node.hasAttribute("popover")) return;
    try {
      // Shown again: to the top of the top layer, as in the app.
      if (node.matches(":popover-open")) node.hidePopover();
      if (open) {
        const invoker = source === undefined ? null : mirror.getNode(source);
        (node.showPopover as (options?: { source?: Node }) => void).call(
          node,
          invoker ? { source: invoker } : undefined,
        );
      }
    } catch {
      // Not a popover in this browser, or moved meanwhile.
    }
  };
  const raiseDialog = (id: number) => {
    const node = replayer.getMirror().getNode(id) as HTMLDialogElement | null;
    // rrweb may remove `open` without closing, which leaves it `:modal`.
    if (!node?.isConnected || !node.open || !node.matches?.(":modal")) return;
    // Inert, so showModal() focuses nothing: the page's focus would move to it.
    const inert = node.inert;
    node.inert = true;
    try {
      // Both at once, so nothing restarts its transition.
      node.close();
      node.showModal();
    } catch {
      // Moved meanwhile.
    } finally {
      node.inert = inert;
    }
  };
  // Seeks cast earlier events before their nodes reach the DOM, so this runs
  // once the replay has flushed it.
  const sync = () => {
    const time = replayer.getCurrentTime();
    const last = new Map<number, Toggle>();
    for (const toggle of toggles) {
      if (toggle.at > time) break;
      last.delete(toggle.id);
      last.set(toggle.id, toggle);
    }
    for (const { id, change } of last.values())
      if (change) set(change);
      else raiseDialog(id);
    const scrolled = new Map<number, { x: number; y: number }>();
    for (const scroll of scrolls) {
      if (scroll.at > time) break;
      scrolled.set(scroll.id, scroll);
    }
    for (const [id, { x, y }] of scrolled) {
      const node = replayer.getMirror().getNode(id) as Element | null;
      if (node?.closest?.("dialog:modal"))
        node.scrollTo({ left: x, top: y, behavior: "instant" });
    }
  };
  replayer.on("custom-event", (event) => {
    const { tag, payload } = event.data;
    if (tag === "popover") set(payload);
  });
  replayer.on("start", sync);
  replayer.on("pause", sync);
}
