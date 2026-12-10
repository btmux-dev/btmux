import {
  useCallback,
  useEffect,
  useId,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
  type Ref,
} from 'react';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { List, ListItem } from '@astryxdesign/core/List';
import { Button } from '@astryxdesign/core/Button';
import { IconButton } from '@astryxdesign/core/IconButton';
import { Text, useTruncation } from '@astryxdesign/core/Text';
import { Banner } from '@astryxdesign/core/Banner';
import { InfoTip } from '@astryxdesign/core/InfoTip';
import { Link } from '@astryxdesign/core/Link';
import { EmptyState } from '@astryxdesign/core/EmptyState';
import { Icon } from '@astryxdesign/core/Icon';
import { StatusDot } from '@astryxdesign/core/StatusDot';
import { Stepper, Step as StepperStep } from '@astryxdesign/core/Stepper';
import { AlertDialog } from '@astryxdesign/core/AlertDialog';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Layout, LayoutContent, LayoutFooter } from '@astryxdesign/core/Layout';
import { Switch } from '@astryxdesign/core/Switch';
import { useAlertWidth, dialogSize } from '../../lib/dialogSize';
import { layerTakesEscape } from '../../lib/layerEscape';
import { Badge } from '@astryxdesign/core/Badge';
import { Selector } from '@astryxdesign/core/Selector';
import { useMediaQuery } from '@astryxdesign/core/hooks';
import { SegmentedControl, SegmentedControlItem } from '@astryxdesign/core/SegmentedControl';
import { TextInput } from '@astryxdesign/core/TextInput';
import { ArrowLeft, ChevronDown, ChevronRight, ChevronUp, Layers, ListTodo, Plus, X } from 'lucide-react';
import clsx from 'clsx';
import { NARROW_QUERY } from '../../lib/touch';
import { getAnimations } from '../../state/configDefaults';
import type {
  ChecksRound,
  FailedCheck,
  MergeMode,
  Report,
  Step,
  TaskView as Task,
  TaskAction,
} from '../../generated/protocol';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { formatSince } from '../../lib/agentGroups';
import {
  FINISHED_BATCH,
  PERMISSIONS_TIP,
  STAGE_COLORS,
  STAGE_LABELS,
  TASK_GROUP_LABELS,
  agentLabel,
  canChangeStages,
  capFinished,
  checksSummary,
  cancelEffects,
  dependencyLinks,
  dependents,
  endedUnmerged,
  draftView,
  focusPane,
  followsUp,
  formatDuration,
  formatStepUsage,
  formatTimeSpent,
  groupTasks,
  matchesTaskFilter,
  taskWorkspace,
  mergeSummary,
  paneRole,
  permissionsLabel,
  rowStage,
  rowTiming,
  stepAgent,
  stepLabel,
  stepStage,
  stepTime,
  stagesStarted,
  taskIsActive,
  taskRows,
  taskRefs,
  taskStatus,
  taskTime,
  waitingSummary,
  type LinkState,
  type RowProgress,
  type RowTiming,
  type TaskGroup,
  type TaskRow,
  type TaskStage,
} from '../../lib/tasks';
import { MAX_STAGES, NewTaskDialog } from './NewTaskDialog';
import { AddReviewDialog } from './AddReviewDialog';
import { DependencyPicker } from './DependencyPicker';
import { STAGE_ICONS } from './stageIcons';
import { TaskTimeline, TaskTimelineRow, type TimelineKeys } from './TaskTimeline';
import type { Segment } from '../../lib/taskTimeline';
import { FORGES, changeRef } from '../ForgeBadge';
import { TaskAgent } from './TaskAgent';
import { RouterLink } from '../RouterLink';
import { epicPath, workspacePath } from '../../lib/views';
import { EpicPage, EpicTokens } from './EpicPage';
import {
  EPIC_STATUS_LABELS,
  epicProgress,
  epicStatus,
  formatTokens,
  matchesEpicFilter,
  needsYou,
  progressText,
  sortEpics,
} from '../../lib/epics';
import type { EpicView } from '../../generated/protocol';

interface Props {
  send: (msg: ClientMessage) => void;
  request: (msg: ClientMessage) => Promise<string | null>;
  /** Shows the pane in the Panes view. */
  onGoToPane: (paneId: string) => void;
  /** The Agents view passes its keys on through this. */
  keys?: Ref<TasksKeys>;
  /** The task the URL selects. */
  selectedId: number | null;
  /** Selects a task, or none; `replace` replaces the history entry. */
  onSelect: (id: number | null, replace?: boolean) => void;
  /** The epic the URL shows, instead of a task. */
  selectedEpicId?: number | null;
  /** Shows an epic's page; `replace` replaces the history entry. */
  onSelectEpic: (id: number, replace?: boolean) => void;
  /** The list or the timeline, from `useTasksLayout`. */
  layout: TasksLayout;
  /** Switches the layout; the timeline clears the selection. */
  onLayoutChange: (layout: TasksLayout) => void;
  /** Whether the New task dialog is open. */
  creating: boolean;
  onCreatingChange: (creating: boolean) => void;
}

export interface TasksKeys {
  /** Handles the key if it's the list's: j/k and the up and down arrows. */
  keyDown: (e: KeyboardEvent<HTMLElement>) => boolean;
}

// Controls that take these keys themselves.
const OWN_KEYS =
  'input, textarea, select, [contenteditable="true"], [role="combobox"], [role="listbox"], [role="menu"]';

const GROUP_DOT: Record<TaskGroup, 'warning' | 'accent' | 'success' | 'neutral'> = {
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

// What a step that follows up in a running session sends, and to whom.
const FOLLOW_UPS: Partial<Record<Step['kind'], [string, string]>> = {
  revise: ["plan review's findings", 'planner'],
  implement: ['request to implement the plan', 'planner'],
  self_review: ['review request', 'implementer'],
  fix: ['findings', 'implementer'],
  fix_checks: ['failed checks', 'implementer'],
  resolve_conflicts: ['request to resolve conflicts', 'implementer'],
};

/** A row of the list: an epic, or a task. */
type Entry = { epic: EpicView; task?: undefined } | { task: Task; epic?: undefined };

export type TasksLayout = 'list' | 'timeline';
const LAYOUT_KEY = 'btmux.tasks.layout';

/** The list or the timeline, remembered per browser tab. */
export function useTasksLayout() {
  const [layout, setLayout] = useState<TasksLayout>(() => {
    try {
      return sessionStorage.getItem(LAYOUT_KEY) === 'timeline' ? 'timeline' : 'list';
    } catch {
      return 'list';
    }
  });
  const set = (next: TasksLayout) => {
    setLayout(next);
    try {
      sessionStorage.setItem(LAYOUT_KEY, next);
    } catch {
      // Storage may be unavailable; the layout still applies here.
    }
  };
  return [layout, set] as const;
}

/** Switches between the list and the timeline. */
export function TasksLayoutSwitch({
  layout,
  onChange,
}: {
  layout: TasksLayout;
  onChange: (layout: TasksLayout) => void;
}) {
  return (
    <SegmentedControl
      label="Tasks layout"
      value={layout}
      onChange={(value) => onChange(value as TasksLayout)}
      size="sm"
    >
      <SegmentedControlItem value="list" label="List" />
      <SegmentedControlItem value="timeline" label="Timeline" />
    </SegmentedControl>
  );
}

/** Set on what moves while agents work, unless animations are off. */
/** The workspace the task owns, as last pushed. */
function useTaskWorkspace(task: Task) {
  return useStore((s) => taskWorkspace(task, s.workspaces));
}

function useAnimate(task: Task) {
  const animations = useStore((s) => getAnimations(s.config));
  return (animations && taskIsActive(task)) || undefined;
}

interface Confirm {
  title: string;
  description: string;
  actionLabel: string;
  action: TaskAction;
  /** A switch that changes the action, such as keeping the task's workspace. */
  option?: { label: string; tip: string; apply: (on: boolean) => TaskAction };
}

/** The time in Unix seconds, updated every `intervalMs` unless null. */
function useNow(intervalMs: number | null) {
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    if (intervalMs == null) return;
    // From now, as the time may be from long before the interval started.
    setNow(Date.now() / 1000);
    const timer = window.setInterval(() => setNow(Date.now() / 1000), intervalMs);
    return () => window.clearInterval(timer);
  }, [intervalMs]);
  return now;
}

