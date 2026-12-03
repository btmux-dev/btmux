---
title: "Coding agents"
sidebar:
  order: 1
  label: "Overview"
---

btmux tracks Claude Code, Codex, Gemini CLI, Antigravity CLI, and OpenCode in
your panes so you can see which agents need attention.

<btmux-demo name="agents" label="Demo: three agents in split panes, approving a permission request from the agent view, and jumping to a finished agent"></btmux-demo>

## Setup

Run this once to set up every agent btmux finds (Claude Code, Codex, Gemini
CLI, and Antigravity CLI):

```sh
btmux skill setup
```

It installs, for each agent:

- **Status hooks**, which report the agent's state to btmux for more reliable
  status, notifications, and completion messages than detection by process
  and screen alone.
- **A skill**, for Claude Code, Codex, and Antigravity CLI, that teaches the
  agent to use btmux: to open windows and panes, run commands there and read
  their output, ask you with [widgets](../automation/widgets.md), and
  coordinate other agents. It goes in `~/.claude/skills/btmux` for Claude
  Code (under `CLAUDE_CONFIG_DIR` if set), `~/.gemini/config/skills/btmux`
  for Antigravity CLI, and `~/.agents/skills/btmux` for Codex and other
  agents, and tells the agent to read the guide `btmux skill show` prints.
- **A context hook**, for the same agents, that tells the agent at the start
  of each session which btmux session, window, and pane it runs in.

The skill and the context hook get their text from the installed `btmux` when
the agent uses them, so upgrading btmux updates what agents are told. Hooks
are merged into the agent's settings, leaving your own hooks alone. Running
setup again is safe and updates what an older btmux installed.

| Command               | Does                                         |
| --------------------- | -------------------------------------------- |
| `btmux skill setup`   | Install or update everything above           |
| `btmux skill status`  | Show what is installed for each agent        |
| `btmux skill remove`  | Remove it, leaving your other hooks alone    |
| `btmux skill show`    | Print the guide                              |

`setup` and `remove` take `--agent claude`, `codex`, `gemini`, or `agy`
(repeatable), `--dry-run` to report what would change, and `--json`. With no
agent found, setup puts the skill alone in `~/.agents/skills`. A `btmux` skill
that btmux didn't install is left alone and reported as a conflict, and the
context hook isn't added; `--force` moves the skill to the trash and replaces
it.

Restart running agents to load new hooks. Codex also skips new and changed
hooks until you trust them: run `/hooks` in Codex and trust btmux's after
setup, and again after an upgrade changes them.

Antigravity CLI's hooks go in `~/.gemini/config/hooks.json`, as hooks named
`btmux` and `btmux-context` beside your own. A hook of yours with one of those
names is left alone and reported as a conflict, and turning btmux's off with
`"enabled": false` survives setup. Antigravity has no hook for permission
requests, so btmux sees those on the screen.

To paste the status hooks yourself instead, print them with
`btmux generate-claude-code-hooks`, `generate-codex-hooks`,
`generate-gemini-cli-hooks`, or `generate-antigravity-hooks`.

:::note
Codex runs hooks in a shared background daemon, which reports every turn to the
pane that started it. Run `codex --no-daemon` to report to the right pane.
:::

## Skills

The repository has two skills for agents running in btmux:

| Skill                                                                   | For                                                                              |
| ----------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| [`btmux`](../../../../../skills/btmux/SKILL.md)                         | Using btmux from the shell: panes, windows, other agents, tasks, the user               |
| [`btmux-orchestrate`](../../../../../skills/btmux-orchestrate/SKILL.md) | Having your agent run other agents on tasks, each with its own PR (experimental) |

