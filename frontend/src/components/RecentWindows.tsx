import { useEffect, useLayoutEffect, useRef, useState, type Ref } from 'react';
import { useNavigate } from 'react-router-dom';
import { Layout, LayoutContent, LayoutFooter, HStack, VStack } from '@astryxdesign/core/Layout';
import { Grid } from '@astryxdesign/core/Grid';
import { SelectableCard } from '@astryxdesign/core/SelectableCard';
import { Text } from '@astryxdesign/core/Text';
import { Kbd } from '@astryxdesign/core/Kbd';
import { useMediaQuery } from '@astryxdesign/core/hooks';
import { NARROW_QUERY } from '../lib/touch';
import { useStore } from '../state/store';
import { ClientMessage } from '../protocol/messages';
import { chromePalette } from '../lib/chrome-colors';
import { getWindowMruOrder } from '../state/windowMru';
import type { SessionState } from '../state/types';
import { WindowThumbnail } from './WindowThumbnail';
import { getAnimations, getWindowGridCount } from '../state/configDefaults';
import { KeyHint } from './KeyHint';
import { usePressHint } from '../hooks/usePressHint';

interface Props {
  ref: Ref<HTMLDivElement>;
  /** Whether it shows: while open, and while it zooms back into a window. */
  shown: boolean;
  /** The window the panes view shows, selected on open. */
  shownWindowId: string | null;
  send: (msg: ClientMessage) => void;
}

interface Entry {
  sessionId: string;
  sessionName: string;
  windowId: string;
  windowName: string;
  windowIndex: number;
  window: SessionState['windows'][number];
}

/**
 * The N most recently viewed windows, most recent first. Windows not yet
 * viewed fill the rest in session/window order, so a fresh tab has some.
 */
function buildEntries(allSessions: SessionState[], limit: number): Entry[] {
  const byWindowId = new Map<string, Entry>();
  for (const sess of allSessions) {
    sess.windows.forEach((win, windowIndex) => {
      byWindowId.set(win.id, {
        sessionId: sess.id,
        sessionName: sess.name,
        windowId: win.id,
        windowName: win.name,
        windowIndex,
        window: win,
      });
    });
  }
  const ordered: Entry[] = [];
  const seen = new Set<string>();
  for (const id of [...getWindowMruOrder(), ...byWindowId.keys()]) {
    const entry = byWindowId.get(id);
    if (entry && !seen.has(id)) {
      ordered.push(entry);
      seen.add(id);
    }
  }
  return ordered.slice(0, Math.max(1, limit));
}

/**
 * The panes view zoomed out (prefix + w): live thumbnails of recently viewed
 * windows, from every session, each with its split layout of read-only
 * mirrors. Picking one switches to it. `PanesView` places it in the panes
 * area and zooms the shown window into and out of its tile.
 *
 * Mounted on first open and kept, so its mirrors stay warm.
 */
