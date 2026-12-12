---
title: "Coding agents"
sidebar:
  order: 1
  label: "Overview"
---

oodi tracks Claude Code, Codex, Gemini CLI, Antigravity CLI, Grok Build, and
OpenCode in your panes so you can see which agents need attention. It can
also run them for you:

- A [chat](chat.md) shows Claude Code, Codex, Antigravity CLI, or Grok Build
  as a conversation over its pane, with cards for the permissions and
  questions it asks you.
- A [task](tasks.md) hands a change to agents from start to finish: an
  optional plan, the implementation in a worktree of its own, review stages,
  and a pull request that oodi merges once checks pass, or you do.

<oodi-demo name="agents" label="Demo: three agents in split panes, approving a permission request from the Agents view, and jumping to a finished agent"></oodi-demo>

## Setup

Run this once to set up every agent oodi finds (Claude Code, Codex, Gemini
CLI, Antigravity CLI, and Grok Build):

```sh
oodi skill setup
```

It installs, for each agent:

- **Status hooks**, which report the agent's state to oodi for more reliable
  status, notifications, and completion messages than detection by process
  and screen alone.
- **A skill**, for Claude Code, Codex, Antigravity CLI, and Grok Build, that teaches the
  agent to use oodi: to open windows and panes, run commands there and read
  their output, ask you with [widgets](../automation/widgets.md), and
  coordinate other agents. It goes in `~/.claude/skills/oodi` for Claude
  Code (under `CLAUDE_CONFIG_DIR` if set), `~/.gemini/config/skills/oodi`
  for Antigravity CLI, and `~/.agents/skills/oodi` for Codex, Grok Build,
  and other agents, and tells the agent to read the guide `oodi skill show`
  prints.
- **A context hook**, for the same agents but Grok Build, that tells the agent
  at the start of each session which oodi session, window, and pane it runs
  in. Grok Build's session start hooks can't add to its context.

The skill and the context hook get their text from the installed `oodi` when
the agent uses them, so upgrading oodi updates what agents are told. Hooks
are merged into the agent's settings, leaving your own hooks alone. Running
setup again is safe and updates what an older oodi installed.

| Command               | Does                                         |
| --------------------- | -------------------------------------------- |
| `oodi skill setup`   | Install or update everything above           |
| `oodi skill status`  | Show what is installed for each agent        |
| `oodi skill remove`  | Remove it, leaving your other hooks alone    |
| `oodi skill show`    | Print the guide                              |

`setup` and `remove` take `--agent claude`, `codex`, `gemini`, `agy`, or `grok`
(repeatable), `--dry-run` to report what would change, and `--json`. With no
agent found, setup puts the skill alone in `~/.agents/skills`. Removing one
agent keeps a skill in `~/.agents/skills` while another agent set up for
oodi reads it. An `oodi` skill
that oodi didn't install is left alone and reported as a conflict, and the
context hook isn't added; `--force` moves the skill to the trash and replaces
it.

Restart running agents to load new hooks. Codex also skips new and changed
hooks until you trust them: run `/hooks` in Codex and trust oodi's after
setup, and again after an upgrade changes them.

Antigravity CLI's hooks go in `~/.gemini/config/hooks.json`, as hooks named
`oodi` and `oodi-context` beside your own. A hook of yours with one of those
names is left alone and reported as a conflict, and turning oodi's off with
`"enabled": false` survives setup. Antigravity has no hook for permission
requests, so oodi sees those on the screen.

Grok Build's hooks go in `~/.grok/hooks/oodi.json`. Grok Build also runs Claude Code's hooks, and runs a command named in
both only once, so its hooks are the same commands as Claude Code's. Grok
Build also reports its state itself, through the
[program status](detection.md) protocol.

To paste the status hooks yourself instead, print them with
`oodi generate-claude-code-hooks`, `generate-codex-hooks`,
`generate-gemini-cli-hooks`, `generate-antigravity-hooks`, or
`generate-grok-hooks`.

:::note
Codex runs hooks in a shared background daemon, which reports every turn to the
pane that started it. Run `codex --no-daemon` to report to the right pane.
:::

## Skills

The repository has a skill for agents running in oodi:
[`oodi`](../../../../../skills/oodi/SKILL.md), for using oodi from the
shell: panes, windows, other agents, tasks, and the user.

