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

## In the Agents view

The [Agents view](index.md#agents-view)'s Tasks tab lists epics above the
other tasks, each folded to one row: where it stands, its tasks counted by
phase ("2 merged, 1 running, 1 draft"), and the estimated tokens of its
included docs. Unfold an epic to list its tasks under it; tasks without an
epic are grouped as before. Closed epics wait behind **Show closed epics**.

**New epic** in the tab's header, or the unbound `new-epic` action, asks for
a title, the goal, which becomes `index.md`, and an optional primary
repository. The New task form's **Epic** menu puts a task in any open epic.

Click an epic to open its page (`/agents/epics/3`):

- **Header**: its state, progress, and the included docs' tokens, in the
  warning color past `[epics] context-warn-tokens` and the critical color
  past twice it, since every agent of every task pays for them. **Start
  all**, **Cancel all**, **Close**, **Reopen**, and **Delete** act on the
  group. Close asks whether to cancel its unfinished tasks first; without,
  it's refused while any is unfinished.
- **Tasks**: the epic's tasks. **New task** opens the form with the epic
  chosen.
- **Docs**: the docs in the order prompts quote them, those included in full
  apart from those by reference, each with its tokens and an **Included**
  switch. **New doc** creates one and commits it, refused for a path Git
  ignores. **Compact** on a doc, or **Compact all** for the included ones,
  starts a [compaction](#compacting-docs). Click a doc to edit it in the
  [native editor](../features/native-editor.md) over the pane you were last
  in: btmux switches to the Panes view, and `<prefix> + a` brings you back.
  Several people and agents can edit a doc at once.
- **History**: the commits of the folder's current branch, newest first.
  Click one for its diff; **Revert** undoes it with a new commit, refused
  when later edits changed the same lines. New doc and Revert wait for you
  to finish or abort a Git operation you started in the folder, such as a
  merge. A compaction shows above the commits, to accept or discard.

The Timeline layout lists epics above the timeline. A task's details link
its epic and show the tokens its current step's prompt quoted when it
launched; a finished task shows its last step's.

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
fixed version and its history shows who changed what. The epic's page shows
that history, or run `git log` in the folder.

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

## Compacting docs

Docs grow as tasks finish and decisions pile up, and every agent pays for
every included token. Compacting has an agent rewrite them shorter, and you
review the result before anything changes.

**Compact** on a doc in the Docs tab compacts that doc; **Compact all**
compacts every included doc, including ones people wrote, since you review
each change. btmux commits pending edits, makes a Git worktree of the folder
on a branch `compact-N`, and runs the agent there as a chat, in a window of
the `epics` session (**Open in Panes** shows it). The agent keeps decisions
and their reasons, interfaces, open questions, and anything a later task
needs, and drops narration and what later decisions superseded. It replaces
`log.md`'s entries with one summary entry naming the tasks it covers.

Once its turn ends, btmux commits what it left, and the History tab shows
the diff with each doc's tokens before and after:

- **Accept** merges the diff shown into the folder as one commit, keeping
  edits made meanwhile, and task entries added to `log.md` meanwhile follow
  the summary. If the agent changed anything since the diff was shown,
  Accept refuses and shows the new diff. If someone changed the same lines
  of a doc, Accept lists the conflicting docs with those edits; choose
  **Keep current** (the edits, without that doc's compaction) or **Use
  compacted** (dropping the edits) for each, then accept again, or discard
  and compact again. Choices count only for the edits shown: if the doc
  changes again, Accept shows the conflicts again.
- **Discard** deletes it.

If the agent changed a file it wasn't asked to compact, the review lists it
and Accept is refused: ask the agent to undo it, or discard.

Either way btmux stops the agent and closes its window, then removes its
worktree and branch. If that fails (its window is the server's last, say),
the History tab shows why and btmux keeps trying. Nothing reaches a prompt
before you accept, and **Revert** on the accepted commit brings every
original back. Ask the agent for more in its
chat before accepting; the diff follows once it's done. One compaction runs
at a time per epic. If btmux restarts while the agent works, the agent
resumes its session; if it stops, the History tab shows what it did, with
why.

```sh
btmux epic compact E3 log.md   # or every included doc without a doc
btmux epic accept E3           # --head COMMIT to pin what you reviewed; --current DOC or --compacted DOC for conflicts
btmux epic discard E3
```

The agent is `[epics] compact-agent`, else `[chat] default-agent`, in
`[tasks] permissions`'s approval mode, as it runs unattended. Accept and
Discard are refused from task panes and from the compaction's own pane, so
only you apply what it did.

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
| `btmux epic compact`    | `compact_epic` | `POST /api/epics/<id>/action` | Starts a compaction                      |
| `btmux epic accept`, `discard` |         | `POST /api/epics/<id>/action` | Accepts or discards it                   |
|                         |                | `GET /api/epics/<id>/compaction` | Returns it with its diff              |
|                         |                | `GET /api/epics/<id>/history` | Lists the folder's commits               |
|                         |                | `GET /api/epics/<id>/history/<commit>` | Returns a commit's diff         |
| `btmux task list --epic E3` |          | `GET /api/tasks?epic=3`       | Lists one epic's tasks                   |

Actions over REST are `{"type": "close", "cancel_tasks": false}`, `reopen`,
`delete`, `start_all`, `cancel_all`, `include`, `reference`, `new_doc` with
a `doc`, `revert` with a `commit`, `compact` with an optional `doc`, `accept`
with the compaction's `number`, the `head` reviewed, and for conflicts
`resolutions` (`{"design.md": "current"}` or `"compacted"`) with `current`,
the compaction's `conflicts_at`, and `discard` with its `number`. `POST /api/tasks` and `create_task` take `epic`, and the task action `set_epic` takes `epic`
(`null` leaves), as do `update_draft` and `start`, which change it only if
the rest succeeds.

## Configuration

```toml
[epics]
context-warn-tokens = 40000   # included docs' estimated tokens past which btmux warns; 0 is off
compact-agent = "claude"      # the chat agent that compacts docs; unset, [chat] default-agent
```
