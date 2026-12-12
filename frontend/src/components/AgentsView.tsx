import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import {
  Layout,
  LayoutContent,
  LayoutFooter,
  LayoutHeader,
  LayoutPanel,
  HStack,
  VStack,
} from '@astryxdesign/core/Layout';
import { Card } from '@astryxdesign/core/Card';
import { Heading } from '@astryxdesign/core/Heading';
import { List, ListItem } from '@astryxdesign/core/List';
import { Button } from '@astryxdesign/core/Button';
import { useMediaQuery } from '@astryxdesign/core/hooks';
import { SelectableCard } from '@astryxdesign/core/SelectableCard';
import { Text } from '@astryxdesign/core/Text';
import { Kbd } from '@astryxdesign/core/Kbd';
import { EmptyState } from '@astryxdesign/core/EmptyState';
import { Icon } from '@astryxdesign/core/Icon';
import { IconButton } from '@astryxdesign/core/IconButton';
import { ToggleButton } from '@astryxdesign/core/ToggleButton';
import { StatusDot } from '@astryxdesign/core/StatusDot';
import { Selector, SelectorOption, type SelectorOptionData } from '@astryxdesign/core/Selector';
import { Bot, Eye, EyeOff, Menu, MessagesSquare, Plus, RotateCcw, X } from 'lucide-react';
import { forgeKey, useStore } from '../state/store';
import { ClientMessage } from '../protocol/messages';
import type { AgentStatus, PaneGit } from '../state/types';
import { AgentStatusBadge } from './PaneTitleBar';
import { AGENTS } from './AgentIcon';
import { ForgeBadge } from './ForgeBadge';
import { AGENT_DOT_VARIANT, AGENT_GROUP_LABELS, formatSince, groupAgents, summarizeAgents } from '../lib/agentGroups';
import { formatCost, formatTokens, recentUsage } from '../lib/agentUsage';
import { MirrorPane } from './MirrorPane';
import { KeyHint } from './KeyHint';
import { usePressHint } from '../hooks/usePressHint';
import { chromePalette } from '../lib/chrome-colors';
import { AgentUsageView } from './AgentUsageView';
import {
  TasksFilter,
  TasksLayoutSwitch,
  TasksView,
  useTasksLayout,
  type TasksKeys,
  type TasksLayout,
} from './tasks/TasksView';
import { WorkspacesView, type WorkspacesKeys } from './tasks/WorkspacesView';
import { EpicsView } from './tasks/EpicsView';
import { PageKeysContext, usePageKeys, type PageKeysHost, type ShownPageKeys } from '../hooks/usePageKeys';
import type { PageHint, PageKeyTable } from '../lib/agentKeys';
import { layerTakesEscape } from '../lib/layerEscape';
import { AgentBroadcastDialog, type BroadcastTarget } from './AgentBroadcastDialog';
import { NewDialog } from './tasks/NewDialog';
import { NEW_LABELS, type NewKind, type NewRequest } from '../lib/newItem';
import { cycleTabs, enterTabPanel, TABLIST } from '../lib/tabKeys';
import { NARROW_QUERY, PHONE_QUERY } from '../lib/touch';
import { ReconnectingIndicator } from './ConnectionBanner';
import { ChatContext } from './ChatContext';
import {
  AGENTS_PAGE_TITLES,
  agentsPagePath,
  AGENTS_TABS,
  agentsTabPath,
  epicPath,
  isTasksTab,
  needsYouPath,
  taskPath,
  workspacePath,
  type AgentsRoute,
  type AgentsTab,
} from '../lib/views';

interface Props {
  /** What the URL shows; null while the Panes view is shown, which keeps this mounted but hidden. */
  route: AgentsRoute | null;
  send: (msg: ClientMessage) => void;
  request: (msg: ClientMessage) => Promise<string | null>;
}

/** Keys a focused tab handles itself; the rest still reach the grid. */
const TAB_KEYS = new Set(['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'Enter', ' ']);

interface AgentPaneEntry {
  sessionId: string;
  sessionName: string;
  windowName: string;
  windowIndex: number;
  paneId: string;
  paneIndex: number;
  paneTitle: string | null;
  agentStatus: AgentStatus;
  agentId: number | null;
  /** Unix seconds. */
  since: number | null;
  git: PaneGit | null;
  /** The pane runs its agent as a chat. */
  chat: boolean;
  chatId: string | null;
}

function buildEntries(
  allSessions: ReturnType<typeof useStore.getState>['allSessions'],
  activePaneIds: Set<string>,
): AgentPaneEntry[] {
  const entries: AgentPaneEntry[] = [];
  for (const session of allSessions) {
    session.windows.forEach((win, windowIndex) => {
      win.panes.forEach((pane, paneIndex) => {
        if (!activePaneIds.has(pane.id)) return;
        entries.push({
          sessionId: session.id,
          sessionName: session.name,
          windowName: win.name,
          windowIndex,
          paneId: pane.id,
          paneIndex,
          paneTitle: pane.title,
          agentStatus: pane.agent_status,
          agentId: pane.agent_id,
          since: pane.agent_since,
          git: pane.git,
          chat: !!pane.chat,
          chatId: pane.chat?.id ?? null,
        });
      });
    });
  }
  return entries;
}

/**
 * Session names are identifiers, so they take the terminal font; their agents' states follow.
 * SelectorOption's inline layout never shrinks the label, so the row is our own: the name
 * ellipsizes first, down to half the row (its width sets that floor), then the summary.
 */
const sessionLabel = (option: SelectorOptionData) => (
  <SelectorOption
    label={
      <span className="flex w-full min-w-0 items-baseline gap-2" title={`${option.label} ${option.description}`}>
        <span className="w-1/2 shrink-[1000000] basis-[max-content]">
          <span className={`block truncate ${option.value === ALL_SESSIONS ? '' : 'btm-mono'}`}>{option.label}</span>
        </span>
        <Text type="supporting" color="secondary" maxLines={1} className="min-w-0">
          {option.description}
        </Text>
      </span>
    }
  />
);

const paneLabel = (entry: AgentPaneEntry) =>
  entry.paneTitle ||
  (entry.agentStatus.agent && (AGENTS.get(entry.agentStatus.agent)?.name ?? entry.agentStatus.agent)) ||
  `pane ${entry.paneIndex + 1}`;

/** What the agent says it is doing or waiting on. */
const paneDetail = (entry: AgentPaneEntry) => entry.agentStatus.message || entry.agentStatus.background;

// Agents whose live pane is shown, per browser. Pane ids are UUIDs, so stale ids never match.
const SHOWN_KEY = 'oodi-shown-agents';

function loadShown(): ReadonlySet<string> {
  try {
    const parsed = JSON.parse(localStorage.getItem(SHOWN_KEY) ?? '[]');
    return new Set(Array.isArray(parsed) ? parsed.filter((id) => typeof id === 'string') : []);
  } catch {
    return new Set();
  }
}

function saveShown(ids: ReadonlySet<string>) {
  try {
    localStorage.setItem(SHOWN_KEY, JSON.stringify([...ids]));
  } catch {
    // Storage may be unavailable; showing still works for this page.
  }
}

// The session whose agents are listed, per browser, by ID so renames keep it; none is all.
const SESSION_KEY = 'oodi-agent-session';
const ALL_SESSIONS = 'all';

function loadSessionFilter(): string | null {
  try {
    return localStorage.getItem(SESSION_KEY);
  } catch {
    return null;
  }
}

function saveSessionFilter(id: string | null) {
  try {
    if (id) localStorage.setItem(SESSION_KEY, id);
    else localStorage.removeItem(SESSION_KEY);
  } catch {
    // Storage may be unavailable; filtering still works for this page.
  }
}

/** Unix seconds, ticking while `active`. */
function useNow(active: boolean) {
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    if (!active) return;
    setNow(Date.now() / 1000);
    const timer = window.setInterval(() => setNow(Date.now() / 1000), 10_000);
    return () => clearInterval(timer);
  }, [active]);
  return now;
}

