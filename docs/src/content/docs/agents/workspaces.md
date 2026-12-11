---
title: "Workspaces"
sidebar:
  order: 5
---

A workspace is an isolated worktree and window that oodi tracks. Use one to
try a change, review a branch, or let an agent explore without touching your
checkout: oodi creates the worktree on a branch of its own, opens a window
on it in the repository's session, starts an agent there if you like, and
later removes it all again, checking first that nothing would be lost.

Every [task](tasks.md) runs in a workspace too. Those come and go with their
task; the ones you create yourself are **standalone**: no task, no review,
and no pull request unless you open one.

## Creating a workspace

**New workspace** on the **Workspaces** page of the
[Agents view](index.md#agents-view), or the **+** beside the nav's
**Agents** heading there, opens the
[New dialog](index.md#creating-tasks-epics-and-workspaces) on its
**Workspace** form. So does the `new-workspace` action, which is unbound: run
it from the command palette or [bind a key](../configuration/keybindings.md).
It fills in the repository of the pane you were in.

| Field       | What it does                                                                                       |
| ----------- | -------------------------------------------------------------------------------------------------- |
| Repository  | A directory in a Git repository, or a URL to clone                                                 |
| Check out   | A new branch, a branch by name, or a ref (a tag, branch, or commit) checked out with no branch     |
| Base branch | Where a new branch starts; empty, the remote's default branch                                      |
| First agent | A chat, a terminal running the agent's own interface, or no agent; and which agent, model, effort  |
| Prompt      | The agent's first prompt, sent as written; without one, the agent waits for you                    |
| Title       | How the list shows it; empty, the prompt's first line, else the branch                             |

A new branch is named `ws-N` after the workspace's number (`W12` is on
`ws-12`); an epic's [planner](epics.md#the-planner) gets one named after
its epic instead (`epic-3-planner` for E3). A branch by name checks out that
branch if it exists, locally or on `origin`, and creates it from the base
branch if not. A local branch that already existed is yours: cleanup never
deletes it. For a branch only on `origin`, such as a pull request's to
review, oodi makes a local branch tracking it, which is oodi's and cleanup
deletes; the branch on `origin` stays.

The worktree goes where `worktree-path` says, as for
[worktrees you create](../features/files-and-git.md#worktrees), and the window opens in
the repository's session, which is created if needed.

From a shell:

```sh
oodi workspace new "Find out why the build is slow"
oodi workspace new --branch fix/login --agent codex,effort=high < prompt.md
oodi workspace new --ref v1.2.0 --interface none
```

`--repo` defaults to the current directory. The command prints the new
workspace's number.

## The Workspaces page

The list shows each workspace's title, number, repository, branch, and Git
state: uncommitted changes, commits not pushed anywhere, and whether its
branch is merged, and its first agent's status, as the pane shows it, or
that the agent's pane was closed. A commit or a change to the index rechecks its Git state;
selecting one checks it again too. `Up` and `Down`,
or `j` and `k`, select the next or previous one.

| Group      | Workspaces                                                     |
| ---------- | -------------------------------------------------------------- |
| Active     | Standalone workspaces in use, newest first                     |
| Tasks'     | Workspaces of tasks, with a link to the task                   |
| Stale      | Standalone workspaces that are [probably done](#stale-workspaces) |
| Cleaned up | Removed, kept in the list until you delete them                |

The detail shows the first prompt, the agent's chat or terminal, where the
worktree is, and the branch it started from. **Open** goes to its window,
opening a new one on the worktree if you closed it: closing the window
doesn't end the workspace. A task's detail links to its workspace.

## Making it a task

When work in a workspace should end in a reviewed pull request, make it a
[task](tasks.md). **Make a task** in a standalone workspace's detail opens
the new task form without the repository: the task takes the workspace as it
is. Setup is skipped, the task works on the workspace's branch, and its
pull request goes to the branch the workspace started from. Reviews cover
everything since the commit it started from, including what you and its
agent did before.

If the workspace's agent is an idle Claude Code or Codex chat and the task's
agents run as chats, it takes the task's first step (planning or
implementing) as a follow-up, keeping what it knows. It's switched to the
task's [approval mode](tasks.md#approval-mode) first. oodi can't tell or set
the mode of an agent in a terminal, or of Antigravity CLI and Grok Build in a
chat, so those stay as they are and a new agent takes the step, as it does
when the agent is busy. Uncommitted changes are committed with the first
step's work, even a plan's. The task closes the workspace's agent only when
it cleans up the workspace: when the plan goes to another implementer, or a
step is restarted, the agent stays.

A branch oodi named, such as `ws-12`, is renamed after the task, as a task's
`task-N` branch is. A branch you asked for, checked out, or renamed keeps its
name, even one that looks like oodi's.

A detached checkout has no branch for a pull request: switch its worktree to
one first (`git switch -c NAME`). **Base branch** then says where the pull
request goes, the remote's default branch if empty. Reviews still start at
the ref it was checked out from, so its branch must contain that commit; if
the ref isn't on the base branch, the pull request also shows the commits
between the two.

The workspace moves to the **Tasks'** group. Canceling the task with **Keep
the workspace** hands it back as a standalone workspace: its agent's turn
for the task is stopped and prompts queued for it are dropped, but the agent
and its chat stay. Cleanup, promotion, and keeping a workspace wait for each
other, so a cleanup started before the cancel can't remove a workspace you
kept.

```sh
oodi workspace promote 12 --title "Speed up the build" --review codex
```

`promote` takes the settings `oodi task create` takes, or `--profile`.

## Cleaning up

**Clean up** (`oodi workspace rm [ID]`) stops the workspace's agents, closes
its panes, and removes its worktree, its window, and the branch if oodi
created it. **Keep the branch** (`--keep-branch`) leaves the branch.

Cleanup is refused while it would lose something:

- uncommitted changes in the worktree, untracked files included;
- commits on the branch it would delete that no other branch, tag, or
  remote branch has (none if you keep the branch, or it isn't oodi's);
- commits on a detached HEAD in the worktree that no branch or tag has, even
  if you keep the branch;
- programs running in its window or in panes under its worktree. An agent
  that is idle or done doesn't count, nor does `oodi workspace rm` run
  from one of its panes;
- Git failing to check any of these.

Nothing is stopped or closed until these checks pass. The refusal lists
them, and **Clean up anyway** (`--force`) cleans up regardless, except for a
locked worktree, which Git refuses to remove. A workspace whose worktree was removed outside oodi is only
forgotten, and its branch kept.

A cleaned-up workspace stays in the list until **Delete**
(`oodi workspace delete [ID]`). A task's workspace is cleaned up with the
task, unless the task was canceled with **Keep the workspace**.

## Stale workspaces

A standalone workspace is **stale** once its branch has been merged and its
worktree clean for `[workspaces] stale-after-days` (3 by default). Merged
means its pull request was merged, or its commits are on its base branch; for
a detached checkout, that it has no new commits or they are on a remote
branch. Stale ones sort after the
others, and **Clean up stale** cleans them all up; any that would lose
something are listed for you to decide.

```toml
[workspaces]
stale-after-days = 3   # 0 turns marking off; 0.5 is 12 hours
interface = "chat"     # the first agent: "chat", "terminal", or "none"
```

`interface` unset, new workspaces run their agent as `[tasks] interface`
says.

## Agents in a workspace

Agents in a standalone workspace learn which workspace they're in from
oodi's context hook (see [Skills](index.md#skills)), and that no task or
pull request is expected of them. Unlike a task's agents, they may create
tasks and workspaces.

## Automation

`oodi workspace` takes these commands, each defaulting `ID` to the
workspace of the pane it runs in:

| Command                        | What it does                                         |
| ------------------------------ | ---------------------------------------------------- |
| `new [PROMPT]`                 | Creates one and prints its number                    |
| `list`                         | Prints every workspace as JSON                       |
| `show [ID]`                    | Prints one as JSON                                   |
| `open [ID]`                    | Opens its window again if it was closed              |
| `promote [ID]`                 | Makes it a task's and prints the task's number      |
| `rm [ID] [--force] [--keep-branch]` | Cleans it up                                    |
| `delete [ID]`                  | Removes a cleaned-up one from the list               |

The REST API has the same under `/api/workspaces` (see the
[API reference](/automation/api/)), where a refused cleanup answers 409
with its reasons, and `promote` takes a `task` as `POST /api/tasks` does,
without `repo`. MCP has `create_workspace`, `list_workspaces`,
`clean_up_workspace`, and `promote_workspace`.
