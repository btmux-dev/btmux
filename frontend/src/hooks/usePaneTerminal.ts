import { useEffect, useRef, useState, type RefObject } from 'react';
import { PaneTerminal, type PaneTerminalOptions } from '../lib/paneTerminal';
import { useStore } from '../state/store';
import { announceWallpaperKeyboardCursor } from '../lib/wallpaperInteraction';
import { clipboardImage, pasteImage } from '../lib/pasteImage';
import { paneMessageHandler } from '../lib/paneSocket';
import { inputKey, terminalInput, type InputSocket } from '../lib/terminalInput';
import type { ConnectionState } from '../lib/connectionState';
import { onWake, PING, resuming, watchSocket } from '../lib/liveness';
import { windowAttended } from '../lib/windowAttention';

interface Options {
  /** The element wterm renders into. */
  containerRef: RefObject<HTMLDivElement | null>;
  /** A pane's or a popup's id, as `/ws/pane/{id}` takes it. */
  paneId: string;
  termOptions: PaneTerminalOptions | null;
  /**
   * Read inside the ResizeObserver/rAF closures so they always see the current
   * visibility without re-running the mount effect (which would dispose+rebuild
   * the terminal). A hidden pane has a 0-size container, so it must neither fit
   * nor open its socket — doing so would size the PTY to garbage.
   */
  visibleRef: RefObject<boolean>;
  /** Shared paneId→Terminal map; see `TerminalPane`. */
  registry?: Map<string, PaneTerminal>;
  /** Called after each write of output. */
  onWriteRef?: RefObject<(() => void) | null>;
  /**
   * Claim the PTY size each time this turns true (the pane is shown, or the
   * page is attended again), once replayed. Callers include attention.
   */
  autoClaim?: boolean;
  /**
   * Once connected, fit this many ms after the container stops resizing, so a
   * run of sizes (the iOS keyboard opening) resizes the PTY once.
   */
  fitDelay?: number;
}

