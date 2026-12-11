import type {
  AgentCli,
  AgentUsage,
  AgentSpec,
  AttentionReason,
  ChecksRound,
  Dependency,
  Forge,
  Permissions,
  ProfileTaskSpec,
  Readiness,
  ReviewStage,
  Step,
  StepKind,
  TaskView as Task,
  TaskProfile,
  TaskRequest,
  TaskSpec,
  Wait,
  Workspace,
} from '../generated/protocol';
import { formatCost, formatTokens } from './agentUsage';

const FORGE_NAMES: Record<Forge, string> = { github: 'GitHub', gitlab: 'GitLab', gitea: 'Gitea' };

export type TaskGroup =
  'attention' | 'draft' | 'blocked' | 'running' | 'checks' | 'merging' | 'ready' | 'cleanup' | 'finished';

export const TASK_GROUP_LABELS: Record<TaskGroup, string> = {
  attention: 'Needs you',
  draft: 'Drafts',
  blocked: 'Blocked',
  running: 'Running',
  checks: 'Running checks',
  merging: 'Merging',
  ready: 'Ready to merge',
  cleanup: 'Ready to clean up',
  finished: 'Finished',
};

/** Each group's status dot, also the Agents nav's for recent tasks. */
export const GROUP_DOT: Record<TaskGroup, 'warning' | 'accent' | 'success' | 'neutral'> = {
  attention: 'warning',
  draft: 'neutral',
  blocked: 'neutral',
  running: 'accent',
  checks: 'accent',
  merging: 'accent',
  ready: 'success',
  cleanup: 'neutral',
  finished: 'neutral',
};

const GROUP_ORDER: TaskGroup[] = [
  'attention',
  'draft',
  'blocked',
  'running',
  'checks',
  'merging',
  'ready',
  'cleanup',
  'finished',
];

/** The round of checks since the last step, as the server judges it. */
export function currentRound(task: Pick<Task, 'check_rounds' | 'steps'>): ChecksRound | null {
  const round = task.check_rounds[task.check_rounds.length - 1];
  return round?.after === task.steps.length ? round : null;
}

/** Whether the current pull request head passed its checks. */
function checksPassed(task: Task): boolean {
  const round = currentRound(task);
  return round?.state === 'passed' && round.head === task.pr?.head;
}

function mergeRequested(task: Task): boolean {
  return task.merge_requested_at != null || !!task.pr?.auto_merge;
}

/** Ready tasks' groups by the server's judgment. */
const READINESS_GROUPS: Record<Readiness, TaskGroup> = {
  // Without a pull request, the branch waits for the user.
  no_pr: 'cleanup',
  merged: 'merging',
  closed: 'attention',
  // oodi works on these: a conflict or fix step comes.
  conflicts: 'running',
  checks_failed: 'running',
  checks_stopped: 'running',
  checks_running: 'checks',
  checks_waiting: 'checks',
  draft: 'attention',
  merging: 'merging',
  // Held with an error until the user retries.
  merge_failed: 'attention',
  mergeable: 'ready',
  // Attention says why: the forge can't find the pull request.
  unreachable: 'attention',
};

/** Whether a ready task is ready to merge or merging, as `Readiness::ready` judges it; else oodi still works on it. */
export const mergeable = (readiness: Readiness | null) =>
  readiness === 'no_pr' || readiness === 'merged' || readiness === 'merging' || readiness === 'mergeable';

export function taskGroup(task: Task): TaskGroup {
  if (task.attention && task.phase !== 'done' && task.phase !== 'canceled') return 'attention';
  switch (task.phase) {
    case 'draft':
      return 'draft';
    case 'blocked':
      return 'blocked';
    case 'setup':
    case 'running':
      return 'running';
    case 'merged':
      return 'merging';
    case 'ready':
      return task.readiness ? READINESS_GROUPS[task.readiness] : 'checks';
    case 'done':
    case 'canceled':
      return 'finished';
  }
}

/**
 * Tasks by group in display order, skipping empty groups: newest first within a group,
 * or oldest first (`order: 'oldest'`), as an epic lists its plan.
 */
export function groupTasks(
  tasks: Task[],
  { order = 'newest' }: { order?: 'newest' | 'oldest' } = {},
): [TaskGroup, Task[]][] {
  const groups = new Map<TaskGroup, Task[]>();
  const sign = order === 'newest' ? -1 : 1;
  for (const task of [...tasks].sort((a, b) => sign * (a.id - b.id))) {
    const group = taskGroup(task);
    groups.set(group, [...(groups.get(group) ?? []), task]);
  }
  return GROUP_ORDER.flatMap((group) => {
    const members = groups.get(group);
    return members ? [[group, members] as [TaskGroup, Task[]]] : [];
  });
}

/** How many more finished tasks the list renders at a time. */
export const FINISHED_BATCH = 20;

/**
 * `groups` with only the first `limit` finished tasks, more if `keep` comes later,
 * so a selected task is always shown. `limit` is the one applied, `hidden` the rest.
 */
