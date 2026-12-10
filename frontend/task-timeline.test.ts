// Run with `just test-frontend` (bun test).
import { expect, test } from 'bun:test';
import type { Step, TaskView as Task, Workspace } from './src/generated/protocol';
import { emptySpec, matchesTaskFilter } from './src/lib/tasks';
import {
  BREAK_PX,
  BREAK_THRESHOLD,
  DEFAULT_WIDTH,
  MIN_RUN_PX,
  adjacentDay,
  clipToDay,
  continuesAfter,
  continuesBefore,
  dayIndex,
  dayLabel,
  dayStart,
  hasTimeline,
  isLive,
  indexDays,
  nearestDay,
  nextDay,
  onDay,
  spanDays,
  labelExtent,
  maxBreaks,
  segmentName,
  spansBreak,
  taskDays,
  taskSegments,
  ticks,
  timeScale,
} from './src/lib/taskTimeline';

function step(change: Partial<Step>): Step {
  return {
    kind: 'implement',
    stage: null,
    agent: emptySpec().implementer!,
    pane_id: null,
    launched: true,
    started_at: 0,
    ended_at: null,
    report: null,
    reported_at: null,
    head: null,
    restarted: false,
    reminded: false,
    models: [],
    chat: null,
    usage: null,
    attempts: [],
    waits: [],
    model_window: null,
    ...change,
  };
}

function task(change: Partial<Task> = {}): Task {
  const spec = emptySpec();
  return {
    id: 1,
    title: 'Add a timeline',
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
    interface: 'tui',
    permissions: 'auto',
    created_at: 0,
    finished_at: null,
    blocked: null,
    phase: 'running',
    steps: [],
    workspace: 1,
    planner_pane: null,
    implementer_pane: null,
    pr: null,
    merge_requested_at: null,
    merge_duration: null,
    merge_armed: false,
    marked_ready: null,
    attention: null,
    waits: [],
    usage: null,
    check_rounds: [],
    request: null,
    dependencies: [],
    cancel_reason: null,
    ...change,
  } as Task;
}

const usage = (input: number, cost: number | null = null) => ({
  input_tokens: input,
  output_tokens: 0,
  cached_tokens: 0,
  cache_write_tokens: 0,
  reasoning_tokens: 0,
  requests: 1,
  tool_calls: 1,
  duration_ms: 0,
  cost_usd: cost,
});

test('a merged task: setup, attempts, waits, checks, and the merge queue', () => {
  const merged = task({
    phase: 'done',
    finished_at: 1000,
    steps: [
      step({
        started_at: 20,
        ended_at: 200,
        usage: usage(300, 3),
        attempts: [{ started_at: 10, ended_at: 15, pane_id: null, usage: usage(100, 1), model_window: null }],
      }),
      step({
        kind: 'review',
        stage: 0,
        started_at: 200,
        ended_at: 400,
        waits: [{ since: 250, until: 300, reason: 'blocked' }],
      }),
    ],
    check_rounds: [
      { after: 2, head: null, started_at: 400, ended_at: 500, state: 'passed', done: 1, total: 1, failed: [] },
    ],
    merge_requested_at: 600,
    merge_duration: 300,
  });
  const segments = taskSegments(merged, 5000);
  expect(segments.map((s) => [s.role, s.start, s.end, s.faded, s.overlay])).toEqual([
    ['setup', 0, 10, false, false],
    ['implement', 10, 15, true, false],
    ['implement', 20, 200, false, false],
    ['review', 200, 400, false, false],
    ['waiting', 250, 300, false, true],
    ['ci', 400, 500, false, false],
    ['merge', 600, 900, false, false],
  ]);
  // The current attempt's usage leaves out the restarted one's.
  expect(segments[2].usage?.input_tokens).toBe(200);
  expect(segments[2].usage?.cost_usd).toBe(2);
  expect(segmentName(segments[1])).toBe('Implement · restarted attempt 1');
  expect(segmentName(segments[3])).toBe('Review 1');
  expect(segmentName(segments[4])).toBe('Waiting on you');
});

test('a running task extends to now; drafts have no segments', () => {
  const running = task({ steps: [step({ started_at: 10, waits: [{ since: 50, until: null, reason: 'question' }] })] });
  const segments = taskSegments(running, 100);
  expect(segments.filter((s) => s.open).map((s) => [s.role, s.end])).toEqual([
    ['implement', 100],
    ['waiting', 100],
  ]);
  expect(taskSegments(task({ phase: 'draft' }), 100)).toEqual([]);
  expect(taskSegments(task({ phase: 'setup' }), 100).map((s) => [s.role, s.end])).toEqual([['setup', 100]]);
});

