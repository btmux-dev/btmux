import type { AgentUsage, ChecksRound, Step, TaskView as Task, Wait } from '../generated/protocol';
import { ATTENTION_LABELS, stepLabel } from './tasks';

/** What a timeline segment shows, colored by role rather than stage. */
export type SegmentRole = 'blocked' | 'setup' | 'plan' | 'implement' | 'review' | 'fix' | 'ci' | 'waiting' | 'merge';

export const ROLE_LABELS: Record<SegmentRole, string> = {
  blocked: 'Waiting on tasks',
  setup: 'Setup',
  plan: 'Planning',
  implement: 'Implementing',
  review: 'Reviewing',
  fix: 'Fixing',
  ci: 'CI checks',
  waiting: 'Waiting on you',
  merge: 'Merge queue',
};

/** Legend order, which is also the order of the categorical colors. */
export const ROLES: SegmentRole[] = [
  'blocked',
  'setup',
  'plan',
  'implement',
  'review',
  'fix',
  'ci',
  'waiting',
  'merge',
];

export function stepRole(kind: Step['kind']): SegmentRole {
  switch (kind) {
    case 'plan':
    case 'plan_review':
    case 'revise':
      return 'plan';
    case 'implement':
      return 'implement';
    case 'review':
    case 'self_review':
      return 'review';
    case 'fix':
    case 'fix_checks':
    case 'resolve_conflicts':
      return 'fix';
  }
}

export interface Segment {
  /** The task's number. */
  task: number;
  role: SegmentRole;
  /** Unix seconds; `end` is `now` for what still runs. */
  start: number;
  end: number;
  /** Still running, so its end moves with the clock. */
  open: boolean;
  /** Waits are drawn over the step or round they happened in. */
  overlay: boolean;
  /** A restarted attempt. */
  faded: boolean;
  /** Which restarted attempt, from 1. */
  attempt: number | null;
  /** The step's index in `task.steps`. */
  stepIndex: number | null;
  step: Step | null;
  /** What this attempt used, if known. */
  usage: AgentUsage | null;
  wait: Wait | null;
  round: ChecksRound | null;
  /** The tasks a `blocked` segment waited for. */
  after: number[] | null;
  /** Its span before clipping to a day, when it runs into the day before or after. */
  whole: { start: number; end: number } | null;
}

const segment = (role: SegmentRole, start: number, end: number | null, now: number, extra: Partial<Segment> = {}) => ({
  task: 0,
  role,
  start,
  end: Math.max(start, end ?? now),
  open: end == null,
  overlay: false,
  faded: false,
  attempt: null,
  stepIndex: null,
  step: null,
  usage: null,
  wait: null,
  round: null,
  after: null,
  whole: null,
  ...extra,
});

/** `a` minus `b`, for the current attempt's share of a step's usage; cost only when both report it. */
function subtractUsage(a: AgentUsage | null, b: (AgentUsage | null)[]): AgentUsage | null {
  if (!a) return null;
  const rest = b.filter((u): u is AgentUsage => !!u);
  const minus = (key: Exclude<keyof AgentUsage, 'cost_usd'>) =>
    Math.max(0, a[key] - rest.reduce((sum, u) => sum + u[key], 0));
  const costs = rest.map((u) => u.cost_usd);
  const left: AgentUsage = {
    input_tokens: minus('input_tokens'),
    output_tokens: minus('output_tokens'),
    cached_tokens: minus('cached_tokens'),
    cache_write_tokens: minus('cache_write_tokens'),
    reasoning_tokens: minus('reasoning_tokens'),
    requests: minus('requests'),
    tool_calls: minus('tool_calls'),
    duration_ms: minus('duration_ms'),
    cost_usd:
      a.cost_usd == null || costs.some((c) => c == null)
        ? null
        : Math.max(0, a.cost_usd - costs.reduce<number>((sum, c) => sum + (c ?? 0), 0)),
  };
  // Nothing reported since the restart reads as no telemetry, not as zeros.
  const { cost_usd, ...counts } = left;
  return Object.values(counts).every((v) => v === 0) && !cost_usd ? null : left;
}

/** Whether the task's row moves with the clock: it started and hasn't finished. */
export const isLive = (task: Task) => task.finished_at == null && task.phase !== 'draft';

/** When the task stops moving: when it finished, else now. */
const taskEnd = (task: Task, now: number) => task.finished_at ?? now;

/** Whether the timeline has anything to show for the task: drafts haven't started. */
export const hasTimeline = (task: Task) => task.phase !== 'draft';