/** Tasks in the Agents view: what each is doing, what it waits on, and its steps. */
export function TasksView({
  send,
  request,
  onGoToPane,
  keys,
  selectedId,
  onSelect: setSelectedId,
  layout,
  onLayoutChange,
  creating,
  onCreatingChange: setCreating,
  selectedEpicId = null,
  onSelectEpic,
}: Props) {
  const stored = useStore((s) => s.tasks);
  const profiles = useStore((s) => s.taskProfiles);
  // Drafts with their profiles' settings, as they would start.
  const defaultPermissions = useStore((s) => s.config?.task_permissions ?? 'auto');
  const tasks = useMemo(
    () => stored.map((task) => draftView(task, profiles, defaultPermissions)),
    [stored, profiles, defaultPermissions],
  );
  const allSessions = useStore((s) => s.allSessions);
  const workspaces = useStore((s) => s.workspaces);
  const now = useNow(15_000);
  const [filter, setFilter] = useState('');
  const timelineKeys = useRef<TimelineKeys>(null);
  const timeline = layout === 'timeline';
  const shown = useMemo(
    () => tasks.filter((task) => matchesTaskFilter(task, taskWorkspace(task, workspaces), filter)),
    [tasks, workspaces, filter],
  );
  const epics = useStore((s) => s.epics);
  const epicsLoaded = useStore((s) => s.epicsLoaded);
  const epicIds = useMemo(() => new Set(epics.map((e) => e.id)), [epics]);
  const [showClosed, setShowClosed] = useState(false);
  const filtering = filter.trim() !== '';
  // Epics the list shows, each with its tasks: all of them if the filter names the epic, else those it matches.
  const allEpics = useMemo(
    () =>
      sortEpics(epics).flatMap((epic) => {
        const named = matchesEpicFilter(epic, filter);
        const members = (named ? tasks : shown).filter((t) => t.epic === epic.id).sort((a, b) => a.id - b.id);
        return named || members.length ? [{ epic, members }] : [];
      }),
    [epics, tasks, shown, filter],
  );
  // Closed epics wait behind a button, unless filtered for or selected.
  const listedEpics = allEpics.filter(
    ({ epic, members }) =>
      epic.state !== 'closed' ||
      showClosed ||
      filtering ||
      epic.id === selectedEpicId ||
      members.some((t) => t.id === selectedId),
  );
  const closedHidden = allEpics.length - listedEpics.length;
  // Tasks in epics show under them.
  const allGroups = useMemo(
    () => groupTasks(shown.filter((task) => task.epic == null || !epicIds.has(task.epic))),
    [shown, epicIds],
  );
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(new Set());
  const toggleEpic = (id: number) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  // A task selected in an epic unfolds it, once per selection.
  const [unfoldedFor, setUnfoldedFor] = useState<number | null>(null);
  if (selectedId !== unfoldedFor) {
    setUnfoldedFor(selectedId);
    const epic = tasks.find((task) => task.id === selectedId)?.epic;
    if (epic != null && epicIds.has(epic) && !expanded.has(epic)) setExpanded(new Set(expanded).add(epic));
  }
  const isExpanded = (id: number, members: Task[]) => expanded.has(id) || (filtering && members.length > 0);
  // The finished group grows without bound: the list renders it a batch at a time.
  const [finishedLimit, setFinishedLimit] = useState(FINISHED_BATCH);
  const capped = useMemo(
    () => capFinished(allGroups, finishedLimit, selectedId),
    [allGroups, finishedLimit, selectedId],
  );
  const { groups, hidden: hiddenFinished } = capped;
  // A selected task past the limit stays shown once the selection moves on.
  // Not from the timeline, whose selection the list doesn't show.
  useEffect(() => {
    if (!timeline && capped.limit > finishedLimit) setFinishedLimit(capped.limit);
  }, [capped.limit, finishedLimit, timeline]);
  const showMoreFinished = useCallback(() => setFinishedLimit((limit) => limit + FINISHED_BATCH), []);
  // In the order shown: epics and their unfolded tasks, then by group in the list; newest first in the timeline.
  const ordered: Entry[] = timeline
    ? [...shown].sort((a, b) => b.created_at - a.created_at || b.id - a.id).map((task) => ({ task }))
    : [
        ...listedEpics.flatMap(({ epic, members }) => [
          { epic },
          ...(isExpanded(epic.id, members) ? members.map((task) => ({ task })) : []),
        ]),
        ...groups.flatMap(([, members]) => members.map((task) => ({ task }))),
      ];
  // The draft being amended, while it's still one.
  const [editingId, setEditingId] = useState<number | null>(null);
  const editing = tasks.find((task) => task.id === editingId && task.phase === 'draft') ?? null;
  useEffect(() => {
    if (editingId !== null && !editing) setEditingId(null);
  }, [editingId, editing]);
  // A new task asked for while amending a draft keeps the draft.
  useEffect(() => {
    if (creating && editing) setCreating(false);
  }, [creating, editing, setCreating]);
  // The epic a new task joins: only the epic page's New task presets one.
  const [creatingIn, setCreatingIn] = useState<number | null>(null);
  useEffect(() => {
    if (!creating) setCreatingIn(null);
  }, [creating]);
  // The task a review stage is being added to.
  const [addingTo, setAddingTo] = useState<number | null>(null);
  const [confirm, setConfirm] = useState<(Confirm & { id: number }) | null>(null);
  // Narrow screens show the list or one task, full width.
  const narrow = useMediaQuery(NARROW_QUERY);
  const alertWidth = useAlertWidth();
  // The timeline shows a task only once one is chosen; the list on wide screens, the first.
  const selectedEpic = epics.find((epic) => epic.id === selectedEpicId);
  // An epic route naming no epic (deleted, or a stale link) says so rather than showing another.
  const missingEpic = selectedEpicId !== null && !selectedEpic && epicsLoaded;
  const fallback = narrow || timeline || selectedEpicId !== null ? undefined : ordered[0];
  const selected = selectedEpic ? undefined : (tasks.find((task) => task.id === selectedId) ?? fallback?.task);
  const shownEpic = selectedEpic ?? (selected ? undefined : fallback?.epic);
  const nothing = tasks.length === 0 && epics.length === 0;
  const showList = !timeline && (!narrow || (!selected && !shownEpic && !nothing && !missingEpic));
  // The timeline keeps its toolbar with no tasks: narrow screens switch the layout back there.
  const showTimeline = timeline && !selected && !shownEpic && !missingEpic;
  const showDetail = timeline
    ? !!selected || !!shownEpic || missingEpic
    : !narrow || !!selected || !!shownEpic || nothing || missingEpic;

  useImperativeHandle(
    keys,
    () => ({
      keyDown(e) {
        if (e.metaKey || e.ctrlKey || e.altKey) return false;
        if (timeline && !selected && !shownEpic && (e.key === 'ArrowLeft' || e.key === 'ArrowRight') && !e.shiftKey) {
          // Left and Right page the timeline by day, unless a field or a radio group has them.
          const target = e.target as Element;
          if (target !== e.currentTarget && !target.closest('[data-task-view]')) return false;
          if (target.closest(OWN_KEYS) || target.closest('[role="radiogroup"], [role="radio"]')) return false;
          if (!timelineKeys.current) return false;
          e.preventDefault();
          timelineKeys.current.page(e.key === 'ArrowLeft' ? -1 : 1);
          return true;
        }
        const down = e.key === 'ArrowDown' || e.key === 'j';
        const up = e.key === 'ArrowUp' || e.key === 'k';
        if (!down && !up) return false;
        // The timeline's rows are buttons, which Tab moves between.
        if (timeline && !selected && !shownEpic) return false;
        const target = e.target as Element;
        // Dialogs over the tab and fields keep their keys.
        if (target !== e.currentTarget && !target.closest('[data-task-view]')) return false;
        if (target.closest(OWN_KEYS)) return false;
        e.preventDefault();
        const index = ordered.findIndex((entry) =>
          selected ? entry.task === selected : !!shownEpic && entry.epic === shownEpic,
        );
        let next: Entry | undefined =
          index < 0 ? ordered[down ? 0 : ordered.length - 1] : ordered[index + (down ? 1 : -1)];
        // Down from the last finished task shown renders the next batch.
        if (!next && down && !timeline && index >= 0 && hiddenFinished > 0 && selected) {
          const finished = allGroups.find(([group]) => group === 'finished')?.[1] ?? [];
          const task = finished[finished.indexOf(selected) + 1];
          if (task) {
            next = { task };
            showMoreFinished();
          }
        }
        if (!next) return true;
        if (next.task) setSelectedId(next.task.id, true);
        else onSelectEpic(next.epic.id, true);
        const rowSelector = next.task ? `[data-task-row="${next.task.id}"]` : `[data-epic-row="${next.epic.id}"]`;
        const dialog = e.currentTarget;
        requestAnimationFrame(() => {
          const row = document.querySelector<HTMLElement>(rowSelector);
          row?.scrollIntoView({ block: 'nearest' });
          // Focus follows into the list, as Down once entered the panel, and Tab goes on from there.
          // The detail's controls are replaced, and narrow screens hide the list: keep keys on the view.
          const button = row?.querySelector<HTMLElement>('button, a[href]');
          if (button) button.focus();
          else if (!dialog.contains(document.activeElement)) dialog.focus();
        });
        return true;
      },
    }),
    [allGroups, hiddenFinished, ordered, selected, shownEpic, setSelectedId, onSelectEpic, showMoreFinished, timeline],
  );

  const paneExists = (paneId: string | null) =>
    !!paneId && allSessions.some((s) => s.windows.some((w) => w.panes.some((p) => p.id === paneId)));

  // Actions awaiting their result, so a second click doesn't send another.
  const sent = useRef(new Set<string>());
  const [busy, setBusy] = useState<ReadonlySet<string>>(sent.current);
  const act = async (id: number, action: TaskAction) => {
    const key = `${id}:${action.type}`;
    if (sent.current.has(key)) return;
    sent.current.add(key);
    setBusy(new Set(sent.current));
    try {
      await request({ type: 'task_action', id, action });
    } finally {
      sent.current.delete(key);
      setBusy(new Set(sent.current));
    }
  };

  const toolbar = (
    <VStack gap={2} className={timeline ? 'shrink-0' : undefined}>
      {/* Wider screens switch the layout in the Agents view's header. */}
      <HStack gap={2} vAlign="center">
        <div className="min-w-0 flex-1">
          <TextInput
            type="search"
            label="Filter tasks"
            isLabelHidden
            placeholder="Filter by title, #number, repository, or branch"
            size="sm"
            startIcon="search"
            hasClear
            value={filter}
            onChange={setFilter}
            onKeyDown={(e) => {
              if (e.key === 'Escape' && filter) {
                e.stopPropagation();
                setFilter('');
              }
            }}
          />
        </div>
        {narrow && <TasksLayoutSwitch layout={layout} onChange={onLayoutChange} />}
      </HStack>
      {shown.length === 0 && allEpics.length === 0 && !nothing && (
        <Text type="supporting" color="secondary">
          No tasks match the filter.
        </Text>
      )}
    </VStack>
  );

  const empty = (
    <VStack hAlign="center" vAlign="center" className="h-full">
      <EmptyState
        icon={<Icon icon={ListTodo} size="lg" color="secondary" />}
        title="No tasks yet"
        description="A task is carried out by an implementer agent in its own worktree, checked by review stages, and ends in a pull request."
        actions={<Button label="New task" icon={<Plus />} onClick={() => setCreating(true)} />}
      />
    </VStack>
  );

  const taskRow = (task: Task, nested = false) => (
    <TaskRow
      key={task.id}
      task={task}
      tasks={tasks}
      now={now}
      isSelected={task === selected}
      nested={nested}
      onSelect={() => setSelectedId(task.id)}
    />
  );

  const epicList = (
    <>
      {listedEpics.length > 0 && (
        <List
          density="compact"
          data-epic-list
          header={
            <HStack gap={2} vAlign="center">
              <Text type="label">Epics</Text>
              <Text type="supporting" color="secondary" hasTabularNumbers>
                {listedEpics.length}
              </Text>
            </HStack>
          }
        >
          {listedEpics.flatMap(({ epic, members }) => {
            const unfolded = isExpanded(epic.id, members);
            return [
              <EpicRow
                key={`epic-${epic.id}`}
                epic={epic}
                tasks={tasks.filter((t) => t.epic === epic.id)}
                isSelected={epic === shownEpic}
                isExpanded={unfolded}
                onSelect={() => onSelectEpic(epic.id)}
                onToggle={() => toggleEpic(epic.id)}
              />,
              ...(unfolded ? members.map((task) => taskRow(task, true)) : []),
            ];
          })}
        </List>
      )}
      {(closedHidden > 0 || (showClosed && allEpics.some(({ epic }) => epic.state === 'closed'))) && !filtering && (
        <div>
          <Button
            label={showClosed ? 'Hide closed epics' : `Show closed epics (${closedHidden})`}
            variant="ghost"
            size="sm"
            onClick={() => setShowClosed(!showClosed)}
          />
        </div>
      )}
    </>
  );

  const list = (
    <VStack gap={3}>
      {toolbar}
      {epicList}
      {groups.map(([group, members]) => (
        <List
          key={group}
          density="compact"
          data-task-group={group}
          header={
            <HStack gap={2} vAlign="center">
              <StatusDot variant={GROUP_DOT[group]} label={TASK_GROUP_LABELS[group]} />
              <Text type="label">{TASK_GROUP_LABELS[group]}</Text>
              <Text type="supporting" color="secondary" hasTabularNumbers data-task-group-count={group}>
                {members.length + (group === 'finished' ? hiddenFinished : 0)}
              </Text>
            </HStack>
          }
        >
          {members.map((task) => taskRow(task))}
        </List>
      ))}
      {hiddenFinished > 0 && <ShowMoreFinished hidden={hiddenFinished} onShow={showMoreFinished} />}
    </VStack>
  );

  return (
    <HStack gap={4} className="h-full min-h-0" vAlign="stretch" data-task-view>
      <OptionConfirmDialog
        confirm={confirm?.option ? confirm : null}
        onClose={() => setConfirm(null)}
        onAction={(action) => {
          if (confirm) void act(confirm.id, action);
          setConfirm(null);
        }}
      />
      <AlertDialog
        isOpen={confirm !== null && !confirm.option}
        onOpenChange={(open) => {
          if (!open) setConfirm(null);
        }}
        width={alertWidth}
        title={confirm?.title ?? ''}
        description={confirm?.description ?? ''}
        actionLabel={confirm?.actionLabel ?? ''}
        onAction={() => {
          if (confirm) void act(confirm.id, confirm.action);
          setConfirm(null);
        }}
        onKeyDown={(e) => e.stopPropagation()}
      />
      <NewTaskDialog
        isOpen={creating || !!editing}
        draft={editing}
        onClose={() => {
          setCreating(false);
          setCreatingIn(null);
          setEditingId(null);
        }}
        onDelete={() => {
          if (!editing) return;
          setConfirm({ ...deleteDraft(editing, tasks), id: editing.id });
        }}
        request={request}
        epic={creatingIn}
      />
      <AddReviewDialog
        task={tasks.find((task) => task.id === addingTo && canChangeStages(task)) ?? null}
        onClose={() => setAddingTo(null)}
        add={(stage) =>
          addingTo === null
            ? Promise.resolve(null)
            : request({ type: 'task_action', id: addingTo, action: { type: 'add_stages', stages: [stage] } })
        }
      />
      {showList && (
        <VStack
          className={narrow ? 'min-w-0 flex-1 overflow-auto' : 'w-80 shrink-0 overflow-auto'}
          gap={3}
          data-task-list
        >
          {list}
        </VStack>
      )}
      {showTimeline && (
        <VStack className="min-w-0 flex-1" gap={3}>
          {toolbar}
          {(listedEpics.length > 0 || closedHidden > 0) && (
            <VStack gap={3} className="max-h-[40%] shrink-0 overflow-auto" data-timeline-epics>
              {epicList}
            </VStack>
          )}
          {shown.length > 0 && (
            <TaskTimeline tasks={shown} now={now} onSelect={(id) => setSelectedId(id)} keys={timelineKeys} />
          )}
          {nothing && empty}
        </VStack>
      )}
      {showDetail && (
        // The container the detail's split measures: the list or timeline may take part of the width. A size
        // container, as the stacked agent takes its height; flex-1 and the row's stretch give it both sizes.
        <div className="@container-size/detail flex min-h-0 min-w-0 flex-1 flex-col">
          {shownEpic ? (
            <EpicPage
              key={shownEpic.id}
              epic={shownEpic}
              tasks={tasks}
              now={now}
              request={request}
              send={send}
              taskRow={(task) => taskRow(task)}
              onNewTask={() => {
                setCreatingIn(shownEpic.state === 'open' ? shownEpic.id : null);
                setCreating(true);
              }}
              onDeleted={() => setSelectedId(null)}
              onGoToPane={onGoToPane}
              back={
                (narrow || timeline) && (
                  <Button
                    label={timeline ? 'Timeline' : 'All tasks'}
                    icon={<ArrowLeft />}
                    variant="ghost"
                    size="sm"
                    className="justify-self-start self-start"
                    onClick={() => setSelectedId(null)}
                  />
                )
              }
            />
          ) : selected ? (
            <TaskDetail
              key={selected.id}
              task={selected}
              tasks={tasks}
              now={now}
              act={(action) => act(selected.id, action)}
              isBusy={(type) => busy.has(`${selected.id}:${type}`)}
              confirm={(c) => setConfirm({ ...c, id: selected.id })}
              onAddReview={() => setAddingTo(selected.id)}
              onEdit={() => setEditingId(selected.id)}
              onGoToPane={onGoToPane}
              paneExists={paneExists}
              send={send}
              back={
                (narrow || timeline) && (
                  <Button
                    label={timeline ? 'Timeline' : 'All tasks'}
                    icon={<ArrowLeft />}
                    variant="ghost"
                    size="sm"
                    className="justify-self-start"
                    onClick={() => setSelectedId(null)}
                  />
                )
              }
            />
          ) : missingEpic ? (
            <VStack hAlign="center" vAlign="center" className="h-full" data-epic-missing>
              <EmptyState
                icon={<Icon icon={Layers} size="lg" color="secondary" />}
                title={`No epic E${selectedEpicId}`}
                description="It was deleted, or the link is out of date."
                actions={
                  <Button
                    label={timeline ? 'Timeline' : 'All tasks'}
                    icon={<ArrowLeft />}
                    variant="secondary"
                    onClick={() => setSelectedId(null)}
                  />
                }
              />
            </VStack>
          ) : (
            <VStack className="min-h-0 flex-1 overflow-auto" gap={4}>
              {nothing && empty}
            </VStack>
          )}
        </div>
      )}
    </HStack>
  );
}

