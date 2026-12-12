import { useImperativeHandle, useMemo, useState, type KeyboardEvent, type Ref } from 'react';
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
import { EpicPage, EpicTokens, PLANNER_BADGE, usePlannerState } from './EpicPage';
import type { NewRequest } from '../../lib/newItem';
import { TaskListRow, useNow } from './TasksView';

interface Props {
  send: (msg: ClientMessage) => void;
  request: (msg: ClientMessage) => Promise<string | null>;
  /** Shows the pane in the Panes view. */
  onGoToPane: (paneId: string) => void;
  keys?: Ref<EpicsKeys>;
  /** The epic the URL selects. */
  selectedId: number | null;
  /** Selects an epic, or none; `replace` replaces the history entry. */
  onSelect: (id: number | null, replace?: boolean) => void;
  /** Opens the New dialog. */
  onNew: (request: NewRequest) => void;
}

export interface EpicsKeys {
  /** Handles the key if it's the list's: j/k and the up and down arrows. */
  keyDown: (e: KeyboardEvent<HTMLElement>) => boolean;
}

// Whether the Closed section is collapsed, per browser.
const CLOSED_COLLAPSED_KEY = 'oodi-epics-closed-collapsed';

function loadClosedCollapsed(): boolean {
  try {
    return localStorage.getItem(CLOSED_COLLAPSED_KEY) === '1';
  } catch {
    return false;
  }
}

function saveClosedCollapsed(collapsed: boolean) {
  try {
    if (collapsed) localStorage.setItem(CLOSED_COLLAPSED_KEY, '1');
    else localStorage.removeItem(CLOSED_COLLAPSED_KEY);
  } catch {
    // Storage may be unavailable; collapsing still works for this page.
  }
}

// Controls that take these keys themselves.
const OWN_KEYS =
  'input, textarea, select, [contenteditable="true"], [role="combobox"], [role="listbox"], [role="menu"]';

/** Epics in the Agents view: each with its progress, planner, and docs' tokens, beside the selected one's page. */
export function EpicsView({ send, request, onGoToPane, keys, selectedId, onSelect, onNew }: Props) {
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
  // A filter or a selected closed epic expands the Closed section.
  const closedShown = !closedCollapsed || filtering || selectedClosed;
  const ordered = closedShown ? [...openEpics, ...closedEpics] : openEpics;
  const toggleClosed = (open: boolean) => {
    setClosedCollapsed(!open);
    saveClosedCollapsed(!open);
    // Collapsing hides the selected closed epic too.
    if (!open && selectedClosed && !filtering) onSelect(null, true);
  };
  const narrow = useMediaQuery(NARROW_QUERY);
  const selectedEpic = epics.find((epic) => epic.id === selectedId);
  // A route naming no epic (deleted, or a stale link) says so rather than showing another.
  const missing = selectedId !== null && !selectedEpic && epicsLoaded;
  const selected = selectedEpic ?? (narrow || missing ? undefined : ordered[0]);
  const nothing = epics.length === 0;
  const showList = !narrow || (!selected && !nothing && !missing);
  const showDetail = !narrow || !!selected || nothing || missing;

  useImperativeHandle(
    keys,
    () => ({
      keyDown(e) {
        if (e.metaKey || e.ctrlKey || e.altKey) return false;
        const down = e.key === 'ArrowDown' || e.key === 'j';
        const up = e.key === 'ArrowUp' || e.key === 'k';
        if (!down && !up) return false;
        const target = e.target as Element;
        // Dialogs over the tab and fields keep their keys.
        if (target !== e.currentTarget && !target.closest('[data-epic-view]')) return false;
        if (target.closest(OWN_KEYS)) return false;
        e.preventDefault();
        const index = selected ? ordered.indexOf(selected) : -1;
        const next = index < 0 ? ordered[down ? 0 : ordered.length - 1] : ordered[index + (down ? 1 : -1)];
        if (!next) return true;
        onSelect(next.id, true);
        const view = e.currentTarget;
        requestAnimationFrame(() => {
          const row = document.querySelector<HTMLElement>(`[data-epic-row="${next.id}"]`);
          row?.scrollIntoView({ block: 'nearest' });
          // Focus follows into the list, and Tab goes on from there; narrow screens hide it: keep keys on the view.
          const button = row?.querySelector<HTMLElement>('button');
          if (button) button.focus();
          else if (!view.contains(document.activeElement)) view.focus();
        });
        return true;
      },
    }),
    [ordered, selected, onSelect],
  );

  const back = (
    <Button
      label="All epics"
      icon={<ArrowLeft />}
      variant="ghost"
      size="sm"
      className="justify-self-start self-start"
      onClick={() => onSelect(null)}
    />
  );

  const empty = (
    <VStack hAlign="center" vAlign="center" className="h-full">
      <EmptyState
        icon={<Icon icon={Layers} size="lg" color="secondary" />}
        title="No epics yet"
        description="An epic groups tasks toward one goal. Its docs are quoted in every prompt of its tasks' agents, and a planner agent can split the goal into tasks."
        actions={<Button label="New epic" icon={<Plus />} onClick={() => onNew({ kind: 'epic' })} />}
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
          if (e.key === 'Escape' && filter) {
            e.stopPropagation();
            setFilter('');
          }
        }}
      />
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
          isDisabled={filtering}
          onOpenChange={toggleClosed}
          chevronPosition="start"
          data-epic-section="closed"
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
    <HStack gap={4} className="h-full min-h-0" vAlign="stretch" data-epic-view>
      {showList && (
        <VStack className={narrow ? 'min-w-0 flex-1 overflow-auto' : 'w-80 shrink-0 overflow-auto'} gap={3}>
          {list}
        </VStack>
      )}
      {showDetail && (
        <div className="@container-size/detail flex min-h-0 min-w-0 flex-1 flex-col">
          {selected ? (
            <EpicPage
              key={selected.id}
              epic={selected}
              tasks={tasks}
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
              onDeleted={() => onSelect(null, true)}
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
                  <Button label="All epics" icon={<ArrowLeft />} variant="secondary" onClick={() => onSelect(null)} />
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
    <HStack gap={2} vAlign="center">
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