export function capFinished(
  groups: [TaskGroup, Task[]][],
  limit: number,
  keep: number | null,
): { groups: [TaskGroup, Task[]][]; limit: number; hidden: number } {
  const finished = groups.find(([group]) => group === 'finished')?.[1] ?? [];
  const kept = keep === null ? -1 : finished.findIndex((task) => task.id === keep);
  const applied = Math.max(limit, kept + 1);
  return {
    groups: groups.map(([group, members]) => [group, group === 'finished' ? members.slice(0, applied) : members]),
    limit: applied,
    hidden: Math.max(0, finished.length - applied),
  };
}

/** Whether the task waits on the user, as Needs you lists it: it needs them, or it's ready for them to merge. */
export function waitsOnUser(task: Task): boolean {
  const group = taskGroup(task);
  return group === 'attention' || group === 'ready';
}

export const needsYouCount = (tasks: Task[]) => tasks.filter(waitsOnUser).length;

export const AGENT_CLIS: { value: AgentCli; label: string }[] = [
  { value: 'claude', label: 'Claude Code' },
  { value: 'codex', label: 'Codex' },
  { value: 'agy', label: 'Antigravity CLI' },
  { value: 'grok', label: 'Grok Build' },
];

/** Effort levels each CLI accepts; empty means its default. */
export const EFFORTS: Record<AgentCli, string[]> = {
  claude: ['low', 'medium', 'high', 'xhigh', 'max'],
  codex: ['minimal', 'low', 'medium', 'high', 'xhigh'],
  agy: ['low', 'medium', 'high', 'xhigh', 'max'],
  // What Grok models with an effort setting share; some have none.
  grok: ['low', 'medium', 'high'],
};

/** A task's approval modes, as `[tasks] permissions` names them. */
export const PERMISSION_OPTIONS: { value: Permissions; label: string }[] = [
  { value: 'ask', label: 'Ask' },
  { value: 'accept-edits', label: 'Accept edits' },
  { value: 'auto', label: 'Auto' },
  { value: 'bypass', label: 'Bypass' },
];

export const permissionsLabel = (permissions: Permissions) =>
  PERMISSION_OPTIONS.find((p) => p.value === permissions)?.label ?? permissions;

export const PERMISSIONS_TIP =
  "When the task's agents ask before acting, for every agent of the task. Ask: before edits and commands; each request is an attention notice that stalls the step until you answer. Accept edits: edits files without asking, asks before commands. Auto: the agent's own auto mode decides what needs approval. Bypass: never asks, and runs directly on this host with no sandbox (tasks never run in sandboxed sessions), so an agent can change or delete anything you can.";

export const cliLabel = (cli: AgentCli) => AGENT_CLIS.find((c) => c.value === cli)?.label ?? cli;

/** The CLI, models reported by its requests (the most used first) or the model requested, and effort. */
export function agentLabel(agent: AgentSpec, used: string[] = [], launched = false): string {
  const model = used.length
    ? used.join(', ')
    : agent.model
      ? launched
        ? `${agent.model} requested`
        : agent.model
      : launched
        ? 'model unknown'
        : 'default model';
  return [cliLabel(agent.cli), model, agent.effort && `${agent.effort} effort`].filter(Boolean).join(' · ');
}

/** The parts of a task, each with its own color. */
export type TaskStage = 'plan' | 'implement' | 'review' | 'merge';

export const STAGE_LABELS: Record<TaskStage, string> = {
  plan: 'Planning',
  implement: 'Implementation',
  review: 'Reviews',
  merge: 'Pull request',
};

export const STAGE_COLORS: Record<TaskStage, 'purple' | 'blue' | 'orange' | 'teal'> = {
  plan: 'purple',
  implement: 'blue',
  review: 'orange',
  merge: 'teal',
};

export function stepStage(kind: StepKind): TaskStage {
  switch (kind) {
    case 'plan':
    case 'plan_review':
    case 'revise':
      return 'plan';
    case 'implement':
      return 'implement';
    case 'review':
    case 'self_review':
    case 'fix':
      return 'review';
    case 'fix_checks':
    case 'resolve_conflicts':
      return 'merge';
  }
}

export function stepLabel(step: Pick<Step, 'kind' | 'stage'>): string {
  const stage = (step.stage ?? 0) + 1;
  switch (step.kind) {
    case 'plan':
      return 'Plan';
    case 'plan_review':
      return 'Review plan';
    case 'revise':
      return 'Revise plan';
    case 'implement':
      return 'Implement';
    case 'review':
    case 'self_review':
      return `Review ${stage}`;
    case 'fix':
      return `Fix review ${stage}`;
    case 'fix_checks':
      return 'Fix checks';
    case 'resolve_conflicts':
      return 'Resolve conflicts';
  }
}