/**
 * The task's segments, from its own record: waiting on its dependencies,
 * setup, step attempts and waits, checks, and the merge queue.
 */
export function taskSegments(task: Task, now: number): Segment[] {
  if (!hasTimeline(task)) return [];
  const end = taskEnd(task, now);
  const fin = task.finished_at;
  const segments: Segment[] = [];
  // Blocked at most once per start, from it: until its dependencies were met, it was canceled, or now.
  const { blocked } = task;
  if (blocked) {
    const stop = blocked.until ?? (task.phase === 'blocked' ? null : fin);
    segments.push(segment('blocked', task.created_at, stop, now, { after: blocked.after }));
  }
  // Canceled while blocked: setup never ran.
  const setUp = !blocked || blocked.until != null;
  const setupFrom = blocked?.until ?? task.created_at;
  const firstStart = task.steps.length
    ? Math.min(...task.steps.flatMap((s) => [s.started_at, ...s.attempts.map((a) => a.started_at)]))
    : null;
  if (firstStart != null) segments.push(segment('setup', setupFrom, firstStart, now));
  else if (setUp && (task.phase === 'setup' || fin != null)) segments.push(segment('setup', setupFrom, fin, now));
  task.steps.forEach((step, stepIndex) => {
    const role = stepRole(step.kind);
    step.attempts.forEach((attempt, index) => {
      segments.push(
        segment(role, attempt.started_at, attempt.ended_at, now, {
          faded: true,
          attempt: index + 1,
          stepIndex,
          step,
          usage: attempt.usage,
        }),
      );
    });
    if (step.launched) {
      segments.push(
        segment(role, step.started_at, step.ended_at ?? fin, now, {
          stepIndex,
          step,
          usage: step.attempts.length
            ? subtractUsage(
                step.usage,
                step.attempts.map((a) => a.usage),
              )
            : step.usage,
        }),
      );
    }
    for (const wait of step.waits) {
      segments.push(segment('waiting', wait.since, wait.until ?? fin, now, { overlay: true, stepIndex, step, wait }));
    }
  });
  for (const round of task.check_rounds) {
    // A round left open by a later step ends where that step starts.
    const next = task.steps[round.after];
    const nextStart = next && Math.min(next.started_at, ...next.attempts.map((a) => a.started_at));
    const stop = round.ended_at ?? (next ? Math.max(round.started_at, nextStart!) : fin);
    segments.push(segment('ci', round.started_at, stop, now, { round }));
  }
  if (task.merge_requested_at != null) {
    const stop = task.merge_duration != null ? task.merge_requested_at + task.merge_duration : fin;
    segments.push(segment('merge', task.merge_requested_at, stop, now));
  } else if (task.merge_duration != null && fin != null) {
    // Saved before merges kept their request: placed to end when the task did, after everything else.
    const prior = Math.max(task.created_at, ...segments.map((s) => s.end));
    segments.push(segment('merge', Math.min(fin, Math.max(prior, fin - task.merge_duration)), fin, now));
  }
  for (const wait of task.waits) {
    segments.push(segment('waiting', wait.since, wait.until ?? fin, now, { overlay: true, wait }));
  }
  for (const s of segments) {
    s.task = task.id;
    // Nothing runs past the task's end.
    if (s.end > end) s.end = Math.max(s.start, end);
  }
  return segments;
}

/** A short name for the segment: "Review 1", "Review 1 · attempt 1", "CI", "Waiting on you". */
export function segmentName(segment: Segment): string {
  if (segment.wait) return ROLE_LABELS.waiting;
  if (segment.step) return stepLabel(segment.step) + (segment.attempt ? ` · restarted attempt ${segment.attempt}` : '');
  return ROLE_LABELS[segment.role];
}

/** Why the task waited, for a wait segment. */
export const waitReason = (wait: Wait) => ATTENTION_LABELS[wait.reason];

/**
 * Time spans [start, end] where agents or checks were at work. A wait cuts
 * out only its own task's work. Waiting on dependencies and setup aren't work.
 */
