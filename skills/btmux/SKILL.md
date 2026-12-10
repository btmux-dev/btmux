---
name: btmux
description: Control btmux, a browser-based tmux, from the shell. Use when running inside btmux ($BTMUX_PANE_ID is set) or when asked to work with btmux sessions, windows, or panes, for example to run a dev server or tests in a separate pane, read another pane's output, notify the user, start and coordinate other coding agents, or create and follow btmux tasks.
---

# btmux

btmux is a tmux-like terminal multiplexer whose panes the user sees in a
browser. The `btmux` CLI talks to the running server. Inside a btmux pane,
`$BTMUX_PANE_ID` is your pane's ID and commands reach this server without
setup; outside one, they use the default server (or `--profile NAME`). If
`btmux` isn't on `PATH`, `"$BTMUX_BIN"` is the server's own binary.

The commands mirror tmux, so use what you know from tmux, except for the
differences below. `btmux --help` lists the commands and
`btmux <command> --help` each one's flags.

## Where you are

The context at the start of your session may name your session, window, and
pane. It comes from your environment and wasn't checked since; if a target
isn't found, look again:

```sh
btmux list-panes -a -F '#{pane_id} #{session_name}:#{window_index}.#{pane_index} #{pane_active}' |
  grep "$BTMUX_PANE_ID"
```

That is where you run, not necessarily what the user is looking at.

- **"Here", "beside you", or no place named:** your pane, the default target.
- **"The current window" or "the pane I'm in":** the active window of the
  session (`#{window_active}`) and its active pane (`#{pane_active}`).
- **A session, window, or pane by name:** find it in a listing; it wins over
  where you run.

## Panes, windows, sessions

```sh
btmux list-panes -F '#{pane_index} #{pane_id} #{pane_active} #{pane_current_path}'
btmux list-panes -a          # every pane, as JSON
btmux list-windows -a -F '#{session_name}:#{window_index} #{window_name}'
btmux list-sessions
```

`-t` takes a pane, window, or session ID, or `SESSION[:WINDOW[.PANE]]` by name
or index (`work:1.0`, `:2` for window 2 of this session, `:.1` for pane 1 of
this window). Without `-t`, the target is your own pane. Prefer pane IDs: they
stay valid when panes move or other panes close.

`new-session`, `new-window`, and `split-window` print the new pane's ID:

```sh
pane=$(btmux split-window -h -d -c "$PWD")     # side by side, keep focus here
win=$(btmux new-window -d -n server -c "$PWD") # background window
btmux kill-pane -t "$pane"
```

Pass `-d` so you don't move the user's focus, and `-c "$PWD"` so the shell
starts in your directory. The last pane of a window closes the window, and the
last window closes the session.

Other commands: `kill-window`, `kill-session`, `select-pane`, `select-window`,
`rename-window`, `rename-session`.

To work on a branch in its own git worktree, with a window there:

```sh
pane=$(btmux new-worktree -d feat/login)  # beside the repo: ../<repo>-feat-login
btmux send-keys -t "$pane" 'npm test' Enter
btmux remove-worktree -t "$pane"          # closes its panes; keeps the branch
```

`new-worktree` checks out an existing branch or creates one from your HEAD.
`remove-worktree` refuses uncommitted changes and panes running a program.

## Typing and reading

```sh
btmux send-keys -t "$pane" 'npm run dev' Enter
btmux send-keys -t "$pane" C-c
btmux send-keys -t "$pane" -l 'text sent as is, even Enter'
btmux capture-pane -p -t "$pane"            # the visible screen
btmux capture-pane -p -t "$pane" -S -200    # plus 200 rows of history
btmux capture-pane -p -t "$pane" -S -       # all retained history
```

Each `send-keys` argument is a key name (`Enter`, `Tab`, `Escape`, `C-c`,
`M-x`, `Up`, `PageDown`, `F5`) if it is one, else literal text; arguments are
joined without spaces and nothing adds Enter. `capture-pane` prints plain text
with wrapped lines joined. Output arrives asynchronously: after sending a
command, poll `capture-pane` until its result or the next prompt appears rather
than assuming it finished.

