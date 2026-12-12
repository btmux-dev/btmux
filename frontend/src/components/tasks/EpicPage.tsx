import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react';
import { useLocation } from 'react-router-dom';
import { HStack, VStack, Layout, LayoutContent, LayoutFooter } from '@astryxdesign/core/Layout';
import { List, ListItem } from '@astryxdesign/core/List';
import { Button } from '@astryxdesign/core/Button';
import { Text } from '@astryxdesign/core/Text';
import { Badge } from '@astryxdesign/core/Badge';
import { Banner } from '@astryxdesign/core/Banner';
import { Tooltip } from '@astryxdesign/core/Tooltip';
import { InfoTip } from '@astryxdesign/core/InfoTip';
import { Switch } from '@astryxdesign/core/Switch';
import { TabList, Tab } from '@astryxdesign/core/TabList';
import { EmptyState } from '@astryxdesign/core/EmptyState';
import { Icon } from '@astryxdesign/core/Icon';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Link } from '@astryxdesign/core/Link';
import { FileText, ListTodo, Plus } from 'lucide-react';
import type { Doc, EpicAction, EpicView, PaneSnapshot, TaskView as Task } from '../../generated/protocol';
import type { GitCommitDiffResult, GitLogCommit, GitLogResult } from '../../protocol/file-messages';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { dialogSize } from '../../lib/dialogSize';
import { layerTakesEscape } from '../../lib/layerEscape';
import { formatSince } from '../../lib/agentGroups';
import { parseAgentsPath, workspacePath } from '../../lib/views';
import { NativeEditor } from '../NativeEditor';
import { workspaceAgentLabel } from '../../lib/workspaces';
import { RouterLink } from '../RouterLink';
import { AgentStatusBadge } from '../PaneTitleBar';
import { RepoField } from './NewTaskDialog';
import {
  COMPACTION_PHASE_LABELS,
  EPIC_STATUS_LABELS,
  PLANNER_STATE_LABELS,
  TOKENS_TIP,
  docName,
  docsPane,
  epicProgress,
  epicStatus,
  epicTasks,
  formatTokens,
  plannerState,
  plannerWorkspace,
  progressText,
  tokenLevel,
  unfinished,
  type EpicStatus,
  type PlannerState,
} from '../../lib/epics';
import { CompactionCard, DiffFiles, fetchJson } from './EpicCompaction';
import { AgentSplit } from './AgentSplit';
import { TaskAgent } from './TaskAgent';
import { TaskGroups } from './TaskGroups';
import { groupTasks } from '../../lib/tasks';

type Section = 'tasks' | 'docs' | 'history';

const STATUS_BADGE: Record<EpicStatus, 'info' | 'neutral' | 'success'> = {
  open: 'info',
  idle: 'success',
  closed: 'neutral',
};

const LEVEL_BADGE = { normal: 'neutral', warning: 'warning', critical: 'error' } as const;

export const PLANNER_BADGE: Record<PlannerState, 'neutral' | 'info' | 'success' | 'warning' | 'error'> = {
  none: 'neutral',
  setup: 'info',
  failed: 'error',
  running: 'success',
  stopped: 'warning',
};

export const PLANNER_TIP =
  'An agent in a workspace of the primary repository that splits the goal into tasks, keeps the docs current, and hears when the tasks finish. It runs as [epics] interface and agent say.';

export const PLANNER_STARTS_TIP =
  'Lets the planner start the tasks it creates. Otherwise they wait as drafts for you to start.';

/** Every pane by id. */
function usePanes(): Map<string, PaneSnapshot> {
  const allSessions = useStore((s) => s.allSessions);
  return useMemo(
    () => new Map(allSessions.flatMap((s) => s.windows.flatMap((w) => w.panes.map((p) => [p.id, p] as const)))),
    [allSessions],
  );
}

/** The epic's planner's workspace and where the planner stands. */
export function usePlannerState(epic: EpicView) {
  const workspaces = useStore((s) => s.workspaces);
  const ws = useMemo(() => plannerWorkspace(epic.id, workspaces), [epic.id, workspaces]);
  return { ws, state: plannerState(epic, ws) };
}

/** The epic's planner: its workspace, its agent's pane while that exists, and where it stands. */
function usePlanner(epic: EpicView) {
  const { ws, state } = usePlannerState(epic);
  const panes = usePanes();
  const paneId = epic.planner_pane ?? ws?.agent?.pane_id;
  const pane = paneId ? panes.get(paneId) : undefined;
  return { ws, pane, state };
}