/** Renders more finished tasks when clicked, or once it nears the bottom of the list's scroll container. */
function ShowMoreFinished({ hidden, onShow }: { hidden: number; onShow: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  // A new observer after each batch reports at once, so batches follow while it stays near.
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) onShow();
      },
      { root: el.closest('[data-task-list]'), rootMargin: '0px 0px 400px 0px' },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, [hidden, onShow]);
  return (
    <div ref={ref} data-task-show-more>
      <Button label={`Show more (${hidden} hidden)`} variant="ghost" size="sm" onClick={onShow} />
    </div>
  );
}

/** What a cancellation or deletion of `task` does to the tasks waiting for it. */
function dependentsNote(task: Task, tasks: Task[]): string {
  const { canceled, drafts, unblocked } = cancelEffects(task, tasks);
  const ended = canceled.length ? 'the canceled tasks' : 'it';
  return [
    canceled.length &&
      ` ${taskRefs(canceled)} ${canceled.length > 1 ? 'are' : 'is'} canceled too, as ${canceled.length > 1 ? 'they wait' : 'it waits'} for it.`,
    drafts.length && ` Drafts ${taskRefs(drafts)} can't start until they no longer wait for ${ended}.`,
    unblocked.length && ` ${taskRefs(unblocked)} no longer ${unblocked.length > 1 ? 'wait' : 'waits'} for ${ended}.`,
  ]
    .filter(Boolean)
    .join('');
}

