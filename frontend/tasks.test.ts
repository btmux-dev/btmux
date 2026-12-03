// Run with `just test-frontend` (bun test).
import { expect, test } from 'bun:test';
import type { Task } from './src/generated/protocol';
import {
  activeStep,
  canChangeStages,
  emptySpec,
  focusPane,
  followsUp,
  groupTasks,
  needsYouCount,
  plannedSteps,
  stepAgent,
  stepRows,
  stepStage,
  stagesStarted,
  taskIsActive,
  taskStatus,
} from './src/lib/tasks';

function task(id: number, change: Partial<Task> = {}): Task {
  const spec = emptySpec();
  return {
    id,
    title: `Task ${id}`,
    body: '',
    repo: '/r',
    repo_root: '/r',
    base: 'main',
    base_commit: null,
    plan: null,
    implementer: spec.implementer!,
    planner_implements: false,
    stages: spec.stages,
    merge: 'manual',
    planner_questions: spec.planner_questions,
    implementer_questions: spec.implementer_questions,
    reviewer_questions: spec.reviewer_questions,
    created_at: 0,
    finished_at: null,
    phase: 'running',
    steps: [],
    session_id: null,
    window_id: null,
    shell_pane: 'shell',
    planner_pane: null,
    implementer_pane: null,
    worktree: '/r-task',
    branch: null,
    created_session: false,
    pr: null,
    merge_requested_at: null,
    merge_armed: false,
    marked_ready: false,
    attention: null,
    cleaned_up: false,
    ...change,
  };
}

const attention = { reason: 'question' as const, message: null, pane_id: 'agent', since: 5 };

test('tasks needing the user come first, newest first in each group', () => {
  const groups = groupTasks([
    task(1, { phase: 'done' }),
    task(2),
    task(3, { attention }),
    task(4),
    task(5, { phase: 'ready' }),
    task(6, { phase: 'canceled', attention }),
  ]);
  expect(groups.map(([group, members]) => [group, members.map((t) => t.id)])).toEqual([
    ['attention', [3]],
    ['running', [4, 2]],
    ['ready', [5]],
    ['finished', [6, 1]],
  ]);
  expect(needsYouCount([task(1, { attention }), task(2), task(3, { phase: 'done', attention })])).toBe(1);
});

test('plans a fix after each stage whose findings go to the implementer', () => {
  const steps = plannedSteps({
    plan: null,
    stages: [
      { reviewer: emptySpec().implementer, fixer: 'implementer' },
      { reviewer: emptySpec().implementer, fixer: 'reviewer' },
      { reviewer: null, fixer: 'implementer' },
    ],
  });
  expect(steps).toEqual([
    { kind: 'implement', stage: null },
    { kind: 'review', stage: 0 },
    { kind: 'fix', stage: 0 },
    { kind: 'review', stage: 1 },
    { kind: 'self_review', stage: 2 },
  ]);
});

test('goes to the pane the task waits in, else the current agent, else the shell', () => {
  expect(focusPane(task(1, { attention }))).toBe('agent');
  const step = {
    kind: 'review' as const,
    stage: 0,
    agent: emptySpec().implementer,
    pane_id: 'reviewer',
    launched: true,
    started_at: 0,
    ended_at: null,
    report: null,
    reported_at: null,
    head: null,
    restarted: false,
  };
  expect(focusPane(task(1, { steps: [step], implementer_pane: 'impl' }))).toBe('reviewer');
  expect(focusPane(task(1, { phase: 'ready', implementer_pane: 'impl' }))).toBe('impl');
  expect(focusPane(task(1))).toBe('shell');
  expect(taskStatus(task(1, { steps: [step] }))).toBe('Review 1: working');
  expect(taskStatus(task(1, { attention }))).toBe('Waiting for an answer');
  const pr = { number: 7, url: 'u', status: 'open' as const, checks: 'success' as const, failed: [], head: 'a', auto_merge: false };
  expect(taskStatus(task(1, { phase: 'ready', pr }))).toBe('Ready to merge');
  expect(taskStatus(task(1, { phase: 'ready', pr, merge_requested_at: 5 }))).toBe('Merging');
});