## Running a command and waiting for it

```sh
btmux new-window -d -n tests --wait -- cargo test     # exits with the tests' status
pane=$(btmux split-window -h -d --keep-open 'npm run build')
btmux wait-exit -t "$pane" --timeout 600              # its status; 124 on timeout
btmux capture-pane -p -t "$pane" -S -                 # read the output after it exits
```

A single argument is a shell command line; several run directly. Without
`--keep-open` the pane closes when the program exits. With it, the pane stays
so you can read the output; close it with kill-pane. Omit `--wait` for servers
and editors.

## Watching for changes

```sh
btmux events                      # one line per event, until interrupted
btmux events --json | jq -c 'select(.type == "agent_status_changed")'
btmux events -s work --json       # one session; exits once it closes
```

Events cover sessions, windows, and panes created, renamed, selected, moved,
or closed, pane titles and directories, agent state changes, notifications,
and widgets and popups opening and closing. With `--json`, each line has
`type`, `time` (Unix milliseconds), and the `session_id`, `window_id`, and
`pane_id` it is about, with names. The first is `ready`, whose `sessions`
is the state the events after it change. `resync` means the stream fell
behind: the events after it bring sessions, windows, and panes up to date,
but notifications and changes undone in between were lost. It reconnects
after the server restarts or upgrades, printing `ready` again with fresh
`sessions`. Run it in the background and stop it when you are done; it
doesn't work in sandboxed panes.

## Asking the user

These open over your pane in the browser and print the answer:

```sh
choice=$(printf 'main\ndevelop\nrelease\tthe next release\n' | btmux pick --prompt 'Branch')
btmux confirm 'Delete the build directory?' && rm -rf build
name=$(btmux input --prompt 'Window name' --default server)
btmux popup -T 'Review' -- git add -p    # a program over the pane; exits with its status
```

`pick` items are stdin's lines; a tab starts a description that isn't printed
(`-m` picks several). `confirm` exits 0 for yes and 1 for no. `pick`,
`confirm`, and `input` exit 130 if the user cancels and 2 if no browser tab
shows the pane; ask in your reply instead then. `popup` runs the program in
place when no tab shows the pane. Ask this way only when a choice in the
browser beats asking in the conversation, such as picking from a long list.

## Opening files

```sh
btmux open-editor src/main.rs 120   # over your pane in the user's editor, at line 120
```

## Other agents

```sh
btmux agents                          # panes running an agent, with their states, as JSON
btmux wait "$pane"                    # until it is idle, done, or blocked
btmux wait "$pane" --state done --timeout 1800
```

States are `working`, `waiting` (its turn ended, but background work will
resume it), `blocked` (waiting for approval or input), `done` (finished a
turn), `idle`, and `unknown`. `--timeout` is in seconds (default
600, at most 3600); `btmux wait` exits 2 on timeout.

To give an agent a prompt, use `btmux prompt` instead of `send-keys`: it
pastes the text, presses Enter reliably, waits for the turn to finish, and
prints the agent's state and rendered screen as JSON. It exits 2 on timeout.
The status `message` is only the first line of the agent's last reply; read
`screen`, or have the agent write longer results to a file.

```sh
btmux prompt "$pane" 'Run the tests and fix any failures.'
btmux prompt "$pane" < task.md                 # prompt from stdin
btmux prompt "$pane" --no-wait 'Also update the docs.'
```

It refuses while the agent is `blocked` (read the pane and answer with
`send-keys`) and, unless `--no-wait`, while it is `working`.

To start an agent, launch it in a new pane with `send-keys`, then `btmux wait`
for it before prompting. To stop one, kill its pane.

A chat is an agent run headless and shown to the user as a chat over its
pane. `btmux prompt` sends it a message, and `screen` is its last reply;
`btmux chat --split claude -- 'First message'` starts one beside your pane.
Its permission requests are answered in the chat, not with `send-keys`.