test('a task that waited for its dependencies: then setup from when they were met', () => {
  const t = task({
    created_at: 0,
    blocked: { after: [12, 14], until: 500 },
    // Its links may have changed or gone since: the record names what it waited for.
    dependencies: [],
    steps: [step({ started_at: 520, ended_at: 600 })],
    phase: 'done',
    finished_at: 600,
  });
  const segments = taskSegments(t, 1000);
  expect(segments.map((s) => [s.role, s.start, s.end, s.open])).toEqual([
    ['blocked', 0, 500, false],
    ['setup', 500, 520, false],
    ['implement', 520, 600, false],
  ]);
  expect(segments[0].after).toEqual([12, 14]);
  expect(segmentName(segments[0])).toBe('Waiting on tasks');
  // Never blocked: setup from the start.
  const never = task({ created_at: 0, dependencies: [{ task: 12, on_cancel: 'cancel' }], steps: [step({ started_at: 20 })] });
  expect(taskSegments(never, 100).map((s) => [s.role, s.start, s.end])).toEqual([
    ['setup', 0, 20],
    ['implement', 20, 100],
  ]);
});

test('a blocked task is live, and its wait grows with the clock', () => {
  const blocked = task({
    created_at: 100,
    phase: 'blocked',
    dependencies: [{ task: 3, on_cancel: 'cancel' }],
    blocked: { after: [3], until: null },
  });
  expect(hasTimeline(blocked)).toBe(true);
  expect(isLive(blocked)).toBe(true);
  expect(taskSegments(blocked, 400).map((s) => [s.role, s.start, s.end, s.open])).toEqual([['blocked', 100, 400, true]]);
  expect(taskSegments(blocked, 900)[0].end).toBe(900);
  expect(taskDays(taskSegments(blocked, 400)).openFrom).toBe(100);
  expect(taskSegments(blocked, 400)[0].after).toEqual([3]);
  // Canceled while blocked: the wait ends then, and setup never ran.
  const canceled = { ...blocked, phase: 'canceled', finished_at: 500 } as Task;
  expect(isLive(canceled)).toBe(false);
  expect(taskSegments(canceled, 900).map((s) => [s.role, s.start, s.end, s.open])).toEqual([
    ['blocked', 100, 500, false],
  ]);
  // Canceled in setup, never blocked: setup until then.
  const inSetup = task({ created_at: 100, phase: 'canceled', finished_at: 500 });
  expect(taskSegments(inSetup, 900).map((s) => [s.role, s.start, s.end])).toEqual([['setup', 100, 500]]);
  expect(hasTimeline(task({ phase: 'draft' }))).toBe(false);
  expect(isLive(task({ phase: 'draft' }))).toBe(false);
});

test('a long block is idle in active time, with a break of its own, while setup stays drawn', () => {
  const hour = 3600;
  const t = task({
    created_at: 0,
    blocked: { after: [3], until: 10 * hour },
    steps: [step({ started_at: 10 * hour + 60, ended_at: 11 * hour })],
    phase: 'done',
    finished_at: 11 * hour,
  });
  const scale = timeScale(taskSegments(t, 12 * hour), 'active');
  // Cut at the block's end: the minute of setup after it isn't in the break.
  expect(scale.breaks.map((b) => [b.start, b.end])).toEqual([[0, 10 * hour]]);
  expect(scale.x(10 * hour + 60) - scale.x(10 * hour)).toBeCloseTo((60 / 3600) * (1 - BREAK_PX / DEFAULT_WIDTH));
});

test('a round of checks left open ends where the next step starts', () => {
  const t = task({
    steps: [step({ started_at: 0, ended_at: 10 }), step({ kind: 'fix_checks', started_at: 50 })],
    check_rounds: [
      { after: 1, head: null, started_at: 10, ended_at: null, state: 'failed', done: 1, total: 1, failed: [] },
    ],
  });
  const ci = taskSegments(t, 100).find((s) => s.role === 'ci');
  expect([ci?.start, ci?.end]).toEqual([10, 50]);
  expect(taskSegments(t, 100).find((s) => s.step?.kind === 'fix_checks')?.role).toBe('fix');
});

