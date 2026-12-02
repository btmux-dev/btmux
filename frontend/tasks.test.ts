// Run with `just test-frontend` (bun test).
import { expect, test } from 'bun:test';
import type { Task } from './src/generated/protocol';
import { activeStep, emptySpec, focusPane, groupTasks, needsYouCount, plannedSteps, taskStatus } from './src/lib/tasks';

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
    implementer: spec.implementer,
    stages: spec.stages,
    merge: 'manual',
    implementer_questions: spec.implementer_questions,
    reviewer_questions: spec.reviewer_questions,
    created_at: 0,
    finished_at: null,
    phase: 'running',
    steps: [],
    session_id: null,
    window_id: null,
    shell_pane: 'shell',
    implementer_pane: null,
    worktree: '/r-task',
    branch: null,
    created_session: false,
    pr: null,
    merge_requested_at: null,
    merge_armed: false,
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
