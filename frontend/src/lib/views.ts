import { flushSync } from 'react-dom';
import type { SessionState } from '../state/types';
import { getSessionMruOrder } from '../state/sessionMru';

/** The Agents view's tabs, in order; Tasks is the default. */
export const AGENTS_TABS = ['tasks', 'workspaces', 'live', 'usage'] as const;
export type AgentsTab = (typeof AGENTS_TABS)[number];

export interface AgentsRoute {
  tab: AgentsTab;
  /** The task `/agents/tasks/:id` selects. */
  taskId: number | null;
  /** The workspace `/agents/workspaces/:id` selects. */
  workspaceId?: number | null;
  /** The epic `/agents/epics/:id` shows, in the Tasks tab. */
  epicId?: number | null;
}

export const AGENTS_PATH = '/agents';

export const isAgentsPath = (pathname: string) => pathname === AGENTS_PATH || pathname.startsWith(`${AGENTS_PATH}/`);

/** The tab and task, epic, or workspace an Agents path shows; null for other paths and unknown ones. */
export function parseAgentsPath(pathname: string): AgentsRoute | null {
  const epic = /^\/agents\/epics\/(\d+)\/?$/.exec(pathname);
  if (epic) return { tab: 'tasks', taskId: null, epicId: Number(epic[1]) };
  const match = /^\/agents\/(tasks|workspaces|live|usage)(?:\/(\d+))?\/?$/.exec(pathname);
  if (!match) return null;
  const tab = match[1] as AgentsTab;
  const id = match[2] !== undefined ? Number(match[2]) : null;
  if (id !== null && tab !== 'tasks' && tab !== 'workspaces') return null;
  return { tab, taskId: tab === 'tasks' ? id : null, workspaceId: tab === 'workspaces' ? id : null };
}

export const agentsTabPath = (tab: AgentsTab) => `${AGENTS_PATH}/${tab}`;
export const taskPath = (id: number) => `${AGENTS_PATH}/tasks/${id}`;
export const workspacePath = (id: number) => `${AGENTS_PATH}/workspaces/${id}`;
export const epicPath = (id: number) => `${AGENTS_PATH}/epics/${id}`;

// The tab `/agents` opens, per browser.
const TAB_KEY = 'btmux-agents-tab';
// The Agents path this browser tab showed last, so returning restores the task too.
const LAST_KEY = 'btmux-last-agents';

export function rememberAgentsRoute(pathname: string, route: AgentsRoute) {
  try {
    localStorage.setItem(TAB_KEY, route.tab);
    sessionStorage.setItem(LAST_KEY, pathname);
  } catch {
    // Storage may be unavailable; the view still works.
  }
}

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