function busySpans(segments: Segment[]): [number, number][] {
  const busy: [number, number][] = [];
  const waitsOf = new Map<number, Segment[]>();
  for (const w of segments) {
    if (w.role === 'waiting') waitsOf.set(w.task, [...(waitsOf.get(w.task) ?? []), w]);
  }
  for (const s of segments) {
    if (s.role === 'waiting' || s.role === 'merge' || s.role === 'setup' || s.role === 'blocked') continue;
    const waits = waitsOf.get(s.task) ?? [];
    // Cut out the waits.
    let pieces: [number, number][] = [[s.start, s.end]];
    for (const w of waits) {
      pieces = pieces.flatMap(([a, b]): [number, number][] => {
        if (w.end <= a || w.start >= b) return [[a, b]];
        return [
          [a, Math.min(b, w.start)],
          [Math.max(a, w.end), b],
        ].filter(([x, y]) => y > x) as [number, number][];
      });
    }
    busy.push(...pieces);
  }
  return merge(busy);
}

function merge(spans: [number, number][]): [number, number][] {
  const sorted = [...spans].sort((a, b) => a[0] - b[0]);
  const out: [number, number][] = [];
  for (const [a, b] of sorted) {
    const last = out[out.length - 1];
    if (last && a <= last[1]) last[1] = Math.max(last[1], b);
    else out.push([a, b]);
  }
  return out;
}

export type TimeMode = 'active' | 'wall';

/** Idle spans no longer than this never collapse in active time. */
export const BREAK_THRESHOLD = 5 * 60;
/** A break's width on the track, in pixels. */
export const BREAK_PX = 10;
/** The narrowest a run of work between breaks is drawn, in pixels. */
export const MIN_RUN_PX = 24;
/** The track width assumed until it is measured. */
export const DEFAULT_WIDTH = 600;

/** At most this many breaks: one per this many pixels of track, from 1 to 10. */
export const maxBreaks = (width: number) => Math.min(10, Math.max(1, Math.floor(width / 48)));

export interface Break {
  /** Unix seconds of the idle span. */
  start: number;
  end: number;
  /** Where it's drawn, 0 to 1: its center and width. */
  at: number;
  width: number;
}

/** Maps time onto 0–1 along the track; in active time, long idle spans are collapsed to break marks. */
export interface TimeScale {
  mode: TimeMode;
  start: number;
  end: number;
  x: (time: number) => number;
  breaks: Break[];
}

/** Piecewise linear: `knots` are [time, position] pairs, both increasing. */
function piecewise(knots: [number, number][]): (time: number) => number {
  return (t) => {
    if (t <= knots[0][0]) return knots[0][1];
    for (let i = 1; i < knots.length; i++) {
      const [t1, x1] = knots[i];
      if (t <= t1) {
        const [t0, x0] = knots[i - 1];
        return t1 === t0 ? x1 : x0 + ((t - t0) / (t1 - t0)) * (x1 - x0);
      }
    }
    return knots[knots.length - 1][1];
  };
}

/** Widths for `durations` summing to `total`, proportional but none nonzero below `min` (water-filling). */
function fillWidths(durations: number[], total: number, min: number): number[] {
  const live = durations.filter((d) => d > 0).length;
  if (!live) return durations.map(() => 0);
  if (live * min >= total) return durations.map((d) => (d > 0 ? total / live : 0));
  const pinned = new Set<number>();
  for (;;) {
    const free = durations.reduce((sum, d, i) => sum + (pinned.has(i) ? 0 : d), 0);
    const room = total - pinned.size * min;
    const next = durations.findIndex((d, i) => d > 0 && !pinned.has(i) && (d / free) * room < min);
    if (next < 0) return durations.map((d, i) => (pinned.has(i) ? min : d > 0 ? (d / free) * room : 0));
    pinned.add(next);
  }
}

/**
 * A scale covering every segment given, from its first start to its last end,
 * for a track `width` pixels wide. In active time, the longest idle spans
 * collapse to breaks, as many as the width has room for, and only those that
 * would otherwise take more room than a break; each run of work between them
 * keeps a minimum width.
 */
