// Recordings carry Web Animations (pane motion) as `animate` custom events,
// with `animate-cancel` when one is interrupted (see frontend/docs-demos.ts).
// This plays them on the replayed nodes: live as they are cast, and, after
// every start, seek, or pause, those spanning the replay's time, at their
// progress then, paused with the replay. Popovers likewise (`replayPopovers`).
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
  iframe: HTMLIFrameElement;
  getCurrentTime(): number;
  getMetaData(): { startTime: number };
  getMirror(): { getNode(id: number): Node | null; getId(node: Node): number };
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

// Popovers (menus, tooltips, toasts, the key overlay) are recorded as
// `popover` custom events, since rrweb never opens them. This shows and hides
// them on the replayed nodes: live as they are cast, and after every start,
// seek, or pause, as they were at the replay's time.
export function replayPopovers(replayer: Replayer, events: any[]) {
  const start = replayer.getMetaData().startTime;
  const changes = events
    .filter((event) => event.type === 5 && event.data.tag === "popover")
    .map((event) => ({ at: event.timestamp - start, ...event.data.payload }));
  interface Change {
    at: number;
    id: number;
    open: boolean;
    /** The invoker, which nests an auto popover in another. */
    source?: number;
  }
  // When each dialog was opened modal (rrweb's `rr_open_mode`), by node id.
  const modal = new Map<number, number[]>();
  const opened = (node: any, at: number) => {
    if (node.attributes?.rr_open_mode === "modal")
      modal.set(node.id, [...(modal.get(node.id) ?? []), at]);
    for (const child of node.childNodes ?? []) opened(child, at);
  };
  for (const event of events) {
    const at = event.timestamp - start;
    if (event.type === 2) opened(event.data.node, at);
    if (event.type !== 3 || event.data.source !== 0) continue;
    for (const add of event.data.adds) opened(add.node, at);
    for (const change of event.data.attributes) opened(change, at);
  }
  // Modal dialogs the replay opened since this last applied popovers: a
  // seek's rrweb opens them before `start`, above popovers already shown.
  const observer = new MutationObserver(() => {});
  const reopened = () => {
    const doc = replayer.iframe.contentDocument;
    if (doc)
      observer.observe(doc, {
        subtree: true,
        attributes: true,
        attributeFilter: ["open"],
      });
    const dialogs = new Set<HTMLDialogElement>();
    for (const { target } of observer.takeRecords())
      // The replay's own realm: no `instanceof`.
      if (target.nodeName === "DIALOG" && (target as Element).matches(":modal"))
        dialogs.add(target as HTMLDialogElement);
    return dialogs;
  };
  // Shows or hides one, true if it entered the top layer.
  const set = ({ id, open, source }: Change, raise: boolean) => {
    const mirror = replayer.getMirror();
    const node = mirror.getNode(id) as HTMLElement | null;
    if (!node?.isConnected || !node.hasAttribute("popover")) return false;
    try {
      const shown = node.matches(":popover-open");
      // Shown again: to the top of the top layer, as in the app.
      if (shown && (!open || raise)) node.hidePopover();
      if (open && (!shown || raise)) {
        const invoker = source === undefined ? null : mirror.getNode(source);
        (node.showPopover as (options?: { source?: Node }) => void).call(
          node,
          invoker ? { source: invoker } : undefined,
        );
        return true;
      }
    } catch {
      // Not a popover in this browser, or moved meanwhile.
    }
    return false;
  };
  // Seeks cast earlier events before their nodes reach the DOM, so the state
  // at the replay's time is applied once it has flushed it, in the order
  // popovers were last toggled. A modal dialog the replay just opened is on
  // top, so popovers last toggled after it opened are raised above it again,
  // as is every popover after one that entered the top layer. One shown only
  // now goes above every dialog, even one that opened after it.
  const sync = () => {
    const time = replayer.getCurrentTime();
    const state = new Map<number, Change>();
    for (const change of changes) {
      if (change.at > time) break;
      state.delete(change.id);
      state.set(change.id, change);
    }
    const mirror = replayer.getMirror();
    const opens = [...reopened()].flatMap((dialog) =>
      (modal.get(mirror.getId(dialog)) ?? []).filter((at) => at <= time),
    );
    const below = opens.length ? Math.max(...opens) : Infinity;
    let raise = false;
    for (const change of state.values())
      if (set(change, raise || (change.open && change.at >= below))) raise = true;
  };
  replayer.on("custom-event", (event) => {
    const { tag, payload } = event.data;
    if (tag !== "popover") return;
    // Dialogs opened so far are below it once shown again.
    reopened();
    set(payload, true);
  });
  replayer.on("start", sync);
  replayer.on("pause", sync);
  replayer.on("destroy", () => observer.disconnect());
}