/** Every step the task will take if each review finds something to fix. */
export function plannedSteps(task: Pick<Task, 'stages' | 'plan'>): Pick<Step, 'kind' | 'stage'>[] {
  const steps: Pick<Step, 'kind' | 'stage'>[] = [];
  if (task.plan) {
    steps.push({ kind: 'plan', stage: null });
    if (task.plan.review) {
      steps.push({ kind: 'plan_review', stage: null });
      if (task.plan.review.reviser === 'planner') steps.push({ kind: 'revise', stage: null });
    }
  }
  steps.push({ kind: 'implement', stage: null });
  task.stages.forEach((stage: ReviewStage, index) => {
    steps.push({ kind: stage.reviewer ? 'review' : 'self_review', stage: index });
    // The implementer fixes what it finds itself as it reviews.
    if (stage.reviewer && stage.fixer === 'implementer') steps.push({ kind: 'fix', stage: index });
  });
  return steps;
}

/** Steps taken, then those still planned: a fix (or revision) only while its review may find something. */
export function stepRows(task: Task): (Step | Pick<Step, 'kind' | 'stage'>)[] {
  const taken = task.steps;
  const ended = (kind: StepKind, stage: number | null) =>
    taken.some((s) => s.kind === kind && s.stage === stage && s.ended_at != null);
  const rest = plannedSteps(task).filter(
    (p) =>
      !taken.some((s) => s.kind === p.kind && s.stage === p.stage) &&
      !(p.kind === 'fix' && ended('review', p.stage)) &&
      !(p.kind === 'revise' && ended('plan_review', null)),
  );
  return [...taken, ...rest];
}

/** The agent that carries out a step, taken or planned. */
export function stepAgent(task: Task, step: Step | Pick<Step, 'kind' | 'stage'>): AgentSpec | null {
  if ('agent' in step) return step.agent;
  switch (step.kind) {
    case 'plan':
    case 'revise':
      return task.plan?.planner ?? null;
    case 'plan_review':
      return task.plan?.review?.reviewer ?? null;
    case 'review':
      return task.stages[step.stage ?? 0]?.reviewer ?? task.implementer;
    default:
      return task.implementer;
  }
}

/** How many review stages have started, as the server counts them: the rest may be removed. */
export const stagesStarted = (task: Pick<Task, 'steps'>) =>
  Math.max(0, ...task.steps.map((s) => (s.stage == null ? 0 : s.stage + 1)));

/** Whether review stages may be added to the task, or removed from it, now. */
export const canChangeStages = (task: Task) =>
  task.phase !== 'draft' &&
  task.phase !== 'blocked' &&
  task.phase !== 'merged' &&
  task.phase !== 'done' &&
  task.phase !== 'canceled' &&
  task.pr?.status !== 'merged';

/** Whether the step goes to an agent already running from an earlier one, as the server decides. */
export function followsUp(task: Pick<Task, 'planner_implements'>, kind: StepKind): boolean {
  return (
    ['revise', 'self_review', 'fix', 'fix_checks', 'resolve_conflicts'].includes(kind) ||
    (kind === 'implement' && task.planner_implements)
  );
}

/** Whether agents, checks, or oodi are at work on the task, rather than it waiting for someone. */
export function taskIsActive(task: Task): boolean {
  if (task.attention) return false;
  switch (task.phase) {
    case 'setup':
    case 'merged':
      return true;
    case 'running':
      return !!task.steps[task.steps.length - 1]?.launched;
    case 'ready':
      return taskGroup(task) === 'checks' || taskGroup(task) === 'merging';
    default:
      return false;
  }
}

/** Stages in pipeline order. */
export const STAGES: TaskStage[] = ['plan', 'implement', 'review', 'merge'];

/**
 * The stage a started, unfinished task is in: its current step's, else (setup,
 * blocked) the first it plans; past the steps, the pull request's. Null for
 * drafts and finished tasks, merged ones included.
 */
export function taskStage(task: Task): TaskStage | null {
  switch (task.phase) {
    case 'draft':
    case 'merged':
    case 'done':
    case 'canceled':
      return null;
    case 'ready':
      return task.pr?.status === 'merged' ? null : 'merge';
    default:
      return stepStage((task.steps[task.steps.length - 1] ?? plannedSteps(task)[0]).kind);
  }
}

/** Whether an agent works on the task's current step, or setup runs, rather than it waiting. */
export function taskMoving(task: Task): boolean {
  if (task.attention) return false;
  return task.phase === 'setup' || (task.phase === 'running' && !!task.steps[task.steps.length - 1]?.launched);
}

const STAGE_PHRASES: Record<TaskStage, string> = {
  plan: 'planning',
  implement: 'implementing',
  review: 'in review',
  merge: 'at the pull request',
};

/** A task's dot on the Agents nav item. */
export interface TaskDot {
  id: number;
  stage: TaskStage;
  moving: boolean;
  /** Waiting for its dependencies; `stage` is the one it will start in. */
  blocked: boolean;
}

/**
 * One dot per started, unfinished task, in pipeline order with blocked tasks
 * last, and their summary ("" without any).
 */
