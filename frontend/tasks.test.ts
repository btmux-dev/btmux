// Run with `just test-frontend` (bun test).
import { expect, test } from 'bun:test';
import type { TaskView as Task, Workspace } from './src/generated/protocol';
import {
  agentLabel,
  applyProfile,
  cancelEffects,
  capFinished,
  canChangeStages,
  checksSummary,
  deadDependencies,
  dependencyStatus,
  dependents,
  dependencyLinks,
  emptySpec,
  focusPane,
  followsUp,
  formatDuration,
  formatStepUsage,
  formatTimeSpent,
  groupTasks,
  needsYouCount,
  paneRole,
  plannedSteps,
  profileOf,
  rowTiming,
  stepAgent,
  stepRows,
  stepStage,
  stepTime,
  stagesStarted,
  taskGroup,
  taskIsActive,
  taskMoving,
  taskDots,
  taskStage,
  taskRows,
  taskStatus,
  taskTime,
  waitingCount,
  waitingSummary,
} from './src/lib/tasks';

function task(id: number, change: Partial<Task> = {}): Task {
  const spec = emptySpec();
  return {
    id,
    title: `Task ${id}`,
    body: '',
    repo: '/r',
    repo_name: null,
    requested_base: 'main',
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
    workspace: 1,
    planner_pane: null,
    implementer_pane: null,
    pr: null,
    merge_requested_at: null,
    merge_duration: null,
    merge_armed: false,
    marked_ready: false,
    attention: null,
    waits: [],
    usage: null,
    check_rounds: [],
    request: null,
    dependencies: [],
    cancel_reason: null,
    ...change,
  };
}

function workspace(change: Partial<Workspace> = {}): Workspace {
  return {
    id: 1,
    title: 'Task 1',
    repo: '/r',
    repo_root: '/r',
    repo_name: 'r',
    base: 'main',
    base_commit: null,
    branch: null,
    worktree: '/r-task',
    session_id: null,
    created_session: false,
    window_id: null,
    shell_pane: 'shell',
    owner: 1,
    phase: 'active',
    error: null,
    created_at: 0,
    cleaned_up_at: null,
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
    ['cleanup', [5]],
    ['finished', [6, 1]],
  ]);
  const oldest = groupTasks([task(4), task(1, { phase: 'done' }), task(2), task(3, { phase: 'canceled' })], {
    order: 'oldest',
  });
  expect(oldest.map(([group, members]) => [group, members.map((t) => t.id)])).toEqual([
    ['running', [2, 4]],
    ['finished', [1, 3]],
  ]);
  expect(needsYouCount([task(1, { attention }), task(2), task(3, { phase: 'done', attention })])).toBe(1);
});

test('caps the finished group, keeping the selected task', () => {
  const groups = groupTasks([
    task(1),
    ...Array.from({ length: 5 }, (_, i) => task(10 + i, { phase: i % 2 ? 'done' : 'canceled' })),
  ]);
  const ids = (capped: ReturnType<typeof capFinished>) =>
    capped.groups.map(([group, members]) => [group, members.map((t) => t.id)]);
  const first = capFinished(groups, 2, null);
  expect(ids(first)).toEqual([
    ['running', [1]],
    ['finished', [14, 13]],
  ]);
  expect([first.limit, first.hidden]).toEqual([2, 3]);
  // Active tasks are never capped, and a selected one changes nothing.
  expect(ids(capFinished(groups, 0, 1))).toEqual([
    ['running', [1]],
    ['finished', []],
  ]);
  // A selected finished task past the limit grows it.
  const kept = capFinished(groups, 2, 11);
  expect(ids(kept)[1]).toEqual(['finished', [14, 13, 12, 11]]);
  expect([kept.limit, kept.hidden]).toEqual([4, 1]);
  const all = capFinished(groups, 20, null);
  expect([all.limit, all.hidden]).toEqual([20, 0]);
  expect(all.groups[1][1]).toHaveLength(5);
  expect(capFinished(groupTasks([task(1)]), 2, 99).hidden).toBe(0);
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
  expect(focusPane(task(1, { attention }), workspace())).toBe('agent');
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
  expect(focusPane(task(1, { steps: [step], implementer_pane: 'impl' }), workspace())).toBe('reviewer');
  expect(focusPane(task(1, { phase: 'ready', implementer_pane: 'impl' }), workspace())).toBe('impl');
  expect(focusPane(task(1), workspace())).toBe('shell');
  expect(taskStatus(task(1, { steps: [step] }))).toBe('Review 1: working');
  expect(taskStatus(task(1, { attention }))).toBe('Waiting for an answer');
  const pr = {
    number: 7,
    url: 'u',
    status: 'open' as const,
    checks: 'success' as const,
    failed: [],
    head: 'a',
    auto_merge: false,
  };
  const passed = [
    { after: 0, head: 'a', started_at: 0, ended_at: 1, state: 'passed' as const, done: 1, total: 1, failed: [] },
  ];
  expect(taskStatus(task(1, { phase: 'ready', pr, check_rounds: passed }))).toBe('Ready to merge');
  expect(taskStatus(task(1, { phase: 'ready', pr, merge_requested_at: 5, check_rounds: passed }))).toBe('Merging');
});

