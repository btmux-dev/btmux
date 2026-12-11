---
title: "Tasks"
sidebar:
  order: 3
---

A task hands a change to agents from start to finish. A planner can plan it
first, an implementer agent writes it in a worktree of its own, review stages
check it one after another, and it ends in a pull request that oodi merges,
or you do. The **Tasks** page
in the [Agents view](index.md#agents-view) (`<prefix> + a`) shows where each task stands,
and puts the ones waiting for you at the top. **Needs you**, above it in the
side nav, lists only those, and the ones ready for you to merge.

<oodi-demo name="tasks" label="Demo: creating a task with a planner, an implementer, and a review stage, answering the implementer's question in its pane, and the pull request merging once its checks pass"></oodi-demo>

The list groups tasks by what they wait for:

| Group             | Tasks                                                                            |
| ----------------- | -------------------------------------------------------------------------------- |
| Needs you         | Waiting for [your answer or decision](#when-a-task-needs-you)                    |
| Drafts            | [Saved, not started](#drafts)                                                    |
| Blocked           | Started, waiting for [tasks they depend on](#dependencies) to be merged          |
| Running           | Setting up or working on a step                                                  |
| Running checks    | Waiting for the pull request's checks                                            |
| Merging           | Ready to merge automatically, awaiting the forge, or cleaning up after the merge |
| Ready to merge    | Checks passed or none ran, and the pull request waits for you to merge it         |
| Ready to clean up | Done without a pull request and waiting for you to clean up                       |
| Finished          | Merged and cleaned up, or canceled                                               |

A task in an [epic](epics.md) shows a badge with the epic's number, such as
`E3`, which opens the epic on the Epics page. The filter in the page's
header matches titles, task numbers (`#12`), epics (`E3`), repositories, and
branches.

`Up` and `Down`, or `j` and `k`, select the next or previous task in the
list; each task has its own address, `/agents/tasks/<id>`, which
notifications about it open. `Tab` switches to the next page, and
`<prefix> + a` goes back to your panes.

oodi runs tasks itself, so they keep going while no browser is open, and
after `oodi upgrade`, which keeps agents running. A restart stops them: each
step that was underway starts again with a new agent, told to check the
worktree for the earlier agent's work.

## Creating a task

Choose **New task** or the **+** beside the nav's **Agents** heading, or
press `<prefix> + T` from anywhere, to open the
[New dialog](index.md#creating-tasks-epics-and-workspaces) on its **Task**
form, and fill in what to do, then the agents for each stage.
The form shows the stages in order, each in its own color, which the task's
steps use too:

| Field         | What it is                                                                                    |
| ------------- | --------------------------------------------------------------------------------------------- |
| Title         | A short name, used in notifications                                                           |
| Description   | Optional. What should be accomplished; agents read it as written, or else only the title      |
| Repository    | A directory in a Git repository, or a URL to clone; the menu lists repositories open in panes |
| Base branch   | Where the work starts and the pull request goes; by default the remote's default branch       |
| Agents run as | [Chats](#agents-as-chats), or terminals; by default `interface`                               |
| Approval mode | When every agent of the task asks before acting; by default `permissions`. See [Approval mode](#approval-mode) |
| Plan          | Optional. A planner, and optionally a plan reviewer and who revises the plan                  |
| Implementer   | Claude Code, Codex, Antigravity CLI, or Grok Build, with a model and effort, or their defaults; or the planner |
| Review stages | Up to 8 reviews, each by an agent or the implementer itself, and who fixes what it finds      |
| Questions     | Whether the planner, the implementer, and the reviewers ask you or decide themselves          |
| Merging       | By you, or automatically once checks pass                                                     |

The model menu lists the models the agent's CLI offers, and the effort menu
the efforts the chosen model takes. A repository given as a URL is cloned
into `clone-dir` (`~/src` by default), or reused if it is already there.
Tasks are numbered 1, 2, 3, and so on.

To start from saved settings, pick a [profile](#profiles). To look it over
before it starts, choose **Save as draft**. You can also create one from a
shell or an agent; see [Automation](#automation).

## Drafts

A draft is a task that is saved and listed but doesn't run until you start
it, and you can change it until then. It's for work you want to look over
first: ask an agent to "create a draft task for this", then read it, amend
it, and start it.

Drafts are listed under **Drafts** with a **Draft** badge. Choose one to
see its details, with these buttons:

| Button     | Does                                                 |
| ---------- | ---------------------------------------------------- |
| Start      | Starts the task, which keeps its number              |
| Edit draft | Opens the draft in the new task form                 |
| Delete     | Removes the draft                                    |

The form has these buttons:

| Button     | Does                                                       |
| ---------- | ---------------------------------------------------------- |
| Start      | Saves the form and starts the task, which keeps its number |
| Save draft | Saves the form, still as a draft                           |
| Delete     | Removes the draft                                          |

A draft runs nothing: it has no worktree, branch, window, or pull request
until it starts. It is checked when saved, as a new task is, and again when
it starts. A draft made from a [profile](#profiles) keeps the profile's
name and takes the profile's settings when it starts, so changes to the
profile meanwhile apply. In the form, the profile stays linked while you
leave its settings as they are. Once you change them, the draft keeps yours.
If the profile is deleted, choose another profile or **Use current settings**
to keep the settings from when the draft was last saved.

## Dependencies

A task can wait for other tasks, so it starts only once their changes are
merged: for a change that builds on another, or work that would conflict
with it. In the new task form, or a draft's, pick tasks under **Wait for**.
A task can wait for drafts and for tasks in other repositories: a
dependency only orders tasks.

Started, a task with dependencies that aren't merged yet goes to
**Blocked** rather than setting up. Its worktree and branch are made when it
unblocks, from the base branch as it is then, so they include the merged
work. A dependency counts once its pull request is merged; a task that ends
without a merge (canceled, or cleaned up before merging) counts as
canceled. Each row in **Wait for** says what that does:

| If canceled     | Then this task                                                             |
| --------------- | -------------------------------------------------------------------------- |
| Cancel this too | Is canceled as well, saying why; the default. Its own dependents follow suit |
| Start anyway    | Counts the dependency as met                                               |

A draft isn't canceled this way: it shows the canceled dependency and can't
start until you remove it or switch it to **Start anyway**. Deleting a draft
that others wait for counts as canceling it, and the confirmation lists the
tasks it affects.

The list shows what each task waits for ("Blocked by #3, #5", noting ones
that haven't started) and the tasks it blocks. A task's details list its
dependencies as rows, with how many it still waits for: each names the
task, linked, its status (Running, Ready to merge, Merged, Canceled, …),
and its rule. A blocked task's details let you change them; removing the
last one that isn't merged starts it. **Back to draft** makes it a draft again, and **Cancel task** cancels it.
oodi refuses a dependency on the task itself, one that would form a cycle
("#3 → #5 → #3"), and a new **Cancel this too** dependency on a task that was
already canceled.

**Duplicate**, on a finished task, saves a new draft with its title,
description, and settings as it ran, including review stages added along
the way. It waits for the same tasks, except those whose cancellation would
cancel it.

## Profiles

A profile saves a task's settings under a name, so new tasks can start from
them: the plan, implementer, review stages, questions, and merging, and
optionally the repository and base branch. In the new task form, pick one
under **Profile** to fill in its settings, then change anything you like. A
saved repository uses the saved base branch or the remote's default.
**Save as profile** saves the form's settings, and
saving under an existing name replaces that profile. The trash button beside
**Profile** deletes the one picked. Tasks created from a profile keep their
settings when it changes or is deleted.

Scripts and agents use profiles by name:

```sh
oodi task profile save thorough --plan claude --review codex,fixer=implementer --review self
oodi task create 'Fix the login timeout' --profile thorough
oodi task profile list
oodi task profile delete thorough
```

`profile save` takes the same settings flags as `create`. Give `--repo`
and `--base` to include them in the profile. With `create --profile`, you
can supply a title, description, repository, and base branch. Use
`--base ''` to choose the remote's default branch. If the task and profile
both omit the repository, the CLI uses the current directory. Over MCP and
REST, `create_task` and `POST /api/tasks` take `profile` the same way, with
an optional `fallback_repo` for tasks whose profile has no repository.
Profiles are kept in `task-profiles.json` beside the state file.

## Changing review stages

A task's review stages can change while the task is unfinished. Choose **Add
review** in its details to add a stage after the others, with the same fields
as in the new task form. A pending stage shows a remove button in the task's
steps.

A task ready to merge goes back to review. oodi turns off auto-merge it
enabled or takes the pull request out of the merge queue it added it to. If
oodi marked the pull request ready, it converts it to a draft until the
added reviews finish. A stage added while the implementer fixes checks or
resolves conflicts runs once that's done.

## Changing how it merges

A started task can switch between merging by you and merging automatically
until it is merged, finished, or canceled: choose in the **Merging** row of
its details, or run `oodi task set-merge ID auto|manual`. Switched to
automatic, a task whose checks passed merges at the next poll. Switched to
manual after oodi asked the forge to merge, oodi turns off the auto-merge
it enabled or takes the pull request out of the merge queue, and other merge
actions wait until it has. If the forge can't be reached, or the pull request
has already merged, the task keeps its mode and you get the error. To change
a draft's mode, edit the draft.

## How a task runs

1. **Setup.** oodi finds or creates a session named after the repository
   (never a sandboxed one), then a worktree on branch `task-<number>` from the base branch, with a
   window of its own: the task's [workspace](workspaces.md). A task
   [made from a workspace](workspaces.md#making-it-a-task) skips this and
   works there, its first step going to the workspace's idle agent.
2. **Plan**, if you turned on **Plan first**. The planner starts in a pane
   beside the window's shell, explores the code without changing files, and
   reports its plan, which the task's steps show. With **Review the plan**, a
   plan reviewer starts under it and checks the plan:
   - **Reviewer revises**: the reviewer reports the whole plan, revised.
   - **Planner revises**: the reviewer reports findings, and oodi sends them
     to the planner, which revises its plan. A review that finds nothing goes
     straight on.

   Planning commits nothing. The plan reviewer's pane closes when its review
   ends, and the planner's when the implementation starts, unless it
   implements.
3. **Implement.** The implementer starts in a pane beside the window's shell.
   It's told the task number and renames the branch to a descriptive name
   starting with it, such as `12-fix-login-timeout`; the window takes that
   name. It commits its work, and oodi pushes the branch and opens a draft
   pull request, so CI runs during the reviews. The implementer's summary
   becomes the pull request's description. After planning, the implementer
   gets the plan to follow. Choose **Planner** as the implementer to have the
   planner implement its plan in its own session, with the model and effort
   it already runs.
4. **Review stages**, one at a time. Each reviewer starts in a pane under the
   implementer and reviews everything since the base. Per stage, choose who
   fixes what it finds:
   - **Reviewer fixes**: the reviewer fixes and commits its findings itself.
   - **Implementer fixes**: the reviewer only reports its findings, and oodi
     sends them to the implementer, which fixes the ones it agrees with. If
     the implementer has stopped, a new one takes over; if it can't take a
     prompt, such as while it shows a dialog or may hold a draft you haven't
     sent, oodi waits and asks you.

   Choose **Implementer** as the reviewer to have the implementer review its
   own work: oodi asks for it in the implementer's session, with the model
   and effort it already runs, and it fixes what it finds.

   A reviewer's pane closes when its stage ends. oodi commits anything an
   agent left uncommitted and pushes after every step. The implementer names
   the branch; if an agent switches to another, or renames it once the pull
   request is open, oodi commits and pushes nothing and asks you.
5. **Checks.** After the last stage, the pull request is marked ready for
   review, and oodi waits for its checks to pass on the commit it pushed,
   and a minute more in case others start (with no checks at all, 5 minutes
   after the push). The task's steps show how many have finished and which
   failed.
6. **Merge.** Automatic merging starts once checks pass; otherwise the task
   is ready for you to choose **Merge**, and notifies you (again after a
   new commit, such as a fix, is ready). Either asks the forge to merge that
   commit, and the task shows **Merging** until it has: a branch with a merge
   queue only queues it, and GitLab merges once a running pipeline passes. If
   the queue drops it, the task asks you. A pull request merged on the forge
   counts too. Once merged, the task sends a notification, however it was
   merged.
7. **Fix checks**, if any fail once all have finished. The implementer is
   told which checks failed, reads their logs with the forge's CLI, fixes and commits,
   and oodi pushes, so the checks run again. This repeats up to `fix-checks` times (3 by
   default). A failure the change didn't cause, such as a flaky test, gets
   no fix: the implementer says so, and the task waits for you.
8. **Resolve conflicts**, if the pull request conflicts with its base, such
   as after the base moved on. This comes before checks, which may not run
   on a conflicting pull request, and also when the forge refuses a merge for
   it. The implementer merges the base into its branch, resolves the
   conflicts, and commits; oodi pushes. Rebasing would need a force push,
   so it doesn't. After 3 rounds in a row, or one that changed nothing, the
   task waits for you.
9. **Clean up.** After the merge, oodi removes the worktree, its window, and
   the branch, local and remote. It also closes the session if the task
   created it and nothing else runs there. If you changed files in the
   worktree, it waits for you: **Retry** once they're committed or gone, or
   **Clean up** to discard them. The same goes for commits the merge didn't
   include, whose branch **Clean up** keeps.

Pull requests need an `origin` on GitHub, GitLab, or Gitea and the forge's
CLI, logged in (see [Pull request status](../features/files-and-git.md#pull-request-status)):
`gh`, `glab` (which opens merge requests), or `gt`. Without one, a task stops
after its last step with its work on the branch, and **Clean up** removes the
worktree and window but keeps the branch. oodi names the repository from
`origin`'s URL in every command, so a CLI's default repository and variables
like `GH_REPO` don't change which pull request a task acts on.

## Questions

Three settings say what agents do when something is unclear:

| Setting                 | Choices                                                                     |
| ----------------------- | --------------------------------------------------------------------------- |
| Planner's questions     | **Ask me** (default), or **Decide itself**, for planning and its revision   |
| Implementer's questions | **Ask me** (default), or **Decide itself**                                  |
| Reviewers' questions    | **Ask me**, or **Don't ask me** (default), for the plan review and all review stages |

An implementer that decides itself lists its decisions in its summaries. The
implementation's becomes the pull request's description; those of its fixes
and reviews of its own work, which the setting also covers, are in the task's
steps. Reviewers told not to ask put questions in their
findings when the implementer (or, for the plan, the planner) fixes them, for
it to settle, and otherwise decide themselves and say so in their report. Reviewers also get the
implementer's summary.

An agent told not to ask that stops without reporting is reminded once to
decide and report. If it stops again, the task waits for you. An agent that
stops on an error, such as a rate limit, isn't reminded, as it would likely
fail again. Claude Code, Antigravity CLI, and Grok Build report such errors; Codex's hooks
don't, so a Codex error looks like any other stop. The task also waits,
without a reminder, if anyone typed in the agent's pane during the step, since
the reminder would submit an unsent draft, or if oodi restarted or was
upgraded during it. Permission prompts and other dialogs always come to you.

## Approval mode

A task's approval mode decides when its agents ask you before acting. It
applies to every agent of the task, in terminals or chats:

| Mode         | The agents ask before                              |
| ------------ | -------------------------------------------------- |
| Ask          | Edits and commands                                 |
| Accept edits | Commands                                           |
| Auto         | As the agent's own auto mode decides. The default  |
| Bypass       | Nothing                                            |

With **Ask**, every request is a [notice](#when-a-task-needs-you) that holds
up the step until you answer, so a task needs you often. **Bypass** never
asks: tasks don't run in [sandboxed sessions](../features/sandbox.md), so its
agents run directly on this machine, with your access to every file and
command. Use it only where that is acceptable.

Set it with the **Approval mode** menu, `--permissions`, or
`permissions` in `[tasks]` for tasks that don't choose. The task's details
show it. Each CLI gets its own flags for the mode:

| Mode         | Claude Code                            | Codex                                         | Antigravity CLI                  |
| ------------ | -------------------------------------- | --------------------------------------------- | -------------------------------- |
| Ask          | `--permission-mode default`            | `-a on-request -s read-only`                  | `"agentMode": ""` in `--settings` |
| Accept edits | `--permission-mode acceptEdits`        | `-a on-request -s workspace-write`            | `--mode accept-edits`            |
| Auto         | `--permission-mode auto`               | `--approve-for-me`                            | `--mode auto`                    |
| Bypass       | `--permission-mode bypassPermissions`  | `--dangerously-bypass-approvals-and-sandbox`  | `--dangerously-skip-permissions` |

Grok Build takes Claude Code's `--permission-mode` values.

Codex's terminal interface no longer takes `untrusted` approvals, so its Ask
is its read-only sandbox, which asks before edits and before commands that
need more. Antigravity CLI starts in Auto where it can, and no `--mode`
selects its default mode, so Ask sets `agentMode` in the session's
`--settings`. Your own `--settings` in `agy-args` gets it too when it is a
JSON object; a settings file can't, so an Ask task with one fails to start.
Chats use the same modes as [chat permissions](chat.md#permissions).

Approval flags in the agent arguments, such as `--approve-for-me` or
`--dangerously-skip-permissions`, would clash with the mode's, so they are a
configuration error that points to `permissions`.

## Agents as chats

By default, each agent runs as a [chat](chat.md) over its pane instead of
in its terminal interface. Set **Agents run as** to **Terminals**
(`--interface tui`, or `interface = "tui"` for every new task) to run the
agents' own terminal interfaces instead. The task runs as it would
otherwise: follow-ups, such as a fix or the implementer's own review, are
sent to the chat as messages, and a permission request or question in the
chat makes the task wait for you, as does a turn that fails or an agent that
ends. Answer in the chat, which the task's details show; **Open in Panes**
shows it over its pane.

Chat agents take the task's [approval mode](#approval-mode), as chat
permissions (see [chat permissions](chat.md#permissions)), and `[chat]`'s
`*-args` rather than the agent arguments in `[tasks]`. A step interrupted by a restart continues
its chat's session; **Restart step** starts a new chat. **Continue in the TUI**
is off for a task's agents until the task ends, as oodi prompts them as chats.

## Reporting

Each agent ends its step by running `oodi task report`, which is how oodi
knows the step is done; agents are told how in their prompt. Only a step's
first report counts, and none once you mark the step done.

## Steps

A task's details list its steps, grouped by stage, in the stage's color, with
those still to come dimmed. Each step shows its agent, effort, and the models
named by its requests in [telemetry](usage.md), the most used first. Without that information,
it shows the requested model or says **model unknown**.

Steps and rounds of checks show their elapsed time and count up while they
run. When oodi requests a merge, the timer runs from when the forge accepts
the request until oodi sees that it merged. A step's report shows its
summary's first line until you select **Show more** to see the whole summary
and any findings.

Each step also shows its time, split into active and waiting for you, and
what its agents used, from their [telemetry](usage.md): tokens in and out,
cost when the agent reports it (Claude Code), and tool calls. A restarted
step counts its earlier attempts too. The task's **Usage** sums its steps.
Antigravity CLI reports no telemetry, so its steps show "—". Unlike the Usage
page, which keeps a day, the task keeps these numbers.

Once the task has a pull request, the **Pull request** stage ends with
**Checks** and **Merge**. Each round of checks follows the step whose commit
it checks, so a task whose checks failed shows that round, with links to the
failed checks, then **Fix checks**, then the next round. A round that ended
because the pull request conflicts with its base shows as stopped, before
**Resolve conflicts**. **Merge** says whether you merge or oodi does, and
when the forge is merging it.

While agents work, checks run, or a merge is underway, the current step's
ring ripples and the task's status shimmers, in its details and in the list;
a task waiting for you stays still. Turning `animations` off, or the system's
reduced motion setting, stops this.

## Timeline

The timeline shows where a task's time went: waiting for the tasks it runs
after, agents working, reviews, checks, waiting for you, and the merge queue.
Switch the Tasks page from **List** to **Timeline** to see every task as a row
on one time axis, newest first, so you also see how tasks overlap. The filter
applies to both. Select a row to open its task. The page remembers your
choice for each browser tab. A task's details show its own row above its
steps; select a step's bar there to go to that step.

| Bar | Meaning |
| --- | --- |
| Solid, in color | An agent at work: planning, implementing, reviewing, or fixing |
| Faded | An attempt stopped by restarting the step |
| Hatched | Waiting for you |
| Outlined | The pull request's checks |
| Muted | The merge queue, from the merge request until the merge |
| Dashed | Waiting on tasks: blocked until the tasks it runs after merged |
| Thin gray | Setup, before the first step |

Hover over or focus a bar to see its step, agent and model, start and end,
duration, tokens, cost when known, tool calls, and the first line of its
report. A Waiting on tasks bar names the tasks it waited for; while the task
is still blocked, its bar grows until it starts.

Idle time can hide the work: a task that waited overnight for its merge would
squash its steps into a sliver. **Active time**, the default for all tasks,
collapses the longest idle spans, such as a long wait on other tasks, into
break marks, as many as the width has room for, and keeps every run of work
wide enough to see. A task's row shows
a break only if the task ran across it. **Wall clock** shows real time, with
day boundaries.

The timeline shows one day at a time, in your local time, and opens on the
latest day with tasks. The arrows beside the day's name, or Left and Right,
go to the previous or next day that has tasks, and **Latest** goes back. A task
that ran through midnight shows on both days, with a mark where its bar goes
on into the other. Drafts are listed with the latest day. On a phone, each
task's name sits above its bar.

## When a task needs you

A task that waits for you moves to **Needs you** and sends a notification,
and **Needs you** in the side nav counts the tasks waiting. Tasks whose pull
request is [ready for you to merge](#how-a-task-runs) are listed there too,
under **Ready to merge**, and counted. The task sends its
agents' notifications: the agent working on the current step doesn't notify on
its own, such as for a finished turn or a permission prompt, so you hear once,
and only when the task needs you. A notification about an agent marks its pane
like the agent's own would, opens the pane when clicked, and shows no toast
while you're looking at that pane. Agents kept for later steps, an
implementer waiting for its pull request, and shells and agents you start
yourself in the task's window notify as usual. So does an agent when the
task is paused until you retry. The task needs you in these cases:

| Reason                | What happened                                                     |
| --------------------- | ----------------------------------------------------------------- |
| Waiting for an answer | The agent stopped without reporting; it's likely asking something |
| Agent error           | The agent stopped on an error, such as a rate limit or an overloaded API; the message says which |
| Waiting for a decision | The agent asked for a permission or a choice                     |
| Agent stopped         | The agent exited, or never started                                |
| Pane closed           | The step's pane was closed                                        |
| Checks failed         | Checks still fail after the implementer's fixes, or it found none |
| Conflicts             | The pull request still conflicts with its base after resolutions  |
| Pull request closed   | The pull request was closed without merging                       |
| Forge unreachable     | The forge's CLI keeps failing to reach the pull request, or finds none at its address (deleted, moved, or hidden from its login); oodi keeps checking and clears this once it finds it |
| Error                 | Setup, a push, or the forge's CLI failed; the message says what   |

Under a task's actions is the agent it most wants you to see, the current
step's or the one waiting for you, in a terminal you can use: click it and
type to answer or steer the agent there. Above it are the agent and its role
(planner, implementer, reviewer), where it runs (session › window › pane),
and **Open in Panes**, which shows that pane in its window. The task carries
on by itself once the agent works again. When the step changes, the terminal
follows the next step's agent; a finished task shows none. When the details
are at least 50rem wide (a 13" laptop with the sidebar and task list shown),
the agent moves beside them instead, each taking half the width, at the view's
full height, and only the details scroll. The terminal uses a smaller font
than panes, 80% of `[terminal] font-size` (at least 10px, unless panes use
less), so more columns fit.

While the terminal has focus, keys and the mouse wheel go to the agent as
in a pane, so the task list's keys don't apply; the prefix still works, and
`<prefix> + <prefix>` sends it to the agent. A click elsewhere in the view
gives the keys back. Under the actions, before you click in, the wheel over
the terminal or chat scrolls the task's details; beside them, it scrolls the
agent.

The terminal is one more client of the pane: it takes the pane's size if
it's the first, or once you type, paste, or click in it. While another
client has the size, **Fit to this screen** takes it. A task whose agents
run as chats shows the chat instead.

Other actions:

| Action             | Does                                                                      |
| ------------------ | ------------------------------------------------------------------------- |
| Remind to report   | Asks the agent to report if it's done, as after an error has passed       |
| Dismiss            | Hides a wait for an answer or an agent error you know is nothing, until the agent works again; if it then stops again without reporting, the task asks again |
| Mark step done     | Ends the step without the agent's report                                  |
| Restart step       | Closes the step's pane and starts a new agent for it; a fix, the implementer's own review, a plan revision, or the planner's implementation is sent to it again |
| Retry              | Tries again after an error, or after you reopen a closed pull request     |
| Merge              | Asks the forge to merge at the commit last checked                       |
| Add review         | Adds a review stage after the others; see [Changing review stages](#changing-review-stages) |
| Fix checks         | Has the implementer fix the failed checks once more, or before the rest end |
| Resolve conflicts  | Has the implementer merge the base and resolve conflicts once more        |
| Cancel task        | Stops its agents and any auto-merge oodi turned on, keeping the rest; **Keep the workspace** hands its worktree, window, and branch back as a standalone [workspace](workspaces.md) |
| Back to draft      | Makes a blocked task a draft again                                        |
| Clean up           | Removes the worktree, discarding changes in it, and its window            |
| Duplicate          | Saves a new draft like a finished task; see [Dependencies](#dependencies) |
| Delete             | Removes a finished task from the list                                     |

### Trusting a repository

Agents ask before working in a folder they don't trust, since a repository's
settings can run commands. Claude Code and Codex ask once per repository and
then trust its worktrees, so only a repository's first task stops to ask.
Antigravity CLI trusts single folders, and would ask in every task's new
worktree; oodi trusts the worktree for that session when Antigravity trusts
the repository or another of its worktrees, without saving it. Grok Build
trusts a repository's worktrees itself. oodi never
answers for you: a repository no agent has been told to trust, such as a new
clone, still asks once.

## Automation

Scripts and agents can create tasks and follow them:

```sh
id=$(oodi task create 'Fix the login timeout' --review codex <<'EOF'
Sessions expire after 5 minutes instead of 30. Find out why and fix it.
EOF
)
oodi task wait "$id" --timeout 3600   # until it needs you, is ready, or is finished
oodi task show "$id"
```

`oodi task create` prints the task's number. The description comes from
stdin or a second argument. `--repo` is the current directory by default, and
`--base`, `--auto-merge`, `--planner-questions`, `--implementer-questions`,
`--reviewer-questions`, `--interface`, and `--permissions` are the form's
other fields. `--permissions` also works with `--profile`, overriding the
profile's mode.

| Flag                                            | Sets                                                                                                           |
| ----------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| `--plan AGENT[,model=M][,effort=E]`             | Plan first, with this planner                                                                                  |
| `--plan-review AGENT[,model=M][,effort=E][,reviser=R]` | A review of the plan. `reviser` is `reviewer` (the default) or `planner`                               |
| `--implementer AGENT[,model=M][,effort=E]`      | The implementer: `claude` (the default), `codex`, `agy`, or `grok`; or `planner`, for the planner to implement its plan |
| `--review AGENT[,model=M][,effort=E][,fixer=F]` | A review stage; repeat it for more. `fixer` is `reviewer` (the default) or `implementer`. No stages by default |
| `--review self`                                 | A stage where the implementer reviews its own work                                                             |

`--draft` saves a [draft](#drafts) instead, which `oodi task start` starts:

```sh
id=$(oodi task create 'Fix the login timeout' --profile thorough --draft <<'EOF'
Sessions expire after 5 minutes instead of 30.
EOF
)
oodi task edit "$id" 'Fix the session timeout' 'Sessions expire too soon.' --profile thorough
oodi task start "$id"
```

`oodi task edit` replaces a draft's title, description, and settings with
the same arguments `create` takes; without `--repo`, the draft keeps its
repository.

`--after TASK` makes a task wait for another until it is merged, and is
repeatable; `--after TASK:unblock` lets it start anyway if that task is
canceled. `oodi task deps ID TASK…` replaces a draft's or blocked task's
[dependencies](#dependencies) (none clears them), `oodi task back-to-draft`
turns a blocked task back into a draft, and `oodi task duplicate ID` saves a
new draft like a finished task and prints its number:

```sh
first=$(oodi task create 'Add the settings API' --draft)
oodi task create 'Use the settings API in the UI' --after "$first" --after 12:unblock
oodi task deps 14 "$first"
```

`--epic E3` makes the task part of an [epic](epics.md), whose docs its
agents' prompts quote; `oodi task set-epic ID E3` moves a task into an epic
at any time, and `none` takes it out. `oodi task list --epic E3` lists one
epic's tasks.

| Shell                                    | MCP tool        | REST                          | Does                                          |
| ---------------------------------------- | --------------- | ----------------------------- | --------------------------------------------- |
| `oodi task create`                      | `create_task`   | `POST /api/tasks`             | Creates a task, or a draft with `draft`       |
| `oodi task edit`                        | `task_action`   | `POST /api/tasks/<id>/action` | Replaces a draft's request (`update_draft`)   |
| `oodi task start`                       | `task_action`   | `POST /api/tasks/<id>/action` | Starts a draft (`start`)                      |
| `oodi task deps`                        | `task_action`   | `POST /api/tasks/<id>/action` | Replaces dependencies (`set_dependencies`)    |
| `oodi task set-epic`                    | `task_action`   | `POST /api/tasks/<id>/action` | Joins or leaves an epic (`set_epic`)          |
| `oodi task duplicate`                   | `task_action`   | `POST /api/tasks/<id>/action` | Saves a draft like a finished task (`duplicate`) |
| `oodi task list`                        | `list_tasks`    | `GET /api/tasks`              | Lists tasks, without descriptions and reports |
| `oodi task show`                        | `get_task`      | `GET /api/tasks/<id>`         | Returns one with everything                   |
| `oodi task wait`                        | `wait_for_task` | `GET /api/tasks/<id>/wait`    | Waits until the task is in one of some states |
| `oodi task cancel`, `retry`, `merge`, … | `task_action`   | `POST /api/tasks/<id>/action` | Does what the task's buttons do               |
| `oodi task add-review`, `remove-review` | `task_action`   | `POST /api/tasks/<id>/action` | Changes review stages that haven't started    |
| `oodi task profile list`                | `list_task_profiles`  | `GET /api/task-profiles`        | Lists [profiles](#profiles)         |
| `oodi task profile show`                |                      | `GET /api/task-profiles/<name>` | Returns one                         |
| `oodi task profile save`                | `save_task_profile`   | `POST /api/task-profiles`       | Saves one, replacing its namesake   |
| `oodi task profile delete`              | `delete_task_profile` | `DELETE /api/task-profiles/<name>` | Deletes one                      |

A listed task has a `state`:

| State       | The task                                                                          |
| ----------- | --------------------------------------------------------------------------------- |
| `draft`     | Is a draft, waiting for someone to start it                                       |
| `blocked`   | Is started and waits for its dependencies to be merged                            |
| `running`   | Is setting up, being worked on, or merging                                        |
| `attention` | Waits for you. Its `attention` says [why](#when-a-task-needs-you) and names the pane |
| `ready`     | Agent steps are done and the task waits for a manual merge or cleanup             |
| `finished`  | Is merged and cleaned up, or canceled                                             |

Waiting ends on `attention`, `ready`, or `finished` unless you name others
(`--state`, `states`), and after 10 minutes by default, an hour at most. The
command exits 2 on a timeout. Waiting on a draft returns at once, in state
`draft`. A nudged task keeps its `attention` until the
agent works again.

Actions are `cancel`, `retry`, `restart-step`, `mark-done`, `nudge` (remind to
report), `dismiss` (a wait for an answer or an agent error), `fix-checks`, `resolve-conflicts`, `merge`, `set-merge`, `clean-up`,
`delete` (of a finished task or a draft), `duplicate` (of a finished task),
`back_to_draft` (of a blocked task), `set_dependencies` (of a draft or
blocked task), and, for drafts, `start` and `update_draft`. Over REST the body is `{"type": "cancel"}`, with underscores
(`restart_step`); `mark_done` takes a `summary`, `set_merge` a `merge`
(`auto` or `manual`), `set_dependencies` a `dependencies` list as
`POST /api/tasks` takes it (`[{"task": 3, "on_cancel": "unblock"}]`;
`on_cancel` defaults to `cancel`), `update_draft` a `request` with the
fields `POST /api/tasks` takes, without `draft` and `dependencies`, and an
optional `epic` to move the draft into (`null` takes it out; without it, the
draft stays in its epic), and `set_epic` an `epic` (MCP: `epic_id`).
`cancel` takes `keep_workspace` (`oodi task cancel --keep-workspace`),
which leaves its workspace as a standalone one, its shell and first agent
open. `duplicate` replies with the new draft. REST and MCP also accept an optional
`request` with `start` to apply edits and start the draft together. For
`clean_up`, REST takes `keep_branch`. The CLI and MCP keep
the branch by default. `--delete-branch` or `delete_branch` deletes the
local branch and also deletes the remote branch after a merge.

`oodi task add-review ID AGENT…` adds a stage per argument, in `--review`'s
syntax, and `oodi task remove-review ID STAGE` removes a stage by its number,
from 1. Over REST and MCP, `add_stages` takes `stages` as in a new task, and
`remove_stage` takes the stage's index from 0 (`index`, or the tool's
`stage_index`), as steps' `stage` gives it. Pass the stage list as
`expected_stages` to reject the removal if the list changed after you read it.

### Tasks can't create tasks

A task's agents can't create more tasks, so one can't multiply. oodi refuses
to create or start a task, or change a blocked task's dependencies, from a
pane of an unfinished task: those its agents
run in, any other in its window, and any in its worktree. They can create
drafts, which run nothing until you start them, and which join their task's
epic if it has one, but can't edit, delete, cancel, or move tasks, nor
promote a workspace. The CLI names its pane, and
for other local connections, such as from an MCP client or `curl`, oodi
looks up the connecting process when the operating system can identify it.
Agents in panes share your access token, so a request forwarded through
another process may have no pane to identify. To create a task yourself
while in a task's window, use the **Tasks** page or another window.

## Configuration

```toml
[tasks]
clone-dir = "~/src"                           # where URLs are cloned
merge-method = "squash"                       # "squash", "merge", or "rebase"
permissions = "auto"                          # "ask", "accept-edits", "auto", or "bypass"
claude-args = []                              # each agent's extra arguments
codex-args = []
agy-args = []
grok-args = []
trust-worktrees = true                        # see Trusting a repository
fix-checks = 3                                # rounds of fixing failed checks; 0 is off
interface = "chat"                            # "chat" or "tui" (terminals) for new tasks
```

The values shown are the defaults. `permissions` is the [approval
mode](#approval-mode) of tasks that don't choose one. The agent arguments
come before the approval mode's flags, the model, effort, and prompt, and
can't set the approval mode themselves. Claude Code
and Codex start as `oodi claude` and `oodi codex` would start them, so their
[usage](usage.md) is counted.

For GitLab, `merge-method = "rebase"` requires a project that allows
fast-forward merges without squashing. GitLab can fast-forward the checked
commit when the branch is up to date, or rebase on the server if that project
option is enabled.