test('active time collapses idle spans over the threshold into breaks', () => {
  const night = 12 * 3600;
  const t = task({
    phase: 'done',
    finished_at: night + 400,
    steps: [step({ started_at: 0, ended_at: 100 }), step({ kind: 'review', stage: 0, started_at: night, ended_at: night + 100 })],
    merge_requested_at: night + 100,
    merge_duration: 300,
  });
  const segments = taskSegments(t, night + 1000);
  const wall = timeScale(segments, 'wall');
  expect(wall.breaks).toEqual([]);
  expect(wall.x(night)).toBeCloseTo(night / (night + 400));
  const active = timeScale(segments, 'active');
  // The night; the merge queue's 5 minutes don't pass the threshold.
  expect(active.breaks.map((b) => [b.start, b.end])).toEqual([[100, night]]);
  expect(night + 400 - (night + 100)).toBe(BREAK_THRESHOLD);
  expect(active.x(0)).toBe(0);
  expect(active.x(night + 400)).toBeCloseTo(1);
  // The first step takes its share of the 500 s kept, less the break's width.
  expect(active.x(100)).toBeCloseTo((100 / 500) * (1 - BREAK_PX / DEFAULT_WIDTH));
  expect(active.x(night) - active.x(100)).toBeLessThan(0.05);
  // Monotonic through the break.
  expect(active.x(night / 2)).toBeGreaterThan(active.x(100));
  expect(active.x(night / 2)).toBeLessThan(active.x(night));
  expect(ticks(active).length).toBeGreaterThanOrEqual(1);
});

test('wall-clock ticks mark day boundaries', () => {
  const start = new Date(2026, 11, 5, 20).getTime() / 1000;
  const scale = timeScale(
    taskSegments(task({ created_at: start, steps: [step({ started_at: start + 60 })] }), start + 8 * 3600),
    'wall',
  );
  const days = ticks(scale).filter((t) => t.day);
  expect(days.map((t) => t.time)).toEqual([new Date(2026, 11, 6).getTime() / 1000]);
});

test('filters by number, title, repository, and branch', () => {
  const t = task({ id: 12 });
  const workspace = { repo_name: 'btmux', branch: '50-task-timeline' } as Workspace;
  expect(matchesTaskFilter(t, workspace, '')).toBe(true);
  expect(matchesTaskFilter(t, workspace, '#12')).toBe(true);
  expect(matchesTaskFilter(t, workspace, '12')).toBe(true);
  expect(matchesTaskFilter(t, workspace, '1')).toBe(false);
  expect(matchesTaskFilter(t, workspace, 'timeline btmux')).toBe(true);
  expect(matchesTaskFilter(t, workspace, '50-task')).toBe(true);
  expect(matchesTaskFilter(t, workspace, 'login')).toBe(false);
});

test('filters by epic', () => {
  const t = task({ id: 12, epic: 3 });
  expect(matchesTaskFilter(t, null, 'E3')).toBe(true);
  expect(matchesTaskFilter(t, null, 'e3 timeline')).toBe(true);
  expect(matchesTaskFilter(t, null, 'E4')).toBe(false);
  expect(matchesTaskFilter(task({ id: 12 }), null, 'E3')).toBe(false);
});

test('a long merge queue keeps a break of its own', () => {
  const t = task({
    phase: 'done',
    finished_at: 20_000,
    steps: [step({ started_at: 0, ended_at: 100 })],
    merge_requested_at: 10_000,
    merge_duration: 10_000,
  });
  const scale = timeScale(taskSegments(t, 30_000), 'active');
  expect(scale.breaks.map((b) => [b.start, b.end])).toEqual([
    [100, 10_000],
    [10_000, 20_000],
  ]);
  expect(scale.x(20_000) - scale.x(10_000)).toBeCloseTo(BREAK_PX / DEFAULT_WIDTH);
});

test('a merged task keeps its request; one saved before that ends its queue when it finished', () => {
  const steps = [step({ started_at: 0, ended_at: 100 })];
  const kept = task({ phase: 'merged', steps, merge_requested_at: 200, merge_duration: 50 });
  expect(taskSegments(kept, 1000).filter((s) => s.role === 'merge').map((s) => [s.start, s.end])).toEqual([[200, 250]]);
  const saved = task({ phase: 'done', finished_at: 400, steps, merge_requested_at: null, merge_duration: 50 });
  expect(taskSegments(saved, 1000).filter((s) => s.role === 'merge').map((s) => [s.start, s.end])).toEqual([[350, 400]]);
  // Never before the work it follows.
  const long = task({ phase: 'done', finished_at: 400, steps, merge_requested_at: null, merge_duration: 1000 });
  expect(taskSegments(long, 1000).filter((s) => s.role === 'merge').map((s) => [s.start, s.end])).toEqual([[100, 400]]);
});

