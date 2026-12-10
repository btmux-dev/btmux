import {
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type Ref,
} from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { Text } from '@astryxdesign/core/Text';
import { Tooltip } from '@astryxdesign/core/Tooltip';
import { InfoTip } from '@astryxdesign/core/InfoTip';
import { SegmentedControl, SegmentedControlItem } from '@astryxdesign/core/SegmentedControl';
import { Button } from '@astryxdesign/core/Button';
import { IconButton } from '@astryxdesign/core/IconButton';
import { useMediaQuery } from '@astryxdesign/core/hooks';
import type { TaskView as Task } from '../../generated/protocol';
import { PHONE_QUERY } from '../../lib/touch';
import { agentLabel, checksSummary, formatDuration, formatStepUsage, stepLabel, taskStatus } from '../../lib/tasks';
import { EpicBadge } from './EpicBadge';
import {
  ROLES,
  ROLE_LABELS,
  DEFAULT_WIDTH,
  adjacentDay,
  clipToDay,
  continuesAfter,
  continuesBefore,
  dayIndex,
  dayLabel,
  dayStart,
  formatMoment,
  indexDays,
  isLive,
  nearestDay,
  onDay,
  spansBreak,
  segmentName,
  taskSegments,
  ticks,
  timeScale,
  waitReason,
  type Segment,
  type SegmentRole,
  type Tick,
  type TimeMode,
  type TimeScale,
} from '../../lib/taskTimeline';

const MODE_KEY = 'btmux.tasks.timeline-mode';

/** The time mode, remembered per browser tab and per place (`all` or `task`). */
export function useTimeMode(place: 'all' | 'task', fallback: TimeMode) {
  const key = `${MODE_KEY}.${place}`;
  const [mode, setMode] = useState<TimeMode>(() => {
    try {
      const stored = sessionStorage.getItem(key);
      return stored === 'active' || stored === 'wall' ? stored : fallback;
    } catch {
      return fallback;
    }
  });
  const set = (next: TimeMode) => {
    setMode(next);
    try {
      sessionStorage.setItem(key, next);
    } catch {
      // Storage may be unavailable; the mode still applies here.
    }
  };
  return [mode, set] as const;
}