export function taskDots(tasks: Task[]): { dots: TaskDot[]; summary: string } {
  const dots: TaskDot[] = [];
  for (const task of tasks) {
    const stage = taskStage(task);
    if (stage) dots.push({ id: task.id, stage, moving: taskMoving(task), blocked: task.phase === 'blocked' });
  }
  dots.sort(
    (a, b) => Number(a.blocked) - Number(b.blocked) || STAGES.indexOf(a.stage) - STAGES.indexOf(b.stage) || a.id - b.id,
  );
  const counts = STAGES.flatMap((stage) => {
    const count = dots.filter((dot) => !dot.blocked && dot.stage === stage).length;
    return count ? [`${count} ${STAGE_PHRASES[stage]}`] : [];
  });
  const blocked = dots.filter((dot) => dot.blocked).length;
  if (blocked) counts.push(`${blocked} blocked`);
  const summary = dots.length ? `${dots.length} task${dots.length === 1 ? '' : 's'}: ${counts.join(', ')}` : '';
  return { dots, summary };
}

export const ATTENTION_LABELS: Record<AttentionReason, string> = {
  question: 'Waiting for an answer',
  agent_error: 'Agent error',
  blocked: 'Waiting for a decision',
  agent_exited: 'Agent stopped',
  pane_closed: 'Pane closed',
  error: 'Error',
  checks_failed: 'Checks failed',
  conflicts: 'Conflicts',
  forge_unreachable: 'Forge unreachable',
  pr_closed: 'Pull request closed',
};

/** A row of the Steps list: a step, a round of the pull request's checks, or its merge. */
export type TaskRow =
  | { type: 'step'; step: Step | Pick<Step, 'kind' | 'stage'> }
  /** `round` is null until the server records one. */
  | { type: 'checks'; round: ChecksRound | null }
  | { type: 'merge' };

export type RowProgress = 'done' | 'active' | 'planned';

export const rowStage = (row: TaskRow): TaskStage => (row.type === 'step' ? stepStage(row.step.kind) : 'merge');

/**
 * Steps taken, each followed by the checks on what it pushed, then those
 * still planned, then the checks and merge to come. Rows are done, then at
 * most one active, then planned.
 */
export function taskRows(task: Task): { row: TaskRow; progress: RowProgress }[] {
  const rows: { row: TaskRow; progress: RowProgress }[] = [];
  const taken = task.steps.length;
  const current = currentRound(task);
  stepRows(task).forEach((step, index) => {
    const ended = 'ended_at' in step && step.ended_at != null;
    const running = task.phase === 'running' && index === taken - 1;
    rows.push({ row: { type: 'step', step }, progress: ended ? 'done' : running ? 'active' : 'planned' });
    if (index >= taken) return;
    for (const round of task.check_rounds.filter((r) => r.after === index + 1)) {
      const underway =
        round === current &&
        task.phase === 'ready' &&
        (task.pr?.status === 'open' || task.pr?.status === 'draft') &&
        round.state !== 'passed';
      rows.push({
        row: { type: 'checks', round },
        progress: underway ? 'active' : 'done',
      });
    }
  });
  if (!task.pr) return rows;
  const merged = task.pr.status === 'merged';
  const finished = task.phase === 'done' || task.phase === 'canceled';
  if (finished || task.pr.status === 'closed') {
    if (merged) rows.push({ row: { type: 'merge' }, progress: 'done' });
    return rows;
  }
  // Planned, or about to be recorded for a task just ready.
  if (!current && !merged) {
    rows.push({ row: { type: 'checks', round: null }, progress: task.phase === 'ready' ? 'active' : 'planned' });
  }
  const merging = merged || (task.phase === 'ready' && !task.pr.conflicts && checksPassed(task));
  rows.push({ row: { type: 'merge' }, progress: merging ? 'active' : 'planned' });
  return rows;
}

export type RowTiming = { startedAt: number } | { seconds: number };

/** The time a row took or has taken so far, if it has started. */
export function rowTiming(task: Task, row: TaskRow): RowTiming | null {
  const timing = (start: number, end: number | null): RowTiming =>
    end == null ? { startedAt: start } : { seconds: end - start };
  switch (row.type) {
    case 'step':
      return 'launched' in row.step && row.step.launched
        ? timing(row.step.started_at, row.step.ended_at ?? task.finished_at)
        : null;
    case 'checks':
      return row.round && timing(row.round.started_at, row.round.ended_at);
    case 'merge':
      if (task.merge_duration != null) return { seconds: task.merge_duration };
      return task.merge_requested_at != null && task.phase === 'ready' ? { startedAt: task.merge_requested_at } : null;
  }
}

/** Seconds spent, and the part of them waiting for the user. */
export interface TimeSpent {
  total: number;
  waiting: number;
}

/** Seconds `waits` took within [start, end]. */
function waited(waits: Wait[], start: number, end: number): number {
  return waits.reduce((sum, w) => sum + Math.max(0, Math.min(w.until ?? end, end) - Math.max(w.since, start)), 0);
}

