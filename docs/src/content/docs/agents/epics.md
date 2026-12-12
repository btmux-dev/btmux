---
title: "Epics"
sidebar:
  order: 4
---

An epic groups [tasks](tasks.md) that work toward one outcome, such as a
feature split into several pull requests. Its tasks share a folder of
Markdown docs: the goal, the design, decisions made along the way, and a log
of what each finished task did. Every prompt oodi gives the tasks' agents
quotes those docs, so an agent starting the third task knows what the first
two decided without you repeating it.

## Creating an epic

```sh
epic=$(oodi epic create 'Search' --repo ~/src/app <<'EOF'
Add full-text search to the app: an index, an API, and a search page.
EOF
)
oodi task create 'Build the search index' --epic "$epic" --draft
oodi task create 'Add the search API' --epic "$epic" --after 12 --draft
oodi epic start-all "$epic"
```

`oodi epic create` prints the epic's number, such as `E3`. Commands take it
with or without its letter. The description, from stdin or a second
argument, becomes the folder's `index.md`.

A task joins an epic with `--epic` when it's created, or at any time with
`oodi task set-epic TASK E3` (`none` takes it out). Its next step's prompt
follows. A draft created in a task's pane, as an agent may do, joins that
task's epic, and one created by an epic's [planner](#the-planner) joins its
epic. A closed epic takes no tasks.

## In the Agents view

The [Agents view](index.md#agents-view)'s Epics page (`/agents/epics`) lists
epics, one row each: where it stands, its tasks counted by phase ("2
merged, 1 running, 1 draft"), its planner, and the estimated tokens of its
included docs. A task with a pull request counts as ready only once it can
be merged (checks passed, no conflicts, not a draft) or is merging; until
then it counts as running. A task done without a pull request counts as
ready. The list has two sections, **Open** and **Closed**; click
**Closed** to collapse it, which the browser tab remembers. The filter
matches titles and numbers (`E3`), and shows matching closed epics even
when collapsed, as does a closed epic you open from a link. Up and Down (or `j` and `k`) move through the shown
epics. The page remembers the epic you last selected.

**New epic** in the page's header, the **+** beside the side nav's
**Agents** heading on the Epics page (on an epic's page, it opens a task in
that epic), or the unbound `new-epic` action opens the
[New dialog](index.md#creating-tasks-epics-and-workspaces) on its **Epic**
form, which asks for a title, the goal, which becomes `index.md`, and an optional primary repository. Once a repository is given, **Start a planner** starts the
epic's [planner](#the-planner) there, and **Planner may start tasks** lets
it start the tasks it creates. The **Task** form's **Epic** menu puts a
task in any open epic; it starts with the epic whose page you opened it
from.

The Tasks page lists tasks with an `E3` badge for their epic, which opens the
epic on the Epics page, and its filter matches `E3` too.

Select an epic to show its page (`/agents/epics/3`):

- **Header**: its state, progress, and the included docs' tokens, in the
  warning color past `[epics] context-warn-tokens` and the critical color
  past twice it, since every agent of every task pays for them. **Start
  all**, **Cancel all**, **Close**, **Reopen**, and **Delete** act on the
  group. Close asks whether to cancel its unfinished tasks first; without,
  it's refused while a started task is unfinished, and drafts stay drafts.
- **Planner**: where the planner works, with links to its workspace and
  pane, whether its agent is running, and whether it may start tasks.
  Without one, **Start planner** starts it in the epic's primary
  repository, asking for one if the epic has none. When its agent is gone,
  **Start new agent** starts another in its workspace. A refused start
  shows why. A closed epic starts none. While the planner runs, its chat or
  terminal shows under this section, to answer or steer it there, as a
  [task's agent](tasks.md#when-a-task-needs-you) does: beside the details,
  at the view's full height, when they are at least 50rem wide. While it
  has focus, keys go to the planner; `<prefix> + <prefix>` sends the prefix
  to it.
- **Tasks**: the epic's tasks, in the Tasks page's [groups](tasks.md)
  (Needs you, Drafts, Running, …, Finished), oldest first within each, the
  order a planner creates them in; click one to open it on the Tasks page.
  **New task** opens the form with the epic chosen.
- **Docs**: the docs in the order prompts quote them, those included in full
  apart from those by reference, each with its tokens and an **Included**
  switch. **New doc** creates one and commits it, refused for a path Git
  ignores. **Compact** on a doc, or **Compact all** for the included ones,
  starts a [compaction](#compacting-docs). Click a doc to edit it right
  there, in the [native editor](../features/native-editor.md). Quick open
  (`Cmd+P`, `Ctrl+P` elsewhere, or from the command palette) finds the
  epic's other docs. **Close**, `:q`
  in Vim mode, or `Esc` twice closes the editor; **Go to window** shows it
  over the epic's [docs window](#the-epics-session) in the Panes view.
  Several people and agents can edit a doc at once.
- **History**: the commits of the folder's current branch, newest first.
  Click one for its diff; **Revert** undoes it with a new commit, refused
  when later edits changed the same lines. New doc and Revert wait for you
  to finish or abort a Git operation you started in the folder, such as a
  merge. A compaction shows above the commits, to accept or discard.

A task's details link its epic and show the tokens its current step's
prompt quoted when it launched; a finished task shows its last step's.

## The docs folder

`oodi epic docs E3` prints the folder's path, in oodi's state directory
(`~/.local/state/oodi/epics/3`). It starts with:

| File       | Holds                                                         |
| ---------- | ------------------------------------------------------------- |
| `index.md` | The epic's title and description: its goal                    |
| `log.md`   | An entry for each finished task, which oodi adds              |

Add any other Markdown files, in subfolders too. You and the tasks' agents
edit them freely, and agents are told to record their decisions there.
Agents get access to the folder when they start: Claude Code, Codex, and
Antigravity, and Grok Build in a terminal, as an added directory. A Grok
Build chat can't be given one, so it reaches the folder as its
[approval mode](tasks.md#approval-mode) allows: in `ask`, it asks you
first. If a task joins or changes epics while an agent works on it, the
next step that would go to that agent starts a new one with access instead.

The folder is a Git repository. oodi commits edits after 10 seconds without
changes, and when a step starts, as `oodi`, so each step's agent sees a
fixed version and its history shows who changed what. The epic's page shows
that history, or run `git log` in the folder.

When a task finishes (merged, done, or canceled), oodi appends an entry to
`log.md`: the task, its outcome, its pull request, and its implementer's
reports. That happens before any task in the epic that depends on it
starts its next step, so a dependent's prompt can quote it.

## What agents get

Each agent's first prompt quotes the epic after the task's description:

- the folder's path;
- every included doc in full, starting with `index.md`, then the docs it
  links to, depth first, then the rest by name;
- the docs listed by reference, by path and first line, for the agent to
  read when it needs them (`log.md` by its number of entries, and whether
  it holds a compaction's summary, as its first line is just the oldest
  entry's heading);
- while `log.md` is listed by reference, the log entries of the tasks this
  task directly depends on in the epic, in full;
- the epic's other tasks, with their state and pull request. A task in
  progress names its current step ("implementing", "fixing failed
  checks"), a task whose pull request is out names what it waits on
  ("checks running", "resolving merge conflicts", "ready to merge"), and
  one that needs you says why ("implementing, needs you: waiting for an
  answer").

A step quotes the docs as committed when it launched, also after oodi
restarts, so a step resumed later reads what it started with. A follow-up to
an agent (a fix, a review's findings) carries only what changed in the docs
since that agent's last prompt, as a diff, or the changed files' names when
the diff is long. A `log.md` listed by reference that grew is listed again
with its new count, without its new entries.

Docs are included in full by default. New epics list `log.md` by reference,
though: it only grows, what merged is in the code, and decisions belong in
the design docs, so a task gets only its dependencies' entries, and the
[planner](#hearing-about-tasks) each entry as it's logged. Epics created
before oodi did this keep their setting. Include the log in full with its
**Included** switch or `oodi epic include E3 log.md`; it then holds those
entries, which aren't quoted twice, and follow-ups get its new entries as a
diff. List a long doc by reference to keep prompts short:

```sh
oodi epic reference E3 specs/api.md
oodi epic include E3 specs/api.md
oodi epic context E3   # the context a new agent gets now, and its size
```

oodi estimates each doc's tokens (about four bytes each). Past `[epics]
context-warn-tokens` for the included docs, `oodi epic context` and the
task's details warn, and the details turn red past twice it; 0 turns this
off. A prompt too long for a command line is written to the
folder's `.prompts/`, which Git ignores, and the agent is told to read it.

## Compacting docs

Docs grow as tasks finish and decisions pile up, and every agent pays for
every included token. Compacting has an agent rewrite them shorter, and you
review the result before anything changes.

**Compact** on a doc in the Docs tab compacts that doc; **Compact all**
compacts every included doc, including ones people wrote, since you review
each change. oodi commits pending edits, makes a Git worktree of the folder
on a branch `compact-N`, and runs the agent there as a chat, in a window of
the [epic's session](#the-epics-session) (**Open in Panes** shows it). The agent keeps decisions
and their reasons, interfaces, open questions, and anything a later task
needs, and drops narration and what later decisions superseded. It replaces
`log.md`'s entries with one summary entry naming the tasks it covers, so a
dependent of one of those tasks is told to read the summary instead of
getting its entry. **Compact all**
covers `log.md` only while it's included in full.

Once its turn ends, oodi commits what it left, and the History tab shows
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

Either way oodi stops the agent and closes its window, then removes its
worktree and branch. If that fails (its window is the server's last, say),
the History tab shows why and oodi keeps trying. Nothing reaches a prompt
before you accept, and **Revert** on the accepted commit brings every
original back. Ask the agent for more in its
chat before accepting; the diff follows once it's done. One compaction runs
at a time per epic. If oodi restarts while the agent works, the agent
resumes its session; if it stops, the History tab shows what it did, with
why.

```sh
oodi epic compact E3 log.md   # or every included doc without a doc
oodi epic accept E3           # --head COMMIT to pin what you reviewed; --current DOC or --compacted DOC for conflicts
oodi epic discard E3
```

The agent is `[epics] compact-agent`, else `[chat] default-agent`, in
`[tasks] permissions`'s approval mode, as it runs unattended. Accept and
Discard are refused from task and planner panes and from the compaction's
own pane, so only you apply what it did; agents may start one.

## The epic's session

Each epic gets a session of its own, **Epic #3** for E3, where its
compactions open their windows. Its **docs** window, in the epic's folder,
holds the editor its page shows, so the files you open there show over that
window too, and the other browser tabs see the same ones. It is a system
session: oodi creates it
when something needs it and kills it, with every window in it, when you
delete the epic. The session switcher and the side nav list system sessions
in a group after yours, with a **system** token, and `<prefix> + (` / `)`
skip them; open one from the switcher or with **Open in Panes**.

Use it like any session: add, split, close, and rearrange windows and panes,
or kill it, and oodi makes it again next time; the same goes for the docs
window, which oodi knows by a tag rather than its name, so you may rename it.
Close its docs pane and keep a split, and oodi adds a new docs pane beside
the split; the editor always works in the epic's folder, wherever the docs
pane's shell goes.
Only renaming the session is refused,
since oodi finds the session by its owner and names it. If a session of
yours already has its name, oodi picks another, such as `Epic #3-2`, and
leaves yours alone.

## The planner

Splitting the goal into tasks can be an agent's job too. An epic's planner
is an agent in a [workspace](workspaces.md) of the epic's repository that
writes the design into the docs, creates the tasks, and keeps both current
as tasks finish. You talk to it like any agent, in its pane.

```sh
oodi epic create 'Search' --repo ~/src/app --planner <<'EOF'
Add full-text search to the app: an index, an API, and a search page.
EOF
oodi epic planner E3 start            # for an epic created without one
oodi epic create 'Search' --from-workspace W12
```

In the Agents view, the New epic form's **Start a planner** and the epic
page's **Start planner** do the same as `--planner` and `oodi epic planner
E3 start`.

`--planner` sets up a workspace in the epic's repository, owned by the epic,
and starts the planner there with the epic's context and its job as its
prompt. Its branch is named after the epic, `epic-3-planner` for E3 (`-2`
and so on if that exists), so its worktree is `<repo>-epic-3-planner` by
default; cleaning the workspace up deletes it. It runs as a chat or in a
terminal, and as which agent, as `[epics] interface` and `agent` say (see
[Configuration](#configuration)).

`--from-workspace` makes a [standalone workspace](workspaces.md) the
planner's instead, and its repository the epic's; it keeps its branch. Its
agent keeps its conversation, so the research or design you did there
carries over, and gets the planner's job once it's idle. If no agent oodi can prompt runs there, a
new planner starts: in the workspace's shell if it's idle with nothing typed
there, else in a new pane beside it, so nothing running or typed gets run.

### What a planner may do

A planner works only in its own epic, and leaves anything that can lose work
to you:

| A planner may                                  | It can't                                     |
| ---------------------------------------------- | -------------------------------------------- |
| Create drafts in its epic                      | Create tasks in another epic, or outside one |
| Edit its epic's drafts and their dependencies  | Cancel, delete, or move tasks                |
| Turn its epic's blocked tasks back into drafts | Change another epic, or start a planner      |
| Include and reference docs, and close its epic | Cancel the epic's tasks, force its close, or delete it |
| Start tasks, only with `--planner-starts`      | Promote a workspace to a task                |
| Start [compacting](#compacting-docs) its docs  | Accept or discard a compaction               |

Without `--planner-starts`, its tasks wait as drafts for you to review and
start (`oodi epic start-all E3`). oodi enforces this for the planner's
panes, as it keeps [tasks' agents](tasks.md#tasks-cant-create-tasks) from
creating tasks, checking again as each change is made, so a task you move
out of the epic or start meanwhile is out of its reach. A task's agents
create drafts only, in their task's epic, and change no tasks.

### Hearing about tasks

When a task in the epic finishes, oodi sends the planner its `log.md`
entry, as committed, and the epic's tasks, asking it to update the docs and
the plan. It waits until the planner is idle and nobody has typed in its
pane for 10 seconds, and checks again just before sending, so a draft you're
writing or a prompt you just sent is never joined by it, and sends tasks
that finished meanwhile together. `[epics] notify-planner = false` turns this off.

### Its workspace

The Workspaces page lists planners' workspaces in a group of their own, with
the epic's number. Closing the epic cleans the workspace up, after the same
checks as `oodi workspace rm`: uncommitted changes, unpushed commits, or
programs running there (but the planner) refuse the close, and `oodi epic
close E3 --force` cleans up anyway. A refused close changes nothing, not
even with `--cancel-tasks`. If removing the workspace fails after the epic
closed, close it again to retry; until then the planner keeps its limits. A
reopened epic can start a new planner.
Its workspace can't be cleaned up on its own while the epic is open, nor
promoted to a task, nor retried once the epic closed.

## Lifecycle

An epic is **open** while a task in it is unfinished (a draft, blocked,
running, or ready), **idle** once all its tasks are finished, and **closed**
once you close it.

An epic can close with drafts left: work you parked for later doesn't have
to be canceled. They stay drafts in the closed epic, and you can still edit
them, but starting one is refused until you reopen the epic. Deleting an
epic is still refused while it has drafts, since its tasks would leave it.

| Shell                       | Does                                                              |
| --------------------------- | ----------------------------------------------------------------- |
| `oodi epic start-all E3`   | Starts every draft; dependencies still hold                       |
| `oodi epic cancel-all E3`  | Cancels every unfinished task, drafts too                         |
| `oodi epic close E3`       | Closes it, keeping its docs and drafts. Refused while a started task is unfinished |
| `oodi epic close E3 --cancel-tasks` | Cancels its unfinished tasks, drafts too, then closes it |
| `oodi epic close E3 --force` | Closes it, cleaning up its planner's workspace even if that would lose work |
| `oodi epic reopen E3`      | Opens it again, so its drafts can start                           |
| `oodi epic delete E3`      | Moves its folder to the trash and kills [its session](#the-epics-session); its tasks stay and leave it. Refused while a task, even a draft, is unfinished |

Starting, canceling, closing, and deleting are refused from the panes of an
unfinished task, as [creating tasks](tasks.md#tasks-cant-create-tasks) is.
Planners may close only their own epic ([above](#what-a-planner-may-do)).

## Automation

| Shell                   | MCP tool       | REST                          | Does                                     |
| ----------------------- | -------------- | ----------------------------- | ---------------------------------------- |
| `oodi epic create`     | `create_epic`  | `POST /api/epics`             | Creates an epic and its folder           |
| `oodi epic list`       | `list_epics`   | `GET /api/epics`              | Lists epics with progress and docs       |
| `oodi epic show`       | `show_epic`    | `GET /api/epics/<id>`         | Returns one with its tasks               |
| `oodi epic context`    | `epic_context` | `GET /api/epics/<id>/context` | Returns the context prompts quote        |
| `oodi epic close`, …   | `close_epic`   | `POST /api/epics/<id>/action` | Closes, reopens, deletes, starts, cancels |
| `oodi epic compact`    | `compact_epic` | `POST /api/epics/<id>/action` | Starts a compaction                      |
| `oodi epic accept`, `discard` |         | `POST /api/epics/<id>/action` | Accepts or discards it                   |
|                         |                | `GET /api/epics/<id>/compaction` | Returns it with its diff              |
|                         |                | `GET /api/epics/<id>/history` | Lists the folder's commits               |
|                         |                | `GET /api/epics/<id>/history/<commit>` | Returns a commit's diff         |
| `oodi epic planner E3 start` | `start_epic_planner` | `POST /api/epics/<id>/action` | Starts its planner           |
| `oodi task list --epic E3` |          | `GET /api/tasks?epic=3`       | Lists one epic's tasks                   |

Actions over REST are `{"type": "close", "cancel_tasks": false, "force":
false}`, `reopen`, `delete`, `start_all`, `cancel_all`, `include`,
`reference`, and `new_doc` with a `doc`, `revert` with a `commit`,
`start_planner` with an optional `repo` and `planner_starts`, `compact` with
an optional `doc`, `accept` with the compaction's `number`, the `head`
reviewed, and for conflicts `resolutions` (`{"design.md": "current"}` or
`"compacted"`) with `current`, the compaction's `conflicts_at`, and
`discard` with its `number`. `POST /api/epics` and `create_epic` take
`planner`, `planner_starts`, and `from_workspace`; if the epic is created
but its planner doesn't start, the error's `X-Oodi-Epic` header gives the
epic's number. Epics, as tabs and `GET /api/epics` get them, carry
`planner_pane`, the pane their planner's agent runs in while it runs.
`POST /api/tasks` and `create_task` take `epic`, and the task action
`set_epic` takes `epic` (`null` leaves), as do `update_draft` and `start`,
which change it only if the rest succeeds.

## Configuration

```toml
[epics]
context-warn-tokens = 40000   # included docs' estimated tokens past which oodi warns; 0 is off
interface = "chat"            # the planner: "chat" or "terminal"; unset, as [tasks] interface says
agent = "claude"              # the planner's agent; unset, [chat] default-agent
notify-planner = true         # tell the planner when one of its epic's tasks finishes
compact-agent = "claude"      # the chat agent that compacts docs; unset, [chat] default-agent
```