`btmux skill setup` installs the `btmux` skill (see [Setup](#setup)), and
it follows upgrades. To install either skill as a copy instead, run:

```sh
npx skills add btmux-dev/btmux
```

It asks which skills to add and for which agents. A copy doesn't change when
btmux does; run the command again to update it.

### Orchestrating agents

:::caution
`btmux-orchestrate` is experimental: its steps and parameters may change.
:::

`btmux-orchestrate` makes your agent an orchestrator that hands each task to
other agents and keeps you posted. Each task gets a Git worktree and a window.
One agent writes the code and opens a pull request. A second agent reviews it
in a pane beside it and writes down its findings, which the first addresses
before reviewing its own pull request. Design decisions, trade-offs, and
findings the first agent disagrees with come to you; the orchestrator
doesn't decide them. Once the pull requests are ready, it offers to merge them
in an order it proposes, removing each worktree and window after its merge,
and merges only once you agree.

The skill runs only when you start it, so the agents it starts don't take it
up. Start it with the agents, models, and effort you want, then give it tasks:

```
/btmux-orchestrate implementer=codex reviewer=claude reviewer-effort=high
```

| Parameter            | Default  | Sets                                 |
| -------------------- | -------- | ------------------------------------ |
| `implementer`        | `claude` | The agent that writes the code       |
| `implementer-model`  | Default  | Its model                            |
| `implementer-effort` | Default  | Its reasoning effort                 |
| `reviewer`           | `agy`    | The agent that reviews pull requests |
| `reviewer-model`     | Default  | Its model                            |
| `reviewer-effort`    | Default  | Its reasoning effort                 |

It knows how to start Claude Code, Codex, and Antigravity CLI with a model and
effort. For other agents, it reads their `--help`.

## States

| State       | Meaning                                                       |
| ----------- | ------------------------------------------------------------- |
| **working** | A turn is running                                             |
| **waiting** | The turn ended, but background work will resume it            |
| **blocked** | Waiting for you: a permission request or a question           |
| **done**    | The turn finished and you haven't looked yet                  |
| **idle**    | Waiting for a prompt                                          |
| **unknown** | An agent is running, but btmux can't tell what it is doing    |

The state appears as a badge on the pane, and the status bar marks windows
with a working agent. `done` becomes `idle` once you view the pane. Work an
agent leaves running between turns, such as Claude Code's background shells,
is shown beside the state. An agent at its prompt with such work is
**waiting**, since it starts again by itself once the work ends: `waiting on
2 shells, 1 monitor`. `btmux wait` and `wait_for_agent` keep waiting through
it.

## Agent view

`<prefix> + a` lists every agent on the server, grouped by state with the most
urgent first: **blocked**, then **done**, **working**, **waiting**, and
**idle**. Within a
group, the agent that has waited longest comes first.

Each row shows the pane title, agent message, time in state, session, window,
and Git branch. Click a row to go to its pane. The eye button opens a live
tile with GitHub status and reported cost. Each client remembers its tiles.

To focus on one project, pick a session in the menu above the list, or press
`s` to step through the sessions and back to **All sessions**. The list,
tiles, **Show all**, and broadcasts then cover only that session's agents.
Each client remembers its choice, and a session that closes returns it to
all sessions. The menu counts each session's agents by state, such as
"(1 done, 2 working)". The [Usage](usage.md) tab always shows every session.

![The agent view with three agents: working, blocked, and done](../../../assets/screenshots/agent-view-dark.png)
![The agent view with three agents: working, blocked, and done](../../../assets/screenshots/agent-view-light.png)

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
| `Tab`                | Switch to the [Usage](usage.md) tab             |
| `Esc`                | Close                                           |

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

btmux notifies you when an agent gets blocked, fails, or finishes. A turn
that ends with background work running notifies only if the agent doesn't
start again by itself: while it is **waiting**, the notification is held (up
to 10 minutes), and the turn it resumes notifies instead. A
[task](tasks.md)'s agent doesn't notify on its own while it works on a step:
the task notifies when it needs you.

- **A dot** on the pane and its window, in every connected client. Viewing the
  pane clears it everywhere.
- **A toast**, unless you are already looking at that pane.
- **An OS notification** while the btmux window is hidden or unfocused. The
  first one offers to enable them, because browsers only grant the permission
  from a click. With several tabs or the desktop app connected, only the one
  you focused most recently notifies.

```toml
[notifications]
os = true
os-level = "attention"   # lowest level shown: info, success, attention, error
```

Your own scripts can notify too, with
[`btmux send-notification`](../automation/notifications.md).

## More

- [Track tokens, cost, and plan limits](usage.md)
- [Prompt agents from scripts](orchestrating.md)
- [Run agents in a sandbox](../features/sandbox.md)
- [Inspect or report agent state](detection.md)
