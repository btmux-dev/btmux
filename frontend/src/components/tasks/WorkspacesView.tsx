import { useEffect, useImperativeHandle, useMemo, useRef, useState, type KeyboardEvent, type Ref } from 'react';
import { HStack, VStack } from '@astryxdesign/core/Layout';
import { List, ListItem } from '@astryxdesign/core/List';
import { Button } from '@astryxdesign/core/Button';
import { Text } from '@astryxdesign/core/Text';
import { Banner } from '@astryxdesign/core/Banner';
import { Badge } from '@astryxdesign/core/Badge';
import { Link } from '@astryxdesign/core/Link';
import { EmptyState } from '@astryxdesign/core/EmptyState';
import { Icon } from '@astryxdesign/core/Icon';
import { AlertDialog } from '@astryxdesign/core/AlertDialog';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { Layout, LayoutContent, LayoutFooter } from '@astryxdesign/core/Layout';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Switch } from '@astryxdesign/core/Switch';
import { useMediaQuery } from '@astryxdesign/core/hooks';
import { ArrowLeft, FolderGit2, Plus } from 'lucide-react';
import clsx from 'clsx';
import { NARROW_QUERY } from '../../lib/touch';
import { useAlertWidth, dialogSize } from '../../lib/dialogSize';
import { layerTakesEscape } from '../../lib/layerEscape';
import type { AgentStatus, CleanupReason, PaneSnapshot, Workspace, WorkspaceAction } from '../../generated/protocol';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { formatSince } from '../../lib/agentGroups';
import { taskPath } from '../../lib/views';
import {
  WORKSPACE_GROUP_LABELS,
  describeReason,
  groupWorkspaces,
  isStale,
  matchesWorkspaceFilter,
  nextStale,
  ownerEpic,
  ownerTask,
  workspaceAction,
  workspaceAgentLabel,
  workspaceRef,
  workspaceStatus,
} from '../../lib/workspaces';
import { NewWorkspaceDialog } from './NewWorkspaceDialog';
import { NewTaskDialog } from './NewTaskDialog';
import { useNavigate } from 'react-router-dom';
import { TaskAgent } from './TaskAgent';
import { CollapsibleText } from './TasksView';
import { RouterLink } from '../RouterLink';
import { AgentStatusBadge } from '../PaneTitleBar';

interface Props {
  send: (msg: ClientMessage) => void;
  request: (msg: ClientMessage) => Promise<string | null>;
  /** Shows the pane in the Panes view. */
  onGoToPane: (paneId: string) => void;
  keys?: Ref<WorkspacesKeys>;
  /** The workspace the URL selects. */
  selectedId: number | null;
  onSelect: (id: number | null, replace?: boolean) => void;
  /** The New workspace dialog's repository while it's open, else null. */
  creating: string | null;
  onCreatingChange: (repo: string | null) => void;
}

export interface WorkspacesKeys {
  /** Handles the key if it's the list's: j/k and the up and down arrows. */
  keyDown: (e: KeyboardEvent<HTMLElement>) => boolean;
}

const OWN_KEYS =
  'input, textarea, select, [contenteditable="true"], [role="combobox"], [role="listbox"], [role="menu"]';

/** A cleanup refused, for the user to force or leave. */
interface Refusal {
  title: string;
  /** Each refused workspace with what it would lose. */
  refused: { id: number; reasons: CleanupReason[] }[];
  keepBranch: boolean;
}

/** The time in Unix seconds, updated each minute and at `wake`, when a workspace turns stale. */
function useNow(wake: (now: number) => number | null) {
  const [now, setNow] = useState(() => Date.now() / 1000);
  const next = wake(now);
  useEffect(() => {
    const update = () => setNow(Date.now() / 1000);
    const timer = window.setInterval(update, 60_000);
    // Capped, as setTimeout overflows past about 24 days.
    const at = next == null ? null : window.setTimeout(update, Math.min(next * 1000 - Date.now() + 50, 2 ** 30));
    return () => {
      window.clearInterval(timer);
      if (at != null) window.clearTimeout(at);
    };
  }, [next]);
  return now;
}