function deleteDraft(task: Task, tasks: Task[]): Confirm {
  const note = dependentsNote(task, tasks);
  return {
    title: `Delete draft #${task.id}?`,
    description: note
      ? `Removes it from the list, as if it were canceled.${note}`
      : 'Removes it from the list. It never started, so nothing else changes.',
    actionLabel: 'Delete',
    action: { type: 'delete' },
  };
}

/** The stage of what the task is doing, while it's doing something. */
function currentStage(task: Task): TaskStage | null {
  if (task.phase === 'running') {
    const step = task.steps[task.steps.length - 1];
    return step ? stepStage(step.kind) : null;
  }
  return task.phase === 'ready' || task.phase === 'merged' ? 'merge' : null;
}

/** An epic folded to one row: where it stands, its progress, and its tokens; unfolds to its tasks. */
function EpicRow({
  epic,
  tasks,
  isSelected,
  isExpanded,
  onSelect,
  onToggle,
}: {
  epic: EpicView;
  /** Its tasks. */
  tasks: Task[];
  isSelected: boolean;
  isExpanded: boolean;
  onSelect: () => void;
  onToggle: () => void;
}) {
  const status = epicStatus(epic, tasks);
  const waiting = needsYou(tasks);
  return (
    <ListItem
      data-epic-row={epic.id}
      isSelected={isSelected}
      align="start"
      startContent={
        <IconButton
          label={isExpanded ? `Fold E${epic.id}` : `Unfold E${epic.id}`}
          icon={isExpanded ? <ChevronDown /> : <ChevronRight />}
          variant="ghost"
          size="sm"
          isDisabled={tasks.length === 0}
          onClick={onToggle}
          data-epic-toggle={epic.id}
        />
      }
      label={
        <Text maxLines={1}>
          <Text type="inherit" color="secondary" hasTabularNumbers>
            E{epic.id}
          </Text>{' '}
          {epic.title}
        </Text>
      }
      description={
        <VStack gap={0.5}>
          <HStack gap={1.5} vAlign="center" wrap="wrap">
            {status !== 'open' && (
              <Badge label={EPIC_STATUS_LABELS[status]} variant={status === 'idle' ? 'success' : 'neutral'} />
            )}
            {waiting > 0 && <Badge label={`${waiting} need${waiting === 1 ? 's' : ''} you`} variant="warning" />}
            <Text type="supporting" maxLines={1} data-epic-row-progress>
              {progressText(epicProgress(tasks))}
            </Text>
          </HStack>
        </VStack>
      }
      endContent={<EpicTokens tokens={epic.tokens} label={formatTokens(epic.tokens).replace(' tokens', '')} />}
      onClick={onSelect}
    />
  );
}

function TaskRow({
  task,
  tasks,
  now,
  isSelected,
  nested = false,
  onSelect,
}: {
  task: Task;
  tasks: Task[];
  now: number;
  isSelected: boolean;
  /** Listed under its epic. */
  nested?: boolean;
  onSelect: () => void;
}) {
  const animate = useAnimate(task);
  const workspace = useTaskWorkspace(task);
  const stage = currentStage(task);
  const waiting = waitingSummary(task, tasks);
  const blocks = dependents(task, tasks);
  return (
    <ListItem
      data-task-row={task.id}
      isSelected={isSelected}
      className={nested ? 'ml-8' : undefined}
      align="start"
      label={
        <Text maxLines={1}>
          <Text type="inherit" color="secondary" hasTabularNumbers>
            #{task.id}
          </Text>{' '}
          {task.title}
        </Text>
      }
      description={
        <VStack gap={0.5}>
          <HStack gap={1.5} vAlign="center">
            {task.phase === 'draft' && <Badge label="Draft" variant="purple" />}
            {task.phase === 'blocked' && <Badge label="Blocked" variant="neutral" />}
            {stage && !task.attention && (
              <Icon
                icon={STAGE_ICONS[stage]}
                size="xsm"
                color={STAGE_COLORS[stage]}
                label={STAGE_LABELS[stage]}
                className={clsx('shrink-0', animate && 'btm-task-breathe')}
              />
            )}
            <Text type="supporting" maxLines={2} className={clsx(animate && 'btm-task-shimmer')}>
              {waiting ?? taskStatus(task)}
            </Text>
          </HStack>
          {blocks.length > 0 && (
            <Text type="supporting" color="secondary" maxLines={1} data-task-blocks>
              Blocks {taskRefs(blocks.map((t) => t.id))}
            </Text>
          )}
          <Text type="supporting" maxLines={1} className="btm-mono">
            {workspace?.repo_name ?? task.repo_name ?? task.repo}
            {workspace?.branch && (
              <Text type="inherit" color="secondary">
                {' '}
                {workspace.branch}
              </Text>
            )}
          </Text>
        </VStack>
      }
      endContent={
        <Text type="supporting" color="secondary" hasTabularNumbers>
          {formatSince(task.attention?.since ?? task.created_at, now)}
        </Text>
      }
      onClick={onSelect}
    />
  );
}

