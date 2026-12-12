import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { useNavigate } from 'react-router-dom';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { List, ListItem } from '@astryxdesign/core/List';
import { Button } from '@astryxdesign/core/Button';
import { Text } from '@astryxdesign/core/Text';
import { Badge } from '@astryxdesign/core/Badge';
import { Collapsible } from '@astryxdesign/core/Collapsible';
import { EmptyState } from '@astryxdesign/core/EmptyState';
import { Icon } from '@astryxdesign/core/Icon';
import { TextInput } from '@astryxdesign/core/TextInput';
import { useMediaQuery } from '@astryxdesign/core/hooks';
import { ArrowLeft, Layers, Plus } from 'lucide-react';
import { NARROW_QUERY } from '../../lib/touch';
import type { EpicView, TaskView as Task } from '../../generated/protocol';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { draftView } from '../../lib/tasks';
import { taskPath } from '../../lib/views';
import {
  EPIC_STATUS_LABELS,
  PLANNER_STATE_LABELS,
  epicProgress,
  epicStatus,
  formatTokens,
  matchesEpicFilter,
  needsYou,
  progressText,
  sortEpics,
} from '../../lib/epics';
import { EpicPage, EpicTokens, PLANNER_BADGE } from './EpicPage';
import { useEpicActions, usePlannerState, type EpicActions } from './epicActions';
import { usePageKeys, usePageKeysHost } from '../../hooks/usePageKeys';
import { controlStep, focusSection, sectionStep, type PageKeyTable } from '../../lib/agentKeys';
import type { NewRequest } from '../../lib/newItem';
import { TaskListRow, useNow } from './TasksView';

interface Props {
  send: (msg: ClientMessage) => void;
  request: (msg: ClientMessage) => Promise<string | null>;
  /** Shows the pane in the Panes view. */
  onGoToPane: (paneId: string) => void;
  /** The epic the URL selects. */
  selectedId: number | null;
  /** Selects an epic, or none; `replace` replaces the history entry. */
  onSelect: (id: number | null, replace?: boolean) => void;
  /** Opens the New dialog. */
  onNew: (request: NewRequest) => void;
}

// Whether the Closed section is collapsed, per browser tab.
const CLOSED_COLLAPSED_KEY = 'oodi-epics-closed-collapsed';

function loadClosedCollapsed(): boolean {
  try {
    return sessionStorage.getItem(CLOSED_COLLAPSED_KEY) === '1';
  } catch {
    return false;
  }
}

function saveClosedCollapsed(collapsed: boolean) {
  try {
    if (collapsed) sessionStorage.setItem(CLOSED_COLLAPSED_KEY, '1');
    else sessionStorage.removeItem(CLOSED_COLLAPSED_KEY);
  } catch {
    // Storage may be unavailable; collapsing still works for this page.
  }
}