test('steps a task never ran are not shown as done', () => {
  const progress = (t: Task) => taskRows(t).map((r) => r.progress);
  expect(progress(task(1, { phase: 'setup' }))).toEqual(['planned', 'planned']);
  expect(progress(task(1, { phase: 'canceled', steps: [step('implement', false)] }))).toEqual(['planned', 'planned']);
  expect(progress(task(1, { steps: [step('implement', false)] }))).toEqual(['active', 'planned']);
  expect(progress(task(1, { phase: 'ready', stages: [], steps: [step('implement')] }))).toEqual(['done']);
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
    models: [],
    model_window: null,
    chat: null,
    usage: null,
    attempts: [],
    waits: [],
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
  const pr = {
    number: 7,
    url: 'u',
    status: 'open' as const,
    checks: 'pending' as const,
    failed: [],
    head: 'a',
    auto_merge: false,
    conflicts: false,
    base: null,
  };
  expect(taskIsActive(task(1, { phase: 'ready', pr }))).toBe(true);
  const passed = [
    { after: 0, head: 'a', started_at: 0, ended_at: 1, state: 'passed' as const, done: 1, total: 1, failed: [] },
  ];
  expect(taskIsActive(task(1, { phase: 'ready', pr: { ...pr, checks: 'success' }, check_rounds: passed }))).toBe(false);
});

test('the Agents nav dots: a stage for started, unfinished tasks, moving while agents work', () => {
  const plan = { planner: agy, review: null };
  const pr = { ...openPr, status: 'open' as const };
  expect(taskStage(task(1, { phase: 'draft' }))).toBeNull();
  expect(taskStage(task(1, { phase: 'merged' }))).toBeNull();
  expect(taskStage(task(1, { phase: 'done' }))).toBeNull();
  expect(taskStage(task(1, { phase: 'canceled' }))).toBeNull();
  expect(taskStage(task(1, { phase: 'ready', pr: { ...pr, status: 'merged' } }))).toBeNull();
  // Before the steps, the stage it starts in.
  expect(taskStage(task(1, { phase: 'blocked' }))).toBe('implement');
  expect(taskStage(task(1, { phase: 'blocked', plan }))).toBe('plan');
  expect(taskStage(task(1, { phase: 'setup', plan }))).toBe('plan');
  expect(taskStage(task(1, { steps: [step('implement'), step('review', false)] }))).toBe('review');
  expect(taskStage(task(1, { steps: [step('fix_checks', false)] }))).toBe('merge');
  expect(taskStage(task(1, { steps: [step('resolve_conflicts', false)] }))).toBe('merge');
  expect(taskStage(task(1, { phase: 'ready' }))).toBe('merge');
  expect(taskStage(task(1, { phase: 'ready', pr }))).toBe('merge');
  // Attention keeps the stage.
  expect(taskStage(task(1, { steps: [step('plan', false)], attention }))).toBe('plan');

  expect(taskMoving(task(1, { phase: 'setup' }))).toBe(true);
  expect(taskMoving(task(1, { steps: [step('implement', false)] }))).toBe(true);
  expect(taskMoving(task(1, { steps: [step('fix_checks', false)] }))).toBe(true);
  expect(taskMoving(task(1, { steps: [{ ...step('implement', false), launched: false }] }))).toBe(false);
  expect(taskMoving(task(1, { steps: [step('implement', false)], attention }))).toBe(false);
  expect(taskMoving(task(1, { phase: 'blocked' }))).toBe(false);
  // Waiting on the pull request: checks, or the user's merge.
  expect(taskMoving(task(1, { phase: 'ready', pr }))).toBe(false);
  expect(taskMoving(task(1, { phase: 'ready', pr, merge_requested_at: 5 }))).toBe(false);
  expect(taskMoving(task(1, { phase: 'draft' }))).toBe(false);
});

