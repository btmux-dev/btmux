import { useMemo, useRef, useState } from 'react';
import type { EpicAction, EpicView, PaneSnapshot, TaskView as Task } from '../../generated/protocol';
import type { ClientMessage } from '../../protocol/messages';
import { useStore } from '../../state/store';
import { epicStatus, epicTasks, plannerState, plannerWorkspace, unfinished } from '../../lib/epics';
import type { ConfirmSpec } from '../../lib/agentKeys';

/** Every pane by id. */
function usePanes(): Map<string, PaneSnapshot> {
  const allSessions = useStore((s) => s.allSessions);
  return useMemo(
    () => new Map(allSessions.flatMap((s) => s.windows.flatMap((w) => w.panes.map((p) => [p.id, p] as const)))),
    [allSessions],
  );
}

/** The epic's planner's workspace and where the planner stands. */
export function usePlannerState(epic: EpicView | undefined) {
  const workspaces = useStore((s) => s.workspaces);
  const id = epic?.id;
  const ws = useMemo(() => (id === undefined ? undefined : plannerWorkspace(id, workspaces)), [id, workspaces]);
  return { ws, state: epic ? plannerState(epic, ws) : ('none' as const) };
}

/** The epic's planner: its workspace, its agent's pane while that exists, and where it stands. */
export function usePlanner(epic: EpicView | undefined) {
  const { ws, state } = usePlannerState(epic);
  const panes = usePanes();
  const paneId = epic?.planner_pane ?? ws?.agent?.pane_id;
  const pane = paneId ? panes.get(paneId) : undefined;
  return { ws, pane, state };
}

export type Planner = ReturnType<typeof usePlanner>;

/**
 * The selected epic's group actions (start all, cancel all, close, reopen,
 * delete, the planner), shared by its page's buttons and the Epics list's
 * keys: what applies, what runs, and the confirmations.
 */
export function useEpicActions(
  epic: EpicView | undefined,
  tasks: Task[],
  request: (msg: ClientMessage) => Promise<string | null>,
) {
  const id = epic?.id;
  const mine = useMemo(() => (id === undefined ? [] : epicTasks(id, tasks)), [tasks, id]);
  const status = epic ? epicStatus(epic, mine) : 'open';
  const open = mine.filter(unfinished);
  const drafts = mine.filter((t) => t.phase === 'draft');
  const started = open.filter((t) => t.phase !== 'draft');
  const closed = epic?.state === 'closed';
  const planner = usePlanner(epic);

  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  const sent = useRef(new Set<string>());
  const [error, setError] = useState<{ epic: number; title: string; description: string } | null>(null);

  /** Runs an action on the epic once at a time per kind; true if it succeeded. */
  const act = async (action: EpicAction, failure: string): Promise<boolean> => {
    if (id === undefined) return false;
    const key = `${id}:${action.type}`;
    if (sent.current.has(key)) return false;
    sent.current.add(key);
    setBusy(new Set(sent.current));
    try {
      const refused = await request({ type: 'epic_action', id, action });
      if (refused) {
        setError({ epic: id, title: failure, description: refused });
        return false;
      }
      setError((shown) => (shown?.epic === id ? null : shown));
      return true;
    } finally {
      sent.current.delete(key);
      setBusy(new Set(sent.current));
    }
  };
  const isBusy = (type: EpicAction['type']) => busy.has(`${id}:${type}`);

  // The planner's form: a repository when it needs one, and whether it may start tasks, which follows the epic until changed.
  const [form, setForm] = useState<{ epic: number | undefined; repo: string; starts: boolean | null }>({
    epic: id,
    repo: '',
    starts: null,
  });
  if (form.epic !== id) setForm({ epic: id, repo: '', starts: null });
  const repo = form.epic === id ? form.repo : '';
  const starts = (form.epic === id ? form.starts : null) ?? epic?.planner_starts ?? false;
  // A new planner needs a repository; one in a workspace starts there.
  const needsRepo = !planner.ws && !epic?.repo;
  const plannerStartable =
    !!epic && !closed && (planner.state === 'none' || planner.state === 'stopped' || planner.state === 'failed');
  const startPlanner = () =>
    act(
      { type: 'start_planner', ...(needsRepo && { repo: repo.trim() }), planner_starts: starts },
      "Can't start the planner",
    );

  const tasksWord = (n: number) => (n === 1 ? 'task' : 'tasks');
  const confirmCancelAll = (): ConfirmSpec => ({
    title: `Cancel E${id}'s tasks?`,
    description: `Cancels its ${open.length} unfinished ${tasksWord(open.length)}, drafts included, one at a time. Running tasks stop their agents; their worktrees, branches, and pull requests stay until you clean up.`,
    actionLabel: 'Cancel all',
    subject: `${id}`,
  });
  const confirmClose = (): ConfirmSpec => ({
    title: `Close E${id}?`,
    description: started.length
      ? `It has ${started.length} unfinished ${tasksWord(started.length)}, so it can't close unless they're canceled. Its docs stay, and you can reopen it.`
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
    subject: `${id}`,
  });
  const confirmDelete = (): ConfirmSpec => {
    const session = useStore.getState().allSessions.find((s) => s.owner?.type === 'epic' && s.owner.id === id);
    const windows = session?.windows.length ?? 0;
    const closes = session
      ? ` Closes its session, ${session.name}, with ${windows === 1 ? 'its window' : `all ${windows} windows`}, including any you added.`
      : '';
    return {
      title: `Delete E${id}?`,
      description: `Moves its docs folder to the trash.${closes} Its ${mine.length === 1 ? 'task stays and leaves' : 'tasks stay and leave'} the epic.`,
      actionLabel: 'Delete',
      subject: `${id}`,
    };
  };

  return {
    epic,
    mine,
    status,
    open,
    drafts,
    started,
    closed,
    planner,
    act,
    isBusy,
    error: error && error.epic === id ? error : null,
    clearError: () => setError(null),
    canStartAll: !!epic && !closed && drafts.length > 0 && !isBusy('start_all'),
    canCancelAll: !!epic && !closed && open.length > 0 && !isBusy('cancel_all'),
    canClose: !!epic && !closed && !isBusy('close'),
    canReopen: !!epic && closed && !isBusy('reopen'),
    /** Shown once it isn't open; usable without unfinished tasks. */
    deleteShown: !!epic && status !== 'open',
    canDelete: !!epic && status !== 'open' && open.length === 0 && !isBusy('delete'),
    plannerStartable,
    needsRepo,
    /** Startable as it is, with a repository when it needs one. */
    canStartPlanner: plannerStartable && !isBusy('start_planner') && (!needsRepo || !!repo.trim()),
    repo,
    setRepo: (value: string) => setForm((f) => ({ ...f, repo: value })),
    starts,
    setStarts: (value: boolean) => setForm((f) => ({ ...f, starts: value })),
    startPlanner,
    confirmCancelAll,
    confirmClose,
    confirmDelete,
  };
}

export type EpicActions = ReturnType<typeof useEpicActions>;
