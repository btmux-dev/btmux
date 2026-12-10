import { flushSync } from 'react-dom';
import type { SessionState } from '../state/types';
import { getSessionMruOrder } from '../state/sessionMru';

/** The Agents view's pages, in nav order; Tasks is the default. Needs you is the Tasks page, filtered. */
export const AGENTS_TABS = ['needs-you', 'epics', 'tasks', 'workspaces', 'live', 'usage'] as const;
export type AgentsTab = (typeof AGENTS_TABS)[number];

export interface AgentsRoute {
  tab: AgentsTab;
  /** The task `/agents/tasks/:id` or `/agents/needs-you/:id` selects. */
  taskId: number | null;
  /** The workspace `/agents/workspaces/:id` selects. */
  workspaceId?: number | null;
  /** The epic `/agents/epics/:id` selects. */
  epicId?: number | null;
}

export const AGENTS_PATH = '/agents';

export const isAgentsPath = (pathname: string) => pathname === AGENTS_PATH || pathname.startsWith(`${AGENTS_PATH}/`);

/** The tab and task, epic, or workspace an Agents path shows; null for other paths and unknown ones. */
export function parseAgentsPath(pathname: string): AgentsRoute | null {
  const match = /^\/agents\/(needs-you|epics|tasks|workspaces|live|usage)(?:\/(\d+))?\/?$/.exec(pathname);
  if (!match) return null;
  const tab = match[1] as AgentsTab;
  const id = match[2] !== undefined ? Number(match[2]) : null;
  if (id !== null && (tab === 'live' || tab === 'usage')) return null;
  return {
    tab,
    taskId: tab === 'tasks' || tab === 'needs-you' ? id : null,
    workspaceId: tab === 'workspaces' ? id : null,
    epicId: tab === 'epics' ? id : null,
  };
}

export const agentsTabPath = (tab: AgentsTab) => `${AGENTS_PATH}/${tab}`;
export const taskPath = (id: number) => `${AGENTS_PATH}/tasks/${id}`;
export const needsYouPath = (id: number) => `${AGENTS_PATH}/needs-you/${id}`;
export const workspacePath = (id: number) => `${AGENTS_PATH}/workspaces/${id}`;
export const epicPath = (id: number) => `${AGENTS_PATH}/epics/${id}`;

// The tab `/agents` opens, per browser.
const TAB_KEY = 'btmux-agents-tab';
// The Agents path this browser tab showed last, so returning restores the task too.
const LAST_KEY = 'btmux-last-agents';

/** Each page's nav title, also its header's. */
export const AGENTS_PAGE_TITLES: Record<AgentsTab, string> = {
  'needs-you': 'Needs you',
  epics: 'Epics',
  tasks: 'Tasks',
  workspaces: 'Workspaces',
  live: 'Live panes',
  usage: 'Usage',
};

// The path each page showed last in this browser tab, so going back restores its task, epic, or workspace.
const lastPagePaths = new Map<AgentsTab, string>();

/** Where a page's nav item goes: the path it showed last; Needs you always opens its list, which changes. */
export const agentsPagePath = (tab: AgentsTab) => (tab !== 'needs-you' && lastPagePaths.get(tab)) || agentsTabPath(tab);

export function rememberAgentsRoute(pathname: string, route: AgentsRoute) {
  lastPagePaths.set(route.tab, pathname);
  try {
    localStorage.setItem(TAB_KEY, route.tab);
    sessionStorage.setItem(LAST_KEY, pathname);
  } catch {
    // Storage may be unavailable; the view still works.
  }
}

/** Whether the page lists tasks: Tasks, and Needs you, its filtered copy. */
export const isTasksTab = (tab: AgentsTab | undefined) => tab === 'tasks' || tab === 'needs-you';

/** Where `/agents` goes: this tab's last Agents path, else the last tab. */
export function lastAgentsPath(): string {
  try {
    const last = sessionStorage.getItem(LAST_KEY);
    if (last && parseAgentsPath(last)) return last;
    const tab = localStorage.getItem(TAB_KEY);
    if (tab && (AGENTS_TABS as readonly string[]).includes(tab)) return agentsTabPath(tab as AgentsTab);
  } catch {
    // Fall through to the default tab.
  }
  return agentsTabPath('tasks');
}

export function sessionPath(session: SessionState): string {
  const win = session.windows[session.active_window];
  const base = `/s/${encodeURIComponent(session.name)}`;
  return win ? `${base}/w/${encodeURIComponent(win.name)}` : base;
}

/** This tab's last session, else the previous one, else the most recently used. */
export function lastSession(sessions: SessionState[]): SessionState | undefined {
  const byName = (name: string | null) => sessions.find((s) => s.name === name);
  return (
    byName(sessionStorage.getItem('btmux-last-session')) ??
    byName(sessionStorage.getItem('btmux-prev-session')) ??
    getSessionMruOrder()
      .map((id) => sessions.find((s) => s.id === id))
      .find((s) => s != null) ??
    sessions[0]
  );
}

/** The Panes route this tab showed last: its last session's active window. */
export function panesPath(sessions: SessionState[]): string {
  const session = lastSession(sessions);
  return session ? sessionPath(session) : '/';
}

/**
 * Leaves the Agents view for the last Panes route, rendered before this returns, so an
 * action that follows finds its panes shown. Does nothing in the Panes view.
 */
export function showPanes(navigate: ((path: string) => void) | null, sessions: SessionState[]) {
  if (!navigate || !isAgentsPath(window.location.pathname)) return;
  flushSync(() => navigate(panesPath(sessions)));
}
