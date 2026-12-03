import type { AgentCli, AgentSpec, AttentionReason, ReviewStage, Step, Task, TaskSpec } from '../generated/protocol';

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

export function stepLabel(step: Pick<Step, 'kind' | 'stage'>): string {
  const stage = (step.stage ?? 0) + 1;
  switch (step.kind) {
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

/** Every step the task will take if each review stage finds something to fix. */
export function plannedSteps(task: Pick<Task, 'stages'>): Pick<Step, 'kind' | 'stage'>[] {
  const steps: Pick<Step, 'kind' | 'stage'>[] = [{ kind: 'implement', stage: null }];
  task.stages.forEach((stage: ReviewStage, index) => {
    steps.push({ kind: stage.reviewer ? 'review' : 'self_review', stage: index });
    // The implementer fixes what it finds itself as it reviews.
    if (stage.reviewer && stage.fixer === 'implementer') steps.push({ kind: 'fix', stage: index });
  });
  return steps;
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
    implementer: defaultAgent(),
    stages: [{ reviewer: defaultAgent('codex'), fixer: 'reviewer' }],
    merge: 'manual',
    implementer_questions: 'ask',
    reviewer_questions: 'decide',
  };
}