type Planner = ReturnType<typeof usePlanner>;

interface Confirm {
  title: string;
  description: string;
  actionLabel: string;
  /** Destructive unless it says otherwise. */
  actionVariant?: 'primary' | 'destructive';
  /** A switch that changes the action. */
  option?: { label: string; tip: string };
  action: (on: boolean) => EpicAction;
}

interface Props {
  epic: EpicView;
  /** Every task, for the epic's. */
  tasks: Task[];
  now: number;
  request: (msg: ClientMessage) => Promise<string | null>;
  send: (msg: ClientMessage) => void;
  /** A task's row, as the Tasks tab lists it. */
  taskRow: (task: Task) => ReactNode;
  /** Opens the New task form, preset to this epic. */
  onNewTask: () => void;
  /** Called once the epic is deleted. */
  onDeleted: () => void;
  /** Leads back to the list, where it doesn't show beside it. */
  back: ReactNode;
  /** Shows a pane in the Panes view. */
  onGoToPane: (paneId: string) => void;
}

/** The estimated included tokens, in the warning or critical color past `[epics] context-warn-tokens`. */
export function EpicTokens({ tokens, label }: { tokens: number; label?: string }) {
  const warn = useStore((s) => s.config?.epic_context_warn_tokens ?? 40000);
  const level = tokenLevel(tokens, warn);
  return (
    <Tooltip content={TOKENS_TIP}>
      <span className="inline-flex" data-epic-tokens={tokens} data-epic-token-level={level}>
        <Badge variant={LEVEL_BADGE[level]} label={label ?? formatTokens(tokens)} />
      </span>
    </Tooltip>
  );
}