const SIDEBAR_WIDTH = 320;
// Per-tile card chrome around the terminal (padding, border, header and detail rows).
const CHROME_W = 24;
const CHROME_H = 84;
const FALLBACK_SIZE = { w: 640, h: 400 };
const MIN_SCALE = 0.1;
// How long a mirror may take to report its size before it gets the fallback.
const SIZE_WAIT_MS = 2000;

interface Size {
  w: number;
  h: number;
}

interface Packed {
  /** Entry indices per visual row. */
  lines: number[][];
  /** Terminal box size per entry index; `null` is not laid out yet. */
  sizes: (Size | null)[];
}

/**
 * Splits the sized tiles, in order, into the rows of least total height that fit
 * `width`; ties go to fewer, then fuller first, rows. Unlike greedy wrapping, that
 * height never shrinks as the scale grows, so `pack` can bisect it.
 */
function flow(naturals: (Size | null)[], scale: number, width: number, gap: number): Packed & { height: number } {
  const sizes = naturals.map((n) => n && { w: n.w * scale, h: n.h * scale });
  const order = sizes.flatMap((size, i) => (size ? [i] : []));
  const n = order.length;
  // best[k] lays out order[k..]: its height, row count, and where its second row starts.
  const best: { height: number; rows: number; next: number }[] = [];
  best[n] = { height: 0, rows: 0, next: n };
  for (let k = n - 1; k >= 0; k--) {
    const rows: { end: number; h: number }[] = [];
    let used = -gap;
    let rowH = 0;
    for (let j = k; j < n; j++) {
      const size = sizes[order[j]]!;
      used += gap + size.w + CHROME_W;
      // A tile wider than any row still gets one of its own.
      if (j > k && used > width) break;
      rowH = Math.max(rowH, size.h + CHROME_H);
      rows.push({ end: j + 1, h: rowH });
    }
    let pick: (typeof best)[number] | undefined;
    for (const { end, h } of rows.reverse()) {
      const height = h + (end < n ? gap + best[end].height : 0);
      const count = 1 + best[end].rows;
      if (!pick || height < pick.height - 0.01 || (height <= pick.height + 0.01 && count < pick.rows))
        pick = { height, rows: count, next: end };
    }
    best[k] = pick!;
  }
  const lines: number[][] = [];
  for (let k = 0; k < n; k = best[k].next) lines.push(order.slice(k, best[k].next));
  return { lines, sizes, height: best[0].height };
}

/** Largest shared scale (at most 1:1) at which all tiles fit without scrolling. */
function pack(naturals: (Size | null)[], width: number, height: number, gap: number): Packed {
  const widest = Math.max(1, ...naturals.map((n) => n?.w ?? 0));
  let lo = MIN_SCALE;
  let hi = Math.max(MIN_SCALE, Math.min(1, (width - CHROME_W) / widest));
  if (flow(naturals, hi, width, gap).height <= height) return flow(naturals, hi, width, gap);
  for (let i = 0; i < 20; i++) {
    const mid = (lo + hi) / 2;
    if (flow(naturals, mid, width, gap).height <= height) lo = mid;
    else hi = mid;
  }
  return flow(naturals, lo, width, gap);
}

/** Each tile's own wait for its mirror's size; a stuck mirror can't affect later tiles. */
function SizeDeadline({ paneId, onExpire }: { paneId: string; onExpire: (paneId: string) => void }) {
  useEffect(() => {
    const timer = window.setTimeout(() => onExpire(paneId), SIZE_WAIT_MS);
    return () => clearTimeout(timer);
  }, [paneId, onExpire]);
  return null;
}