/** A pane's emulator and its `/ws/pane` socket, with size ownership and replay. */
export function usePaneTerminal({
  containerRef,
  paneId,
  termOptions,
  visibleRef,
  registry,
  onWriteRef,
  autoClaim = false,
  fitDelay = 0,
}: Options) {
  const termRef = useRef<PaneTerminal | null>(null);
  // Mirrors termRef for render-time consumers (search, LaTeX scan).
  const [term, setTerm] = useState<PaneTerminal | null>(null);
  const fitRef = useRef<(() => void) | null>(null);
  // Takes size ownership of the PTY from another viewer.
  const claimRef = useRef<(() => void) | null>(null);
  const autoClaimRef = useRef(autoClaim);
  autoClaimRef.current = autoClaim;
  // An automatic claim not yet made: the first replay, a shown event before a
  // replay, or a socket that owned the size dropping. Outlives rebuilds.
  const claimPendingRef = useRef(true);
  // Makes the pending claim, once the current socket has replayed.
  const claimShownRef = useRef<(() => void) | null>(null);
  // A follower whose server grid doesn't fit its container, so it's clipped.
  const [clipped, setClipped] = useState(false);
  // Live terminal dimensions, shown as "cols×rows" in the title bar. Updated from
  // the fit/resize path so the bar tracks the pane's real grid.
  const [dims, setDims] = useState<{ cols: number; rows: number } | null>(null);
  const [connectionError, setConnectionError] = useState<string | null>(null);
  const [connection, setConnection] = useState<ConnectionState>('connecting');
  // Whether this viewer's size drives the PTY, as the server last said.
  const [owns, setOwns] = useState(false);
  // Keep a newly-created emulator hidden while the server streams its initial
  // checkpoint + journal. Parsing writes is synchronous, but paints happen on
  // animation frames; revealing only after the frame queued by `ready` avoids
  // showing a long replay as rapidly scrolling terminal output.
  const [initialReplayRendered, setInitialReplayRendered] = useState(false);

  useEffect(() => {
    const container = containerRef.current;
    if (!container || !termOptions) return;
    setConnection('connecting');
    setInitialReplayRendered(false);

    let disposed = false;
    let cleanup = () => {};
    const start = async () => {
      let term: PaneTerminal;
      try {
        term = await PaneTerminal.open(container, termOptions);
      } catch (e) {
        if (!disposed) setConnectionError(String(e));
        return;
      }
      if (disposed) {
        term.dispose();
        return;
      }
      cleanup = mount(term);
    };

    const mount = (term: PaneTerminal) => {
      termRef.current = term;
      setTerm(term);
      registry?.set(paneId, term);
      // Also register in the store so actions outside the pane tree (capture-pane
      // in useKeybindings) can read this pane's emulator buffer.
      useStore.getState().registerTerminal(paneId, term);

      let ws: WebSocket | null = null;
      let ready = false;
      let input: InputSocket | null = null;
      const detachInput = () => {
        if (input) terminalInput.detach(inputKey(term), input);
        input = null;
      };

      const syncDims = () =>
        setDims((prev) =>
          prev?.cols === term.cols && prev?.rows === term.rows ? prev : { cols: term.cols, rows: term.rows },
        );

      // Size ownership: the owner's container size drives the PTY. Followers
      // report their size (applied when they claim) but keep the server's grid:
      // a local resize reflows and clears the prompt, and the shell never
      // redraws because the PTY size did not change.
      let owner = true;
      let serverSize: { cols: number; rows: number } | null = null;
      let reported = '';
      const report = (cols: number, rows: number) => {
        const key = `${cols}x${rows}`;
        if (ws?.readyState !== WebSocket.OPEN || !visibleRef.current || key === reported) return;
        reported = key;
        ws.send(JSON.stringify({ type: 'resize', cols, rows }));
      };
      const updateClipped = () => {
        const size = term.proposeDimensions();
        setClipped(!owner && !!serverSize && !!size && (serverSize.cols > size.cols || serverSize.rows > size.rows));
      };
      const adoptServerSize = () => {
        if (serverSize) term.resize(serverSize.cols, serverSize.rows);
        updateClipped();
      };
      const fit = () => {
        const size = term.proposeDimensions();
        if (!size) return;
        if (!owner) adoptServerSize();
        else term.resize(size.cols, size.rows);
        updateClipped();
        report(size.cols, size.rows);
      };
      fitRef.current = fit;
      const claim = () => {
        if (owner || ws?.readyState !== WebSocket.OPEN) return;
        // A competing claim can supersede ours before the server reports it.
        fit();
        ws.send(JSON.stringify({ type: 'claim' }));
      };
      claimRef.current = claim;
      const claimShown = () => {
        if (!claimPendingRef.current || !autoClaimRef.current || !windowAttended()) return;
        claimPendingRef.current = false;
        claim();
      };
      // pointerdown also covers touch, where a swipe sends no mousedown.
      container.addEventListener('keydown', claim, true);
      container.addEventListener('paste', claim, true);
      container.addEventListener('pointerdown', claim, true);
      // wterm ignores pastes without text.
      const onPaste = (e: ClipboardEvent) => {
        const image = clipboardImage(e.clipboardData);
        if (!image) return;
        e.preventDefault();
        e.stopPropagation();
        void pasteImage(paneId, term, image);
      };
      container.addEventListener('paste', onPaste, true);

      let reconnectTimer = 0;
      let attempts = 0;
      let connectRaf = 0;
      let revealRaf = 0;
      const connect = () => {
        if (disposed || ws) return;
        reconnectTimer = 0;
        const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
        const size = term.proposeDimensions() ?? { cols: term.cols, rows: term.rows };
        reported = `${size.cols}x${size.rows}`;
        const socket = new WebSocket(
          `${protocol}//${window.location.host}/ws/pane/${paneId}?cols=${size.cols}&rows=${size.rows}`,
        );
        ws = socket;
        socket.binaryType = 'arraybuffer';
        socket.onopen = () => {
          if (disposed || ws !== socket) return;
          setConnectionError(null);
        };
        const messages = paneMessageHandler({
          binary: (bytes) => {
            if (disposed || ws !== socket) return;
            term.write(bytes);
            onWriteRef?.current?.();
          },
          text: (data) => {
            if (disposed || ws !== socket) return;
            try {
              const msg = JSON.parse(data);
              if (msg.type === 'input_mode' && input)
                terminalInput.report(input, { hidden: msg.hidden, inputs: msg.inputs });
              if (msg.type === 'ready') {
                ready = true;
                attempts = 0;
                detachInput();
                input = terminalInput.attach(inputKey(term), (on) => {
                  if (ws === socket && socket.readyState === WebSocket.OPEN)
                    socket.send(JSON.stringify({ type: 'watch_input', on }));
                });
                // wterm paints on the next frame; reveal after it.
                cancelAnimationFrame(revealRaf);
                revealRaf = requestAnimationFrame(() =>
                  requestAnimationFrame(() => {
                    if (disposed || ws !== socket) return;
                    term.scrollToBottom();
                    setInitialReplayRendered(true);
                    setConnection('connected');
                    claimShownRef.current = claimShown;
                    claimShown();
                  }),
                );
              }
              if (msg.type === 'error') setConnectionError(msg.message);
              if (msg.type === 'size') {
                // Applied in stream order, so output is parsed at the size it was
                // produced for. The owner's own echo is a no-op.
                serverSize = { cols: msg.cols, rows: msg.rows };
                term.resize(msg.cols, msg.rows);
                updateClipped();
              }
              if (msg.type === 'owner') {
                owner = msg.owner;
                setOwns(owner);
                if (owner) fit();
                else adoptServerSize();
              }
            } catch {
              /* Unknown protocol frames are not terminal input. */
            }
          },
        });
        socket.onmessage = messages.onMessage;
        const lost = () => {
          messages.dispose();
          if (disposed || ws !== socket) return;
          // The server hands the size back; take it again after the replay.
          if (ready && owner) claimPendingRef.current = true;
          // An attached pane may have been disconnected while the page was suspended.
          const resumed = ready && resuming();
          ws = null;
          ready = false;
          setOwns(false);
          claimShownRef.current = null;
          detachInput();
          setConnection('reconnecting');
          const delay = resumed ? 0 : Math.min(1000 * 2 ** attempts++, 10000);
          reconnectTimer = window.setTimeout(connect, delay);
        };
        socket.onclose = lost;
        socket.onerror = () => socket.close();
        watchSocket(socket, PING, () => {
          lost();
          socket.close();
          clearTimeout(reconnectTimer);
          connect();
        });
      };
      // The network is back: retry now rather than after the backoff.
      const offWake = onWake(() => {
        if (disposed || ws || !reconnectTimer) return;
        clearTimeout(reconnectTimer);
        attempts = 0;
        connect();
      });
      const offData = term.onData((bytes) => {
        if (ws?.readyState === WebSocket.OPEN && ready) {
          for (let i = 0; i < bytes.length; i += 16384) {
            ws.send(bytes.slice(i, i + 16384));
            if (input) terminalInput.sent(input);
          }
        }
        const rect = container.getBoundingClientRect();
        const cursor = term.cursor();
        announceWallpaperKeyboardCursor(
          rect.left + ((cursor.col + 0.5) / Math.max(1, term.cols)) * rect.width,
          rect.top + ((cursor.row + 0.5) / Math.max(1, term.rows)) * rect.height,
        );
      });
      const offResize = term.onResize((cols, rows) => setDims({ cols, rows }));
      // While a divider is dragged, each resize would reflow the grid (clearing
      // the prompt) and send the shell a SIGWINCH to redraw it, so the prompt
      // flickers. Fit once when the drag ends instead.
      let fitAfterDrag = false;
      const offDrag = useStore.subscribe((s, prev) => {
        if (s.dividerDragging || !prev.dividerDragging || !fitAfterDrag) return;
        fitAfterDrag = false;
        if (!visibleRef.current) return;
        fit();
        syncDims();
      });
      let fitTimer: ReturnType<typeof setTimeout> | undefined;
      const observer = new ResizeObserver(() => {
        if (!visibleRef.current) return;
        if (ws && useStore.getState().dividerDragging) {
          fitAfterDrag = true;
          return;
        }
        clearTimeout(fitTimer);
        if (ws && fitDelay > 0) {
          fitTimer = setTimeout(() => {
            if (!visibleRef.current) return;
            fit();
            syncDims();
          }, fitDelay);
          return;
        }
        fit();
        syncDims();
        if (!ws && !reconnectTimer) {
          cancelAnimationFrame(connectRaf);
          connectRaf = requestAnimationFrame(() => {
            if (!visibleRef.current) return;
            fit();
            syncDims();
            connect();
          });
        }
      });
      observer.observe(container);
      // Refit after wterm remeasures cells; its observer runs first.
      term.observeCellSize(observer);

      return () => {
        clearTimeout(reconnectTimer);
        clearTimeout(fitTimer);
        offWake();
        offData();
        offResize();
        offDrag();
        container.removeEventListener('keydown', claim, true);
        container.removeEventListener('paste', claim, true);
        container.removeEventListener('paste', onPaste, true);
        container.removeEventListener('pointerdown', claim, true);
        cancelAnimationFrame(connectRaf);
        cancelAnimationFrame(revealRaf);
        observer.disconnect();
        detachInput();
        ws?.close();
        term.dispose();
        if (registry && registry.get(paneId) === term) registry.delete(paneId);
        useStore.getState().unregisterTerminal(paneId, term);
        termRef.current = null;
        setTerm(null);
        fitRef.current = null;
        claimRef.current = null;
        claimShownRef.current = null;
        // A rebuild's new socket attaches behind the other viewers.
        if (ready && owner) claimPendingRef.current = true;
        setClipped(false);
        setOwns(false);
      };
    };

    void start();

    return () => {
      disposed = true;
      cleanup();
    };
    // Rebuilding on termOptions re-themes existing panes after a live config
    // reload; the pane socket replays scrollback on reconnect so content is kept.
  }, [paneId, termOptions, registry, fitDelay]);

  useEffect(() => {
    if (!autoClaim) return;
    claimPendingRef.current = true;
    claimShownRef.current?.();
  }, [autoClaim]);

  return {
    term,
    termRef,
    fitRef,
    claimRef,
    clipped,
    owns,
    dims,
    connection,
    connectionError,
    initialReplayRendered,
  };
}