/** An epic's page: where it stands, its group actions, its tasks, its docs, and their history. */
export function EpicPage({ epic, tasks, now, request, send, taskRow, onNewTask, onDeleted, back, onGoToPane }: Props) {
  const mine = useMemo(() => epicTasks(epic.id, tasks), [tasks, epic.id]);
  // In plan order within each group: a planner creates tasks in the order they run.
  const groups = useMemo(() => groupTasks(mine, { order: 'oldest' }), [mine]);
  const progress = epicProgress(mine);
  const status = epicStatus(epic, mine);
  const [section, setSection] = useState<Section>('tasks');
  const panel = useId();
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [error, setError] = useState<{ title: string; description: string } | null>(null);
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  const sent = useRef(new Set<string>());

  /** Runs an action once at a time per kind; true if it succeeded. */
  const act = async (action: EpicAction, failure: string): Promise<boolean> => {
    const key = action.type;
    if (sent.current.has(key)) return false;
    sent.current.add(key);
    setBusy(new Set(sent.current));
    try {
      const refused = await request({ type: 'epic_action', id: epic.id, action });
      if (refused) {
        setError({ title: failure, description: refused });
        return false;
      }
      setError(null);
      if (action.type === 'delete') onDeleted();
      return true;
    } finally {
      sent.current.delete(key);
      setBusy(new Set(sent.current));
    }
  };
  const isBusy = (type: EpicAction['type']) => busy.has(type);
  const compaction = epic.compaction;
  const compact = async (doc?: string) => {
    if (await act({ type: 'compact', doc }, "Can't start compacting")) setSection('history');
  };
  const compactAll = () => {
    const included = epic.docs.filter((d) => d.included).map((d) => d.path);
    setConfirm({
      title: `Compact E${epic.id}'s docs?`,
      description: `An agent rewrites ${included.length === 1 ? 'the included doc' : `the ${included.length} included docs`} (${included.join(', ')}) shorter in a worktree of the folder, docs people wrote too. You review the diff and its token counts before anything changes.`,
      actionLabel: 'Compact',
      actionVariant: 'primary',
      action: () => ({ type: 'compact' }),
    });
  };

  const editor = useDocsEditor(epic.id);
  const planner = usePlanner(epic);
  const openDoc = async (doc: string) => {
    if (await act({ type: 'open_doc', doc }, `Can't open ${doc}`)) editor.open();
  };

  const open = mine.filter(unfinished);
  const drafts = mine.filter((t) => t.phase === 'draft');
  const started = open.filter((t) => t.phase !== 'draft');
  const closed = epic.state === 'closed';
  const actions = (
    <HStack gap={2} wrap="wrap" data-epic-actions>
      {!closed && drafts.length > 0 && (
        <Button
          label="Start all"
          size="sm"
          variant="primary"
          tooltip="Starts every draft. Tasks waiting for others stay blocked until those merge."
          isDisabled={isBusy('start_all')}
          onClick={() => void act({ type: 'start_all' }, "Can't start every draft")}
        />
      )}
      {!closed && open.length > 0 && (
        <Button
          label="Cancel all"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('cancel_all')}
          onClick={() =>
            setConfirm({
              title: `Cancel E${epic.id}'s tasks?`,
              description: `Cancels its ${open.length} unfinished ${open.length === 1 ? 'task' : 'tasks'}, drafts included, one at a time. Running tasks stop their agents; their worktrees, branches, and pull requests stay until you clean up.`,
              actionLabel: 'Cancel all',
              action: () => ({ type: 'cancel_all' }),
            })
          }
        />
      )}
      {!closed && (
        <Button
          label="Close"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('close')}
          onClick={() =>
            setConfirm({
              title: `Close E${epic.id}?`,
              description: started.length
                ? `It has ${started.length} unfinished ${started.length === 1 ? 'task' : 'tasks'}, so it can't close unless they're canceled. Its docs stay, and you can reopen it.`
                : drafts.length
                  ? `Its ${drafts.length} ${drafts.length === 1 ? 'draft stays a draft' : 'drafts stay drafts'}, which can't start until you reopen it. No task can join it meanwhile. Its docs stay.`
                  : 'No task can join it until you reopen it. Its docs stay.',
              actionLabel: 'Close epic',
              option: open.length
                ? {
                    label: 'Cancel its unfinished tasks',
                    tip: 'Cancels them first, drafts included, as Cancel all does, then closes the epic.',
                  }
                : undefined,
              action: (cancel_tasks) => ({ type: 'close', cancel_tasks }),
            })
          }
        />
      )}
      {closed && (
        <Button
          label="Reopen"
          size="sm"
          variant="secondary"
          isDisabled={isBusy('reopen')}
          onClick={() => void act({ type: 'reopen' }, "Can't reopen the epic")}
        />
      )}
      {status !== 'open' && (
        <Button
          label="Delete"
          size="sm"
          variant="ghost"
          tooltip={
            open.length
              ? `Cancel or delete its ${open.length === 1 ? 'draft' : `${open.length} drafts`} first: deleting the epic would let ${open.length === 1 ? 'it' : 'them'} start outside it.`
              : undefined
          }
          isDisabled={isBusy('delete') || open.length > 0}
          onClick={() => {
            const session = useStore
              .getState()
              .allSessions.find((s) => s.owner?.type === 'epic' && s.owner.id === epic.id);
            const windows = session?.windows.length ?? 0;
            const closes = session
              ? ` Closes its session, ${session.name}, with ${windows === 1 ? 'its window' : `all ${windows} windows`}, including any you added.`
              : '';
            setConfirm({
              title: `Delete E${epic.id}?`,
              description: `Moves its docs folder to the trash.${closes} Its ${mine.length === 1 ? 'task stays and leaves' : 'tasks stay and leave'} the epic.`,
              actionLabel: 'Delete',
              action: () => ({ type: 'delete' }),
            });
          }}
        />
      )}
    </HStack>
  );

  if (editor.pane) {
    const pane = editor.pane;
    return (
      <VStack gap={2} className="min-h-0 min-w-0 flex-1" data-epic-page={epic.id}>
        {back}
        <HStack gap={2} vAlign="center">
          <Text type="large" hasTabularNumbers maxLines={1} className="min-w-0 flex-1">
            E{epic.id} {epic.title}
          </Text>
          <Button
            label="Go to window"
            size="sm"
            variant="ghost"
            tooltip="Shows the epic's docs window in the Panes view, with this editor over it"
            data-epic-docs-window={pane.id}
            onClick={() => onGoToPane(pane.id)}
          />
          <Button
            label="Close"
            size="sm"
            variant="secondary"
            data-epic-editor-close
            onClick={() => send({ type: 'editor_view', pane_id: pane.id, op: { kind: 'hide' } })}
          />
        </HStack>
        {/* The Agents view leaves its keys to the editor; the prefix still works. */}
        <div className="relative min-h-0 flex-1" data-page-editor={pane.id}>
          {editor.held && (
            <NativeEditor
              paneId={pane.id}
              state={pane.editor}
              visible
              focused
              config={editor.config}
              send={send}
              onActivate={() => {}}
            />
          )}
        </div>
      </VStack>
    );
  }

  return (
    <AgentSplit
      data-epic-page={epic.id}
      scrollsToAgent
      agent={
        // Not once its agent is gone, though its pane may stay.
        planner.state === 'running' &&
        planner.pane && (
          <TaskAgent
            key={planner.pane.id}
            role="Planner"
            agent={planner.ws ? workspaceAgentLabel(planner.ws) : null}
            paneId={planner.pane.id}
            send={send}
            onGoToPane={onGoToPane}
          />
        )
      }
    >
      <EpicConfirm
        confirm={confirm}
        onClose={() => setConfirm(null)}
        onAction={(action) => {
          setConfirm(null);
          if (action.type === 'compact') {
            void compact(action.doc);
            return;
          }
          const failure =
            action.type === 'close'
              ? "Can't close the epic"
              : action.type === 'discard'
                ? "Can't discard the compaction"
                : "Can't change the epic";
          void act(action, failure);
        }}
      />
      {back}
      <VStack gap={1}>
        <HStack gap={2} vAlign="center" wrap="wrap">
          <Text type="large" hasTabularNumbers className="min-w-0 [overflow-wrap:anywhere]">
            E{epic.id} {epic.title}
          </Text>
          <Badge label={EPIC_STATUS_LABELS[status]} variant={STATUS_BADGE[status]} />
          <EpicTokens tokens={epic.tokens} />
          {compaction && (
            <Button
              label={`Compaction: ${COMPACTION_PHASE_LABELS[compaction.phase].toLowerCase()}`}
              size="sm"
              variant="ghost"
              data-epic-compaction-link
              onClick={() => setSection('history')}
            />
          )}
        </HStack>
        <Text type="supporting" color="secondary" data-epic-progress>
          {progressText(progress)} · created {formatSince(epic.created_at, now)} ago
          {epic.closed_at != null && ` · closed ${formatSince(epic.closed_at, now)} ago`}
        </Text>
      </VStack>
      {error && (
        <div data-epic-error>
          <Banner status="error" title={error.title} description={error.description} onDismiss={() => setError(null)} />
        </div>
      )}
      {actions}
      <PlannerSection
        epic={epic}
        planner={planner}
        busy={isBusy('start_planner')}
        onStart={(start) => void act({ type: 'start_planner', ...start }, "Can't start the planner")}
        onGoToPane={onGoToPane}
      />
      {/* After the planner while stacked. */}
      <div className="order-2 grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4">
        <TabList
          role="tablist"
          value={section}
          onChange={(value) => setSection(value as Section)}
          aria-label="Epic sections"
        >
          <Tab value="tasks" label={`Tasks (${mine.length})`} panelId={panel} />
          <Tab value="docs" label={`Docs (${epic.docs.length})`} panelId={panel} />
          <Tab value="history" label="History" panelId={panel} />
        </TabList>
        <div id={panel} role="tabpanel" aria-label={section} className="min-w-0">
          {section === 'tasks' && (
            <VStack gap={2} data-epic-tasks>
              <HStack hAlign="end">
                {!closed && (
                  <Button label="New task" icon={<Plus />} size="sm" variant="secondary" onClick={onNewTask} />
                )}
              </HStack>
              {mine.length ? (
                // Spaced as on the Tasks page.
                <VStack gap={3}>
                  <TaskGroups groups={groups} row={taskRow} />
                </VStack>
              ) : (
                <EmptyState
                  icon={<Icon icon={ListTodo} size="lg" color="secondary" />}
                  title="No tasks yet"
                  description={
                    closed
                      ? 'Reopen the epic to add tasks to it.'
                      : 'Tasks in this epic get its docs in every prompt. Create one here, or with oodi task create --epic.'
                  }
                />
              )}
            </VStack>
          )}
          {section === 'docs' && (
            <EpicDocs
              epic={epic}
              request={request}
              onOpen={(doc) => void openDoc(doc)}
              busy={isBusy('compact')}
              onCompact={(doc) => void compact(doc)}
              onCompactAll={compactAll}
            />
          )}
          {section === 'history' && (
            <VStack gap={4}>
              {compaction && (
                <CompactionCard
                  epic={epic}
                  compaction={compaction}
                  busy={isBusy('accept') || isBusy('discard')}
                  onGoToPane={onGoToPane}
                  onAccept={(accept) =>
                    void act({ type: 'accept', ...accept }, "Can't accept the compaction").then(
                      (done) =>
                        done && useStore.getState().showToast(`Accepted compact-${compaction.number}`, 'success'),
                    )
                  }
                  onDiscard={() =>
                    setConfirm({
                      title: `Discard compact-${compaction.number}?`,
                      description:
                        'Stops its agent, closes its window, and deletes its worktree and branch. The docs stay as they are.',
                      actionLabel: 'Discard',
                      action: () => ({ type: 'discard', number: compaction.number }),
                    })
                  }
                />
              )}
              <EpicHistory epic={epic} now={now} request={request} />
            </VStack>
          )}
        </div>
      </div>
    </AgentSplit>
  );
}