test("a task's wait doesn't collapse another task's work, and a long setup collapses", () => {
  const hour = 3600;
  const waiting = task({
    id: 1,
    steps: [step({ started_at: 0, ended_at: 2 * hour, waits: [{ since: 100, until: 2 * hour - 100, reason: 'question' }] })],
  });
  const working = task({ id: 2, created_at: 0, steps: [step({ started_at: 50, ended_at: 2 * hour })] });
  const scale = timeScale([...taskSegments(waiting, 3 * hour), ...taskSegments(working, 3 * hour)], 'active');
  expect(scale.breaks).toEqual([]);
  // A draft started a day after it was created.
  const late = task({ created_at: 0, steps: [step({ started_at: 24 * hour, ended_at: 24 * hour + 600 })] });
  const lateScale = timeScale(taskSegments(late, 25 * hour), 'active');
  expect(lateScale.breaks.map((b) => [b.start, b.end])).toEqual([[0, 24 * hour]]);
});

test('ticks: active time ends at the end; short spans get their start; many days are thinned', () => {
  const plain = timeScale(taskSegments(task({ steps: [step({ started_at: 0, ended_at: 600 })] }), 600), 'active');
  expect(ticks(plain).map((t) => t.at)).toEqual([0, 1]);
  const start = new Date(2026, 11, 5, 12, 0, 10).getTime() / 1000;
  const short = timeScale(taskSegments(task({ created_at: start, steps: [step({ started_at: start + 5 })] }), start + 30), 'wall');
  expect(ticks(short).length).toBeGreaterThanOrEqual(1);
  const month = timeScale(
    taskSegments(task({ created_at: start, steps: [step({ started_at: start + 60 })] }), start + 90 * 86400),
    'wall',
  );
  const days = ticks(month).filter((t) => t.day);
  expect(days.length).toBeLessThanOrEqual(6);
  expect(days[days.length - 1].time).toBeGreaterThan(start + 60 * 86400);
});

test("a restarted step's attempt without telemetry has no usage, and an open round stops at the next step's first attempt", () => {
  const restarted = task({
    steps: [
      step({ started_at: 0, ended_at: 10 }),
      step({
        kind: 'fix_checks',
        started_at: 80,
        usage: usage(100),
        attempts: [{ started_at: 40, ended_at: 70, pane_id: null, usage: usage(100), model_window: null }],
      }),
    ],
    check_rounds: [
      { after: 1, head: null, started_at: 10, ended_at: null, state: 'failed', done: 1, total: 1, failed: [] },
    ],
  });
  const segments = taskSegments(restarted, 100);
  expect(segments.find((s) => s.step?.kind === 'fix_checks' && !s.faded)?.usage).toBeNull();
  const ci = segments.find((s) => s.role === 'ci');
  expect([ci?.start, ci?.end]).toEqual([10, 40]);
});

/** Tasks over `days` days, a few a day, each an hour's work with idle gaps between them. */
function manyDays(days: number) {
  const start = new Date(2026, 11, 1, 9).getTime() / 1000;
  const tasks: Task[] = [];
  for (let d = 0; d < days; d++) {
    for (let i = 0; i < 4; i++) {
      const at = start + d * 86400 + i * 2 * 3600;
      tasks.push(
        task({
          id: tasks.length + 1,
          created_at: at,
          phase: 'done',
          finished_at: at + 3600,
          steps: [step({ started_at: at, ended_at: at + 1800 }), step({ kind: 'review', stage: 0, started_at: at + 1800, ended_at: at + 3600 })],
        }),
      );
    }
  }
  return tasks;
}