/**
 * A step's time over all its attempts, until it ended (or the task did, or `now`); null before it started.
 * Waits between attempts, before a restarted step launched again, count as time too.
 */
export function stepTime(task: Task, step: Step, now: number): TimeSpent | null {
  const end = step.ended_at ?? task.finished_at ?? now;
  const spans = step.attempts.map((a): [number, number] => [a.started_at, a.ended_at]);
  if (step.launched) spans.push([step.started_at, end]);
  if (!spans.length) return null;
  let total = 0;
  let waiting = 0;
  for (const [start, stop] of spans) {
    total += Math.max(0, stop - start);
    waiting += Math.min(Math.max(0, stop - start), waited(step.waits, start, stop));
  }
  const gaps = Math.max(0, waited(step.waits, spans[0][0], end) - waiting);
  return { total: total + gaps, waiting: waiting + gaps };
}

/** The task's time in its steps, plus its waits outside them. */
export function taskTime(task: Task, now: number): TimeSpent | null {
  const times = task.steps.map((step) => stepTime(task, step, now)).filter((t) => t !== null);
  if (!times.length) return null;
  const outside = waited(task.waits, task.created_at, task.finished_at ?? now);
  return {
    total: times.reduce((sum, t) => sum + t.total, 0) + outside,
    waiting: times.reduce((sum, t) => sum + t.waiting, 0) + outside,
  };
}

/** "12m 5s active · 3m 0s waiting", leaving out no waiting. */
export function formatTimeSpent({ total, waiting }: TimeSpent): string {
  const active = `${formatDuration(total - waiting)} active`;
  return waiting >= 1 ? `${active} · ${formatDuration(waiting)} waiting` : active;
}

/** "1.2M in / 45K out · $1.20 · 23 tool calls"; "—" without telemetry, and no cost unless reported. */
export function formatStepUsage(usage: AgentUsage | null): string {
  if (!usage) return '—';
  const parts = [`${formatTokens(usage.input_tokens)} in / ${formatTokens(usage.output_tokens)} out`];
  if (usage.cost_usd !== null) parts.push(formatCost(usage.cost_usd, 2));
  parts.push(`${formatTokens(usage.tool_calls)} tool ${usage.tool_calls === 1 ? 'call' : 'calls'}`);
  return parts.join(' · ');
}

/** A duration, to the second under an hour: "45s", "12m 5s", "1h 5m", "2d 3h". */
export function formatDuration(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const minutes = Math.floor(s / 60);
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  if (minutes < 1) return `${s}s`;
  if (hours < 1) return `${minutes}m ${s % 60}s`;
  if (days < 1) return `${hours}h ${minutes % 60}m`;
  return `${days}d ${hours % 24}h`;
}

/** How a round of checks went, in a few words. */
export function checksSummary(round: ChecksRound | null): string {
  if (!round || round.state === 'waiting') return 'Waiting for checks to start';
  const { done, total, failed } = round;
  const failures = failed.length ? `, ${failed.length} failed` : '';
  switch (round.state) {
    case 'running':
      return done === total ? `${total} passed; waiting in case more start` : `${done} of ${total} done${failures}`;
    case 'passed':
      return total ? `${total} passed` : 'None ran';
    case 'failed':
      return `${failed.length} of ${total} failed`;
    case 'stopped':
      return total ? `Stopped at ${done} of ${total} done${failures}` : 'Stopped';
  }
}

/** Where the pull request's merge stands, in a few words. */
export function mergeSummary(task: Task): string {
  if (task.pr?.status === 'merged')
    return task.phase === 'done' || task.phase === 'canceled' ? 'Merged' : 'Merged · cleaning up';
  if (task.pr?.conflicts) return 'After conflicts are resolved';
  if (mergeRequested(task)) return `Requested · ${FORGE_NAMES[task.pr?.forge ?? 'github']} merges it once it can`;
  if (task.phase === 'ready' && checksPassed(task)) {
    if (task.pr?.status === 'draft') return 'Waiting for you to mark the pull request ready';
    return task.merge === 'auto' ? 'Merging' : 'Waiting for you to merge';
  }
  return task.merge === 'auto' ? 'Automatic, once checks pass' : 'By you, once checks pass';
}