/** Epics in the Agents view: each with its progress, planner, and docs' tokens, beside the selected one's page. */
export function EpicsView({ send, request, onGoToPane, selectedId, onSelect, onNew }: Props) {
  const navigate = useNavigate();
  const epics = useStore((s) => s.epics);
  const epicsLoaded = useStore((s) => s.epicsLoaded);
  const stored = useStore((s) => s.tasks);
  const profiles = useStore((s) => s.taskProfiles);
  const defaultPermissions = useStore((s) => s.config?.task_permissions ?? 'auto');
  // Drafts with their profiles' settings, as the Tasks tab shows them.
  const tasks = useMemo(
    () => stored.map((task) => draftView(task, profiles, defaultPermissions)),
    [stored, profiles, defaultPermissions],
  );
  const now = useNow(15_000);
  const [filter, setFilter] = useState('');
  const [closedCollapsed, setClosedCollapsed] = useState(loadClosedCollapsed);
  const filtering = filter.trim() !== '';
  const matching = useMemo(() => sortEpics(epics).filter((epic) => matchesEpicFilter(epic, filter)), [epics, filter]);
  const openEpics = matching.filter((epic) => epic.state !== 'closed');
  const closedEpics = matching.filter((epic) => epic.state === 'closed');
  const selectedClosed = closedEpics.some((epic) => epic.id === selectedId);
  // A filter or a selected closed epic holds the Closed section open.
  const closedForced = filtering || selectedClosed;
  const closedShown = !closedCollapsed || closedForced;
  const ordered = closedShown ? [...openEpics, ...closedEpics] : openEpics;
  const toggleClosed = (open: boolean) => {
    setClosedCollapsed(!open);
    saveClosedCollapsed(!open);
  };
  const narrow = useMediaQuery(NARROW_QUERY);
  const selectedEpic = epics.find((epic) => epic.id === selectedId);
  // A route naming no epic (deleted, or a stale link) says so rather than showing another.
  const missing = selectedId !== null && !selectedEpic && epicsLoaded;
  const selected = selectedEpic ?? (narrow || missing ? undefined : ordered[0]);
  const nothing = epics.length === 0;
  const showList = !narrow || (!selected && !nothing && !missing);
  const showDetail = !narrow || !!selected || nothing || missing;

  const actions = useEpicActions(selected, tasks, request);
  const host = usePageKeysHost();
  const rootRef = useRef<HTMLDivElement>(null);
  // The section with focus, for the keys and hints that depend on it.
  const [section, setSection] = useState<string | null>(null);
  // Whether the filter field has focus.
  const [inFilter, setInFilter] = useState(false);
  const filterRef = useRef<HTMLDivElement>(null);

  /** Moves the selection, keeping focus on its row; narrow screens hide the list: keys stay on the view. */
  const moveTo = (next: EpicView | undefined) => {
    if (!next) return;
    onSelect(next.id, true);
    requestAnimationFrame(() => {
      const row = document.querySelector<HTMLElement>(`[data-epic-row="${next.id}"]`);
      row?.scrollIntoView({ block: 'nearest' });
      const button = row?.querySelector<HTMLElement>('button');
      if (button) button.focus();
      else if (!rootRef.current?.contains(document.activeElement)) host?.focusView();
    });
  };
  const step = (by: 1 | -1) => () => {
    const index = selected ? ordered.indexOf(selected) : -1;
    moveTo(index < 0 ? ordered[by > 0 ? 0 : ordered.length - 1] : ordered[index + by]);
  };
  const sectionNamed = (name: string) =>
    rootRef.current?.querySelector<HTMLElement>(`[data-agent-section="${name}"]`) ?? null;
  /** From the filter into what it matches, keeping the query: the selected epic if listed, else the first. */
  const enterResults = () => moveTo(selected && ordered.includes(selected) ? selected : ordered[0]);
  const tab = (back: boolean) => (_ctx: EpicsCtx, e: KeyboardEvent<HTMLElement> | null) => {
    const root = rootRef.current;
    const from = (e?.target as Element | undefined) ?? document.activeElement;
    if (!root || !from) return false;
    // From the filter, Tab goes on to its results.
    if (!back && from.closest('[data-agent-filter]') && ordered.length) return enterResults();
    const to = sectionStep(root, from, back);
    if (to === null) {
      if (e?.nativeEvent.isTrusted !== false) return false;
      // A tapped hint's Tab moves no focus by itself.
      const control = controlStep(root, from, back);
      if (!control) return false;
      control.focus();
      return;
    }
    if (to === 'page') host?.cyclePage(back ? -1 : 1);
    else focusSection(to);
  };

  const ctx: EpicsCtx = {
    selected,
    actions,
    section,
    inFilter,
    filtering,
    narrow,
    missing,
    showList,
    showDetail,
  };
  const table: PageKeyTable<EpicsCtx> = [
    {
      action: 'next-section',
      keys: ['tab'],
      label: (ctx) =>
        ctx.inFilter && ordered.length
          ? 'results'
          : ctx.section === 'detail'
            ? 'next control'
            : ctx.showDetail
              ? 'next section'
              : 'next page',
      when: (ctx) => ctx.section !== null,
      inFilter: true,
      run: tab(false),
    },
    {
      action: 'previous-section',
      keys: ['shift+tab'],
      label: 'previous section',
      hidden: true,
      when: (ctx) => ctx.section !== null,
      inFilter: true,
      run: tab(true),
    },
    {
      action: 'epic-filter-results',
      keys: ['down', 'enter'],
      hintKeys: ['down'],
      label: 'results',
      inFilter: true,
      when: (ctx) => ctx.inFilter && ordered.length > 0,
      run: enterResults,
    },
    {
      action: 'leave-field',
      keys: ['esc'],
      label: 'leave the field',
      hidden: true,
      inFields: true,
      // A field in the detail (the planner's repository) gives the keyboard back to its section.
      when: (ctx) => ctx.section === 'detail',
      run: (_ctx, e) => {
        const target = e?.target as Element | undefined;
        const detail = sectionNamed('detail');
        if (!detail || !target?.matches('input, textarea')) return false;
        focusSection(detail);
      },
    },
    {
      action: 'epic-previous',
      keys: ['up', 'k'],
      label: 'select epic',
      hidden: true,
      when: () => ordered.length > 0,
      run: step(-1),
    },
    {
      action: 'epic-next',
      keys: ['down', 'j'],
      hintKeys: ['up', 'down'],
      label: 'select epic',
      when: () => ordered.length > 0,
      run: step(1),
    },
    {
      action: 'epic-open',
      keys: ['enter'],
      label: 'open',
      // In the detail, a focused control activates itself.
      when: (ctx) => !!ctx.selected && ctx.section !== 'detail',
      run: (ctx, e) => {
        const target = e?.target as Element | undefined;
        if (target?.closest('button, a[href]') && !target.closest('[data-epic-row]')) return false;
        onSelect(ctx.selected!.id);
        requestAnimationFrame(() => {
          const detail = sectionNamed('detail');
          if (detail) focusSection(detail);
        });
      },
    },
    { action: 'epic-new', keys: ['n'], label: 'new epic', run: () => onNew({ kind: 'epic' }) },
    {
      action: 'epic-filter',
      keys: ['/'],
      label: 'filter',
      when: (ctx) => ctx.showList && !nothing,
      run: () => filterRef.current?.querySelector('input')?.focus(),
    },
    {
      action: 'epic-filter-clear',
      keys: ['esc'],
      label: 'clear filter',
      when: (ctx) => ctx.filtering,
      run: () => setFilter(''),
    },
    {
      action: 'epics-back',
      keys: ['esc'],
      label: 'all epics',
      when: (ctx) => (ctx.narrow && !!ctx.selected) || ctx.missing,
      run: () => {
        onSelect(null);
        host?.focusView();
      },
    },
    {
      action: 'epics-toggle-closed',
      keys: ['v'],
      label: () => (closedShown ? 'hide closed' : 'show closed'),
      when: (ctx) => ctx.showList && closedEpics.length > 0 && !closedForced,
      run: () => toggleClosed(!closedShown),
    },
    {
      action: 'epic-start-all',
      keys: ['s'],
      label: 'start all',
      when: (ctx) => ctx.actions.canStartAll,
      run: (ctx) => void ctx.actions.act({ type: 'start_all' }, "Can't start every draft"),
    },
    {
      action: 'epic-cancel-all',
      keys: ['c'],
      label: 'cancel all',
      when: (ctx) => ctx.actions.canCancelAll,
      confirm: (ctx) => ctx.actions.confirmCancelAll(),
      run: (ctx) => void ctx.actions.act({ type: 'cancel_all' }, "Can't cancel the epic's tasks"),
    },
    {
      action: 'epic-close',
      keys: ['x'],
      label: 'close',
      when: (ctx) => ctx.actions.canClose,
      confirm: (ctx) => ctx.actions.confirmClose(),
      run: (ctx, _e, cancel_tasks) => void ctx.actions.act({ type: 'close', cancel_tasks }, "Can't close the epic"),
    },
    {
      action: 'epic-reopen',
      keys: ['x'],
      label: 'reopen',
      when: (ctx) => ctx.actions.canReopen,
      run: (ctx) => void ctx.actions.act({ type: 'reopen' }, "Can't reopen the epic"),
    },
    {
      action: 'epic-delete',
      keys: ['d'],
      label: 'delete',
      when: (ctx) => ctx.actions.canDelete,
      confirm: (ctx) => ctx.actions.confirmDelete(),
      run: (ctx) => void ctx.actions.act({ type: 'delete' }, "Can't delete the epic"),
    },
    {
      action: 'epic-start-planner',
      keys: ['p'],
      label: (ctx) =>
        ctx.actions.needsRepo && !ctx.actions.repo.trim()
          ? "planner's repository"
          : ctx.actions.planner.state === 'none'
            ? 'start planner'
            : ctx.actions.planner.state === 'failed'
              ? 'retry planner setup'
              : 'start new planner',
      // A planner needing a repository first gets one typed.
      when: (ctx) => ctx.showDetail && ctx.actions.plannerStartable && !ctx.actions.isBusy('start_planner'),
      run: (ctx) => {
        if (ctx.actions.canStartPlanner) void ctx.actions.startPlanner();
        else sectionNamed('detail')?.querySelector<HTMLElement>('[data-epic-planner] input')?.focus();
      },
    },
    {
      action: 'epic-planner-pane',
      keys: ['g'],
      label: "planner's pane",
      when: (ctx) => !!ctx.actions.planner.pane,
      run: (ctx) => onGoToPane(ctx.actions.planner.pane!.id),
    },
  ];
  const keys = usePageKeys(table, ctx, {
    register: true,
    // What had focus went away: the list, else the detail.
    fallback: () => {
      const to = sectionNamed('list') ?? sectionNamed('detail');
      if (to) focusSection(to);
      else host?.focusView();
    },
  });

  // When the selected epic goes away, selection and focus go to its neighbor, else the list.
  const seen = useRef<{ id: number; ids: number[] } | null>(null);
  useEffect(() => {
    const last = seen.current;
    seen.current = selected ? { id: selected.id, ids: ordered.map((epic) => epic.id) } : null;
    if (!last || !epicsLoaded || epics.some((epic) => epic.id === last.id)) return;
    const at = last.ids.indexOf(last.id);
    const listed = (id: number) => ordered.find((epic) => epic.id === id);
    const neighbor =
      last.ids
        .slice(at + 1)
        .map(listed)
        .find(Boolean) ?? last.ids.slice(0, at).reverse().map(listed).find(Boolean);
    onSelect(neighbor?.id ?? null, true);
    // Once it shows; focus left on the view or dropped out of it comes here.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        const root = rootRef.current;
        const active = document.activeElement;
        if (!root || (active && root.contains(active) && active !== root)) return;
        if (active && active !== document.body && !active.matches('[data-agents-view]')) return;
        const to = sectionNamed('list') ?? sectionNamed('detail');
        if (to) focusSection(to);
      }),
    );
  }, [selected, ordered, epics, epicsLoaded, onSelect]);

  const back = (
    <Button
      label="All epics"
      icon={<ArrowLeft />}
      variant="ghost"
      size="sm"
      className="justify-self-start self-start"
      data-agent-action="epics-back"
      onClick={() => onSelect(null)}
    />
  );

  const empty = (
    <VStack hAlign="center" vAlign="center" className="h-full">
      <EmptyState
        icon={<Icon icon={Layers} size="lg" color="secondary" />}
        title="No epics yet"
        description="An epic groups tasks toward one goal. Its docs are quoted in every prompt of its tasks' agents, and a planner agent can split the goal into tasks."
        actions={
          <Button
            label="New epic"
            icon={<Plus />}
            data-agent-action="epic-new"
            onClick={() => onNew({ kind: 'epic' })}
          />
        }
      />
    </VStack>
  );

  const row = (epic: EpicView) => (
    <EpicRow
      key={epic.id}
      epic={epic}
      tasks={tasks.filter((t) => t.epic === epic.id)}
      isSelected={epic === selected}
      onSelect={() => onSelect(epic.id)}
    />
  );

  const list = (
    <VStack gap={3}>
      <div ref={filterRef} data-agent-filter>
        <TextInput
          type="search"
          label="Filter epics"
          isLabelHidden
          placeholder="Filter by title or E number"
          size="sm"
          startIcon="search"
          hasClear
          value={filter}
          onChange={setFilter}
          onKeyDown={(e) => {
            if (e.key !== 'Escape' || e.shiftKey || e.ctrlKey || e.altKey || e.metaKey) return;
            e.stopPropagation();
            e.preventDefault();
            // Cleared, Escape goes on to the list.
            if (filter) setFilter('');
            else {
              const list = sectionNamed('list');
              if (list) focusSection(list);
            }
          }}
        />
      </div>
      {matching.length === 0 && !nothing && (
        <Text type="supporting" color="secondary">
          No epics match the filter.
        </Text>
      )}
      {openEpics.length > 0 && (
        <List density="compact" data-epic-list="open" header={<SectionHeader label="Open" count={openEpics.length} />}>
          {openEpics.map(row)}
        </List>
      )}
      {closedEpics.length > 0 && (
        <Collapsible
          isOpen={closedShown}
          isDisabled={closedForced}
          onOpenChange={toggleClosed}
          chevronPosition="start"
          data-epic-section="closed"
          data-agent-action="epics-toggle-closed"
          trigger={<SectionHeader label="Closed" count={closedEpics.length} />}
        >
          <List density="compact" data-epic-list="closed" aria-label="Closed epics">
            {closedEpics.map(row)}
          </List>
        </Collapsible>
      )}
    </VStack>
  );

  return (
    <HStack
      ref={rootRef}
      gap={4}
      className="h-full min-h-0"
      vAlign="stretch"
      data-epic-view
      onFocus={(e) => {
        setSection(e.target.closest('[data-agent-section]')?.getAttribute('data-agent-section') ?? null);
        setInFilter(!!e.target.closest('[data-agent-filter]'));
      }}
      onBlur={(e) => {
        if (e.currentTarget.contains(e.relatedTarget)) return;
        setSection(null);
        setInFilter(false);
      }}
    >
      {keys.confirm}
      {showList && (
        <VStack
          className={narrow ? 'min-w-0 flex-1 overflow-auto' : 'w-80 shrink-0 overflow-auto'}
          gap={3}
          tabIndex={-1}
          data-agent-section="list"
        >
          {list}
        </VStack>
      )}
      {showDetail && (
        <div
          className="@container-size/detail flex min-h-0 min-w-0 flex-1 flex-col"
          tabIndex={-1}
          data-agent-section="detail"
          data-agent-section-tabs
        >
          {selected ? (
            <EpicPage
              key={selected.id}
              epic={selected}
              now={now}
              request={request}
              send={send}
              taskRow={(task: Task) => (
                <TaskListRow
                  key={task.id}
                  task={task}
                  tasks={tasks}
                  now={now}
                  isSelected={false}
                  onSelect={() => navigate(taskPath(task.id))}
                />
              )}
              onNewTask={() => onNew({ kind: 'task', epic: selected.state === 'open' ? selected.id : null })}
              actions={actions}
              run={keys.run}
              onGoToPane={onGoToPane}
              back={narrow && back}
            />
          ) : missing ? (
            <VStack hAlign="center" vAlign="center" className="h-full" data-epic-missing>
              <EmptyState
                icon={<Icon icon={Layers} size="lg" color="secondary" />}
                title={`No epic E${selectedId}`}
                description="It was deleted, or the link is out of date."
                actions={
                  <Button
                    label="All epics"
                    icon={<ArrowLeft />}
                    variant="secondary"
                    data-agent-action="epics-back"
                    onClick={() => onSelect(null)}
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

/** A section's header: its label and count. */
function SectionHeader({ label, count }: { label: string; count: number }) {
  return (
    <HStack as="span" gap={2} vAlign="center">
      <Text type="label">{label}</Text>
      <Text type="supporting" color="secondary" hasTabularNumbers data-epic-section-count>
        {count}
      </Text>
    </HStack>
  );
}

/** An epic's row: where it stands, its progress, its planner, and its docs' tokens. */
function EpicRow({
  epic,
  tasks,
  isSelected,
  onSelect,
}: {
  epic: EpicView;
  /** Its tasks. */
  tasks: Task[];
  isSelected: boolean;
  onSelect: () => void;
}) {
  const status = epicStatus(epic, tasks);
  const waiting = needsYou(tasks);
  const planner = usePlannerState(epic).state;
  return (
    <ListItem
      data-epic-row={epic.id}
      data-agent-action="epic-open"
      data-agent-section-focus={isSelected || undefined}
      isSelected={isSelected}
      align="start"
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
          {planner !== 'none' && (
            <HStack gap={1.5} vAlign="center" data-epic-row-planner={planner}>
              <Badge label={PLANNER_STATE_LABELS[planner]} variant={PLANNER_BADGE[planner]} />
            </HStack>
          )}
        </VStack>
      }
      endContent={<EpicTokens tokens={epic.tokens} label={formatTokens(epic.tokens).replace(' tokens', '')} />}
      onClick={onSelect}
    />
  );
}

interface EpicsCtx {
  selected: EpicView | undefined;
  actions: EpicActions;
  /** The section with focus. */
  section: string | null;
  /** The filter field has focus. */
  inFilter: boolean;
  filtering: boolean;
  narrow: boolean;
  /** The route names an epic that isn't there. */
  missing: boolean;
  showList: boolean;
  showDetail: boolean;
}