interface DetailProps {
  task: Task;
  tasks: Task[];
  now: number;
  act: (action: TaskAction) => Promise<void>;
  isBusy: (type: TaskAction['type']) => boolean;
  confirm: (confirm: Confirm) => void;
  onAddReview: () => void;
  onEdit: () => void;
  onGoToPane: (paneId: string) => void;
  paneExists: (paneId: string | null) => boolean;
  send: (msg: ClientMessage) => void;
  /** Leads back to the list or timeline, where they don't show beside it. */
  back: ReactNode;
}

function TaskDetail({
  task,
  tasks,
  now,
  act,
  isBusy,
  confirm,
  onAddReview,
  onEdit,
  onGoToPane,
  paneExists,
  send,
  back,
}: DetailProps) {
  const animate = useAnimate(task);
  const animations = useStore((s) => getAnimations(s.config));
  const isDraft = task.phase === 'draft';
  const finished = task.phase === 'done' || task.phase === 'canceled';
  const current = task.phase === 'running' ? task.steps[task.steps.length - 1] : undefined;
  const workspace = useTaskWorkspace(task);
  const pane = focusPane(task, workspace);
  // A finished task's agents are done; the pane may stay until cleanup.
  const agentPane = !finished && paneExists(pane) ? pane : null;
  const attention = task.attention;
  const prOpen = task.pr?.status === 'draft' || task.pr?.status === 'open';

  const actions = isDraft ? (
    <HStack gap={2} wrap="wrap">
      <Button
        label="Start"
        size="sm"
        variant="primary"
        isDisabled={isBusy('start')}
        onClick={() => void act({ type: 'start' })}
      />
      <Button label="Edit draft" size="sm" variant="secondary" onClick={onEdit} />
      <Button
        label="Delete"
        size="sm"
        variant="ghost"
        isDisabled={isBusy('delete')}
        onClick={() => confirm(deleteDraft(task, tasks))}
      />
    </HStack>
  ) : (
    <HStack gap={2} wrap="wrap">
      {!agentPane && paneExists(pane) && (
        <Button
          label="Go to pane"
          variant={attention ? 'primary' : 'secondary'}
          size="sm"
          onClick={() => pane && onGoToPane(pane)}
        />
      )}
      {(attention?.reason === 'question' || attention?.reason === 'agent_error') && current?.launched && (
        <Button
          label="Remind to report"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('nudge')}
          onClick={() => void act({ type: 'nudge' })}
        />
      )}
      {(attention?.reason === 'question' || attention?.reason === 'agent_error') && current && (
        <Button
          label="Dismiss"
          size="sm"
          variant="ghost"
          tooltip="Hides this notice until the agent works again."
          isDisabled={isBusy('dismiss')}
          onClick={() => void act({ type: 'dismiss' })}
        />
      )}
      {current && !current.report && (
        <Button
          label="Mark step done"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('mark_done')}
          onClick={() => void act({ type: 'mark_done', summary: null })}
        />
      )}
      {current && (
        <Button
          label="Restart step"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('restart_step')}
          onClick={() =>
            confirm({
              title: `Restart ${stepLabel(current)}?`,
              description: (() => {
                const followUp = followsUp(task, current.kind) && FOLLOW_UPS[current.kind];
                return followUp
                  ? `Sends the ${followUp[0]} to the ${followUp[1]} again, or starts a new ${followUp[1]} if it stopped or its pane was closed.`
                  : 'Closes the step’s pane, stopping its agent, and starts a new agent for the step. Changes it committed stay.';
              })(),
              actionLabel: 'Restart step',
              action: { type: 'restart_step' },
            })
          }
        />
      )}
      {attention && (attention.reason === 'error' || attention.reason === 'pr_closed') && (
        <Button
          label="Retry"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('retry')}
          onClick={() => void act({ type: 'retry' })}
        />
      )}
      {task.phase === 'ready' && prOpen && (task.pr?.checks === 'failure' || !!task.pr?.failed.length) && (
        <Button
          label="Fix checks"
          size="sm"
          variant={attention ? 'primary' : 'secondary'}
          isDisabled={isBusy('fix_checks')}
          onClick={() => void act({ type: 'fix_checks' })}
        />
      )}
      {task.phase === 'ready' && prOpen && task.pr?.conflicts && (
        <Button
          label="Resolve conflicts"
          size="sm"
          variant={attention ? 'primary' : 'secondary'}
          isDisabled={isBusy('resolve_conflicts')}
          onClick={() => void act({ type: 'resolve_conflicts' })}
        />
      )}
      {task.phase === 'ready' && prOpen && task.merge_requested_at == null && (
        <Button
          label="Merge"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('merge')}
          onClick={() =>
            confirm({
              title: task.pr
                ? `Merge ${FORGES[task.pr.forge].change} ${changeRef(task.pr.forge, task.pr.number)}?`
                : 'Merge?',
              description: `Asks ${task.pr ? FORGES[task.pr.forge].name : 'the forge'} to merge it, or to queue it when the branch needs that. Once merged, btmux removes the task’s worktree, window, and branch.`,
              actionLabel: 'Merge',
              action: { type: 'merge' },
            })
          }
        />
      )}
      {canChangeStages(task) && task.stages.length < MAX_STAGES && (
        <Button label="Add review" icon={<Plus />} size="sm" variant="secondary" onClick={onAddReview} />
      )}
      {task.phase === 'blocked' && (
        <Button
          label="Back to draft"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('back_to_draft')}
          onClick={() => void act({ type: 'back_to_draft' })}
        />
      )}
      {!finished && (
        <Button
          label="Cancel task"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('cancel')}
          onClick={() =>
            confirm({
              title: `Cancel task #${task.id}?`,
              description:
                (task.phase === 'blocked'
                  ? 'It never started, so there is nothing to clean up.'
                  : 'Stops its agents. The worktree, branch, and any pull request stay until you clean up.') +
                dependentsNote(task, tasks),
              actionLabel: 'Cancel task',
              action: { type: 'cancel' },
              option:
                workspace?.phase === 'active' && !workspace.missing
                  ? {
                      label: 'Keep the workspace',
                      tip: `W${workspace.id} stays as a standalone workspace, with its worktree, branch, window, and first agent, for you to go on working in and clean up when you're done. The task's own agents stop.`,
                      apply: (keep_workspace) => ({ type: 'cancel', keep_workspace }),
                    }
                  : undefined,
            })
          }
        />
      )}
      {finished && (
        <Button
          label="Duplicate"
          size="sm"
          variant="secondary"
          tooltip="Saves a new draft with this task's title, description, and settings as it ran."
          isDisabled={isBusy('duplicate')}
          onClick={() => void act({ type: 'duplicate' })}
        />
      )}
      {(finished || task.phase === 'ready' || task.phase === 'merged') &&
        workspace?.worktree &&
        workspace.phase !== 'cleaned_up' && (
          <Button
            label="Clean up"
            size="sm"
            variant="secondary"
            isDisabled={isBusy('clean_up')}
            onClick={() =>
              confirm({
                title: 'Remove the worktree?',
                description:
                  `Removes ${workspace.worktree}, its window, and uncommitted changes in it. The branch ${workspace.branch ?? ''} stays.` +
                  // Unmerged, the task ends as if canceled.
                  (task.phase === 'ready' && task.pr?.status !== 'merged' ? dependentsNote(task, tasks) : ''),
                actionLabel: 'Remove worktree',
                action: { type: 'clean_up', keep_branch: true },
              })
            }
          />
        )}
      {finished && (
        <Button
          label="Delete"
          size="sm"
          variant="ghost"
          isDisabled={isBusy('delete')}
          onClick={() =>
            confirm({
              title: `Delete task #${task.id}?`,
              description: 'Removes it from the list. Its branch and pull request are not touched.',
              actionLabel: 'Delete',
              action: { type: 'delete' },
            })
          }
        />
      )}
    </HStack>
  );

  // From 50rem (a 13" laptop's detail column with the sidebar and list shown), the agent takes half, beside the
  // details at full height, and only the details scroll; narrower, between the actions and the facts. One tree
  // for both, so the agent's terminal and socket stay.
  return (
    <div
      data-task-detail={task.id}
      className={clsx(
        'grid min-h-0 min-w-0 flex-1 grid-cols-[minmax(0,1fr)] content-start gap-4 overflow-auto',
        agentPane &&
          '@min-[50rem]/detail:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] @min-[50rem]/detail:grid-rows-[minmax(0,1fr)] @min-[50rem]/detail:content-stretch @min-[50rem]/detail:gap-6 @min-[50rem]/detail:overflow-hidden',
      )}
    >
      {/* Its children are the stack's rows until split, when it is the column that scrolls. */}
      <div
        data-task-details
        className={clsx(
          'contents',
          agentPane &&
            '@min-[50rem]/detail:grid @min-[50rem]/detail:min-h-0 @min-[50rem]/detail:grid-cols-[minmax(0,1fr)] @min-[50rem]/detail:content-start @min-[50rem]/detail:gap-4 @min-[50rem]/detail:overflow-auto',
        )}
      >
        {back}
        <VStack gap={1}>
          <HStack gap={2} vAlign="center" wrap="wrap">
            <Text type="large" hasTabularNumbers className="min-w-0 [overflow-wrap:anywhere]">
              #{task.id} {task.title}
            </Text>
            {isDraft && <Badge label="Draft" variant="purple" />}
            {task.phase === 'blocked' && <Badge label="Blocked" variant="neutral" />}
          </HStack>
          <Text type="supporting" color="secondary">
            <Text type="inherit" className={clsx(animate && 'btm-task-shimmer')}>
              {taskStatus(task)}
            </Text>{' '}
            · created {formatSince(task.created_at, now)} ago
          </Text>
        </VStack>
        {task.body && (
          // TaskDetail is keyed by task, so another task starts collapsed.
          <CollapsibleText text={task.body} data-task-description />
        )}
        {attention && (
          <Banner
            status={
              ['error', 'agent_error', 'checks_failed', 'conflicts'].includes(attention.reason) ? 'error' : 'warning'
            }
            title={attentionTitle(task)}
            description={attention.message ?? undefined}
          />
        )}
        {actions}
        {/* After the agent while stacked. */}
        <div className="order-2 grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4">
          <TaskFacts task={task} now={now} act={act} isBusy={isBusy} />
          <TaskDependencies task={task} tasks={tasks} act={act} isBusy={isBusy} />
          <TaskTimelineRow task={task} now={now} onSegment={(segment) => revealRow(task, segment, animations)} />
          <TaskSteps
            task={task}
            animate={animate}
            onRemoveStage={
              canChangeStages(task) && !isBusy('remove_stage')
                ? (index) => void act({ type: 'remove_stage', index, expected_stages: task.stages })
                : undefined
            }
          />
        </div>
      </div>
      {/* Under what it may be asking while stacked, so it has the width to draw; keyed, so another step's pane gets its own. */}
      {agentPane && (
        <div className="order-1 flex min-w-0 flex-col">
          <TaskAgent
            key={agentPane}
            {...paneRole(task, workspace, agentPane)}
            paneId={agentPane}
            send={send}
            onGoToPane={onGoToPane}
          />
        </div>
      )}
    </div>
  );
}