/** What the task is doing, in a few words. */
export function taskStatus(task: Task): string {
  if (task.attention) return ATTENTION_LABELS[task.attention.reason];
  switch (task.phase) {
    case 'draft':
      return 'Not started';
    case 'blocked':
      return 'Waiting for its dependencies';
    case 'setup':
      return 'Setting up';
    case 'running': {
      const step = task.steps[task.steps.length - 1];
      if (!step) return 'Starting';
      return step.report ? `${stepLabel(step)}: wrapping up` : `${stepLabel(step)}: working`;
    }
    case 'ready': {
      const round = currentRound(task);
      switch (task.readiness) {
        case 'no_pr':
          return 'Done; no pull request';
        case 'merged':
          return 'Merged · cleaning up';
        case 'closed':
          return 'Pull request closed';
        case 'conflicts':
          return 'Resolving pull request conflicts';
        case 'draft':
          return 'Pull request is a draft';
        case 'merging':
          return 'Merging';
        case 'merge_failed':
          return 'Merge failed';
        case 'mergeable':
          return 'Ready to merge';
        case 'unreachable':
          return 'Can’t reach the pull request';
        case 'checks_running':
          return round ? `Checks running: ${checksSummary(round)}` : 'Checks running';
        case 'checks_failed':
          return 'Checks failed';
        case 'checks_stopped':
          return 'Checks stopped';
        default:
          return 'Waiting for checks to start';
      }
    }
    case 'merged':
      return 'Merged · cleaning up';
    case 'done':
      return task.pr?.status === 'merged' ? 'Merged' : 'Done';
    case 'canceled':
      return task.cancel_reason ?? 'Canceled';
  }
}

/** How a dependency stands, as the server judges it: met once merged, dead when a cancellation cancels its dependent. */
export type LinkState = 'met' | 'waiting' | 'dead';

export interface DependencyLink {
  dependency: Dependency;
  /** Null once deleted. */
  task: Task | null;
  state: LinkState;
}

/** Whether the task's change landed. */
const merged = (task: Task) =>
  task.phase === 'merged' || ((task.phase === 'done' || task.phase === 'canceled') && task.pr?.status === 'merged');

/** Whether the task ended without its change landing: canceled, or done without a merge. */
export const endedUnmerged = (task: Task) => (task.phase === 'done' || task.phase === 'canceled') && !merged(task);

export function linkState(dependency: Dependency, upstream: Task | null): LinkState {
  if (upstream && merged(upstream)) return 'met';
  if (upstream && !endedUnmerged(upstream)) return 'waiting';
  return dependency.on_cancel === 'unblock' ? 'met' : 'dead';
}

/** The task's dependencies with the tasks they name. */
export function dependencyLinks(task: Pick<Task, 'dependencies'>, tasks: Task[]): DependencyLink[] {
  return task.dependencies.map((dependency) => {
    const upstream = tasks.find((t) => t.id === dependency.task) ?? null;
    return { dependency, task: upstream, state: linkState(dependency, upstream) };
  });
}

/** Neither merged nor ended without a merge, so tasks depending on it still wait. */
export const pending = (task: Task) => !merged(task) && !endedUnmerged(task);

/** Drafts and blocked tasks waiting for this one, while it is pending. */
export const dependents = (task: Task, tasks: Task[]) =>
  pending(task)
    ? tasks.filter(
        (t) => (t.phase === 'draft' || t.phase === 'blocked') && t.dependencies.some((d) => d.task === task.id),
      )
    : [];

/** What ending `task` without a merge does, as the server settles it: along `cancel` links, transitively. */
export function cancelEffects(
  task: Task,
  tasks: Task[],
): { canceled: number[]; drafts: number[]; unblocked: number[] } {
  const canceled: number[] = [];
  const drafts = new Set<number>();
  const unblocked = new Set<number>();
  const dead = new Set([task.id]);
  const queue = pending(task) ? [task.id] : [];
  for (let i = 0; i < queue.length; i++) {
    for (const t of tasks) {
      if (t.phase !== 'draft' && t.phase !== 'blocked') continue;
      const link = t.dependencies.find((d) => d.task === queue[i]);
      if (!link) continue;
      if (link.on_cancel === 'unblock') unblocked.add(t.id);
      else if (t.phase === 'draft') drafts.add(t.id);
      else if (!dead.has(t.id)) {
        dead.add(t.id);
        canceled.push(t.id);
        queue.push(t.id);
      }
    }
  }
  return { canceled, drafts: [...drafts], unblocked: [...unblocked].filter((id) => !dead.has(id)) };
}

/** "#3, #5" */
export const taskRefs = (ids: number[]) => ids.map((id) => `#${id}`).join(', ');

/** How an upstream task stands, for its dependency's row: its group while live, else how it ended. */
export function dependencyStatus({ task, state }: DependencyLink): {
  label: string;
  dot: 'warning' | 'accent' | 'success' | 'neutral' | 'error';
} {
  if (!task) return { label: 'Deleted', dot: 'error' };
  // Ended: green once it no longer holds the dependent back, red when it cancels it.
  const ended = state === 'dead' ? 'error' : 'success';
  if (merged(task)) return { label: 'Merged', dot: 'success' };
  if (task.phase === 'canceled') return { label: 'Canceled', dot: ended };
  if (task.phase === 'done') return { label: 'Ended without a merge', dot: ended };
  const group = taskGroup(task);
  return { label: group === 'draft' ? 'Draft' : TASK_GROUP_LABELS[group], dot: GROUP_DOT[group] };
}

