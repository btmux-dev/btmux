import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useStore } from '../state/store';
import { animateZoom } from '../lib/paneMotion';
import type { ClientMessage } from '../protocol/messages';
import { Overview } from './Overview';

/** How long a zoom in waits for the picked window to show. */
const WINDOW_WAIT_MS = 1000;

interface Zoom {
  direction: 'out' | 'in';
  /** The window whose tile it zooms into or out of. */
  windowId: string | null;
}

/**
 * The panes view: the shown window's panes and the surfaces over them (the
 * stage), and the overview (prefix + w), its zoomed-out mode. Opening the
 * overview shrinks the stage into the window's tile; closing it grows the
 * stage out of the picked window's tile, once that window shows. The stage
 * is only hidden meanwhile, so its terminals keep running and never replay.
 */
export function PanesView({
  shown,
  shownWindowId,
  send,
  children,
}: {
  /** Whether the panes view shows (not the Agents view). */
  shown: boolean;
  shownWindowId: string | null;
  send: (msg: ClientMessage) => void;
  children: ReactNode;
}) {
  const open = useStore((s) => s.overviewOpen);
  const target = useStore((s) => s.overviewTarget);
  const mounted = useStore((s) => s.overviewMounted);
  const stageRef = useRef<HTMLDivElement>(null);
  const overviewRef = useRef<HTMLDivElement>(null);

  const [zoom, setZoom] = useState<Zoom | null>(null);
  const [wasOpen, setWasOpen] = useState(open);
  if (open !== wasOpen) {
    setWasOpen(open);
    setZoom(shown ? { direction: open ? 'out' : 'in', windowId: (open ? null : target) ?? shownWindowId } : null);
  }
  const waiting = zoom?.direction === 'in' && zoom.windowId !== shownWindowId;
  const stageHidden = (open && zoom?.direction !== 'out') || waiting;
  const overviewShown = shown && (open || zoom?.direction === 'in');
  // Panes focus once shown, which may be after the overview closes.
  useEffect(() => useStore.getState().setPanesHidden(stageHidden), [stageHidden]);

  useLayoutEffect(() => {
    if (!zoom) return;
    if (waiting) {
      // A window that never shows (closed meanwhile) shows the panes as they are.
      const id = window.setTimeout(() => setZoom(null), WINDOW_WAIT_MS);
      return () => window.clearTimeout(id);
    }
    const stage = stageRef.current;
    const overview = overviewRef.current;
    const tile =
      zoom.windowId === null ? null : overview?.querySelector(`[data-overview-window="${CSS.escape(zoom.windowId)}"]`);
    if (!stage || !overview || !tile) {
      setZoom(null);
      return;
    }
    return animateZoom(stage, overview, tile.getBoundingClientRect(), zoom.direction, () => setZoom(null));
  }, [zoom, waiting]);

  return (
    <>
      <div
        ref={stageRef}
        data-panes-stage
        // Hidden, not unmounted: terminals keep running at their size.
        inert={stageHidden}
        className={`absolute inset-0 ${stageHidden ? 'pointer-events-none opacity-0' : ''}`}
      >
        {children}
      </div>
      {/* After the panes, so "the first terminal" is still a pane's; the zoom raises the stage over it. */}
      {mounted && <Overview ref={overviewRef} shown={overviewShown} shownWindowId={shownWindowId} send={send} />}
    </>
  );
}