test('breaks are limited by width, and each run of work keeps a minimum width', () => {
  const tasks = manyDays(4);
  const segments = tasks.flatMap((t) => taskSegments(t, 0));
  for (const width of [320, 351, 1000]) {
    const scale = timeScale(segments, 'active', width);
    expect(scale.breaks.length).toBeLessThanOrEqual(maxBreaks(width));
    expect(maxBreaks(351)).toBeLessThanOrEqual(8);
    // The longest gaps, the nights, are kept first.
    expect(scale.breaks.filter((b) => b.end - b.start > 12 * 3600).length).toBe(3);
    // Every task's work is at least MIN_RUN_PX wide where it ran in its own run.
    const runs = [scale.start, ...scale.breaks.flatMap((b) => [b.start, b.end]), scale.end];
    for (let i = 0; i < runs.length; i += 2) {
      if (runs[i + 1] > runs[i]) expect((scale.x(runs[i + 1]) - scale.x(runs[i])) * width).toBeGreaterThanOrEqual(MIN_RUN_PX - 0.01);
    }
    // Breaks never fall on work.
    for (const b of scale.breaks) {
      for (const s of segments.filter((s) => s.role !== 'setup')) expect(s.end <= b.start || s.start >= b.end).toBe(true);
    }
    // Monotonic, from 0 to 1.
    expect(scale.x(scale.start)).toBe(0);
    expect(scale.x(scale.end)).toBeCloseTo(1);
    const times = segments.flatMap((s) => [s.start, s.end]).sort((a, b) => a - b);
    times.slice(1).forEach((t, i) => expect(scale.x(t)).toBeGreaterThanOrEqual(scale.x(times[i])));
  }
});

test("a short gap in a long run isn't collapsed: it takes less room than a break", () => {
  const t = task({
    phase: 'done',
    finished_at: 10 * 3600,
    steps: [step({ started_at: 0, ended_at: 5 * 3600 }), step({ kind: 'review', stage: 0, started_at: 5 * 3600 + 400, ended_at: 10 * 3600 })],
  });
  expect(timeScale(taskSegments(t, 0), 'active', 351).breaks).toEqual([]);
});

test('a break shows on rows whose task ran across it', () => {
  const tasks = manyDays(2);
  const scale = timeScale(
    tasks.flatMap((t) => taskSegments(t, 0)),
    'active',
    351,
  );
  const night = scale.breaks.find((b) => b.end - b.start > 12 * 3600)!;
  expect(tasks.filter((t) => spansBreak(taskSegments(t, 0), night))).toEqual([]);
  const long = task({ created_at: night.start - 60, phase: 'done', finished_at: night.end + 60, steps: [step({ started_at: night.start - 60, ended_at: night.end + 60 })] });
  expect(spansBreak(taskSegments(long, 0), night)).toBe(true);
});

test("tick labels don't overlap, and carry the date only where the day changes", () => {
  const segments = manyDays(4).flatMap((t) => taskSegments(t, 0));
  for (const mode of ['active', 'wall'] as const) {
    for (const width of [320, 351, 800]) {
      const marks = ticks(timeScale(segments, mode, width), width);
      expect(marks.length).toBeGreaterThanOrEqual(2);
      const extents = marks.map((m) => labelExtent(m.at, m.label, width)).sort((a, b) => a[0] - b[0]);
      extents.slice(1).forEach((e, i) => expect(e[0]).toBeGreaterThanOrEqual(extents[i][1]));
      if (mode === 'active') {
        const days = marks.map((m) => new Date(m.time * 1000).toDateString());
        marks.forEach((m, i) => expect(m.label.includes(' ') && /[A-Za-z]{3}/.test(m.label)).toBe(i === 0 || days[i] !== days[i - 1]));
      }
    }
  }
});

/** Runs `f` with the local time zone set to `tz`. */
function inZone(tz: string, f: () => void) {
  const saved = process.env.TZ;
  process.env.TZ = tz;
  try {
    f();
  } finally {
    if (saved === undefined) delete process.env.TZ;
    else process.env.TZ = saved;
  }
}

const local = (y: number, m: number, d: number, h = 0, min = 0) => new Date(y, m, d, h, min).getTime() / 1000;

