// Run with `just test-frontend` (bun test).
import { expect, test } from 'bun:test';
import type { Workspace } from './src/generated/protocol';
import {
  describeReason,
  groupWorkspaces,
  isStale,
  matchesWorkspaceFilter,
  ownerEpic,
  ownerTask,
  workspaceStatus,
} from './src/lib/workspaces';

const DAY = 86_400;
const NOW = 100 * DAY;

function workspace(id: number, change: Partial<Workspace> = {}): Workspace {
  return {
    id,
    title: `ws ${id}`,
    repo: '/src/proj',
    repo_root: '/src/proj',
    repo_name: 'proj',
    base: 'main',
    base_commit: 'abc',
    branch: `ws-${id}`,
    requested_branch: null,
    detached: false,
    own_branch: true,
    worktree: `/src/proj-ws-${id}`,
    session_id: null,
    created_session: false,
    window_id: null,
    shell_pane: null,
    owner: null,
    phase: 'active',
    error: null,
    created_at: id,
    cleaned_up_at: null,
    quiet_since: null,
    agent: null,
    git: null,
    missing: false,
    ...change,
  };
}

test('stale once merged and clean for the days, standalone and active only', () => {
  const quiet = workspace(1, { quiet_since: NOW - 3 * DAY });
  expect(isStale(quiet, 3, NOW)).toBe(true);
  expect(isStale(quiet, 4, NOW)).toBe(false);
  expect(isStale(quiet, 0, NOW)).toBe(false);
  expect(isStale({ ...quiet, owner: { task: 7 } }, 3, NOW)).toBe(false);
  expect(isStale({ ...quiet, owner: { epic: 2 } }, 3, NOW)).toBe(false);
  expect(isStale({ ...quiet, phase: 'cleaned_up' }, 3, NOW)).toBe(false);
  expect(isStale(workspace(2), 3, NOW)).toBe(false);
});

test('stale ones sort after the rest in use, newest first in each group', () => {
  const groups = groupWorkspaces(
    [
      workspace(1, { quiet_since: 0 }),
      workspace(2),
      workspace(3, { owner: { task: 9 } }),
      workspace(4, { phase: 'cleaned_up' }),
      workspace(5),
      workspace(6, { quiet_since: 0 }),
      workspace(7, { owner: { epic: 2 }, quiet_since: 0 }),
      workspace(8, { owner: { epic: 1 }, phase: 'cleaned_up' }),
    ],
    3,
    NOW,
  );
  expect(groups.map(([group, members]) => [group, members.map((ws) => ws.id)])).toEqual([
    ['active', [5, 2]],
    ['tasks', [3]],
    ['planners', [7]],
    ['stale', [6, 1]],
    ['cleaned_up', [8, 4]],
  ]);
});

test('owners are a task or an epic', () => {
  expect([ownerTask(workspace(1, { owner: { task: 4 } })), ownerEpic(workspace(1, { owner: { task: 4 } }))]).toEqual([
    4,
    null,
  ]);
  expect([ownerTask(workspace(1, { owner: { epic: 3 } })), ownerEpic(workspace(1, { owner: { epic: 3 } }))]).toEqual([
    null,
    3,
  ]);
  expect([ownerTask(workspace(1)), ownerEpic(workspace(1))]).toEqual([null, null]);
});

test('status sums up the Git state', () => {
  expect(workspaceStatus(workspace(1, { phase: 'setup' }))).toBe('Setting up');
  expect(workspaceStatus(workspace(1, { git: { changed: 2, ahead: 3, unpushed: 1, merged: false } }))).toBe(
    '2 changed · 1 unpushed',
  );
  expect(workspaceStatus(workspace(1, { git: { changed: 0, ahead: 2, unpushed: 0, merged: true } }))).toBe(
    '2 ahead · merged',
  );
  expect(workspaceStatus(workspace(1, { git: { changed: 0, ahead: 0, unpushed: 0, merged: true } }))).toBe(
    'No changes',
  );
  expect(workspaceStatus(workspace(1, { git: { changed: 0, ahead: 0, unpushed: 0, merged: false } }))).toBe(
    'No changes',
  );
});

test('filters by number, title, repository, and branch', () => {
  const ws = workspace(12, { title: 'Try the parser', branch: 'fix/parse' });
  expect(matchesWorkspaceFilter(ws, 'w12')).toBe(true);
  expect(matchesWorkspaceFilter(ws, 'W1')).toBe(false);
  expect(matchesWorkspaceFilter(ws, 'parser')).toBe(true);
  expect(matchesWorkspaceFilter(ws, 'fix/')).toBe(true);
  expect(matchesWorkspaceFilter(ws, 'proj')).toBe(true);
  expect(matchesWorkspaceFilter(ws, 'nope')).toBe(false);
});

test('reasons read as sentences', () => {
  expect(describeReason({ kind: 'changes', count: 1, files: ['a'] })).toBe('1 uncommitted change');
  expect(describeReason({ kind: 'commits', count: 2, branch: null })).toBe('2 commits on its detached HEAD and no branch');
  expect(describeReason({ kind: 'commits', count: 1, branch: 'ws-1' })).toBe(
    '1 commit only on ws-1, which cleanup deletes',
  );
  expect(describeReason({ kind: 'unverified', error: 'boom' })).toBe("Git couldn't check what it would lose: boom");
  expect(describeReason({ kind: 'programs', programs: [{ pane_id: 'p', program: 'vim' }] })).toBe('vim still running');
});