/** Where the epic's planner works and whether its agent runs, or a form to start one. */
function PlannerSection({
  epic,
  planner,
  busy,
  onStart,
  onGoToPane,
}: {
  epic: EpicView;
  planner: Planner;
  busy: boolean;
  onStart: (start: { repo?: string; planner_starts: boolean }) => void;
  onGoToPane: (paneId: string) => void;
}) {
  const { ws, pane, state } = planner;
  const [repo, setRepo] = useState('');
  const [starts, setStarts] = useState(epic.planner_starts);
  // Follows the epic until changed here.
  const [startsFor, setStartsFor] = useState(epic.planner_starts);
  if (startsFor !== epic.planner_starts) {
    setStartsFor(epic.planner_starts);
    setStarts(epic.planner_starts);
  }
  const closed = epic.state === 'closed';
  // A new planner needs a repository; one in a workspace starts there.
  const needsRepo = !ws && !epic.repo;
  const canStart = !closed && (state === 'none' || state === 'stopped' || state === 'failed');
  const facts: [string, React.ReactNode][] = ws
    ? [
        [
          'Workspace',
          <HStack key="ws" gap={2} vAlign="center" wrap="wrap">
            <Link href={workspacePath(ws.id)} as={RouterLink} data-epic-planner-workspace={ws.id}>
              W{ws.id}
            </Link>
            {ws.worktree && (
              <Text type="supporting" color="secondary" className="btm-mono min-w-0 break-all">
                {ws.worktree}
              </Text>
            )}
          </HStack>,
        ],
        [
          'Agent',
          <HStack key="agent" gap={2} vAlign="center" wrap="wrap">
            <Text type="supporting">{workspaceAgentLabel(ws) ?? 'None'}</Text>
            {state === 'running' && <AgentStatusBadge status={pane?.agent_status} />}
            {pane && (
              <Button
                label="Go to pane"
                size="sm"
                variant="ghost"
                data-epic-planner-pane={pane.id}
                onClick={() => onGoToPane(pane.id)}
              />
            )}
          </HStack>,
        ],
        ['May start tasks', <Text key="starts">{epic.planner_starts ? 'Yes' : 'No'}</Text>],
      ]
    : [['Repository', epic.repo && <Text className="btm-mono min-w-0 break-all">{epic.repo}</Text>]];
  const problem = ws?.phase === 'error' ? ws.error : state === 'stopped' ? ws?.agent?.error : null;
  return (
    <VStack gap={2} data-epic-planner={state}>
      <HStack gap={2} vAlign="center" wrap="wrap">
        <Text type="label">Planner</Text>
        <InfoTip label="About the planner" content={PLANNER_TIP} />
        <Badge label={PLANNER_STATE_LABELS[state]} variant={PLANNER_BADGE[state]} />
      </HStack>
      {facts.map(
        ([label, value]) =>
          value && (
            <HStack key={label} gap={2} vAlign="center">
              <Text type="supporting" color="secondary" className="w-28 shrink-0">
                {label}
              </Text>
              {value}
            </HStack>
          ),
      )}
      {problem && (
        <Text type="supporting" color="secondary" className="[overflow-wrap:anywhere]">
          {problem}
        </Text>
      )}
      {closed && state === 'none' && (
        <Text type="supporting" color="secondary">
          Reopen the epic to start a planner.
        </Text>
      )}
      {canStart && (
        <VStack gap={2}>
          {needsRepo && (
            <RepoField
              value={repo}
              onChange={setRepo}
              label="Primary repository"
              tooltip="Where the planner works: a new workspace there. It becomes the epic's primary repository."
            />
          )}
          <HStack gap={3} vAlign="center" wrap="wrap">
            <Switch
              label="Planner may start tasks"
              labelTooltip={PLANNER_STARTS_TIP}
              size="sm"
              value={starts}
              onChange={setStarts}
            />
            <Button
              label={state === 'none' ? 'Start planner' : state === 'failed' ? 'Retry setup' : 'Start new agent'}
              size="sm"
              variant="secondary"
              tooltip={
                state === 'none'
                  ? undefined
                  : state === 'failed'
                    ? `Sets up W${ws?.id} again, with a new planner.`
                    : `Starts a new planner agent in W${ws?.id}.`
              }
              isDisabled={busy || (needsRepo && !repo.trim())}
              isLoading={busy}
              onClick={() => onStart({ ...(needsRepo && { repo: repo.trim() }), planner_starts: starts })}
            />
          </HStack>
        </VStack>
      )}
    </VStack>
  );
}