/** What a draft or blocked task needs done about dependencies that canceled it, or null. */
export function deadDependencies(task: Task, tasks: Task[]): string | null {
  if (task.phase !== 'draft' && task.phase !== 'blocked') return null;
  const dead = dependencyLinks(task, tasks).filter((l) => l.state === 'dead');
  if (!dead.length) return null;
  // Grouped by outcome, as the rows name them.
  const outcomes = new Map<string, number[]>();
  for (const link of dead) {
    const label = dependencyStatus(link).label.toLowerCase();
    outcomes.set(label, [...(outcomes.get(label) ?? []), link.dependency.task]);
  }
  const what = [...outcomes].map(([label, ids]) => `${taskRefs(ids)} ${label}`).join(', ');
  return `${what}: remove ${dead.length > 1 ? 'them' : 'it'}, or start anyway, to start`;
}

/** How many dependencies a draft or blocked task still waits for. */
export function waitingCount(task: Task, tasks: Task[]): number {
  if (task.phase !== 'draft' && task.phase !== 'blocked') return 0;
  return dependencyLinks(task, tasks).filter((l) => l.state === 'waiting').length;
}

/** What a draft or blocked task waits for, in a few words, or null for nothing. */
export function waitingSummary(task: Task, tasks: Task[]): string | null {
  if (task.phase !== 'draft' && task.phase !== 'blocked') return null;
  const dead = deadDependencies(task, tasks);
  if (dead) return dead;
  const waiting = dependencyLinks(task, tasks).filter((l) => l.state === 'waiting');
  if (!waiting.length) return null;
  const drafts = waiting.filter((l) => l.task?.phase === 'draft').map((l) => l.dependency.task);
  const unstarted = drafts.length ? ` (${taskRefs(drafts)} not started)` : '';
  return `Blocked by ${taskRefs(waiting.map((l) => l.dependency.task))}${unstarted}`;
}

/** Tasks worth waiting for: unfinished ones but `self`, newest first. */
export const dependencyCandidates = (tasks: Task[], self: number | null) =>
  tasks.filter((t) => t.id !== self && t.phase !== 'done' && t.phase !== 'canceled').sort((a, b) => b.id - a.id);

/** Whether an unfinished task's agent runs in the pane, which stays a chat until the task ends. */
export function taskAgentPane(tasks: Task[], paneId: string): boolean {
  return tasks.some(
    (task) =>
      (task.phase === 'setup' || task.phase === 'running' || task.phase === 'ready') &&
      (task.steps.some((step) => step.pane_id === paneId) ||
        task.planner_pane === paneId ||
        task.implementer_pane === paneId),
  );
}

/** The workspace the task owns: its repository, branch, worktree, and window. */
export function taskWorkspace(task: Task, workspaces: Workspace[]): Workspace | null {
  return task.workspace == null ? null : (workspaces.find((w) => w.id === task.workspace) ?? null);
}

/** The agent in `paneId` and what it does for the task, as of its last step there. */
export function paneRole(
  task: Task,
  workspace: Workspace | null,
  paneId: string,
): { role: string; agent: string | null } {
  if (paneId === workspace?.shell_pane) return { role: 'Shell', agent: null };
  const step = [...task.steps].reverse().find((s) => s.pane_id === paneId);
  if (step) return { role: STEP_ROLES[step.kind], agent: agentLabel(step.agent, step.models, step.launched) };
  // The planner's pane is the implementer's too when the planner implements.
  if (paneId === task.implementer_pane) {
    const agent = task.planner_implements && task.plan ? task.plan.planner : task.implementer;
    return { role: 'Implementer', agent: agentLabel(agent) };
  }
  if (paneId === task.planner_pane) return { role: 'Planner', agent: task.plan ? agentLabel(task.plan.planner) : null };
  return { role: 'Agent', agent: null };
}

const STEP_ROLES: Record<Step['kind'], string> = {
  plan: 'Planner',
  revise: 'Planner',
  plan_review: 'Plan reviewer',
  review: 'Reviewer',
  implement: 'Implementer',
  self_review: 'Implementer',
  fix: 'Implementer',
  fix_checks: 'Implementer',
  resolve_conflicts: 'Implementer',
};

/** The pane the task most wants the user to see. */
export function focusPane(task: Task, workspace: Workspace | null): string | null {
  if (task.attention?.pane_id) return task.attention.pane_id;
  const step = task.phase === 'running' ? task.steps[task.steps.length - 1] : undefined;
  return step?.pane_id ?? task.implementer_pane ?? workspace?.shell_pane ?? null;
}

export const defaultAgent = (cli: AgentCli = 'claude'): AgentSpec => ({ cli, model: null, effort: null });

export function emptySpec(): TaskSpec {
  return {
    title: '',
    body: '',
    repo: '',
    base: null,
    plan: null,
    implementer: defaultAgent(),
    stages: [{ reviewer: defaultAgent('codex'), fixer: 'reviewer' }],
    merge: 'manual',
    planner_questions: 'ask',
    implementer_questions: 'ask',
    reviewer_questions: 'decide',
    interface: null,
    permissions: null,
  };
}