test('days are local calendar days, 23 or 25 hours long across DST changes', () => {
  inZone('America/New_York', () => {
    // Spring forward on Mar 8, 2026; fall back on Nov 1, 2026.
    const spring = local(2026, 2, 8);
    expect(nextDay(spring) - spring).toBe(23 * 3600);
    const fall = local(2026, 10, 1);
    expect(nextDay(fall) - fall).toBe(25 * 3600);
    expect(dayStart(local(2026, 10, 1, 23, 30))).toBe(fall);
    expect(dayStart(nextDay(fall))).toBe(nextDay(fall));
    expect(spanDays(local(2026, 10, 1, 22), local(2026, 10, 3, 1))).toEqual([fall, nextDay(fall), nextDay(nextDay(fall))]);
    // Ending exactly at midnight stays in its day; an instant at midnight is in the day it starts.
    expect(spanDays(local(2026, 10, 1, 22), nextDay(fall))).toEqual([fall]);
    expect(spanDays(nextDay(fall), nextDay(fall))).toEqual([nextDay(fall)]);
  });
  inZone('Europe/Berlin', () => {
    const day = local(2026, 9, 25);
    expect(nextDay(day) - day).toBe(25 * 3600);
  });
  // Where clocks skip midnight, the day starts at 1:00, and paging still lands on day starts.
  inZone('America/Santiago', () => {
    const before = local(2026, 8, 5);
    const skipped = nextDay(before);
    expect(new Date(skipped * 1000).getHours()).toBe(1);
    expect(dayStart(local(2026, 8, 6, 12))).toBe(skipped);
    expect(nextDay(skipped) - skipped).toBe(23 * 3600);
    expect(spanDays(before + 3600, nextDay(skipped) + 3600)).toEqual([before, skipped, nextDay(skipped)]);
  });
});

test('a task across midnight is on both days, clipped to each, and marked where it continues', () => {
  inZone('Europe/Berlin', () => {
    // Over the night clocks go back, Oct 25, 2026.
    const start = local(2026, 9, 24, 22);
    const end = local(2026, 9, 25, 4);
    const t = task({
      created_at: start,
      phase: 'done',
      finished_at: end,
      steps: [step({ started_at: start, ended_at: end })],
    });
    const segments = taskSegments(t, end);
    const first = local(2026, 9, 24);
    const second = nextDay(first);
    const index = dayIndex([segments]);
    expect(indexDays(index, end + 86400 * 5)).toEqual([first, second]);
    expect(onDay(index.tasks[0], first, end)).toBe(true);
    expect(onDay(index.tasks[0], second, end)).toBe(true);
    expect(onDay(index.tasks[0], nextDay(second), end)).toBe(false);

    const before = clipToDay(segments, first).find((s) => s.step)!;
    expect(before.start).toBe(start);
    expect(before.end).toBe(second);
    expect(continuesBefore(before)).toBe(false);
    expect(continuesAfter(before)).toBe(true);
    expect(before.whole).toEqual({ start, end });
    const after = clipToDay(segments, second).find((s) => s.step)!;
    expect(after.start).toBe(second);
    expect(after.end).toBe(end);
    expect(continuesBefore(after)).toBe(true);
    expect(continuesAfter(after)).toBe(false);
    // Five hours to 4:00: the clock went back an hour at 3:00.
    expect(after.end - after.start).toBe(5 * 3600);
    // The axis fits the day's part.
    const scale = timeScale(clipToDay(segments, second), 'wall');
    expect(scale.start).toBe(second);
    expect(scale.end).toBe(end);
    // Within a day, nothing is cut.
    expect(clipToDay(segments, first).every((s) => s.start >= first && s.end <= second)).toBe(true);
    expect(clipToDay(segments, nextDay(second))).toEqual([]);
  });
});

test("a running task's days follow the clock, and drafts are on no day", () => {
  inZone('America/New_York', () => {
    const start = local(2026, 11, 1, 20);
    const running = task({ id: 2, created_at: start, phase: 'implementing', steps: [step({ started_at: start })] });
    // Indexed once, an hour in.
    const index = dayIndex([taskSegments(running, start + 3600), taskSegments(task({ phase: 'draft' }), start)]);
    expect(index.tasks[1]).toEqual({ days: new Set(), openFrom: null });
    expect(index.openFrom).toBe(start);
    const later = local(2026, 11, 3, 9);
    expect(indexDays(index, later)).toEqual([local(2026, 11, 1), local(2026, 11, 2), local(2026, 11, 3)]);
    expect(onDay(index.tasks[0], local(2026, 11, 3), later)).toBe(true);
    expect(onDay(index.tasks[0], local(2026, 11, 3), start + 3600)).toBe(false);
  });
});

