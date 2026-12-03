import type {
  AgentCli,
  AgentSpec,
  AttentionReason,
  ReviewStage,
  Step,
  StepKind,
  Task,
  TaskSpec,
} from '../generated/protocol';

export type TaskGroup = 'attention' | 'running' | 'ready' | 'finished';

export const TASK_GROUP_LABELS: Record<TaskGroup, string> = {
  attention: 'Needs you',
  running: 'Running',
  ready: 'Ready to merge',
  finished: 'Finished',
};

const GROUP_ORDER: TaskGroup[] = ['attention', 'running', 'ready', 'finished'];

export function taskGroup(task: Task): TaskGroup {
  if (task.attention && task.phase !== 'done' && task.phase !== 'canceled') return 'attention';
  if (task.phase === 'setup' || task.phase === 'running') return 'running';
  if (task.phase === 'ready' || task.phase === 'merged') return 'ready';
  return 'finished';
}

/** Tasks by group in display order, newest first within a group, skipping empty groups. */
export function groupTasks(tasks: Task[]): [TaskGroup, Task[]][] {
  const groups = new Map<TaskGroup, Task[]>();
  for (const task of [...tasks].sort((a, b) => b.id - a.id)) {
    const group = taskGroup(task);
    groups.set(group, [...(groups.get(group) ?? []), task]);
  }
  return GROUP_ORDER.flatMap((group) => {
    const members = groups.get(group);
    return members ? [[group, members] as [TaskGroup, Task[]]] : [];
  });
}

export const needsYouCount = (tasks: Task[]) => tasks.filter((task) => taskGroup(task) === 'attention').length;

export const AGENT_CLIS: { value: AgentCli; label: string }[] = [
  { value: 'claude', label: 'Claude Code' },
  { value: 'codex', label: 'Codex' },
  { value: 'agy', label: 'Antigravity CLI' },
];

/** Effort levels each CLI accepts; empty means its default. */
export const EFFORTS: Record<AgentCli, string[]> = {
  claude: ['low', 'medium', 'high', 'xhigh', 'max'],
  codex: ['minimal', 'low', 'medium', 'high', 'xhigh'],
  agy: ['low', 'medium', 'high', 'xhigh', 'max'],
};

export const cliLabel = (cli: AgentCli) => AGENT_CLIS.find((c) => c.value === cli)?.label ?? cli;

export function agentLabel(agent: AgentSpec): string {
  return [cliLabel(agent.cli), agent.model, agent.effort && `${agent.effort} effort`].filter(Boolean).join(' · ');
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
  task.phase !== 'merged' && task.phase !== 'done' && task.phase !== 'canceled' && task.pr?.status !== 'merged';

/** Whether the step goes to an agent already running from an earlier one, as the server decides. */
export function followsUp(task: Pick<Task, 'planner_implements'>, kind: StepKind): boolean {
  return (
    ['revise', 'self_review', 'fix', 'fix_checks', 'resolve_conflicts'].includes(kind) ||
    (kind === 'implement' && task.planner_implements)
  );
}

/** Whether agents are at work on the task, rather than it waiting for someone. */
export function taskIsActive(task: Task): boolean {
  if (task.attention) return false;
  switch (task.phase) {
    case 'setup':
    case 'merged':
      return true;
    case 'running':
      return !!task.steps[task.steps.length - 1]?.launched;
    case 'ready':
      return !!task.pr && (task.merge_requested_at != null || task.pr.checks === 'pending');
    default:
      return false;
  }
}

export const ATTENTION_LABELS: Record<AttentionReason, string> = {
  question: 'Waiting for an answer',
  blocked: 'Waiting for a decision',
  agent_exited: 'Agent stopped',
  pane_closed: 'Pane closed',
  error: 'Error',
  checks_failed: 'Checks failed',
  conflicts: 'Conflicts',
  github_unreachable: 'GitHub unreachable',
  pr_closed: 'Pull request closed',
};

/** The step shown as underway, of `count`; -1 when none is, which completes none either. */
export function activeStep(task: Task, count: number): number {
  switch (task.phase) {
    case 'running':
      return task.steps.filter((s) => s.ended_at != null).length;
    case 'ready':
    case 'merged':
    case 'done':
      return count;
    case 'setup':
    case 'canceled':
      return -1;
  }
}

/** What the task is doing, in a few words. */
export function taskStatus(task: Task): string {
  if (task.attention) return ATTENTION_LABELS[task.attention.reason];
  switch (task.phase) {
    case 'setup':
      return 'Setting up';
    case 'running': {
      const step = task.steps[task.steps.length - 1];
      if (!step) return 'Starting';
      return step.report ? `${stepLabel(step)}: wrapping up` : `${stepLabel(step)}: working`;
    }
    case 'ready':
      if (!task.pr) return 'Done; no pull request';
      if (task.merge_requested_at != null) return 'Merging';
      if (task.pr.checks === 'pending') return 'Checks running';
      return task.merge === 'auto' ? 'Merging when checks pass' : 'Ready to merge';
    case 'merged':
      return 'Merged; cleaning up';
    case 'done':
      return task.pr?.status === 'merged' ? 'Merged' : 'Done';
    case 'canceled':
      return 'Canceled';
  }
}

/** The pane the task most wants the user to see. */
export function focusPane(task: Task): string | null {
  if (task.attention?.pane_id) return task.attention.pane_id;
  const step = task.phase === 'running' ? task.steps[task.steps.length - 1] : undefined;
  return step?.pane_id ?? task.implementer_pane ?? task.shell_pane;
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
  };
}