/** Workspaces in the Agents view: worktrees and windows btmux tracks, standalone ones and tasks'. */
export function WorkspacesView({
  send,
  request,
  onGoToPane,
  keys,
  selectedId,
  onSelect,
  creating,
  onCreatingChange,
}: Props) {
  const navigate = useNavigate();
  const workspaces = useStore((s) => s.workspaces);
  const allSessions = useStore((s) => s.allSessions);
  const staleDays = useStore((s) => s.config?.workspace_stale_after_days ?? 3);
  const now = useNow((now) => nextStale(workspaces, staleDays, now));
  const [filter, setFilter] = useState('');
  const shown = useMemo(() => workspaces.filter((ws) => matchesWorkspaceFilter(ws, filter)), [workspaces, filter]);
  const groups = useMemo(() => groupWorkspaces(shown, staleDays, now), [shown, staleDays, now]);
  const ordered = useMemo(() => groups.flatMap(([, members]) => members), [groups]);
  const narrow = useMediaQuery(NARROW_QUERY);
  const alertWidth = useAlertWidth();
  const selected = workspaces.find((ws) => ws.id === selectedId) ?? (narrow ? undefined : ordered[0]);
  const showList = !narrow || (!selected && workspaces.length > 0);
  const showDetail = !narrow || !!selected || workspaces.length === 0;

  const findPane = (paneId: string | null | undefined) =>
    paneId
      ? allSessions
          .flatMap((s) => s.windows)
          .flatMap((w) => w.panes)
          .find((p) => p.id === paneId)
      : undefined;
  const paneExists = (paneId: string | null | undefined) => !!findPane(paneId);

  // Actions awaiting their result, so a second click doesn't send another.
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  const sent = useRef(new Set<string>());
  const [confirm, setConfirm] = useState<{ ids: number[]; title: string; description: string } | null>(null);
  const [refusal, setRefusal] = useState<Refusal | null>(null);
  // A workspace whose window is being reopened, to go to once its shell shows.
  const [opening, setOpening] = useState<number | null>(null);
  // The workspace being made a task.
  const [promoting, setPromoting] = useState<number | null>(null);

  const act = async (id: number, action: WorkspaceAction) => {
    const key = `${id}:${action.type}`;
    if (sent.current.has(key)) return null;
    sent.current.add(key);
    setBusy(new Set(sent.current));
    try {
      return await workspaceAction(id, action);
    } finally {
      sent.current.delete(key);
      setBusy(new Set(sent.current));
    }
  };

  /** Cleans up each in turn; refusals are gathered to force. */
  const cleanUp = async (ids: number[], force: boolean, keepBranch: boolean) => {
    const refused: { id: number; error: string; reasons: CleanupReason[] }[] = [];
    for (const id of ids) {
      const result = await act(id, { type: 'clean_up', force, keep_branch: keepBranch });
      if (result && !result.ok) refused.push({ id, error: result.error, reasons: result.reasons });
    }
    if (refused.length === 0) {
      if (ids.length > 1) useStore.getState().showToast(`Cleaned up ${ids.length} workspaces`, 'success');
      return;
    }
    // Only reasons can be overridden; other errors are reported.
    const forceable = refused.filter((r) => r.reasons.length > 0);
    for (const r of refused.filter((r) => r.reasons.length === 0)) useStore.getState().showToast(r.error, 'error');
    if (forceable.length === 0) return;
    setRefusal({
      refused: forceable.map(({ id, reasons }) => ({ id, reasons })),
      title:
        forceable.length === 1
          ? `W${forceable[0].id} wasn’t cleaned up`
          : `${forceable.length} workspaces weren’t cleaned up`,
      keepBranch,
    });
  };

  const open = async (ws: Workspace) => {
    const pane = ws.shell_pane ?? null;
    if (paneExists(pane)) {
      onGoToPane(pane!);
      return;
    }
    const result = await act(ws.id, { type: 'open' });
    if (result && !result.ok) useStore.getState().showToast(result.error, 'error');
    else setOpening(ws.id);
  };
  // The reopened window reaches the store with the next state push.
  const reopened = opening === null ? null : workspaces.find((ws) => ws.id === opening);
  useEffect(() => {
    if (!reopened?.shell_pane || !paneExists(reopened.shell_pane)) return;
    setOpening(null);
    onGoToPane(reopened.shell_pane);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reopened?.shell_pane, allSessions]);

  const simple = async (id: number, action: WorkspaceAction) => {
    const result = await act(id, action);
    if (result && !result.ok) useStore.getState().showToast(result.error, 'error');
  };

  // Its Git state when shown, as it may have changed since the last check;
  // tasks' aren't checked, planners' are, as standalone ones.
  const checked = !!selected && (selected.owner == null || ownerEpic(selected) != null);
  useEffect(() => {
    if (selected && selected.phase === 'active' && checked) void workspaceAction(selected.id, { type: 'refresh' });
  }, [selected?.id, selected?.phase, checked]); // eslint-disable-line react-hooks/exhaustive-deps

  useImperativeHandle(
    keys,
    () => ({
      keyDown(e) {
        if (e.metaKey || e.ctrlKey || e.altKey) return false;
        const down = e.key === 'ArrowDown' || e.key === 'j';
        const up = e.key === 'ArrowUp' || e.key === 'k';
        if (!down && !up) return false;
        const target = e.target as Element;
        if (target !== e.currentTarget && !target.closest('[data-workspace-view]')) return false;
        if (target.closest(OWN_KEYS)) return false;
        e.preventDefault();
        const index = selected ? ordered.indexOf(selected) : -1;
        const next = index < 0 ? ordered[down ? 0 : ordered.length - 1] : ordered[index + (down ? 1 : -1)];
        if (!next) return true;
        onSelect(next.id, true);
        const view = e.currentTarget;
        requestAnimationFrame(() => {
          const row = document.querySelector<HTMLElement>(`[data-workspace-row="${next.id}"]`);
          row?.scrollIntoView({ block: 'nearest' });
          const button = row?.querySelector<HTMLElement>('button, a[href]');
          if (button) button.focus();
          else if (!view.contains(document.activeElement)) view.focus();
        });
        return true;
      },
    }),
    [ordered, selected, onSelect],
  );

  const empty = (
    <VStack hAlign="center" vAlign="center" className="h-full">
      <EmptyState
        icon={<Icon icon={FolderGit2} size="lg" color="secondary" />}
        title="No workspaces yet"
        description="A workspace is an isolated worktree and window that btmux tracks, for work outside a task: try a change, review a branch, or let an agent explore."
        actions={<Button label="New workspace" icon={<Plus />} onClick={() => onCreatingChange('')} />}
      />
    </VStack>
  );

  const list = (
    <VStack gap={3}>
      <TextInput
        type="search"
        label="Filter workspaces"
        isLabelHidden
        placeholder="Filter by title, W number, repository, or branch"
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
      {shown.length === 0 && workspaces.length > 0 && (
        <Text type="supporting" color="secondary">
          No workspaces match the filter.
        </Text>
      )}
      {groups.map(([group, members]) => (
        <div key={group} data-workspace-group={group}>
          <List
            density="compact"
            header={
              <HStack gap={2} vAlign="center">
                <Text type="label">{WORKSPACE_GROUP_LABELS[group]}</Text>
                <Text type="supporting" color="secondary" hasTabularNumbers>
                  {members.length}
                </Text>
                {group === 'stale' && (
                  <Button
                    label="Clean up stale"
                    size="sm"
                    variant="ghost"
                    className="ms-auto"
                    tooltip={`Cleans up workspaces merged and unchanged for ${staleDays} ${staleDays === 1 ? 'day' : 'days'}. Any with changes, unpushed commits, or running programs are listed for you to decide.`}
                    onClick={() =>
                      setConfirm({
                        ids: members.map((ws) => ws.id),
                        title: `Clean up ${members.length} stale ${members.length === 1 ? 'workspace' : 'workspaces'}?`,
                        description:
                          'Removes their worktrees and windows, and the branches btmux created for them. Branches they checked out stay.',
                      })
                    }
                  />
                )}
              </HStack>
            }
          >
            {members.map((ws) => (
              <WorkspaceRow
                key={ws.id}
                ws={ws}
                now={now}
                stale={group === 'stale'}
                agent={agentOf(ws, findPane)}
                isSelected={ws === selected}
                onSelect={() => onSelect(ws.id)}
              />
            ))}
          </List>
        </div>
      ))}
    </VStack>
  );

  return (
    <HStack gap={4} className="h-full min-h-0" vAlign="stretch" data-workspace-view>
      <AlertDialog
        isOpen={confirm !== null}
        onOpenChange={(value) => {
          if (!value) setConfirm(null);
        }}
        width={alertWidth}
        title={confirm?.title ?? ''}
        description={confirm?.description ?? ''}
        actionLabel="Clean up"
        onAction={() => {
          if (confirm) void cleanUp(confirm.ids, false, false);
          setConfirm(null);
        }}
        onKeyDown={(e) => e.stopPropagation()}
      />
      <RefusalDialog
        refusal={refusal}
        onClose={() => setRefusal(null)}
        onForce={() => {
          if (refusal)
            void cleanUp(
              refusal.refused.map((r) => r.id),
              true,
              refusal.keepBranch,
            );
          setRefusal(null);
        }}
      />
      <NewTaskDialog
        isOpen={promoting !== null}
        promote={workspaces.find((ws) => ws.id === promoting) ?? null}
        onClose={() => setPromoting(null)}
        onPromoted={(task) => navigate(taskPath(task))}
        request={request}
      />
      <NewWorkspaceDialog
        isOpen={creating !== null}
        repo={creating}
        onClose={() => onCreatingChange(null)}
        onCreated={(id) => onSelect(id)}
      />
      {showList && (
        <VStack className={narrow ? 'min-w-0 flex-1 overflow-auto' : 'w-80 shrink-0 overflow-auto'} gap={3}>
          {list}
        </VStack>
      )}
      {showDetail && (
        <div className="@container-size/detail flex min-h-0 min-w-0 flex-1 flex-col">
          {selected ? (
            <WorkspaceDetail
              key={selected.id}
              ws={selected}
              now={now}
              stale={isStale(selected, staleDays, now)}
              isBusy={(type) => busy.has(`${selected.id}:${type}`)}
              agentPane={
                selected.phase === 'active' && paneExists(selected.agent?.pane_id) ? selected.agent!.pane_id : null
              }
              onOpen={() => void open(selected)}
              onPromote={() => setPromoting(selected.id)}
              onRetry={() => void simple(selected.id, { type: 'retry' })}
              onCleanUp={(keepBranch) => void cleanUp([selected.id], false, keepBranch)}
              onDelete={() => void simple(selected.id, { type: 'delete' }).then(() => onSelect(null, true))}
              onGoToPane={onGoToPane}
              send={send}
              back={
                narrow && (
                  <Button
                    label="All workspaces"
                    icon={<ArrowLeft />}
                    variant="ghost"
                    size="sm"
                    className="justify-self-start"
                    onClick={() => onSelect(null)}
                  />
                )
              }
            />
          ) : (
            <VStack className="min-h-0 flex-1 overflow-auto" gap={4}>
              {workspaces.length === 0 && empty}
            </VStack>
          )}
        </div>
      )}
    </HStack>
  );
}