test('steps a task never ran are not shown as done', () => {
  expect(activeStep(task(1, { phase: 'setup' }), 3)).toBe(-1);
  expect(activeStep(task(1, { phase: 'canceled' }), 3)).toBe(-1);
  expect(activeStep(task(1), 3)).toBe(0);
  expect(activeStep(task(1, { phase: 'ready' }), 3)).toBe(3);
});

const codex = { cli: 'codex' as const, model: null, effort: null };
const agy = { cli: 'agy' as const, model: null, effort: null };

function step(kind: Task['steps'][number]['kind'], ended = true): Task['steps'][number] {
  return {
    kind,
    stage: null,
    agent: codex,
    pane_id: null,
    launched: true,
    started_at: 0,
    ended_at: ended ? 1 : null,
    report: null,
    reported_at: null,
    head: null,
    restarted: false,
    reminded: false,
  };
}

test('plans come first, reviewed and revised when the task says', () => {
  const plan = { planner: agy, review: { reviewer: codex, reviser: 'planner' as const } };
  const planned = task(1, { plan, stages: [] });
  expect(plannedSteps(planned).map((s) => s.kind)).toEqual(['plan', 'plan_review', 'revise', 'implement']);
  expect(plannedSteps({ ...planned, plan: { ...plan, review: { ...plan.review, reviser: 'reviewer' } } })).toEqual([
    { kind: 'plan', stage: null },
    { kind: 'plan_review', stage: null },
    { kind: 'implement', stage: null },
  ]);
  // A plan review that found nothing skips the revision.
  const reviewed = task(1, { plan, stages: [], steps: [step('plan'), step('plan_review'), step('implement', false)] });
  expect(stepRows(reviewed).map((s) => s.kind)).toEqual(['plan', 'plan_review', 'implement']);
  const rows = stepRows(task(1, { plan, stages: [] }));
  expect(rows.map((s) => stepAgent(planned, s)?.cli)).toEqual(['agy', 'codex', 'agy', 'claude']);
  expect(rows.map((s) => stepStage(s.kind))).toEqual(['plan', 'plan', 'plan', 'implement']);
  expect(stepStage('fix')).toBe('review');
  expect(stepStage('fix_checks')).toBe('merge');
});

test('the planner implementing gets the implementation in its session', () => {
  expect(followsUp(task(1), 'implement')).toBe(false);
  expect(followsUp(task(1, { planner_implements: true }), 'implement')).toBe(true);
  expect(followsUp(task(1), 'revise')).toBe(true);
  expect(followsUp(task(1), 'plan_review')).toBe(false);
});

test('only tasks agents work on are animated', () => {
  expect(taskIsActive(task(1, { steps: [step('plan', false)] }))).toBe(true);
  expect(taskIsActive(task(1, { steps: [step('plan', false)], attention }))).toBe(false);
  expect(taskIsActive(task(1, { steps: [{ ...step('plan', false), launched: false }] }))).toBe(false);
  expect(taskIsActive(task(1, { phase: 'setup' }))).toBe(true);
  expect(taskIsActive(task(1, { phase: 'done' }))).toBe(false);
  const pr = { number: 7, url: 'u', status: 'open' as const, checks: 'pending' as const, failed: [], head: 'a', auto_merge: false, conflicts: false, base: null };
  expect(taskIsActive(task(1, { phase: 'ready', pr }))).toBe(true);
  expect(taskIsActive(task(1, { phase: 'ready', pr: { ...pr, checks: 'success' } }))).toBe(false);
});

test('review stages change only where they have not started, until the task ends', () => {
  const step = (kind: Task['steps'][number]['kind'], stage: number | null) =>
    ({ kind, stage }) as Task['steps'][number];
  expect(stagesStarted(task(1))).toBe(0);
  expect(stagesStarted(task(1, { steps: [step('plan', null), step('implement', null)] }))).toBe(0);
  expect(stagesStarted(task(1, { steps: [step('implement', null), step('review', 0), step('fix', 0)] }))).toBe(1);
  expect(stagesStarted(task(1, { steps: [step('review', 0), step('self_review', 1), step('fix_checks', null)] }))).toBe(
    2,
  );
  expect(canChangeStages(task(1, { phase: 'ready' }))).toBe(true);
  for (const phase of ['merged', 'done', 'canceled'] as const) expect(canChangeStages(task(1, { phase }))).toBe(false);
});
