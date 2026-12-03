import { useEffect, useRef, useState } from 'react';
import { PaneTerminal } from '../lib/paneTerminal';
import { useStore } from '../state/store';
import { terminalTransparency, useTerminalOptions } from './TerminalPane';
import type { ClientConfig } from '../state/types';
import { STARTUP_THEME } from '../state/startupTheme';
import { DEFAULT_PTY_COLS, DEFAULT_PTY_ROWS } from '../state/configDefaults';
import { paneMessageHandler } from '../lib/paneSocket';
import { onWake, PING, watchSocket } from '../lib/liveness';

interface Props {
  paneId: string;
  /** Optional draft config used by the settings-page preview. */
  config?: ClientConfig | null;
  /**
   * Whether the thumbnail is on-screen (the window-grid is open). A mirror stays
   * mounted and streaming while hidden so reopening is instant, but pauses
   * painting (~0 CPU) — the same warm pattern as TerminalPane. On the way
   * back in we resume and recompute the fit-scale (offsetWidth is 0 while hidden).
   */
  visible: boolean;
  /** Reports the pane's current natural (unscaled) pixel size: on attach, then on live resizes. */
  onNaturalSize?: (width: number, height: number) => void;
  /** While shown, takes over the PTY's size, so its program draws for this box. */
  sizesPane?: boolean;
}

// The PTY sizes a sizing mirror asks for; the maximum is the server's.
const MIN_COLS = 80;
const MIN_ROWS = 24;
const MAX_COLS = 500;
const MAX_ROWS = 200;

/** The grid that fills a box at the terminal font, or smaller if the minimum needs it. */
function gridForBox(box: HTMLElement, cell: { width: number; height: number }) {
  const { clientWidth, clientHeight } = box;
  if (!clientWidth || !clientHeight) return null;
  const scale = Math.min(1, clientWidth / (MIN_COLS * cell.width), clientHeight / (MIN_ROWS * cell.height));
  // Rounding errors must not lose the minimum.
  const count = (size: number, unit: number, min: number, max: number) =>
    Math.min(max, Math.max(min, Math.floor(size / (unit * scale))));
  return {
    cols: count(clientWidth, cell.width, MIN_COLS, MAX_COLS),
    rows: count(clientHeight, cell.height, MIN_ROWS, MAX_ROWS),
  };
}

/**
 * A read-only, scaled-down live mirror of a pane, used as a window-grid thumbnail.
 *
 * A thumbnail adopts the pane's grid from `{type:"size"}` frames and scales it
 * with CSS. DOM text re-renders at the scaled size, so TUIs stay faithful.
 *
 * With `sizesPane` it still sends no input, but claims the PTY's size for its box
 * (`&preview=1`) until it unmounts or another viewer claims. The emulator's grid
 * follows the server's `size` frames either way.
 */
