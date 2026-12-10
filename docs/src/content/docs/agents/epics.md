---
title: "Epics"
sidebar:
  order: 4
---

An epic groups [tasks](tasks.md) that work toward one outcome, such as a
feature split into several pull requests. Its tasks share a folder of
Markdown docs: the goal, the design, decisions made along the way, and a log
of what each finished task did. Every prompt btmux gives the tasks' agents
quotes those docs, so an agent starting the third task knows what the first
two decided without you repeating it.

## Creating an epic

```sh
epic=$(btmux epic create 'Search' --repo ~/src/app <<'EOF'
Add full-text search to the app: an index, an API, and a search page.
EOF
)
btmux task create 'Build the search index' --epic "$epic" --draft
btmux task create 'Add the search API' --epic "$epic" --after 12 --draft
btmux epic start-all "$epic"
```

`btmux epic create` prints the epic's number, such as `E3`. Commands take it
with or without its letter. The description, from stdin or a second
argument, becomes the folder's `index.md`.

A task joins an epic with `--epic` when it's created, or at any time with
`btmux task set-epic TASK E3` (`none` takes it out). Its next step's prompt
follows. A draft created in a task's pane, as an agent may do, joins that
task's epic. A closed epic takes no tasks.

## The docs folder

`btmux epic docs E3` prints the folder's path, in btmux's state directory
(`~/.local/state/btmux/epics/3`). It starts with:

| File       | Holds                                                         |
| ---------- | ------------------------------------------------------------- |
| `index.md` | The epic's title and description: its goal                    |
| `log.md`   | An entry for each finished task, which btmux adds             |

Add any other Markdown files, in subfolders too. You and the tasks' agents
edit them freely, and agents are told to record their decisions there.
Agents get access to the folder when they start: Claude Code, Codex, and
Antigravity, and Grok Build in a terminal, as an added directory. A Grok
Build chat can't be given one, so it reaches the folder as its
[approval mode](tasks.md#approval-mode) allows: in `ask`, it asks you
first. If a task joins or changes epics while an agent works on it, the
next step that would go to that agent starts a new one with access instead.

The folder is a Git repository. btmux commits edits after 10 seconds without
changes, and when a step starts, as `btmux`, so each step's agent sees a
fixed version and its history shows who changed what. Run `git log` in it to read that history.

When a task finishes (merged, done, or canceled), btmux appends an entry to
`log.md`: the task, its outcome, its pull request, and its implementer's
reports. That happens before any task in the epic that depends on it
starts its next step, so a dependent's agent reads it.

## What agents get

Each agent's first prompt quotes the epic after the task's description:

- the folder's path;
- every included doc in full, starting with `index.md`, then the docs it
  links to, depth first, then the rest by name;
- the docs listed by reference, by path and first line, for the agent to
  read when it needs them;
- the epic's other tasks, with their state and pull request.

A step quotes the docs as committed when it launched, also after btmux
restarts, so a step resumed later reads what it started with. A follow-up to
an agent (a fix, a review's findings) carries only what changed in the docs
since that agent's last prompt, as a diff, or the changed files' names when
the diff is long.

Docs are included in full by default. List a long doc by reference instead
to keep prompts short:

```sh
btmux epic reference E3 specs/api.md
btmux epic include E3 specs/api.md
btmux epic context E3   # the context a new agent gets now, and its size
```

btmux estimates each doc's tokens (about four bytes each). Past `[epics]
context-warn-tokens` for the included docs, `btmux epic context` and the
task's details warn, and the details turn red past twice it; 0 turns this
off. A prompt too long for a command line is written to the
folder's `.prompts/`, which Git ignores, and the agent is told to read it.

## Lifecycle

An epic is **open** while a task in it is unfinished (a draft, blocked,
running, or ready), **idle** once all its tasks are finished, and **closed**
once you close it.

| Shell                       | Does                                                              |
| --------------------------- | ----------------------------------------------------------------- |
| `btmux epic start-all E3`   | Starts every draft; dependencies still hold                       |
| `btmux epic cancel-all E3`  | Cancels every unfinished task, drafts too                         |
| `btmux epic close E3`       | Closes it, keeping its docs. Refused while a task is unfinished   |
| `btmux epic close E3 --cancel-tasks` | Cancels its unfinished tasks, then closes it             |
| `btmux epic reopen E3`      | Opens it again                                                    |
| `btmux epic delete E3`      | Moves its folder to the trash; its tasks stay and leave it. Refused while a task is unfinished |

Starting, canceling, and deleting are refused from the panes of an unfinished
task, as [creating tasks](tasks.md#tasks-cant-create-tasks) is.

## Automation

| Shell                   | MCP tool       | REST                          | Does                                     |
| ----------------------- | -------------- | ----------------------------- | ---------------------------------------- |
| `btmux epic create`     | `create_epic`  | `POST /api/epics`             | Creates an epic and its folder           |
| `btmux epic list`       | `list_epics`   | `GET /api/epics`              | Lists epics with progress and docs       |
| `btmux epic show`       | `show_epic`    | `GET /api/epics/<id>`         | Returns one with its tasks               |
| `btmux epic context`    | `epic_context` | `GET /api/epics/<id>/context` | Returns the context prompts quote        |
| `btmux epic close`, …   | `close_epic`   | `POST /api/epics/<id>/action` | Closes, reopens, deletes, starts, cancels |
| `btmux task list --epic E3` |          | `GET /api/tasks?epic=3`       | Lists one epic's tasks                   |

Actions over REST are `{"type": "close", "cancel_tasks": false}`, `reopen`,
`delete`, `start_all`, `cancel_all`, and `include` and `reference` with a
`doc`. `POST /api/tasks` and `create_task` take `epic`, and the task action
`set_epic` takes `epic` (`null` leaves).

## Configuration

```toml
[epics]
context-warn-tokens = 40000   # included docs' estimated tokens past which btmux warns; 0 is off
```