/** A confirmation, with a switch when the action has an option. */
function EpicConfirm({
  confirm,
  onClose,
  onAction,
}: {
  confirm: Confirm | null;
  onClose: () => void;
  onAction: (action: EpicAction) => void;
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
        // React bubbles portal events to the Agents view's handler.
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
            <VStack gap={3} data-epic-confirm>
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
                variant={confirm?.actionVariant ?? 'destructive'}
                onClick={() => confirm && onAction(confirm.action(on))}
              />
            </HStack>
          </LayoutFooter>
        }
      />
    </Dialog>
  );
}

/**
 * The native editor of the epic's docs window, shown on its page once a doc
 * opens there, until the editor is hidden (in any tab) or the Epics tab is
 * left. `pane` is set while shown; `held` once the Panes view left the pane's
 * editor to the page, so the tab has one editor per pane.
 */
function useDocsEditor(id: number) {
  const [editing, setEditing] = useState(false);
  const pane = useStore((s) => docsPane(s.allSessions, id));
  const config = useStore((s) => s.config);
  const { pathname } = useLocation();
  const shown = editing && parseAgentsPath(pathname)?.tab === 'epics' && !!pane?.editor.shown;
  const paneId = shown ? pane?.id : undefined;
  const held = useStore((s) => !!paneId && s.pageEditorPaneId === paneId);
  useEffect(() => {
    if (editing && !shown) setEditing(false);
  }, [editing, shown]);
  useEffect(() => {
    if (!paneId) return;
    useStore.getState().setPageEditorPaneId(paneId);
    return () => {
      if (useStore.getState().pageEditorPaneId === paneId) useStore.getState().setPageEditorPaneId(null);
    };
  }, [paneId]);
  return { pane: shown ? pane : undefined, held, config, open: () => setEditing(true) };
}