/** The Agents view: tasks, every agent grouped by state with live mirrors of the ones chosen, and usage. */
export function AgentsView({ route, send, request }: Props) {
  const open = route !== null;
  // Hidden, it keeps showing the tab it showed last.
  const [lastRoute, setLastRoute] = useState<AgentsRoute>(route ?? { tab: 'tasks', taskId: null });
  if (
    route &&
    (route.tab !== lastRoute.tab ||
      route.taskId !== lastRoute.taskId ||
      (route.workspaceId ?? null) !== (lastRoute.workspaceId ?? null) ||
      (route.epicId ?? null) !== (lastRoute.epicId ?? null))
  )
    setLastRoute(route);
  const { tab: view, taskId } = route ?? lastRoute;
  const workspaceId = (route ?? lastRoute).workspaceId ?? null;
  const epicId = (route ?? lastRoute).epicId ?? null;
  const allSessions = useStore((s) => s.allSessions);
  const agentPanes = useStore((s) => s.agentPanes);
  const telemetry = useStore((s) => s.agentTelemetry);
  const chatContexts = useStore((s) => s.chatContexts);
  const forges = useStore((s) => s.forges);
  const config = useStore((s) => s.config);
  const navigate = useNavigate();
  const isNarrow = useMediaQuery(NARROW_QUERY);
  // The nav is a drawer here, and the view has no status bar to open it from.
  const navDrawer = useMediaQuery(PHONE_QUERY) || isNarrow;
  const now = useNow(open);
  const allEntries = useMemo(() => buildEntries(allSessions, agentPanes), [allSessions, agentPanes]);
  // A stored session that is gone lists all, without forgetting it.
  const [storedSession, setStoredSession] = useState(loadSessionFilter);
  const sessionFilter = allSessions.some((s) => s.id === storedSession) ? storedSession : null;
  const setSessionFilter = (id: string | null) => {
    setStoredSession(id);
    saveSessionFilter(id);
  };
  // All → each session → all.
  const cycleSession = () => {
    const next = allSessions[allSessions.findIndex((s) => s.id === sessionFilter) + 1];
    setSessionFilter(next?.id ?? null);
    // The focused row or button may leave the list, which would drop focus out of the view.
    dialogRef.current?.focus();
  };
  const sessionOptions = useMemo(() => {
    const summary = (entries: AgentPaneEntry[]) => `(${summarizeAgents(entries.map((e) => e.agentStatus.state))})`;
    return [
      { value: ALL_SESSIONS, label: 'All sessions', description: summary(allEntries) },
      ...allSessions.map((session) => ({
        value: session.id,
        label: session.name,
        description: summary(allEntries.filter((entry) => entry.sessionId === session.id)),
      })),
    ];
  }, [allSessions, allEntries]);
  // Everything below lists, numbers, and acts on the filtered agents only.
  const entries = useMemo(
    () => (sessionFilter ? allEntries.filter((entry) => entry.sessionId === sessionFilter) : allEntries),
    [allEntries, sessionFilter],
  );
  const terminalBg = chromePalette(config?.theme ?? null).bodyBg;
  // The list, numbers, and selection go by urgency; tiles keep pane order, so they don't move.
  const groups = useMemo(
    () =>
      groupAgents(
        entries,
        (entry) => entry.agentStatus.state,
        (entry) => entry.since,
      ),
    [entries],
  );
  const ordered = useMemo(() => groups.flatMap(([, members]) => members), [groups]);

  // Live panes are opt-in; hidden agents stay in the sidebar without a mirror.
  const [shownIds, setShownState] = useState<ReadonlySet<string>>(loadShown);
  // Sets which panes of the listed sessions are shown; filtered-out sessions keep theirs.
  const setShown = (ids: Iterable<string>) => {
    const panesOf = (sessions: typeof allSessions) =>
      new Set(sessions.flatMap((s) => s.windows.flatMap((w) => w.panes.map((p) => p.id))));
    const panes = panesOf(allSessions);
    const listed = sessionFilter ? panesOf(allSessions.filter((s) => s.id === sessionFilter)) : panes;
    const kept = [...shownIds].filter((id) => !listed.has(id));
    const next = new Set([...kept, ...ids].filter((id) => panes.has(id)));
    setShownState(next);
    saveShown(next);
  };
  const shown = useMemo(() => entries.filter((entry) => shownIds.has(entry.paneId)), [entries, shownIds]);

  const [mirrorsReady, setMirrorsReady] = useState(false);
  const hasEverBeenReady = useRef(false);
  useEffect(() => {
    if (open && !hasEverBeenReady.current) {
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          setMirrorsReady(true);
          hasEverBeenReady.current = true;
        });
      });
    }
  }, [open]);

  // Tiles are each terminal's natural size times one shared scale, so fonts
  // match across tiles (a mirror can't change the PTY size).
  const [naturals, setNaturals] = useState<Record<string, Size>>({});
  const reportSize = useCallback((paneId: string, w: number, h: number) => {
    setNaturals((prev) => {
      const old = prev[paneId];
      return old && old.w === w && old.h === h ? prev : { ...prev, [paneId]: { w, h } };
    });
  }, []);
  // Tiles first appear together, once sized. An agent that starts later (or is
  // restored) joins once sized, so each change of the tile set is one layout change.
  const [timedOutPanes, setTimedOutPanes] = useState<ReadonlySet<string>>(new Set());
  const sizeTimedOut = useCallback((paneId: string) => setTimedOutPanes((prev) => new Set(prev).add(paneId)), []);
  const allSized = shown.every((entry) => naturals[entry.paneId] || timedOutPanes.has(entry.paneId));
  // Tiles shown together (Show all) join together, once all are sized.
  const [laidOut, setLaidOut] = useState<ReadonlySet<string>>(new Set());
  const placed = useMemo(
    () => new Set(shown.map((entry) => entry.paneId).filter((id) => allSized || laidOut.has(id))),
    [shown, allSized, laidOut],
  );
  useEffect(() => {
    if (allSized)
      setLaidOut((prev) => (prev.size === placed.size && [...placed].every((id) => prev.has(id)) ? prev : placed));
  }, [allSized, placed]);
  const [tilesShown, setTilesShown] = useState(false);
  useEffect(() => {
    if (open) {
      if (allSized) setTilesShown(true);
    } else {
      setTilesShown(false);
      setTimedOutPanes(new Set());
    }
  }, [open, allSized]);
  const [area, setArea] = useState<{ w: number; h: number; gap: number } | null>(null);
  const observerRef = useRef<ResizeObserver | null>(null);
  const areaRef = useCallback((el: HTMLElement | null) => {
    observerRef.current?.disconnect();
    observerRef.current = null;
    if (!el) return;
    const measure = () => {
      // gap-x-3, resolved to px.
      const gap = parseFloat(getComputedStyle(el).columnGap) || 0;
      // 1px slack: client sizes are rounded, and a row a fraction too wide wraps.
      if (el.clientWidth > 1 && el.clientHeight > 1) setArea({ w: el.clientWidth - 1, h: el.clientHeight - 1, gap });
    };
    measure();
    observerRef.current = new ResizeObserver(measure);
    observerRef.current.observe(el);
  }, []);
  // Indices in `packed` are into `shown`.
  const packed = useMemo(
    () =>
      area && area.w > 0 && area.h > 0
        ? pack(
            shown.map((entry) =>
              placed.has(entry.paneId)
                ? (naturals[entry.paneId] ?? (timedOutPanes.has(entry.paneId) ? FALLBACK_SIZE : null))
                : null,
            ),
            area.w,
            area.h,
            area.gap,
          )
        : null,
    [area, shown, placed, naturals, timedOutPanes],
  );
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [broadcasting, setBroadcasting] = useState(false);
  const broadcastTargets = useMemo<BroadcastTarget[]>(
    () =>
      ordered.map((entry) => ({
        paneId: entry.paneId,
        agentId: entry.agentId,
        label: paneLabel(entry),
        place: `${entry.sessionName} › ${entry.windowName}`,
        status: entry.agentStatus,
      })),
    [ordered],
  );
  const dialogRef = useRef<HTMLDivElement>(null);
  // A synthetic Tab moves no focus, so hints must reach the view's handler.
  const focusDialog = useCallback(() => dialogRef.current?.focus(), []);
  // Whether the page's sections take Tab, which then starts from the focused section.
  const pageTakesTab = useRef(false);
  const beforePress = useCallback(() => {
    if (!pageTakesTab.current || !dialogRef.current?.contains(document.activeElement)) focusDialog();
  }, [focusDialog]);
  const pressHint = usePressHint(dialogRef, beforePress);
  const tasksKeys = useRef<TasksKeys>(null);
  // The header shows these on the Tasks and Needs you pages.
  const [tasksLayout, setTasksLayout] = useTasksLayout();
  const [taskFilter, setTaskFilter] = useState('');
  // The shown page's key table (`usePageKeys`), while it has one.
  const [pageKeys, setPageKeys] = useState<ShownPageKeys | null>(null);
  const workspacesKeys = useRef<WorkspacesKeys>(null);
  // The New dialog, while it's open; leaving the view closes it.
  const [creating, setCreating] = useState<NewRequest | null>(null);
  if (creating && !open) setCreating(null);
  const wasOpen = useRef(false);

  // Closing a modal over the view gives the keyboard back to it. The switcher
  // restores focus to <body> as it closes, so focus after it.
  const modalOpen = useStore((s) => !!s.overlay || s.switcherOpen || s.settingsOpen || s.fileBrowserOpen);
  const prevModalOpen = useRef(modalOpen);
  useEffect(() => {
    const closed = prevModalOpen.current && !modalOpen;
    prevModalOpen.current = modalOpen;
    if (!open || !closed) return;
    const refocus = () => {
      const view = dialogRef.current;
      if (view && !view.contains(document.activeElement)) view.focus();
    };
    refocus();
    const id = window.setTimeout(refocus, 0);
    return () => window.clearTimeout(id);
  }, [open, modalOpen]);

  useEffect(() => {
    if (open && !wasOpen.current) {
      // The keyboard moves here from the pane that had it.
      if (!dialogRef.current?.contains(document.activeElement)) dialogRef.current?.focus();
      const sessionName = sessionStorage.getItem('oodi-last-session');
      const session = sessionName ? allSessions.find((s) => s.name === sessionName) : null;
      const activeWindow = session?.windows[session.active_window];
      const activePaneId = activeWindow?.panes[activeWindow.active_pane]?.id;
      const active = entries.find((entry) => entry.paneId === activePaneId);
      setSelectedId((active ?? ordered[0])?.paneId ?? null);
    }
    wasOpen.current = open;
  }, [open, entries, ordered, allSessions]);

  // A page picked in the nav drawer takes the keyboard once the drawer has
  // closed and given focus back to the Menu button.
  const mobileNavOpen = useStore((s) => s.mobileNavOpen);
  const menuRef = useRef<HTMLButtonElement>(null);
  const drawerFrom = useRef<string | null>(null);
  useEffect(() => {
    if (mobileNavOpen) {
      drawerFrom.current = window.location.pathname;
      return;
    }
    const from = drawerFrom.current;
    drawerFrom.current = null;
    if (!open || from === null || from === window.location.pathname) return;
    let frames = 0;
    let id = 0;
    const stop = () => {
      cancelAnimationFrame(id);
      window.removeEventListener('keydown', stop, true);
    };
    const refocus = () => {
      const active = document.activeElement;
      if (!active || active === document.body || active === menuRef.current) dialogRef.current?.focus();
      id = ++frames < 60 ? requestAnimationFrame(refocus) : 0;
      if (!id) stop();
    };
    window.addEventListener('keydown', stop, true);
    refocus();
    return stop;
  }, [mobileNavOpen, open]);

  // A page picked in the side nav takes the keyboard, as the tabs it replaced did.
  useEffect(() => {
    if (open && document.activeElement?.closest('.btm-side-nav')) dialogRef.current?.focus();
  }, [open, view, taskId, epicId, workspaceId]);

  // Selection is by pane, over all agents; a gone agent falls back to the most urgent.
  const selectedIdx = Math.max(
    0,
    ordered.findIndex((entry) => entry.paneId === selectedId),
  );
  const selected = ordered[selectedIdx];

  // Keeps the selection in view, and focus on its row when a row has focus, so Enter opens it.
  // By id: updates rebuild entries, and must not scroll the list back.
  const selectedPane = selected?.paneId;
  useEffect(() => {
    if (!open || !selectedPane) return;
    const row = dialogRef.current?.querySelector<HTMLElement>(`[data-agent-row="${selectedPane}"]`);
    if (!row) return;
    row.scrollIntoView({ block: 'nearest' });
    const focused = document.activeElement?.closest('[data-agent-row]');
    if (focused && focused !== row) row.querySelector<HTMLElement>('button:not([aria-pressed])')?.focus();
  }, [open, selectedPane]);

  const select = (entry: AgentPaneEntry | undefined) => {
    if (!entry) return;
    send({ type: 'switch_window', session_id: entry.sessionId, index: entry.windowIndex });
    send({ type: 'select_pane', session_id: entry.sessionId, pane_id: entry.paneId });
    const session = allSessions.find((item) => item.id === entry.sessionId);
    navigate(`/s/${encodeURIComponent(session?.name ?? entry.sessionName)}/w/${encodeURIComponent(entry.windowName)}`);
  };

  // Any pane, such as a task's, whether or not an agent runs in it.
  const goToPane = (paneId: string) => {
    for (const session of allSessions) {
      const windowIndex = session.windows.findIndex((w) => w.panes.some((p) => p.id === paneId));
      if (windowIndex < 0) continue;
      const window = session.windows[windowIndex];
      send({ type: 'switch_window', session_id: session.id, index: windowIndex });
      send({ type: 'select_pane', session_id: session.id, pane_id: paneId });
      navigate(`/s/${encodeURIComponent(session.name)}/w/${encodeURIComponent(window.name)}`);
      return;
    }
    useStore.getState().showToast('That pane is gone', 'error');
  };

  const reset = (entry: AgentPaneEntry | undefined) => {
    if (entry) send({ type: 'reset_agent', pane_id: entry.paneId });
  };

  // The running agent an entry names, as it is now.
  const running = (entry: AgentPaneEntry | undefined) =>
    entry && entry.agentId != null
      ? allEntries.find((e) => e.paneId === entry.paneId && e.agentId === entry.agentId)
      : undefined;

  const closeBroadcast = () => {
    setBroadcasting(false);
    requestAnimationFrame(() => dialogRef.current?.focus());
  };

  const toggleShown = (entry: AgentPaneEntry) => {
    const next = new Set(shownIds);
    if (!next.delete(entry.paneId)) next.add(entry.paneId);
    setShown(next);
  };

  // Shows only this agent; again, shows them all.
  const toggleOnly = (entry: AgentPaneEntry) => {
    const alone = shown.length === 1 && shown[0].paneId === entry.paneId;
    setShown(alone ? entries.map((other) => other.paneId) : [entry.paneId]);
  };

  const changeView = (value: AgentsTab) => {
    navigate(agentsPagePath(value));
    // A nav item keeping focus would take the view's keys.
    dialogRef.current?.focus();
  };
  // Selecting a task is a step in history; moving through the list with keys replaces it.
  // Needs you keeps its own paths, so its nav item stays selected.
  const selectTask = useCallback(
    (id: number | null, replace = false) => {
      if (id === taskId) return;
      const needs = view === 'needs-you';
      const path = id === null ? agentsTabPath(needs ? 'needs-you' : 'tasks') : needs ? needsYouPath(id) : taskPath(id);
      navigate(path, { replace });
    },
    [taskId, view, navigate],
  );
  const selectEpic = useCallback(
    (id: number | null, replace = false) => {
      if (id !== epicId) navigate(id === null ? agentsTabPath('epics') : epicPath(id), { replace });
    },
    [epicId, navigate],
  );

  const selectWorkspace = useCallback(
    (id: number | null, replace = false) => {
      if (id !== workspaceId) navigate(id === null ? agentsTabPath('workspaces') : workspacePath(id), { replace });
    },
    [workspaceId, navigate],
  );

  const changeTasksLayout = (layout: TasksLayout) => {
    setTasksLayout(layout);
    // The timeline shows all tasks until one is chosen.
    if (layout === 'timeline') selectTask(null);
  };
  const create = useCallback(
    (request: NewRequest) => {
      // Focus the view first, so closing the dialog gives the keyboard back to it.
      focusDialog();
      setCreating(request);
    },
    [focusDialog],
  );
  // The new-* actions and the nav's "+", once the view shows.
  const newRequested = useStore((s) => s.newRequested);
  useEffect(() => {
    if (!newRequested || !open) return;
    useStore.getState().setNewRequested(null);
    create(newRequested);
  }, [newRequested, open, create]);
  // A task created where tasks aren't listed shows on the Tasks page.
  const taskCreated = useCallback(() => {
    if (!isTasksTab(view) && view !== 'epics') navigate(agentsTabPath('tasks'));
  }, [view, navigate]);

  const liveCtx: LiveCtx = { open, entries, selected };
  const someSelected = (ctx: LiveCtx) => ctx.entries.length > 0 && !!ctx.selected;
  /** Enter and Space: a focused control activates itself, and Space on a focused row shows or hides it. */
  const press = (space: boolean) => (ctx: LiveCtx, e: React.KeyboardEvent<HTMLElement> | null) => {
    const target = e?.target as Element | undefined;
    // The row's button would go to the pane.
    const row = space && target && !target.closest('[aria-pressed]') && target.closest('[data-agent-row]');
    const rowEntry = row && ordered.find((entry) => entry.paneId === row.getAttribute('data-agent-row'));
    if (rowEntry) return toggleShown(rowEntry);
    if (target?.closest('button, a[href], input')) return false;
    if (space) toggleShown(ctx.selected!);
    else select(ctx.selected);
  };
  const step = (by: number) => () => {
    const next = ordered[selectedIdx + by];
    if (next) setSelectedId(next.paneId);
  };
  // Left and right move between tiles; from a hidden agent, to the first or last.
  const tile = (right: boolean) => (ctx: LiveCtx) => {
    const pos = shown.indexOf(ctx.selected!);
    const next = pos < 0 ? shown[right ? 0 : shown.length - 1] : shown[pos + (right ? 1 : -1)];
    if (next) setSelectedId(next.paneId);
  };
  const liveTable: PageKeyTable<LiveCtx> = [
    { action: 'agent-previous', keys: ['up', 'k'], label: 'list', hidden: true, when: someSelected, run: step(-1) },
    {
      action: 'agent-next',
      keys: ['down', 'j'],
      hintKeys: ['up', 'down'],
      label: 'list',
      when: someSelected,
      run: step(1),
    },
    {
      action: 'agent-tile-left',
      keys: ['left', 'h'],
      label: 'tiles',
      hidden: true,
      when: someSelected,
      run: tile(false),
    },
    {
      action: 'agent-tile-right',
      keys: ['right', 'l'],
      hintKeys: ['left', 'right'],
      label: 'tiles',
      when: someSelected,
      run: tile(true),
    },
    {
      action: 'agent-number',
      keys: ['1', '2', '3', '4', '5', '6', '7', '8', '9'],
      hintKeys: ['1', '9'],
      label: 'select agent',
      when: someSelected,
      run: (_ctx, e) => {
        const entry = ordered[Number(e?.key) - 1];
        if (!entry) return false;
        setSelectedId(entry.paneId);
      },
    },
    { action: 'agent-go-to-pane', keys: ['enter'], label: 'go to pane', when: someSelected, run: press(false) },
    { action: 'agent-show', keys: ['space'], label: 'show/hide', when: someSelected, run: press(true) },
    { action: 'agent-only', keys: ['o'], label: 'only', when: someSelected, run: (ctx) => toggleOnly(ctx.selected!) },
    {
      action: 'agent-next-session',
      keys: ['s'],
      label: 'next session',
      when: () => allEntries.length > 0,
      run: cycleSession,
    },
    {
      action: 'agent-broadcast',
      keys: ['b'],
      label: 'broadcast prompt',
      when: someSelected,
      run: () => setBroadcasting(true),
    },
    {
      action: 'agent-reset',
      keys: ['r'],
      label: 'reset agent state',
      when: someSelected,
      run: (ctx) => reset(ctx.selected),
    },
    {
      action: 'agent-kill',
      keys: ['x'],
      label: 'kill agent session',
      // While its agent runs.
      when: (ctx) => ctx.open && someSelected(ctx) && !!running(ctx.selected),
      confirm: (ctx) => {
        const target = running(ctx.selected)!;
        return {
          title: 'Kill agent session?',
          description: `Sends Ctrl-C twice to ${target.sessionName} › ${target.windowName} › ${paneLabel(target)}, which exits Claude Code and Codex.`,
          actionLabel: 'Kill session',
          subject: `${target.paneId}:${target.agentId}`,
        };
      },
      // The server sends both Ctrl-Cs, only to this agent instance.
      run: (ctx) => {
        const target = running(ctx.selected)!;
        send({ type: 'kill_agent', pane_id: target.paneId, agent_id: target.agentId! });
      },
    },
  ];

  const pageHost = useMemo<PageKeysHost>(
    () => ({
      register: setPageKeys,
      cyclePage: (by) => {
        const index = AGENTS_TABS.indexOf(view);
        const next = AGENTS_TABS[(index + by + AGENTS_TABS.length) % AGENTS_TABS.length];
        // The page unmounts, which would drop focus out of the view.
        dialogRef.current?.focus();
        navigate(agentsPagePath(next));
      },
      focusView: () => dialogRef.current?.focus(),
    }),
    [view, navigate],
  );

  const liveKeys = usePageKeys(liveTable, liveCtx, {
    publish: open && view === 'live',
    host: pageHost,
    refocus: 'view',
  });

  const onKeyDown = (e: React.KeyboardEvent<HTMLElement>) => {
    if (layerTakesEscape(e)) return;
    // Keys from dialogs over the view are theirs, as are a task's terminal's and chat's, and an epic's editor's.
    if (
      !e.currentTarget.contains(e.target as Node) ||
      (e.target as Element).closest('[data-task-agent], [data-page-editor]')
    )
      return;
    const target = e.target as Element;
    // The session menu keeps its keys.
    if (target.closest('[role="combobox"], [role="listbox"]')) return;
    // From a page's own tab strip, Down still enters the panel.
    const inTabs = !!target.closest(TABLIST);
    // A page's table takes keys from the view and its panel, before Tab cycles pages: its sections take Tab.
    const inPage = target === e.currentTarget || !!target.closest('[data-tab-panel]');
    if (view !== 'live' && pageKeys && inPage && !inTabs && pageKeys.keyDown(e)) return;
    if (cycleTabs(e, AGENTS_TABS, view, changeView)) return;
    if (view !== 'live') {
      if (isTasksTab(view) && !inTabs && tasksKeys.current?.keyDown(e)) return;
      if (view === 'workspaces' && !inTabs && workspacesKeys.current?.keyDown(e)) return;
      enterTabPanel(e);
      return;
    }
    if (TAB_KEYS.has(e.key) && (e.target as Element).closest(TABLIST)) return;
    liveKeys.keyDown(e);
  };

  const allShown = shown.length === entries.length;
  const number = (entry: AgentPaneEntry) => ordered.indexOf(entry);
  const usage = (entry: AgentPaneEntry) => {
    const pane = telemetry[entry.paneId];
    if (!pane) return null;
    const totals = recentUsage(pane, now);
    const tokens = totals.input_tokens + totals.output_tokens;
    const parts = [
      totals.cost_usd != null && formatCost(totals.cost_usd, 2),
      tokens > 0 && `${formatTokens(tokens)} tokens`,
    ];
    return parts.filter(Boolean).join(' · ') || null;
  };
  const chatContext = (entry: AgentPaneEntry) => {
    const pane = chatContexts[entry.paneId];
    return pane && pane.chat_id === entry.chatId ? pane.context : null;
  };
  const forgeStatus = (entry: AgentPaneEntry) =>
    entry.git?.branch ? forges.get(forgeKey(entry.git.repo_id, entry.git.branch)) : undefined;
  const since = (entry: AgentPaneEntry) => (entry.since == null ? null : formatSince(entry.since, now));

  const sidebar = (
    <VStack gap={3}>
      {/* A click outside the trigger's button (the chevron; anywhere in WebKit) leaves focus on the dialog. */}
      <VStack
        onClick={(e) => {
          if (e.currentTarget.contains(e.target as Node))
            e.currentTarget.querySelector<HTMLElement>('[role="combobox"]')?.focus();
        }}
      >
        <Selector
          label="Session"
          isLabelHidden
          size="sm"
          variant="secondary"
          width="100%"
          options={sessionOptions}
          renderOption={sessionLabel}
          renderValue={sessionLabel}
          value={sessionFilter ?? ALL_SESSIONS}
          onChange={(value) => {
            setSessionFilter(value === ALL_SESSIONS ? null : value);
            // After the selector returns focus to its trigger, which would take the grid's keys.
            requestAnimationFrame(() => dialogRef.current?.focus());
          }}
        />
      </VStack>
      <HStack gap={2} vAlign="center" hAlign="between">
        <Text type="supporting" hasTabularNumbers>
          {shown.length ? `${shown.length} of ${entries.length} shown` : `${entries.length} agents`}
        </Text>
        {entries.length > 0 && (
          <Button
            label={allShown ? 'Hide all' : 'Show all'}
            variant="ghost"
            size="sm"
            onClick={() => {
              setShown(allShown ? [] : entries.map((entry) => entry.paneId));
              dialogRef.current?.focus();
            }}
          />
        )}
      </HStack>
      {entries.length === 0 && (
        <Text type="supporting" color="secondary">
          No agents in this session. Press s for the next one.
        </Text>
      )}
      {groups.map(([group, members]) => (
        <List
          key={group}
          density="compact"
          data-agent-group={group}
          header={
            <HStack gap={2} vAlign="center">
              <StatusDot
                variant={AGENT_DOT_VARIANT[group]}
                label={AGENT_GROUP_LABELS[group]}
                className="btm-agent-dot"
                data-agent-state={group}
              />
              <Text type="label">{AGENT_GROUP_LABELS[group]}</Text>
              <Text type="supporting" color="secondary" hasTabularNumbers>
                {members.length}
              </Text>
            </HStack>
          }
        >
          {members.map((entry) => {
            const isShown = shownIds.has(entry.paneId);
            const i = number(entry);
            const agent = entry.agentStatus.agent ? AGENTS.get(entry.agentStatus.agent) : undefined;
            const detail = paneDetail(entry);
            const branch = entry.git?.branch;
            const time = since(entry);
            return (
              <ListItem
                key={entry.paneId}
                data-agent-row={entry.paneId}
                data-agent-action="agent-go-to-pane"
                data-shown={isShown || undefined}
                isSelected={entry === selected}
                align="start"
                startContent={
                  <Icon
                    icon={agent?.logo ?? Bot}
                    size="sm"
                    color="primary"
                    label={agent?.name ?? entry.agentStatus.agent ?? 'Agent'}
                  />
                }
                label={<Text maxLines={1}>{paneLabel(entry)}</Text>}
                description={
                  <VStack gap={0.5}>
                    {detail && (
                      <Text type="supporting" maxLines={2}>
                        {detail}
                      </Text>
                    )}
                    <Text type="supporting" color="secondary" maxLines={1} className="btm-mono">
                      {entry.sessionName} › {entry.windowName}
                      {branch && ` · ${branch}`}
                    </Text>
                  </VStack>
                }
                endContent={
                  <HStack gap={1} vAlign="center">
                    {time && (
                      <Text
                        type="supporting"
                        color="secondary"
                        hasTabularNumbers
                        aria-label={`${AGENT_GROUP_LABELS[group]} for ${time}`}
                      >
                        {time}
                      </Text>
                    )}
                    {i < 9 && <Kbd keys={String(i + 1)} />}
                    <ToggleButton
                      label={isShown ? 'Hide live pane' : 'Show live pane'}
                      tooltip={isShown ? 'Hide live pane (space)' : 'Show live pane (space)'}
                      icon={<EyeOff />}
                      pressedIcon={<Eye />}
                      isIconOnly
                      size="sm"
                      isPressed={isShown}
                      data-agent-eye
                      data-agent-action="agent-show"
                      onPressedChange={(_, e) => {
                        e.stopPropagation();
                        setSelectedId(entry.paneId);
                        toggleShown(entry);
                        // A focused button would take Enter from the grid.
                        dialogRef.current?.focus();
                      }}
                    />
                  </HStack>
                }
                onClick={() => select(entry)}
              />
            );
          })}
        </List>
      ))}
    </VStack>
  );

  const tiles = (
    // Rows are `packed.lines`, ended by breaks rather than wrapped by width; safe
    // alignment keeps an overflowing first row or column reachable by scrolling.
    <HStack
      ref={areaRef}
      data-agent-tiles
      wrap="wrap"
      vAlign="center"
      isScrollable
      // Tailwind emits plain centering before the safe kind, which browsers without `safe` drop.
      className={`h-full min-h-0 min-w-0 flex-1 content-center content-center-safe justify-center justify-center-safe gap-x-3 ${tilesShown || allSized ? '' : 'opacity-0'}`}
    >
      {shown.length === 0 &&
        (entries.length ? (
          <EmptyState
            icon={<Icon icon={Eye} size="lg" color="secondary" />}
            title="No live panes shown"
            description="Use an agent's eye button, or select it and press Space, to watch it here."
          />
        ) : (
          <EmptyState
            icon={<Icon icon={Bot} size="lg" color="secondary" />}
            title="No agents in this session"
            description="Choose another session, or All sessions, in the session menu."
          />
        ))}
      {packed &&
        shown.flatMap((entry, i) => {
          const n = number(entry);
          const size = packed.sizes[i];
          const detail = paneDetail(entry);
          const status = forgeStatus(entry);
          const spent = usage(entry);
          const context = chatContext(entry);
          const time = since(entry);
          // The row gap, as a line of its own (gap-x-3's height).
          const rowBreak = packed.lines.some((line, row) => row > 0 && line[0] === i) && (
            <VStack key={`break-${entry.paneId}`} aria-hidden className="h-3 basis-full" />
          );
          return [
            rowBreak,
            // An unsized tile keeps its mirror mounted, which reports the size.
            <VStack
              key={entry.paneId}
              data-agent-tile={entry.paneId}
              width={size ? size.w + CHROME_W : FALLBACK_SIZE.w}
              height={size ? size.h + CHROME_H : FALLBACK_SIZE.h}
              className={size ? undefined : 'pointer-events-none absolute opacity-0'}
            >
              <SelectableCard
                label={`${entry.sessionName} › ${entry.windowName} › ${paneLabel(entry)}`}
                isSelected={entry === selected}
                onChange={() => select(entry)}
                padding={2}
                height="100%"
              >
                <VStack gap={2} className="h-full min-h-0">
                  <HStack gap={2} vAlign="center" className="min-w-0">
                    {n < 9 && <Kbd keys={String(n + 1)} />}
                    <Text maxLines={1} className="min-w-0 flex-1">
                      <Text color="secondary" className="btm-mono">
                        {entry.sessionName}
                      </Text>{' '}
                      <Text className="btm-mono">{entry.windowName}</Text>{' '}
                      <Text color="secondary">{paneLabel(entry)}</Text>
                    </Text>
                    <HStack gap={1} vAlign="center" className="shrink-0">
                      <AgentStatusBadge status={entry.agentStatus} />
                      {time && (
                        <Text type="supporting" color="secondary" hasTabularNumbers>
                          {time}
                        </Text>
                      )}
                      {entry.chat && (
                        <IconButton
                          label="Open chat"
                          tooltip="Open chat"
                          icon={<MessagesSquare />}
                          variant="ghost"
                          size="sm"
                          onClick={(e) => {
                            e.preventDefault();
                            e.stopPropagation();
                            useStore.getState().hideEditorSurfaces(entry.paneId);
                            useStore.getState().toggleChat(entry.paneId, true);
                            select(entry);
                          }}
                        />
                      )}
                      <IconButton
                        label="Reset agent state"
                        tooltip="Reset agent state (r)"
                        data-agent-action="agent-reset"
                        icon={<RotateCcw />}
                        variant="ghost"
                        size="sm"
                        onClick={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          reset(entry);
                          // A focused button would keep Tab inside the panel.
                          dialogRef.current?.focus();
                        }}
                      />
                      <IconButton
                        label="Hide live pane"
                        tooltip="Hide live pane (space)"
                        icon={<EyeOff />}
                        data-agent-action="agent-show"
                        variant="ghost"
                        size="sm"
                        onClick={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          toggleShown(entry);
                          dialogRef.current?.focus();
                        }}
                      />
                      <IconButton
                        label="Kill agent session"
                        tooltip="Kill agent session (x)"
                        data-agent-action="agent-kill"
                        icon={<X />}
                        variant="ghost"
                        size="sm"
                        onClick={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          liveKeys.run('agent-kill', { selected: entry });
                        }}
                      />
                    </HStack>
                  </HStack>
                  <HStack gap={2} vAlign="center" className="h-6 min-w-0 shrink-0" data-agent-detail>
                    <Text type="supporting" color="secondary" maxLines={1} className="min-w-0 flex-1">
                      {detail}
                    </Text>
                    {status ? (
                      <ForgeBadge status={status} size="sm" />
                    ) : (
                      entry.git?.branch && (
                        <Text type="supporting" color="secondary" maxLines={1} className="btm-mono max-w-1/3 min-w-0">
                          {entry.git.branch}
                        </Text>
                      )
                    )}
                    {context && <ChatContext context={context} supporting className="shrink-0" />}
                    {spent && (
                      <Text
                        type="supporting"
                        color="secondary"
                        hasTabularNumbers
                        className="shrink-0"
                        aria-label={`Reported usage in the last 24 hours: ${spent}`}
                      >
                        {spent}
                      </Text>
                    )}
                  </HStack>
                  <VStack
                    data-agent-mirror
                    className="rounded-card-inset-2 relative min-h-0 flex-1 overflow-hidden"
                    style={{ background: terminalBg }}
                  >
                    {/* Only while shown: a hidden mirror can't report its size, and closing clears expiries. */}
                    {open && view === 'live' && !naturals[entry.paneId] && (
                      <SizeDeadline paneId={entry.paneId} onExpire={sizeTimedOut} />
                    )}
                    {mirrorsReady && (
                      <div className="absolute inset-2">
                        <MirrorPane
                          paneId={entry.paneId}
                          visible={open && view === 'live'}
                          onNaturalSize={(w, h) => reportSize(entry.paneId, w, h)}
                        />
                      </div>
                    )}
                  </VStack>
                </VStack>
              </SelectableCard>
            </VStack>,
          ];
        })}
    </HStack>
  );

  const hasSidebar = view === 'live' && allEntries.length > 0;
  const pageHints =
    view === 'live'
      ? liveKeys.hints
      : isTasksTab(view)
        ? TASK_HINTS
        : view === 'workspaces'
          ? WORKSPACE_HINTS
          : (pageKeys?.hints ?? []);
  // Tab goes to the next page unless the page's sections take it.
  pageTakesTab.current = pageHints.some((h) => h.keys.includes('tab'));
  const hints = pageTakesTab.current ? pageHints : [TAB_HINT, ...pageHints];

  return (
    <Card
      ref={dialogRef}
      tabIndex={-1}
      padding={0}
      // Hidden, it stays mounted, so its live panes and state are kept. Inset like a pane.
      className={`absolute inset-1 overflow-hidden outline-none ${open ? '' : 'hidden'}`}
      role="region"
      aria-label="Agents"
      // Set only while shown.
      data-agents-view={open ? view : undefined}
      onKeyDown={onKeyDown}
      onFocus={(e) => {
        // MirrorPane's Terminal.open() focuses its textarea; keep keys on the view.
        if ((e.target as Element).closest('[data-agent-mirror]')) dialogRef.current?.focus();
      }}
    >
      {liveKeys.confirm}
      <PageKeysContext.Provider value={pageHost}>
        <AgentBroadcastDialog
          isOpen={open && broadcasting}
          targets={broadcastTargets}
          scope={sessionFilter}
          onClose={closeBroadcast}
        />
        <Layout
          header={
            <LayoutHeader padding={3} hasDivider>
              <HStack gap={3} vAlign="center">
                {navDrawer && (
                  <IconButton
                    ref={menuRef}
                    label="Menu"
                    tooltip="Menu"
                    icon={<Menu />}
                    variant="ghost"
                    size="sm"
                    onClick={() => useStore.getState().setMobileNavOpen(true)}
                  />
                )}
                <Heading level={4} accessibilityLevel={2} className="shrink-0" data-agents-title>
                  {AGENTS_PAGE_TITLES[view]}
                </Heading>
                {navDrawer && <ReconnectingIndicator />}
                <HStack gap={2} vAlign="center" hAlign="end" className="min-w-0 flex-1">
                  {/* Narrow screens filter and switch the layout above the list. */}
                  {isTasksTab(view) && !isNarrow && (
                    <>
                      <div className="max-w-md min-w-0 flex-1">
                        <TasksFilter filter={taskFilter} onChange={setTaskFilter} />
                      </div>
                      <TasksLayoutSwitch
                        layout={tasksLayout}
                        onChange={(layout) => {
                          changeTasksLayout(layout);
                          // A focused control in the header would take the view's keys.
                          focusDialog();
                        }}
                      />
                    </>
                  )}
                  {isTasksTab(view) && <NewButton kind="task" iconOnly={isNarrow} onClick={create} />}
                  {view === 'epics' && <NewButton kind="epic" iconOnly={isNarrow} onClick={create} />}
                  {view === 'workspaces' && <NewButton kind="workspace" iconOnly={isNarrow} onClick={create} />}
                </HStack>
              </HStack>
            </LayoutHeader>
          }
          start={
            hasSidebar && !isNarrow ? (
              <LayoutPanel width={SIDEBAR_WIDTH} label="Agent list">
                <div className="pt-4 pl-4">{sidebar}</div>
              </LayoutPanel>
            ) : undefined
          }
          content={
            <LayoutContent padding={4}>
              <VStack
                id="agents-live"
                data-tab-panel
                role="region"
                aria-label="Live panes"
                gap={2}
                className={view === 'live' ? 'h-full min-h-0' : 'hidden'}
              >
                {allEntries.length === 0 ? (
                  <VStack hAlign="center" vAlign="center" className="h-full">
                    <EmptyState
                      icon={<Icon icon={Bot} size="lg" color="secondary" />}
                      title="No agents detected"
                      description="Start Claude Code, Codex, Gemini, Antigravity, Grok, or OpenCode in a pane."
                    />
                  </VStack>
                ) : (
                  <>
                    {/* Narrow screens stack the list above the tiles; without tiles, it takes the height. */}
                    {isNarrow && (
                      <VStack
                        className={shown.length ? 'max-h-1/3 shrink-0 overflow-auto' : 'min-h-0 flex-1 overflow-auto'}
                      >
                        {sidebar}
                      </VStack>
                    )}
                    {(shown.length > 0 || !isNarrow) && tiles}
                  </>
                )}
              </VStack>
              {view === 'epics' && open && (
                <VStack id="agents-epics" data-tab-panel role="region" aria-label="Epics" className="h-full">
                  <EpicsView
                    send={send}
                    request={request}
                    onGoToPane={goToPane}
                    selectedId={epicId}
                    onSelect={selectEpic}
                    onNew={create}
                  />
                </VStack>
              )}
              {isTasksTab(view) && open && (
                <VStack
                  id="agents-tasks"
                  data-tab-panel
                  role="region"
                  aria-label={AGENTS_PAGE_TITLES[view]}
                  className="h-full"
                >
                  <TasksView
                    send={send}
                    request={request}
                    onGoToPane={goToPane}
                    keys={tasksKeys}
                    selectedId={taskId}
                    onSelect={selectTask}
                    layout={tasksLayout}
                    onLayoutChange={changeTasksLayout}
                    onNew={create}
                    filter={taskFilter}
                    onFilterChange={setTaskFilter}
                    needsYou={view === 'needs-you'}
                  />
                </VStack>
              )}
              {view === 'workspaces' && open && (
                <VStack id="agents-workspaces" data-tab-panel role="region" aria-label="Workspaces" className="h-full">
                  <WorkspacesView
                    send={send}
                    request={request}
                    onGoToPane={goToPane}
                    keys={workspacesKeys}
                    selectedId={workspaceId}
                    onSelect={selectWorkspace}
                    onNew={create}
                  />
                </VStack>
              )}
              {view === 'usage' && open && (
                <VStack id="agents-usage" data-tab-panel role="region" aria-label="Usage" className="h-full">
                  <AgentUsageView />
                </VStack>
              )}
            </LayoutContent>
          }
          footer={
            <LayoutFooter
              hasDivider
              padding={2}
              // Clear the home indicator; none above the keyboard. Its inner element pads too.
              style={{ paddingBottom: 'var(--btm-safe-bottom, env(safe-area-inset-bottom, 0px))' }}
            >
              {/* Hints wrap in tight rows; with the nav a drawer (phones, narrow screens), one row scrolls, its scrollbar thin for mice. */}
              <HStack
                gap={4}
                wrap={navDrawer ? 'nowrap' : 'wrap'}
                className={navDrawer ? 'overflow-x-auto overscroll-x-contain [scrollbar-width:thin]' : 'gap-y-1'}
                data-agents-hints
              >
                {hints.map((h) => (
                  <KeyHint key={h.action} keys={h.keys} label={h.label} onPress={pressHint} />
                ))}
              </HStack>
            </LayoutFooter>
          }
        />
      </PageKeysContext.Provider>
      {/* After the page, whose controls come first in the document. */}
      <NewDialog
        opened={creating}
        onClose={() => setCreating(null)}
        request={request}
        onTaskCreated={taskCreated}
        onEpicCreated={(id) => navigate(epicPath(id))}
        onWorkspaceCreated={(id) => navigate(workspacePath(id))}
      />
    </Card>
  );
}

/** A page's primary New button, opening the New dialog on its kind; narrow screens show its icon. */
function NewButton({
  kind,
  iconOnly,
  onClick,
}: {
  kind: NewKind;
  iconOnly: boolean;
  onClick: (request: NewRequest) => void;
}) {
  const label = NEW_LABELS[kind];
  return iconOnly ? (
    <IconButton
      label={label}
      tooltip={label}
      icon={<Plus />}
      variant="primary"
      size="sm"
      onClick={() => onClick({ kind })}
    />
  ) : (
    <Button label={label} icon={<Plus />} variant="primary" size="sm" onClick={() => onClick({ kind })} />
  );
}

interface LiveCtx {
  open: boolean;
  entries: AgentPaneEntry[];
  selected: AgentPaneEntry | undefined;
}

const hint = (action: string, keys: string[], label: string): PageHint => ({ action, keys, label });

const TAB_HINT = hint('next-page', ['tab'], 'next page');

const TASK_HINTS = [hint('task-select', ['up', 'down'], 'select task')];

const WORKSPACE_HINTS = [hint('workspace-select', ['up', 'down'], 'select workspace')];