## Tasks

A task hands a whole change to other agents. btmux runs it: an implementer
works in a new worktree and window, review stages check it one at a time, and
it ends in a pull request. Create one when the user asks for a task, or wants
work done on its own while you do something else; otherwise do the work
yourself. Unless the user clearly asked for the task to start, create a draft
(`--draft`): it's saved and listed but runs nothing until the user reviews and
starts it.

```sh
id=$(btmux task create 'Fix the login timeout' --repo "$PWD" --review codex <<'EOF'
Sessions expire after 5 minutes instead of 30. Find out why, fix it, and add a
regression test.
EOF
)
btmux task create 'Bump dependencies' 'Update and run the tests.' \
  --implementer claude,model=sonnet,effort=high \
  --review codex,fixer=implementer --review self --auto-merge
```

The agents see only the title and description, so put everything they need in
it. `--repo` is the current directory by default, or a URL to clone, and
`--base` the branch to start from, else the remote's default branch: commits
that aren't on it are not in the task's worktree. Agents are `claude`, `codex`,
`agy`, and `grok`. Without `--review` nothing reviews the work; `self` has the
implementer review its own. Reviewers fix what they find unless
`fixer=implementer`. `--plan AGENT` has a planner plan first, without
changing files; `--plan-review AGENT` checks the plan (`reviser=planner` sends
findings back to the planner), and `--implementer planner` has the planner
implement its plan in its own session. Use `--auto-merge` only if the user
asked for it.

```sh
id=$(btmux task create 'Fix the login timeout' --profile thorough --draft <<'EOF'
Sessions expire after 5 minutes instead of 30.
EOF
)
btmux task edit "$id" 'Fix the session timeout' 'New description.' --profile thorough
btmux task start "$id"              # only when the user asked for it
btmux task delete "$id"             # drops a draft
```

`edit` replaces a draft's title, description, and settings, so pass all of
them as for `create`; without `--repo` it keeps the draft's repository. A draft
with `--profile` takes the profile's settings when it starts. `wait` on a draft
returns at once with state `draft`.

A task can wait for others: `create --after 3` starts it only once task 3's
pull request is merged, staying `blocked` until then. If task 3 is canceled
instead, it's canceled too, or with `--after 3:unblock` starts anyway. Use it
for work that builds on another task's change. `btmux task deps ID [TASK…]`
replaces a draft's or blocked task's dependencies, `back-to-draft ID` makes a
blocked task a draft again, and `duplicate ID` saves a new draft like a
finished task and prints its number.

Profiles are saved task settings. When the user names one, or `btmux task
profile list` has one that fits, create with `--profile NAME` instead of the
flags that set agents, stages, questions, and merging (they're refused with
it); `--repo` and `--base` still override the profile's. Save or delete
profiles (`btmux task profile save NAME [flags]`, `delete NAME`) only when
the user asks.

```sh
btmux task list                     # every task, as JSON
btmux task show "$id"               # one, with its steps and their reports
btmux task wait "$id" --timeout 3600
```

`state` is `draft`, `blocked` (waiting for its dependencies), `running`, `attention` (it waits for the user; `attention` says why
and in which pane), `ready` (done; waiting for a merge or cleanup), or
`finished` (merged and cleaned up, or canceled). `wait` returns on the last
three (or a `--state`) and exits 2 on timeout. Tasks take a while: wait in the
background, or look now and then.

On `attention`, tell the user, with what the agent asked: read the pane with
`capture-pane`. Answer for them, with `btmux prompt` or `send-keys`, only if
they told you what to say. Once it's resolved, the task goes on by itself;
after an `error`, run `retry`.

```sh
btmux task retry "$id"              # after an error was fixed
btmux task nudge "$id"              # remind the agent to report
btmux task restart-step "$id"       # the current step, with a new agent
btmux task mark-done "$id"          # end the step without a report
btmux task fix-checks "$id"         # have the implementer fix failed checks
btmux task resolve-conflicts "$id"  # have it merge the base and resolve conflicts
btmux task cancel "$id"             # stops the agents, keeps the worktree
btmux task merge "$id"              # asks the forge to merge; wait for finished
btmux task clean-up "$id"           # removes the worktree and its changes
btmux task delete "$id"             # drops a finished task from the list
```