/** The docs in prompt order, included ones apart from those by reference, each with its switch. */
function EpicDocs({
  epic,
  request,
  onOpen,
  busy,
  onCompact,
  onCompactAll,
}: {
  epic: EpicView;
  request: (msg: ClientMessage) => Promise<string | null>;
  /** Opens a doc in the editor on the page. */
  onOpen: (doc: string) => void;
  /** A compaction is starting. */
  busy: boolean;
  onCompact: (doc: string) => void;
  onCompactAll: () => void;
}) {
  const compacting = epic.compaction
    ? `compact-${epic.compaction.number} is under way: accept or discard it in History first`
    : null;
  const [creating, setCreating] = useState(false);
  // Docs whose switch awaits its result.
  const [pending, setPending] = useState<ReadonlySet<string>>(new Set());
  const included = epic.docs.filter((d) => d.included);
  const referenced = epic.docs.filter((d) => !d.included);
  const open = onOpen;
  const toggle = async (doc: Doc, include: boolean) => {
    setPending((prev) => new Set(prev).add(doc.path));
    const failure = await request({
      type: 'epic_action',
      id: epic.id,
      action: include ? { type: 'include', doc: doc.path } : { type: 'reference', doc: doc.path },
    });
    setPending((prev) => {
      const next = new Set(prev);
      next.delete(doc.path);
      return next;
    });
    if (failure) useStore.getState().showToast(`Can't change ${doc.path}: ${failure}`, 'error');
  };
  const row = (doc: Doc) => (
    <ListItem
      key={doc.path}
      data-epic-doc={doc.path}
      label={<Text className="btm-mono [overflow-wrap:anywhere]">{doc.path}</Text>}
      description={doc.first_line || undefined}
      onClick={() => open(doc.path)}
      endContent={
        <HStack gap={3} vAlign="center" className="shrink-0">
          <Text type="supporting" color="secondary" hasTabularNumbers data-epic-doc-tokens={doc.tokens}>
            {formatTokens(doc.tokens)}
          </Text>
          {/* A click on these isn't one on the row. */}
          <span onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
            <Button
              label="Compact"
              size="sm"
              variant="ghost"
              isDisabled={busy || !!compacting}
              tooltip={compacting ?? `An agent rewrites ${doc.path} shorter, for you to review`}
              onClick={() => onCompact(doc.path)}
            />
          </span>
          <span onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
            <Switch
              label="Included"
              size="sm"
              value={doc.included}
              isLoading={pending.has(doc.path)}
              onChange={(on) => void toggle(doc, on)}
            />
          </span>
        </HStack>
      }
    />
  );
  return (
    <VStack gap={4} data-epic-docs>
      <NewDocDialog
        isOpen={creating}
        onClose={() => setCreating(false)}
        create={async (doc) => {
          const failure = await request({ type: 'epic_action', id: epic.id, action: { type: 'new_doc', doc } });
          if (!failure) open(doc);
          return failure;
        }}
      />
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
        <Text type="supporting" color="secondary" className="min-w-0 flex-1">
          Click a doc to edit it here, in the native editor of the epic's docs window. oodi commits edits once the
          folder is quiet for 10 seconds.
        </Text>
        <Button label="New doc" icon={<Plus />} size="sm" variant="secondary" onClick={() => setCreating(true)} />
      </HStack>
      <List
        density="compact"
        data-epic-docs-included
        header={
          <HStack gap={2} vAlign="center">
            <Text type="label">Included</Text>
            <InfoTip
              label="About included docs"
              content="Quoted in full in every prompt of the epic's agents, in link order: index.md first, then what it links to, then docs nothing links to, by name."
            />
            <EpicTokens tokens={epic.tokens} />
            {included.length > 0 && (
              <Button
                label="Compact all"
                size="sm"
                variant="secondary"
                className="ml-auto"
                isDisabled={busy || !!compacting}
                tooltip={compacting ?? 'An agent rewrites every included doc shorter, for you to review'}
                onClick={onCompactAll}
              />
            )}
          </HStack>
        }
      >
        {included.map(row)}
      </List>
      {included.length === 0 && (
        <Text type="supporting" color="secondary">
          No doc is included: prompts list them all by path and first line.
        </Text>
      )}
      {referenced.length > 0 && (
        <List
          density="compact"
          data-epic-docs-referenced
          header={
            <HStack gap={2} vAlign="center">
              <Text type="label">By reference</Text>
              <InfoTip
                label="About docs by reference"
                content="Listed in prompts by path and first line only, for agents to read when they need them. Their tokens don't count toward the total."
              />
            </HStack>
          }
        >
          {referenced.map(row)}
        </List>
      )}
      {epic.docs.length === 0 && (
        <EmptyState
          icon={<Icon icon={FileText} size="lg" color="secondary" />}
          title="No docs"
          description="The epic's folder has no Markdown docs."
        />
      )}
      {epic.dir && (
        <Text type="supporting" color="secondary" className="btm-mono [overflow-wrap:anywhere]">
          {epic.dir}
        </Text>
      )}
    </VStack>
  );
}