/** `spec` with a profile's settings, including the base for a saved repository. */
export function applyProfile(spec: TaskSpec, profile: TaskProfile): TaskSpec {
  return {
    ...spec,
    repo: profile.repo ?? spec.repo,
    base: profile.repo === null ? (profile.base ?? spec.base) : profile.base,
    plan: profile.plan,
    implementer: profile.implementer,
    stages: profile.stages,
    merge: profile.merge,
    planner_questions: profile.planner_questions,
    implementer_questions: profile.implementer_questions,
    reviewer_questions: profile.reviewer_questions,
    interface: profile.interface,
    permissions: profile.permissions,
  };
}

/** A profile of `spec`'s settings, with its repository and base if `withRepo`. */
export function profileOf(name: string, spec: TaskSpec, withRepo: boolean): TaskProfile {
  return {
    name: name.trim(),
    repo: withRepo && spec.repo.trim() ? spec.repo.trim() : null,
    base: withRepo && spec.base?.trim() ? spec.base.trim() : null,
    plan: spec.plan,
    implementer: spec.implementer,
    stages: spec.stages,
    merge: spec.merge,
    planner_questions: spec.planner_questions,
    implementer_questions: spec.implementer_questions,
    reviewer_questions: spec.reviewer_questions,
    interface: spec.interface,
    permissions: spec.permissions,
  };
}

/**
 * The settings a profile sets, as a key to tell whether the form changed them.
 * Not the approval mode, which a profile's task may override.
 */
export function settingsKey(spec: TaskSpec): string {
  const { plan, implementer, stages, merge, planner_questions, implementer_questions, reviewer_questions } = spec;
  return JSON.stringify([
    plan,
    implementer,
    stages,
    merge,
    planner_questions,
    implementer_questions,
    reviewer_questions,
    spec.interface,
  ]);
}

export const isProfileRequest = (request: TaskRequest): request is ProfileTaskSpec => 'profile' in request;

/** A draft's request as the new task form shows it, with its profile's current settings. */
export function draftSpec(task: Task, profiles: TaskProfile[]): TaskSpec {
  const request = task.request;
  if (request && !isProfileRequest(request)) return { ...request, base: request.base ?? null };
  // As resolved when saved, if its profile is gone.
  const resolved: TaskSpec = {
    title: task.title,
    body: task.body,
    repo: task.repo,
    base: task.requested_base,
    plan: task.plan,
    implementer: task.planner_implements ? null : task.implementer,
    stages: task.stages,
    merge: task.merge,
    planner_questions: task.planner_questions,
    implementer_questions: task.implementer_questions,
    reviewer_questions: task.reviewer_questions,
    interface: task.interface,
    permissions: task.permissions,
  };
  if (!request) return resolved;
  const profile = profiles.find((p) => p.name === request.profile.trim());
  if (!profile) return { ...resolved, title: request.title, body: request.body };
  return {
    ...applyProfile(resolved, profile),
    title: request.title,
    body: request.body,
    repo: request.repo?.trim() || profile.repo || request.fallback_repo || '',
    base: request.base ?? profile.base,
    permissions: request.permissions ?? profile.permissions,
  };
}

/**
 * A draft as it would start now: with its profile's current settings, and
 * `[tasks] permissions` (`defaultPermissions`) if neither sets a mode.
 */
export function draftView(task: Task, profiles: TaskProfile[], defaultPermissions: Permissions): Task {
  if (task.phase !== 'draft') return task;
  const spec = draftSpec(task, profiles);
  const implementer = spec.implementer ?? spec.plan?.planner ?? task.implementer;
  return {
    ...task,
    title: spec.title.trim(),
    body: spec.body.trim(),
    repo: spec.repo,
    requested_base: spec.base?.trim() || null,
    plan: spec.plan,
    implementer,
    planner_implements: spec.implementer === null,
    stages: spec.stages,
    merge: spec.merge,
    planner_questions: spec.planner_questions,
    implementer_questions: spec.implementer_questions,
    reviewer_questions: spec.reviewer_questions,
    permissions: spec.permissions ?? defaultPermissions,
  };
}

/** Whether the task matches a filter: every word is in its number (`#12` or `12`), epic (`E3`), title, repository, or branch. */
export function matchesTaskFilter(task: Task, workspace: Workspace | null, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const repoName = workspace?.repo_name ?? task.repo_name ?? '';
  const text = [task.title, repoName, task.repo, workspace?.branch ?? ''].join('\n').toLowerCase();
  return words.every((word) => {
    const number = /^#?(\d+)$/.exec(word);
    if (number && task.id === Number(number[1])) return true;
    // E3: its epic.
    const epic = /^e(\d+)$/.exec(word);
    if (epic && task.epic === Number(epic[1])) return true;
    return !word.startsWith('#') && text.includes(word);
  });
}