test('the Agents nav dots: running tasks in pipeline order, then blocked ones, hollow', () => {
  const plan = { planner: agy, review: null };
  const { dots, summary } = taskDots([
    task(1, { phase: 'blocked' }),
    task(2, { steps: [step('review', false)] }),
    task(3, { phase: 'draft' }),
    task(4, { phase: 'blocked', plan }),
    task(5, { steps: [step('implement', false)] }),
    task(6, { phase: 'done' }),
  ]);
  expect(dots).toEqual([
    { id: 5, stage: 'implement', moving: true, blocked: false },
    { id: 2, stage: 'review', moving: true, blocked: false },
    { id: 4, stage: 'plan', moving: false, blocked: true },
    { id: 1, stage: 'implement', moving: false, blocked: true },
  ]);
  expect(summary).toBe('4 tasks: 1 implementing, 1 in review, 2 blocked');
  expect(taskDots([task(1, { phase: 'blocked' })]).summary).toBe('1 task: 1 blocked');
  expect(taskDots([task(1, { phase: 'draft' })])).toEqual({ dots: [], summary: '' });
});

const openPr = {
  number: 7,
  url: 'u',
  status: 'open' as const,
  checks: 'pending' as const,
  failed: [],
  head: 'a',
  auto_merge: false,
  conflicts: false,
  base: null,
  checks_done: 1,
  checks_total: 3,
};

function round(after: number, state: Task['check_rounds'][number]['state'], change = {}) {
  return {
    after,
    head: 'a',
    started_at: 0,
    ended_at: state === 'waiting' || state === 'running' ? null : 1,
    state,
    done: 1,
    total: 3,
    failed: [],
    ...change,
  };
}

test('ready to merge only once checks passed, and only for the user', () => {
  const ready = (change: Partial<Task>) =>
    task(1, { phase: 'ready', steps: [step('implement')], pr: openPr, ...change });
  expect(taskGroup(ready({}))).toBe('checks');
  expect(taskGroup(ready({ check_rounds: [round(1, 'running')] }))).toBe('checks');
  expect(taskGroup(ready({ check_rounds: [round(1, 'passed')] }))).toBe('ready');
  expect(
    taskGroup(
      ready({
        pr: { ...openPr, checks: null, checks_total: 0, checks_done: 0 },
        check_rounds: [round(1, 'passed', { total: 0, done: 0 })],
      }),
    ),
  ).toBe('ready');
  expect(taskGroup(ready({ check_rounds: [round(1, 'passed')], merge: 'auto' }))).toBe('merging');
  expect(taskGroup(ready({ check_rounds: [round(1, 'running')], merge: 'auto' }))).toBe('checks');
  expect(taskGroup(ready({ check_rounds: [round(1, 'running')], merge_requested_at: 5 }))).toBe('checks');
  expect(taskGroup(ready({ pr: null }))).toBe('cleanup');
  expect(taskGroup(ready({ check_rounds: [round(1, 'passed')], pr: { ...openPr, auto_merge: true } }))).toBe('merging');
  expect(taskGroup(ready({ check_rounds: [round(1, 'passed')], pr: { ...openPr, status: 'draft' } }))).toBe(
    'attention',
  );
  expect(taskGroup(ready({ check_rounds: [round(1, 'passed')], pr: { ...openPr, head: 'new' } }))).toBe('checks');
  // Passed before a later step, which pushed again.
  expect(taskGroup(ready({ steps: [step('implement'), step('fix_checks')], check_rounds: [round(1, 'passed')] }))).toBe(
    'checks',
  );
  expect(taskGroup(task(1, { phase: 'merged', pr: openPr }))).toBe('merging');
  expect(
    taskGroup(ready({ check_rounds: [round(1, 'failed')], attention: { ...attention, reason: 'checks_failed' } })),
  ).toBe('attention');
  expect(taskIsActive(ready({ check_rounds: [round(1, 'running')] }))).toBe(true);
  expect(taskIsActive(ready({ check_rounds: [round(1, 'passed')] }))).toBe(false);
  expect(taskStatus(ready({ check_rounds: [round(1, 'running')] }))).toBe('Checks running: 1 of 3 done');
  expect(taskStatus(ready({}))).toBe('Waiting for checks to start');
  expect(taskStatus(ready({ check_rounds: [round(1, 'passed')], merge: 'auto' }))).toBe('Merging');
});