/** Names a new doc. */
function NewDocDialog({
  isOpen,
  onClose,
  create,
}: {
  isOpen: boolean;
  onClose: () => void;
  create: (doc: string) => Promise<string | null>;
}) {
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  useEffect(() => {
    if (isOpen) {
      setName('');
      setError(null);
    }
  }, [isOpen]);
  // Normalized once, so the editor opens the doc the server creates.
  const path = docName(name);
  const submit = async () => {
    if (!path || submitting) return;
    setSubmitting(true);
    const failure = await create(path);
    setSubmitting(false);
    if (failure) setError(failure);
    else onClose();
  };
  return (
    <Dialog
      isOpen={isOpen}
      onOpenChange={(value) => {
        if (!value) onClose();
      }}
      purpose="form"
      {...dialogSize('S')}
      onKeyDown={(e: React.KeyboardEvent) => {
        if (layerTakesEscape(e)) return;
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          onClose();
        }
        // From the field only: Enter on a button presses it.
        if (e.key === 'Enter' && (e.target as Element).tagName === 'INPUT') {
          e.preventDefault();
          void submit();
        }
      }}
    >
      <Layout
        header={<DialogHeader title="New doc" onOpenChange={(value) => !value && onClose()} />}
        content={
          <LayoutContent padding={4}>
            <VStack gap={3}>
              <TextInput
                label="Path"
                isRequired
                labelTooltip="Relative to the epic's folder, such as design.md or specs/api.md. Link it from index.md to quote it in that order; docs nothing links to come last."
                value={name}
                onChange={setName}
                placeholder="design.md"
                controlClassName="btm-mono"
                hasAutoFocus
              />
              {error && <Banner status="error" title="Can't create the doc" description={error} />}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="end">
              <Button label="Cancel" variant="secondary" isDisabled={submitting} onClick={onClose} />
              <Button
                label="Create and edit"
                variant="primary"
                isDisabled={!path}
                isLoading={submitting}
                onClick={() => void submit()}
              />
            </HStack>
          </LayoutFooter>
        }
      />
    </Dialog>
  );
}

