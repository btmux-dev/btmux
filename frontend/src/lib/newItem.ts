import type { EpicView } from '../generated/protocol';
import type { AgentsRoute } from './views';

/** What the New dialog creates. */
export type NewKind = 'task' | 'epic' | 'workspace';

export const NEW_KINDS: readonly NewKind[] = ['task', 'epic', 'workspace'];

/** Opens the New dialog on a kind, with what its form starts from. */
export interface NewRequest {
  kind: NewKind;
  /** The repository an epic or workspace starts from, such as the active pane's. */
  repo?: string;
  /** The epic a new task joins. */
  epic?: number | null;
}

export const NEW_LABELS: Record<NewKind, string> = {
  task: 'New task',
  epic: 'New epic',
  workspace: 'New workspace',
};

/** The open epic a route's page shows, which a new task from it joins. */
export function routeEpic(route: AgentsRoute | null | undefined, epics: readonly EpicView[]): number | null {
  const id = route?.tab === 'epics' ? (route.epicId ?? null) : null;
  return id !== null && epics.some((epic) => epic.id === id && epic.state === 'open') ? id : null;
}

/**
 * What a page creates: Epics an epic, an open epic's page a task in it,
 * Workspaces a workspace, and every other page a task.
 */
export function newRequestFor(route: AgentsRoute | null | undefined, epics: readonly EpicView[]): NewRequest {
  const epic = routeEpic(route, epics);
  if (epic !== null) return { kind: 'task', epic };
  if (route?.tab === 'epics') return { kind: 'epic' };
  if (route?.tab === 'workspaces') return { kind: 'workspace' };
  return { kind: 'task' };
}
