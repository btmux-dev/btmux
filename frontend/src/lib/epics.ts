import type {
  CompactedDoc,
  CompactionPhase,
  EpicView,
  PaneSnapshot,
  TaskView as Task,
  Workspace,
} from '../generated/protocol';
import { taskGroup } from './tasks';

/** Where an epic stands: open while a task is unfinished, idle once all finished (or before it has any). */
export type EpicStatus = 'open' | 'idle' | 'closed';

/** Tasks counted by phase, in the order progress names them. */
export const PROGRESS_KINDS = ['merged', 'done', 'ready', 'running', 'blocked', 'draft', 'canceled'] as const;
export type ProgressKind = (typeof PROGRESS_KINDS)[number];
export type EpicProgress = Record<ProgressKind, number>;

const merged = (task: Task) => task.phase === 'merged' || (task.phase === 'done' && task.pr?.status === 'merged');

/** A task's place in its epic's progress, as `Progress::of` counts it. */
export function progressKind(task: Task): ProgressKind {
  if (merged(task)) return 'merged';
  switch (task.phase) {
    case 'done':
    case 'canceled':
    case 'draft':
    case 'blocked':
    case 'ready':
      return task.phase;
    default:
      return 'running';
  }
}

/** Whether the task is still to finish: merged, done, and canceled tasks are finished. */
export const unfinished = (task: Task) => !['merged', 'done', 'canceled'].includes(task.phase);

export const epicTasks = (id: number, tasks: Task[]) => tasks.filter((task) => task.epic === id);

export function epicProgress(tasks: Task[]): EpicProgress {
  const progress = Object.fromEntries(PROGRESS_KINDS.map((kind) => [kind, 0])) as EpicProgress;
  for (const task of tasks) progress[progressKind(task)] += 1;
  return progress;
}

/** "2 merged, 1 running, 1 draft"; "No tasks yet" without any. */
export function progressText(progress: EpicProgress): string {
  const parts = PROGRESS_KINDS.filter((kind) => progress[kind] > 0).map((kind) => `${progress[kind]} ${kind}`);
  return parts.length ? parts.join(', ') : 'No tasks yet';
}

export function epicStatus(epic: Pick<EpicView, 'state'>, tasks: Task[]): EpicStatus {
  if (epic.state === 'closed') return 'closed';
  return tasks.some(unfinished) ? 'open' : 'idle';
}

export const EPIC_STATUS_LABELS: Record<EpicStatus, string> = { open: 'Open', idle: 'Idle', closed: 'Closed' };

/** Tasks that wait for the user. */
export const needsYou = (tasks: Task[]) => tasks.filter((task) => taskGroup(task) === 'attention').length;

/** "~18k tokens", "~850 tokens": counts are estimates. */
export function formatTokens(tokens: number): string {
  if (tokens < 1000) return `~${tokens} tokens`;
  const k = tokens / 1000;
  return `~${k < 10 ? k.toFixed(1).replace(/\.0$/, '') : Math.round(k)}k tokens`;
}

export type TokenLevel = 'normal' | 'warning' | 'critical';

/** Past `[epics] context-warn-tokens` a warning, past twice that critical; 0 turns the warning off. */
export function tokenLevel(tokens: number, warn: number): TokenLevel {
  if (warn <= 0 || tokens <= warn) return 'normal';
  return tokens > 2 * warn ? 'critical' : 'warning';
}

/** What a compaction's docs count before and after it; a doc it added or removed counts 0 on its missing side. */
export function compactionTotals(counts: CompactedDoc[]): { before: number; after: number } {
  return counts.reduce(
    (sum, doc) => ({ before: sum.before + (doc.before ?? 0), after: sum.after + (doc.after ?? 0) }),
    { before: 0, after: 0 },
  );
}

export const COMPACTION_PHASE_LABELS: Record<CompactionPhase, string> = {
  starting: 'Starting',
  running: 'Agent working',
  review: 'Ready to review',
  closing: 'Cleaning up',
};

export const TOKENS_TIP =
  'Estimated tokens of the docs included in full, a token per four bytes. Every prompt of every agent of every task in the epic quotes them, so each agent pays for them. Past [epics] context-warn-tokens the count turns to the warning color, past twice that to the critical color. List long docs by reference to keep it down.';

/** Whether the filter names the epic: its title, or E3. */
export function matchesEpicFilter(epic: Pick<EpicView, 'id' | 'title'>, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  return epic.title.toLowerCase().includes(q) || `e${epic.id}` === q;
}

/** Open and idle epics first, newest first; then closed ones, most recently closed first. */
export function sortEpics<T extends Pick<EpicView, 'id' | 'state' | 'closed_at'>>(epics: T[]): T[] {
  return [...epics].sort((a, b) => {
    const closed = Number(a.state === 'closed') - Number(b.state === 'closed');
    if (closed) return closed;
    if (a.state === 'closed') return (b.closed_at ?? 0) - (a.closed_at ?? 0) || b.id - a.id;
    return b.id - a.id;
  });
}

/** A new doc's path as the server names it (`check_doc`): `/` separators, no leading `./`, and `.md`. */
export function docName(input: string): string {
  const doc = input
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
  return doc && !doc.endsWith('.md') ? `${doc}.md` : doc;
}

/** A doc's absolute path. */
export const docPath = (epic: Pick<EpicView, 'dir'>, doc: string) => (epic.dir ? `${epic.dir}/${doc}` : null);

/** Epic `id`'s planner's workspace: the newest it owns that isn't cleaned up, as `planner::workspace` picks. */
export function plannerWorkspace(id: number, workspaces: Workspace[]): Workspace | undefined {
  let found: Workspace | undefined;
  for (const ws of workspaces) {
    const owner = ws.owner;
    if (!owner || !('epic' in owner) || owner.epic !== id || ws.phase === 'cleaned_up') continue;
    if (!found || ws.id > found.id) found = ws;
  }
  return found;
}

/** Where a planner stands: none, its workspace being set up or failed, or its agent starting, running, or gone. */
export type PlannerState = 'none' | 'setup' | 'failed' | 'starting' | 'running' | 'stopped';

export const PLANNER_STATE_LABELS: Record<PlannerState, string> = {
  none: 'No planner',
  setup: 'Planner setting up',
  failed: 'Planner setup failed',
  starting: 'Planner starting',
  running: 'Planner running',
  stopped: 'Planner stopped',
};

/** How long after btmux starts a planner any program in its pane is taken for it, as `LAUNCH_GRACE`. */
const LAUNCH_GRACE = 60;

/**
 * The state of a planner in `ws`, with `pane` its agent's pane if that still exists. Its agent runs while it
 * reports a status, or for a short while after btmux started it.
 */
export function plannerState(ws: Workspace | undefined, pane: PaneSnapshot | undefined, now: number): PlannerState {
  if (!ws) return 'none';
  if (ws.phase === 'setup') return 'setup';
  if (ws.phase === 'error') return 'failed';
  const agent = ws.agent;
  if (!agent || agent.error || !pane) return 'stopped';
  if (pane.agent_status.state !== 'unknown') return 'running';
  return agent.launched_at != null && now - agent.launched_at < LAUNCH_GRACE ? 'starting' : 'stopped';
}