/** An element's width in pixels, kept current with a ResizeObserver; pass `ref` to the element. */
function useWidth() {
  const [el, ref] = useState<HTMLElement | null>(null);
  const [width, setWidth] = useState(DEFAULT_WIDTH);
  // Before paint, so a phone never shows the default width's ticks and breaks.
  useLayoutEffect(() => {
    if (!el) return;
    const measure = () => {
      const w = el.getBoundingClientRect().width;
      if (w > 0) setWidth(Math.round(w));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [el]);
  return [ref, width] as const;
}

/** The time in Unix seconds, every 5 s while `live`. */
function useLiveNow(live: boolean, now: number) {
  const [tick, setTick] = useState(now);
  useEffect(() => {
    if (!live) return;
    setTick(Date.now() / 1000);
    const timer = window.setInterval(() => setTick(Date.now() / 1000), 5_000);
    return () => window.clearInterval(timer);
  }, [live]);
  return live ? Math.max(tick, now) : now;
}

const TIMELINE_TIP =
  'Each bar is a step’s agent at work, colored by its role; a faded bar is an attempt stopped by restarting the step. Hatched spans are time spent waiting on you, outlined ones the pull request’s checks, muted ones the merge queue, and dashed ones waiting for the tasks it runs after. Active time collapses the longest idle spans into break marks, as many as the width has room for; wall clock shows real time, with day boundaries.';

export function ModeSwitch({ mode, onChange }: { mode: TimeMode; onChange: (mode: TimeMode) => void }) {
  return (
    <SegmentedControl label="Time scale" value={mode} onChange={(v) => onChange(v as TimeMode)} size="sm">
      <SegmentedControlItem value="active" label="Active time" />
      <SegmentedControlItem value="wall" label="Wall clock" />
    </SegmentedControl>
  );
}

function Swatch({ role }: { role: SegmentRole }) {
  return (
    <span className="relative inline-block h-3.5 w-5 shrink-0" aria-hidden="true">
      <span className="btm-timeline-seg" data-timeline-segment={role} style={{ left: 0, right: 0 }} />
    </span>
  );
}

/** What each color and pattern means, for the roles shown. */
export function TimelineLegend({ roles, restarted }: { roles: Set<SegmentRole>; restarted: boolean }) {
  return (
    <HStack gap={3} wrap="wrap" vAlign="center" className="gap-y-1" data-timeline-legend>
      {ROLES.filter((role) => roles.has(role)).map((role) => (
        <HStack key={role} gap={1} vAlign="center">
          <Swatch role={role} />
          <Text type="supporting" color="secondary">
            {ROLE_LABELS[role]}
          </Text>
        </HStack>
      ))}
      {restarted && (
        <HStack gap={1} vAlign="center">
          <span className="relative inline-block h-3.5 w-3 shrink-0" aria-hidden="true">
            <span
              className="btm-timeline-seg opacity-40"
              data-timeline-segment="implement"
              style={{ left: 0, right: 0 }}
            />
          </span>
          <Text type="supporting" color="secondary">
            Restarted
          </Text>
        </HStack>
      )}
      <InfoTip label="About the timeline" content={TIMELINE_TIP} />
    </HStack>
  );
}

/** The segment's details, for its tooltip. */
function SegmentDetails({ segment, now }: { segment: Segment; now: number }) {
  const lines: ReactNode[] = [];
  const { step, wait, round } = segment;
  const kind = ROLE_LABELS[segment.role];
  if (wait) lines.push(waitReason(wait));
  else if (step) lines.push(step.stage != null ? `${kind} · stage ${step.stage + 1}` : kind);
  // A step's models are its current attempt's.
  if (step && !wait) lines.push(agentLabel(step.agent, segment.faded ? [] : step.models, true));
  const { start, end } = segment.whole ?? segment;
  lines.push(
    `${formatMoment(start, now)} – ${segment.open ? 'now' : formatMoment(end, now)} · ${formatDuration(end - start)}`,
  );
  if (step && !wait) lines.push(formatStepUsage(segment.usage));
  if (round) lines.push(checksSummary(round));
  if (segment.after?.length) lines.push(`After ${segment.after.map((id) => `#${id}`).join(', ')}`);
  const summary = step && !wait && !segment.faded ? step.report?.summary.split('\n', 1)[0] : null;
  return (
    <VStack gap={0.5} className="max-w-80">
      <Text type="inherit" color="inherit" display="block" weight="semibold">
        {segmentName(segment)}
      </Text>
      {lines.map((line, i) => (
        <Text key={i} type="inherit" color="inherit" display="block" hasTabularNumbers>
          {line}
        </Text>
      ))}
      {summary && (
        <Text type="inherit" color="inherit" display="block" maxLines={2}>
          {summary}
        </Text>
      )}
    </VStack>
  );
}

/** The segment's accessible name; its tooltip, the description, has the rest. */
function segmentLabel(segment: Segment): string {
  const continues = [
    continuesBefore(segment) && 'continues from the previous day',
    continuesAfter(segment) && 'continues into the next day',
  ]
    .filter(Boolean)
    .map((part) => `, ${part}`)
    .join('');
  if (segment.wait) return `${segmentName(segment)}, ${waitReason(segment.wait)}${continues}`;
  // Not just "Fix checks", the name of the action that starts that step.
  if (segment.step)
    return `${stepLabel(segment.step)} step${segment.attempt ? `, restarted attempt ${segment.attempt}` : ''}${continues}`;
  return segmentName(segment) + continues;
}

/** When it ran, as the tooltip says until it first shows. */
function segmentTime(segment: Segment, now: number): string {
  const { start, end } = segment.whole ?? segment;
  return `${formatDuration(end - start)}, from ${formatMoment(start, now)} to ${segment.open ? 'now' : formatMoment(end, now)}`;
}

function SegmentBar({
  segment,
  scale,
  now,
  onSegment,
}: {
  segment: Segment;
  scale: TimeScale;
  now: number;
  onSegment?: (segment: Segment) => void;
}) {
  // Details render only while shown: a long timeline would hold thousands of hidden lines.
  const [open, setOpen] = useState(false);
  const left = scale.x(segment.start) * 100;
  const width = Math.max(0, scale.x(segment.end) * 100 - left);
  const inset = segment.overlay ? 0 : 1;
  return (
    <Tooltip
      content={open ? <SegmentDetails segment={segment} now={now} /> : segmentTime(segment, now)}
      onOpenChange={setOpen}
      hasHoverIndication={false}
    >
      <button
        type="button"
        className="btm-timeline-seg"
        data-timeline-segment={segment.role}
        data-timeline-step={segment.stepIndex ?? undefined}
        data-faded={segment.faded || undefined}
        data-continues-before={continuesBefore(segment) || undefined}
        data-continues-after={continuesAfter(segment) || undefined}
        aria-label={segmentLabel(segment)}
        style={{
          left: `min(calc(100% - 2px), calc(${left}% + ${inset}px))`,
          width: `max(2px, calc(${width}% - ${inset * 2}px))`,
        }}
        onClick={onSegment && (() => onSegment(segment))}
      />
    </Tooltip>
  );
}

/** Every segment of a task drawn along `scale`, with the axis's gridlines and the breaks the task ran across. */
export function TimelineTrack({
  task,
  segments,
  scale,
  gridlines,
  now,
  onSegment,
}: {
  task: Task;
  segments: Segment[];
  scale: TimeScale;
  gridlines: Tick[];
  now: number;
  onSegment?: (segment: Segment) => void;
}) {
  // Waits last, so they sit over the step they happened in.
  const ordered = [...segments].sort((a, b) => Number(a.overlay) - Number(b.overlay));
  return (
    <div
      className="relative h-6 w-full"
      role="group"
      aria-label={`Task #${task.id} timeline`}
      data-timeline-track={task.id}
    >
      {/* First, so bars paint over them. */}
      {scale.breaks
        .filter((b) => spansBreak(segments, b))
        .map((b) => (
          <span
            key={b.start}
            className="btm-timeline-break"
            aria-hidden="true"
            data-timeline-break
            style={{ left: `${(b.at - b.width / 2) * 100}%`, width: `${b.width * 100}%` }}
          />
        ))}
      {gridlines.map((tick) => (
        <span
          key={`${tick.day}-${tick.time}`}
          aria-hidden="true"
          className={`absolute top-0 bottom-0 w-px ${tick.day ? 'bg-[var(--color-border-emphasized)]' : 'bg-[var(--color-border)]'}`}
          style={{ left: `min(calc(100% - 1px), ${tick.at * 100}%)` }}
        />
      ))}
      {ordered.map((segment, index) => (
        <SegmentBar key={index} segment={segment} scale={scale} now={now} onSegment={onSegment} />
      ))}
      {/* Cut at the day's edges, which are the track's: the task goes on in the day before or after. */}
      {segments.some(continuesBefore) && (
        <span className="btm-timeline-cont" data-timeline-continues="before" aria-hidden="true" />
      )}
      {segments.some(continuesAfter) && (
        <span className="btm-timeline-cont" data-timeline-continues="after" aria-hidden="true" />
      )}
    </div>
  );
}

/** Tick labels above the tracks. */
function Axis({ marks, ref }: { marks: Tick[]; ref?: Ref<HTMLDivElement> }) {
  return (
    <div ref={ref} className="relative h-5 w-full" aria-hidden="true" data-timeline-axis>
      {marks.map((tick) => (
        <Text
          key={`${tick.day}-${tick.time}`}
          type="supporting"
          color="secondary"
          hasTabularNumbers
          data-timeline-tick
          className={`absolute top-0 whitespace-nowrap ${tick.align === 'start' ? '' : tick.align === 'end' ? '-translate-x-full' : '-translate-x-1/2'}`}
          style={{ left: `${tick.at * 100}%` }}
        >
          {tick.label}
        </Text>
      ))}
    </div>
  );
}

const rolesOf = (segments: Segment[]) => new Set(segments.map((s) => s.role));

/** One task's row in its details, on its own time scale; a click on a segment goes to it in the steps. */
export function TaskTimelineRow({
  task,
  now: baseNow,
  onSegment,
}: {
  task: Task;
  now: number;
  onSegment?: (segment: Segment) => void;
}) {
  const now = useLiveNow(isLive(task), baseNow);
  const [mode, setMode] = useTimeMode('task', 'wall');
  const segments = useMemo(() => taskSegments(task, now), [task, now]);
  const [axisRef, width] = useWidth();
  if (!segments.length) return null;
  const scale = timeScale(segments, mode, width);
  const marks = ticks(scale, width);
  return (
    <VStack gap={1} data-task-timeline={task.id}>
      <HStack gap={2} vAlign="center" wrap="wrap">
        <Text type="label">Timeline</Text>
        <span className="ms-auto">
          <ModeSwitch mode={mode} onChange={setMode} />
        </span>
      </HStack>
      <Axis marks={marks} ref={axisRef} />
      <TimelineTrack
        task={task}
        segments={segments}
        scale={scale}
        gridlines={marks.filter((m) => m.day)}
        now={now}
        onSegment={onSegment}
      />
      <TimelineLegend roles={rolesOf(segments)} restarted={segments.some((s) => s.faded)} />
    </VStack>
  );
}

/** Phones and narrow windows stack each row: its title above a full-width track. */
const NARROW_TIMELINE_QUERY = '(max-width: 639px)';

/** Pages the timeline by day from the keyboard. */
export interface TimelineKeys {
  page: (direction: -1 | 1) => void;
}

/**
 * The tasks of one calendar day, in local time, as rows on one time axis,
 * newest first; a click on a row opens its task. It opens on the latest day
 * with tasks and pages to the days before and after that have any.
 */
export function TaskTimeline({
  tasks,
  now: baseNow,
  onSelect,
  keys,
}: {
  tasks: Task[];
  now: number;
  onSelect: (id: number) => void;
  keys?: Ref<TimelineKeys>;
}) {
  const now = useLiveNow(tasks.some(isLive), baseNow);
  const [mode, setMode] = useTimeMode('all', 'active');
  // The day asked for; null follows the latest.
  const [wanted, setWanted] = useState<number | null>(null);
  const phone = useMediaQuery(PHONE_QUERY);
  const narrow = useMediaQuery(NARROW_TIMELINE_QUERY);
  const stacked = phone || narrow;
  const [axisRef, width] = useWidth();
  const sorted = useMemo(() => [...tasks].sort((a, b) => b.created_at - a.created_at || b.id - a.id), [tasks]);
  // Which days each task is on, once per change of the tasks: running segments are kept by where they start.
  const index = useMemo(() => {
    const at = Date.now() / 1000;
    return dayIndex(sorted.map((task) => taskSegments(task, at)));
  }, [sorted]);
  // Running segments add days only as the clock reaches them.
  const today = dayStart(now);
  const days = useMemo(() => indexDays(index, today), [index, today]);
  const latest = days.length ? days[days.length - 1] : null;
  const day = (wanted != null ? nearestDay(days, wanted) : null) ?? latest;
  const root = useRef<HTMLDivElement>(null);
  // The direction paged while focus was in the timeline, so it stays there if its control goes.
  const refocus = useRef<-1 | 1 | null>(null);
  const goTo = (next: number | null, direction: -1 | 1) => {
    if (next == null) return;
    if (root.current?.contains(document.activeElement)) refocus.current = direction;
    setWanted(next === latest ? null : next);
  };
  useLayoutEffect(() => {
    const direction = refocus.current;
    refocus.current = null;
    const el = root.current;
    if (direction == null || !el || el.contains(document.activeElement)) return;
    const button = (label: string) =>
      el.querySelector<HTMLElement>(`button[aria-label="${label}"]:not([disabled]):not([aria-disabled="true"])`);
    const [ahead, behind] = direction < 0 ? ['Previous day', 'Next day'] : ['Next day', 'Previous day'];
    (button(ahead) ?? button(behind) ?? el.querySelector<HTMLElement>('[data-timeline-day-label]'))?.focus();
  }, [day]);
  const previous = day != null ? adjacentDay(days, day, -1) : null;
  const next = day != null ? adjacentDay(days, day, 1) : null;
  useImperativeHandle(keys, () => ({ page: (direction) => goTo(direction < 0 ? previous : next, direction) }));
  const rows = useMemo(
    () =>
      sorted.flatMap((task, i) => {
        const timed = index.tasks[i].days.size > 0 || index.tasks[i].openFrom != null;
        // Drafts have no time: they're listed with the latest day.
        if (!timed) return day === latest ? [{ task, segments: [] as Segment[] }] : [];
        if (day == null || !onDay(index.tasks[i], day, now)) return [];
        const segments = clipToDay(taskSegments(task, now), day);
        return segments.length ? [{ task, segments }] : [];
      }),
    [sorted, index, day, latest, now],
  );
  const all = rows.flatMap((r) => r.segments);
  const scale = timeScale(all, mode, width);
  const marks = ticks(scale, width);
  return (
    <div ref={root} className="contents">
      <VStack gap={2} className="min-h-0" data-task-timeline-all>
        <HStack gap={3} vAlign="center" wrap="wrap" className="gap-y-2">
          {day != null && (
            <HStack gap={1} vAlign="center" data-timeline-day={day}>
              <IconButton
                label="Previous day"
                icon={<ChevronLeft />}
                variant="ghost"
                size="sm"
                isDisabled={previous == null}
                onClick={() => goTo(previous, -1)}
              />
              <Text type="label" className="min-w-24 text-center" tabIndex={-1} data-timeline-day-label>
                {dayLabel(day, now)}
              </Text>
              <IconButton
                label="Next day"
                icon={<ChevronRight />}
                variant="ghost"
                size="sm"
                isDisabled={next == null}
                onClick={() => goTo(next, 1)}
              />
              {day !== latest && <Button label="Latest" variant="ghost" size="sm" onClick={() => goTo(latest, 1)} />}
            </HStack>
          )}
          <ModeSwitch mode={mode} onChange={setMode} />
          <TimelineLegend roles={rolesOf(all)} restarted={all.some((s) => s.faded)} />
        </HStack>
        <div className="min-h-0 overflow-x-hidden overflow-y-auto" data-timeline-scroller>
          <div
            className={`grid items-center gap-x-3 ${stacked ? 'grid-cols-1 gap-y-0.5' : 'grid-cols-[14rem_1fr] gap-y-1'}`}
          >
            {!stacked && <span className="bg-surface sticky top-0 z-10 self-stretch" />}
            <span className="bg-surface sticky top-0 z-[5]">
              {/* Drafts alone have no time to show. */}
              {all.length > 0 && <Axis marks={marks} ref={axisRef} />}
            </span>
            {rows.map(({ task, segments }) => (
              // Contents: the label and track are grid cells, and clicks on either bubble here.
              <div key={task.id} className="contents" data-timeline-row={task.id} onClick={() => onSelect(task.id)}>
                <div className={`flex min-w-0 items-center gap-1.5 self-stretch ${stacked ? 'pt-1.5' : 'py-0.5'}`}>
                  <button
                    type="button"
                    className="min-w-0 flex-1 cursor-pointer self-stretch text-start"
                    aria-label={`#${task.id} ${task.title}: ${taskStatus(task)}`}
                  >
                    <Text maxLines={1} type="supporting">
                      <Text type="inherit" color="secondary" hasTabularNumbers>
                        #{task.id}
                      </Text>{' '}
                      {task.title}
                    </Text>
                  </button>
                  {task.epic != null && <EpicBadge epic={task.epic} />}
                </div>
                {segments.length ? (
                  <TimelineTrack task={task} segments={segments} scale={scale} gridlines={marks} now={now} />
                ) : (
                  <Text type="supporting" color="secondary">
                    {taskStatus(task)}
                  </Text>
                )}
              </div>
            ))}
          </div>
        </div>
      </VStack>
    </div>
  );
}