test('checks and the merge follow the steps that pushed', () => {
  const failed = round(1, 'failed', { failed: [{ name: 'CI / test', url: null }] });
  const rows = (t: Task) =>
    taskRows(t).map(({ row, progress }) => `${row.type === 'step' ? row.step.kind : row.type}:${progress}`);
  // Planned once there's a pull request.
  expect(rows(task(1, { stages: [], steps: [step('implement', false)] }))).toEqual(['implement:active']);
  expect(rows(task(1, { stages: [], steps: [step('implement', false)], pr: openPr }))).toEqual([
    'implement:active',
    'checks:planned',
    'merge:planned',
  ]);
  // Failed, fixed, and checked again.
  const fixing = task(1, {
    stages: [],
    steps: [step('implement'), step('fix_checks', false)],
    pr: openPr,
    check_rounds: [failed],
  });
  expect(rows(fixing)).toEqual([
    'implement:done',
    'checks:done',
    'fix_checks:active',
    'checks:planned',
    'merge:planned',
  ]);
  const checking = { ...fixing, phase: 'ready' as const, steps: [step('implement'), step('fix_checks')] };
  expect(rows({ ...checking, check_rounds: [failed, round(2, 'running')] })).toEqual([
    'implement:done',
    'checks:done',
    'fix_checks:done',
    'checks:active',
    'merge:planned',
  ]);
  // Just ready: about to be recorded.
  expect(rows(checking).slice(-2)).toEqual(['checks:active', 'merge:planned']);
  expect(rows({ ...checking, check_rounds: [failed, round(2, 'passed')] }).slice(-2)).toEqual([
    'checks:done',
    'merge:active',
  ]);
  // Failed checks the user decides on stay underway.
  expect(rows({ ...checking, check_rounds: [failed, round(2, 'failed')] }).slice(-2)).toEqual([
    'checks:active',
    'merge:planned',
  ]);
  const done = { ...checking, phase: 'done' as const, pr: { ...openPr, status: 'merged' as const } };
  expect(rows({ ...done, check_rounds: [failed, round(2, 'passed')] }).slice(-2)).toEqual([
    'checks:done',
    'merge:done',
  ]);
  expect(rows({ ...checking, phase: 'canceled' })).toEqual(['implement:done', 'checks:done', 'fix_checks:done']);
  expect(rows({ ...checking, pr: { ...openPr, status: 'closed' } })).toEqual([
    'implement:done',
    'checks:done',
    'fix_checks:done',
  ]);
  expect(checksSummary(failed)).toBe('1 of 3 failed');
  expect(checksSummary(round(1, 'running', { done: 3 }))).toBe('3 passed; waiting in case more start');
  expect(checksSummary(round(1, 'passed', { total: 0 }))).toBe('None ran');
  expect(checksSummary(null)).toBe('Waiting for checks to start');
});

test('rows take the time from launch, checks, or a merge request until they end', () => {
  const times = (t: Task) => taskRows(t).map(({ row }) => rowTiming(t, row));
  const launched = { ...step('implement'), started_at: 10, ended_at: 25 };
  const starting = { ...step('implement', false), launched: false };
  expect(times(task(1, { stages: [], steps: [launched] }))).toEqual([{ seconds: 15 }]);
  const active = { ...launched, ended_at: null };
  expect(times(task(1, { stages: [], steps: [active] }))).toEqual([{ startedAt: 10 }]);
  expect(times(task(1, { phase: 'canceled', stages: [], steps: [active], finished_at: 27 }))).toEqual([
    { seconds: 17 },
  ]);
  expect(times(task(1, { stages: [], steps: [starting] }))).toEqual([null]);
  // Planned steps and checks have none; a requested merge counts while it waits.
  const checks = { ...round(1, 'running'), started_at: 30, ended_at: null };
  expect(times(task(1, { steps: [launched] }))).toEqual([{ seconds: 15 }, null]);
  expect(times(task(1, { phase: 'ready', stages: [], steps: [launched], pr: openPr, check_rounds: [checks] }))).toEqual(
    [{ seconds: 15 }, { startedAt: 30 }, null],
  );
  expect(
    times(task(1, { phase: 'ready', stages: [], steps: [launched], pr: openPr, merge_requested_at: 40 })).at(-1),
  ).toEqual({ startedAt: 40 });
  const merged = task(1, { phase: 'done', pr: { ...openPr, status: 'merged' }, merge_duration: 0 });
  expect(times(merged).at(-1)).toEqual({ seconds: 0 });
});