export function RecentWindows({ ref, shown, shownWindowId, send }: Props) {
  const open = useStore((s) => s.recentWindowsOpen);
  const setOpen = useStore((s) => s.setRecentWindowsOpen);
  const allSessions = useStore((s) => s.allSessions);
  const config = useStore((s) => s.config);
  const navigate = useNavigate();
  const rootRef = useRef<HTMLDivElement>(null);
  const pressHint = usePressHint(rootRef);

  // Tiles are laid out as it opens, for the zoom out to find the shown
  // window's, and keep their places while closed, for the zoom back in.
  const limit = getWindowGridCount(config);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [selectedIdx, setSelectedIdx] = useState(0);
  const [wasOpen, setWasOpen] = useState(false);
  if (open !== wasOpen) {
    setWasOpen(open);
    if (open) {
      const next = buildEntries(allSessions, limit);
      setEntries(next);
      // Each open selects the shown window.
      setSelectedIdx(
        Math.max(
          0,
          next.findIndex((e) => e.windowId === shownWindowId),
        ),
      );
    }
  }
  useEffect(() => {
    if (open) setEntries(buildEntries(allSessions, limit));
  }, [open, allSessions, limit]);

  // The first open paints the tiles before the mirrors take the main thread.
  const [mirrorsReady, setMirrorsReady] = useState(false);
  useEffect(() => {
    if (!open || mirrorsReady) return;
    let id = requestAnimationFrame(() => {
      id = requestAnimationFrame(() => setMirrorsReady(true));
    });
    return () => cancelAnimationFrame(id);
  }, [open, mirrorsReady]);

  // Phones scroll two columns of fixed-height tiles.
  const narrow = useMediaQuery(NARROW_QUERY);
  const cols = narrow ? Math.min(2, entries.length) : Math.ceil(Math.sqrt(entries.length));
  const rows = Math.ceil(entries.length / cols);

  // A modal closing as it opens (a popup's) keeps focus from it until gone.
  useEffect(() => {
    if (!open) return;
    let tries = 30;
    let id = 0;
    const focus = () => {
      const root = rootRef.current;
      root?.focus();
      if (root && !root.contains(document.activeElement) && --tries > 0) id = requestAnimationFrame(focus);
    };
    focus();
    return () => cancelAnimationFrame(id);
  }, [open]);

  const clampedIdx = Math.min(selectedIdx, Math.max(0, entries.length - 1));
  // Narrow screens scroll the tiles: keep the selected one in view, before
  // PanesView measures it for the zoom out (a parent's layout effect runs after).
  const selectedWindowId = entries[clampedIdx]?.windowId;
  useLayoutEffect(() => {
    if (!open || !selectedWindowId) return;
    rootRef.current
      ?.querySelector(`[data-recent-window="${CSS.escape(selectedWindowId)}"]`)
      ?.scrollIntoView({ block: 'nearest' });
    // Not on every update of the tiles, which would undo the user's scrolling.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, clampedIdx]);

  const select = (entry: Entry | undefined) => {
    if (!entry) return;
    send({ type: 'switch_window', session_id: entry.sessionId, index: entry.windowIndex });
    // Sessions are routed by URL.
    navigate(`/s/${encodeURIComponent(entry.sessionName)}/w/${encodeURIComponent(entry.windowName)}`);
    setOpen(false, entry.windowId);
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!open) return;
    e.stopPropagation();
    const n = entries.length;
    if (e.key === 'Escape') {
      e.preventDefault();
      setOpen(false);
      return;
    }
    if (n === 0) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      select(entries[clampedIdx]);
      return;
    }
    // Arrow keys and vi-style h/j/k/l both move the highlight.
    const step =
      e.key === 'ArrowRight' || e.key === 'l'
        ? 1
        : e.key === 'ArrowLeft' || e.key === 'h'
          ? -1
          : e.key === 'ArrowDown' || e.key === 'j'
            ? cols
            : e.key === 'ArrowUp' || e.key === 'k'
              ? -cols
              : 0;
    if (step) {
      e.preventDefault();
      setSelectedIdx((i) => Math.min(n - 1, Math.max(0, i + step)));
      return;
    }
    // Digits move the highlight to that 1-based tile.
    if (e.key >= '1' && e.key <= '9') {
      const idx = parseInt(e.key, 10) - 1;
      if (idx < n) {
        e.preventDefault();
        setSelectedIdx(idx);
      }
    }
  };

  const c = chromePalette(config?.theme ?? null);
  const animations = getAnimations(config);

  return (
    <div
      ref={(el) => {
        rootRef.current = el;
        if (typeof ref === 'function') ref(el);
        else if (ref) ref.current = el;
      }}
      tabIndex={-1}
      role="region"
      aria-label="Recent windows"
      data-recent-windows={open ? '' : undefined}
      className={`absolute inset-0 outline-none ${shown ? '' : 'hidden'}`}
      onKeyDown={onKeyDown}
      onFocus={(e) => {
        // MirrorPane's Terminal.open() focuses its textarea; keep keys here.
        if ((e.target as Element).closest('[data-window-thumbnail]')) rootRef.current?.focus();
      }}
    >
      <Layout
        content={
          <LayoutContent isScrollable={narrow} padding={narrow ? 2 : 3}>
            {entries.length === 0 ? (
              <Text color="secondary">No windows.</Text>
            ) : (
              <Grid
                columns={cols}
                gap={3}
                height={narrow ? undefined : '100%'}
                style={narrow ? { gridAutoRows: '12rem' } : { gridTemplateRows: `repeat(${rows}, minmax(0, 1fr))` }}
              >
                {entries.map((entry, i) => (
                  <SelectableCard
                    key={entry.windowId}
                    label={`${entry.sessionName} › ${entry.windowName}`}
                    isSelected={i === clampedIdx}
                    onChange={() => select(entry)}
                    padding={2}
                    height="100%"
                  >
                    <VStack gap={2} className="h-full min-h-0">
                      <HStack gap={2} vAlign="center" className="min-w-0">
                        {i < 9 && <Kbd keys={String(i + 1)} />}
                        <Text maxLines={1} className="btm-mono min-w-0">
                          <Text color="secondary">{entry.sessionName}</Text> <Text>{entry.windowName}</Text>
                        </Text>
                      </HStack>
                      <VStack
                        data-window-thumbnail
                        data-recent-window={entry.windowId}
                        className="relative min-h-0 flex-1 overflow-hidden"
                      >
                        <WindowThumbnail
                          window={entry.window}
                          visible={shown}
                          isMounted={mirrorsReady}
                          c={c}
                          activePaneId={entry.window.panes[entry.window.active_pane]?.id ?? null}
                          activeIndicator="dim"
                          animations={animations}
                        />
                      </VStack>
                    </VStack>
                  </SelectableCard>
                ))}
              </Grid>
            )}
          </LayoutContent>
        }
        footer={
          <LayoutFooter padding={2}>
            <HStack gap={4} wrap="wrap">
              {HINTS.map(([keys, label]) => (
                <KeyHint key={label} keys={keys} label={label} onPress={pressHint} />
              ))}
            </HStack>
          </LayoutFooter>
        }
      />
    </div>
  );
}

const HINTS: [string[], string][] = [
  [['up', 'down', 'left', 'right'], 'navigate'],
  [['1', '9'], 'jump to window'],
  [['enter'], 'switch'],
  [['esc'], 'close'],
];