export function MirrorPane({ paneId, config: configOverride, visible, onNaturalSize, sizesPane = false }: Props) {
  const cellRef = useRef<HTMLDivElement>(null);
  const scalerRef = useRef<HTMLDivElement>(null);
  const [term, setTerm] = useState<PaneTerminal | null>(null);
  const replayReadyRef = useRef(false);
  const revealRef = useRef<(() => void) | null>(null);
  const revealRafRef = useRef(0);
  const [initialReplayRendered, setInitialReplayRendered] = useState(false);

  const storeConfig = useStore((s) => s.config);
  const config = configOverride ?? storeConfig;
  const termOptions = useTerminalOptions(config);

  // Read visibility inside closures without re-running the mount effect (which
  // would dispose+rebuild the terminal and reconnect the socket).
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const onNaturalSizeRef = useRef(onNaturalSize);
  onNaturalSizeRef.current = onNaturalSize;
  // These outlive a terminal rebuild. The first claim is decided once per mount;
  // later ones only follow a dropped connection that owned the size.
  const claimDecidedRef = useRef(false);
  const reclaimRef = useRef(false);

  useEffect(() => {
    const scaler = scalerRef.current;
    if (!scaler || !termOptions) return;
    let disposed = false;
    let cleanup = () => {};
    void PaneTerminal.open(scaler, { ...termOptions, disableStdin: true }).then((term) => {
      if (disposed) return term.dispose();
      cleanup = mount(term);
    });

    const mount = (term: PaneTerminal) => {
      // Size the emulator to its grid, then scale that natural size into the
      // grid cell, preserving aspect ratio and anchoring top-left.
      const refit = () => {
        const cell = cellRef.current;
        const size = term.measureCell();
        if (!cell || !size) return;
        const naturalW = term.cols * size.width;
        const naturalH = term.rows * size.height;
        term.element.style.width = `${naturalW}px`;
        term.element.style.height = `${naturalH}px`;
        scaler.style.transform = `scale(${Math.min(cell.clientWidth / naturalW, cell.clientHeight / naturalH)})`;
      };
      // Not from the emulator's grid, which walks the replay's old sizes.
      let lastSize: { cols: number; rows: number } | null = null;
      const reportNaturalSize = (cols: number, rows: number) => {
        lastSize = { cols, rows };
        const size = term.measureCell();
        if (size) onNaturalSizeRef.current?.(cols * size.width, rows * size.height);
      };
      // wterm measures cells only once shown, so a mirror that attached while hidden reports then.
      const reportLastSize = () => {
        if (lastSize) reportNaturalSize(lastSize.cols, lastSize.rows);
      };
      // Keep painting stopped until the replay's `ready` marker.
      term.setPaused(true);
      setTerm(term);
      setInitialReplayRendered(false);
      replayReadyRef.current = false;

      const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      // cols/rows in the query only matter if this mirror is the very first attach
      // to a never-spawned pane (spawns the shell at this size); a real viewer will
      // resize it on switch. A preview always spawns it at the defaults.
      const url = `${protocol}//${window.location.host}/ws/pane/${paneId}?mirror=1${sizesPane ? '&preview=1' : ''}&cols=${DEFAULT_PTY_COLS}&rows=${DEFAULT_PTY_ROWS}`;
      let ws: WebSocket;
      let timer = 0;
      const revealWhenReady = () => {
        if (disposed || !replayReadyRef.current || !visibleRef.current) return;
        term.setPaused(false);
        refit();
        cancelAnimationFrame(revealRafRef.current);
        revealRafRef.current = requestAnimationFrame(() =>
          requestAnimationFrame(() => {
            if (disposed || !visibleRef.current) return;
            reportLastSize();
            term.scrollToBottom();
            setInitialReplayRendered(true);
          }),
        );
      };
      revealRef.current = revealWhenReady;
      // Size ownership, per connection.
      let owner = false;
      let claimed = false;
      let claimPending = false;
      let reported = '';
      let claimTimer = 0;
      let reportTimer = 0;
      const reportSize = () => {
        const cell = term.measureCell();
        const grid = cellRef.current && cell && gridForBox(cellRef.current, cell);
        if (!grid || ws.readyState !== WebSocket.OPEN) return false;
        const key = `${grid.cols}x${grid.rows}`;
        if (key !== reported) {
          reported = key;
          ws.send(JSON.stringify({ type: 'resize', ...grid }));
        }
        return true;
      };
      const tryClaim = () => {
        if (!reclaimRef.current && !document.hasFocus()) {
          claimDecidedRef.current = true;
          claimPending = false;
          return;
        }
        // A box that can't be measured yet gets another chance on resize.
        if (!reportSize()) return;
        ws.send(JSON.stringify({ type: 'claim' }));
        claimDecidedRef.current = true;
        reclaimRef.current = false;
        claimPending = false;
        claimed = true;
      };
      const claimWhenReady = () => {
        const beginClaim = () => {
          claimPending = true;
          tryClaim();
        };
        if (reclaimRef.current) {
          beginClaim();
        } else if (!claimDecidedRef.current) {
          clearTimeout(claimTimer);
          // Clicking through tasks shouldn't resize every agent, nor should a
          // view left open take the size from the client in use.
          claimTimer = window.setTimeout(beginClaim, 300);
        }
      };
      const dropOwnership = () => {
        clearTimeout(claimTimer);
        clearTimeout(reportTimer);
        if (owner) reclaimRef.current = true;
        owner = false;
        claimed = false;
        claimPending = false;
        reported = '';
      };
      const connect = () => {
        if (disposed) return;
        timer = 0;
        replayReadyRef.current = false;
        setInitialReplayRendered(false);
        term.setPaused(true);
        ws = new WebSocket(url);
        const messages = paneMessageHandler({
          // Relayed output inflates asynchronously, so it can land after disposal.
          binary: (bytes) => {
            if (!disposed) term.write(bytes);
          },
          text: (data) => {
            if (disposed) return;
            try {
              const msg = JSON.parse(data);
              if (msg.type === 'ready') {
                replayReadyRef.current = true;
                revealWhenReady();
                if (sizesPane) claimWhenReady();
              }
              if (msg.type === 'owner') owner = msg.owner;
              if (msg.type === 'current_size' && msg.cols > 0 && msg.rows > 0) {
                reportNaturalSize(msg.cols, msg.rows);
              }
              if (msg.type === 'size' && msg.cols > 0 && msg.rows > 0) {
                term.resize(msg.cols, msg.rows);
                refit();
                if (replayReadyRef.current) reportNaturalSize(msg.cols, msg.rows);
              }
            } catch {
              term.write(data);
            }
          },
        });
        const socket = ws;
        const lost = () => {
          messages.dispose();
          if (disposed || ws !== socket || timer) return;
          dropOwnership();
          timer = window.setTimeout(connect, 2000);
        };
        ws.onclose = lost;
        ws.onerror = () => socket.close();
        ws.binaryType = 'arraybuffer';
        ws.onmessage = messages.onMessage;
        watchSocket(socket, PING, () => {
          lost();
          socket.close();
          clearTimeout(timer);
          connect();
        });
      };
      connect();
      // The network is back: retry now rather than after the delay.
      const offWake = onWake(() => {
        if (disposed || !timer) return;
        clearTimeout(timer);
        connect();
      });

      const observer = new ResizeObserver(() => {
        refit();
        reportLastSize();
        if (claimPending) {
          tryClaim();
          return;
        }
        if (!claimed) return;
        clearTimeout(reportTimer);
        reportTimer = window.setTimeout(reportSize, 150);
      });
      if (cellRef.current) observer.observe(cellRef.current);
      if (sizesPane) term.observeCellSize(observer);

      return () => {
        clearTimeout(timer);
        dropOwnership();
        offWake();
        cancelAnimationFrame(revealRafRef.current);
        if (revealRef.current === revealWhenReady) revealRef.current = null;
        replayReadyRef.current = false;
        observer.disconnect();
        ws.close();
        term.dispose();
        setTerm(null);
      };
    };

    return () => {
      disposed = true;
      cleanup();
    };
    // Rebuild on config/font change, matching TerminalPane. paneId is stable
    // for the component's lifetime.
  }, [paneId, termOptions, sizesPane]);

  const allowTransparency = terminalTransparency(config);
  useEffect(() => {
    term?.setTransparent(allowTransparency);
  }, [allowTransparency, term]);

  useEffect(() => {
    term?.setTheme(config?.theme ?? STARTUP_THEME);
  }, [config?.theme, term]);

  // Park / wake with the grid's visibility (sockets keep streaming either way).
  useEffect(() => {
    if (!term) return;
    if (visible) {
      revealRef.current?.();
    } else {
      cancelAnimationFrame(revealRafRef.current);
      term.setPaused(true);
    }
  }, [visible, term]);

  return (
    <div ref={cellRef} style={{ position: 'absolute', inset: 0, overflow: 'hidden' }}>
      <div
        ref={scalerRef}
        style={{
          position: 'absolute',
          top: 0,
          left: 0,
          transformOrigin: 'top left',
          visibility: initialReplayRendered ? 'visible' : 'hidden',
          // Block the terminal's own input affordances; the grid handles clicks.
          pointerEvents: 'none',
        }}
      />
    </div>
  );
}