test('durations are to the second under an hour', () => {
  expect(formatDuration(0)).toBe('0s');
  expect(formatDuration(-3)).toBe('0s');
  expect(formatDuration(45.9)).toBe('45s');
  expect(formatDuration(60)).toBe('1m 0s');
  expect(formatDuration(12 * 60 + 5)).toBe('12m 5s');
  expect(formatDuration(3600 + 5 * 60 + 59)).toBe('1h 5m');
  expect(formatDuration(2 * 86400 + 3 * 3600 + 1)).toBe('2d 3h');
});

test('steps name the model the agent used, else the one asked for', () => {
  expect(agentLabel(codex)).toBe('Codex · default model');
  expect(agentLabel(codex, [], true)).toBe('Codex · model unknown');
  expect(agentLabel(codex, ['first', 'second'], true)).toBe('Codex · first, second');
  expect(agentLabel(codex, ['gpt-9'], true)).toBe('Codex · gpt-9');
  expect(agentLabel({ cli: 'claude', model: 'opus', effort: 'high' }, ['claude-opus-9'], true)).toBe(
    'Claude Code · claude-opus-9 · high effort',
  );
  expect(agentLabel({ cli: 'claude', model: 'opus', effort: null })).toBe('Claude Code · opus');
  expect(agentLabel({ cli: 'claude', model: 'opus', effort: null }, [], true)).toBe('Claude Code · opus requested');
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
  for (const phase of ['draft', 'blocked', 'merged', 'done', 'canceled'] as const)
    expect(canChangeStages(task(1, { phase }))).toBe(false);
});

test('profiles keep settings, and a repository only when asked', () => {
  const spec = {
    ...emptySpec(),
    title: 'T',
    body: 'B',
    repo: ' /r ',
    base: 'dev',
    merge: 'auto' as const,
    stages: [],
  };
  expect(profileOf(' P ', spec, false)).toMatchObject({ name: 'P', repo: null, base: null, merge: 'auto', stages: [] });
  expect(profileOf('P', spec, true)).toMatchObject({ repo: '/r', base: 'dev' });

  const other = { ...emptySpec(), title: 'Mine', repo: '/mine', base: 'release' };
  const withoutRepo = applyProfile(other, profileOf('P', spec, false));
  expect(withoutRepo).toMatchObject({ title: 'Mine', repo: '/mine', base: 'release', merge: 'auto', stages: [] });
  expect(applyProfile(other, profileOf('P', spec, true))).toMatchObject({ repo: '/r', base: 'dev' });
  expect(applyProfile(other, profileOf('P', { ...spec, base: null }, true))).toMatchObject({
    repo: '/r',
    base: null,
  });
  expect(applyProfile(other, profileOf('P', { ...spec, repo: '' }, true))).toMatchObject({
    repo: '/mine',
    base: 'dev',
  });
});