Cancel, merge, clean up, delete, start, and mark done only when the user asked.

If you work on a task yourself (your first prompt says so), you can't create
or start tasks: do the work in yours, create a draft for the user to start, or
suggest others in your report. Drafts join your task's epic, if it has one,
and you can't edit, delete, or cancel tasks. Don't get around
that through another pane.

## Workspaces

A workspace is an isolated worktree and window btmux tracks, for work outside
a task: no review or pull request is expected. Create one when the user asks
for a separate checkout or another agent working apart from you:

```sh
id=$(btmux workspace new --repo "$PWD" --agent codex 'Find out why the build is slow')
btmux workspace new --branch fix/login --interface none   # an existing or new branch, no agent
btmux workspace new --ref v1.2.0 --interface terminal     # a detached checkout
btmux workspace list                # every workspace, as JSON
btmux workspace show                # this pane's
btmux workspace rm "$id"            # refused, with reasons, if it would lose work
```

Clean up (`rm`, `--force`, `--keep-branch`) only when the user asked. The
context hook names the workspace you are in.

## Epics

An epic groups tasks toward one outcome. Its tasks share a folder of Markdown
docs (a Git repository btmux commits), which every prompt of their agents
quotes after the task's description:

```sh
epic=$(btmux epic create 'Search' --repo "$PWD" <<'EOF'
Add full-text search: an index, an API, and a page.
EOF
)
btmux task create 'Build the index' --epic "$epic" --draft
btmux task set-epic 12 "$epic"      # or none, to leave it
btmux epic show "$epic"             # its tasks and docs, as JSON
btmux epic docs "$epic"             # the folder's path
btmux epic context "$epic"          # what a new agent of its tasks reads
```

If your task is part of an epic (your prompt or the context hook says so),
read its docs, and record decisions other tasks need there: edit the files,
or add new ones and link them from `index.md`. btmux commits your edits and
writes `log.md` itself. Create, close, or delete epics only when the user
asked. `btmux epic compact "$epic"` has an agent shorten its docs for the user
to review; start one only when asked, and leave accepting it to the user.

An epic's planner is an agent that splits its goal into tasks and keeps its
docs current. Start one when the user asks:

```sh
btmux epic create 'Search' --repo "$PWD" --planner     # in a new workspace
btmux epic create 'Search' --from-workspace W12          # that workspace's agent plans
btmux epic planner E3 start                              # for an existing epic
```

If you are an epic's planner (your prompt says so), you may create drafts in
your epic (`btmux task create --epic E3 --draft`), edit them (`btmux task
edit`, `btmux task deps`, `btmux task back-to-draft`), start tasks only if
the epic was created with `--planner-starts`, and close your epic once its
goal is met (`btmux epic close E3`, without `--force`). You can't cancel or
delete tasks or touch other epics: ask the user. btmux tells you when a task finishes.

## Notifying the user

```sh
btmux send-notification 'Tests passed' --body '42 passed' --level success
```

Levels are `info`, `attention`, `success`, and `error`.

## MCP and REST

The same server offers an MCP server at `$BTMUX_API_URL/mcp` and a REST API
described by `$BTMUX_API_URL/api/openapi.json`, both taking
`Authorization: Bearer $BTMUX_AUTH_TOKEN`. Prefer the CLI from a shell; use
MCP tools (`list_sessions`, `send_keys`, `read_pane_output`, `run_command`,
`wait_for_agent`, `send_prompt`, `create_task`, ...) when they are already connected.

## Etiquette

- The panes are the user's. Don't type into, kill, or rename panes you didn't
  create unless asked; read them freely.
- Clean up panes and windows you created when you are done with them, unless
  the user wants them kept (for example a running dev server).
- Never print or log `$BTMUX_AUTH_TOKEN`.