/** Its first agent's live status, or that its pane closed. */
type RowAgent = { status: AgentStatus } | 'closed' | null;

function agentOf(ws: Workspace, findPane: (id: string | null | undefined) => PaneSnapshot | undefined): RowAgent {
  const paneId = ws.agent?.pane_id;
  if (!paneId || ws.phase === 'cleaned_up') return null;
  const pane = findPane(paneId);
  return pane ? { status: pane.agent_status } : 'closed';
}

function RowAgentStatus({ agent }: { agent: RowAgent }) {
  if (!agent) return null;
  if (agent === 'closed') {
    return (
      <span data-workspace-agent="closed">
        <Badge label="Agent closed" variant="neutral" />
      </span>
    );
  }
  const state = agent.status?.state ?? 'unknown';
  return (
    <span data-workspace-agent={state} className="flex">
      {state === 'unknown' ? <Badge label="Agent" variant="neutral" /> : <AgentStatusBadge status={agent.status} />}
    </span>
  );
}

/** What it belongs to: a task, or an epic as its planner's. */
function OwnerBadge({ ws }: { ws: Workspace }) {
  const task = ownerTask(ws);
  const epic = ownerEpic(ws);
  if (task != null) return <Badge label={`Task #${task}`} variant="purple" />;
  if (epic != null) return <Badge label={`E${epic} planner`} variant="purple" data-workspace-planner={epic} />;
  return null;
}