/** Scrolls the Steps row a timeline segment stands for into view: its step, round of checks, or the merge. */
function revealRow(task: Task, segment: Segment, animations: boolean) {
  let selector: string | null = null;
  if (segment.stepIndex != null) selector = `[data-task-step-index="${segment.stepIndex}"]`;
  else if (segment.round) selector = `[data-task-round="${task.check_rounds.indexOf(segment.round)}"]`;
  else if (segment.role === 'merge') selector = '[data-task-step="merge"]';
  const row = selector && document.querySelector<HTMLElement>(`[data-task-detail="${task.id}"] ${selector}`);
  if (!row) return;
  row.scrollIntoView({ block: 'center', behavior: animations ? 'smooth' : 'auto' });
  if (!row.hasAttribute('tabindex')) row.tabIndex = -1;
  row.focus({ preventScroll: true });
}

function linkStatus(state: LinkState, upstream: Task | null): string {
  if (!upstream) return 'deleted';
  if (state === 'met') return endedUnmerged(upstream) ? 'ended without a merge' : 'merged';
  if (state === 'dead') return 'canceled';
  return taskStatus(upstream);
}

/** What the task waits for, editable while blocked, and the tasks waiting for it. */
function TaskDependencies({
  task,
  tasks,
  act,
  isBusy,
}: { task: Task; tasks: Task[] } & Pick<DetailProps, 'act' | 'isBusy'>) {
  const links = dependencyLinks(task, tasks);
  const waiting = dependents(task, tasks);
  const summary = waitingSummary(task, tasks);
  if (!links.length && !waiting.length && task.phase !== 'blocked') return null;
  return (
    <VStack gap={2} data-task-deps={task.id}>
      <Text type="label">Dependencies</Text>
      {summary && (
        <Text type="supporting" color="secondary" data-task-waiting>
          {summary}
        </Text>
      )}
      {task.phase === 'blocked' ? (
        <DependencyPicker
          value={task.dependencies}
          onChange={(dependencies) => {
            if (!isBusy('set_dependencies')) void act({ type: 'set_dependencies', dependencies });
          }}
          tasks={tasks}
          self={task.id}
        />
      ) : (
        links.map(({ dependency, task: upstream, state }) => (
          <Text key={dependency.task} type="supporting">
            <Text type="inherit" color="secondary" hasTabularNumbers>
              #{dependency.task}
            </Text>{' '}
            {upstream?.title ?? 'Deleted task'} · {linkStatus(state, upstream)} · if canceled:{' '}
            {dependency.on_cancel === 'cancel' ? 'cancel too' : 'start anyway'}
          </Text>
        ))
      )}
      {waiting.length > 0 && (
        <Text type="supporting" color="secondary" data-task-blocks>
          Blocks {taskRefs(waiting.map((t) => t.id))}
        </Text>
      )}
    </VStack>
  );
}

function attentionTitle(task: Task): string {
  const step = task.phase === 'running' ? task.steps[task.steps.length - 1] : undefined;
  const where = step ? ` (${stepLabel(step)})` : '';
  switch (task.attention?.reason) {
    case 'question':
      return `The agent may be asking you something${where}`;
    case 'agent_error':
      return `The agent stopped on an error${where}`;
    case 'blocked':
      return `The agent is waiting for a decision${where}`;
    case 'agent_exited':
      return `The agent stopped${where}`;
    case 'pane_closed':
      return `The step's pane was closed${where}`;
    case 'checks_failed':
      return 'Checks failed on the pull request';
    case 'conflicts':
      return 'The pull request conflicts with its base';
    case 'forge_unreachable':
      return task.pr
        ? `Can’t reach the ${FORGES[task.pr.forge].change} on ${FORGES[task.pr.forge].name}; btmux keeps trying`
        : 'Can’t reach the pull request; btmux keeps trying';
    case 'pr_closed':
      return 'The pull request was closed';
    default:
      return 'Something went wrong';
  }
}

const MERGE_LABELS: Record<MergeMode, string> = {
  auto: 'Automatic, once checks pass',
  manual: 'By you',
};