export function timeScale(segments: Segment[], mode: TimeMode, width = DEFAULT_WIDTH): TimeScale {
  const start = segments.length ? Math.min(...segments.map((s) => s.start)) : 0;
  const end = Math.max(start + 1, ...segments.map((s) => s.end));
  if (mode === 'wall') return { mode, start, end, x: (t) => (t - start) / (end - start), breaks: [] };
  width = Math.max(width, 1);
  // Idle spans: what no busy span covers, inside [start, end].
  const busy = busySpans(segments);
  const idle: [number, number][] = [];
  let cursor = start;
  for (const [a, b] of busy) {
    if (a > cursor) idle.push([cursor, a]);
    cursor = Math.max(cursor, b);
  }
  if (end > cursor) idle.push([cursor, end]);
  // Split at waits, merge queues, and blocks, so each long one keeps a break of its own rather than vanishing in a gap.
  const cuts = segments
    .filter((s) => s.role === 'waiting' || s.role === 'merge' || s.role === 'blocked')
    .flatMap((s) => [s.start, s.end]);
  const pieces = idle.flatMap(([a, b]) => {
    const inside = [...new Set(cuts.filter((t) => t > a && t < b))].sort((x, y) => x - y);
    const bounds = [a, ...inside, b];
    return bounds.slice(1).map((t, i): [number, number] => [bounds[i], t]);
  });
  const breakFrac = BREAK_PX / width;
  // The longest, as many as fit.
  let long = pieces
    .filter(([a, b]) => b - a > BREAK_THRESHOLD)
    .sort((p, q) => q[1] - q[0] - (p[1] - p[0]))
    .slice(0, maxBreaks(width));
  // Drop those that would take less room uncollapsed than collapsed; each dropped one shrinks the rest.
  for (;;) {
    const kept = end - start - long.reduce((sum, [a, b]) => sum + (b - a), 0);
    const shortest = long[long.length - 1];
    if (!shortest) break;
    const g = shortest[1] - shortest[0];
    // Uncollapsed, it shares the room its own break frees.
    const room = 1 - (long.length - 1) * breakFrac;
    if (kept > 0 && (g / (kept + g)) * room > breakFrac) break;
    long = long.slice(0, -1);
  }
  long.sort((p, q) => p[0] - q[0]);
  // Runs of time between breaks, each at least MIN_RUN_PX wide.
  const bounds = [start, ...long.flat(), end];
  const runs: [number, number][] = [];
  for (let i = 0; i < bounds.length; i += 2) runs.push([bounds[i], bounds[i + 1]]);
  const widths = fillWidths(
    runs.map(([a, b]) => b - a),
    1 - long.length * breakFrac,
    MIN_RUN_PX / width,
  );
  const knots: [number, number][] = [[start, 0]];
  let pos = 0;
  runs.forEach(([, b], i) => {
    pos += widths[i];
    knots.push([b, pos]);
    const gap = long[i];
    if (gap) {
      pos += breakFrac;
      knots.push([gap[1], pos]);
    }
  });
  const x = piecewise(knots);
  return {
    mode,
    start,
    end,
    x,
    breaks: long.map(([a, b]) => ({ start: a, end: b, at: (x(a) + x(b)) / 2, width: x(b) - x(a) })),
  };
}

/** Whether the segments run across `b`, so the break belongs on their row. */
export function spansBreak(segments: Segment[], b: Break): boolean {
  return segments.some((s) => s.start <= b.start) && segments.some((s) => s.end >= b.end);
}

export interface Tick {
  at: number;
  time: number;
  label: string;
  /** A day boundary rather than a time of day. */
  day: boolean;
  /** How the label sits on its tick, so it stays inside the track. */
  align: LabelAlign;
}

export type LabelAlign = 'start' | 'center' | 'end';

type Mark = Omit<Tick, 'align'>;

const TICK_STEPS = [60, 300, 900, 1800, 3600, 3 * 3600, 6 * 3600, 12 * 3600, 86400, 2 * 86400, 7 * 86400];

