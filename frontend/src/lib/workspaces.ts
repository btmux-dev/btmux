import type { CleanupReason, Workspace, WorkspaceAction, WorkspaceError } from '../generated/protocol';
import { cliLabel } from './tasks';

/** The Workspaces tab's groups, in order: stale ones sort after the rest still in use. */
export type WorkspaceGroup = 'active' | 'tasks' | 'planners' | 'stale' | 'cleaned_up';

export const WORKSPACE_GROUP_LABELS: Record<WorkspaceGroup, string> = {
  active: 'Active',
  tasks: 'Tasks’',
  planners: 'Epics’ planners',
  stale: 'Stale',
  cleaned_up: 'Cleaned up',
};

/** The task it belongs to, if any. */
export function ownerTask(ws: Workspace): number | null {
  return ws.owner && 'task' in ws.owner ? ws.owner.task : null;
}

/** The epic whose planner works in it, if any. */
export function ownerEpic(ws: Workspace): number | null {
  return ws.owner && 'epic' in ws.owner ? ws.owner.epic : null;
}

const DAY = 86_400;

/** Merged and clean for `days` (0 is off), as `Workspace::stale` decides; never a task's or a planner's. */
export function isStale(ws: Workspace, days: number, now: number): boolean {
  return (
    ws.owner == null &&
    ws.phase === 'active' &&
    days > 0 &&
    ws.quiet_since != null &&
    ws.quiet_since + days * DAY <= now
  );
}

/** When the next workspace turns stale, if any will. */
export function nextStale(workspaces: Workspace[], days: number, now: number): number | null {
  let next: number | null = null;
  for (const ws of workspaces) {
    if (ws.owner != null || ws.phase !== 'active' || days <= 0 || ws.quiet_since == null) continue;
    const at = ws.quiet_since + days * DAY;
    if (at > now && (next === null || at < next)) next = at;
  }
  return next;
}

export function workspaceGroup(ws: Workspace, days: number, now: number): WorkspaceGroup {
  if (ws.phase === 'cleaned_up') return 'cleaned_up';
  if (ownerEpic(ws) != null) return 'planners';
  if (ws.owner != null) return 'tasks';
  return isStale(ws, days, now) ? 'stale' : 'active';
}

/** Workspaces by group, newest first within each; empty groups left out. */
export function groupWorkspaces(workspaces: Workspace[], days: number, now: number): [WorkspaceGroup, Workspace[]][] {
  const groups = new Map<WorkspaceGroup, Workspace[]>();
  for (const ws of [...workspaces].sort((a, b) => b.created_at - a.created_at || b.id - a.id)) {
    const group = workspaceGroup(ws, days, now);
    groups.set(group, [...(groups.get(group) ?? []), ws]);
  }
  return (Object.keys(WORKSPACE_GROUP_LABELS) as WorkspaceGroup[])
    .filter((group) => groups.has(group))
    .map((group) => [group, groups.get(group)!]);
}

/** Its branch, or what it checked out detached. */
export function workspaceRef(ws: Workspace): string | null {
  if (ws.detached) return ws.base && `${ws.base}, detached`;
  return ws.branch ?? ws.requested_branch;
}

/** What it's doing, or its Git state once set up. */
export function workspaceStatus(ws: Workspace): string {
  if (ws.phase === 'setup') return 'Setting up';
  if (ws.phase === 'error') return 'Setup failed';
  if (ws.phase === 'cleaned_up') return 'Cleaned up';
  if (ws.missing) return 'Worktree missing';
  if (ws.agent?.error) return 'Agent failed to start';
  const git = ws.git;
  if (!git) return 'Active';
  const parts = [
    git.changed > 0 && `${git.changed} changed`,
    git.unpushed > 0 && `${git.unpushed} unpushed`,
    git.ahead > 0 && git.unpushed === 0 && `${git.ahead} ahead`,
    // Without commits of its own, a branch is trivially merged.
    git.merged && git.ahead > 0 && 'merged',
  ].filter(Boolean);
  return parts.length ? parts.join(' · ') : 'No changes';
}

export function matchesWorkspaceFilter(ws: Workspace, filter: string): boolean {
  const query = filter.trim().toLowerCase();
  if (!query) return true;
  if (/^w\d+$/.test(query)) return `w${ws.id}` === query;
  return [ws.title, ws.repo_name ?? ws.repo, ws.branch ?? '', ws.requested_branch ?? '', ws.base ?? '']
    .join(' ')
    .toLowerCase()
    .includes(query);
}

/** The agent it started with, e.g. "Claude Code · opus · chat". */
export function workspaceAgentLabel(ws: Workspace): string | null {
  const agent = ws.agent;
  if (!agent) return null;
  return [cliLabel(agent.cli), agent.model, agent.effort && `${agent.effort} effort`, agent.interface]
    .filter(Boolean)
    .join(' · ');
}

/** A cleanup reason as a sentence. */
export function describeReason(reason: CleanupReason): string {
  switch (reason.kind) {
    case 'changes':
      return `${reason.count} uncommitted ${reason.count === 1 ? 'change' : 'changes'}`;
    case 'commits': {
      const commits = `${reason.count} ${reason.count === 1 ? 'commit' : 'commits'}`;
      return reason.branch
        ? `${commits} only on ${reason.branch}, which cleanup deletes`
        : `${commits} on its detached HEAD and no branch`;
    }
    case 'programs':
      return `${reason.programs.map((p) => p.program).join(', ')} still running`;
    case 'unverified':
      return `Git couldn't check what it would lose: ${reason.error}`;
  }
}

export type ActResult =
  { ok: true; workspace: Workspace | null } | { ok: false; error: string; reasons: CleanupReason[]; status: number };

/**
 * Sends an action through REST, which, unlike the control socket, returns a
 * refused cleanup's reasons.
 */
export async function workspaceAction(id: number, action: WorkspaceAction): Promise<ActResult> {
  try {
    const response = await fetch(`/api/workspaces/${id}/action`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(action),
    });
    if (response.status === 204) return { ok: true, workspace: null };
    if (response.ok) return { ok: true, workspace: (await response.json()) as Workspace };
    const text = await response.text();
    try {
      const refusal = JSON.parse(text) as WorkspaceError;
      return { ok: false, error: refusal.error, reasons: refusal.reasons, status: response.status };
    } catch {
      return { ok: false, error: text || response.statusText, reasons: [], status: response.status };
    }
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error), reasons: [], status: 0 };
  }
}