test('paging skips days without tasks and stops at either end', () => {
  const days = manyDays(3)
    .filter((_, i) => i < 4 || i >= 8)
    .map((t) => taskSegments(t, 0));
  const all = indexDays(dayIndex(days), 0);
  const [d1, d3] = [dayStart(local(2026, 11, 1, 9)), dayStart(local(2026, 11, 3, 9))];
  expect(all).toEqual([d1, d3]);
  expect(adjacentDay(all, d3, -1)).toBe(d1);
  expect(adjacentDay(all, d1, -1)).toBe(null);
  expect(adjacentDay(all, d1, 1)).toBe(d3);
  expect(adjacentDay(all, d3, 1)).toBe(null);
  // A day the filter emptied gives way to the nearest, the earlier on a tie.
  expect(nearestDay(all, d1)).toBe(d1);
  expect(nearestDay(all, nextDay(d1))).toBe(d1);
  expect(nearestDay(all, nextDay(d3))).toBe(d3);
  expect(nearestDay([], d1)).toBe(null);
});

test('day labels', () => {
  const now = local(2026, 11, 6, 15);
  expect(dayLabel(local(2026, 11, 6), now)).toBe('Today');
  expect(dayLabel(local(2026, 11, 5), now)).toBe('Yesterday');
  const older = dayLabel(local(2026, 11, 3), now);
  expect(older).toMatch(/Thu/);
  expect(older).not.toMatch(/2026/);
  expect(dayLabel(local(2025, 11, 3), now)).toMatch(/2025/);
});

test('with no work at all, active time is linear rather than all breaks', () => {
  // Stuck in setup for 20 minutes.
  const setup = task({ phase: 'setup', created_at: 0 });
  const scale = timeScale(taskSegments(setup, 1200), 'active', 351);
  expect(scale.breaks).toEqual([]);
  expect(scale.x(scale.end)).toBe(1);
  expect(scale.x(600)).toBeCloseTo(0.5);
  // A step waited on for its whole length.
  const waited = task({
    steps: [step({ started_at: 0, ended_at: 3600, waits: [{ since: 0, until: 3600, reason: 'question' }] })],
  });
  const waitScale = timeScale(taskSegments(waited, 3600), 'active', 351);
  expect(waitScale.breaks).toEqual([]);
  expect(waitScale.x(waitScale.end)).toBe(1);
});

test('tick labels stay inside the track', () => {
  const start = new Date(2026, 11, 1, 0, 25).getTime() / 1000;
  const spans = [6 * 3600, 40 * 3600, 79 * 3600, 3 * 86400];
  for (const span of spans) {
    const t = task({ created_at: start, phase: 'done', finished_at: start + span, steps: [step({ started_at: start, ended_at: start + span })] });
    for (const mode of ['active', 'wall'] as const) {
      for (const width of [320, 351, 800]) {
        for (const m of ticks(timeScale(taskSegments(t, 0), mode, width), width)) {
          const [a, b] = labelExtent(m.at, m.label, width);
          expect(a).toBeGreaterThanOrEqual(0);
          expect(b).toBeLessThanOrEqual(width + 1e-9);
        }
      }
    }
  }
});

test('a wall-clock span crossing one midnight keeps round times on a phone', () => {
  const start = new Date(2026, 11, 1, 0, 25).getTime() / 1000;
  const t = task({ created_at: start, phase: 'done', finished_at: start + 40 * 3600, steps: [step({ started_at: start, ended_at: start + 40 * 3600 })] });
  const marks = ticks(timeScale(taskSegments(t, 0), 'wall', 351), 351);
  expect(marks.filter((m) => m.day).length).toBe(1);
  expect(marks.filter((m) => !m.day).length).toBeGreaterThanOrEqual(1);
});

test('a span of more than 4,000 days keeps its newest days, finished or running', () => {
  inZone('UTC', () => {
    const start = Date.UTC(2015, 0, 1) / 1000;
    const end = Date.UTC(2026, 11, 6, 12) / 1000;
    const last = Date.UTC(2026, 11, 6) / 1000;
    const done = task({ created_at: start, phase: 'done', finished_at: end, steps: [step({ started_at: start, ended_at: end })] });
    const finished = indexDays(dayIndex([taskSegments(done, end)]), end);
    expect(finished.length).toBeGreaterThan(4000);
    expect(finished[finished.length - 1]).toBe(last);
    const running = task({ created_at: start, phase: 'implementing', steps: [step({ started_at: start })] });
    const index = dayIndex([taskSegments(running, start + 60)]);
    const days = indexDays(index, end);
    expect(days[days.length - 1]).toBe(last);
    // Any time in the day gives the same days.
    expect(indexDays(index, last)).toEqual(days);
  });
});
