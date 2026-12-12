# AGENTS.md

This file provides guidance to AI agents when working with code in this repository.

## What this is

oodi is a browser-based tmux. A Rust/axum backend owns real PTYs and the
session/window/pane tree; a React + TypeScript frontend renders panes with
wterm (`@wterm/dom`, a DOM renderer) on libghostty compiled to WASM
(`@wterm/ghostty`). The same authenticated server also
provides a file/Git browser, REST API, and MCP server for automation.

## Commands

The `justfile` is the source of truth (`just` lists all recipes). Common ones:

- `just dev` — run backend (port 8044) and frontend (Vite, port 5173) together. **Develop against http://localhost:5173**; Vite proxies `/ws`, `/api`, and `/wallpaper` to 8044. Development uses `--profile dev` to isolate saved sessions and access credentials. The dev backend uses 8044 (not the production default 8004) so it doesn't collide with a running production/service instance; the port lives in the `dev_port` justfile var and is mirrored in `vite.config.ts`.
- `just dev-tailscale` — `just dev`, also served at `https://<machine>.<tailnet>.ts.net:5173` through Tailscale Serve, for testing on phones (`frontend/dev-tailscale.ts`). It uses a random token and prints a one-time pairing link and its QR code (Enter prints another). It reuses only a tailnet-only route to Vite, refuses any other use of the port or Funnel, and removes only the route it made, if unchanged.
- `just dev-backend` / `just dev-frontend` — run one side only.
- `just setup` — install frontend dependencies and fetch Rust dependencies.
- `just check` — `cargo check` + `tsc --noEmit` (fast, run this before claiming a change compiles).
- `just lint` — `cargo clippy --all-targets -- -D warnings` (warnings are errors, tests included).
- `just build` — production build: frontend → `frontend/dist`, then `cargo build --release`.
- `just run` — release binary serving the built frontend.
- `just install` — production build + `cargo install --path .`
- `just vm <cmd>` — Ubuntu VM via Multipass (`scripts/vm.sh`, whose cloud-init runs `extras/image`'s scripts) for Linux testing and clean demos. `up` creates it; `deploy` builds this working tree in the VM, `release [TAG]` installs a release binary, and both (re)start oodi as a systemd user service on `0.0.0.0:8004` (in-place `oodi upgrade` when running); `info` prints the host-reachable URL and token; `shell`, `stop`, `delete`.
- `just image ARCH [OODI]` — the agent VM image (`extras/image/build.sh`): Packer's QEMU builder boots the Ubuntu cloud image, runs `provision.sh`, `provision-image.sh` (Chromium deb, openvscode-server, Tailscale, oodi from a binary or release tag, `oodi-firstboot.service`), and `clean-image.sh`, and writes a compressed qcow2 to `target/image`. `release.yml`'s `image` job builds both after `release` and uploads them to the release (a manual run keeps artifacts). KVM or HVF when ARCH is the host's, else emulated. `firstboot.sh` installs the agents and oodi's user service on `0.0.0.0:8004` and prints the URL and token; `/etc/oodi/firstboot.disabled`, which the sandbox's and `vm.sh`'s cloud-inits write, turns it off.
- `just fmt` (alias `just format`) — format the whole codebase (`cargo fmt` + prettier). **Always run this before committing.**
- `just nix-frontend-deps` — regenerate `nix/frontend-deps.nix` (bun2nix) after `frontend/bun.lock` changes; CI fails when it is stale. The flake's `source` package (`nix/source-package.nix`) builds oodi from the checkout with it: the frontend in its own derivation, then Cargo with `OODI_PREBUILT_FRONTEND` set, which makes `build.rs` use that `frontend/dist` instead of running Bun.

`just test` runs the Rust regression suite. `just protocol` regenerates the frontend
wire types and the REST API's OpenAPI document (`docs/public/openapi.json`); the
tests reject stale generated files. `just check` and `just lint`
remain required compilation/lint checks. `just test-browser` runs
`frontend/reliability-test.ts`, which exercises authentication, origin rejection,
reconnect/replay, config updates, correlated command errors, and multiple viewers,
followed by upgrade, Astryx interaction, theme, Git, and mobile (WebKit) checks
(`just test-nvim-browser` covers the Neovim surface, `just test-fish-browser` the fish integration; `just test-shader-browser`,
run on demand, the shader wallpapers). `frontend/browser-test-stack.ts`
gives each file a fresh stack (debug backend and Vite on free ports, a random token,
`/bin/sh`, temporary XDG and Git config), so a running `just dev`, user config, and
repo state don't affect it; failures keep the stack logs (CI uploads them).
On macOS it keeps the display awake (`caffeinate`): WebKit can't click while
it sleeps.
Files run up to 4 at once by core count (`--jobs N`, 1 in CI, where the job is
split into four `--shard I/N` jobs instead), with Vite's dependency cache built
first (`vite optimize`) so concurrent stacks don't race to build it, and output
printed per file as it ends. Stacks put a fake
`multipass` (`frontend/test-bin`) first on the server's `PATH`, logging its calls
to the stack's `multipass` dir (`sandbox-browser-test.ts`), so no test starts a VM,
a fake `agy`, whose `--version` waits while the stack's `agy/hold` exists,
and a fake `grok`;
its `test-editor` is the server's `$EDITOR`. They set `OODI_NO_UPDATE_CHECK`,
so no stack asks GitHub for releases (tests set update status themselves). Stack shells read `shrc` in the
stack's config dir (`ENV`) if a file writes one. Async page predicates must
use `waitForAsync` (`browser-test-utils.ts`): `page.waitForFunction` treats a
returned Promise as truthy and doesn't wait.
`just test-browser-surface`, also on demand, covers the browser surface and needs Chrome or Chromium.
`just test-frontend` runs the frontend unit tests (`bun test`, the LaTeX detector and theme mapping).

The CLI also accepts `--host`, `--port`, `--profile`, `--shell`, `--public-url`,
`--tailscale`, and `--no-browser`; `install`, `uninstall`, and `restart` manage a per-user
launchd/systemd service.

### Writing browser tests

Open browsers with `launchBrowser` (`browser-test-utils.ts`), which records a
Playwright trace per context; a failed file keeps them in its stack logs
(`traces/`, `bunx playwright show-trace`), which CI uploads. Failures name the
step after the last `PASS <name>`, or the `step(name, fn)` that threw.

The debug backend reads `frontend/dist` from disk on each request, and a
build of the checkout (`just check`, `just lint`) empties it for a moment, so
load pages from Vite and don't assert on the backend's own pages' content.

Wait on conditions, never on time. After an action, a REST call, or an
`update_config` command, `await settled(page)`: it pings the page's control socket
(the server sends a command's result after the broadcasts it made, so every
earlier command and state push has reached the store), waits for React to
commit, and for no finite animation to run. `command(page, msg)` sends a
control command on the page's socket and returns once its result (and state)
arrived. Use `waitForAsync` or locator waits for page conditions and `poll`
for ones in the test process (files, logs, REST replies). These use a test
hook Vite installs only for the stack (`VITE_OODI_TEST`). Stacks write
`animations = false` into config.toml; a file testing motion opts back in
with a `// browser-test-stack: animations` line, and tests rewrite the config
with `writeConfig`, which keeps the setting; the server reloads it later,
through its file watcher, so wait for the changed field in the store. `just
lint` runs `frontend/scripts/lint-browser-tests.ts`, which fails on `waitForTimeout`,
`Bun.sleep`, or a `setTimeout` sleep in a browser test without a comment on
its line or the one above: a sleep may only check that something doesn't
happen (`// absence: …`) or inject a delay (`// delay: …`). Polling loops
belong in `browser-test-utils.ts`, which is exempt.

## Style guide

Keep code comments and git commit messages extremely concise.
Use American English consistently.
This repository is public: never put agent session links (e.g. a `Claude-Session:`
trailer or `claude.ai/code/session_…` URL) in commit messages or PR descriptions.

## Docs

The site in `docs/` is Starlight; pages are in `docs/src/content/docs`, one
directory per sidebar group, ordered by `sidebar.order`. `just docs-dev` serves
it and `just docs-build` also checks links. Five parts are generated, so
regenerate rather than edit them: `just protocol` (the API reference, from
`docs/public/openapi.json`), `just docs-config` (All options, from
`generate-config`), `just docs-cli` (All commands, from `--help`; a new command
needs a group in `docs/scripts/cli-reference.mjs`), and `just docs-screenshots`
(`frontend/docs-screenshots.ts`, demo sessions on a browser-test stack; it
must show nothing of the host, so the process viewer shot is scoped to the
demo session with the user's name masked; its editor and Neovim shots use rust-analyzer,
which needs `RUST_SRC_PATH` set to the standard library's sources, and a Rust
tree-sitter parser with queries, taken from your Neovim or `NVIM_TS_RUNTIME`),
and `just docs-demos` (`frontend/docs-demos.ts`, one rrweb recording per demo
and theme, each from a fresh stack with the same playground,
`frontend/demo-playground.ts`, and scripted agents, `frontend/demo-agent.sh`,
which also carry out the tasks demo's steps). Waits a script marks as gaps
(`skip`, such as for a pull request's checks) are cut to a second, so nothing
in the runner needs to be faster for a demo.
A recording holds the whole DOM, not just what shows, so it rewrites text
naming the home directory and fails if the home, the user's name, or the token
remain; it keeps the fonts and images the page loaded beside it, under content
hashes, and points other stack URLs nowhere. Pages embed one as
`<oodi-demo name="…" label="…">` (`docs/src/scripts/demo-player.ts`), which
hides itself without a recording. Recordings live in the `media` prerelease, not
Git: `just docs-demos-upload` publishes `docs/public/demos`, and the docs
workflow downloads it.

`CHANGELOG.md` at the repo root is the changelog's only source: the docs'
Changelog page is generated from it when the site loads its config. A change a
user would notice adds a line under `## [Unreleased]` (Added, Changed, Fixed),
with its PR link; a release renames that heading to `## [x.y.z] - date` and
starts a new one.

Write for a user who hasn't seen the code: say what a feature is for before
how it works, short sentences, key tables for keys, and implementation detail
only under Internals. Use these terms: a **client** is a desktop window or
browser tab; things open **over a pane** (editors, browser) or as a
**dialog**. Keys are `<prefix> + x` after the prefix and `Ctrl+A`, `Cmd+C`
otherwise, with tmux notation (`C-a`) only for config values; "key bindings"
is two words, and it is "Git", not "git", outside commands.

## Compatibility

There are no backward compatibility guarantees before 0.1.0. Rename or remove
config fields, key actions, saved state, and wire or API types freely, without
aliases or migrations.

## Architecture

### Server-authoritative state

All session structure lives on the backend in `SessionManager`, held as
`Arc<RwLock<SessionManager>>` (aliased `AppState` in `main.rs`). The frontend
holds **no canonical session state** — it renders whatever the server pushes;
its Zustand store also contains local UI state, terminal instances, URL helpers,
and notifications. A fresh profile starts with one default session ("0"); a
saved profile restores its session/window/pane tree and pane working directories.
Window and pane selection is shared server state. The session currently shown is
derived from each browser tab's URL, so session navigation is per-tab.

### WebSocket channels

1. **`/ws/control`** (`src/ws/control.rs`) — JSON command channel for structural changes (pane split/kill/navigate/zoom, pane selection/cycling/swapping, layout changes, window create/switch/rename/close, session create/rename/kill, pane capture/input, and config overrides). Each command mutates `SessionManager` and the server **broadcasts** the result. The client does not own canonical layout; divider dragging (`useDividerDrag`) uses an ephemeral local ratio until the committed `resize_split` push arrives (or the request fails), and terminals keep their grids during the drag (`dividerDragging`), fitting once after the release commits, so the shell redraws its prompt once. A drag whose window or split stops being shown is canceled. Auto-reconnects every 2s (`useControlSocket.ts`).

   **Broadcast fan-out:** `SessionManager` owns a `tokio::sync::broadcast::Sender<String>` (`events()`) carrying pre-serialized `ServerMessage` JSON. Every control socket subscribes to that stream, so a mutation in one browser tab, a REST/MCP call, a config reload, or an agent notification reaches _all_ tabs. On connect a socket is also sent its current `Config` + `State` directly so it doesn't wait for the next event. `ServerMessage` includes `State { sessions, all_sessions }` (`Vec<SessionSummary>` for the StatusBar/picker + `Vec<SessionSnapshot>` with full window/layout data), `Config`, `Toast`, pane notification/clear messages, and per-request `CommandResult` replies. `request_id` command results go only to the originating socket.

2. **`/ws/pane/{pane_id}?cols=&rows=`** (`src/ws/pane_io.rs`) — one socket **per visible pane**, carrying raw terminal bytes. Binary frames = PTY I/O; a JSON text frame `{type:"resize",cols,rows}` reports the viewer's size, `{type:"claim"}` makes it the size owner, and `{type:"watch_input",on}` asks for `input_mode` reports (see *Key overlay*); other text frames are ignored. The server sends `{type:"owner",owner}` before the replay and whenever ownership changes. On connect, a checkpoint and journal are replayed, followed by `ready`. The browser accepts input only after this initial replay completes. Runs of output go out merged, up to 1 MiB per frame (`coalesce`). On relayed sockets (oodi connect), output is compressed: a `{type:"compression",format:"deflate-raw"}` frame comes first, then each binary frame is a u32 uncompressed length plus the next sync-flushed piece of one deflate stream (`connect::PaneDeflater`), which `lib/paneSocket.ts` inflates in order with the text frames.

   `?mirror=1` creates a read-only attachment for Recent windows and Agents view thumbnails. Mirrors receive output and ordered size frames but never resize or write to the PTY. A `{type:"current_size",cols,rows}` frame precedes the replay, whose `size` frames walk the pane's resize history; the Agents view lays out tiles from that frame and `size` frames after `ready`.

3. **`/ws/files`** (`src/ws/files.rs`) — correlated JSON request/response messages for the file browser. It supports directory/file metadata, tree and content search, rich previews, Git status/diff/stage/unstage/discard, rename, copy, move, trash, and delete. Commit and file diffs (`git_commit_diff`, `git_diff`) cap the lines and bytes they send, commit diffs also the files, with exact totals; `DiffRows` draws row chunks as they near the viewport. `search_files` (`file_search.rs`) fuzzy-matches paths with nucleo over a `FileIndex`: `fd` (else `find`) lists for up to 4 roots, least recently searched dropped first, and roots not searched for 10 minutes. A search of a list older than 5 s, or four times as long as listing it took, serves it while the root is listed again in the background and says so (`refreshing`); clients repeat it with `fresh` (`searchFiles` in `file-messages.ts`), which waits for that listing. An empty query only starts a first listing. Replies name the root searched with symlinks resolved, which result paths start with; results carry nucleo's score plus any `boost` the request gives their path, and matched code point indices (nucleo's own haystack counts graphemes, or bytes). Opening a binary file (NUL or invalid UTF-8 in its first 8 KiB) runs `open`/`xdg-open` on the server host (`open_if_binary`) instead of the editor. `prefix + f` opens file mode; `prefix + g` opens Git mode. Git mode's magit-style popups (`b` branch, `f` fetch, `F` pull, `P` push, `z` stash, `%` worktree) send `git_refs`/`git_run`; `file_git_ops.rs` maps a structured op to `git` CLI arguments (so credentials and hooks apply) and rejects option-like values. The worktree popup lists `git_refs`' worktrees and sends `git_worktree` (`worktree::Op`: add, open, remove, lock, unlock, prune), which reaches the `SessionManager` through `FilesState` to open windows and close panes as `prefix + W`/`X` do; visiting a worktree with panes navigates to one instead. Keep filesystem access behind the authenticated route and preserve path validation in `fs_ops.rs`. HTML previews load in an iframe from `/api/preview/<path>`, a path URL so relative assets resolve; `v` shows the source instead. They keep the app's origin so assets get the auth cookie, which is safe only because the iframe's `sandbox` and the route's CSP allow no scripts, forms, `<a ping>`, or requests to other origins. Preview keys are replayed to the file browser, as in `VscodeSurface`, from when the frame takes focus, not just once it loads; WebKit runs no listeners on a sandboxed document, so there the frame gives up focus instead, as it does everywhere when a nested frame takes it or a link is followed (the new page would take keys until it loads). The UTF-8 charset header is decided from the file's first 1 MiB.

4. **`/ws/sysstat`** (`src/ws/sysstat.rs`) — emits one JSON frame per second with per-core CPU, memory, the home volume's space (from one shared blocking sampler, `statvfs`/`GetDiskFreeSpaceExW` on the home path, every 5 s; `null` when unknown or over 15 s old), and aggregate network rates for the side nav (`SysStatBar`). The frontend reconnects this auxiliary socket independently.

5. **`/ws/nvim`** (`src/ws/nvim.rs`) — a byte proxy between the browser and a new connection to the shared built-in Neovim's RPC socket. The browser speaks msgpack-RPC itself; see *Built-in Neovim* below.

6. **`/ws/editor`** (`src/ws/editor.rs`) — the native editor's buffers (open, collab pushes and updates, save, revert) and its language servers' JSON-RPC. See *Native editor* below.

7. **`/ws/browser`** (`src/browser.rs`) — the shared server-side Chromium: JPEG frames as binary messages and page state as JSON, with input and navigation coming back as JSON. See *Browser surface* below.

8. **`/ws/panes/{pane_id}/agent-host`** and **`/ws/chat/{pane_id}`** (`src/chat/sockets.rs`) — a chat's host and the browsers following it. See *Chat* below.

REST handlers and MCP tools share the same `SessionManager`; structural mutations must call `broadcast_state` so browser tabs stay synchronized. REST lives under `/api` and includes session/window/pane/layout operations, pane input/output, notifications, and raw local-file serving. Automation routes carry a test-only `utoipa::path` attribute giving their statuses and response bodies, collected in `api/openapi.rs`, which also lists the routes left out (`UNDOCUMENTED`); its tests check the document against the router, the sources, and real replies. `GET /api/openapi.json` serves it, and the docs render it as the API reference and list its operations in the REST API page (`docs/src/remark-api-endpoints.mjs`). `GET /api/system` (`system_info.rs`) reports the server host fastfetch-style (`sysinfo`, plus `ioreg` for the Mac model name and the shell's `--version`) for the About dialog's System tab and the `system_info` MCP tool, which adds what the browser reports about its own machine (`lib/clientInfo.ts`). `GET /api/health` (`health.rs`) finds the optional programs oodi uses and runs each one's version command in its own process group (a job on Windows), killed whole on timeout or cancellation since wrappers wait on children. The About dialog's Health tab reads `GET /api/health/stream` instead: newline-delimited JSON naming every check first (`HealthEvent::Plan`), then each result as it finishes, so rows fill in; it adds what the browser supports. MCP is mounted at `/mcp`, with rmcp's own Host check off in favor of `auth.rs`; tools cover session/window/pane lifecycle, `send_keys` (text plus tmux-style key names), `read_pane_output` (the rendered screen or scrollback), `run_command`, `system_info`, and agents (`list_agents`, `wait_for_agent`, `send_prompt`). `automation.rs` implements the pane and agent operations that REST, MCP, and the `oodi agents`/`wait` commands share; waits recheck agent status on each state broadcast. `run_command` appends Enter, captures ANSI-stripped output until 400 ms of quiet by default, and has a 15 s default timeout; quiet output does not prove process exit.

### Agent telemetry

`telemetry.rs` receives OTLP/HTTP at `/api/panes/{id}/telemetry/v1/{logs,metrics}` (JSON or protobuf, optional gzip), behind `auth.rs`, and keeps per-minute numeric usage per agent and model (agents run helpers on other models; `model` is `None` for usage reported without one, like Claude's tool calls) for 24 hours in `SessionManager`. Raw log content is discarded. Closed panes keep their usage, so totals don't shrink, and the last 1024 closed can still take an agent's last export, even its first. The store is in the handoff file, so upgrades keep it; restarts clear it. Tabs get all of it as `ServerMessage::AgentTelemetry` with `replace` on connect or lag, then only changed minutes, whole values they merge by timestamp (`mergeTelemetry`), since resending a day of history on every export is too much traffic. `GET /api/telemetry` returns it too; `AgentUsageView.tsx` graphs running totals per model in the Agents view's Usage tab, in 5-minute points at the 8- and 24-hour ranges. Models keep a color by first use (`modelSlots`), so filtering never repaints one; past the five slots they fold into "Other" in charts, never in the By model table. `chartColor` in `lib/astryx-theme.ts` sets those colors' lightness and chroma from the terminal palette's hues, in an order and at shades checked for colorblind separation. Claude tokens and cost come from metrics, and its requests and tool calls from logs, so nothing counts twice; Codex and Grok Build use only logs. Metrics must be delta, which `oodi claude` requests; cumulative points are ignored with a warning, since they would need per-series state. Delta points and log records are deduplicated individually through `seen`, so late retries count once. `agent_launch.rs` implements `oodi claude`/`codex`/`grok`, which set exporter settings for one invocation from the pane's `OODI_OTEL_ENDPOINT` and exec the agent, with Codex's credential in `OTEL_EXPORTER_OTLP_LOGS_HEADERS` because it doesn't expand `${VAR}` in a `-c` header, and Grok's (`GROK_EXTERNAL_OTEL=1`, logs only) in `OTEL_EXPORTER_OTLP_HEADERS`, the only header variable it reads (on Windows, they spawn it, looking for `.exe`, `.cmd`, and `.bat` on `PATH`).

### Widgets from the shell

`widget.rs` implements `oodi pick` (stdin's lines become a menu; the choice goes to
stdout, with flags named after fzf's), `confirm`, and `input`, whose text goes to
stdout. `matches_query`, for `--select-1` and `--exit-0`, mirrors `filterPick`.
`fzf.rs` implements `oodi fzf`, also run when linked as `fzf`: arguments it knows map
to the same menu or are dropped; any other runs the real fzf, the first on `PATH`
that isn't this binary, as does a failed menu, which passes on the stdin it read, and
a query with `--select-1` or `--exit-0`, which only fzf's matching can decide.
Marked items print in the order marked, as in fzf; `oodi pick` prints input order.
Only add to its lists what doesn't change the result a caller gets. `POST
/api/panes/{id}/widget` stays open until the user answers; dropping it (the CLI
died) closes the widget. `ServerMessage::Widgets` lists open widgets by id and kind
on every change and on connect, and tabs showing the pane fetch the request (`GET
/api/widgets/{id}`), so long lists aren't broadcast. A tab reports `widget_shown`;
with no report in 3 s the request fails with 409, which the CLI turns into exit
status 2 for callers to fall back on. After that it waits through reloads and window
switches, with no timeout. The first `widget_answer` of the right kind wins.
`usePaneWidget` anchors the card at `PaneTerminal.cursorRect()` and keeps its first
size, so filtering never moves the input. While it is open,
`PaneTerminal.setFocusTarget` sends the pane's focus and keys to the widget, so the
focus rules in `TerminalPane` still apply. Shells have no UI protocol like Neovim's
`ext_popupmenu`, so menus replace the shell's own: when `oodi_pick_menus` is 1,
`extras/fish/oodi.fish` binds Tab and Ctrl-R and wraps `cdh`, each falling back to
fish's own when the pick fails. Tab also leaves fish to complete when its menu is
open or with at most one candidate, and redo keeps Ctrl-R in vi and hybrid normal
mode, also named `default`, found from fish's preset. It checks at the first prompt,
as conf.d runs before config.fish, so it changes nothing when off.

### Events and the agent skill

`events.rs` serves `GET /api/events` (`oodi events`): newline-delimited
JSON. One `Feed` per server (`SessionManager::events_feed`, started on first
use) translates the control broadcast once: `State` snapshots are diffed
against the last (`diff`: creations, then changes, then closings), widget and
popup lists too (each keeps where it opened, and a widget over a popup is
placed at the popup's pane with `popup_id`), and notifications, config, and
toasts pass through; UI directives and telemetry are dropped. Streams
subscribe to its batches and filter by `?session=`, ending after it closes.
`ready` carries the sessions a stream starts from, taken with its
subscription; a feed or stream that lags diffs its last state against the
current one and sends `resync` first. Empty lines every 30 s keep proxies
open, and `events::shutdown` ends streams so they don't hold up shutdown.
The CLI escapes control characters in its human lines, reconnects after a
drop (by the session ID `ready` named), fails at once if the first connection
does, and exits once stdout's reader goes away (`poll` for `POLLOUT`, which
macOS needs to report it).

`skill.rs` implements `oodi skill setup|status|remove|show`: per agent, the
status hooks (`extras/*/hooks.json`), and for Claude Code, Codex,
Antigravity CLI, and Grok Build a skill and, but for Grok Build (whose
SessionStart hooks can't add context), a context hook. The guide is `skills/oodi/SKILL.md` (also what `npx
skills add` copies), which `show` prints without its frontmatter; the skill
is a marked stub telling the agent to run `oodi skill show`, in
`$CLAUDE_CONFIG_DIR/skills/oodi` (`~/.claude`), `~/.agents/skills/oodi`
(Codex, Grok Build), and `~/.gemini/config/skills/oodi` (Antigravity). Removing one agent keeps the shared skill while another agent reading it has oodi's status hooks (`other_readers`). A foreign skill is a conflict without `--force` (which trashes it),
and its agent's context hook is skipped. The context hook runs the hidden
`oodi skill context --agent NAME`, which prints
`hookSpecificOutput.additionalContext` naming the pane. Hooks merge and remove
through `agent_hooks.rs` (`merged`, `without`, scoped to the generated
events), owned by a trailing marker comment (`# oodi-notify`,
`# oodi-context`); status hooks from before the marker match exactly.
Antigravity's `~/.gemini/config/hooks.json` names whole hooks at its top
level, so oodi owns `oodi` and `oodi-context` there (`Hooks::Named`,
`with_named`/`without_named`) while every handler in one is marked as oodi's;
otherwise it is the user's (a conflict on setup, kept on remove). Refreshing
one keeps its `enabled`. Its context hook prints `injectSteps`. Its
camelCase payloads (`hookEventName`, `conversationId`, `toolCall`) reach
`/notify` through serde aliases; `PreInvocation` starts a turn, `Stop`'s
`terminationReason` (any case) tells a cancel, an error, or a `MAX_*` limit
from a finished turn, and a `Stop` with `fullyIdle: false` is ignored, as
background tasks resume the turn. Grok Build's hooks are a file oodi owns,
`~/.grok/hooks/oodi.json` (Grok reads hooks there even with `GROK_HOME`), with Claude Code's exact commands: Grok also
runs Claude Code's hooks, and runs a command named twice once. It sends
`hookEventName` in snake case beside `hook_event_name`, so the two are
separate fields; `StopCancelled` is an interrupt. It runs hooks from its node
daemon (`grok` → supervisor `sh` → `node`), so `process_lineage` starts at the
nearest agent process within a few ancestors. Grok also reports its state over
OSC 7501, so it has no screen manifest.

### Popups

`popup.rs` implements `oodi popup` (alias `display-popup`): a program in a PTY
outside the layout tree, owned by the pane it opened over (`Popups` in
`SessionManager`), shown by tabs showing that pane's window in `PopupDialog`
(the file browser's size class, XL in `lib/dialogSize.ts`), which attaches through
`/ws/pane/{popup id}` like a pane (`find_pty`), so spawning is lazy and replay,
size ownership, and query interception are a pane's. Several arguments exec;
one is a shell command line (`PopupCommand`). The CLI sends its cwd and whole
environment, which replaces the server's (`Spawn::env`); `[[popup]]` key
bindings (`popup-<index>` binds, `open_popup`) have none and run the shell
interactively for the `PATH` panes get. `OODI_PANE_ID` in a popup names its
pane and `OODI_POPUP_ID` the popup, where widgets its programs open show
(`/api/panes/{popup id}/widget`); widgets of panes under a shown popup aren't
reported shown, so callers fall back. Pane search, scrolling, and clipboard and
image pastes go to a shown popup. `POST /api/panes/{id}/popup` replies once a tab spawned it, 409 after 3 s
otherwise, and the CLI then runs the program in place, as it does outside oodi.
The CLI picks the popup's id and retries the request across an upgrade, which
finds the popup rather than opening another; one that never ran (`NotShown`)
opens again. A tab with another modal surface open shows a popup once it
closes. `GET .../popup/{popup id}` waits for the exit status (`PtyHandle::exit_status`,
from the waiter; a reader's EOF while the child runs is ignored) and the CLI
retries it across `oodi upgrade`, which hands popups off with the panes (with
their command and environment until started), and ended statuses, which are kept 5 minutes (`PopupsHandoff`). Closing a pane closes its popups; `close_popup`
hangs one up and drops it after 3 s. A guest pane's popup runs in the guest
(`guest-shell --run`/`-- argv`, without the caller's environment), in the
directory asked for even outside the mounts, and both routes are guest routes. While a popup is shown it owns the keyboard except the
prefix; `<prefix> <prefix>` writes to it (`write_pane_input` takes popup ids),
and touch screens get a `MobileKeyBar` inside it, since the dialog is modal.
`usePaneTerminal` is the emulator and socket lifecycle `TerminalPane` and
`PopupDialog` share.

### Plan limits

`agent_limits.rs` serves `GET /api/agent-limits`: the session, weekly, and per-model subscription limits above the Agents view's Usage tab (`AgentLimitsPanel.tsx`). It starts each CLI and asks without a prompt, so the CLI does its own auth and oodi never reads a credential: Claude's undocumented `get_usage` control request (`claude -p --safe-mode`; `--safe-mode` skips hooks, MCP, and plugins, while `--bare` skips OAuth too), Codex's experimental `account/rateLimits/read` (`codex app-server`), and Antigravity's `/usage` (`agy -p /usage --output-format json`, answered without a model turn or hooks from 1.1.11, so the same executable's `--version` is checked first; exit status 2 means no account quota; its process group is killed on timeout), and Grok's `grok usage --json` (one limit for the plan; no JSON and a failed exit means no login). Only an open Usage tab in a visible browser tab polls (`useAgentLimits`), each agent's read is shared for 50 s and refreshed on its own (`Reader`): only a first read is waited for, later ones, and finding the CLIs for them, get 3 s (`REFRESH_WAIT`) and then run in the background behind the last limits; replies mark agents whose read is due or under way `refreshing`, and the tab polls again after 4 s and 12 s (`nextLimitsPoll`), then each minute, so reopening it shows fresh limits within seconds, and drops replies from before it was last hidden; a missing `agy` or `grok` alone asks the shell for its `PATH` only once (`AskShell::Once`), and a failed one keeps the last limits for 10 minutes, with their age shown. A service's `PATH` lacks what shell startup adds, like `~/.local/bin`, so a CLI missing from it runs with the `PATH` of the pane shell, asked for without a terminal (again every 10 minutes while a CLI stays missing). The Health tab finds and runs them the same way. API keys and no login mean no limits, so that agent isn't shown; so does a CLI too old or changed to answer, with a warning logged once per distinct error. Claude's `limits[]` rows are shown in the server's order and severity, so a new meter needs no change; Codex's windows are named by duration, since the weekly one can be `primary` or `secondary`. Antigravity's buckets are named by window and model group, since groups of models share them.

### Tasks

`src/tasks/` runs the Agents view's Tasks page: a task (`TaskSpec`: title, body,
repo path or clone URL, optional plan stage, implementer, review stages, merge
mode) is carried out by agents in panes of a worktree window, in a session
named after the repo. That place is the task's workspace (`src/workspaces/`,
`Task::workspace`, `Workspace::owner`): its repository root and name, base and
base commit, branch, worktree, session, window, and shell pane, in a
`Workspaces` store saved to `workspaces.json` and broadcast as
`ServerMessage::Workspaces` on connect and every change. Its lock is taken
after the tasks' (`Tasks` holds the store too), so a task and its workspace
change together (the epics lock, when needed, comes after the tasks' and never with the workspaces'); readers take both as one snapshot (`Placed`, from
`Tasks::placed`/`list_placed`). `workspaces::setup` (resolve, clone, branch,
session, `worktree::create_in`), `reopen_window`, and `clean_up` (worktree,
window, branch, session, `owns_branch`) do the work, given what the owner
still wants (`Wanted`), checked under the state lock before anything is
recorded; a cleaned-up workspace stays listed for the task's history until the
task is deleted. A closed window leaves it active: `broadcast_state` clears
references to windows and shell panes that are gone (`forget_closed`), and the
runner reopens one when a step needs it. `tasks.json` is written only once
`workspaces.json` holds every workspace it names (`ensure_saved`); a workspace
is removed only after its task, and `load` gives tasks back workspaces naming
them as owner and drops those of deleted tasks, so a crash between the writes
is harmless. A `tasks.json` from before workspaces is converted on load
(`tasks/migrate.rs`). Tasks reach tabs as `TaskView`, with the name of the
repository they ask for (`Tasks::label`, kept in memory) until their workspace
resolves it, and REST and MCP details as `TaskDetail`, with their workspace's
place.
`Tasks` (on `SessionManager`) keeps them in `tasks.json` beside the state file
and broadcasts `ServerMessage::Tasks` on every change; `create_task` and
`task_action` are control commands. The WebSocket, REST (`tasks/api.rs`), and
MCP use `tasks/control.rs` to create tasks. Its `TaskState` sums a task up for
waiting. Its `refuse_agents` keeps tasks' agents from creating tasks: it
takes the caller's pane from the CLI's `X-Oodi-Pane` header, else from the
process at the other end of a local connection (`ConnectInfo`,
`Snapshot::client_pane`), and refuses the panes of an unfinished task's agents,
its window, and its worktree. If sockets can't be sampled, only the header
counts. `deps.rs` holds dependencies between tasks (`Task::dependencies`,
each with `OnCancel`): a started task with unmerged ones is `Blocked`, keeping
its request for `BackToDraft`; `settle` unblocks or cancels blocked tasks
(transitively, never drafts) under one lock over all tasks (`update_all`),
run on every task change and each pass, and cycle checks share that lock.
A merged dependency is satisfied; one done without a merge, or deleted
(`forget`), counts as canceled. `runner.rs` is one loop (a 5 s tick, woken
by agent status broadcasts and changes) that reconciles each task from its
saved state, so restarts and upgrades need no handoff: setup (clone,
`worktree::create_in`, branch `task-N`), then steps (an optional `Plan`, its
`PlanReview`, and a `Revise` pasted to the planner when the plan reviewer's
findings go to it; plan steps commit nothing, and the plan is the summary
last reported by the planner or a reviser (`Task::plan_text`), quoted in
later prompts; with `implementer: None` the planner implements, its
`Implement` a follow-up in its pane (`Task::follows_up`); then implement, then per
stage a review and, when the implementer fixes, a fix pasted to it with
`send_prompt`, else a new implementer, never one beside an implementer still
running; a stage without a `reviewer` is one `SelfReview` step, where the
implementer reviews and fixes, sent as a fix is). Sessions are local ones, as
oodi runs Git on the host in the worktree. A step's pane runs the hidden `oodi
task run-agent`, typed into its shell so the agent gets the user's
environment; it fetches its argv (`[tasks] *-args`, model, effort, the prompt
from `prompts.rs`) from `GET /api/panes/{id}/task-agent` and execs through
`agent_launch`; agy gets session-only trust in a worktree of a repository it
trusts (`trust.rs`), as Claude Code and Codex carry trust to worktrees
themselves. Agents end a step with `oodi task report` (`POST
.../task-report`, a guest route); `planner_questions`, `implementer_questions`, and
`reviewer_questions` pick what prompts say about questions (`prompts::questions`),
and with `Decide` an agent that stops without a report is reminded once
(`remind`), unless someone typed in its pane since the step launched
(`InputSender::typed`). Follow-ups wait while the pane may hold a draft
(`InputSender::draft`). A step takes one report, and `--step` keeps a late one
from ending a later step in the same pane. Agent states without a report become
attention (question, blocked, exited), which notifies. `announce` also
notifies when a poll finds a manual-merge task `mergeable`, once per PR
head (`Task::ready_notified` keeps every head announced), and once a task
is merged (`merged_notified`), before its cleanup; tabs keep a ready toast
while the task is in the `ready` group. After each step oodi
commits leftovers and pushes; after the implementation it opens a draft PR
through the forge of `origin` (`git.rs` dispatches to `forge/{github,gitlab,
gitea}.rs`: `gh`, `glab` merge requests, `gt`; `TaskPr::forge` says which),
marks it ready after the last stage, polls it every 30 s, merges
(`merge-method`), and cleans up. Commands name the repository (`--repo`, from
origin's configured URL through `forge::parse_remote_url`) or the PR's URL
(GitLab's IID with its project URL), never a bare number. Failed checks
become a `fix_checks` step for the implementer (`judge_checks`), up to
`fix-checks` times or until one changes nothing; checks count only for the
head oodi pushed (`headRefOid`, for 2 minutes), and none yet means pending
for 5 minutes after a push or after the runner first saw that head, as others
push too; a pass counts a minute after (`SETTLE`). A failure counts once no
check is pending; `STALE` is a failure, as the check never finished, unless a
newer run superseded it (`current_checks`). A pull request that conflicts
with its base, polled or when a merge is refused (`pr_view_mergeable` waits
out GitHub's `UNKNOWN` and GitLab's `CHECKING`), becomes a `resolve_conflicts` step before checks
count: the implementer merges the PR's current base (`baseRefName`), up to 3
times in a row. Failed polls are retried. `finish` refuses a worktree on a branch that isn't
the task's (`owns_branch`: its own, or, before its PR, that renamed by its
reflog), and cleanup deletes no other. The runner works on snapshots, so what
it writes back checks the task is still where it was (`finishing`, `attend`,
`mark_launched`). A merge passes `--match-head-commit` and only
sets `merge_requested_at`, as GitHub may queue it; the task is merged once a
poll says so, and its cleanup doesn't force and keeps commits the merge lacks
(`holds_branch`), so both wait for the user; a request the queue dropped
(`pr_queued`) is cleared. The auto-merge it may turn on (`merge_armed`) is
turned off before a fix and on cancel (`disarm`). `merge` claims the task (`merge_in_flight`, not saved) under the
task lock, and cancel refuses while it's set, so no merge follows a cancel.
At startup (`resume_interrupted`), a step whose pane runs no program (a
restart, not an upgrade) gets a new agent, told the step was interrupted.
The fake `gh` serves one pull request for `tasks-checks-browser-test.ts`.
The new task form's model menus come from `GET /api/agent-models/{cli}`
(`agent_models.rs`), which, like plan limits, asks each CLI without a prompt:
Claude Code's `initialize` control request, Codex's `model/list`, `agy
models` (only if `agy --help` lists it, as older ones would take it as a
prompt), and `grok models` (text: `Default model:` and an indented list);
lists are kept 10 minutes.
A task's detail shows the pane `focusPane` picks, unless the task is finished
(`TaskAgent.tsx`): its chat if it has one, else a terminal through
`usePaneTerminal`, an ordinary viewer of the pane (no automatic claim), which
takes the wheel only while focused, as alternate-screen agents take it as
arrow keys. The Agents view's keys skip `[data-task-agent]`, and `<prefix> <prefix>` there
goes to its pane without leaving the view (a chat's composer, never its host's
PTY). The pool may hold another terminal of the same pane: the store's
`terminals` gives a pane's entry back to the earlier one as the later goes,
`terminalAt` finds a terminal by its element (the key overlay, `MobileKeyBar`),
and `terminalInput` keys sockets by terminal (`inputKey`), not pane.
`frontend/test-bin/claude` (also `codex`) is a fake agent that carries out
steps for `tasks-browser-test.ts` and lists fake models.
A task's `interface` (`[tasks] interface`) set to `chat`, the default, runs
its agents as chats: `task-agent` returns a `chat` launch and `run-agent`
runs `agent-host` in place of the CLI, with `[tasks] chat-permissions`
(default auto) and `[chat]`'s args. The host records its chat on the
step (`Tasks::record_chat`, also for follow-ups), so a step interrupted by a
restart resumes the agent's session while `restart-step` starts afresh.
Follow-ups and reminders are prompt commands; a chat message counts as typing
(`Chats::typed_at`) unless automated (oodi's prompts, the launch prompt). A
host that ended is an exited agent, and cancel and cleanup send `stop` before
closing panes (`close_agent_pane`).

### Epics

`src/epics/` groups tasks (`Task::epic`) that share a docs folder,
`<state dir>/epics/<id>/`: `index.md` from the epic's body, `log.md`, and
any other Markdown, in a Git repository `folder.rs` commits as `oodi`
(no user or system config, no hooks; `.prompts/` ignored). `Epics` (on
`SessionManager`) keeps them in `epics.json` beside `tasks.json` and
broadcasts `ServerMessage::Epics` on connect and every change, with each
doc's token estimate (bytes / 4, `docs.rs`) and the folder's head, computed
by `refresh`, never saved. Lock order: tasks, then epics; the epics lock is
never held with the workspaces lock, and Git runs off every lock, serialized
by `Epics::git`. `watch.rs` commits edits after 10 s of quiet (and at
startup) and recounts. Prompts quote the epic after the task's body
(`context.rs`): included docs in full, in link order from `index.md`, others
by path and first line (`log.md` by its entry count and any compaction
summary, `docs::describe`, also the Epics page's `first_line`; `log::scan`
finds entry headings as `entry` writes them, outside fenced code), the log
entries of the task's direct
dependencies in the epic while `log.md` is by reference, as new epics start
it (`log::entry_of`, from the quoted commit), and the other tasks. A step
records what it quotes (`Step::quoted`: epic, commit, docs by reference, and
dependencies, with the entries' tokens), kept across restarts
and cleared by `restart-step`; a commit that can't be read is an error, never
the head. A follow-up carries only what changed in what its agent was shown
(`changes`: diffs of docs it has in full, docs newly included, and others by
path and first line), toggles included; dependencies' entries aren't resent. Agents get the folder through
`--add-dir` (Codex chats: the sandbox's `writableRoots`; agy chats: ACP
`additionalDirectories`, only when advertised; Grok 2.0.9 chats advertise
none, so their approval mode governs the folder). A follow-up to an agent
started without its task's current epic (`agent_epic`, from the step that
started it, `Step::new_agent`) goes to a new agent instead, closing the old
pane unless the agent was borrowed (`replace_unrooted`). A
terminal prompt too long for one argument (`fits_argument`, smaller on
Windows) goes through a file in `.prompts/`. Each
runner pass first appends finished tasks to `log.md` (`log.rs`,
`Task::epic_logged`, set only once the entry is committed; a folder that
isn't a repository is a failure, retried each pass) and skips tasks whose
dependencies in the same epic aren't logged, judged from the list steps
launch from. A resumed chat keeps its epic's folder (`agent_dirs`), and a
quote commits edits the watcher hasn't yet (`commit_pending`).
`control.rs` serves the control commands (`create_epic`, `epic_action`),
REST (`/api/epics`), MCP, and `oodi epic`; group actions (start, cancel,
close with `cancel_tasks`, delete) are refused from task panes, as creating
tasks is, and delete trashes the folder and detaches the tasks. Deleting
claims the epic under the tasks lock (`Epics::claim`, which `check_joinable`
refuses) until it's gone or trashing failed; a new epic is listed only after
its folder's first commit (`reserve`, then `add`). Both run detached from
the request, as task actions do.
In the Agents view, the Tasks page folds each epic's tasks under one row and
`/agents/epics/<id>` (`EpicPage.tsx`, under the Epics page) shows its page;
progress and status are derived in `lib/epics.ts` as `Progress::of` does.
Docs open on the page in the native editor of the epic's docs pane
(`open_doc`, which takes a listed path as it is, unlike `new_doc`, and
`docs_pane`): a pane in a `docs` window of its system session, in its
folder. Both carry a tag (`SystemTag::Docs` on `Window::tag` and
`Pane::tag`, saved and handed off) and are found by it, never by name; a
closed docs pane is made again beside what's left of its window, else in a
new one (`ensure_owned_pane`), and its editor's workspace is pinned to the
folder (`PaneEditor::root`, which `editor_folder` and `workspaceFolder`
prefer to the cwd). `EpicPage.tsx` shows that pane's `NativeEditor` without
a `rect`, filling its panel, until the editor is hidden or the Epics tab is
left; `pageEditorPaneId` in the store keeps `SessionPane` from mounting
another for the pane, and `runAction` sends editor commands to it rather
than leaving the Agents view. `[data-page-editor]` keeps the Agents view's
keys off it, as `[data-task-agent]` does, while `<prefix> <prefix>` goes to
the editor. History and diffs
come from `GET /api/epics/{id}/history[/{commit}]` (`file_git`'s log of
HEAD and commit diff, only of HEAD's ancestors, which `revert` takes);
`new_doc` and `revert` are epic actions that, holding `Epics::git`, refuse
while a Git operation is in progress (`folder::busy`), then commit pending
edits first. `new_doc` creates folders one at a time, never through a
symlink, refuses ignored paths, and checks the commit holds the doc. `Quoted::tokens` records the included
tokens a step launched with.
Each epic has a system session (`Session::owner`, `SessionOwner::Epic`,
named `Epic #N` or a unique variant), local, made on first need
(`open_owned_window`) and found by owner, never by name. Deleting the epic
kills it with every window (`kill_owned_session`, which first makes a
default session if it's the last); startup drops one whose epic is gone
(`drop_orphaned_sessions`; the last session just loses its owner). Users
may change it freely and kill it, but never rename it (`check_renamable`,
for the control socket, REST, and so the CLI). The switcher and side nav
list system sessions in their own group, and `next-session`/`prev-session`
skip them.
`compact.rs` runs compactions (`Epic::compaction`, one at a time, numbered
by `Epic::compactions`): `compact` commits pending edits and records the
base; its own loop (`compact::spawn`, a 3 s tick, woken by epic changes and
agent statuses) reconciles each from saved state: `Starting` makes a
worktree at `<epics root>/.compactions/<id>-<N>` on `compact-N` and a window
in the epic's system session running `agent-host` with the prompt (`[epics]
compact-agent`, `[tasks] permissions`); `Running` waits for the chat's turn
to end after it was asked (`Launched::seq`), then squashes what it left into
one commit on the base (`folder::squash_worktree`) and counts tokens before
and after (`Review`); a host gone after a restart is resumed once on its
session, and a closed window or stopped agent goes to `Review` with `error`.
A turn started from its chat during review goes back to `Running`. Review
records the files changed outside its docs (`unexpected`), which refuse
Accept. `accept` (only in `Review`, not mid-turn) names the number and the
`head` shown; a worktree changed since is squashed again and refused. It
merges in Git's object store under `in_folder` (`folder::merge_compaction`:
`merge-tree`, conflicts resolved in a scratch index, `commit-tree` on the
folder's head), so the checkout never holds a merge: only `log.md` with
task entries appended merges by itself; others both changed need a
`Resolution`, given for `current`, the head they were shown at
(`conflicts_at`), else it records `conflicts` and refuses. `folder::apply`
then runs `read-tree -m -u` (refused if an edit touches a changed file) and
a compare-and-swap `update-ref`; `applying` remembers the commit, so a
retry after a crash between the two finds it (`folder::holds`). Accept and
discard move it to `Closing`, which closes the pane (stopping its chat
first), then removes the worktree and branch, and drops the compaction
only once all succeed; failures stay as `error`, retried each pass. Both
are refused from task panes and the compaction's, and `Epics::compacting`
serializes them with the loop (taken before `git`). `GET
/api/epics/{id}/compaction` gives the diff, and for conflicts the folder's
changes from the base to `conflicts_at` (`folder::range_commit`).

An epic's planner (`planner.rs`) is an agent in a workspace whose `owner` is
`Owner::Epic` (`Workspace::owner` is `Option<Owner>`, a bare number loading
as a task); the epic keeps no workspace id, only `Planner { briefed,
unheard }`, the latter the log entries as committed (`Heard`). `[epics]
interface` and `agent` start it (`start`), or a standalone workspace becomes
its (`adopt`): an agent there oodi can prompt keeps its conversation and
gets the job once idle (`tend`, each runner pass, which also sends `unheard`
entries, queued by `log.rs` through `heard_of`, rechecking the agent, its
idleness, and typing before the paste and the Enter), else a new agent
starts in the idle shell, with nothing typed (`run_in_shell`, refused after
a draft in the PTY writer), or a pane split beside it. The planner is the
agent oodi started or found, reporting as that CLI, or any program just
after launch (`agent_pane`, `WorkspaceAgent::launched_at`). A refused start
changes nothing. `tasks::control::role_of` tells a task's agent from a
planner (`Role`; a planner's until its workspace is cleaned up);
`tasks/control.rs` and `epics/control.rs` (`check_role`) limit a planner to
drafts and their edits in its epic, starts with `planner_starts`, docs, and
closing it unforced, checked again with the write (`tasks::Within`, also for each
`start_all` start), and tasks' agents to drafts in their task's epic.
Closing claims the workspace and runs the cleanup's checks first
(`clean_up_owned_then`), so a refusal changes nothing; closing a closed
epic whose cleanup failed retries it.

### Chat

`src/chat/` runs Claude Code, Codex, agy, or Grok Build headless in a pane and shows it
over the pane as a chat (`ChatSurface.tsx`). The pane runs the hidden `oodi
agent-host`, which spawns the agent (`claude -p --input-format stream-json`,
`codex app-server`, `agy acp`, `grok agent stdio`; the last two speak ACP,
`drivers/acp.rs` with a `Flavor` each: Grok's approval mode is `_meta`
`autoMode`/`yoloMode` when a session opens, its model `grok agent -m`, so
the session lists that model's efforts, and its effort the
`reasoning_effort` option, set only when listed, else reported; a model
other than the session's is set as the `model` option, whose reply lists
its efforts; Grok has no accept-edits over ACP, so the driver approves `edit`
permission requests itself) and drives it with a driver per protocol
(`drivers/`: translates agent lines and server commands into `ChatEvent`s,
tested on recorded sessions). A prompt sent during a turn steers it:
Claude's driver writes it at once (Claude takes it in at the next tool
boundary) and counts it unread until Claude replays it
(`--replay-user-messages`); one unread at a `result` keeps the chat running
into the turn Claude starts for it (`owed`, ended after `OWED_WAIT` if none
starts), and `Halt` interrupts with `cancel_queued`. Codex gets `turn/steer`;
ACP drivers queue it until the turn ends. One with `delivery: "now"`
(Ctrl+Enter, **Send now**) stops the turn instead, which ends
`TurnEnd::Superseded` with the next turn started in the same batch: Claude
gets `"priority": "now"` and starts that turn itself (counted as unread);
Codex gets `turn/interrupt`, then `turn/start` once `turn/completed` comes,
steering nothing meanwhile and resending steers whose `clientUserMessageId`
no `userMessage` item echoed (an interrupt drops them); ACP gets `session/cancel`, then the prompt
ahead of the queue. The host owns the chat's events,
numbering them (`SeqEvent`), prints them to the pane (`render.rs`), where
typing a number answers the oldest request, and keeps the server's copy
current over `/ws/panes/{id}/agent-host`, a guest route, which it reopens
after drops and upgrades, replaying from the server's `last_seq` before
forwarding live events. Saved chat IDs are scoped to their pane or interrupted
task step.
Reading agent lines is cancel safe (`LineBuf`). Host and server bound events
the same way (`Transcript`, 32 MiB). The server (`Chats` on
`SessionManager`, `store.rs`) keeps a copy per pane for browsers
(`/ws/chat/{pane}`), automation, and `<state dir>/chats/<id>.jsonl`,
appended by a saver, compacted past twice the budget, and pruned after 30
days unchanged. A chat without a host (it ended, crashed, or oodi
restarted) is read-only until `resume` starts a host with `--resume` on the
agent's session id (`PaneChat`, saved with the pane). The host's state is
the pane's agent status, as `Authority::Host`, above hooks and screens.
The server forwards the first browser answer to a request (`Chats::answer`).
"Continue in the TUI" ends the host with `Bye { tui
}` and starts the agent's TUI on the session. `send_prompt` on a chat pane
sends a prompt command and returns the last reply as `screen`; `POST
/api/chats`, `GET /api/panes/{id}/chat`, and MCP's `create_chat`/`read_chat`
are in `api.rs`. `[chat]` holds `default-agent`, `permissions` (`ask`,
`accept-edits`, `auto`, `bypass`; `auto` is each agent's auto mode, for Codex
the `auto_review` approvals reviewer), and `*-args`. `ClientConfig.chat_agents` lists the
agents whose CLI `agents.rs` finds (as plan limits do, the shell's `PATH` asked
once at startup), for the `new-chat` picker and the status bar's `ChatMenu`;
sandboxed sessions use the guest shell's list from `SandboxHealth.chat_agents`,
checked by the heartbeat. Markdown never renders raw HTML,
links open with `noopener`, and remote images aren't loaded. Drivers report
the context window's use as `ChatEvent::Context` when it changes (Claude:
the last main-agent message's input plus cache tokens, the window from
results' per-model `contextWindow`, remembered; Codex: `last.totalTokens`;
ACP: `usage_update`); `ChatState.context` keeps the latest, and control
sockets get `ServerMessage::ChatContexts` (all on connect, then each change,
keyed by pane and chat) for the Agents view's tiles. Drivers report the
agent's background work, whole on each change, as `ChatEvent::Background`
(kind and description per task; Claude: `background_tasks_changed`
snapshots, without `ambient` tasks, Monitor tasks known by their tool call
through `task_started`; Codex: unified exec `commandExecution` items, those
with a `processId`, still open at `turn/completed`, whose late
`item/completed` gets a row of its own, plus sub-agents from
`subAgentActivity` `started` (in the older runtime `collabAgentToolCall`
`agentsStates`) and their own threads' turns, since a message sent to one
(`interacted`) may start none; an interrupt or `thread/closed`
clears it, and a resume resyncs terminals from
`thread/backgroundTerminals/list`; Grok: `_x.ai/task_backgrounded`/`task_completed`
and `subagent_spawned`/`subagent_finished` in `_x.ai/session_notification`,
never `_x.ai/sessions/changed`, which calls the session idle; agy: none, as
its prompt turn waits for background commands and daemon tasks may never
end); `ChatState.background` keeps it, and `Shown` makes a chat with work
and no turn running `Waiting`, with the set summed up as the status's
`background` ("2 shells, 1 monitor"). Its end may start a turn by itself
(Claude: a `system/init` between turns; Codex: only a sub-agent's, with
`wake_on_agent_messages`, a `turn/started` with no prompt; Grok: a
`runningPromptId` in `_x.ai/queue/changed` other than the chat's prompt's,
until its `turn_completed`; that turn's updates name the work that woke it
in their `promptId`, which drops it, as `subagent_finished` may come only
after the turn), so the host holds an emptied set until a turn starts, at
most `RESUME_GRACE`, rather than show done in between. A new host's agent
runs none of it, so a fresh attach (no events yet) clears it; a resumed
Grok session asks `_x.ai/task/list` and `_x.ai/subagent/list_running`, as
its work runs in Grok's own daemon; a host reconnecting after an upgrade
keeps it and
restates it, and one whose first welcome came late restates its own, even
none. An agent that exits ends it. agy streams its reply to a daemon task's
end after the prompt's answer, with no start or end: content updates with
no turn running start one, which ends after `QUIET` without updates
(`Driver::deadline`/`wake`, timed by the host) or at the next prompt. The
ACP driver ignores notifications naming another session (a Grok subagent's
child session). Prompts sent during a Grok wake turn wait for it. Host lifecycles skip screen scans and `observe_background`, as
the host's agent is outside the pane's foreground group. The fake agents
(`frontend/test-bin/lib/fake-chat.ts`, behind `claude`, `codex`, `agy`, `grok`) run
`chat-browser-test.ts`.

### PTY lifecycle (`src/pty/mod.rs`)

- A `PtyHandle` is created when a pane is created but the shell is **lazily spawned** on first `/ws/pane` connection (`ensure_spawned`), using the cols/rows from the query string.
- Output fans out via a `tokio::sync::broadcast` channel, so multiple browser tabs can attach to the same pane. Replay uses `pty/replay.rs`: a bounded chunk journal (8 MiB per pane, 128 MiB
  shared history budget) plus a VT100 screen checkpoint at its head. Eviction
  advances the checkpoint. Resize events are journaled and broadcast in the same
  stream; resizing never clears history. The first interactive viewer owns PTY
  dimensions until it disconnects or another viewer claims them (the browser
  claims on keydown, paste, or pointerdown, which covers swipes). Followers and
  mirrors keep the ordered server sizes instead of fitting locally: a local
  resize reflows and clears the prompt, which the shell never redraws. A
  follower too small for the server's grid is clipped. In split layouts,
  `TerminalPane` offers "Fit to this screen", which claims, as does a task's
  terminal in the Agents view whenever it doesn't own the size. In one-pane mode
  (`SessionPane`'s `onePane`), the shown terminal claims (`autoClaim` in
  `usePaneTerminal`) after its first replay, when shown, or when the document
  becomes both visible and focused again (`useWindowAttended`), each once.
  A reconnect or rebuild claims again only if it owned the size when its socket
  closed, so an idle phone doesn't take it back. Popup sizing still follows
  manual interaction.
  `portable-pty` only opens the PTY and spawns the shell: oodi keeps its own
  close-on-exec master fd, sizes it with `TIOCSWINSZ`, and reaps the shell with
  `waitpid`. Readers poll the master and a per-pane stop pipe.
  PTY writes use a dedicated blocking thread and a bounded queue. Pane disposal
  signals the foreground group and kills the shell; a waiter reaps the child.
- **DA1/DA2 query interception** (`VtQueryInterceptor` in `pty/vt_query.rs`): the reader thread intercepts `ESC[c` / `ESC[>c`, injects canned responses back into the PTY input, **and strips the query bytes from the output stream**. The emulator _also_ answers DA (and DSR), but oodi is one PTY fanned out to many emulators — letting the emulator answer would hang detached panes (no emulator attached), duplicate the reply once per attached tab (the extra leaks to the shell and gets echoed, e.g. `^[[?62;22c`), and re-answer stale queries on scrollback replay. Stripping makes the backend the single responder, so its canned replies are what programs see, whatever the emulator would answer. Don't remove this without a replacement.
  Emulators answer cursor position queries (DSR 6 and DECXCPR). The writer
  drops a cursor reply without a pending query, or when the foreground group
  changed or is in line mode (a shell that ran a typed-ahead command); backend
  replies, written at once, check only the group, as a querier may leave line
  mode just after asking. Fish can stop reading replies in raw mode before
  running a typed-ahead command. macOS echoes those queued replies once line
  mode returns, so `agent-host` and `task run-agent` discard input queued
  before they start.
  Sequences over 1 MiB (`MAX_SEQUENCE_BYTES`, as in tmux) are dropped rather than
  streamed, in every parser state, since `vte`'s OSC buffer in the replay
  checkpoint is unbounded. A handoff carries a full buffer that refeeds into the
  same parser state and resumes dropping. A sequence aborted by ESC is forwarded
  closed with ST, as its replacement may be stripped, and bytes inside a bare ESC
  don't leave it, as in `vte`: either could leave the checkpoint in an OSC.
  Reads filtered to nothing add no journal event, and events hold no spare
  capacity (`exact_bytes`): the journal budget counts lengths, not allocations.
  The kitty keyboard query (`CSI ? u`) is answered the same way, from flag
  stacks the interceptor keeps per screen as libghostty does
  (`pty/kitty_keyboard.rs`); programs detect the protocol by its reply
  arriving before the DA1 reply. Flag changes still pass through to the
  emulators, which encode keys with them; replays end with the current
  stack (`Replay::viewer_snapshot`), since eviction can drop the pushes.
  Shells get `TERM=xterm-256color` and `TERM_PROGRAM=oodi`, without the
  server's own terminal or multiplexer variables (`OUTER_TERMINAL_ENV`).
  Color queries (OSC 4/10/11/12, `CSI ? 996 n`) are answered the same way from the
  shared `pty/colors.rs` palette, overlaid with colors the program set in that
  pane (OSC 104/110–112 and RIS reset them; mixed set/query OSCs are split);
  `SessionManager::sync_palette` sends `CSI ? 997 ; Ps n` to panes that set
  mode 2031 when the theme changes. Replies are queued once per read and dropped
  if the input queue is full.
  OSC 7501 program status (`pty/program_status.rs`): the support query is
  answered the same way; reports pass through and become per-pane records,
  stamped with the foreground group, which the agent tick drops when the
  group exits, as OSC 133 `A` does, and RIS clears. With the shell in the
  foreground, only done and error reports are kept, since nothing would end
  the others. Changed records reach the pane's `AgentLifecycle` as
  `Authority::Program`, above hooks and screens and below explicit
  `agent-status`; a pane without an agent gets one. Only changes are synced,
  so the prompt reaper (`end_agents_at_prompt`) leaves a non-idle program
  agent to its records' lifetimes; every report counts as one, taking over
  again from hooks. A program in the background is suspended
  (`observe_background`) and gets the records' summary back in the
  foreground. Acknowledging a result drops done and error records, as does
  the sync for panes without an active agent, so later reports and upgrades
  don't bring them back. Names from records follow them; process and hook
  names outrank them. They are in the handoff file.
- **Termios** is set manually on the PTY master (`configure_termios`: `IUTF8`, `ECHOK`, `IMAXBEL`) because `portable-pty` opens the PTY with NULL termios; without `IUTF8`, fish misbehaves.
- **Working directory**: shells report it with OSC 7. On Unix, until one does,
  the reader takes it from the OS (`/proc/<pid>/cwd`, `proc_pidinfo`) after each
  output chunk while the foreground group's leader is a shell (the pane's or a
  nested one, by name), so `make -C` doesn't move it. An OSC 7 naming
  another host marks the cwd remote (`local_cwd()` is then `None`).
- **Git identity** (`pane_git.rs`): `PaneSnapshot.git` gives each pane's repo
  (keyed by the common git dir, so worktrees of one repo match), worktree root,
  and branch. `GitTracker` resolves local cwds from the filesystem on a worker
  thread (symlinks resolved on Unix, as git does), caches them (stale entries
  are served while revalidated after 10 s, for `git init` or a removed `.git`),
  and watches each worktree's git dir (and, for linked worktrees, `worktrees/`
  and the common dir, since removal isn't reported otherwise); changes signal
  `meta_tx`. Not persisted. Windows and sessions
  have no identity of their own: `lib/gitIdentity.ts` derives it from their
  panes for the session switcher's repo/branch tokens (colored per repo) and
  its filter. While open, the switcher polls `git_status` on `/ws/files` for
  each worktree (`useWorktreeStatuses`) and shows the file browser's status
  symbols on its tokens; a repo token sums that session's worktrees of the repo.
  Polling pauses in a hidden tab; a scan that fails or takes over 30 s marks its
  token out of date until a reply.
  `worktree.rs` creates a worktree (`worktree-path`, default
  `../<repo>-<branch>`) with a window and removes one, closing its panes, for
  the control socket (`prefix + W`/`X`), REST, MCP, and `oodi
  new-worktree`/`remove-worktree`; it runs the `git` CLI off the lock.
- **Forge status** (`forge/`): the pull request and CI checks of each pane
  branch on GitHub, GitLab, or Gitea (`Forge`), from the forge's CLI (`gh api
  graphql`, `glab api graphql`, `gt api`; `[github]`, `[gitlab]`, `[gitea]`
  `enabled`, default on), so oodi never reads a credential; CLIs are found as
  plan limits find agent CLIs (`forge::cli`), but polling starts the shell for
  its `PATH` only once. Only github.com, gitlab.com, gitea.com, and each
  table's `hosts` are asked (`forge::Hosts`), always naming the host
  (`--hostname`, `--host`, a URL), with the CLIs' host and repo variables
  removed (gh sends `GH_ENTERPRISE_TOKEN` to any host, and follows `GH_HOST`).
  `forge/status.rs` is the shared poller. The repo's git config on disk gives
  the forge repo: the CLI's default (`gh-resolved`, `glab-resolved`: `base`
  or `owner/repo`), else `upstream`, else the push remote (`origin` when it is
  a bare URL, as `gh pr checkout` leaves a fork's branch); a PR's head owner
  must match the push remote's `pushurl`, else its `url`. GitLab owners may be
  nested groups. The branch's name
  there is its upstream's only with `push.default = upstream`, as in `git
  push`, or when tracking a bare URL. Git config and
  `packed-refs` are reparsed only when their size or mtime changes. GitHub
  check counts come from the rollup's `*CountsByState`, grouped as `gh pr
  checks` does, names from its first 100 contexts; GitLab's are the head
  pipeline's jobs (ignoring retried and allowed-to-fail ones), 3 branches per
  query for its complexity limit; Gitea's are the head commit's combined
  status, and its pull requests the 50 most recently updated, as it can't
  filter by branch. One query per repo covers its branches, all repos
  at once, polled every 60 s while a control socket is connected, every 15 s for
  30 minutes while checks are pending or for 2 minutes after the remote-tracking
  ref moves (a push or fetch), which also refreshes at once. Errors back off 5
  minutes; a second in a row, or the CLI going missing, drops the status. `ServerMessage::Forge` carries
  every status on change and on connect; `ForgeBadge` shows it, with the
  forge's logo, in
  `PaneCorner` (and the title bar) for every branch on a forge, with or
  without a PR or checks, opening the PR or branch on click. The
  browser tests' fake `gh`, `glab`, and `gt` (`frontend/test-bin`) answer from
  the stack's `gh`, `glab`, and `gt` directories.
- **Windows shells** (`shell.rs`): `shell` is a command line (`wsl.exe -d Ubuntu`)
  whose program picks a `Dialect` (PowerShell, cmd, POSIX for Git Bash, WSL) for
  typed commands (`cd`, `open-editor`, capture-pane) and paths. `pty/windows.rs`
  adds prompt hooks that report the cwd with OSC 7: PowerShell's `-Command`,
  cmd's `PROMPT`, bash's `PROMPT_COMMAND`/`PS0` (passed into WSL by `WSLENV`).
  Git Bash and WSL programs aren't the shell's Windows children, so their
  foreground check uses the bash hook's OSC 133 marks instead of the process tree.

### Persistence and profiles

`persistence.rs` saves the session/window/pane tree, layouts, names, active
indices, and last-known pane cwd to `$XDG_STATE_HOME/oodi/state.json` (falling
back to `$HOME/.local/state/oodi/state.json`). `--profile NAME` uses a separate
`<profile>/state.json` and token file. Running processes and scrollback are not
restored; restored panes spawn fresh shells lazily in their saved cwd. A
per-profile OS file lock prevents two oodi processes from owning the same
profile.

`oodi upgrade` (`handoff.rs`) keeps them instead: it asks the profile's server
(`POST /api/server/upgrade`) to re-exec into the CLI's binary in the same
process, after running that binary's hidden `handoff-version` with the
server's arguments, which the exec passes on. It refuses
while the built-in Neovim has unsaved changes. The server holds the state
lock, quits Neovim (`:qall`) and stops VS Code, stops every PTY reader (unread
output stays in the kernel), and writes session snapshots, replay
journals, title/cwd, program-set colors, kitty keyboard flags, OSC 133 prompt state, agent telemetry, the native editor's unsaved buffers, any partly read escape sequence, and
accepted input not yet written to the PTY (the writer stops too)
to an unlinked file. PTY masters, the listener, the profile lock, and that
file survive `execve`; shells stay its children. The new process takes them
over through `OODI_HANDOFF` before anything spawns; browsers reconnect and
replay. Tabs get a toast when an upgrade starts or is refused; after
reconnecting, the frontend toasts a changed server version. If the exec fails,
the readers and writers restart, tabs get an error toast, and `oodi upgrade`
reports the error (`upgrade_error` in `/api/info`). If a pane's reader or
writer doesn't stop within 2 s, the upgrade fails before the exec; one that
stops later restarts without its state. `handoff-version` prints
the handoff version and the oodi version.
It exits with status 3 whenever the server keeps running unchanged, and checks
the pid to tell an exec from a service manager's restart. Bump
`handoff::VERSION` whenever the handoff file changes; `just protocol` then
records its shape in `src/handoff.schema`, and the tests reject a changed shape
without a bump. The Home Manager module upgrades this way when only the package
changed, and doesn't restart on status 3. The desktop picker's **Upgrade** does the same for
a desktop server kept running, when the app is newer; `upgrade_status.rs`
(release comparison, upgrade progress from `/api/info`) is shared with the
launcher, as `discovery.rs` is.

`discovery.rs` is shared with the Tauri launcher. After binding, standalone
servers (not bundled desktop servers) publish an owner-only `state.server`
record beside their state file, containing the loopback endpoint and
credential; normal shutdown removes it. The desktop
startup picker probes these records through the authenticated API and installs
an HTTP-only cookie before connecting. Reused servers remain independently
owned; only a bundled private server is stopped when the desktop app exits.
With "Keep it running after oodi quits", the launcher starts the bundled server
detached (own session, no parent watch, null stdio) so it registers and
outlives the app; the picker stops desktop-profile servers through
`POST /api/server/shutdown`. Connected pages return to the picker through
`switch_server` (the palette's "desktop: switch server") and open another
window on it through `new_window` ("desktop: new window", ⌘N on macOS);
the launcher keeps each window's listed servers and watchdog by label, and
capabilities match every window (`*`). Pages report their shown color mode
(`set_color_scheme`); a picker opened from a window, or returned to, uses that
window's scheme (`?scheme=`), else follows the system's.
Remote servers (`desktop/src-tauri/src/remote.rs`) are saved by origin and
token in an owner-only file and checked through `/api/info`, whose `Set-Cookie`
names the auth cookie to install. Connecting adds a runtime capability that
gives the remote origin the commands `capabilities/notifications.json` gives
loopback pages.

### UI and theme

Astryx provides the app shell, navigation, forms, dialogs, tabs, and notifications.
Follow `frontend/AGENTS.md` and inspect component docs with `cd frontend && npx
astryx component <Name>`. `OodiTheme.tsx` derives the Astryx theme from the
resolved terminal palette and font family, including settings previews; semantic
colors and contrast belong in `lib/astryx-theme.ts`.
Dialogs take a size class from `lib/dialogSize.ts` (S 420px, M 640px, L 960px,
XL `min(1440px, 94vw)` × 88dvh; `fixed` keeps tabbed ones one height), and
fill the screen on narrow ones.
Loading indicators use Astryx's `Spinner` (a `progressbar`, named by its
label or `aria-label`). Astryx's theme motion doesn't stop its rotor, so with
`animations = false` `OodiTheme` sets `data-no-animations` on the root and
`index.css` removes the rotor's animation (also in `Button`'s `isLoading`).
The mark's SVG masters are in `extras/brand` (`favicon.svg`, `app-icon.svg`,
`mark.svg` in `currentColor`); `just icons` renders the favicons, web app
icons, and desktop icons from them.

Fonts: body text and headings use Geist Sans; the Astryx code role (and `Kbd`)
uses the configured terminal font. Identifiers and code-like chrome go in
`.btm-mono` (`index.css`), which also remaps `--font-family-body` and
`--font-weight-normal` so Astryx inputs and menus inside follow the terminal
font and weight. It covers the status bar, pane titles, file
browser, process viewer, Neovim surface, command palette labels, and
session/window names; prose, labels, and descriptions stay sans.

Terminal geometry, live mirrors, and file previews retain specialized rendering.
UI navigation must preserve terminal and socket lifetimes.

Touch devices (`(pointer: coarse)`, `lib/touch.ts`, as wterm decides) get
`MobileKeyBar` above the status bar. Its keys go through
`PaneTerminal.pressKey`, a synthetic keydown on wterm's textarea, so
keybindings and wterm's encoding (kitty protocol, cursor modes) apply, or to
Neovim's input when it has focus; taps
prevent `mousedown`, not `pointerdown` (which cancels a tap's click in WebKit),
to keep the keyboard open. Its keys go to a focused text field (pane search)
instead, and it has a key to hide an editor covering the active pane, since
VS Code ignores synthetic keys. Armed Ctrl, Alt, or prefix apply to the next single
character typed, including text sent without key events or committed by a
composition; longer text (a suggestion) passes through and disarms them.
On iOS, text inserted without key events stays in wterm's textarea and
changes reach the PTY as backspaces and text (`lib/dictation.ts`): dictation
replaces its guesses only while they are before the caret, and stops when
wterm empties the field. Other keys empty it. An edit deleting a grapheme of
several code points is undone instead, since shells delete those differently
(fish a grapheme per Backspace, bash a code point).
Narrow screens and phones (`PHONE_QUERY`: a narrow or short touchscreen) get
only the active pane in `SessionPane`, a local zoom, with `PaneMinimap` to
select another. Phones replace the key bar and status bar with `PhoneDock` in
the footer: large buttons (the key bar's keys in a panel, `layout="panel"`),
and the minimap, below the panes so they cover no output. When the full dock
would leave the panes less than half the height (the keyboard is up), it
compacts to one scrolling row (`layout="row"`), Hide keyboard first.
`useVisualViewport` sizes `#root` to the visual
viewport, since iOS doesn't resize the layout for the keyboard. Swipes in
alternate-screen or mouse-tracking programs become wheel events. Below 768px,
the status bar's session button opens the side nav drawer (no top bar), its
tools are one menu, and the file browser
and process viewer are fullscreen, showing a list or, after a tap, the
preview or details. Footer key hints everywhere type their key when tapped
(`usePressHint`); on touch screens, filters type into an input and a tap on a
session switcher window switches to it.
`mobile-browser-test.ts` covers these in WebKit with iPhone emulation.

### Process viewer

`prefix + t` opens it (`ProcessOverlay.tsx`) over `/ws/processes`, which sends a
snapshot of all processes each second while open, with sockets in every third,
since on Linux reading them walks every process's open fds. It is split in two
(`Tab` switches; one at a time below 768px): the process or port list, and
per-pane usage. The server assigns each process a `pane_id`, from its nearest
ancestor that is a pane's shell, else the shell leading its session
(`AncestorPanes`), so a daemon that calls `setsid` and reparents counts for no pane,
nor do the built-in editors and browser. Threads aren't listed. On Windows, Git
Bash and WSL programs aren't the shell's descendants, so those panes are marked
as not counted. `lib/paneUsage.ts` groups by session, window, and pane, summing
CPU (100% is one core), resident memory (shared pages count once per process),
disk rates, and listening sockets, listed under panes. That is TCP in `LISTEN`
and UDP below the ephemeral range, as nothing tells a UDP server from a client.
Sessions start folded. On the usage side, the list shows only the processes and
ports of the focused row's panes; going back keeps that scope, so the list doesn't
change under a click, until Esc clears it or the row goes away (a closed port's
row hands focus and scope to its pane).

### Frontend lifetime and routing

`useControlSocket.ts` mirrors pushed `sessions`, `all_sessions`, and `config`
into the Zustand store. `App.tsx` derives the active session/window route from
`/s/<session>/w/<window>`; there is no server-side current session. The session
pool keeps up to four recently visited sessions mounted, while hidden panes are
suspended rather than torn down. `PanesView` wraps the pool and the surfaces
over panes in a stage beside Recent windows (`prefix + w`,
`RecentWindows.tsx`, toggled by the Panes nav's item below Switch session and
`PhoneDock`), the panes view's zoomed-out mode: tiles of recent windows with `mirror=1` pane
sockets, mounted on first open and kept. Opening it shrinks the stage into
the shown window's tile with a transform (`animateZoom` in
`lib/paneMotion.ts`), then hides it (`inert`, transparent), never
unmounting it; closing grows the stage out of the picked window's tile once
that window shows (`recentWindowsTarget`). `proposeDimensions` divides out the
transform, so terminals that fit meanwhile keep their size. Until then the
stage stays hidden (`panesHidden`), so what yields to Recent windows (focus,
popups, modal prompts inside the stage, which would make it inert) checks
`recentWindowsCover`, not `recentWindowsOpen`. Modal surfaces (`Overlay`, the session
switcher, and file browser) and Recent windows own keyboard input while open.

`/agents/{needs-you,epics,tasks,workspaces,live,usage}` (and `/agents/tasks/<id>`)
show the Agents view (`AgentsView.tsx`, `lib/views.ts`) in place of the
session pool, which stays mounted with every pane hidden and suspended; the
view stays mounted once shown. Panes and Agents are peers in one frame
(`AppFrame.tsx`): the side nav's header, Views, and `footer` (`FrameStatus`:
`TailscaleButton`, `ReconnectingIndicator`, `SysStatBar`) are shared, and its
body is the view's: sessions and windows, or `AgentsNav.tsx`'s pages (with
counts, a "+", and Recent, from `lib/recentAgents.ts` in `localStorage`).
Tasks, epics, and workspaces are created in one dialog (`tasks/NewDialog.tsx`):
the "+", the pages' New buttons, and the `new-*` actions set
`newRequested` (`lib/newItem.ts`; `newRequestFor` picks the "+"'s kind from
the route), which `AgentsView` opens once shown. Its three forms stay
mounted behind a `TabList` while it's open, start over on each opening, and
a submitting form keeps the dialog on it and open. Only Panes has the app footer
(status bar, key bar, `PhoneDock`); on narrow screens the Agents header has a
Menu button for the nav drawer, which hands the keyboard to the page picked
in it. The Agents view has its own footer of the page's key hints
(`data-agents-hints`), which wrap, or scroll in one row wherever the nav is
a drawer (`navDrawer`, landscape phones too); pressing one focuses the view
first, so its handler gets the key. Needs you is the Tasks page filtered
to `attention` and `ready` (`waitsOnUser`, `isTasksTab`), counting only
tasks, and a task that leaves it moves its route to Tasks. On short windows the shared status
scrolls with the nav body instead of staying above the footer icons. `useKeybindings` runs in `App.tsx` for this tab's last session, and
actions outside `EITHER_VIEW` first leave Agents with `showPanes`, which
navigates in `flushSync` (the router runs without transitions) so they find
their panes shown. `start-view` picks what `/` opens.

The file browser has a separate `fileStore` for directory/search/Git selection
state. It can mutate files, so changes to its WebSocket protocol or path
handling must be reviewed with `ws/files.rs`, `fs_ops.rs`, and
`frontend/src/protocol/file-messages.ts` together.

### Terminal emulator

`lib/paneTerminal.ts` (`PaneTerminal`) is the only module that touches wterm.
`TerminalPane`, `MirrorPane`, search, LaTeX scanning, capture-pane, and the
browser tests use its API. `open()` is async (core load and `init()`), so mount effects check for disposal
after each await. It also undoes `init()`'s side effects: the focus it takes
(panes focus themselves once their replay is shown) and the element height it
locks. Its input stays `visibility: visible`, so a pane can take focus while
its replay is hidden; tests find it by wterm's default label, "Terminal". The
host sets wterm's row height (`--term-row-height`, 17px by default): `open()`
sets it from the font's ascent and descent before `init()` measures it.
wterm's `onData` stays non-null (null makes wterm echo input locally);
`disable-stdin` drops input in `PaneTerminal`. `paste()` dispatches a
paste event so wterm's paste path (bracketed paste, ESC stripping) applies.
A paste with an image and no text (which wterm ignores) is uploaded to
`POST /api/panes/{id}/paste-image` (`paste_image.rs`), saved in a private
temp dir removed on shutdown, and its path pasted instead; Claude Code and
Codex attach a pasted image path as an image. wterm leaves Ctrl+V to the
browser as paste; on macOS, which doesn't paste with it, `PaneTerminal`
marks it delivered so wterm encodes it as a key (Claude Code's image paste).
wterm keeps cell measurement private, so `measureCell()` reads its CSS cell
dimensions; the decoration overlay uses the same geometry. `open()` waits for
fonts before measuring, including for mirrors. Recheck measurement when bumping
`@wterm/*`.
Scrollback scrolls natively (`scrollTop` on the element); `PaneTerminal` throttles
application wheel input, delegates mouse encoding to wterm, and emits arrow keys
for alternate-screen programs without mouse tracking. Text and raw mouse input
share a byte callback. wterm links only OSC 8 hyperlinks; `PaneTerminal` finds
plain-text URLs (`lib/urlDetect.ts`, across soft wraps) under the pointer, which
Cmd-click (Ctrl elsewhere) opens without reaching the application. The desktop
app opens `window.open` URLs in the default browser. Theme, font, and
transparency are CSS variables and classes on the element.

### Native editor

`editor = "native"` (the default) is oodi's own editor: CodeMirror 6 views
(`components/NativeEditor.tsx`, the CodeMirror code in `lib/nativeEditor/`,
lazy-loaded) over any number of panes, editing buffers the server owns
(`src/native_editor/`). Each pane's editor is shared state on the pane
(`PaneEditor { shown, files, active }` in `PaneSnapshot`, persisted and handed
off), changed by the `editor_view` control command (`native_editor::view`,
also `oodi open-editor` and file browser opens); `open` with a line also
broadcasts `editor_reveal`. Cursor and scroll stay per tab. `SessionPane`
renders one per pane with files or shown; this tab's Neovim, VS Code, or
browser over the pane hides it locally (`nativeEditorOver`).

The `Hub` (one per server) keeps one `Buffer` per canonical path: a `ropey`
rope, a version, and a bounded update log. Tabs sync through
`@codemirror/collab` with the server as the authority: a push on the current
version is applied and echoed to every follower (the sender's echo confirms
it), a stale push is dropped and the tab rebases on the updates it gets. Changes
are `ChangeSet.toJSON()` in UTF-16 code units (`text.rs`). A reconnecting tab
resumes from its version when the log still reaches it, else reopens. Buffers
hold `\n` only; the file's line ending and BOM are kept for saving. Files must
be UTF-8 text under 16 MiB. Saving writes the file in place, as editors do (a
rename would drop its mode, owner, and hard links), and refuses if the file
changed on disk since it was loaded or saved, unless forced. A watcher on open files' directories reloads a clean buffer as one
minimal update and marks a dirty one changed or deleted. Buffers nobody follows
are dropped unless dirty (one loaded by MCP gets 60 s for a tab to follow it);
dirty ones stay, listed by the `buffers` message. `oodi upgrade` hands
them off with their id, text, versions, update log, line ending, BOM, and disk
state, so tabs resume rather than reopen: a reopen can't tell an applied but
unconfirmed update from an unsent one, and would apply it twice. Language server
ids are handed off too (`HandedServers`), as resumed tabs keep theirs; `seal`
takes them just before the exec, after which no ids are given out. `freeze`
refuses changes until the exec, so tabs keep unsent edits, and first waits up to
5 s for saves in progress (spawned, so they finish without their tab), so the
buffers match the disk. Paths go as bytes, since JSON strings must be UTF-8, and
the disk hash is SHA-256, stable across builds. The new process restores them
(`restore`, from `main.rs` once sandboxes are known) before the listener
serves, starts their language servers, and then checks them against the disk,
as the watcher missed the upgrade.

Language servers (`native_editor/lsp/`) have oodi as their only client.
`[[language]]` and `[language-server.NAME]` (Helix-style) override built-in
ones by name (`lsp/config.rs`); a buffer's servers start when it loads, one
process per server and root (the outermost root marker, as in Helix, no higher
than the Git worktree), found as plan limits find agent CLIs, in its own process group;
a root at home or above is sent as no workspace folder, so servers don't scan it.
The backend sends `didOpen`/`didChange`/`didSave`/`didClose` itself; the LSP
document version is the collab version. Each tab runs one
`@codemirror/lsp-client` per server (`lib/nativeEditor/lsp.ts`) over `lsp`
frames: the router answers its `initialize` from the cached result, drops its
sync notifications, rewrites request ids, and replies `ContentModified` when a
request's stamped `version` (synced plus unconfirmed, since tabs push every
unconfirmed update and the server skips ones it applied) isn't the buffer's.
A file gets every server of its language that hasn't failed (Python: ty, then
ruff). lsp-client allows one `LSPPlugin` per view, for the first; the rest get
plugins of their own (`lib/nativeEditor/servers.ts`), and all clients sync
together, since lsp-client maps positions with the first plugin's unsynced
changes. Diagnostics, code actions, hovers, inlay hints, lenses, folds,
completions, and workspace symbols merge across servers (each server's
diagnostics map through edits until it publishes again, and a failed
completion request yields nothing rather than ending the others); other features go to
the first server with the capability, and edits and commands back to the one
that gave them.
The backend answers the server's requests (`workspace/configuration` from
`config`, `applyEdit`, …), caches diagnostics for tabs connecting later
(stamped with the buffer version they refer to: the server's, else, as a
guess, the last it was sent, since tabs may not have synced edits it has;
none for a closed buffer, whose versions a reopened one restarts;
tabs keep recent versions, up to 1 Mi code units of replaced text, while a
file has servers, and skip diagnostics for versions they lack), and
keeps `$/progress` work in `lsp_status`, which editors show as progress toasts
(`ProgressCard`, shared with the Neovim surface). Renames (whose panel asks
`prepareRename` for the range and name, if the server has it) and code actions go through
`apply_edit`, which edits every file named, loading unopened ones as unsaved
buffers, and runs file operations (`file_ops.rs`) in order between runs of
text edits (each run all or none), after checking them all against a dry run;
a sandboxed server's stay in its mounts, deletes go to the trash, a symlink
is moved or deleted itself (not its target) and text edits resolve symlinks
only when their turn comes, a create reloads a clean buffer of the file it
replaces, a rename onto a path an open
buffer has is refused (also from the file browser: one buffer per path), and
open buffers and pane editors' files follow a rename (`repath`, `PaneEditor::moved`).
Servers whose `fileOperations` filters match hear of those, and of the file
browser's creates, copies, renames, moves, and deletes (`lsp/file_events.rs`):
the file browser first applies `will…Files` edits (10 s at most), then sends
`did…Files`, which also moves open buffers and pane editors' files.
Changes whose annotation `needsConfirmation` (`lsp/annotations.rs`)
are first confirmed in the tab (`applyWorkspaceEdit`), or, for a server's
`workspace/applyEdit`, through an `lsp_prompt`; either can skip just those
changes. Diagnostics tagged unnecessary fade and deprecated ones strike
through (a hint only does), their codes link to `codeDescription`, and their
related information links to its locations; pulls follow
`interFileDependencies`, re-pulling the server's other files tabs follow
after an edit. Inlay
hints resolve (`inlayHint/resolve`) once the pointer enters them: hovering
shows their tooltip instead of the server's hover (`hovers` in `features.ts`
replaces lsp-client's), label parts run their command on click and jump to
their location on Mod-click, and a double click applies their edits.
Crashed servers restart up to 3 times a minute; idle ones stop after 60 s. A server
silent for its `timeout` (default 20 s; 0 is off) before answering
`initialize` fails; one with a request older than that, and nothing sent
since it, is reported `unresponsive` (a once-a-second `lsp_check`) until it
sends anything. A tab whose client failed to initialize while its server
wasn't failed initializes again once it's ready (`connect` in `lsp.ts`). The backend also pulls diagnostics (`textDocument/diagnostic`) after
changes settle, publishing them with pushed ones; watches the root for
registered `didChangeWatchedFiles` globs (`lsp/watch.rs`: never home or above,
minus what the root's `.gitignore` ignores; on Linux, where each directory
takes an inotify watch, at most 4096 that Git doesn't ignore); turns
`showMessageRequest` and `showDocument` into `lsp_prompt` and
`lsp_show_document`, which only a focused tab acts on; a prompt waits in each
tab for focus and an editor in the active pane showing a file of its server
(servers ask when files they watch change, as nil does for `flake.lock`;
one shown goes back to waiting once no such editor is active, and tabs
attaching to the server later get those still waiting), the first answer (a dismissal answers too) wins, and
`lsp_prompt_done` withdraws it from the others; and
forwards `*/refresh` requests to tabs as `$/oodi/refresh`. Files under a
sandboxed session's mount (`set_sandboxes`, from `broadcast_state`) get servers
run by `multipass exec` and a login shell in the guest. The browser's other
features (`lib/nativeEditor/features.ts`: semantic tokens, inlay hints, code
lenses, highlights, folding and selection ranges, code actions, symbols, call
and type hierarchy, range and on-type formatting), inline completions
(`inlineCompletion.ts`: ghost text asked for once typing pauses or with
Alt-\\, kept while typing matches it; Tab accepts, Mod-Right accepts a word,
Alt-] and Alt-[ cycle, Esc dismisses), and completions
(`completion.ts`, after lsp-client's source, adding `completionItem/resolve`
for docs and additional edits, also after snippets) request through the same
client; pickers are a CodeMirror panel (`picker.ts`, which highlights matched
characters, on Enter waits for the query typed and the results it replaces
them with later, and drops pending results and picks once closed), and the palette's
`editor-*` actions reach the shown editor over a pane through `registry.ts`
once no modal dialog is open, since the palette is still open as it runs them
and restores focus as it closes (`editor-quick-open` shows a hidden editor
first, unless the pane has no folder). Quick open (`Mod-p`,
`quickOpen.ts`) needs no language server: it searches `search_files` on its
own `/ws/files` socket (requests time out, and a socket silent past one is
dropped) under the pane's `workspaceFolder` (none for a remote cwd). An empty
query lists the pane's other open files, then recent ones under that folder:
files viewed in a focused editor, in `localStorage`, read on each use since
tabs share it. Open and recent files get a small server-side boost. While the
active file loads (which replaces the picker with the state), quick open waits
up to 2 s for it. A trailing `:line` (`:line:column`, column
ignored) opens on that line through `open`'s `line`; `:line` alone moves in the
shown file. MCP has
`open_in_editor`, `editor_buffers`, and `editor_diagnostics`.

Git signs (`native_editor/git.rs`, `lib/nativeEditor/gitSigns.ts`), after
gitsigns.nvim: the hub sends each buffer's index text (`git_base`, LF and no
BOM like buffers; empty for untracked files, `null` outside Git or when
ignored) on open and whenever its index text or `HEAD`'s commit changes (the
watcher also watches each buffer's git dir; a commit writes the index there),
with a `generation`, which line blame's cache checks. Tabs diff it against the
buffer with `@codemirror/merge`'s `Chunk`, updated incrementally per change,
for gutter signs, the status line counts, navigation, and inline previews.
Resetting is a local edit. Staging sends the whole new index text
(`git_stage`), written with git2 in the index blob's own line ending and BOM
(a new file's is encoded as on disk and cleaned by `git hash-object --path`,
as `git add` would) and with zeroed stat data and size, so git rereads the
worktree file; it is refused if the generation or the index moved. The blob
is written first; then, holding git's `index.lock`, the index is reread into
a scratch copy, checked, changed, and renamed over it, so no other writer's
change is lost. `git_blame` runs `git blame --porcelain
--contents -` on the buffer encoded as on disk, only at the version the tab
names (`stale` otherwise, and the tab retries). Line blame is per tab
(`localStorage`). Vim gets gitsigns' suggested mappings with `\` as leader
(codemirror-vim has no `<leader>`).

`[native-editor] vim` (`ClientConfig.vim_mode`, a Settings toggle through
`ConfigUpdate`) adds `@replit/codemirror-vim`, loaded once it is first turned
on, through a compartment (`PaneEditor.setVim`), at `Prec.high` and ahead of
every keymap, so its Ctrl chords win; the prefix is still taken first by
`useKeybindings.ts`, Alt chords try the editor's keymaps first (on macOS
vim takes them all in normal mode), and quick open's `Mod-p` runs before it
in `PaneEditor.keydown`. `lib/nativeEditor/vim.ts` keeps vim's
global definitions in one place: `:w`, `:wq`/`:x`, `:q`, `:bd` reach the editor
through `setVimHost` (save goes through the server like `Mod-s`; `:q` hides;
`:wq` hides only if `PaneEditor.save` wrote every local edit and the shown
file and visibility didn't change meanwhile), `gd`, `K` (a hover tooltip of
its own, since lsp-client's follows the pointer; keys other than modifiers
and Cmd chords drop it, pending or shown), and `]d`/`[d`. `PaneEditor.save`
resolves true only if the server echoed every update sent before it
(`Doc.saveMark`): echoes precede the reply on the socket, and a push it
dropped as stale gets none. The double-Esc hide in `PaneEditor.keydown` runs
at `Prec.highest`, before vim: a quick run of Escs hides only if its first
came in normal mode with nothing pending, no search highlight, and no macro
recording (`vimIdle`), so leaving insert or visual mode never hides. Vim's
state lives in a view plugin, so each new state (a file switch, a reopen in
`Doc.opened`) starts in normal mode; one replacing a state in insert mode
goes back into insert mode, so what's typed next isn't run as commands.
Leaving insert mode, however it happens, closes completions. Registers are
global to the tab. The mobile key bar's synthetic keydowns reach vim like
real ones.

### Built-in Neovim

`prefix + e` (`editor` action) opens the `editor` setting. With `neovim`, it toggles a Neovim GUI over the active pane
(`NvimSurface.tsx`), or moves it there if it is pinned to another pane; a
second Esc within 300 ms also hides it (the first still reaches Neovim). The
surface is pinned to that pane (`nvimPaneId`; the active `SessionPane`
publishes its rect as `nvimRect`): other panes stay visible and usable,
zooming the pane makes it fill the window, and it is hidden while the pane's
window isn't shown. It owns the keyboard only while its pane is active; clicking
it selects the pane. The backend lazily spawns one shared
`nvim --embed --headless --listen <private socket>` per server; `--embed` ties
its lifetime to oodi's stdin pipe. It starts with `g:oodi = 1`, which user
config can check, and the bundled plugin on 'runtimepath'. Each browser tab
attaches its own UI (`ext_multigrid`, `ext_cmdline`, `ext_popupmenu`,
`ext_messages`, which sets 'cmdheight' to 0 and drops hit-enter prompts).
Neovim replays its state on attach, so there is no journal, except window
grid cells it already sent to other UIs: each attach first attaches and detaches
without `ext_multigrid`, which frees those grids so the real attach gets them in full. Each time the
surface is opened or moved, it sets Neovim's global cwd to its pane's. When Neovim exits
with status 0 (`:q`), the backend sends close code 1000 and the surface closes; a
crash or any other close shows a restart prompt. If the socket file disappears
while Neovim runs, the backend has it listen again over the `--embed` channel. Neovim enables `ext_*` features only if every
attached UI supports them, sizes the grid to the smallest UI, and defers
non-fast requests (including `nvim_ui_attach`) while blocked at a prompt.

`lib/nvimGrid.ts` keeps one layer per grid: grid 1 (statuslines, separators)
on the surface canvas, minus cells under visible windows (Neovim leaves closed
splits' separators there), and a canvas per window or float, positioned from
`win_pos`/`win_float_pos` in a host div that lets the mouse through to them.
Mouse events go to the grid under the pointer, with grid-relative cells.
Floats get an Astryx card frame behind their canvas (`NvimFloatFrames`): the
border reported by `win_viewport_margins` is cropped, its title is fetched for
the frame, and cells with the NormalFloat background stay transparent.
'winblend' arrives as `blend` on each cell's highlight: it sets the frame's
background alpha (blurred by `--btm-popup-blur`) and other cell backgrounds'
alpha, never the text's; 'pumblend' does the same for the popupmenu cards. As
in wterm, rows draw printable ASCII runs of one highlight with one `fillText`
(so fonts join ligatures; cell by cell for proportional fonts), other cells
alone, and light/heavy box drawing, rounded corners, and block elements as
shapes to the cell edges; text uses `[terminal] font-weight`, bold 700. Each
layer draws dirty rows to an offscreen canvas, and each flush composes it onto
the visible canvas with in-flight
`grid_scroll` animations (a snapshot of the region plus an eased pixel offset;
`[terminal] smooth-scroll-duration`, off with `animations = false`; scrolls of
the whole region or more animate one row); layers with no dirty rows or scrolls
are skipped. The cursor has its own canvas, last in the layer host with its
grid's z-index, so it stays above its window and below higher floats, and
moves between cells and windows with an eased slide (`[terminal]
cursor-animation-duration`; a cell or two along a row jumps). Unset `Normal` colors fall back to the oodi theme, as in a TUI,
and 'background' is set from the theme's luminance. 'guifont' (Neovide format,
`lib/nvimFont.ts`, with `:h`, `:b`, `:i`, and `:w`) and 'linespace' override
the oodi terminal font; 'guifont' at Neovim's default doesn't. Keys go
through `lib/nvimKeys.ts` to `nvim_input`: F-keys and Cmd (`<D-…>`) reach
Neovim, except Cmd shortcuts the browser or desktop app keeps; the global
keybinding hook lets them through for the `data-nvim-input` textarea, which
follows the cursor so IME candidates and compositions appear there. Its focus
and blur go to `nvim_ui_set_focus` (`FocusGained`/`FocusLost`); unfocused, the
block cursor is an outline and stops blinking ('guicursor' blink times). Wheel
steps follow 'mousescroll'; 'mousemoveevent' sends hover moves, and 'mousehide'
hides the pointer while typing. `suspend` (CTRL-Z) hides the surface, and a
bell flashes it.
`lib/nvimWidgets.ts` reduces cmdline, popupmenu, and message events and
publishes them once per `flush`; `NvimWidgets.tsx` renders them as Astryx
components. Short messages (echo, `vim.notify`, errors) are expiring toasts;
multi-line output (`:ls`, `:!cmd`, `:messages`, prompts) is a panel the next
normal-mode key dismisses. Neovim never sends `msg_clear` in normal use, so
oodi owns dismissal. Fenced code in completion and signature docs is
highlighted by its fence language with highlight.js in the terminal theme's
colors (`lib/syntax.ts`, shared with file previews).

The plugin in `extras/nvim` (`require("oodi")`) sets itself up after user
config unless the config called `setup()` first. It forwards completion docs
(`oodi_complete_info`, by wrapping the internal `nvim__complete_set`, and
hides Neovim's own doc float), LSP signature help (`oodi_signature`,
triggered on `InsertCharPre` because `TextChangedI` waits for typeahead), and
progress (`oodi_progress`: `LspProgress` becomes a progress-message, and every
`Progress` event is forwarded with the status and percent `msg_show` lacks;
Neovim's own file I/O progress shows only its result, since 0.12 never finishes
the one for reads), and completion kind icons from mini.icons
(`oodi.kinds.icons()`, requested after attach; `oodi_kind_icons` on
colorscheme changes). Astryx typography falls back to the bundled Nerd Font so
such glyphs render outside the grid too. These
`rpcnotify(0, …)` messages are a private protocol between the plugin and
`NvimSurface.tsx`: change both together. `oodi.health` (`:checkhealth oodi`)
detects plugins and settings that duplicate or break this UI; the plugin
toasts once after the first `UIEnter` if it finds any.

The `editor` setting (default `native`; see *Native editor*) with `neovim` makes file browser and Git mode opens send
`nvim_open`, which opens the file via `--remote-expr` on the shared socket;
`vscode` sends `vscode_open`; `pane` keeps the older `open_file` path (the
pane's foreground Neovim, else `$EDITOR` in its shell), which `prefix + e`
sends without a path. `oodi open-editor [FILE] [LINE] [--kind EDITOR]` asks its pane's
server (`POST /api/panes/{id}/open-editor`, `--kind` overriding the setting): with `neovim` it opens the file
and broadcasts `open_nvim` to show the surface; otherwise, or outside oodi, it
execs `$EDITOR`.
`ClientConfig.editors` lists the editors the server can run (`nvim::available`,
`vscode::available`); the status bar shows a button for the configured
one, and the unbound `editor-native`/`editor-neovim`/`editor-vscode` actions toggle
one regardless of `editor`. A built-in editor's button opens a menu to show or
hide it or shut its server down (`shut_down_editor`, also the unbound
`shut-down-neovim`/`shut-down-vscode` actions; Neovim refuses with unsaved
changes); `GET /api/editors` lists the running ones, and every tab closes the
surface on `editor_shut_down` (VS Code's iframe remounts, `vscodeEpoch`).
VS Code's last shutdown is resent by id on connect and lag, so tabs that missed
it close the surface too, and until `GET /api/vscode` starts it again, proxied
requests from iframes still open get 503 rather than restarting it.

### VS Code

With `editor = "vscode"`, `prefix + e` toggles VS Code over the active pane
(`VscodeSurface.tsx`), pinned and hidden by a double Esc like the Neovim
surface; only one of the two
covers a pane. `src/vscode.rs` lazily spawns one VS Code server per oodi
server, without a connection token, on a private Unix socket, and proxies
`/vscode/` (HTTP and WebSocket) to it behind `auth.rs`. `[vscode] server`
picks it, read when it starts: `code` (default) runs `code serve-web` from an
installed VS Code (`code` on `PATH`, else the macOS app bundle), which
downloads the matching server on first use; `openvscode-server` (on `PATH`)
is opt-in. A program only the pane shell's `PATH` has is found as plan limits
find agent CLIs (at startup too, so the editor list shows it), and the server
then runs with that `PATH`: `code` sets `VSCODE_CLI`, so VS Code doesn't
resolve the shell environment itself. The surface first calls `GET /api/vscode`, which starts the server
and reports `ready`, `license`, or an error. The desktop `code` CLI doesn't
enforce the VS Code Server license, so oodi asks once per profile
(`POST /api/vscode/license` writes `<state dir>/vscode/license-accepted`) and
then always passes `--accept-server-license-terms`. The server runs in its own
process group, since `code` is a wrapper that starts several processes, under a
`/bin/sh` watchdog (`WATCHDOG`) that kills the group when its stdin, a
close-on-exec pipe from oodi, closes, so a killed or upgraded oodi takes it
along. It doesn't inherit what oodi sets for panes (`PANE_ENV`) or the outer
terminal's variables. `shutdown` (exit, upgrade) keeps reconnecting windows
from starting it again; a failed upgrade calls `resume`. `SERVER` is held to
spawn, not while the server starts listening. User
data and extensions are per profile (`<state dir>/vscode`, the same layout for
both servers). The iframe is same-origin,
so the surface replays its keydowns to the keybinding hook and swallows those
oodi handles; `prefix prefix` dispatches the prefix to VS Code's focused
element (`sendPrefixToVscode`), with the US-layout `code`, Shift, and legacy
key codes VS Code and xterm.js read (`prefixKeyMessages`). Webviews come from another origin (`vscode-cdn.net` for `code
serve-web`), so their keys reach oodi only as VS Code re-dispatches them,
after the webview saw them; focus moving into them selects the pane through
the page's `blur`. Moving an iframe in the DOM or changing its `src` reloads VS
Code: each time it's shown, it reloads only when the pane's folder differs from
the one in VS Code's address (`vscodeFolder`, which also follows VS Code
opening another). That folder is the pane's worktree root, else its cwd, never
one on another host (`PaneSnapshot.cwd_remote`): `workspaceFolder` in
`lib/vscodeFolder.ts` and `SessionManager::editor_folder` agree. Over a pane
of a sandboxed session, the surface warns once per session that VS Code runs
on the host. WKWebView rejects VS
Code's `navigator.clipboard` reads, so in the macOS desktop app Cmd+V in its terminal
skips VS Code and takes the Edit menu's paste. Don't grant the webview clipboard access:
WebKit's preferences and WebView2's permission let any frame read it without a gesture.

The extension in `extras/vscode` is embedded and installed into the profile's
extensions on each start, registered in VS Code's `extensions.json` (the
server ignores `--builtin-extensions-dir`) under a folder named with a hash of
its files, so any change makes VS Code rescan it. It connects back over
`OODI_VSCODE_SOCKET`, which carries newline-delimited JSON: `user` (shared
settings and keybindings, on connect and when their paths change), `style` (the
base16/24 `color_palette` and the terminal font, on connect and on every
change), and `open`
(`editor = "vscode"`, `vscode_open`, `oodi open-editor`), with the folder the
surface shows over that pane: windows showing another folder ignore it, and
one showing it replies `opened` with the open's `id`. The last open is
replayed to extension hosts that connect before any replied (for up to 5
minutes: a license prompt, a first start, a reload into that folder) and for
30 s after, for other windows; shutting VS Code down drops it. The extension writes the palette and font to user
settings (color customizations and the editor and integrated terminal font,
the editor at 80% size;
`oodi.syncTheme` and `oodi.syncFont` turn them off), which VS Code for the
web keeps in the browser. Bundled fonts are web fonts, so the surface copies
this page's `@font-face` rules into the iframe on each load. Change both sides
of this protocol together.

`[vscode] desktop` (or `settings`, `keybindings`, `extensions` paths) shares
desktop VS Code's user files and extensions, the default profile's or
`profile`'s (by name, from desktop VS Code's `globalStorage/storage.json`,
honoring its use of the default profile's resources). The server parses the
JSONC files and sends them as `user`; the extension, handling messages in
order, merges them into `vscode-userdata:/User/settings.json` and
`keybindings.json` three ways (`extras/vscode/merge.js`, against the shared
files as last applied, kept in `globalState`): what the shared file changed
applies, keybindings in its order (the last match wins) with those added here
before the shared one they preceded, and changes made in oodi's VS Code (`oodi.syncTheme`, settings
extensions write) stay; the theme and font keys it wrote stay, so they don't
flicker, unless the result turns their sync off, which gives back the shared
values (it then waits for VS Code to load the file before the `style` that
follows). These live in the browser's IndexedDB, so no file on disk can
seed them, and machine settings ignore application-scoped keys.
`link_extensions` registers shared extension folders in `extensions.json` by
absolute location, reading a source's own `extensions.json` (or a profile's,
none if it has none; minus `.obsolete`) when it has one, and replaces those `<state
dir>/vscode/linked-extensions.json` lists; it runs on each start and, while the
server runs, whenever a source folder changes (desktop VS Code installing or
updating one), watching its nearest existing ancestor while it is missing. Entries carry no gallery metadata, so oodi's VS Code never
updates them itself. With `openvscode-server`, Microsoft's and GitHub's
closed-license extensions (`microsoft_only`) aren't linked, as they run only in
Microsoft's builds. VS Code's `asExternalUri` returns `localhost` URLs
unchanged (`code serve-web` sets no tunnel provider), so extensions serving
pages on the server's localhost work only from a browser on the same machine;
`docs/vscode.md` lists this with other desktop extensions that can't run.
Sign-in flows return cross-site to `/vscode/callback`, which carries no
`SameSite=Strict` cookie: `auth::return_same_site` answers such a document
request without credentials with a `Refresh` to the same URL, as `/pair` does.

### Sandboxed sessions (Multipass)

A session's `Runtime` (`session/mod.rs`, persisted) is `Local` or `Multipass {
mounts, shell }`. Sandboxed sessions share one instance (`[multipass]`,
`multipass::instance_name`: `oodi-sandbox`, `-<profile>` appended). Mounts are
host directories mounted at the same path (`check_mount` refuses home and its
ancestors), so cwds mean the same on both sides; `mounts` adds the git dir a
worktree root's `.git` file names (a linked worktree's repository), without
which Git in the guest finds no repository. Worktrees made or opened in a
sandboxed session are added to its mounts (`with_mount`); validation reads
the filesystem, so it runs off the lock. A guest pane's PTY runs the
hidden `oodi guest-shell` (`multipass.rs`), which under a file lock creates
(cloud-init generated from `extras/image/provision.sh` and
`install-agents.sh`, shared with `just vm` and the agent image) or starts the instance,
launching, without `[multipass] image` or `cloud-init`, the release's agent
image for the host's architecture (`agent_image`: this version's asset, else
`latest`'s, resolved to its release URL; `OODI_AGENT_IMAGE_RELEASES`
overrides the releases URL, which browser test stacks serve from loopback),
else the stock `26.04`, also after a launch that failed before cloud-init
(`retries_stock`, deleting the instance it left), with the same cloud-init
either way,
mounts, installs this version's Linux binary at `GUEST_BIN` (copied from a Linux
host if the copy runs there, else the matching release, or the latest, recorded
in `INSTALLED_FOR` so it isn't fetched again) with agent hooks, writes the bash/zsh/fish
integration (OSC 7 with the guest hostname, OSC 133), printing progress in the
pane, then execs `multipass exec … <shell> -l`, which reads the guest token
from a guest file (`GUEST_TOKEN`), never arguments, which process lists show.
Until the first OSC 133 mark the pane counts as running a program. On failure
it waits for Enter. A shell that exits nonzero while the instance no longer
answers (stopped, deleted) gets an offer to start or create it again, so
sessions survive; the wrapper ignores the terminal's job-control signals while
the shell runs. `[multipass] copy` lists home files sent as a ustar archive
(symlinks followed) on each start, skipped when its hash matches the guest's
`COPIED`. `GET /api/multipass` (`InstanceStatus`) and `POST
/api/multipass/{start,stop,restart,delete}` back the status bar's
`MultipassButton`; actions refuse while a pane holds the setup lock. Files reach Multipass on stdin (`--cloud-init -`,
`write_in`), never by host path: snap Multipass can't read the host's `/tmp`
or hidden directories.

Guests reach the server through `POST /api/multipass/bridge`, which the wrapper
calls with the host token and the instance's default gateway: the server binds
a second listener there (unless it listens on all addresses), allows that
authority, and returns it with the guest token (`state.guest-token`, kept so
shells survive restarts; `restore_bridge` rebinds at startup). `auth::protect`
lets the guest token reach only `guest_route`s (pane notify, agent status,
telemetry, widgets, `/api/notify`), drops `X-Oodi-Agent-Pid` (guest pids name
no host process), sets no cookie, and `server::guest_scope` checks the pane is a
guest's. Never widen this without considering that the guest is untrusted.
Guest panes use the Posix dialect, OSC 7 under a mount from the guest host is
local (`Guest::mounted`), the `/proc` cwd fallback is off, and the foreground
group comes from OSC 133 marks (unix `Probe`), as for WSL. Host-typed
editor opens pass `--kind pane`, and the CLI takes a 403 as `$EDITOR`. Pasted
images and captures are copied into the guest's `/tmp`.

### Browser surface

`prefix + b` (`browser` action) toggles a browser over the active pane
(`BrowserSurface.tsx`), or moves it there; it is pinned and hidden by a double
Esc like the Neovim surface, and only one surface covers a pane. Unlike an
iframe, which can't take keys from a cross-origin page or show the many sites
that refuse framing, it is a canvas showing one headless Chromium per server
(`src/browser.rs`), so `localhost` means the server. `ClientConfig.browser` says
whether Chrome or Chromium was found (`PATH`, then the macOS app bundles); Unix
only. The profile (`<state dir>/browser`) keeps logins and the last web page
(`oodi-last-url`), which is reopened whenever Chromium starts, and a tab
reconnects by itself after a crash or an upgrade, so both only flash a spinner.
`[browser] search-url` sets where the address bar searches (`addressToUrl`).
`block-ads` (`--host-resolver-rules` from `extras/browser/ad-hosts.txt`) and
`block-autoplay` (`AUTOPLAY_SCRIPT`, in every frame: `Target.setAutoAttach`
reaches iframes in other processes) default on and are read when Chromium
starts, so changing either restarts it. A playing video keeps the page
painting, and each paint is a full-size JPEG. Activation doesn't reach
cross-origin children, so the script posts input down to frames with
`allow="autoplay"`, which count as activated for 5 s, like a click on them.

Chromium is driven over `--remote-debugging-pipe` (fds 3 and 4, NUL-delimited
JSON), so it opens no port and exits when oodi does. There is one page: a page
opening another (`target=_blank`, `window.open`) navigates it instead, and
JavaScript dialogs are answered automatically. A popup still on `about:blank`
after 5 s is closed, and a page crashing three times in a minute is replaced with
a notice and no longer reopened. Internal pages Chromium opens
itself are left alone, so only targets whose `openerId` is ours count.
A person drives this browser, so it doesn't report automation:
`--disable-blink-features=AutomationControlled`, and the user agent and its
metadata read as the desktop browser. Agent-driven control (such as MCP tools)
should report it, so keep that out of this path.

`Page.screencastFrame`s are acked at once, and each socket sends a tab the
latest frame only after the tab acks drawing the last, so a slow link skips
frames. The screencast can't be trusted for a quiet page's final state: it
misses a paint made while it attaches, and its last frame may be low resolution.
So `Browser::settle` captures a screenshot after 150 ms of quiet; frames right
after a capture don't count as paint, since a capture itself makes one. Sockets
exist only while the surface is shown.

CDP reports neither the cursor nor the selection, so both use `Runtime.evaluate`.
`track_cursor` asks what is under the pointer at most every 50 ms, and tabs get
only keywords from `CURSORS`, since a page's `url()` cursor would load in the
tab. Cmd+C (Ctrl+C off macOS) sends `copy` for the selection, never a password
field's, and starts a `ClipboardItem` write with a promise, within the key
press, as Safari requires. It covers selections, not a page's own copy buttons,
whose writes stay in Chromium.

The device scale is process-wide, from the first viewer (at most 2):
`--force-device-scale-factor` is the only way to get 2x frames, and
`setDeviceMetricsOverride` must pass scale 0 to keep it. Sizing follows the PTY
rule: the first tab owns it until another sends input, and a click claims it
only on release, since its coordinates are for the frame the tab was showing.
Keys whose text comes from the browser (dead keys, IMEs, AltGr) and the client's
paste chords aren't canceled, so they reach `input` and `paste`, and `prefix
prefix` goes to the page when the browser covers the active pane. Headless
Chromium on macOS maps no editing chords, and elsewhere doesn't map a Mac's, so
`editing_commands` sends CDP `commands` based on the tab's platform (`?mac=`) and
the server's; with neither a Mac, Chromium maps them itself.

### Layout tree — the shared contract

`Layout` (`src/session/layout.rs`) is a recursive binary tree:
`Leaf` / `VSplit` / `HSplit`. It is serialized with serde `tag = "type"`,
`rename_all = "snake_case"`, and the frontend's `LayoutNode`
(`frontend/src/state/types.ts`) plus `computeRectsAndDividers` in
`frontend/src/state/layout.ts` decode it into percentage-based rects.
When the shown window's layout changes, `useLayoutMotion` gives each rect the
one it moves `from` (new panes grow from the outer edge of their split, closed
ones leave a box shrinking to it, dropped when their window isn't shown), and
`lib/paneMotion.ts` animates boxes with the Web Animations API: a pane's
terminal is held at its final size and surfaces over panes are revealed by a
clip, so contents resize once. A change mid-motion starts from where the box
shows; dividers take no input until boxes settle. **After changing Rust wire types, run `just protocol`.** Test-only `ts-rs`
derives generate `frontend/src/generated/protocol.ts`; frontend aliases preserve
existing import names. The generated layout is a discriminated union.

### Protocol magic numbers and session routing

`switch_window` uses sentinel indices: `-1` = next, `-2` = prev, `>=0` = absolute.
Resolved by the shared `resolve_index` helper in `manager.rs`; the senders live
in `useKeybindings.ts` and the REST window API. There is no server-side
`switch_session` command: session changes are URL navigation, and `last-session`
uses tab-local `sessionStorage`. Keep the URL/session-name routing and shared
window/pane selection behavior in sync.

### Config + keybindings (the data-driven keymap)

Config is a TOML file at `$XDG_CONFIG_HOME/oodi/config.toml` (falling back to
`$HOME/.config/oodi/config.toml`), parsed in `src/config.rs`. All fields
optional: `prefix` (tmux-style, e.g. `"C-a"`), `shell` (CLI `--shell` still wins),
a `[keys]` table mapping **action name → key** to override defaults, appearance
settings (wallpapers, shaders, sorting, animations, pane titles, and window-grid
count), a `[terminal]` table of emulator options, an optional `[log]` table,
and `appearance` with dark and light color schemes. `deny_unknown_fields` makes typos a
config error, so update `generate_config_toml` and tests when adding fields.

`[terminal]` holds `cursor-blink`, `scrollback` (lines; libghostty's limit is
bytes, so `lib/paneTerminal.ts` converts it), `font-size`, `font-family`,
`font-weight`, `allow-transparency`, `disable-stdin`, `macos-edit-keys` (Cmd
editing chords as readline keys, `lib/macEditKeys.ts`; `useKeybindings.ts`
lets them through), `smooth-scroll-duration` (Neovim and file preview scrolling), `cursor-animation-duration` (Neovim cursor moves), and
`cell-background-opacity` (the Neovim surface's colored cell backgrounds over a
transparent background). Keys are **kebab-case in TOML but camelCase on the wire**
— `TerminalOptions` uses `rename_all(serialize = "camelCase", deserialize = "kebab-case")`
so the same struct round-trips both ways. Unset fields serialize as `null`, and
the frontend applies its `CONFIG_DEFAULTS` (`state/configDefaults.ts`).

`[native-editor]` holds `format-on-save`, `vim` (both default off), and
`virtual-text` (default on), sent flat as `ClientConfig.format_on_save`, `vim_mode`, and
`virtual_text`; `vim` and `virtual-text` are in `ConfigUpdate`, so Settings
can toggle them. Virtual text (`lib/nativeEditor/virtualText.ts`) shows each
line's most severe diagnostic after it, leaving out hints.

There are dark and light schemes. `appearance` (`auto`, `dark`, `light`)
picks the shown one; `auto` uses the system color mode browsers report
(`?color_mode=` on `/ws/control`, then `system_color_mode` on change and focus;
last report wins), held in `SessionManager` and passed to `resolve_binds`. The
shown variant is shared server state, like the theme PTY color queries answer.
`ClientConfig` carries `theme`/`color_palette` for it, its `color_mode`, and
both `dark_theme`/`light_theme` for previews and the first-paint cache.
`[theme-dark]`/`[theme-light]` are inline base16 (`base00`–`base0F`) or base24
(adds `base10`–`base17`) palettes. `colors-dark`/`colors-light` may instead name
a palette in the config colors directory, an absolute or `~/`-relative YAML
path, or an HTTP(S) YAML file; both top-level and `palette`-wrapped documents
are supported. An inline palette takes precedence. Schemes in `extras/colors/`
are compiled in (`BUNDLED_COLOR_SCHEMES`) and resolvable by name; a
colors-directory file of the same name wins. Unset, the server uses
`oodi-default-dark`/`oodi-default-light`. The frontend's
`FALLBACK_DARK_THEME`/`FALLBACK_LIGHT_THEME` (`state/startupTheme.ts`) mirror
them for first paint and are checked by a Rust test.
`BaseTheme::to_theme`
translates it to a `Theme` (fg/bg/cursor/
selection + 16 ANSI colors) using the canonical tinted-theming ANSI mapping. **base24
is auto-detected by the presence of all of `base10`–`base17`** (all-or-nothing; a
partial set falls back to base16); base24 then uses the dedicated bright slots
`base12`–`base17` instead of reusing the normal accents. The translation happens on
the **backend** — the browser receives a finished `Theme`. Live reload updates themes and transparency in place. Only construction-option changes
(fonts, scrollback, etc.) rebuild terminals; unrelated config changes
and shader updates keep emulator instances and sockets alive.

`config.rs` is the **single source of truth for keybindings**: `DEFAULT_BINDS`
holds the tmux-style defaults, `resolve_binds` merges `[keys]` overrides over them,
and the resulting `ClientConfig { prefix, binds: [{key, action}] }` is serialized to
the browser. Actions are kebab-case strings (`split-vertical`, `new-session`, …),
each mapping 1:1 to a case in `runAction` (`useKeybindings.ts`). **To add a binding
you must touch both:** add the default in `config.rs` and the handler case in
`useKeybindings.ts`. `0-9` window-select is special-cased in the frontend, not in
the bind table, as are VS Code's keys (`lib/workbenchKeys.ts`, `vscode-keys`),
which run actions without the prefix on the focused pane or popup (terminal
ones only from its terminal), after the prefix and its bindings, and are left
to VS Code while it has focus.

`useKeybindings.ts` parses the configured prefix (the frontend matches `C-`/`M-`
modifiers + key),
captures keys in the capture phase, and on the second keystroke either sends a
`ClientMessage` or opens an **overlay** (`components/Overlay.tsx`): `prompt`
(rename window/session, new session), `keys` (keybinding help), `command`
(command palette), `picker` (colors/fonts), or `confirm`. While an
overlay is open the keybinding hook early-returns so typing goes to the overlay,
not the terminal.

**Shader wallpapers:** `shaders` provides native WebGPU generators and effects. The
wallpaper is an ordered stack of `[[wallpaper-shader]]` layers (`ShaderLayer`: shader,
enabled, blend mode, opacity, interactive, params; at most `MAX_WALLPAPER_SHADER_LAYERS`).
`wallpaperRenderer.ts` registers enabled layers as sibling nodes under one core renderer,
so an effect processes every layer beneath it, and reconciles edits in place. The
`wallpaper` image, if any, is an `ImageTexture` node beneath them; core never repaints
when media loads, so the renderer hooks its texture upload, and `ShaderWallpaper` shows
a DOM copy of the image until the canvas has drawn it (or when WebGPU fails). A changed
image gets a new node, since the loader ignores URL changes while a load is pending.
The loader rasterizes SVG only for URLs ending in `.svg`, so the renderer checks the
type (`HEAD`, or the `data:` prefix) and appends `#.svg`. An image
alone stays a plain DOM background. `ClientConfig.wallpaper` is the configured value;
`wallpaper_url` is what browsers load: `wallpaper.rs` serves local images and fetches
remote ones (no CORS needed, `image/*` only, size-capped, sandboxed CSP) at
`/wallpaper?source=<value>`. Settings validates the field through
`GET /api/wallpaper/check` (debounced, `useWallpaperCheck`), which returns that URL;
an edited wallpaper previews once checked, and a checked remote image fills the cache. Stack and
parameter changes may restart simulations. It adds runtime FPS, resolution, pause, seed,
and cursor controls. No terminal post-processing. `wallpaperCatalog.ts` resolves IDs and
kebab-case parameters. `just sync-shaders` regenerates parameter metadata and lazy loaders
from the pinned package (the `generators`/`effects` lists in `scripts/sync-shaders.mjs`)
and oodi's own shaders (its `local` set, listed among them), `defineShader` definitions
with a raw `wgsl` body in `frontend/src/shaders` (e.g. the pixel-art `Aquarium`). The script
runs under Bun and imports them, so they import only `shaders/std`. Their props without `ui`
aren't config parameters: the renderer sets `cssWidth`, the canvas width in CSS pixels, since
core's `logicalViewportSize` is that size times the capped device pixel ratio.
`just test-frontend` checks that metadata is current. The session-only override replaces
the whole `wallpaper_shaders` stack. GPU failure leaves the image or the theme background visible.
Core rendering has no telemetry collector.

`PANE_BORDER_STYLES` in `lib/paneSwitchBorder.ts` is a CSS-masked one-shot border
draw on the pane you switch to, controlled by `pane-switch-border` and
`pane-switch-border-speed`. Unknown border IDs fall back in the frontend, and `animations = false` disables
both animated shader and border effects.

**Modal backdrop:** every Astryx `Dialog` shares one `dialog::backdrop` rule in
`index.css`, driven by `backdrop-blur` and `backdrop-dim`. `useModalBackdrop`
(`hooks/useModalBackdrop.ts`) publishes them as `--btm-backdrop-blur` /
`--btm-backdrop-dim` on `:root`, from the effective config so Settings previews
them. There is deliberately no pane shader behind modals.

**Key overlay:** `KeyOverlay.tsx` shows pressed keys (status bar button,
`toggle-key-overlay`, `?keys`; per tab, in `localStorage`). Its window capture
listener runs before every surface's; `useKeybindings` calls `keyCaster.note`
for the prefix, bindings, and repeats in the same dispatch, and the key is
committed after it (`lib/keyCast.ts`; a synthetic copy right after a real key
replaces it, as `MobileKeyBar`'s do). It is a manual popover shown again when a
modal dialog opens, so it stays above the top layer. Input to a terminal is
held until its pane socket says whether it was hidden (`lib/terminalInput.ts`):
while the overlay shows, sockets send `{type:"watch_input",on}` and get
`{type:"input_mode",hidden,inputs}`, `hidden` meaning any check since the last
report hid input (`null` on Windows, which can't tell) and `inputs` the frames
received before it. `PtyHandle::hidden_input` (canonical mode without echo: a
password prompt, not a raw-mode program) is checked, while a socket watches, by the reader before
each chunk's output goes out, so a prompt's report precedes it, and around each input
frame. Unknown or unanswered input (2 s) shows as hidden. `[key-overlay]` sets
`mode` and `position`.

**LaTeX overlay:** frontend-only. `lib/latexDetect.ts` is a pure, tiered
heuristic detector (explicit delimiters → bare `[`/`]` blocks → `$…$` → bare
`( … )`) tested by `frontend/latex-detect.test.ts`; add fixtures there when
tuning it. `lib/latexScan.ts` (`useLatexScan`) reads the viewport ± a margin from
the emulator buffer, debounced, and validates candidates with KaTeX, which is
lazy-loaded via `lib/katexRender.ts` on the first candidate. wterm has no
render event, so `TerminalPane` pokes the scanner after each `term.write`. `toggle-latex` flips per-pane local UI state (`latexPanes` in
the store, not server state); `LatexOverlay.tsx` highlights source cells with
`term.setDecorations` (positioned divs over the rows), whose absolute buffer
lines go stale on every rescan.

**Live config reload:** `main.rs` watches the config file's _parent dir_ with
`notify` (to catch editors' atomic rename-on-save), debounces, re-resolves, and
broadcasts a new `Config`. A parse error logs and **keeps the last good config**
(the defaults at startup); `ClientConfig.config_error` carries the error: a banner
above the panes until the file loads, with the message in a `config-error` overlay.

**Session-only overrides:** the command-palette pickers and settings appearance
overlay send `update_config` and don't touch config.toml. They can override
the appearance, color schemes, fonts, animations, wallpapers, and shader/border settings.
`SessionManager` keeps the last-loaded `FileConfig` plus an accumulated
`ConfigUpdate` override layer, and `resolve_with_overrides` re-resolves the
`ClientConfig` from the two on every change. The overrides are for trying
settings out: they're dropped on restart and by `set_file_config`, i.e. on _any_
config-file reload. The settings dialog's Save sends `save_config`, which
merges the overrides plus its draft into config.toml with `toml_edit`
(`config/save.rs`, keeping comments and other settings), resolves its remote
palettes, and only then writes through symlinks, renaming a temp file over the
target, and installs it; the watcher skips the echo (`is_saved_config`). Saves
and reloads hold `CONFIG_LOCK` (`main.rs`) throughout, so concurrent saves
from several tabs each keep their changes. A read-only file, as Nix and Home
Manager install, fails with an error toast and the dialog shows its TOML to
copy. Anything added to the editor or pickers therefore needs a field in
`ConfigUpdate`, `ConfigUpdate::merge`, `resolve_with_overrides`, and
`config/save.rs`, plus the
generated protocol if the wire type changes.

## Asset embedding

`server.rs` uses `rust_embed` to compile `frontend/dist` into the binary at
build time. The binary serves the frontend from memory, so it works from any
working directory — no runtime dependency on the `frontend/dist` folder.
Vite's content-hashed `assets/` are served `immutable`; other files `no-cache`
with an ETag. Only these routes are compressed (gzip, Brotli; not woff2), since
compressing streamed responses would hold them back.
`ws/nvim.rs` embeds the Neovim plugin (`extras/nvim`) the same way and unpacks
it beside the Neovim socket each time it starts the built-in Neovim.

## Access boundary

Every backend route, WebSocket upgrade, and MCP call passes through `auth.rs`.
A profile's owner-only `state.token` contains its access credential, or
`OODI_AUTH_TOKEN` supplies one. Browsers use the token as their password; Vite's
frontend has an access-token form. Automation sends `Authorization: Bearer …`.
The token must be at least 4 URL-safe ASCII characters. Host and browser Origin
are checked against the local authority and explicit `--public-url` values;
forwarded headers do not grant trust.
PTY shells receive `OODI_AUTH_TOKEN` so generated notification hooks work.
`--public-url` adds explicit origins/authorities for Vite or a reverse proxy.
`--tailscale` (`tailscale.rs`) runs `tailscale serve` for the listening port and
allows that tailnet HTTPS origin once Tailscale reports it (`Auth::allow`). The
Serve config is machine-wide: oodi refuses a port whose route serves anything
else, and removes only a route it created, recorded in `state.tailscale` before
the command runs; setup and shutdown share a lock, so shutdown waits for a
command in flight. Once serving, it rechecks the route every 30 s and sets it
up again if it's gone.
Tailscale's identity headers are not trusted, since local processes can reach
the loopback listener too.
Its status (`TailscaleStatus`: starting, serving, error) is pushed to control
sockets as `ServerMessage::Tailscale` and is in `/api/info`; the side nav's
`TailscaleButton` shows it, with a QR code of a pairing link while its
popover is open and a button copying a link with a fresh code (issued in the
click, a `ClipboardItem` promise, as Safari requires): `POST /api/pair` issues
a random code (single use, valid 2 min, at most 16 pending). `GET
/pair?code=` is a page that leaves the code unspent, so link previews and
scanners can't use it up; its Sign in button posts it to `POST /pair` (Origin
required), which `protect` exchanges for the auth cookie and a redirect to
`/`, same-site since the post is. These are
the only unauthenticated routes; the
token itself never enters the URL. The desktop picker can start a kept-running desktop
server with `--tailscale`, on a saved port (`tailnet-port`, chosen below the
ephemeral port ranges); its card polls the status while shown.
Never print credentials, put them in URLs, or bypass this middleware for new APIs.

oodi connect reaches servers through a relay that routes by TLS SNI and never
decrypts. A registration beside the state file (`state.connect`, owner-only)
comes from sign-up: `oodi connect [INVITE]` or Settings → Connect post an
invite code to `POST /api/connect/register`, which redeems it with the relay's
sign-up API (`connect/signup.rs`, `https://connect.btmux.net/v1/machines`; the
hidden `OODI_CONNECT_SERVICE`, `OODI_CONNECT_SERVICE_CA`, and
`OODI_CONNECT_ACME` = `none`/`staging`/URL override it for tests; a lost
answer is retried under the same random request ID, for which the relay gives
the same machine), saves the registration, once `Registration::check` finds it
can start, with a self-signed placeholder and Let's Encrypt as its CA (the
owner agrees to its terms there), and calls `connect::start`, which startup
calls too: relayed sign-in, the status, and the tunnel come up without a
restart. The hidden `oodi connect-dev` writes a registration by hand for
development. `connect/tunnel.rs` keeps one
outbound QUIC connection to the relay (ALPN `btmux-tunnel/1`, verified against
the relay's tunnel CA, `relay_ca`, so renewing its certificate breaks nothing),
registers its hostname (one JSON line, answered `ok`; the relay is
`relay/` in oodi-connect), and serves each stream the relay opens: TLS with the machine's
certificate, then HTTP/1.1 with upgrades into the same app, behind `auth.rs`.
A handshake gets 10 s, and a stream dropped before its handshake finished is
reset, not finished, since a stream's slot (1,024 per tunnel) frees only once
the relay closes its side too, which a relay does on a reset but not on a
FIN. It tries the relay's addresses staggered (RFC 8305) and reconnects with
backoff, including after an upgrade's exec; the relay closes a hostname's old
tunnel when it registers again, with code `0x10`, on which the client waits
the longest backoff (30 s), as two copies of a registration would otherwise
take turns. Shutdown closes the tunnel (code 0, waiting up to 1 s for the
relay to see it), so the relay drops the route at once rather than after its
idle timeout. With `acme` in the registration (`connect-dev --acme
staging|production|URL --accept-acme-terms`), `connect/acme.rs` gets the
machine's certificate from that CA by TLS-ALPN-01 through the relay: the CA
connects to the hostname with ALPN `acme-tls/1`, the relay routes it here by
name, and the tunnel's cert resolver (`Certificates`) answers with the
challenge certificate; such connections never reach the app. Orders wait for
the tunnel; certificates are reissued when self-signed, from another CA, or at
a time drawn once in the CA's renewal window (ACME Renewal Info, refreshed as
its `Retry-After` says; such orders name the certificate they replace, which
exempts them from rate limits), else at two thirds of their lifetime, and
saved into the registration with the account they were issued to
(`issued_to`); the account is in `state.acme`, as is an order being finalized,
so an interrupted attempt collects its certificate instead of ordering again.
Requests have no deadline of their own, so each attempt gets 10 minutes; a
rate limit waits for the CA's `Retry-After`. A registration that changes name
or CA stops renewal until a restart.
Until btmux.net is on the Public Suffix List, Let's Encrypt issues at most 50
new certificates a week for all of it. `connect/mod.rs` marks
relayed requests with `Tunneled`, from the tunnel or the hidden
`--connect-listen` listener that accepted them, never from a header.
`protect_relayed` never accepts the access token in any form (Bearer, Basic,
its cookie, `/pair`, the guest token): with no registration loaded it refuses
relayed requests outright, and otherwise requires the registration's exact
Host and Origin, refuses `Sec-Fetch-Site: same-site` (other machines share the
parent domain), and requires Origin on changes and upgrades. Signing in takes
a passkey enrolled on the machine (`connect/passkeys.rs`, webauthn-rs, user
verification required): the hidden `oodi connect-enroll` asks the server
(`POST /api/connect/enrollments`) for a one-time link (5 min, code in the URL
fragment), and the server's own pages (`/connect/login`, `/connect/enroll`,
`connect/signin.js`, strict CSP) run the ceremonies. Passkeys live in
`state.passkeys`, bound to the registration's hostname. A sign-in sets
`__Host-oodi_session`, HMAC-signed under `state.session-key`
(`connect/session.rs`, 7 days), valid only while its passkey is enrolled;
sign-in state is sealed (AES-GCM, under a key that also takes a per-process
salt, so a restart can't revive a finished sign-in) into the response rather
than stored, so unauthenticated starts can't crowd out the owner's, and starts
are rate-limited. A machine holds at most 10 passkeys, which keeps that state
within the 64 KiB request limit. Relayed connections are served by
`connect::serve`, whose I/O can be cut: a signed-in request registers its
connection with `Passkeys::track`, and removing its passkey, signing out
everywhere, or expiry (checked each minute) cuts it, ending the WebSockets
(terminals) it carries. Without a session, page loads get the sign-in page
(401) at their own URL, which points to enrolling while no passkey is, and other requests a 401 marked `X-Oodi-Login:
passkey`, on which the app reloads; `/connect/login` itself goes home once
signed in, and `?reauth` signs in again despite a session. Over the relay,
enrolling, removing passkeys (`oodi connect-passkeys`), and signing out
everywhere take a sign-in under 5 minutes old, and `POST /api/pair` is
refused. Relayed
tabs get no browser or VS Code surface: their routes return
403, and `relay_event` rewrites each relayed control socket's config
(`relayed`, no `browser`, no `vscode` editor), which the store's surface
setters check. Relayed pane output is compressed (see `/ws/pane`).
`connect/status.rs` keeps what Settings' Connect tab shows (`ConnectStatus`:
the tunnel's state, the certificate, ACME renewal, the passkeys), updated by
the tunnel, the ACME maintainer, and `Passkeys`, and pushed as
`ServerMessage::Connect` on connect and on change. The tab manages passkeys
through the `/api/connect/*` routes the CLI uses; over the relay, a 403 asking
for a fresh sign-in shows a link to `/connect/login?reauth`.
Team mode (`src/team/`, on when `[team] url` is set, read once at startup
by `config::load_at_startup`: config that fails to load still yields it, and
once `state.users` exists, a config it can't read or tell `[team]` from
stops startup, so a typo can't turn it off) signs members in with discoverable passkeys at that
URL (RP ID its host): `/connect/login` serves its page, `signin.js` reads the
endpoints from `data-*` on `<main>`, ceremonies are under `/team/` (sealed
state, the start rate limit), and the session is `__Host-oodi_member` under
`state.session-key` with the label `team:<host>`, naming a random session ID
that `state.users` (`users.rs`: members, roles, a list of sign-in methods,
their sessions, invites) maps to an enabled member whose passkey is still
enrolled; signing out (`/team/logout`) removes that session first. Team mode
turns off oodi connect's owner passkeys (409), since signing out everywhere
rotates `state.session-key`, which must never rotate in team mode. `protect_team` resolves each request to
an `auth::Principal` in its extensions: `Member` by that cookie, `Admin` by
the token only as Bearer (never relayed), `Guest` as before; Basic and the
token cookie fail, `/pair` and `/api/pair` are refused, and others get 401
with `X-Oodi-Login: passkey` (page loads, the sign-in page). Outside team
mode every signed-in request is `Admin`. `auth::refuse_non_admin` guards
admin-only routes (upgrade, shutdown). While no enabled admin has a passkey,
the sign-in page is the bootstrap form: the token (never relayed) or a setup
code from `oodi team-setup` (`POST /api/team/setup`, Bearer only; single
use, 15 min, in the link's fragment), a name, and a passkey make the first
admin. Relayed requests reach team sign-in only when the connect
registration's URL is the team URL. `oodi team-seed` (hidden) enrolls
members whose keys tests hold; `// browser-test-stack: team` seeds Ada
(admin) and Bob, `team bootstrap` both as members, and `signInAs` in
`browser-test-utils.ts` signs one in with a virtual authenticator. The app
sends passkey 401s to `/connect/login?then=<path>` (`lib/signIn.ts`), which
Vite proxies with `/team/`; `signin.js` follows `then` only to its own
origin, judged from the parsed URL.

Only one running server may own a persistence profile (held OS file lock).

Control commands may carry `request_id`; each gets a `command_result` with the
same id and an optional error, sent only to its originating socket. State remains
server-authoritative and shared, including active window/pane selection; session
navigation in the URL is per browser. Lagging control sockets resnapshot config
and state. Lagging PTY sockets disconnect and reconnect to a fresh replay.
Sockets can die without closing (a laptop that slept, a VPN route change):
the server pings control, pane, and editor sockets (`ws/keepalive.rs`) and
drops peers silent for 45 s; tabs (`lib/liveness.ts`) give up on connects not
open in 8 s and, on wake (`online`, shown, or a timer firing late) or after
10 s without a frame, send `{"type":"ping"}`, dropping sockets that get no
frame within 3 s (longer while their send buffer drains) and retrying at
once. A reader held up by its own work (a full PTY input queue, a slow
control command or editor save) counts its peer alive and answers each second
(`Keepalive::busy`), so neither side takes a stall for a dead socket.