/** The folder's commits, newest first, each with its diff and a revert. */
function EpicHistory({
  epic,
  now,
  request,
}: {
  epic: EpicView;
  now: number;
  request: (msg: ClientMessage) => Promise<string | null>;
}) {
  const [log, setLog] = useState<GitLogResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [reverting, setReverting] = useState<GitLogCommit | null>(null);
  // Again with each new head, so commits show as they're made.
  useEffect(() => {
    let current = true;
    fetchJson<GitLogResult>(`/api/epics/${epic.id}/history`)
      .then((result) => {
        if (!current) return;
        setLog(result);
        setError(null);
      })
      .catch((failure: Error) => current && setError(failure.message));
    return () => {
      current = false;
    };
  }, [epic.id, epic.head]);

  const revert = async (commit: GitLogCommit) => {
    setReverting(null);
    const failure = await request({
      type: 'epic_action',
      id: epic.id,
      action: { type: 'revert', commit: commit.id },
    });
    if (failure) useStore.getState().showToast(`Can't revert: ${failure}`, 'error');
    else useStore.getState().showToast(`Reverted ${commit.short_id}: ${commit.summary}`, 'success');
  };

  if (error) return <Banner status="error" title="Can't read the epic's history" description={error} />;
  if (!log) return null;
  return (
    <VStack gap={2} data-epic-history>
      <EpicConfirm
        confirm={
          reverting && {
            title: `Revert ${reverting.short_id}?`,
            description: `Undoes “${reverting.summary}” with a new commit, keeping later edits. It's refused if later edits changed the same lines.`,
            actionLabel: 'Revert',
            action: () => ({ type: 'revert', commit: reverting.id }),
          }
        }
        onClose={() => setReverting(null)}
        onAction={() => reverting && void revert(reverting)}
      />
      <List density="compact">
        {log.commits.map((commit) => (
          <VStack key={commit.id} gap={1}>
            <ListItem
              data-epic-commit={commit.id}
              isSelected={expanded === commit.id}
              label={commit.summary}
              description={
                <Text type="supporting" color="secondary" hasTabularNumbers>
                  <span className="btm-mono">{commit.short_id}</span> · {commit.author} ·{' '}
                  {formatSince(commit.timestamp, now)} ago
                </Text>
              }
              onClick={() => setExpanded(expanded === commit.id ? null : commit.id)}
              endContent={
                // The first commit created the folder, so there's nothing to revert to.
                commit.parents.length > 0 ? (
                  <span onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                    <Button label="Revert" size="sm" variant="ghost" onClick={() => setReverting(commit)} />
                  </span>
                ) : undefined
              }
            />
            {expanded === commit.id && <CommitDiff epic={epic.id} commit={commit.id} />}
          </VStack>
        ))}
      </List>
      {log.truncated && (
        <Text type="supporting" color="secondary">
          Older commits aren't listed. The folder is a Git repository: {epic.dir}
        </Text>
      )}
    </VStack>
  );
}

function CommitDiff({ epic, commit }: { epic: number; commit: string }) {
  const [diff, setDiff] = useState<GitCommitDiffResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    fetchJson<GitCommitDiffResult>(`/api/epics/${epic}/history/${commit}`)
      .then((result) => current && setDiff(result))
      .catch((failure: Error) => current && setError(failure.message));
    return () => {
      current = false;
    };
  }, [epic, commit]);
  if (error) return <Banner status="error" title="Can't read the commit" description={error} />;
  if (!diff) return null;
  return <DiffFiles diff={diff} label={commit} />;
}