function WorkspaceRow({
  ws,
  now,
  stale,
  agent,
  isSelected,
  onSelect,
}: {
  ws: Workspace;
  now: number;
  stale: boolean;
  agent: RowAgent;
  isSelected: boolean;
  onSelect: () => void;
}) {
  const ref = workspaceRef(ws);
  return (
    <ListItem
      data-workspace-row={ws.id}
      isSelected={isSelected}
      align="start"
      label={
        <Text maxLines={1}>
          <Text type="inherit" color="secondary" hasTabularNumbers>
            W{ws.id}
          </Text>{' '}
          {ws.title}
        </Text>
      }
      description={
        <VStack gap={0.5}>
          <HStack gap={1.5} vAlign="center">
            <RowAgentStatus agent={agent} />
            {stale && <Badge label="Stale" variant="neutral" />}
            <OwnerBadge ws={ws} />
            <Text type="supporting" maxLines={1} data-workspace-status>
              {workspaceStatus(ws)}
            </Text>
          </HStack>
          <Text type="supporting" maxLines={1} className="btm-mono">
            {ws.repo_name ?? ws.repo}
            {ref && (
              <Text type="inherit" color="secondary">
                {' '}
                {ref}
              </Text>
            )}
          </Text>
        </VStack>
      }
      endContent={
        <Text type="supporting" color="secondary" hasTabularNumbers>
          {formatSince(ws.created_at, now)}
        </Text>
      }
      onClick={onSelect}
    />
  );
}