test('step time counts every attempt and splits off waiting', () => {
  const usage = (input: number, cost: number | null = null) => ({
    input_tokens: input,
    output_tokens: 10,
    cached_tokens: 0,
    cache_write_tokens: 0,
    reasoning_tokens: 0,
    requests: 1,
    tool_calls: 2,
    duration_ms: 0,
    cost_usd: cost,
  });
  const restarted = {
    ...step('implement'),
    started_at: 100,
    ended_at: 200,
    attempts: [{ started_at: 10, ended_at: 70, pane_id: null, usage: usage(5), model_window: null }],
    waits: [
      { since: 40, until: 60, reason: 'question' as const },
      { since: 150, until: null, reason: 'blocked' as const },
    ],
    usage: usage(1500, 0.5),
  };
  const t = task(1, { steps: [restarted], waits: [{ since: 300, until: 330, reason: 'checks_failed' }] });
  // 60s + 100s, of which 20s and 50s (to the step's end) waiting.
  expect(stepTime(t, restarted, 1000)).toEqual({ total: 160, waiting: 70 });
  expect(formatTimeSpent({ total: 160, waiting: 70 })).toBe('1m 30s active · 1m 10s waiting');
  expect(formatTimeSpent({ total: 5, waiting: 0 })).toBe('5s active');
  expect(taskTime(t, 1000)).toEqual({ total: 190, waiting: 100 });
  expect(stepTime(t, { ...step('review'), launched: false }, 1000)).toBeNull();
  // A running step counts to now.
  const running = { ...restarted, attempts: [], waits: [], ended_at: null };
  expect(stepTime(task(1, { steps: [running] }), running, 130)).toEqual({ total: 30, waiting: 0 });

  // A wait between attempts, before the next launched, is time spent waiting.
  const relaunched = { ...restarted, waits: [...restarted.waits, { since: 80, until: 90, reason: 'error' as const }] };
  expect(stepTime(t, relaunched, 1000)).toEqual({ total: 170, waiting: 80 });
  // Canceled after a restart, before the new attempt launched.
  const stopped = {
    ...restarted,
    launched: false,
    ended_at: null,
    waits: [{ since: 75, until: 95, reason: 'agent_exited' as const }],
  };
  const canceled = task(1, { phase: 'canceled', finished_at: 120, steps: [stopped] });
  expect(stepTime(canceled, stopped, 1000)).toEqual({ total: 80, waiting: 20 });

  expect(formatStepUsage(null)).toBe('—');
  expect(formatStepUsage(usage(1500, 0.5))).toMatch(/^1\.5K in \/ 10 out · \$0\.50 · 2 tool calls$/);
  expect(formatStepUsage(usage(1500))).not.toContain('$');
});

const mergedPr = (status: 'merged' | 'open') => ({
  forge: 'github' as const,
  number: 1,
  url: '',
  status,
  checks: null,
  failed: [],
  head: null,
  auto_merge: false,
  conflicts: false,
  base: null,
  checks_done: 0,
  checks_total: 0,
});

const after = (id: number, on_cancel: 'cancel' | 'unblock' = 'cancel') => ({ task: id, on_cancel });

test('dependencies are met once merged, and dead once canceled unless they unblock', () => {
  const tasks = [
    task(1, { phase: 'done', pr: mergedPr('merged') }),
    task(2, { phase: 'done' }),
    task(3, { phase: 'canceled' }),
    task(4, { phase: 'draft' }),
  ];
  const states = (deps: { task: number; on_cancel: 'cancel' | 'unblock' }[]) =>
    dependencyLinks({ dependencies: deps }, tasks).map((link) => link.state);
  expect(states([after(1), after(2), after(3, 'unblock'), after(4), after(9)])).toEqual([
    'met',
    'dead',
    'met',
    'waiting',
    'dead',
  ]);
  const blocked = task(5, { phase: 'blocked', dependencies: [after(4), after(1)] });
  expect(waitingSummary(blocked, [...tasks, blocked])).toBe('Blocked by #4 (#4 not started)');
  expect(taskGroup(blocked)).toBe('blocked');
  const dead = task(6, { phase: 'draft', dependencies: [after(9)] });
  expect(waitingSummary(dead, tasks)).toBe('#9 deleted: remove it, or start anyway, to start');
  expect(waitingSummary(task(7), tasks)).toBeNull();
  expect(deadDependencies(dead, tasks)).toBe('#9 deleted: remove it, or start anyway, to start');
  expect(deadDependencies(blocked, tasks)).toBeNull();
  expect(waitingCount(blocked, [...tasks, blocked])).toBe(1);
  expect(waitingCount(task(8, { dependencies: [after(4)] }), tasks)).toBe(0);
});

