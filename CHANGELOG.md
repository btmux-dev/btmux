# Changelog

Notable changes in each oodi release. Releases before 0.0.197 are listed on
[GitHub](https://github.com/oodi-dev/oodi/releases).

There are no compatibility guarantees before 0.1.0: config fields, key
actions, saved state, and API types can change in any release.

## [Unreleased]

### Added

- The agent VM image, sandboxed sessions, and `just vm` have the GitHub,
  GitLab, and Gitea CLIs (`gh`, `glab`, `gt`), so agents there can open pull
  requests ([#377](https://github.com/oodi-dev/oodi/pull/377)).
- They also have Rust and Go, and the native editor's language servers for
  Rust, Go, C and C++, shell, YAML, JSON, CSS, HTML, Lua, TOML, justfiles,
  and Markdown ([#377](https://github.com/oodi-dev/oodi/pull/377)).
- `OODI_PUBLIC_URLS` in the agent VM image's `/etc/oodi/firstboot.env`
  allows extra browser addresses, such as `http://localhost:18004` for an
  `ssh -L 18004:localhost:8004` forward when your own oodi uses port 8004
  ([#378](https://github.com/oodi-dev/oodi/pull/378)).

### Changed

- Prefix keys are per view. The Agents view has its own keys
  (`<prefix> + t` Tasks, `T` new task, `e`/`E` epics, `w`/`W` workspaces,
  `n` Needs you, `l` Live, `u` Usage, `A` new chat), and other keys no
  longer switch to the Panes view. `[agents-keys]` sets its create actions;
  shared actions such as `agents`, sessions, the command palette, and the
  new page actions (`agents-needs-you`, `agents-epics`, `agents-tasks`,
  `agents-workspaces`, `agents-live`, `agents-usage`) are set in `[keys]`,
  for both views. A key set in `[keys]` now takes the key from the default
  bound to it.

- The agent VM image serves oodi over HTTPS on your tailnet once you log
  in with `sudo tailscale up`, not only with an auth key: restart
  `oodi-firstboot` or reboot, and the console shows the new address. The
  docs explain why HTTPS matters and lead the Multipass steps with it.

## [0.0.249] - 2026-12-12

### Added

- `just image amd64|arm64` builds a Linux VM image with oodi, its tools,
  and the coding agents: boot it in QEMU, UTM, Multipass, or Proxmox, and
  open oodi from your browser with the address and token the console shows
  ([#368](https://github.com/oodi-dev/oodi/pull/368)).
- Each release has the agent VM image for amd64 and arm64, with checksums,
  at a stable `releases/latest/download` URL; the docs show how to run it
  in QEMU, UTM, Multipass, Proxmox, and libvirt
  ([#371](https://github.com/oodi-dev/oodi/pull/371)).
- Tasks notify you when their pull request is ready for you to merge
  (again after each new commit that becomes ready) and once it merged.
  Needs you lists tasks ready to merge too, in their own group, and counts
  them.

### Changed

- An epic can close with drafts left: they stay drafts, editable but not
  startable until the epic is reopened. Only started tasks that haven't
  finished refuse a close.
- The Epics page lists epics in Open and Closed sections, like the Tasks
  page's groups; Closed collapses from its header, remembered per browser tab,
  replacing the Show closed epics button.
- The side nav's tailnet button is now an icon among those at its
  bottom, between Pause animations and Settings, with no text beside it;
  a dimmed icon, a warning dot, and its tooltip show its state
  ([#364](https://github.com/oodi-dev/oodi/pull/364)).
- The task lists in an epic's prompts name the current step of each task
  in progress, such as "in review" or "fixing failed checks", rather than
  "running", and say when one needs you; a ready task whose merge was
  requested reads "merging" ([#365](https://github.com/oodi-dev/oodi/pull/365)).
- A new sandbox VM starts from the release's agent image, with the tools
  already installed, so its first pane is ready in about a minute once the
  image is downloaded, rather than four; it falls
  back to Ubuntu's stock image when Multipass is older than 1.16 on macOS
  or the image fails to download or boot. `[multipass] image` no longer
  defaults to `26.04`, except with a `cloud-init` of your own
  ([#372](https://github.com/oodi-dev/oodi/pull/372)).

### Fixed

- The Agents view's Needs you and Tasks pages center their empty state on
  wide screens ([#362](https://github.com/oodi-dev/oodi/pull/362)).
- Chrome shows oodi's tab icon in light ink on a dark browser theme: it
  now uses the SVG icon, which follows the browser's color scheme, also when
  the scheme changes. The docs site's icon follows a change too.
- An epic's progress ("2 ready, 1 running") counts a task as ready only once
  its pull request can be merged or is merging, not while its checks run or
  fail, it conflicts, or it is a draft; such tasks count as running, and
  epic prompts say what they wait on.
- A ready task whose pull request the forge no longer finds (deleted,
  moved, or hidden from its CLI's login) now needs you, with "Forge
  unreachable", after a few polls in a row, rather than waiting silently;
  it no longer counts as ready in its epic's progress.

## [0.0.248] - 2026-12-11

### Added

- Chats send a message now with Ctrl+Enter (also Cmd+Enter on macOS) or
  **Send now** while the agent works: the turn stops and the agent answers
  the message at once. Enter still steers or queues it
  ([#360](https://github.com/oodi-dev/oodi/pull/360)).

### Changed

- The native editor shows diagnostics' messages at the end of their lines by
  default; `[native-editor] virtual-text = false` turns them off
  ([#356](https://github.com/oodi-dev/oodi/pull/356)).
- A message sent to a Claude Code chat while it works steers the turn:
  Claude Code reads it after the tool call it's running, rather than after
  the whole turn
  ([#358](https://github.com/oodi-dev/oodi/pull/358)).
- New epics list `log.md` by reference, described by its number of entries,
  and a task's prompt quotes the log entries of the tasks it depends on.
  Include the log in full with its **Included** switch
  ([#357](https://github.com/oodi-dev/oodi/pull/357)).
- New sandbox VMs also get Neovim and pkg-config, from the provisioning
  scripts in `extras/image`, which `just vm` now shares
  ([#359](https://github.com/oodi-dev/oodi/pull/359)).
- Sandbox VMs and `just vm` also get fd, fzf, lsof, Bun, the TypeScript and
  Python language servers (typescript-language-server, ty, ruff,
  basedpyright), Antigravity CLI, and Grok Build
  ([#361](https://github.com/oodi-dev/oodi/pull/361)).

### Fixed

- The file browser shows SVGs as images: one with only a `viewBox` fills the
  preview instead of showing nothing, and an SVG's styles and scripts no
  longer reach oodi. `v` shows its source
  ([#355](https://github.com/oodi-dev/oodi/pull/355)).

## [0.0.247] - 2026-12-11

### Added

- An epic's page shows its planner's chat or terminal, to answer or steer it
  there: beside the details on a wide page, below the planner's section on a
  narrow one, as a task's page shows its agent
  ([#346](https://github.com/oodi-dev/oodi/pull/346)).

### Changed

- An epic's planner works on a branch named after the epic,
  `epic-N-planner` (worktree `<repo>-epic-N-planner`), not `ws-N`.
- A new app icon and favicon: two touching circles, owl eyes whose pupils
  are a shell prompt. Loading indicators are the standard spinner again
  ([#348](https://github.com/oodi-dev/oodi/pull/348)).
- A task's dependencies are compact rows, in the task's details and the New
  task form alike: the upstream task's status and linked title, with its
  cancel rule beside the status. The section's heading counts what the task
  still waits for, and the tasks it blocks are links
  ([#350](https://github.com/oodi-dev/oodi/pull/350)).
- An epic page's Tasks tab groups its tasks as the Tasks page does (Needs
  you, Drafts, Running, …, Finished), oldest first within each group
  ([#351](https://github.com/oodi-dev/oodi/pull/351)).
- The Agents view lists the page's keys in a bar at its bottom again, in
  place of the keyboard button in its header; on phones and narrow screens
  the bar is one row that scrolls sideways
  ([#352](https://github.com/oodi-dev/oodi/pull/352)).

### Fixed

- The expanded side nav's CPU plot spans its row, ending where the memory and
  disk meters do, and the Tailscale button lines up with the stat icons, with
  its state beside it ([#347](https://github.com/oodi-dev/oodi/pull/347)).
- `<prefix> <prefix>` in a chat or the native editor sends the prefix key
  there, rather than leaving the prefix armed for the next key
  ([#346](https://github.com/oodi-dev/oodi/pull/346)).

## [0.0.246] - 2026-12-11

### Moving from btmux

btmux is now oodi. Nothing moves over by itself, so do this once, in order:

1. **While btmux is still installed** (before `brew upgrade`), remove its
   agent hooks and skill and its service: `btmux skill remove`, then
   `btmux uninstall`. Quit a server you started yourself.
2. Move your sessions, settings, and access token:
   `mv ~/.local/state/btmux ~/.local/state/oodi` and
   `mv ~/.config/btmux ~/.config/oodi` (or the same under `$XDG_STATE_HOME`
   and `$XDG_CONFIG_HOME`).
3. Install oodi (`brew upgrade` moves Homebrew installs over), then run
   `oodi install` and `oodi skill setup`.
4. Rename what your own config calls btmux: `BTMUX_*` variables
   (`OODI_*`), `colors-dark`/`colors-light` set to `btmux-default-*`,
   `require("btmux")` in Neovim, and `programs.btmux` in Home Manager.

Browsers sign in again, and the desktop app starts without its saved
servers. Sandboxed sessions get a new `oodi-sandbox` instance; set
`[multipass] instance = "btmux-sandbox"` to keep the old one. If btmux is
already gone, download its last release
([0.0.245](https://github.com/oodi-dev/oodi/releases/tag/v0.0.245)) to run
step 1.

### Added

- Standalone workspaces: a worktree and window oodi tracks for work outside
  a task, on a new `ws-N` branch, a branch you name, or a detached ref, with
  an optional first agent as a chat or in a terminal. The Agents view's new
  **Workspaces** tab, `oodi workspace`, REST, and MCP create, open, and clean
  them up; cleanup is refused while it would lose changes, unpushed commits,
  or running programs, and merged, clean ones are marked stale after
  `[workspaces] stale-after-days`
  ([#323](https://github.com/oodi-dev/oodi/pull/323)).
- Make a standalone workspace a task (**Make a task**, `oodi workspace
  promote`, REST, MCP `promote_workspace`): the task works on its branch from
  its base, its idle chat takes the first step, and reviews cover everything
  since it started. Canceling a task can **Keep the workspace** as a
  standalone one
  ([#324](https://github.com/oodi-dev/oodi/pull/324)).
- Epics: groups of tasks toward one outcome that share a folder of Markdown
  docs, a Git repository oodi commits. Every prompt of their agents quotes
  the docs as of the step's launch, follow-ups carry only what changed, and
  each finished task gets an entry in `log.md` before its dependents go on.
  `oodi epic`, `oodi task create --epic`, `oodi task set-epic`, REST, and
  MCP manage them; `[epics] context-warn-tokens` warns when the quoted docs
  grow large.
- Epics in the Agents view: an epic's page has its group actions, tasks,
  docs (with token counts, the included switch, and editing in the native
  editor), and history with diffs and revert. **New epic**, the `new-epic`
  action, and an Epic menu in the New task form; a task's details link its
  epic and show its step's tokens at launch.
- An epic's planner: an agent in a workspace of the epic's repository that
  splits its goal into draft tasks, keeps its docs current, and hears when
  its tasks finish (`oodi epic create --planner`, `--from-workspace` for a
  standalone workspace's agent, `oodi epic planner E3 start`, REST, MCP).
  It changes only its own epic, starts tasks only with `--planner-starts`,
  and never cancels or deletes; closing the epic cleans up its workspace.
  `[epics] interface`, `agent`, and `notify-planner` configure it.
- Epics get their own tab in the Agents view, first, listing each epic with
  its progress, planner, and tokens beside its page; the Tasks tab lists
  tasks flat, with an `E3` badge that opens their epic, and its filter
  matches `E3`. The New epic form and the epic's page start its planner,
  and the page shows where it works and whether its agent runs.
- Compact an epic's docs: **Compact** on a doc, or **Compact all** for the
  included ones, on the epic's page (`oodi epic compact`, REST, MCP
  `compact_epic`) has an agent rewrite them shorter in a worktree of the
  folder, as a chat in a window you can watch. The History tab shows its
  diff with token counts before and after; **Accept** merges it as one
  commit, keeping edits made meanwhile, and **Discard** deletes it. Set the
  agent with `[epics] compact-agent`.
- System sessions: each epic gets a session of its own, `Epic #N`, where its
  compactions open their windows, instead of taking over any session named
  `epics`. oodi creates it when needed and kills it with the epic. The
  switcher and side nav list system sessions in their own group with a
  **system** token, `next-session`/`prev-session` skip them, and they can't be
  renamed. Session listings (REST, MCP, `oodi ls`) report their `owner`.
- Epic docs open on the epic's page, in the native editor, rather than over
  your last pane in the Panes view. It is the editor of a `docs` window in
  the epic's session, in its folder, so quick open finds the epic's docs;
  oodi makes the window again if you close it. The `open_doc` epic action
  opens a doc there.
- **Dismiss all** above two or more notification toasts, also the
  `dismiss-notifications` action, clears them all, including those waiting
  behind the five shown.

### Changed

- btmux is now oodi, at [oodi-dev/oodi](https://github.com/oodi-dev/oodi):
  the command, crate, Homebrew formula and cask (`oodi-dev/tap/oodi`),
  release assets, desktop app (`com.oodi-dev.desktop`), service
  (`com.oodi-dev.server`, `oodi.service`), state and config directories,
  `OODI_*` variables, the Neovim plugin (`require("oodi")`, `g:oodi`), the
  Home Manager module (`programs.oodi`), color schemes (`oodi-default-*`),
  and the Multipass instance (`oodi-sandbox`). The pixel wordmark in the
  sidebar, About dialog, and docs is gone for now. See *Moving from btmux*
  above ([#343](https://github.com/oodi-dev/oodi/pull/343)).
- Tasks, epics, and workspaces are created in one **New** dialog, with a
  Task / Epic / Workspace switch that keeps what you typed in each form
  until it closes. The Agents nav's **+** opens it on what the page lists
  (on an open epic's page, a task in that epic); the pages' New buttons and
  the `new-task`, `new-epic`, and `new-workspace` actions open it on their
  own kind.
- Panes and Agents are peer views in one frame. The side nav keeps the
  views, Commands, the server's CPU, memory, disk, and network (moved from
  the status bar, also on the collapsed nav), the tailnet button, and the
  reconnecting spinner in both; below them, Panes lists sessions and Agents
  its pages, which replace its tabs: **Needs you** (new, the tasks waiting
  on you), Epics, Tasks, Workspaces, Live panes, and Usage, with counts, a
  **+** to create, and recent tasks and epics. The status bar, key bar, and
  phone dock show only in Panes; the Tasks filter moved into the Agents
  header, and its key hints behind a keyboard button there.
- The task timeline shows the time a task waited for the tasks it runs after
  as its own dashed bar, **Waiting on tasks**, rather than as setup, and a
  task still blocked shows on the timeline with a bar that grows until it
  starts.
- The overview is now **Recent windows**, and its button moved from the status
  bar into the Panes nav, below **Switch session**; the phone dock keeps it.
  The `overview` key action is now `recent-windows`, and an unknown action
  in `[keys]` is a config error rather than a dead binding.

### Fixed

- The native editor runs TypeScript 7's own language server (`tsc --lsp`)
  for projects with TypeScript 7, instead of typescript-language-server,
  which can't use it and fell back to another TypeScript with a warning.
- Toasts no longer pile up in an idle client: a pane's toast goes away in
  every client once the pane is viewed in any of them or its agent is working
  again, a task's once it no longer needs you, and a pane shows one toast at
  a time.
- A chat's composer no longer blurs over the chat frame's rounded bottom
  corners in Chrome or over its own buttons on iOS; messages fade under it
  instead ([#330](https://github.com/oodi-dev/oodi/pull/330)).

## [0.0.245] - 2026-12-08

### Added

- Key bindings without the prefix, like tmux's `bind -n`: a `[root-keys]`
  table maps actions to keys, such as `navigate-left = "C-h"`. None are bound
  by default, since these keys never reach programs in panes
  ([#317](https://github.com/oodi-dev/oodi/pull/317)).

### Fixed

- On phones, a task's agent in the Agents view fills the visible task detail
  instead of a short box, so a chat shows its messages and a terminal more
  rows; it shrinks with the on-screen keyboard
  ([#318](https://github.com/oodi-dev/oodi/pull/318)).

## [0.0.244] - 2026-12-08

### Changed

- The Homebrew cask also installs the `oodi` command, from the app, so it
  updates with the app ([#315](https://github.com/oodi-dev/oodi/pull/315)).

### Fixed

- Claude Code panes no longer notify again a minute after a turn ends
  (Claude's idle reminder), or twice for one permission prompt.
- Task agents kept for later steps, such as the implementer while a reviewer
  works, no longer notify while the task runs.

## [0.0.243] - 2026-12-08

### Added

- Claude Code chats show the agent's guess at your next prompt as dimmed
  text in the empty message box; Tab (or Right) puts it in the box, and on
  touch screens a button does. `[chat] prompt-suggestions = false` turns it
  off.
- Claude Code chats show **waiting** while background work the agent started
  (shells, monitors, subagents) runs after its turn, as terminal panes do: in
  the chat's header, the pane's title, the Agents view, and `oodi agents`.
  Tasks no longer stop to ask whether such an agent is asking you something.
- Codex chats show **waiting** too, while a background terminal or sub-agent
  the agent started runs after its turn, and show a background terminal's
  output when it ends.
- Grok Build chats show **waiting** too, while background shells, monitors,
  and subagents run, and show the turn Grok starts once they end
  ([#306](https://github.com/oodi-dev/oodi/pull/306)).
- A task waiting for an answer, or stopped on an agent error, can be
  dismissed (**Dismiss**, `oodi task dismiss`) when its agent isn't
  actually asking; the task asks again if the agent works and stops again
  without reporting.

### Changed

- The task dots on **Agents** are smaller, and a task blocked on another
  shows as a hollow ring, listed after the running ones.

### Fixed

- Reopening the Agents view's Usage tab shows fresh plan limits within
  seconds, rather than the last ones until the next read a minute later.
- Closing a chat no longer sometimes shows a "Pane no longer exists" error.
- Long notification toasts, such as a task's report, no longer fill the
  screen: they show at most 6 lines
  ([#304](https://github.com/oodi-dev/oodi/pull/304)).
- Grok Build chats no longer show a subagent's messages and tool calls as
  the main agent's ([#306](https://github.com/oodi-dev/oodi/pull/306)).
- Antigravity chats show the reply agy sends once a daemon task (such as a
  dev server) ends as a turn, rather than as output with no turn running
  ([#306](https://github.com/oodi-dev/oodi/pull/306)).
- With `animations = false`, dismissed toasts go away again, and a chat's
  jump to the newest message no longer scrolls smoothly
  ([#308](https://github.com/oodi-dev/oodi/pull/308)).
- Esc in the editor dismisses a slow inline suggestion, even while the
  completion list is open, and Alt-\ is no longer replaced by the request
  typing scheduled ([#308](https://github.com/oodi-dev/oodi/pull/308)).
- On phones, menus and popovers opened from the dock (Chat, Sandbox,
  Tailnet) show their rows at their normal size, each label beside its icon,
  rather than as 44px buttons with the label at the top
  ([#309](https://github.com/oodi-dev/oodi/pull/309)).
- A chat's message box keeps focus when the pane's terminal under it
  finishes loading, so what you type no longer goes to the hidden terminal.
- After you send a chat message, a prompt suggestion from before it no
  longer shows while the message is on its way.
- A toast dismissed or timing out just as a dialog opens or closes no longer
  stays behind invisibly.
- The editor keeps focus when its file is reloaded while vim's `:` line or
  search is open, and after the Reload, Keep mine, or Overwrite buttons.
- A terminal keeps focus after **Fit to this screen**.
- The editor's jump list (Ctrl+O, Go Back) no longer errors on edits to a
  file that shrank while it wasn't shown.

## [0.0.242] - 2026-12-07

### Added

- `<prefix> + T` (the `new-task` action, also in the command palette) opens
  the Agents view's New task dialog from anywhere.
- Dots on the side nav's **Agents** item show each running task, colored by
  its stage, pulsing while an agent works on it.

### Changed

- The Agents view's title, tabs, and, on the Tasks tab, the List/Timeline
  switch and New task button share one header row, leaving more room for
  tasks. New task keeps one size in both layouts.
- Tasks run their agents as chats by default; set `[tasks] interface = "tui"`
  for terminals.
- A task's details and its agent sit side by side, at equal widths, from a 13"
  laptop's screen with the sidebar and task list shown.
- A task's terminal uses a smaller font than panes (80%, at least 10px unless
  panes are smaller), so more columns fit.

### Fixed

- A chat's "New messages" button goes away once you scroll back to the bottom,
  not only when clicked.
- Closing the overview no longer leaves the keyboard on nothing after the
  command palette, session switcher, or file browser was open
  ([#296](https://github.com/oodi-dev/oodi/pull/296)).
- The count of agents and tasks needing you shows again on the collapsed
  sidebar's Agents icon ([#297](https://github.com/oodi-dev/oodi/pull/297)).

## [0.0.241] - 2026-12-06

### Changed

- A chat's header wraps onto more rows instead of cutting off the model,
  effort, and mode menus, and the actions menu no longer repeats the effort.
  ([PR 291](https://github.com/oodi-dev/oodi/pull/291))

### Fixed

- A chat's message input keeps focus when the agent's turn ends, so you can
  type the next message without clicking it first.
  ([PR 290](https://github.com/oodi-dev/oodi/pull/290))

## [0.0.240] - 2026-12-06

### Changed

- The Tasks timeline shows one calendar day at a time, opening on the latest
  day with tasks, with buttons and Left and Right to page between days that
  have tasks. It replaces **Show _N_ older tasks**.
  ([PR 289](https://github.com/oodi-dev/oodi/pull/289))
- The Overview button moved from the sidebar to the phone dock; desktops
  keep the status bar's. The sidebar's items no longer shift when you switch
  between Panes and Agents.
- On wide screens, a task's details show the agent's terminal or chat beside
  them at full height, and only the details scroll. Narrower, the wheel over
  a task's chat scrolls the details until you click into it, as it already
  did over its terminal.
- The Tasks list renders finished tasks 20 at a time, adding more as you
  scroll, move past the last, or click Show more, so a long history no
  longer slows it down.

### Fixed

- The Tasks timeline is readable on phones: each task's title sits above a
  full-width bar, with no sideways scrolling. Active time collapses only as
  many idle spans as the width has room for, draws a break only on tasks that
  ran across it, and keeps time labels from overlapping.

## [0.0.239] - 2026-12-06

### Added

- The Tasks tab has a timeline: every task is a row of bars along one time
  axis, colored by role (planning, implementing, reviewing, fixing, checks,
  waiting for you, the merge queue), so you see where time went and how tasks
  overlap. Active time collapses idle spans; wall clock shows days. A task's
  details show its own row. The list and timeline also have a filter.
- Tasks can wait for other tasks: one with dependencies starts, from the
  base branch as it is then, once they are merged, and is listed as blocked
  until then. Each dependency says whether its cancellation cancels the task
  too or lets it start anyway. Pick them in the new task form, or use
  `oodi task create --after` and `oodi task deps`. Finished tasks have a
  **Duplicate** action that saves a new draft with their settings as they ran.
- Chats mark where the agent's context was cleared or compacted (Claude
  Code's `/clear` and `/compact`, or compaction when the context fills up)
  with a divider, and fade the messages above it, which the agent no longer
  sees. The pane prints it too.
- Ctrl+C in a chat's message box works as in agent terminal interfaces: it
  stops a turn, else clears the box, else, pressed twice, ends the chat and
  closes its pane. Ctrl+D in an empty box closes it too.
- Chats show how full the agent's context window is, as tokens and percent
  used, in their header and on their tile in agent view.
- Tasks keep what each step used: its time, active and waiting for you, and
  its agents' tokens, cost, and tool calls from telemetry, restarted attempts
  included. The task's details show them per step and in total, and `oodi
  task show` and the API return them.

### Changed

- Clicking a draft in the Tasks tab selects it, like any task, rather than
  opening the form; its details' **Edit draft** button opens it.
- Panes and Agents are top-level views, listed under **Views** in the side
  nav, where Agents counts the tasks and agents that need you. The Agents view
  replaces the agent view dialog, with Tasks as its first tab; its tabs and
  tasks have addresses (`/agents/tasks/<id>`), so back, forward, and reload
  work, and notifications about a task open it. `<prefix> + a` switches
  between the views, and terminals keep running behind Agents. The
  `agent-grid` action is now `agents`, a new `panes` action goes back, and
  `start-view = "agents"` opens Agents at `/`.
  ([PR 277](https://github.com/oodi-dev/oodi/pull/277))
- A task's description starts collapsed to its first line in the Tasks tab,
  with **Show more** to read the rest, so its steps stay in view.
  ([PR 270](https://github.com/oodi-dev/oodi/pull/270))
- Dialogs come in four fixed sizes, so none fills a desktop screen: the file
  browser, Git mode, process viewer, and popups are the largest, and tabbed
  dialogs keep their height when you switch tabs. The file browser's `m`
  fills the dialog with the preview rather than the screen, and Settings
  shows config.toml in a **Config file** tab instead of widening.
- The window grid is now the overview, a zoomed-out mode of the Panes view
  rather than a fullscreen dialog: `<prefix> + w`, the status bar's
  **Overview** button, or the side nav's **Overview** shrinks the shown window
  into its tile among recent windows, and picking one grows it back into the
  panes, keeping its terminals running. The `window-grid` action is now
  `overview`.
- A task's details show its agent in a terminal you can type in, instead of a
  read-only preview, so you can answer or steer it without leaving the
  Agents view. Above it are the agent's role, where it runs, **Fit to this
  screen**, and **Open in Panes**; tasks run as chats show the chat.

## [0.0.238] - 2026-12-05

### Added

- Chats get an effort menu beside the model menu, listing the efforts the
  model takes.
- **End the chat and close the pane** in a chat's menu.
- A started task can switch between manual and automatic merging, from its
  **Merging** row, `oodi task set-merge`, REST, or MCP. Switching to manual
  turns off a merge oodi already asked for.

### Changed

- Tasks list items show the task's repository before its branch, so tasks
  in different repositories can be told apart.
- The chat's message box sits flat, without a shadow, and **Show chat** on a
  pane has an opaque background.
- **Render LaTeX** left the chat's menu; the header's `∑` button stays in
  narrow panes too.
- The Tasks tab's live preview and agent view's pane mirrors keep a gutter
  around the terminal, like regular panes.
  ([PR 264](https://github.com/oodi-dev/oodi/pull/264))

### Fixed

- New chat's agent list no longer draws a focus ring around the selected
  agent.

## [0.0.237] - 2026-12-05

### Added

- Codex chats get the mode menu (Ask, Accept edits, Auto, Bypass
  permissions); a change applies from the next message, keeping the sandbox
  settings from your Codex config, and Resume keeps the chat's mode.
  ([PR 260](https://github.com/oodi-dev/oodi/pull/260))
- Tasks have an approval mode (**Approval mode** in the new task form,
  `--permissions`, `[tasks] permissions`, profiles), for their agents in
  terminals and chats, shown in the task's details.
  ([PR 260](https://github.com/oodi-dev/oodi/pull/260))
- Grok Build support: detection of its terminal interface, status hooks and
  the skill through `oodi skill setup`, usage through `oodi grok`, its plan
  limit in agent view, its models in the new task form, and Grok Build as a
  task agent (`grok`) and in chats (`grok agent stdio`).
  ([PR 261](https://github.com/oodi-dev/oodi/pull/261))

### Changed

- Chats and tasks default to `auto` permissions. `[tasks] permissions`
  replaces `chat-permissions`, and the approval flags are gone from the
  `[tasks] *-args` defaults: oodi adds each CLI's flags for the task's
  mode, and approval flags in them are a config error.
  ([PR 260](https://github.com/oodi-dev/oodi/pull/260))
- The chat message box is roomier, and groups of tool calls start expanded,
  each call still collapsed.
  ([PR 260](https://github.com/oodi-dev/oodi/pull/260))

## [0.0.236] - 2026-12-04

### Added

- Chats render `$…$` and `$$…$$` math with KaTeX, toggled per pane with
  `<prefix> + m` or the `∑` button in the chat's header.
  ([PR 257](https://github.com/oodi-dev/oodi/pull/257))
- An `auto` chat permission mode: each agent's own auto mode (Claude Code's
  `auto`, Codex's `--approve-for-me` reviewer, Antigravity CLI's `auto`).
  ([PR 259](https://github.com/oodi-dev/oodi/pull/259))

### Changed

- Tasks' chats default to `auto` permissions (`[tasks] chat-permissions`), as
  their terminal agents do, rather than `accept-edits`.
  ([PR 259](https://github.com/oodi-dev/oodi/pull/259))
- The experimental `oodi-orchestrate` skill is removed; tasks replace it.
  ([PR 258](https://github.com/oodi-dev/oodi/pull/258))

## [0.0.235] - 2026-12-04

### Added

- Chats: Claude Code, Codex, or Antigravity CLI run headless and shown over
  their pane as a conversation, with formatted replies, thinking, tool calls
  and diffs, the plan, and cards for permissions and questions. Start one
  with `<prefix> + A`, the command palette, or `oodi chat`; switch to the
  agent's terminal interface at any time. `read_chat` and `create_chat` over
  REST and MCP, and `send_prompt` sends a chat a message.
  ([PR 253](https://github.com/oodi-dev/oodi/pull/253))
- Tasks can run their agents as chats (**Agents run as**, `--interface chat`,
  `[tasks] interface`), with their own `chat-permissions`.
  ([PR 253](https://github.com/oodi-dev/oodi/pull/253))
- Show or hide the active pane's chat and start new chats from the status
  bar, narrow-window Tools menu, and phone dock. `<prefix> + A` and the
  palette's **New chat** list installed agents with the default first when
  available. `new-chat` replaces the per-agent actions.
  ([PR 256](https://github.com/oodi-dev/oodi/pull/256))

### Fixed

- Starting a chat or a task's agent in fish no longer shows cursor position
  replies like `^[[7;1R` in the pane or passes them to the agent.
  ([PR 255](https://github.com/oodi-dev/oodi/pull/255))

## [0.0.234] - 2026-12-04

### Added

- Draft tasks: saved and listed, but not run until you start them, and
  editable until then. Create one with **Save as draft**, `oodi task create
  --draft`, or `draft` over REST and MCP; agents in a task's panes may create
  drafts.
  ([#252](https://github.com/oodi-dev/oodi/pull/252))
- The native editor supports C# with Roslyn (`roslyn-ls`) when it is on
  `PATH`.
  ([#250](https://github.com/oodi-dev/oodi/pull/250))

### Changed

- Phones and narrow windows automatically fit the pane they show when it
  appears or the page becomes visible and focused again.
  ([#249](https://github.com/oodi-dev/oodi/pull/249))
- Task steps show their report's first line until expanded and display how
  long each step took.
  ([#247](https://github.com/oodi-dev/oodi/pull/247))

### Fixed

- oodi reconnects at once after you unlock your phone. It shows a small
  "Reconnecting…" note while you wait and opens a dialog if reconnecting
  takes a few seconds or an attempt fails while you're back in the app.
  ([#251](https://github.com/oodi-dev/oodi/pull/251))
- The Nix flake's `source` package builds with recent nixpkgs, which made it
  look for system zstd and AWS-LC libraries.
  ([#246](https://github.com/oodi-dev/oodi/pull/246))

## [0.0.233] - 2026-12-03

### Added

- The Nix flake's `source` package lets Home Manager build and run commits
  from `main` before release. Set `programs.oodi.package` to
  `inputs.oodi.packages.${pkgs.stdenv.hostPlatform.system}.source`.
  ([#244](https://github.com/oodi-dev/oodi/pull/244))
- `oodi --version` (`-V`) prints the version, as `oodi version` does.
  ([#244](https://github.com/oodi-dev/oodi/pull/244))
- Task profiles save a task's agents, review stages, questions, and merging,
  and optionally its repository and base branch, under a name. Pick one in the
  new task form to fill it in, or save the form's settings with **Save as
  profile**. Scripts and agents use them with `oodi task create --profile`,
  `oodi task profile`, the `profile` field of `POST /api/tasks` and
  `create_task`, `/api/task-profiles`, and the task profile MCP tools.
  ([PR 243](https://github.com/oodi-dev/oodi/pull/243))
- The agent view's Tasks tab selects the next or previous task with `Up` and
  `Down`, or `j` and `k`.
  ([#242](https://github.com/oodi-dev/oodi/pull/242))

## [0.0.232] - 2026-12-03

### Added

- GitLab and Gitea join GitHub: panes on their branches show the merge or
  pull request and CI status, with each forge's logo, and tasks open, check,
  and merge their pull requests there, through `glab` and `gt`. `[gitlab]` and
  `[gitea]` list self-hosted instances. The Health tab checks both CLIs.
  ([#237](https://github.com/oodi-dev/oodi/pull/237))
- Tasks can plan first: a planner reports a plan, which an optional plan
  reviewer checks and revises, or sends back to the planner to revise, and
  the implementer follows. Choose **Planner** as the implementer to have it
  implement its plan in its own session. Also `oodi task create --plan`,
  `--plan-review`, and `--implementer planner`.
  ([#236](https://github.com/oodi-dev/oodi/pull/236))
- Review stages can be added to an unfinished task with **Add review**, and
  removed before they start, without recreating it. A task ready to merge
  goes back to review. If oodi marked the pull request ready, it converts it
  to a draft until the added reviews finish. Also `oodi task add-review`
  and `remove-review`.
  ([#240](https://github.com/oodi-dev/oodi/pull/240))

### Changed

- A task's agent no longer notifies on its own while it works on a step, so a
  question or permission prompt notifies once, and routine turn ends not at
  all. The task's notification about an agent marks and opens its pane. An
  agent that stops on an error, such as a rate limit, is shown as an agent
  error, at error level, rather than reminded to report.
  ([#239](https://github.com/oodi-dev/oodi/pull/239),
  [#241](https://github.com/oodi-dev/oodi/pull/241))
- Settings put optional help in info tips beside field labels and add tips
  for options such as window sorting and wallpaper effects. Shader parameters,
  plan limits, passkeys, and the sandbox mount also have info tips.
  ([#235](https://github.com/oodi-dev/oodi/pull/235))
- The **New task** form shows each stage in its own color, as do the task's
  steps, grouped by stage. While agents work, the current step and the task's
  status move. ([#236](https://github.com/oodi-dev/oodi/pull/236))
- A task's steps end with its pull request's checks, showing how many have
  finished and which failed, and its merge; failed checks, their fix, and the
  next round each have their own step. Tasks running checks or merging have
  their own groups. **Ready to merge** holds tasks that wait for you to merge
  after checks pass or when there are no checks. Tasks without a pull request
  wait in **Ready to clean up**. ([#238](https://github.com/oodi-dev/oodi/pull/238))
- Steps show the models reported in the agent's telemetry for each step.
  ([#238](https://github.com/oodi-dev/oodi/pull/238))

## [0.0.231] - 2026-12-03

### Added

- Create, follow, and manage tasks from the shell (`oodi task create`,
  `list`, `show`, `wait`, `cancel`, and more), the REST API, and MCP. The
  oodi skill teaches agents how. A task's own agents can't create tasks.
  ([#232](https://github.com/oodi-dev/oodi/pull/232))

### Changed

- A task's live preview sizes the pane to its box while shown in the focused
  client, and returns the size to the previous client when closed. Another
  client can take the size back with **Fit to this screen**, a click, or
  typing. ([#233](https://github.com/oodi-dev/oodi/pull/233))

### Fixed

- A task whose pull request conflicts with its base no longer fails to
  merge: the implementer merges the base in and resolves the conflicts.
  ([#234](https://github.com/oodi-dev/oodi/pull/234))

## [0.0.230] - 2026-12-02

### Added

- Tasks, a new tab in the agent view: give a task to an implementer agent,
  which works in a new worktree and window, have review stages check it one
  at a time, and get a pull request that merges when you say or once checks
  pass, then cleans up after itself. The implementer can review its own work,
  and you choose which agents ask you questions and which decide themselves.
  Tasks waiting for an answer are marked and notify you, and a click shows the
  agent's pane. ([#228](https://github.com/oodi-dev/oodi/pull/228),
  [#229](https://github.com/oodi-dev/oodi/pull/229))
- The key bar on touch screens, and the keys panel on phones, have an Enter
  key, to confirm agent prompts without opening the keyboard.
  ([#230](https://github.com/oodi-dev/oodi/pull/230))

### Fixed

- A language server's question, such as nil's offer to fetch flake inputs
  after `nix flake update`, waits for the native editor to show one of its
  files in the active pane, rather than coming up over a terminal.
  ([#227](https://github.com/oodi-dev/oodi/pull/227))
- The touch key bar's keys reach `oodi pick`, `confirm`, and `input` with the
  on-screen keyboard hidden, and the native editor's panels, Vim prompt, and
  go-to-line dialog. ([#230](https://github.com/oodi-dev/oodi/pull/230))

## [0.0.229] - 2026-12-01

### Changed

- Language servers that leave out `textDocumentSync` no longer get document
  notifications from the native editor, as the LSP spec says; they used to get
  the full text. ([#219](https://github.com/oodi-dev/oodi/pull/219))

### Fixed

- The native editor sends language servers only the document notifications
  they ask for, so nil no longer crashes on save notifications.
  ([#219](https://github.com/oodi-dev/oodi/pull/219))

## [0.0.228] - 2026-12-01

### Added

- Agent view's session menu counts each session's agents by state, such as
  "(1 done, 2 working)". ([#217](https://github.com/oodi-dev/oodi/pull/217))

### Changed

- Windows are listed and numbered in creation order by default, as in tmux;
  set `window-sort = "alphabetical"` for the old order.
  ([#218](https://github.com/oodi-dev/oodi/pull/218))

## [0.0.227] - 2026-11-30

### Added

- Agent view can list one session's agents: pick it in the menu above the
  list, or press `s` to step through sessions. Each client remembers the
  choice. ([#216](https://github.com/oodi-dev/oodi/pull/216))
- The About oodi button shows a dot when a newer release is available, and
  About marks the version with a check when it is up to date or an arrow when
  it isn't. ([#212](https://github.com/oodi-dev/oodi/pull/212))
- An experimental `oodi-orchestrate` skill has your agent run each task in its own
  worktree and window, with one agent opening a pull request and another
  reviewing it; the agents, models, and effort are parameters.
  ([#213](https://github.com/oodi-dev/oodi/pull/213))

### Changed

- The status bar's CPU, memory, disk, and network meters show their details
  in tooltips that appear right away, instead of the browser's slow native
  ones. ([#212](https://github.com/oodi-dev/oodi/pull/212))

## [0.0.226] - 2026-11-27

### Changed

- In the side nav (not the drawer on narrow screens), the Workspace items
  stay in place while the session list scrolls, unless that would leave the
  list too little room, and the list's edges fade where more sessions are out
  of view, instead of the collapsed rail showing a scrollbar. ([#211](https://github.com/oodi-dev/oodi/pull/211))

### Fixed

- After the computer sleeps or the network drops, tabs reconnect as soon as
  the network is back instead of after many seconds. ([#210](https://github.com/oodi-dev/oodi/pull/210))

## [0.0.225] - 2026-11-27

### Changed

- The "Fit to this screen" button is mostly opaque and blurs what is behind
  it, so terminal text doesn't show through. ([#209](https://github.com/oodi-dev/oodi/pull/209))

### Fixed

- On touch screens, a hidden native editor no longer leaves its tabs' close
  buttons over the pane. ([#208](https://github.com/oodi-dev/oodi/pull/208))

## [0.0.224] - 2026-11-27

### Added

- The status bar's sandbox button shows a dot for the Multipass sandbox's
  health while a session uses it: green when it answers, yellow while it
  starts, gray when stopped, and red when it doesn't answer although
  Multipass says it runs. A sandbox that doesn't answer can be force
  stopped from it. ([#206](https://github.com/oodi-dev/oodi/pull/206))
- The tailnet button's popover can copy a one-time sign-in link, to sign
  in another computer without the access token. Pairing links now open a
  page with a **Sign in** button, so link previews and scanners can't use
  the code up.
  ([#207](https://github.com/oodi-dev/oodi/pull/207))

### Fixed

- A sandboxed pane says when it waits for the sandbox to answer, no longer
  echoes keys typed meanwhile, and keeps its error shown until Enter is
  pressed after it. When the sandbox crashed but Multipass still says it
  runs, the error says how to recover. ([#206](https://github.com/oodi-dev/oodi/pull/206))

## [0.0.223] - 2026-11-27

### Changed

- Phones, in portrait and landscape, replace the key bar, status bar, and top
  bar with large buttons below the terminal: keys, hide keyboard, command
  palette, agent view, session switcher, editor, file browser, Git mode,
  process viewer, the sessions menu, and the tailnet and sandbox status. A window shows its active pane, with a map of
  its panes beside the buttons to switch panes with a tap. On other narrow
  screens, the status bar's session button opens the sessions list and its
  tools are one **…** menu. ([#205](https://github.com/oodi-dev/oodi/pull/205))

### Fixed

- Native editor diagnostics from servers that don't report a document version,
  like Harper, no longer land a few characters off after an edit. ([#204](https://github.com/oodi-dev/oodi/pull/204))

## [0.0.222] - 2026-11-24

### Added

- Agent view's `b` sends one prompt to several agents at once. ([#203](https://github.com/oodi-dev/oodi/pull/203))
- The native editor soft-wraps long lines; `[native-editor] soft-wrap = false`,
  also in Settings as **Soft wrap**, turns it off. ([#202](https://github.com/oodi-dev/oodi/pull/202))

### Fixed

- The key help's editor tab lists the Vim commands `:bn`, `:bp`, `:copen`,
  `:cclose`, `:cw`, `:lopen`, `:lclose`, and `:lw`. ([#202](https://github.com/oodi-dev/oodi/pull/202))

## [0.0.221] - 2026-11-24

### Added

- The native editor's problems list can show only the shown file's
  problems: `f` or the header's toggle, the `editor-file-problems` action,
  and `:lopen`, `:lclose`, and `:lwindow` in Vim mode. ([#200](https://github.com/oodi-dev/oodi/pull/200))
- Closing the other files in the native editor: a tab's right-click menu,
  the `editor-close-others` action, and `:BufOnly` in Vim mode. ([#200](https://github.com/oodi-dev/oodi/pull/200))
- `Tab` completes command names on the native editor's Vim `:` line. ([#200](https://github.com/oodi-dev/oodi/pull/200))

### Changed

- rumdl no longer reports lines over 80 columns (MD013) in the native
  editor. ([#201](https://github.com/oodi-dev/oodi/pull/201))

### Fixed

- Formatting in the native editor no longer moves the cursor to the start
  of the file, or piles diagnostics at its end, when a formatter replaces the
  whole file (rumdl). ([#200](https://github.com/oodi-dev/oodi/pull/200))
- A line's diagnostics shown from the keyboard scroll instead of spilling
  past the tooltip. ([#200](https://github.com/oodi-dev/oodi/pull/200))

## [0.0.220] - 2026-11-23

### Added

- Markdown language servers in the native editor: rumdl (linting,
  formatting, links, and headings) and harper-ls (spelling and grammar),
  each used when installed. rumdl ignores its config files, which can run
  commands. ([#198](https://github.com/oodi-dev/oodi/pull/198))
- A problems list in the native editor: every file's diagnostics, errors
  first. `Mod-Shift-M` shows or hides it, as do `:copen` and `:cclose` in Vim
  mode.
  ([#199](https://github.com/oodi-dev/oodi/pull/199))

## [0.0.219] - 2026-11-23

### Added

- Keys for the native editor's next and previous file: `Alt-PageDown` and
  `Alt-PageUp`, VS Code's in the desktop app, and `gt`/`gT`, `]b`/`[b`,
  `:bn`, and `:bp` in Vim mode.
  ([#197](https://github.com/oodi-dev/oodi/pull/197))

### Fixed

- Reopening Git mode no longer briefly shows the last status, or drops popup
  keys like `%` typed before the new status loads.
  ([#196](https://github.com/oodi-dev/oodi/pull/196))

## [0.0.218] - 2026-11-22

### Changed

- The native editor's find and replace (`Mod-f`) uses oodi's own controls,
  with toggles for case, whole words, and regular expressions; `Alt-Enter`
  selects every match and `Mod-Alt-Enter` replaces them all.
  ([#193](https://github.com/oodi-dev/oodi/pull/193))

### Fixed

- Holding Cmd (Ctrl outside macOS) over a link a program prints, as Claude
  Code does, shows the pointer and underline.
  ([#192](https://github.com/oodi-dev/oodi/pull/192))
- Language servers whose prompts need their answer's details, like nil's
  offer to fetch missing flake inputs, ask in the native editor instead of
  warning that the client can't confirm.
  ([#195](https://github.com/oodi-dev/oodi/pull/195))

## [0.0.217] - 2026-11-22

### Added

- The status bar shows the free space on the server's home volume beside
  memory. ([#191](https://github.com/oodi-dev/oodi/pull/191))

### Changed

- The key help (`<prefix> + ?`) has tabs: the prefix's key bindings, the
  VS Code-style shortcuts, and the native editor's keys.
  ([#189](https://github.com/oodi-dev/oodi/pull/189))

### Fixed

- Window grid panes have rounded corners and a gap between them, as in the
  session switcher, and the status bar's critical CPU and memory levels use
  the color scheme's red.
  ([#190](https://github.com/oodi-dev/oodi/pull/190))
- Color schemes may use three-digit colors (`#a24`); high CPU load no longer
  stays yellow with them.
  ([#190](https://github.com/oodi-dev/oodi/pull/190))

## [0.0.216] - 2026-11-21

### Added

- Antigravity CLI (`agy`) gets what Claude Code and Codex have: `oodi skill
setup` installs its status hooks, the oodi skill, and the hook that tells
  it its pane, and agent view's Usage tab shows its plan limits. The About
  dialog's Health tab lists it.
  ([#188](https://github.com/oodi-dev/oodi/pull/188))
- The About dialog's Health tab shows each check as it finishes, instead of
  waiting for the slowest.
  ([#188](https://github.com/oodi-dev/oodi/pull/188))
- `Cmd+Shift+P` (`Ctrl+Shift+P` on Windows and Linux) opens the command
  palette, as in VS Code.
  ([#182](https://github.com/oodi-dev/oodi/pull/182))
- More VS Code keys work without the prefix: `Cmd+P` quick open,
  `Cmd+Shift+E` the file browser, `Ctrl+Shift+G` Git mode, ``Ctrl+Shift+` ``
  a new window, and `Cmd+,` settings; in a terminal, `Cmd+F` searches and
  `Cmd+\` splits. On Windows and Linux, the `Ctrl+Shift` keys and `Ctrl+,`
  work, and `Ctrl+Shift+5` splits. `vscode-keys = false` turns them off.
  ([#187](https://github.com/oodi-dev/oodi/pull/187))
- Panes grow and shrink into place when they split, close, or change layout.
  The programs in them resize once, at the start, so prompts don't flicker.
  ([#182](https://github.com/oodi-dev/oodi/pull/182))
- `oodi events` prints server events as they happen: sessions, windows, and
  panes created, renamed, selected, or closed, agent state changes,
  notifications, and widgets and popups, one line each or as JSON with
  `--json`. `GET /api/events` streams the same.
  ([#185](https://github.com/oodi-dev/oodi/pull/185))
- `oodi skill setup` sets up Claude Code, Codex, and Gemini CLI: the hooks
  that report their state, and for Claude Code and Codex a skill that teaches
  them the oodi CLI and a hook that tells them which pane they run in. The
  skill and that hook take their text from the installed oodi, so upgrading
  it updates them. `oodi skill show` prints the guide.
  ([#185](https://github.com/oodi-dev/oodi/pull/185))
- `new-window` and `split-window` run a command in the new pane, and with
  `--wait` exit with its status; `--keep-open` keeps the pane and its output
  after the command exits. `oodi wait-exit` waits for any pane's program to
  exit and exits with its status. REST and MCP get the same, through
  `command` and `keep_open` and `GET /api/panes/{id}/exit` or
  `wait_for_exit`. ([#183](https://github.com/oodi-dev/oodi/pull/183))
- Settings' **Show TOML** panel can show the settings as Home Manager's
  `programs.oodi.settings` in Nix, ready to paste.
  ([#180](https://github.com/oodi-dev/oodi/pull/180))
- `[native-editor] virtual-text`, also in Settings as **Inline diagnostics**,
  shows each line's diagnostic at the end of the line.
  ([#181](https://github.com/oodi-dev/oodi/pull/181))
- `oodi forward` forwards a TCP port that a pane's program listens on, such
  as a dev server, to a local port on your computer.
  ([#184](https://github.com/oodi-dev/oodi/pull/184))

### Changed

- Panes, and the editors and browser shown over them, have rounded corners
  and a small gap between them and around the pane area.
  ([#182](https://github.com/oodi-dev/oodi/pull/182))
- Agent view matches the rounded panes: its live panes have rounded corners,
  and the agent list has no divider and lines up with the title and tabs.
  ([#186](https://github.com/oodi-dev/oodi/pull/186))
- `oodi install-claude-code-hooks`, `install-codex-hooks`, and
  `install-gemini-cli-hooks` are replaced by `oodi skill setup`, which
  installs the same hooks and can also show and remove them.
  ([#185](https://github.com/oodi-dev/oodi/pull/185))
- Python files in the native editor get ty and ruff instead of pyright, so
  formatting works: ruff formats and lints, ty checks types.
  ([#181](https://github.com/oodi-dev/oodi/pull/181))
- A native editor file with several language servers gets features from all
  of them: diagnostics, code actions, hovers, inlay hints, code lenses, and
  completions from each, and formatting and the rest from the first that can.
  Before, only the first server was used.
  ([#181](https://github.com/oodi-dev/oodi/pull/181))
- The native editor's close button is on each tab, so inactive tabs close
  too; a middle click or `Delete` on a focused tab closes a tab as well.
  ([#181](https://github.com/oodi-dev/oodi/pull/181))
- **Show TOML** shows the whole file Save would write, keeping settings the
  dialog doesn't have. It no longer adds `allow-transparency = false` when you
  add a wallpaper without touching the setting.
  ([#180](https://github.com/oodi-dev/oodi/pull/180))

### Fixed

- `oodi skill setup` no longer sets up Gemini CLI when only Antigravity CLI,
  which shares its `~/.gemini` directory, is installed.
  ([#188](https://github.com/oodi-dev/oodi/pull/188))

## [0.0.215] - 2026-11-20

### Added

- `popup-opacity` and `popup-blur` set the native editor's popups (completions,
  hovers, pickers); `popup-blur` also blurs behind Neovim floats. Popups are
  now 85% opaque, up from 50%.
  ([#178](https://github.com/oodi-dev/oodi/pull/178))
- The native editor's status line marks each language server with a dot:
  green when ready, pulsing while starting or working, yellow when not
  responding, red when it failed. A server silent for its `timeout`
  (`[language-server.NAME]`, default 20 s) while starting now fails instead
  of starting forever.
  ([#178](https://github.com/oodi-dev/oodi/pull/178))
- Settings has a search field that finds settings across all tabs. Typing
  anywhere in the dialog starts a search.
  ([#179](https://github.com/oodi-dev/oodi/pull/179))
- `toolbar-opacity`, `toolbar-blur`, and `toolbar-saturate` set the side bar
  and status bar's background, blur, and saturation, with sliders in
  Settings → Effects.
  ([#179](https://github.com/oodi-dev/oodi/pull/179))

### Changed

- Settings no longer blurs or dims the app behind it, so changes preview
  unobscured; the "Clear background" switch is gone.
  ([#179](https://github.com/oodi-dev/oodi/pull/179))

### Fixed

- Agent view shows live panes of mixed heights as large as they fit, and when
  they can't fit, scrolls back to the first row instead of cutting off its top.
  ([#186](https://github.com/oodi-dev/oodi/pull/186))
- A new pane no longer flashes an opaque background and "Connecting…" while
  it connects. The label shows only when connecting takes over a second.
  ([#182](https://github.com/oodi-dev/oodi/pull/182))
- Dragging a pane divider no longer makes the shell prompt flicker: terminals
  resize once, when the divider is released, and the layout no longer jumps
  back while the server confirms it.
  ([#182](https://github.com/oodi-dev/oodi/pull/182))
- The process viewer's port list shows a port's addresses one per line and
  never breaks one mid-address. Short columns fit their values; long
  addresses and process names end in an ellipsis, with the full text on hover.
  A list wider than its panel scrolls sideways with the arrow keys; `h` and
  `l` still fold and unfold.
  ([#179](https://github.com/oodi-dev/oodi/pull/179))
- The TOML Settings shows no longer writes `editor = "native"`, the
  default, or leaves out `editor = "neovim"`.
  ([#179](https://github.com/oodi-dev/oodi/pull/179))
- A native editor tab whose language server crashed while starting gets its
  features once the server restarts, without a reload.
  ([#178](https://github.com/oodi-dev/oodi/pull/178))
- The native editor highlights Python stubs (`.pyi`), JSONC with comments,
  zsh files, shell startup files (`.bashrc`, `.zshrc`, …), `.gitconfig`,
  `Cargo.lock`, and `flake.lock`; file previews highlight these too, as well
  as `.mts`, `.cts`, `.htm`, LESS, and more C++ extensions.
  ([#177](https://github.com/oodi-dev/oodi/pull/177))

## [0.0.214] - 2026-11-19

### Added

- A **waiting** agent state: an agent at its prompt with background shells or
  monitors, which resumes by itself once they end, shows `waiting on 1 shell`
  instead of `working · 1 shell` or `idle · 1 shell`. `oodi wait` and
  `wait_for_agent` keep waiting through it, and its "Done" notification is
  held until the turn it resumes notifies instead.
  ([#176](https://github.com/oodi-dev/oodi/pull/176))

## [0.0.213] - 2026-11-19

### Added

- `Ctrl-n` and `Ctrl-p` (as in Vim) and `Ctrl-j` and `Ctrl-k` (as in fzf,
  for browsers that keep `Ctrl-n`) move through the native editor's
  completions, quick open, and other pickers.
  ([#174](https://github.com/oodi-dev/oodi/pull/174))

### Changed

- Searches and filters use smart case, as pane search already did: a query
  with an uppercase letter matches case, any other ignores it. This covers the
  file browser's search and filters, Git mode, quick open and the native
  editor's pickers, the session switcher, the command palette, the process
  viewer, and `oodi pick` menus. Content search used to always match case.
  ([#175](https://github.com/oodi-dev/oodi/pull/175))

- The native editor's completions use the editor's font and show a colored
  icon for each kind (field, struct, module, …), the ones the Neovim surface
  shows, instead of CodeMirror's symbols, which gave fields and properties an
  empty-looking square.
  ([#174](https://github.com/oodi-dev/oodi/pull/174))

## [0.0.212] - 2026-11-19

### Added

- An [API reference](https://oodi-dev.github.io/oodi/automation/api/) for the
  REST API, generated from its OpenAPI document, which servers serve at
  `/api/openapi.json`.
  ([#171](https://github.com/oodi-dev/oodi/pull/171))
- The key help (`<prefix> + ?`) lists the native editor's keys, and the
  command palette shows them beside each editor command, for Vim mode and
  your own mappings too.
  ([#173](https://github.com/oodi-dev/oodi/pull/173))

### Changed

- The native editor's popups (quick open, pickers, completions, hovers, the
  which-key popup, and Vim's `:` and `/` lines) are translucent and blur the
  text behind them, which they now float over.
  ([#172](https://github.com/oodi-dev/oodi/pull/172))
- Completion signatures are highlighted in the file's language.
  ([#172](https://github.com/oodi-dev/oodi/pull/172))

### Fixed

- Vim's cursor in the native editor keeps its full height while a `:` or `/`
  line is open. ([#172](https://github.com/oodi-dev/oodi/pull/172))

## [0.0.211] - 2026-11-18

### Added

- Vim mode in the native editor has Neovim's language server mappings (`grn`,
  `gra`, `grr`, `gri`, `grt`, `grx`, `gO`, `K`, `]d`),
  `gd`, `gD`, `gW`, `gq` formatting through the server, and `<leader>f`.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))
- A `<leader>` (Space by default) and your own Vim mappings to any action or
  keys, in `[native-editor.vim-keys]`.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))
- A which-key popup lists the keys that can follow a pending prefix, in Vim
  mode and after VS Code's `Mod+K` chords. The status line shows pending keys.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))
- Go back and forward across files: `Ctrl+O` / `Ctrl+I` in Vim mode, VS Code's
  keys otherwise.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))
- More of VS Code's keys in the native editor: `Mod+K` chords for hover,
  formatting, and folding, `Shift+F8`, expand and shrink selection,
  `Ctrl+G`, `Mod+Shift+Enter`, `Mod+F2`, and, in the desktop app, `Mod+T` and
  `Mod+W`.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))
- `editor-*` actions for definitions, references, rename, hover, formatting,
  code lenses, diagnostics, folding, and going back and forward.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))

### Changed

- The native editor's Vim hunk mappings start with the leader, Space, instead
  of `\`.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))
- In the macOS desktop app, Close Window is `Cmd+Shift+W`: `Cmd+W` closes the
  native editor's file, and the window elsewhere.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))
- Language servers' output, starts, and exits go to `lsp.log.YYYY-MM-DD`
  beside oodi's own log (the last 14 are kept), rather than to `oodi.log`
  at the `debug` level only.
  ([#168](https://github.com/oodi-dev/oodi/pull/168))

### Fixed

- An agent notification's **View pane** button closes its toast.
  ([#170](https://github.com/oodi-dev/oodi/pull/170))
- Option chords in the native editor on macOS, such as `Shift+Option+F` to
  format.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))
- Vim's `gg` and `G` after switching files in the native editor.
  ([#169](https://github.com/oodi-dev/oodi/pull/169))

## [0.0.210] - 2026-11-18

### Added

- The desktop app upgrades a desktop server kept running after it quits:
  when the app is newer, the server's card in the picker shows **Upgrade**,
  which moves it to the app's version in place, keeping its shells when the
  versions are compatible.
  ([#166](https://github.com/oodi-dev/oodi/pull/166))

### Changed

- The Homebrew tap moved to `oodi-dev/tap`: `brew install oodi-dev/tap/oodi`.
  Existing `buntec/oodi` taps keep updating.
  ([#164](https://github.com/oodi-dev/oodi/pull/164))
- The status bar shows a button for the configured editor only, not one for
  each editor the server can run; the palette's `editor-*` actions still
  toggle the others.
  ([#165](https://github.com/oodi-dev/oodi/pull/165))

### Fixed

- Markdown previews show images in a paragraph, such as badges, on one line,
  as GitHub does, rather than one per line.
  ([#164](https://github.com/oodi-dev/oodi/pull/164))

## [0.0.209] - 2026-11-18

### Added

- A key overlay that shows pressed keys and the key bindings they ran, for
  recording demos. It is off by default; the status bar's keyboard button
  turns it on. Keys typed at a password prompt are hidden.
  ([#160](https://github.com/oodi-dev/oodi/pull/160))
- Justfile support in the native editor: syntax highlighting, with recipe
  bodies highlighted as shell, and just-lsp as a built-in language server.
  ([#161](https://github.com/oodi-dev/oodi/pull/161))

### Changed

- A `[[language]]` table's `file-types` are extensions only; whole file names,
  such as `Makefile`, go in `file-names` and match ignoring case.
  ([#161](https://github.com/oodi-dev/oodi/pull/161))
- The agent view shows agent logos in their brand colors instead of gray.
  ([#163](https://github.com/oodi-dev/oodi/pull/163))

## [0.0.208] - 2026-11-18

### Added

- A documentation site with a desktop walkthrough and references for commands
  and configuration. ([#135](https://github.com/oodi-dev/oodi/pull/135))
- The desktop app puts its bundled `oodi` command on `PATH`: on macOS through
  **oodi → Install Command-Line Tool…**, on Windows from the installer.
  ([#152](https://github.com/oodi-dev/oodi/pull/152))
- Nix syntax highlighting in the native editor.
  ([#151](https://github.com/oodi-dev/oodi/pull/151))

### Changed

- The agent view groups agents by state, most urgent first, and shows what
  each is asking, how long it has waited, and its branch. Clicking an agent
  goes to its pane; live tiles are shown only through the eye button.
  ([#155](https://github.com/oodi-dev/oodi/pull/155))

### Fixed

- `<prefix> + [` opens the pane's capture in the `editor` setting's editor
  over the pane, or `$EDITOR` in a popup with `editor = "pane"`, rather than
  typing a command into the pane, so it works in agent panes and other
  programs. ([#158](https://github.com/oodi-dev/oodi/pull/158))
- GitHub status finds pull requests for branches pushed to a URL and for
  renamed fork checkouts. ([#149](https://github.com/oodi-dev/oodi/pull/149))

## [0.0.207] - 2026-11-17

### Added

- **A native editor**, now the default for `<prefix> + e`: shared live between
  clients, with language servers, quick open, Vim mode, and Git signs.
  ([#134](https://github.com/oodi-dev/oodi/pull/134), [#137](https://github.com/oodi-dev/oodi/pull/137), [#138](https://github.com/oodi-dev/oodi/pull/138), [#143](https://github.com/oodi-dev/oodi/pull/143),
  [#145](https://github.com/oodi-dev/oodi/pull/145))
- `oodi upgrade` keeps the native editor's unsaved buffers.
  ([#136](https://github.com/oodi-dev/oodi/pull/136))
- A **Fit to this screen** button on a pane that another client sized larger.
  ([#147](https://github.com/oodi-dev/oodi/pull/147))
- Links in notification toasts open. ([#146](https://github.com/oodi-dev/oodi/pull/146))

### Changed

- `editor` defaults to `native` instead of `neovim`.

### Fixed

- Dictation on iOS. ([#148](https://github.com/oodi-dev/oodi/pull/148))

## [0.0.206] - 2026-11-16

### Added

- **Popups.** `oodi popup` runs a program in a terminal over its pane and
  closes it when the program exits; `[[popup]]` binds one to a key.
  ([#131](https://github.com/oodi-dev/oodi/pull/131))
- **Agent state from OSC 7501.** Programs can report their own state with
  program status records. ([#132](https://github.com/oodi-dev/oodi/pull/132))
- A menu to shut down the editors, and drag and drop in the desktop app.
  ([#129](https://github.com/oodi-dev/oodi/pull/129))

### Changed

- The desktop picker's color scheme matches its window or the system.
  ([#128](https://github.com/oodi-dev/oodi/pull/128))

### Fixed

- VS Code's lifecycle, settings sharing, and the window files open in.
  ([#130](https://github.com/oodi-dev/oodi/pull/130))
- Unrendered tiles no longer break the agent view's layout.
  ([#127](https://github.com/oodi-dev/oodi/pull/127))
- Windows builds no longer include Unix-only upgrade and VS Code items.
  ([#133](https://github.com/oodi-dev/oodi/pull/133))

## [0.0.205] - 2026-11-15

### Added

- Sign up for oodi connect with an invite code.
  ([#124](https://github.com/oodi-dev/oodi/pull/124))

### Changed

- The sign-in page points to enrolling when no passkey exists.
  ([#125](https://github.com/oodi-dev/oodi/pull/125))

## [0.0.204] - 2026-11-15

### Added

- **oodi connect**, in progress: a tunnel to a relay, passkey sign-in, machine
  certificates, and its status and passkeys in Settings.
  ([#115](https://github.com/oodi-dev/oodi/pull/115),
  [#117](https://github.com/oodi-dev/oodi/pull/117),
  [#119](https://github.com/oodi-dev/oodi/pull/119),
  [#122](https://github.com/oodi-dev/oodi/pull/122))
- Starfish, jellyfish, and seahorses in the aquarium wallpaper.
  ([#113](https://github.com/oodi-dev/oodi/pull/113))

### Changed

- Splitting a zoomed pane unzooms it.
  ([#121](https://github.com/oodi-dev/oodi/pull/121))
- Embedded assets are cached and compressed.
  ([#112](https://github.com/oodi-dev/oodi/pull/112))
- The access token is never accepted over a relay.
  ([#116](https://github.com/oodi-dev/oodi/pull/116))

## [0.0.203] - 2026-11-14

### Added

- Color pickers on Settings' color fields.
  ([#107](https://github.com/oodi-dev/oodi/pull/107))
- A pixel-art aquarium wallpaper shader.
  ([#108](https://github.com/oodi-dev/oodi/pull/108))

## [0.0.202] - 2026-11-13

### Added

- Several desktop app windows.
  ([#105](https://github.com/oodi-dev/oodi/pull/105))

## [0.0.201] - 2026-11-13

### Added

- Settings' Save writes to `config.toml`.
  ([#104](https://github.com/oodi-dev/oodi/pull/104))

### Changed

- Toasts with an action stay until dismissed.
  ([#103](https://github.com/oodi-dev/oodi/pull/103))

## [0.0.200] - 2026-11-12

### Changed

- The GitHub badge shows for every branch on GitHub, with or without a pull
  request. ([#102](https://github.com/oodi-dev/oodi/pull/102))

## [0.0.199] - 2026-11-12

### Added

- Pull request and CI status in the pane corner.
  ([#100](https://github.com/oodi-dev/oodi/pull/100))
- Local and remote branches side by side in the branch popup.
  ([#101](https://github.com/oodi-dev/oodi/pull/101))

## [0.0.198] - 2026-11-10

### Added

- **Sandboxed sessions** in a shared Multipass instance.
  ([#98](https://github.com/oodi-dev/oodi/pull/98))
- A kill button and tooltips in the agent view.
  ([#99](https://github.com/oodi-dev/oodi/pull/99))

## [0.0.197] - 2026-11-09

### Added

- Claude Code's background shells and monitors in agent status.
  ([#97](https://github.com/oodi-dev/oodi/pull/97))