interface DetailProps {
  ws: Workspace;
  now: number;
  stale: boolean;
  isBusy: (type: WorkspaceAction['type']) => boolean;
  agentPane: string | null;
  onOpen: () => void;
  onPromote: () => void;
  onRetry: () => void;
  onCleanUp: (keepBranch: boolean) => void;
  onDelete: () => void;
  onGoToPane: (paneId: string) => void;
  send: (msg: ClientMessage) => void;
  back: React.ReactNode;
}

function WorkspaceDetail({
  ws,
  now,
  stale,
  isBusy,
  agentPane,
  onOpen,
  onPromote,
  onRetry,
  onCleanUp,
  onDelete,
  onGoToPane,
  send,
  back,
}: DetailProps) {
  const [cleaning, setCleaning] = useState(false);
  const [keepBranch, setKeepBranch] = useState(false);
  const alertWidth = useAlertWidth();
  const cleanedUp = ws.phase === 'cleaned_up';
  const standalone = ws.owner == null;
  const task = ownerTask(ws);
  const epicId = ownerEpic(ws);
  const epic = useStore((s) => (epicId == null ? undefined : s.epics.find((e) => e.id === epicId)));
  // A planner's goes with its epic: retried while it's open, cleaned up once it closed.
  const planner = epicId != null;
  const released = planner && epic?.state !== 'open';
  const cleanable = standalone || released;
  const failed = ws.phase === 'error' ? ws.error : ws.agent?.error;
  const ref = workspaceRef(ws);
  const branchNote = ws.detached
    ? null
    : ws.own_branch
      ? 'created for it, deleted on cleanup'
      : 'an existing branch, kept on cleanup';
  const facts: [string, React.ReactNode][] = [
    ['Repository', ws.repo_root ?? ws.repo],
    [
      'Branch',
      !ws.detached && ref && `${ref}${ws.base ? ` from ${ws.base}` : ''}${branchNote ? ` (${branchNote})` : ''}`,
    ],
    ['Checked out', ws.detached && `${ws.base} at ${ws.base_commit?.slice(0, 12) ?? '…'}, no branch`],
    ['Worktree', !cleanedUp && ws.worktree],
    ['Agent', workspaceAgentLabel(ws)],
    [
      'Git',
      ws.git &&
        !cleanedUp &&
        [
          `${ws.git.changed} changed`,
          `${ws.git.ahead} ahead`,
          `${ws.git.unpushed} unpushed`,
          ws.git.merged ? 'merged' : 'not merged',
        ].join(' · '),
    ],
    ['Quiet since', standalone && ws.quiet_since != null && !cleanedUp && `${formatSince(ws.quiet_since, now)} ago`],
    [
      'Task',
      task != null && (
        <Link href={taskPath(task)} as={RouterLink}>
          #{task}
        </Link>
      ),
    ],
    ['Epic', epicId != null && `E${epicId}${epic ? ` ${epic.title}` : ''}, as its planner`],
  ];

  return (
    <div
      data-workspace-detail={ws.id}
      className={clsx(
        'grid min-h-0 min-w-0 flex-1 grid-cols-[minmax(0,1fr)] content-start gap-4 overflow-auto',
        agentPane &&
          '@min-[50rem]/detail:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] @min-[50rem]/detail:grid-rows-[minmax(0,1fr)] @min-[50rem]/detail:content-stretch @min-[50rem]/detail:gap-6 @min-[50rem]/detail:overflow-hidden',
      )}
    >
      <AlertDialog
        isOpen={cleaning}
        onOpenChange={setCleaning}
        width={alertWidth}
        title={`Clean up W${ws.id}?`}
        description={
          ws.missing
            ? 'Its worktree is gone; btmux forgets it and closes its window. Its branch stays.'
            : `Removes ${ws.worktree ?? 'its worktree'} and its window${
                ws.own_branch && ws.branch && !keepBranch ? `, and deletes the branch ${ws.branch}` : ''
              }. It is refused while there are uncommitted changes, commits no other branch has, or programs running.`
        }
        actionLabel="Clean up"
        onAction={() => {
          setCleaning(false);
          onCleanUp(keepBranch);
        }}
        onKeyDown={(e) => e.stopPropagation()}
      />
      <div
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
              W{ws.id} {ws.title}
            </Text>
            {stale && <Badge label="Stale" variant="neutral" />}
            <OwnerBadge ws={ws} />
          </HStack>
          <Text type="supporting" color="secondary" data-workspace-detail-status>
            {workspaceStatus(ws)} · created {formatSince(ws.created_at, now)} ago
            {ws.cleaned_up_at != null && ` · cleaned up ${formatSince(ws.cleaned_up_at, now)} ago`}
          </Text>
        </VStack>
        {ws.agent?.prompt && <CollapsibleText text={ws.agent.prompt} data-workspace-prompt />}
        {failed && (
          <Banner
            status="error"
            title={ws.phase === 'error' ? 'Setup failed' : 'The agent didn’t start'}
            description={failed}
          />
        )}
        {ws.missing && !cleanedUp && (
          <Banner
            status="warning"
            title="The worktree is gone"
            description="Its directory was removed outside btmux. Clean up to forget it."
          />
        )}
        {stale && (
          <Text type="supporting" color="secondary">
            Its branch is merged and nothing changed since, so it can probably go.
          </Text>
        )}
        <HStack gap={2} wrap="wrap" vAlign="center">
          {ws.phase === 'active' && !ws.missing && (
            <Button label="Open" size="sm" variant="primary" isDisabled={isBusy('open')} onClick={onOpen} />
          )}
          {standalone && ws.phase === 'active' && !ws.missing && (
            <Button
              label="Make a task"
              size="sm"
              variant="secondary"
              tooltip={
                ws.detached
                  ? 'A task needs a branch: switch the worktree to one first.'
                  : 'Hands the workspace to a new task, which carries on from its branch and ends in a pull request. Its agent takes the first step if it can.'
              }
              isDisabled={isBusy('promote')}
              onClick={onPromote}
            />
          )}
          {(standalone || (planner && !released)) &&
            (ws.phase === 'error' || (ws.phase === 'active' && !!ws.agent?.error)) && (
              <Button label="Retry" size="sm" variant="secondary" isDisabled={isBusy('retry')} onClick={onRetry} />
            )}
          {cleanable && !cleanedUp && ws.phase !== 'setup' && (
            <>
              <Button
                label="Clean up"
                size="sm"
                variant="secondary"
                isDisabled={isBusy('clean_up')}
                onClick={() => setCleaning(true)}
              />
              {ws.own_branch && ws.branch && !ws.missing && (
                <Switch label="Keep the branch" size="sm" value={keepBranch} onChange={setKeepBranch} />
              )}
            </>
          )}
          {(standalone || planner) && cleanedUp && (
            <Button label="Delete" size="sm" variant="ghost" isDisabled={isBusy('delete')} onClick={onDelete} />
          )}
        </HStack>
        <VStack gap={1} className="order-2">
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
      </div>
      {agentPane && (
        <div className="order-1 flex min-w-0 flex-col">
          <TaskAgent
            key={agentPane}
            role="Agent"
            agent={workspaceAgentLabel(ws)}
            paneId={agentPane}
            send={send}
            onGoToPane={onGoToPane}
          />
        </div>
      )}
    </div>
  );
}