const clock = (time: number) => new Date(time * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
const date = (time: number) => new Date(time * 1000).toLocaleDateString([], { month: 'short', day: 'numeric' });

/** Local midnights after `start` up to `end`, in Unix seconds (at most about ten years' worth). */
export function dayBoundaries(start: number, end: number): number[] {
  const out: number[] = [];
  const day = new Date(start * 1000);
  day.setHours(24, 0, 0, 0);
  while (day.getTime() / 1000 <= end && out.length < 4000) {
    out.push(day.getTime() / 1000);
    day.setDate(day.getDate() + 1);
  }
  return out;
}

/** A label's width in pixels, at about the width of a tabular digit, for the supporting text size. */
export const CHAR_PX = 7.5;
/** Space kept between labels, in pixels. */
const LABEL_GAP = 12;

/** Centered on its tick, unless that would cross an edge of the track: then from or to it. */
export function labelAlign(at: number, label: string, width: number): LabelAlign {
  const w = label.length * CHAR_PX;
  const px = at * width;
  if (px - w / 2 < 0) return 'start';
  if (px + w / 2 > width) return 'end';
  return 'center';
}

/** A label's extent in pixels, as `Axis` places it. */
export function labelExtent(at: number, label: string, width: number): [number, number] {
  const w = label.length * CHAR_PX;
  const px = at * width;
  const align = labelAlign(at, label, width);
  if (align === 'start') return [px, px + w];
  if (align === 'end') return [px - w, px];
  return [px - w / 2, px + w / 2];
}

const collides = (a: [number, number], b: [number, number]) => a[0] < b[1] + LABEL_GAP && b[0] < a[1] + LABEL_GAP;

/**
 * Axis ticks for a track `width` pixels wide, with no two labels overlapping.
 * In wall-clock time: day boundaries, then round times between them. In
 * active time: the start, each run after a break, and the end; a label has the
 * date where the day differs from the label before it.
 */
export function ticks(scale: TimeScale, width = DEFAULT_WIDTH): Tick[] {
  const span = scale.end - scale.start;
  const extent = (t: Mark) => labelExtent(t.at, t.label, width);
  const aligned = (marks: Mark[]): Tick[] => marks.map((t) => ({ ...t, align: labelAlign(t.at, t.label, width) }));
  if (scale.mode === 'active') {
    const label = (time: number, prev: Mark | undefined) =>
      prev
        ? date(time) === date(prev.time)
          ? clock(time)
          : `${date(time)} ${clock(time)}`
        : `${date(time)} ${clock(time)}`;
    const times = [...new Set([scale.start, ...scale.breaks.map((b) => b.end), scale.end])];
    const out: Mark[] = [];
    times.forEach((time, i) => {
      const make = () => ({ at: scale.x(time), time, label: label(time, out[out.length - 1]), day: false });
      let tick = make();
      const isEnd = i === times.length - 1 && i > 0;
      // The end replaces a run's start close to it, but not the first tick.
      while (isEnd && out.length > 1 && collides(extent(out[out.length - 1]), extent(tick))) {
        out.pop();
        tick = make();
      }
      const last = out[out.length - 1];
      if (!last || !collides(extent(last), extent(tick))) out.push(tick);
    });
    return aligned(out);
  }
  // Candidates by priority: day boundaries, then round times at a step leaving room for their labels.
  const count = Math.max(2, Math.floor(width / 90));
  const step = TICK_STEPS.find((s) => span / s <= count) ?? TICK_STEPS[TICK_STEPS.length - 1];
  const allDays = dayBoundaries(scale.start, scale.end);
  // Every few days when there are more than fit.
  const every = Math.ceil(allDays.length / count);
  const days = allDays.filter((_, i) => i % every === 0);
  const candidates: Mark[] = days.map((time) => ({ at: scale.x(time), time, label: date(time), day: true }));
  // With a day boundary or none, round times still fit: twice a day at most.
  const clockStep = step < 86400 ? step : days.length < 2 ? 12 * 3600 : null;
  if (clockStep != null) {
    const step = clockStep;
    // Round to the step in local time.
    const offset = new Date(scale.start * 1000).getTimezoneOffset() * 60;
    let time = Math.ceil((scale.start - offset) / step) * step + offset;
    for (; time <= scale.end; time += step) {
      if (days.includes(time)) continue;
      candidates.push({ at: scale.x(time), time, label: clock(time), day: false });
    }
  }
  // Too short for a round time: its start and end.
  if (!candidates.length) {
    const label = (time: number) =>
      span > 86400 || time === scale.start ? `${date(time)} ${clock(time)}` : clock(time);
    for (const time of [scale.start, scale.end]) {
      if (candidates[0]?.label !== label(time))
        candidates.push({ at: scale.x(time), time, label: label(time), day: false });
    }
  }
  const out: Mark[] = [];
  for (const tick of candidates) {
    if (!out.some((kept) => collides(extent(kept), extent(tick)))) out.push(tick);
  }
  return aligned(out.sort((a, b) => a.at - b.at));
}

/** Local midnight starting the day `time` falls in, in Unix seconds. */
export function dayStart(time: number): number {
  const day = new Date(time * 1000);
  day.setHours(0, 0, 0, 0);
  return day.getTime() / 1000;
}

/** The start of the day after the one starting at `day`: 23 or 25 hours on across DST changes. */
export function nextDay(day: number): number {
  const next = new Date(day * 1000);
  next.setHours(12);
  next.setDate(next.getDate() + 1);
  next.setHours(0, 0, 0, 0);
  return next.getTime() / 1000;
}

/** Whether the span from `start` to `end` falls in the day starting at `day`; an instant at midnight is in the day it starts. */
function inDay(start: number, end: number, day: number): boolean {
  return start < nextDay(day) && (end > day || start >= day);
}

/** The starts of the days the span from `start` to `end` falls in. */
export function spanDays(start: number, end: number): number[] {
  const out = [dayStart(start)];
  if (!Number.isFinite(end)) return out;
  for (let day = nextDay(out[0]); day < end; day = nextDay(day)) out.push(day);
  return out;
}

/**
 * The segments within the day starting at `day`, cut at its edges; a cut one
 * keeps its `whole` span, so it shows where it continues.
 */
export function clipToDay(segments: Segment[], day: number): Segment[] {
  const end = nextDay(day);
  return segments
    .filter((s) => inDay(s.start, s.end, day))
    .map((s) =>
      s.start >= day && s.end <= end
        ? s
        : { ...s, start: Math.max(s.start, day), end: Math.min(s.end, end), whole: { start: s.start, end: s.end } },
    );
}

/** Whether a clipped segment continues into the previous day, the next, or neither. */
export const continuesBefore = (s: Segment) => s.whole != null && s.whole.start < s.start;
export const continuesAfter = (s: Segment) => s.whole != null && s.whole.end > s.end;

/** Which days a task's segments fall in: fixed ones' days, and where its still running segments start. */
export interface TaskDays {
  days: Set<number>;
  /** The earliest start of a segment still running, whose end moves with the clock. */
  openFrom: number | null;
}

export function taskDays(segments: Segment[]): TaskDays {
  const days = new Set<number>();
  let openFrom: number | null = null;
  for (const s of segments) {
    if (s.open) openFrom = Math.min(openFrom ?? s.start, s.start);
    else for (const day of spanDays(s.start, s.end)) days.add(day);
  }
  return { days, openFrom };
}

/** Whether the task has anything to show on the day starting at `day`, at `now`. */
export function onDay(task: TaskDays, day: number, now: number): boolean {
  return task.days.has(day) || (task.openFrom != null && inDay(task.openFrom, Math.max(task.openFrom, now), day));
}

/** Every task's days, gathered once per change of the tasks rather than on each tick of the clock. */
export interface DayIndex {
  tasks: TaskDays[];
  /** Days with fixed segments, ascending. */
  fixed: number[];
  openFrom: number | null;
}

export function dayIndex(rows: Segment[][]): DayIndex {
  const tasks = rows.map(taskDays);
  const fixed = new Set<number>();
  let openFrom: number | null = null;
  for (const t of tasks) {
    for (const day of t.days) fixed.add(day);
    if (t.openFrom != null) openFrom = Math.min(openFrom ?? t.openFrom, t.openFrom);
  }
  return { tasks, fixed: [...fixed].sort((a, b) => a - b), openFrom };
}

/** The days with at least one task at `now`, ascending; running segments reach the day `now` is in, so any time in it gives the same. */
export function indexDays(index: DayIndex, now: number): number[] {
  if (index.openFrom == null) return index.fixed;
  const days = new Set(index.fixed);
  const last = dayStart(Math.max(index.openFrom, now));
  for (let day = dayStart(index.openFrom); day <= last; day = nextDay(day)) days.add(day);
  return [...days].sort((a, b) => a - b);
}

/** `wanted` if it has tasks, else the nearest day that has, the earlier on a tie; null with no days. */
export function nearestDay(days: number[], wanted: number): number | null {
  let best: number | null = null;
  for (const day of days) {
    if (best == null || Math.abs(day - wanted) < Math.abs(best - wanted)) best = day;
  }
  return best;
}

/** The day with tasks before (`-1`) or after (`1`) `day`, if any. */
export function adjacentDay(days: number[], day: number, direction: -1 | 1): number | null {
  if (direction > 0) return days.find((d) => d > day) ?? null;
  const before = days.filter((d) => d < day);
  return before.length ? before[before.length - 1] : null;
}

/** "Today", "Yesterday", else "Thu, Dec 3", with the year when it isn't this one. */
export function dayLabel(day: number, now: number): string {
  const today = dayStart(now);
  if (day === today) return 'Today';
  if (nextDay(day) === today) return 'Yesterday';
  const date = new Date(day * 1000);
  const sameYear = date.getFullYear() === new Date(now * 1000).getFullYear();
  return date.toLocaleDateString([], {
    weekday: 'short',
    month: 'short',
    day: 'numeric',
    ...(sameYear ? {} : { year: 'numeric' }),
  });
}

/** "14:05", or "Dec 5 14:05" when not today. */
export function formatMoment(time: number, now: number): string {
  return date(time) === date(now) ? clock(time) : `${date(time)} ${clock(time)}`;
}