`oodi skill setup` installs it (see [Setup](#setup)), and it follows
upgrades. To install it as a copy instead, run:

```sh
npx skills add oodi-dev/oodi
```

It asks which agents to add it for. A copy doesn't change when oodi does; run
the command again to update it.

## States

| State       | Meaning                                                       |
| ----------- | ------------------------------------------------------------- |
| **working** | A turn is running                                             |
| **waiting** | The turn ended, but background work will resume it            |
| **blocked** | Waiting for you: a permission request or a question           |
| **done**    | The turn finished and you haven't looked yet                  |
| **idle**    | Waiting for a prompt                                          |
| **unknown** | An agent is running, but oodi can't tell what it is doing    |

The state appears as a badge on the pane, and the status bar marks windows
with a working agent. `done` becomes `idle` once you view the pane. Work an
agent leaves running between turns, such as Claude Code's background shells,
is shown beside the state. An agent at its prompt with such work is
**waiting**, since it starts again by itself once the work ends: `waiting on
2 shells, 1 monitor`. `oodi wait` and `wait_for_agent` keep waiting through
it.

## Agents view

oodi has two views, listed under **Views** at the top of the side nav:
**Panes**, your sessions' terminals, and **Agents**, which shows what your
agents and [tasks](tasks.md) are doing. A badge on **Agents** counts the
tasks and agents that need you. `<prefix> + a` switches between the two,
back to the same session and window. Terminals keep running while the
Agents view is shown.

Both views share the side nav's header, its **Views**, the server's stats,
and its footer buttons; the rest of the nav and the bottom of the screen
belong to the shown view. Panes lists your sessions and windows above the
status bar. Agents lists its pages instead and has no status bar: it takes
the whole height, but for a bar at its bottom listing the page's keys;
clicking or tapping one presses it. On a phone or narrow screen, the
**Menu** button at the top left of the Agents view opens the nav, and the
keys bar is one row you can scroll sideways.

Dots on **Agents**, under its icon on the collapsed nav and before the badge
when it's expanded, show your running tasks at a glance: one dot per started
task that hasn't finished. A dot takes the color of the stage its task is in,
as on the task timeline, and the dots read left to right in stage order, in
rows of four, up to 16:

| Color  | Stage                                              |
| ------ | -------------------------------------------------- |
| Purple | Planning                                           |
| Blue   | Implementation                                     |
| Orange | Reviews                                            |
| Teal   | Pull request: checks, fixes to them, and the merge |

A dot pulses while an agent works on its task's current step and holds
still while the task waits: on you or on its pull request. A task blocked on
another is a hollow ring in the color of the stage it starts with, after the
others. The item's tooltip and screen reader label count the tasks per stage
and the blocked ones.

The Agents view's pages are listed in the nav's **Agents** section, each with
a count of what it holds that's still open:

| Page                       | Shows                                                    | Count                       |
| -------------------------- | -------------------------------------------------------- | --------------------------- |
| **Needs you**              | The tasks waiting on you: the Tasks page, filtered       | Tasks needing you or ready to merge |
| [Epics](epics.md)          | Groups of tasks with shared docs                         | Open epics                  |
| [Tasks](tasks.md)          | Every task, with its steps and agents                    | Unfinished tasks            |
| [Workspaces](workspaces.md) | Worktrees oodi set up for tasks, planners, and you     | Active workspaces           |
| **Live panes**             | Every agent, with live tiles of the ones you pick        | Agents                      |
| [Usage](usage.md)          | Tokens, cost, and plan limits                            |                             |

### Creating tasks, epics, and workspaces

Tasks, epics, and workspaces are created in one **New** dialog, with
**Task**, **Epic**, and **Workspace** tabs above the form for each. What you
type in one form stays while you switch to another, until the dialog closes.
While something is being created, the dialog stays on its form and open.

The **+** beside the nav's **Agents** heading opens it on what the page
lists: a task on Tasks and Needs you, an epic on Epics, a task in the epic
on an open epic's page, a workspace on Workspaces, and a task anywhere else.
With the nav collapsed, the **+** is the last item instead, and the counts
are in each item's tooltip. The **New task**, **New epic**, and **New
workspace** buttons in the page headers, `<prefix> + T` (`new-task`), and
the unbound `new-epic` and `new-workspace` actions open it on their kind.
From Panes, the actions first show that kind's page.

The dialog works without the mouse, as do **Add review** and a draft's
dependency picker:

| Key                           | What it does                                                         |
| ----------------------------- | -------------------------------------------------------------------- |
| `Cmd+Enter` (`Ctrl+Enter`)    | Submit: create, start a draft, or add the stage. The footer shows it |
| `Tab`, `Shift+Tab`            | Next or previous field, button, or menu                              |
| `Left`, `Right`, then `Enter` | On the Task, Epic, and Workspace tabs: switch forms                  |
| `Down`, `Up`                  | On a menu: open it, then move                                        |
| `Enter`, `Space`              | On a menu: pick. In a menu with a search field, `Space` types        |
| `Esc`                         | Close a menu, else the dialog                                        |

Each form starts in its first field, a workspace's in the first one left
to fill. Typing on the **Wait for** menu searches the tasks it lists.

Below, **Recent** lists the last tasks and epics you opened in this
browser, with a dot for their state and their number, such as `#12` or
`E3`.

Each page has its own address, so back, forward, and reload work, and you
can bookmark one:

| Address              | Shows                                   |
| -------------------- | --------------------------------------- |
| `/agents/needs-you`  | The tasks that need you                 |
| `/agents/needs-you/<id>` | One of them                         |
| `/agents/epics`      | The epic list                           |
| `/agents/epics/<id>` | One epic                                |
| `/agents/tasks`      | The task list                           |
| `/agents/tasks/<id>` | One task                                |
| `/agents/workspaces`      | The workspace list                 |
| `/agents/workspaces/<id>` | One workspace                      |
| `/agents/live`       | Live panes                              |
| `/agents/usage`      | Usage and plan limits                   |
| `/agents`            | The page you showed last (Tasks at first) |

`start-view = "agents"` opens the Agents view when the address names no
session or view, such as when you open oodi at `/`.

The Live panes page lists every agent on the server, grouped by state with the most urgent first: **blocked**, then
**done**, **working**, **waiting**, and **idle**. Within a group, the agent
that has waited longest comes first.

Each row shows the pane title, agent message, time in state, session, window,
and Git branch. Click a row to go to its pane. The eye button opens a live
tile with GitHub status and reported cost. Each client remembers its tiles.

To focus on one project, pick a session in the menu above the list, or press
`s` to step through the sessions and back to **All sessions**. The list,
tiles, **Show all**, and broadcasts then cover only that session's agents.
Each client remembers its choice, and a session that closes returns it to
all sessions. The menu counts each session's agents by state, such as
"(1 done, 2 working)". The other pages always show every session.

![The Agents view with three agents: working, blocked, and done](../../../assets/screenshots/agent-view-dark.png)
![The Agents view with three agents: working, blocked, and done](../../../assets/screenshots/agent-view-light.png)

| Key                  | Action                                          |
| -------------------- | ----------------------------------------------- |
| `Up` `Down`, `j` `k` | Move through the list                           |
| `Left` `Right`, `h` `l` | Move between tiles                           |
| `1`-`9`              | Select an agent                                 |
| `Enter`              | Go to that pane                                 |
| `Space`              | Show or hide its tile                           |
| `o`                  | Show only this agent's tile, and back to all    |
| `s`                  | Show the next session's agents, then all again  |
| `r`                  | Reset the agent's state                         |
| `x`                  | End the agent's session (asks first)            |
| `b`                  | Send one prompt to several agents               |
| `Tab`                | Switch to the next page                         |

### Broadcasting a prompt

`b` opens a dialog for sending one prompt to several agents at once. Type
the prompt, tick the agents to send it to, and press `Enter` or **Send**
(`Shift+Enter` starts a new line). Every agent starts ticked.

- A **blocked** agent can't be ticked: it is waiting for you to answer a
  question or permission request, and typed text would answer it. Answer it
  in its pane first; sending a prompt never answers it for you.
- A busy agent gets the prompt while it works. Whether it reads it in the
  current turn or after depends on the agent.
- A ticked agent replaced by another in the same pane doesn't get the
  prompt, and the new agent isn't ticked.

Closing the dialog keeps the draft and its ticks for next time; sending
clears both. If some agents can't take the prompt, a toast says why, and
only those agents stay ticked, to try again. An agent whose reply was lost
or took over 15 seconds might have received it, so it is left unticked and
marked, to tick again only if it didn't.

## Notifications

oodi notifies you when an agent gets blocked, fails, or finishes. A turn
that ends with background work running notifies only if the agent doesn't
start again by itself: while it is **waiting**, the notification is held (up
to 10 minutes), and the turn it resumes notifies instead. A
[task](tasks.md)'s agent doesn't notify on its own while it works on a step:
the task notifies when it needs you. A task you merge yourself also notifies
when its pull request is ready to merge (once per commit), and every task
notifies when its pull request merged. Clicking a task's notification opens
the task.

- **A dot** on the pane and its window, in every connected client. Viewing the
  pane clears it everywhere.
- **A toast**, unless you are already looking at that pane. A pane has one
  toast at a time, and it goes away in every client once the pane is viewed
  in any of them or its agent is working again. With two or more toasts,
  **Dismiss all** above them, or `dismiss-notifications` in the command
  palette, clears them all.
- **An OS notification** while the oodi window is hidden or unfocused. The
  first one offers to enable them, because browsers only grant the permission
  from a click. With several tabs or the desktop app connected, only the one
  you focused most recently notifies.

```toml
[notifications]
os = true
os-level = "attention"   # lowest level shown: info, success, attention, error
```

Your own scripts can notify too, with
[`oodi send-notification`](../automation/notifications.md).

## More

- [Chat with an agent](chat.md)
- [Hand a change to agents as a task](tasks.md)
- [Track tokens, cost, and plan limits](usage.md)
- [Prompt agents from scripts](orchestrating.md)
- [Run agents in a sandbox](../features/sandbox.md)
- [Inspect or report agent state](detection.md)