/** What a refused cleanup would lose, to clean up anyway or leave. */
function RefusalDialog({
  refusal,
  onClose,
  onForce,
}: {
  refusal: Refusal | null;
  onClose: () => void;
  onForce: () => void;
}) {
  return (
    <Dialog
      isOpen={refusal !== null}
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
        header={<DialogHeader title={refusal?.title ?? ''} onOpenChange={(value) => !value && onClose()} />}
        content={
          <LayoutContent padding={4}>
            <VStack gap={3} data-workspace-refusal>
              <Text>Cleaning up would lose or stop:</Text>
              {refusal?.refused.map(({ id, reasons }) => (
                <VStack key={id} gap={2} data-workspace-refused={id}>
                  {refusal.refused.length > 1 && <Text type="label">W{id}</Text>}
                  {reasons.map((reason, index) => (
                    <VStack key={index} gap={0.5}>
                      <Text data-workspace-reason={reason.kind}>{describeReason(reason)}</Text>
                      {reason.kind === 'changes' && reason.files.length > 0 && (
                        <Text type="supporting" color="secondary" className="btm-mono break-all">
                          {reason.files.join(', ')}
                          {reason.count > reason.files.length && ', …'}
                        </Text>
                      )}
                    </VStack>
                  ))}
                </VStack>
              ))}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="end">
              <Button label="Keep it" variant="secondary" onClick={onClose} />
              <Button label="Clean up anyway" variant="destructive" onClick={onForce} />
            </HStack>
          </LayoutFooter>
        }
      />
    </Dialog>
  );
}