test("a dependency's status is its upstream's group while live, else how it ended", () => {
  const tasks = [
    task(1, { phase: 'done', pr: mergedPr('merged') }),
    task(2, { phase: 'done' }),
    task(3, { phase: 'canceled' }),
    task(4, { phase: 'draft' }),
    task(5),
  ];
  const status = (deps: { task: number; on_cancel: 'cancel' | 'unblock' }[]) =>
    dependencyLinks({ dependencies: deps }, tasks).map(dependencyStatus);
  expect(
    status([
      after(1),
      after(1, 'unblock'),
      after(2),
      after(2, 'unblock'),
      after(3),
      after(3, 'unblock'),
      after(4),
      after(5),
      after(9),
      after(9, 'unblock'),
    ]),
  ).toEqual([
    { label: 'Merged', dot: 'success' },
    { label: 'Merged', dot: 'success' },
    { label: 'Ended without a merge', dot: 'error' },
    { label: 'Ended without a merge', dot: 'success' },
    { label: 'Canceled', dot: 'error' },
    { label: 'Canceled', dot: 'success' },
    { label: 'Draft', dot: 'neutral' },
    { label: 'Running', dot: 'accent' },
    { label: 'Deleted', dot: 'error' },
    { label: 'Deleted', dot: 'error' },
  ]);
  // The warning names each dead link's outcome as its row does.
  const mixed = task(6, { phase: 'draft', dependencies: [after(3), after(9), after(2), after(8)] });
  expect(deadDependencies(mixed, tasks)).toBe(
    '#3 canceled, #9, #8 deleted, #2 ended without a merge: remove them, or start anyway, to start',
  );
});

test('only pending tasks block others', () => {
  const draft = task(2, { phase: 'draft', dependencies: [after(1)] });
  for (const upstream of [
    task(1, { phase: 'merged', pr: mergedPr('merged') }),
    task(1, { phase: 'done', pr: mergedPr('merged') }),
    task(1, { phase: 'canceled' }),
  ])
    expect(dependents(upstream, [upstream, draft])).toEqual([]);
  const running = task(1);
  expect(dependents(running, [running, draft]).map((t) => t.id)).toEqual([2]);
});

test('a cancellation carries along cancel links, as the server settles it', () => {
  const tasks = [
    task(1),
    task(2, { phase: 'blocked', dependencies: [after(1)] }),
    task(3, { phase: 'blocked', dependencies: [after(2)] }),
    task(4, { phase: 'blocked', dependencies: [after(2, 'unblock')] }),
    task(5, { phase: 'draft', dependencies: [after(3)] }),
    task(6, { phase: 'blocked', dependencies: [after(1, 'unblock'), after(3)] }),
  ];
  expect(cancelEffects(tasks[0], tasks)).toEqual({ canceled: [2, 3, 6], drafts: [5], unblocked: [4] });
  const merged = task(1, { phase: 'merged', pr: mergedPr('merged') });
  expect(cancelEffects(merged, [merged, ...tasks.slice(1)])).toEqual({ canceled: [], drafts: [], unblocked: [] });
});

test('names the agent in a pane by its last step there', () => {
  const plan = { planner: agy, review: null };
  const at = (kind: Task['steps'][number]['kind'], pane: string) => ({ ...step(kind), pane_id: pane });
  // The planner implements in its own pane, so the pane is both.
  const both = { plan, planner_implements: true, planner_pane: 'p', implementer_pane: 'p' };
  expect(paneRole(task(1, { ...both, steps: [at('plan', 'p')] }), null, 'p').role).toBe('Planner');
  for (const kind of ['implement', 'self_review', 'fix', 'fix_checks', 'resolve_conflicts'] as const) {
    expect(paneRole(task(1, { ...both, steps: [at('plan', 'p'), at(kind, 'p')] }), null, 'p').role).toBe('Implementer');
  }
  expect(paneRole(task(1, { ...both, steps: [at('plan', 'p'), at('revise', 'p')] }), null, 'p').role).toBe('Planner');
  expect(paneRole(task(1, { steps: [at('plan_review', 'r')] }), null, 'r').role).toBe('Plan reviewer');
  expect(paneRole(task(1, { steps: [at('review', 'r')] }), null, 'r')).toEqual({
    role: 'Reviewer',
    agent: agentLabel(codex, [], true),
  });
  // Without a step there: the implementer's pane first, with the planner's agent if it implements.
  expect(paneRole(task(1, { ...both, phase: 'ready' }), null, 'p')).toEqual({
    role: 'Implementer',
    agent: agentLabel(agy),
  });
  expect(paneRole(task(1, { plan, planner_pane: 'p' }), null, 'p')).toEqual({
    role: 'Planner',
    agent: agentLabel(agy),
  });
  expect(paneRole(task(1, { implementer_pane: 'i' }), null, 'i')).toEqual({
    role: 'Implementer',
    agent: agentLabel(emptySpec().implementer!),
  });
  expect(paneRole(task(1), workspace(), 'shell')).toEqual({ role: 'Shell', agent: null });
});