const USAGE_TIP =
  'Tokens in and out, cost when the agent reports it, and tool calls, from the agents’ telemetry, summed over the task’s steps, restarted attempts included. Active time leaves out the time the task waited for you. “—” means no telemetry: Antigravity reports none.';

function TaskFacts({ task, now, act, isBusy }: { task: Task; now: number } & Pick<DetailProps, 'act' | 'isBusy'>) {
  const time = taskTime(task, now);
  const workspace = useTaskWorkspace(task);
  const epic = useStore((s) => (task.epic == null ? undefined : s.epics.find((e) => e.id === task.epic)));
  // What its prompt quoted from its epic: a running task's current (last) step's, once launched, else its last
  // launched step's.
  const running = task.phase === 'running';
  const current = running ? task.steps[task.steps.length - 1] : [...task.steps].reverse().find((step) => step.launched);
  const quoted = current?.launched ? current.quoted : undefined;
  const cleanedUp = workspace?.phase === 'cleaned_up';
  const switchable = !['draft', 'blocked', 'merged', 'done', 'canceled'].includes(task.phase) && !cleanedUp;
  const profile = task.request && 'profile' in task.request ? task.request.profile.trim() : null;
  const branch = workspace?.branch;
  const base = workspace?.base ?? task.requested_base;
  const facts: [string, React.ReactNode][] = [
    ['Profile', profile],
    [
      'Epic',
      task.epic != null && (
        <HStack key="epic" gap={2} vAlign="center" wrap="wrap" data-task-epic="">
          <Link href={epicPath(task.epic)} as={RouterLink} data-task-epic-link>
            E{task.epic}
            {epic && ` ${epic.title}`}
          </Link>
          {epic && <EpicTokens tokens={epic.tokens} label={`${formatTokens(epic.tokens)} of context`} />}
        </HStack>
      ),
    ],
    [
      running ? 'Step context' : 'Last step context',
      quoted?.tokens != null && (
        <HStack key="quoted" gap={2} vAlign="center" data-task-step-tokens={quoted.tokens}>
          <EpicTokens
            tokens={quoted.tokens}
            label={`${formatTokens(quoted.tokens)} at ${running ? 'the step' : 'the last step'}'s launch`}
          />
          <Text type="supporting" color="secondary" className="btm-mono">
            E{quoted.epic} at {quoted.commit.slice(0, 7)}
          </Text>
        </HStack>
      ),
    ],
    ['Repository', workspace?.repo_root ?? task.repo],
    [
      'Base branch',
      (task.phase === 'draft' || task.phase === 'blocked') && (task.requested_base ?? 'The remote’s default'),
    ],
    ['Branch', branch && `${branch}${base ? ` from ${base}` : ''}`],
    ['Worktree', !cleanedUp && workspace?.worktree],
    [
      'Workspace',
      workspace ? (
        <Link key="workspace" href={workspacePath(workspace.id)} as={RouterLink} data-task-workspace-link>
          W{workspace.id}
        </Link>
      ) : (
        task.released_workspace != null && (
          <HStack key="workspace" gap={2} vAlign="center">
            <Link href={workspacePath(task.released_workspace)} as={RouterLink} data-task-workspace-link>
              W{task.released_workspace}
            </Link>
            <Text type="supporting" color="secondary">
              kept as a standalone workspace
            </Text>
          </HStack>
        )
      ),
    ],
    [
      task.pr?.forge === 'gitlab' ? 'Merge request' : 'Pull request',
      task.pr && (
        <HStack gap={2} vAlign="center">
          <Link href={task.pr.url} isExternalLink>
            {changeRef(task.pr.forge, task.pr.number)}
          </Link>
          <Text type="supporting" color="secondary">
            {task.pr.status}
            {task.pr.checks && ` · checks ${task.pr.checks}`}
            {task.pr.conflicts && ' · conflicts with its base'}
          </Text>
        </HStack>
      ),
    ],
    ['Failed checks', !!task.pr?.failed.length && <FailedChecks checks={task.pr.failed} />],
    [
      'Usage',
      task.phase !== 'draft' && (
        <HStack key="usage" gap={1} vAlign="center" data-task-total-usage="">
          <Text hasTabularNumbers>
            {formatStepUsage(task.usage)}
            {time && ` · ${formatTimeSpent(time)}`}
          </Text>
          <InfoTip label="About usage" content={USAGE_TIP} />
        </HStack>
      ),
    ],
    [
      'Merging',
      switchable ? (
        <Selector
          key="merge"
          label="Merging"
          isLabelHidden
          size="sm"
          variant="ghost"
          options={(['auto', 'manual'] as const).map((value) => ({ value, label: MERGE_LABELS[value] }))}
          value={task.merge}
          isDisabled={isBusy('set_merge')}
          onChange={(merge) => {
            if (merge && merge !== task.merge) void act({ type: 'set_merge', merge: merge as MergeMode });
          }}
        />
      ) : (
        <Text key="merge">{MERGE_LABELS[task.merge]}</Text>
      ),
    ],
    [
      'Approval mode',
      <HStack key="permissions" gap={1} vAlign="center">
        <Text>
          {permissionsLabel(task.permissions)}
          {task.permissions === 'bypass' && ' · no sandbox'}
        </Text>
        <InfoTip label="Approval modes" content={PERMISSIONS_TIP} />
      </HStack>,
    ],
  ];
  return (
    <VStack gap={1}>
      {facts.map(
        ([label, value]) =>
          value && (
            <HStack key={label} gap={2} vAlign="start">
              <Text type="supporting" color="secondary" className="w-28 shrink-0">
                {label}
              </Text>
              {typeof value === 'string' ? <Text className="btm-mono min-w-0 break-all">{value}</Text> : value}
            </HStack>
          ),
      )}
    </VStack>
  );
}

function FailedChecks({ checks }: { checks: FailedCheck[] }) {
  return (
    <VStack gap={0.5} className="min-w-0">
      {checks.map((check, index) =>
        check.url ? (
          <Link key={`${check.name}-${check.url}-${index}`} href={check.url} isExternalLink>
            {check.name}
          </Link>
        ) : (
          <Text key={`${check.name}-${index}`}>{check.name}</Text>
        ),
      )}
    </VStack>
  );
}

const ROUND_STATUS: Partial<Record<ChecksRound['state'], 'success' | 'error' | 'warning'>> = {
  passed: 'success',
  failed: 'error',
  stopped: 'warning',
};

/** A row's label, description, status, and details. */
function rowView(task: Task, row: TaskRow, progress: RowProgress) {
  const attention = progress === 'active' && task.attention ? ('warning' as const) : undefined;
  switch (row.type) {
    case 'step': {
      const { step } = row;
      const real = 'agent' in step ? step : undefined;
      const agent = stepAgent(task, step);
      let state: string | null = null;
      if (!real) state = 'planned';
      else if (task.phase === 'canceled' && real.ended_at === null) state = 'canceled';
      else if (!real.launched) state = real.ended_at == null ? 'starting' : 'not started';
      const label = stepLabel(step);
      return {
        label,
        description: [agent && agentLabel(agent, real?.models, real?.launched), state].filter(Boolean).join(' · '),
        status: attention ?? (progress === 'done' ? ('success' as const) : undefined),
        details: real && (real.launched || real.attempts.length > 0 || real.report) && (
          <VStack gap={0.5}>
            <StepStats task={task} step={real} />
            {real.report && <StepReport report={real.report} step={label} />}
          </VStack>
        ),
      };
    }
    case 'checks': {
      const { round } = row;
      return {
        label: 'Checks',
        description: progress === 'planned' ? 'On the pull request · planned' : checksSummary(round),
        status: (round && ROUND_STATUS[round.state]) ?? attention,
        details: !!round?.failed.length && <FailedChecks checks={round.failed} />,
      };
    }
    case 'merge':
      return {
        label: 'Merge',
        description: mergeSummary(task),
        status: attention ?? (progress === 'done' ? ('success' as const) : undefined),
        details: undefined,
      };
  }
}

