import type { AgentUsage, ChecksRound, Step, Task, Wait } from '../generated/protocol';
import { ATTENTION_LABELS, stepLabel } from './tasks';

/** What a timeline segment shows, colored by role rather than stage. */
export type SegmentRole = 'setup' | 'plan' | 'implement' | 'review' | 'fix' | 'ci' | 'waiting' | 'merge';

export const ROLE_LABELS: Record<SegmentRole, string> = {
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
export const ROLES: SegmentRole[] = ['setup', 'plan', 'implement', 'review', 'fix', 'ci', 'waiting', 'merge'];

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
}

const segment = (role: SegmentRole, start: number, end: number | null, now: number, extra: Partial<Segment> = {}) => ({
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
  ...extra,
});

/** `a` minus `b`, for the current attempt's share of a step's usage; cost only when both report it. */
function subtractUsage(a: AgentUsage | null, b: (AgentUsage | null)[]): AgentUsage | null {
  if (!a) return null;
  const rest = b.filter((u): u is AgentUsage => !!u);
  const minus = (key: Exclude<keyof AgentUsage, 'cost_usd'>) =>
    Math.max(0, a[key] - rest.reduce((sum, u) => sum + u[key], 0));
  const costs = rest.map((u) => u.cost_usd);
  return {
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
}

/** When the task stops moving: when it finished, else now. */
const taskEnd = (task: Task, now: number) => task.finished_at ?? now;

/** Whether the timeline has anything to show for the task: drafts and blocked tasks haven't run. */
export const hasTimeline = (task: Task) => task.phase !== 'draft' && task.phase !== 'blocked';

/** The task's segments, from its own record: setup, step attempts and waits, checks, and the merge queue. */
export function taskSegments(task: Task, now: number): Segment[] {
  if (!hasTimeline(task)) return [];
  const end = taskEnd(task, now);
  const fin = task.finished_at;
  const segments: Segment[] = [];
  const firstStart = task.steps.length
    ? Math.min(...task.steps.flatMap((s) => [s.started_at, ...s.attempts.map((a) => a.started_at)]))
    : null;
  if (firstStart != null) segments.push(segment('setup', task.created_at, firstStart, now));
  else if (task.phase === 'setup' || fin != null) segments.push(segment('setup', task.created_at, fin, now));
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
    const stop = round.ended_at ?? (next ? Math.max(round.started_at, next.started_at) : fin);
    segments.push(segment('ci', round.started_at, stop, now, { round }));
  }
  if (task.merge_requested_at != null) {
    const stop = task.merge_duration != null ? task.merge_requested_at + task.merge_duration : fin;
    segments.push(segment('merge', task.merge_requested_at, stop, now));
  }
  for (const wait of task.waits) {
    segments.push(segment('waiting', wait.since, wait.until ?? fin, now, { overlay: true, wait }));
  }
  // Nothing runs past the task's end.
  for (const s of segments) {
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

/** Time spans [start, end] where agents or checks were at work. */
function busySpans(segments: Segment[]): [number, number][] {
  const busy: [number, number][] = [];
  const waits = segments.filter((s) => s.role === 'waiting');
  for (const s of segments) {
    if (s.role === 'waiting' || s.role === 'merge') continue;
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

/** Idle spans longer than this collapse in active time. */
export const BREAK_THRESHOLD = 5 * 60;

export interface Break {
  /** Unix seconds of the idle span. */
  start: number;
  end: number;
  /** Where it's drawn, 0 to 1. */
  at: number;
}

/** Maps time onto 0–1 along the track; in active time, long idle spans are collapsed to break marks. */
export interface TimeScale {
  mode: TimeMode;
  start: number;
  end: number;
  x: (time: number) => number;
  breaks: Break[];
}

/** A scale covering every segment given, from its first start to its last end. */
export function timeScale(segments: Segment[], mode: TimeMode): TimeScale {
  const start = segments.length ? Math.min(...segments.map((s) => s.start)) : 0;
  const end = Math.max(start + 1, ...segments.map((s) => s.end));
  if (mode === 'wall') return { mode, start, end, x: (t) => (t - start) / (end - start), breaks: [] };
  // Idle spans: what no busy span covers, inside [start, end].
  const busy = busySpans(segments);
  const idle: [number, number][] = [];
  let cursor = start;
  for (const [a, b] of busy) {
    if (a > cursor) idle.push([cursor, a]);
    cursor = Math.max(cursor, b);
  }
  if (end > cursor) idle.push([cursor, end]);
  // Split at waits and merge queues, so each long one keeps a break of its own rather than vanishing in a gap.
  const cuts = segments.filter((s) => s.role === 'waiting' || s.role === 'merge').flatMap((s) => [s.start, s.end]);
  const pieces = idle.flatMap(([a, b]) => {
    const inside = [...new Set(cuts.filter((t) => t > a && t < b))].sort((x, y) => x - y);
    const bounds = [a, ...inside, b];
    return bounds.slice(1).map((t, i): [number, number] => [bounds[i], t]);
  });
  const long = pieces.filter(([a, b]) => b - a > BREAK_THRESHOLD);
  const kept = end - start - long.reduce((sum, [a, b]) => sum + (b - a), 0);
  // Each break takes 3% of the track, all of them at most half.
  const share = Math.min(0.5, long.length * 0.03);
  const gap = long.length ? (Math.max(kept, 1) * share) / (1 - share) / long.length : 0;
  const total = kept + long.length * gap;
  const x = (t: number) => {
    let pos = Math.min(Math.max(t, start), end) - start;
    for (const [a, b] of long) {
      if (t >= b) pos += gap - (b - a);
      else if (t > a) pos += ((t - a) / (b - a)) * gap - (t - a);
    }
    return pos / total;
  };
  return { mode, start, end, x, breaks: long.map(([a, b]) => ({ start: a, end: b, at: (x(a) + x(b)) / 2 })) };
}

export interface Tick {
  at: number;
  time: number;
  label: string;
  /** A day boundary rather than a time of day. */
  day: boolean;
}

const TICK_STEPS = [60, 300, 900, 1800, 3600, 3 * 3600, 6 * 3600, 12 * 3600, 86400, 2 * 86400, 7 * 86400];

const clock = (time: number) => new Date(time * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
const date = (time: number) => new Date(time * 1000).toLocaleDateString([], { month: 'short', day: 'numeric' });

/** Local midnights after `start` up to `end`, in Unix seconds. */
export function dayBoundaries(start: number, end: number): number[] {
  const out: number[] = [];
  const day = new Date(start * 1000);
  day.setHours(24, 0, 0, 0);
  while (day.getTime() / 1000 <= end && out.length < 60) {
    out.push(day.getTime() / 1000);
    day.setDate(day.getDate() + 1);
  }
  return out;
}

/** Axis ticks: in wall-clock time, round times and day boundaries; in active time, the start, each run after a break, and the end. */
export function ticks(scale: TimeScale, count = 6): Tick[] {
  const span = scale.end - scale.start;
  if (scale.mode === 'active') {
    const times = [scale.start, ...scale.breaks.map((b) => b.end)];
    const out: Tick[] = [];
    for (const time of times) {
      const at = scale.x(time);
      // Keep labels apart.
      if (out.length && at - out[out.length - 1].at < 0.12) continue;
      out.push({
        at,
        time,
        label: span > 86400 || time === scale.start ? `${date(time)} ${clock(time)}` : clock(time),
        day: false,
      });
    }
    return out;
  }
  const step = TICK_STEPS.find((s) => span / s <= count) ?? TICK_STEPS[TICK_STEPS.length - 1];
  const days = dayBoundaries(scale.start, scale.end);
  const out: Tick[] = days.map((time) => ({ at: scale.x(time), time, label: date(time), day: true }));
  if (step < 86400) {
    // Round to the step in local time.
    const offset = new Date(scale.start * 1000).getTimezoneOffset() * 60;
    let time = Math.ceil((scale.start - offset) / step) * step + offset;
    for (; time <= scale.end; time += step) {
      if (days.includes(time)) continue;
      out.push({ at: scale.x(time), time, label: clock(time), day: false });
    }
  }
  return out.sort((a, b) => a.at - b.at);
}

/** "14:05", or "Dec 5 14:05" when not today. */
export function formatMoment(time: number, now: number): string {
  return date(time) === date(now) ? clock(time) : `${date(time)} ${clock(time)}`;
}