/** A step's time, active and waiting, and what its agents used. */
function StepStats({ task, step }: { task: Task; step: Step }) {
  const running = step.ended_at == null && task.finished_at == null;
  const now = useNow(running ? 15_000 : null);
  const time = stepTime(task, step, now);
  if (!time) return null;
  const count = step.attempts.length + (step.launched ? 1 : 0);
  const attempts = count > 1 ? ` · ${count} attempts` : '';
  return (
    <Text type="supporting" color="secondary" hasTabularNumbers data-task-usage="">
      {formatTimeSpent(time)}
      {attempts} · {formatStepUsage(step.usage)}
    </Text>
  );
}

/** A step's report, its summary's first line until expanded. */
function StepReport({ report, step }: { report: Report; step: string }) {
  return (
    <CollapsibleText
      text={report.summary}
      type="supporting"
      name={step}
      details={
        report.findings && (
          <Text type="supporting" color="secondary" className="whitespace-pre-wrap [overflow-wrap:anywhere]">
            {report.findings}
          </Text>
        )
      }
    />
  );
}

/** Text showing its first line until expanded, then `details` below it. */
export function CollapsibleText({
  text,
  type,
  name,
  details,
  ...dataProps
}: {
  text: string;
  type?: 'supporting';
  /** What the toggle's label names, e.g. "Show more for Review 1". */
  name?: string;
  details?: React.ReactNode;
  [data: `data-${string}`]: unknown;
}) {
  const [open, setOpen] = useState(false);
  const { ref, isTruncated } = useTruncation({ maxLines: 1, isExpanded: open });
  const id = useId();
  const label = open ? 'Show less' : 'Show more';
  return (
    <VStack gap={1} hAlign="start">
      <VStack gap={1} id={id} className="w-full">
        <Text
          {...dataProps}
          ref={ref}
          type={type}
          className={open ? 'whitespace-pre-wrap [overflow-wrap:anywhere]' : 'block truncate'}
        >
          {open ? text : text.split('\n', 1)[0]}
        </Text>
        {open && details}
      </VStack>
      {(open || isTruncated || !!details || text.includes('\n')) && (
        <Button
          label={label}
          variant="ghost"
          size="sm"
          icon={<Icon icon={open ? ChevronUp : ChevronDown} size="xsm" />}
          aria-expanded={open}
          aria-controls={id}
          aria-label={name ? `${label} for ${name}` : undefined}
          onClick={() => setOpen(!open)}
        />
      )}
    </VStack>
  );
}

/** How long a row took, counting up while it runs. */
function RowTime({ timing }: { timing: RowTiming }) {
  const now = useNow('startedAt' in timing ? 1_000 : null);
  const took = formatDuration('startedAt' in timing ? now - timing.startedAt : timing.seconds);
  return (
    <Text type="supporting" color="secondary" hasTabularNumbers className="ms-auto whitespace-nowrap" data-task-time="">
      {took}
    </Text>
  );
}

function TaskSteps({
  task,
  animate,
  onRemoveStage,
}: {
  task: Task;
  animate: true | undefined;
  /** Removes a review stage that hasn't started. */
  onRemoveStage?: (index: number) => void;
}) {
  // Steps taken, with their checks, then those still planned, in runs by stage.
  const rows = taskRows(task);
  const started = stagesStarted(task);
  /** The review stage a planned row removes, if it can be removed. */
  const removable = (row: TaskRow) =>
    onRemoveStage &&
    row.type === 'step' &&
    !('agent' in row.step) &&
    (row.step.kind === 'review' || row.step.kind === 'self_review') &&
    row.step.stage != null &&
    row.step.stage >= started
      ? row.step.stage
      : null;
  const groups: { stage: TaskStage; rows: typeof rows }[] = [];
  for (const entry of rows) {
    const stage = rowStage(entry.row);
    const last = groups[groups.length - 1];
    if (last?.stage === stage) last.rows.push(entry);
    else groups.push({ stage, rows: [entry] });
  }
  return (
    <VStack gap={1}>
      <HStack gap={1} vAlign="center">
        <Text type="label">Steps</Text>
        <InfoTip
          label="About steps"
          content="Steps are grouped by stage, each in its color, and those still to come are dimmed. A fix runs only when its review finds something for the implementer, and a plan revision only when the plan review finds something for the planner. Once the steps are done, the pull request's checks run, then it is merged. When checks fail, the implementer fixes them, up to [tasks] fix-checks times, and they run again. When the pull request conflicts with its base, the implementer merges the base in."
        />
      </HStack>
      <VStack gap={2}>
        {groups.map(({ stage, rows }, group) => {
          // The active row; with none, all done or not reached.
          const active = rows.findIndex((r) => r.progress === 'active');
          const local = active >= 0 ? active : rows.every((r) => r.progress === 'done') ? rows.length : -1;
          const underway = active >= 0;
          return (
            <VStack
              key={`${stage}-${group}`}
              gap={1}
              data-task-stage={stage}
              data-task-animate={underway ? animate : undefined}
              className="btm-task-stage"
            >
              <HStack gap={1.5} vAlign="center">
                <Icon icon={STAGE_ICONS[stage]} size="xsm" color={STAGE_COLORS[stage]} />
                <Text type="supporting" color={underway ? 'primary' : 'secondary'}>
                  {STAGE_LABELS[stage]}
                </Text>
              </HStack>
              <Stepper
                activeStep={local}
                orientation="vertical"
                density="compact"
                label={`Task #${task.id} ${STAGE_LABELS[stage].toLowerCase()} steps`}
              >
                {rows.map(({ row, progress }, index) => {
                  const view = rowView(task, row, progress);
                  const timing = rowTiming(task, row);
                  const stage = removable(row);
                  return (
                    <StepperStep
                      key={rowKey(row, index)}
                      step={index}
                      label={view.label}
                      description={view.description}
                      status={view.status}
                      data-task-step={row.type === 'step' ? row.step.kind : row.type}
                      data-task-step-index={
                        row.type === 'step' && 'agent' in row.step ? task.steps.indexOf(row.step) : undefined
                      }
                      data-task-round={
                        row.type === 'checks' && row.round ? task.check_rounds.indexOf(row.round) : undefined
                      }
                      endContent={
                        stage != null ? (
                          <IconButton
                            label={`Remove ${view.label.toLowerCase()}`}
                            icon={<X />}
                            variant="ghost"
                            size="sm"
                            onClick={() => onRemoveStage?.(stage)}
                          />
                        ) : (
                          timing && <RowTime timing={timing} />
                        )
                      }
                    >
                      {view.details}
                    </StepperStep>
                  );
                })}
              </Stepper>
            </VStack>
          );
        })}
      </VStack>
    </VStack>
  );
}

function rowKey(row: TaskRow, index: number): string {
  switch (row.type) {
    case 'step':
      return `${row.step.kind}-${row.step.stage}-${index}`;
    case 'checks':
      return `checks-${row.round?.after ?? 'next'}-${index}`;
    case 'merge':
      return 'merge';
  }
}

/** A confirmation with a switch that changes what it does. */
function OptionConfirmDialog({
  confirm,
  onClose,
  onAction,
}: {
  confirm: Confirm | null;
  onClose: () => void;
  onAction: (action: TaskAction) => void;
}) {
  const [on, setOn] = useState(false);
  useEffect(() => setOn(false), [confirm]);
  return (
    <Dialog
      isOpen={confirm !== null}
      onOpenChange={(value) => {
        if (!value) onClose();
      }}
      {...dialogSize('S')}
      onKeyDown={(e: React.KeyboardEvent) => {
        if (layerTakesEscape(e)) return;
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          onClose();
        }
      }}
    >
      <Layout
        header={<DialogHeader title={confirm?.title ?? ''} onOpenChange={(value) => !value && onClose()} />}
        content={
          <LayoutContent padding={4}>
            <VStack gap={3} data-task-confirm>
              <Text>{confirm?.description}</Text>
              {confirm?.option && (
                <Switch
                  label={confirm.option.label}
                  labelTooltip={confirm.option.tip}
                  size="sm"
                  value={on}
                  onChange={setOn}
                />
              )}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="end">
              <Button label="Back" variant="secondary" onClick={onClose} />
              <Button
                label={confirm?.actionLabel ?? ''}
                variant="destructive"
                onClick={() => confirm?.option && onAction(confirm.option.apply(on))}
              />
            </HStack>
          </LayoutFooter>
        }
      />
    </Dialog>
  );
}
