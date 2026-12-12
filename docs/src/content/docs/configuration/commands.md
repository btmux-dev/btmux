---
title: "All commands"
sidebar:
  order: 4
---

Every `oodi` command and flag, as `--help` prints them. Run without a
command, `oodi` starts the server.

Inside a pane, commands talk to that pane's server. Elsewhere they find the
running server of `--profile`, or the default profile.

## Server

```text
Usage: oodi [OPTIONS] [COMMAND]

Options:
      --host <HOST>              [default: 127.0.0.1]
      --public-url <PUBLIC_URL>  Additional allowed HTTP(S) origins, e.g. a reverse proxy or Vite dev URL
  -p, --port <PORT>              [default: 8004]
      --profile <PROFILE>        Use an isolated, named session state profile. Without a profile, sessions are stored in the default state.json
      --shell <SHELL>            Shell to spawn. Overrides `shell` in config.toml when passed explicitly
      --no-browser               Do not open a browser tab on startup
      --tailscale                Serve over HTTPS on the tailnet (`tailscale serve`), at this port of the machine's tailnet name
  -h, --help                     Print help
  -V, --version                  Print version
```

## Environment

Set in every pane's shell:

| Variable              | Value                                             |
| --------------------- | ------------------------------------------------- |
| `OODI_PANE_ID`       | The pane's ID, the default target of commands     |
| `OODI_API_URL`       | The server's address, for the [REST API](../automation/rest-api.md) |
| `OODI_AUTH_TOKEN`    | The [access token](access.md)                     |
| `OODI_OTEL_ENDPOINT` | Where agents send [usage](../agents/usage.md)     |
| `OODI_BIN`           | The server's own binary                           |
| `TERM_PROGRAM`        | `oodi`                                           |

Read by the server: `OODI_AUTH_TOKEN` sets the access token instead of the
token file, and `OODI_CONSOLE_LOG` and `OODI_FILE_LOG` override the
`[log]` levels.

## Service and upgrades

### `oodi install`

Install oodi as a per-user background service so it starts at login and restarts on crash. The current `--host`/`--port`/`--profile`/`--shell`/ `--public-url` and the installing shell's PATH are baked into the generated unit. Uses launchd on macOS and systemd on Linux

```text
Usage: oodi install [OPTIONS]

Options:
      --print  Print the generated service unit to stdout instead of installing it
```

### `oodi uninstall`

Uninstall the background service created by `install` (stop it and remove its service unit)

```text
Usage: oodi uninstall
```

### `oodi restart`

Restart the background service (e.g. after updating the oodi binary)

```text
Usage: oodi restart
```

### `oodi upgrade`

Move the running `--profile` server to this binary in place, keeping its shells and scrollback

```text
Usage: oodi upgrade
```

### `oodi connect`

Connect this server to oodi connect with an invite code, to reach it from anywhere at its own `*.btmux.net` address

```text
Usage: oodi connect [OPTIONS] [INVITE]

Arguments:
  [INVITE]  An invite code (`btmi_…`); asked for if not given

Options:
      --accept-acme-terms  Agree to Let's Encrypt's Subscriber Agreement (https://letsencrypt.org/repository/), which issues this machine's certificate, without being asked
```

### `oodi team-setup`

Print a one-time link that sets up team mode's first admin at the team URL, where the access token can't be used (oodi connect)

```text
Usage: oodi team-setup
```

### `oodi version`

Print the oodi version and exit

```text
Usage: oodi version
```

## Agents

### `oodi claude`



```text
Usage: claude [options] [command] [prompt]

Claude Code - starts an interactive session by default, use -p/--print for
non-interactive output

Arguments:
  prompt                                Your prompt

Options:
  --add-dir <directories...>            More directories Claude can access
  --agent <agent>                       Agent for the current session. Overrides
                                        the 'agent' setting.
  --agents <json-or-file>               JSON object defining custom agents, or
                                        with --print the path to a file that
                                        holds one (e.g. '{"reviewer":
                                        {"description": "Reviews code",
                                        "prompt": "You are a code reviewer"}}')
  --allow-account-switch                When resuming, let your claude.ai
                                        account continue a session that was
                                        started with another account or an API
                                        key (only works with --print)
  --allow-dangerously-skip-permissions  Enable bypassing all permission checks
                                        as an option, without it being enabled
                                        by default. Recommended only for
                                        sandboxes with no internet access.
  --allowedTools, --allowed-tools <tools...>
      Comma or space-separated list of tool names to allow (e.g. "Bash(git *)
      Edit")
  --append-system-prompt <prompt>       Add text to the end of the default
                                        system prompt
  --autocompact <auto|tokens>           Auto-compact window size (auto, or at
                                        least 100k tokens)
  --ax-screen-reader                    Render screen-reader friendly output
                                        (flat text, no decorative borders or
                                        animations).
  --bg, --background                    Start the session in the background and
                                        return immediately. Prints the id that
                                        `claude attach`, `logs`, `stop` and `rm`
                                        take; `claude agents` lists them. With
                                        --resume <session-id>, continues that
                                        session in the background under the same
                                        ID, or starts a copy and says so when
                                        the session is already running
  --bare                                Minimal mode: skip hooks (those defined
                                        in settings and by installed plugins;
                                        features built into Claude Code and the
                                        hooks of your organization's managed
                                        plugins are unaffected), LSP, plugin
                                        sync, attribution, auto-memory,
                                        background prefetches, keychain reads,
                                        and CLAUDE.md auto-discovery. Sets
                                        CLAUDE_CODE_SIMPLE=1. Anthropic auth is
                                        strictly ANTHROPIC_API_KEY or
                                        apiKeyHelper via --settings (OAuth and
                                        keychain are never read). Third-party
                                        providers (Bedrock/Vertex/Foundry) use
                                        their own credentials. Skills still
                                        resolve via /skill-name. Explicitly
                                        provide context via:
                                        --system-prompt[-file],
                                        --append-system-prompt[-file], --add-dir
                                        (CLAUDE.md dirs), --mcp-config,
                                        --settings, --agents, --plugin-dir.
  --betas <betas...>                    Beta headers to include in API requests
                                        (API key users only)
  --brief                               Turn on the SendUserMessage tool, which
                                        Claude uses to message you
  --chrome                              Turn on Claude in Chrome
  --cloud [description|session_id|url]  Create a cloud session with the given
                                        description, or attach to an existing
                                        one by session ID or claude.ai/code URL
  -c, --continue                        Continue the most recent conversation in
                                        the current directory
  --dangerously-skip-permissions        Bypass all permission checks.
                                        Recommended only for sandboxes with no
                                        internet access.
  -d, --debug [filter]                  Enable debug mode with optional category
                                        filtering (e.g., --debug=hooks,mcp or
                                        --debug='!hooks,!mcp')
  --debug-file <path>                   Write debug logs to a specific file path
                                        (implicitly enables debug mode)
  --desktop                             Open in the Claude Desktop app instead
                                        of the terminal (with --continue or
                                        --resume <id> to pick the session)
  --disable-slash-commands              Disable all skills and commands
  --disallowedTools, --disallowed-tools <tools...>
      Comma or space-separated list of tool names to deny (e.g. "Bash(git *)
      Edit")
  --effort <level>                      Effort level for the current session
                                        (low, medium, high, xhigh, max)
  --environment <environment_id>        Create a new cloud session that runs on
                                        the given self-hosted environment
                                        (ccpool_...).
  --exclude-dynamic-system-prompt-sections
      Move per-machine sections (cwd, env info, memory paths, git status) from
      the system prompt into the first user message. Improves cross-user
      prompt-cache reuse. Only applies with the default system prompt (ignored
      with --system-prompt). (default: false)
  --fallback-model <model>              Models to fall back to when the main
                                        model is busy or unavailable
                                        (comma-separated, in order). The main
                                        model is tried again at the start of
                                        each turn.
  --file <specs...>                     Files to download at startup. Format:
                                        file_id:relative_path (e.g., --file
                                        file_abc:doc.txt file_def:img.png)
  --fork-session                        When resuming, create a new session ID
                                        instead of reusing the original (use
                                        with --resume or --continue)
  --forward-subagent-text               Forward subagent text and thinking
                                        blocks as assistant/user messages with
                                        parent_tool_use_id set (only works with
                                        --print and --output-format=stream-json)
  --from-pr [value]                     Resume a session linked to a PR by
                                        number or URL, or pick from a list
                                        (optionally with a search term)
  -h, --help                            Display help for command
  --ide                                 Automatically connect to IDE on startup
                                        if exactly one valid IDE is available
  --include-hook-events                 Include all hook lifecycle events in the
                                        output stream (only works with
                                        --output-format=stream-json)
  --include-partial-messages            Include partial message chunks as they
                                        arrive (only works with --print and
                                        --output-format=stream-json)
  --input-format <format>               Input format (only works with --print):
                                        "text" (default), or "stream-json"
                                        (realtime streaming input) (choices:
                                        "text", "stream-json")
  --json-schema <schema>                JSON Schema for structured output
                                        validation (only works with --print).
                                        Example:
                                        {"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}
  --max-budget-usd <amount>             Maximum dollar amount to spend on API
                                        calls (only works with --print)
  --mcp-config <configs...>             Load MCP servers from JSON files or
                                        strings (space-separated)
  --model <model>                       Model for the current session. Use an
                                        alias for the latest model (e.g.
                                        'fable', 'opus', or 'sonnet') or a
                                        model's full name.
  -n, --name <name>                     Set a display name for this session
                                        (shown in the prompt box, /resume
                                        picker, and terminal title). Also names
                                        a new cloud session.
  --no-chrome                           Turn off Claude in Chrome
  --no-session-persistence              Don't save sessions to disk; they can't
                                        be resumed (only works with --print)
  --output-format <format>              Output format (only works with --print):
                                        "text" (default), "json" (single
                                        result), or "stream-json" (realtime
                                        streaming) (choices: "text", "json",
                                        "stream-json")
  --permission-mode <mode>              Permission mode to use for the session
                                        (choices: "acceptEdits", "auto",
                                        "bypassPermissions", "manual",
                                        "dontAsk", "plan")
  --permission-prompts <target>         Who answers permission prompts with
                                        --print: "host" (the SDK host or
                                        --permission-prompt-tool) or "none"
                                        (nobody: anything that would prompt is
                                        denied automatically; the permission
                                        mode still decides everything else)
                                        (choices: "host", "none", default:
                                        "host")
  --plugin-dir <path>                   Load a plugin from a directory or .zip
                                        for this session only; a folder of
                                        plugins loads each child (repeatable:
                                        --plugin-dir A --plugin-dir B.zip)
                                        (default: [])
  --plugin-url <url>                    Fetch a plugin .zip from a URL for this
                                        session only (repeatable: --plugin-url A
                                        --plugin-url B) (default: [])
  -p, --print                           Print response and exit (useful for
                                        pipes). Note: The workspace trust dialog
                                        is skipped when Claude is run in
                                        non-interactive mode (via -p, or when
                                        stdout is not a TTY, e.g. piped or
                                        redirected output). Only use this in
                                        directories you trust. Settings files
                                        that fail validation are silently
                                        ignored in this mode (no error dialog is
                                        shown).
  --prompt-suggestions [value]          Turn on prompt suggestions. In print/SDK
                                        mode, sends a prompt_suggestion message
                                        after each turn with a predicted next
                                        user prompt (choices: "true", "false",
                                        "1", "0", "yes", "no", "on", "off",
                                        preset: "true")
  --remote-control [name]               Start an interactive session with Remote
                                        Control enabled (optionally named)
  --remote-control-session-name-prefix <prefix>
      Prefix for auto-generated Remote Control session names (default: hostname)
  --replay-user-messages                Re-emit user messages from stdin back on
                                        stdout for acknowledgment (only works
                                        with --input-format=stream-json and
                                        --output-format=stream-json)
  --restricted                          Restricted mode: removes the built-in
                                        tools that run commands or code (Bash,
                                        PowerShell and the other code-running
                                        tools) and WebFetch unless --tools names
                                        them, and ignores user, project and
                                        local settings files (managed settings
                                        and --settings still apply; add
                                        --strict-mcp-config to skip MCP servers
                                        too). Also starts no plugin language
                                        servers, confines the file tools to the
                                        working directories (--add-dir
                                        included), refuses bypassPermissions,
                                        and lets only a person or the configured
                                        permission handler approve writes to
                                        settings, git and tool-configuration
                                        files.
  -r, --resume [value]                  Resume a conversation by session ID or
                                        name, or pick from a list (optionally
                                        with a search term)
  --safe-mode                           Start with all customizations
                                        (CLAUDE.md, skills, installed plugins,
                                        hooks, MCP servers, custom commands and
                                        agents, output styles, workflows, custom
                                        themes, keybindings, and more) disabled
                                        — useful for troubleshooting a broken
                                        configuration. Admin-managed (policy)
                                        settings and the hooks of managed
                                        plugins still apply. Auth, model
                                        selection, built-in tools and plugins,
                                        and permissions work normally. Sets
                                        CLAUDE_CODE_SAFE_MODE=1.
  --session-id <uuid>                   Use a specific session ID for the
                                        conversation (must be a valid UUID)
  --setting-sources <sources>           Comma-separated list of setting sources
                                        to load (user, project, local).
  --settings <file-or-json>             Settings file or JSON string to load
                                        more settings from
  --strict-mcp-config                   Only use MCP servers from --mcp-config,
                                        ignoring all other MCP configurations
  --system-prompt <prompt>              System prompt to use for the session
  --system-prompt-snapshot <on|off>     Record the system prompt once per
                                        conversation and reuse it verbatim on
                                        every request and resume. on (the
                                        default, except under --bare outside
                                        cloud and background sessions): the
                                        prompt is rendered on the conversation's
                                        first request — a --system-prompt or
                                        --append-system-prompt included — sent,
                                        and recorded; every later request and
                                        resume sends the record as-is, even when
                                        a later launch passes different text,
                                        until the conversation is compacted.
                                        off: never record; the prompt is
                                        rendered fresh every request (for
                                        iterating on prompt text). (choices:
                                        "on", "off")
  --teleport [session]                  Resume a teleport session, optionally
                                        specify session ID or link
  --tmux                                Create a tmux session for the worktree
                                        (requires --worktree). Uses iTerm2
                                        native panes when available; use
                                        --tmux=classic for traditional tmux.
  --tools <tools...>                    Built-in tools to make available: "" for
                                        none, "default" for the default set, or
                                        tool names (e.g. "Bash,Edit,Read")
  --verbose                             Override the verbose setting
  -v, --version                         Output the version number
  -w, --worktree [name]                 Create a git worktree for this session
                                        (optionally named)

Commands:
  accept-program [path]                 Let Claude Code run a moved or newly
                                        installed program, such as git or bwrap.
                                        With no path, list what changed.
  agents [options]                      Manage background agents
  attach <id|name>                      Open a background session in this
                                        terminal. <id> is the short id that
                                        `claude --bg` prints and `claude agents`
                                        lists. Part of the session name works
                                        too
  auth                                  Manage authentication
  auto-mode                             Inspect or reset auto mode configuration
  doctor                                Check the health of your Claude Code
                                        installation. Reads settings files in
                                        the current directory without a trust
                                        prompt.
  gateway [options]                     Run the enterprise auth/telemetry
                                        gateway
  import [options] [source]             Import config from another AI coding
                                        agent into Claude Code
  install [options] [target]            Install the Claude Code native build.
                                        Use [target] to pick a version (stable,
                                        latest, or a version number)
  logs <id|name>                        Print a background session's recent
                                        terminal output
  mcp                                   Configure and manage MCP servers
  plugin|plugins                        Manage Claude Code plugins
  purge [options] [path]                Delete a project's Claude Code data
                                        (transcripts, tasks, file history, and
                                        its entry in ~/.claude.json) from this
                                        computer only
  respawn [options] [id]                Restart a background session, or all of
                                        them with --all, so it runs the current
                                        Claude Code version
  rm <id>                               If it's safe, remove a background
                                        session from the list and delete its
                                        worktree. Its conversation is kept:
                                        `claude --resume` lists it. Works on
                                        sessions that have already exited
  setup-token                           Set up a long-lived authentication token
                                        (requires Claude subscription)
  stop|kill <id>                        Stop a background session. Its
                                        conversation is kept: `claude attach
                                        <id>` opens it again, `claude --resume`
                                        works once it is stopped
  ultrareview [options] [target]        Run a cloud-hosted multi-agent code
                                        review of the current branch (or a PR
                                        number / base branch) and print the
                                        findings
  update|upgrade                        Check for updates and install if
                                        available; package-manager installs
                                        update through the package manager
```

### `oodi codex`

Codex CLI If no subcommand is specified, options will be forwarded to the interactive CLI.

```text
Usage: codex [OPTIONS] [PROMPT]
       codex [OPTIONS] <COMMAND> [ARGS]

Commands:
  agents            Open the agent command center to browse and switch sessions
  exec              Run Codex non-interactively [aliases: e]
  review            Run a code review non-interactively
  login             Manage login
  logout            Remove stored authentication credentials
  mcp               Manage external MCP servers for Codex
  plugin            Manage Codex plugins
  app-server        [experimental] Run the app server or related tooling
  remote-control    [experimental] Manage the app-server daemon with remote control enabled
  app               Launch the Desktop app (opens the app installer if missing)
  completion        Generate shell completion scripts
  update            Update Codex to the latest version
  doctor            Diagnose local Codex installation, config, auth, and runtime health
  sandbox           Run commands within a Codex-provided sandbox
  debug             Debugging tools
  resume            Resume a previous interactive session (picker by default; use --last to continue
                    the most recent)
  queue             Queue a message for an existing session
  archive           Archive a saved session by id or session name
  delete            Permanently delete a saved session by id or session name
  migrate-rollouts  Inspect or migrate legacy local sessions to paginated thread history
  migrate-nfs-db    [experimental] Migrate configured SQLite databases to DELETE mode in place
  unarchive         Unarchive a saved session by id or session name
  fork              Fork a previous interactive session (picker by default; use --last to fork the
                    most recent)
  exec-server       [EXPERIMENTAL] Run the standalone exec-server service
  features          Inspect feature flags
  help              Print this message or the help of the given subcommand(s)

Arguments:
  [PROMPT]
          Optional user prompt to start the session

Options:
  -c, --config <key=value>
          Deprecated. Override a legacy configuration key.

          Prefer a dedicated flag or set the key in `config.toml`. Use dotted paths for nested keys.
          Values are parsed as TOML or, if parsing fails, as literal strings.

      --enable <FEATURE>
          Enable a feature (repeatable)

      --disable <FEATURE>
          Disable a feature (repeatable)

      --remote <ADDR>
          Connect the TUI to a remote app server endpoint.

          Accepted forms: `ws://host:port`, `wss://host:port`, `unix://`, or `unix://PATH`.

      --remote-auth-token-env <ENV_VAR>
          Name of the environment variable containing the bearer token to send to a remote app
          server websocket

      --strict-config
          Error out when config.toml contains fields that are not recognized by this version of
          Codex

      --cloud
          Open the session on Codex Cloud

      --env <ENV_ID>
          Use this saved Cloud environment when starting a thread with --cloud

  -i, --image <FILE>...
          Optional image(s) to attach to the initial prompt

  -m, --model <MODEL>
          Model the agent should use

      --oss
          Use open-source provider

      --local-provider <OSS_PROVIDER>
          Specify which local provider to use (lmstudio or ollama). If not specified with --oss,
          will use config default or show selection

  -p, --profile <CONFIG_PROFILE_V2>
          Layer $CODEX_HOME/<name>.config.toml on top of the base user config

  -s, --sandbox <SANDBOX_MODE>
          Select the sandbox policy to use when executing model-generated shell commands

          [possible values: read-only, workspace-write, danger-full-access]

      --approve-for-me
          Route approval requests through automatic review using the workspace-write sandbox.
          Applies to the initial conversation only. With `codex agents`, applies throughout the
          session.

      --dangerously-bypass-approvals-and-sandbox
          Skip all confirmation prompts and execute commands without sandboxing. EXTREMELY
          DANGEROUS. Intended solely for running in environments that are externally sandboxed

      --dangerously-bypass-hook-trust
          Run enabled hooks without requiring persisted hook trust for this invocation. DANGEROUS.
          Intended only for automation that already vets hook sources

  -C, --cd <DIR>
          Tell the agent to use the specified directory as its working root

      --worktree
          Run the session in a new managed Git worktree

      --add-dir <DIR>
          Additional directories that should be writable alongside the primary workspace

  -a, --ask-for-approval <APPROVAL_POLICY>
          Configure when the model requires human approval before executing a command

          Possible values:
          - on-request: The model decides when to ask the user for approval
          - never:      Never ask for user approval Execution failures are immediately returned to
            the model

      --search
          Enable live web search. When enabled, the native Responses `web_search` tool is available
          to the model (no per‑call approval)

      --no-alt-screen
          Disable alternate screen mode

          Runs the TUI in inline mode, preserving terminal scrollback history.

      --no-daemon
          Run without the shared background server, even if it is already running

  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version
```

### `oodi grok`

Grok Build TUI

```text
Usage: grok [OPTIONS] [PROMPT]... [COMMAND]

Arguments:
  [PROMPT]...  Initial prompt for the interactive session

Options:
      --add-dir <DIR>
          Also work in this folder, in addition to the working directory (repeatable)
      --agent <NAME>
          Agent name or definition file path
      --agents <JSON>
          Inline subagent definitions as JSON
      --allow <RULE>
          Permission allow rule (compat aliases: --allowedTools, --allowed-tools)
      --always-approve
          Auto-approve all tool executions
  -c, --continue
          Continue the most recent session for the current working directory
      --cwd <CWD>
          Working directory
      --debug
          Enable debug logging
      --debug-file <FILE>
          Write debug logs to FILE
      --deny <RULE>
          Permission deny rule (compat alias: --disallowedTools)
      --disable-web-search
          Disable web search and web fetch tools
      --disallowed-tools <TOOLS>
          Built-in tools to remove (comma-separated, repeatable; the lists join)
      --fork-session
          When resuming, create a new session ID instead of reusing the original
      --fullscreen
          Open in the standard fullscreen TUI for this session
  -h, --help
          Print help (see more with 'grok help')
      --include-partial-messages
          Emit incremental text and thinking deltas alongside whole messages
      --json-schema <SCHEMA>
          JSON Schema for structured output
      --leader-socket <PATH>
          Use a custom leader socket path instead of the default `~/.grok/leader.sock`
  -m, --model <MODEL>
          Model ID to use
      --max-turns <N>
          Maximum number of agent turns
      --memory-flush
          Wait for memory capture before a headless run exits
      --minimal
          Experimental: scrollback-native rendering
      --no-alt-screen
          Run inline instead of using the terminal alternate screen
      --no-memory
          Disable cross-session memory for this process
      --no-plan
          Disable plan mode
      --no-subagents
          Disable subagent spawning
      --oauth
          Force browser (loopback) login when the welcome screen authenticates
      --output-format <OUTPUT_FORMAT>
          Output format for headless mode [default: plain] [possible values: plain, json, streaming-json, streaming-messages-json, stream-json]
  -p, --single [<PROMPT>]
          Single-turn prompt. Prints the response to stdout and exits
      --permission-mode <MODE>
          Permission mode [possible values: default, acceptEdits, auto, dontAsk, bypassPermissions, plan]
      --prompt-file <PATH>
          Single-turn prompt from a file
      --prompt-json <JSON>
          Single-turn prompt as JSON content blocks
  -r, --resume [<SESSION_ID_OR_TITLE>]
          Resume a session by ID or title, or the most recent if omitted
      --reasoning-effort <EFFORT>
          Reasoning effort for reasoning models [aliases: --effort]
      --restore-code
          Restore the original session's repository snapshot when resuming
      --rules <RULES>
          Extra rules to append to the system prompt
  -s, --session-id <SESSION_ID>
          Use a specific session UUID for a new conversation
      --sandbox <PROFILE>
          Sandbox profile for filesystem and network access, or `enabled` / `disabled` [env: GROK_SANDBOX=]
      --system-prompt <PROMPT_OR_PATH>
          Override the agent's system prompt with a file's text, or with the value itself
      --system-prompt-file <PATH>
          Override the agent's system prompt with the text of a file
      --system-prompt-override <PROMPT>
          Override the agent's system prompt
      --tools <TOOLS>
          Built-in tools to allow (comma-separated, repeatable; the lists join)
  -v, --version
          Print version
      --verbatim
          Send the prompt exactly as given
  -w, --worktree [<WORKTREE>]
          Start the session in a new git worktree, optionally named
      --worktree-ref <WORKTREE_REF>
          Branch, tag, or commit to base the worktree on (with `--worktree`) [aliases: --ref]

Commands:
  about          Display version, system, and account information
  agent          Run Grok without the interactive UI
  agent-host     Run or inspect the agent-host daemon [aliases: ah]
  automations    Validate and deploy declarative automation YAML files
  bedrock        Run models on your own AWS account through Amazon Bedrock
  clone          Lazy-clone a git repository via grove (NFS on macOS, FUSE on Linux)
  cloud          Manage cloud agents (list, get, send, transcript)
  completions    Generate shell completion scripts (bash, zsh, fish, powershell, ...)
  dashboard      Open the Agent Dashboard view at startup
  doctor         Check terminal, clipboard, color, and input support without starting Grok
  du             Show what the grok home (~/.grok) uses on disk [aliases: disk-usage]
  env            Manage cloud-agent environments (list, get, deploy, delete)
  export         Export a session transcript as Markdown
  generate-rule  Generate a new Cursor rule with interactive prompts [aliases: rule]
  help           Print this message or the help of the given subcommand(s)
  inspect        Show the configuration Grok discovers for this directory
  leader         Manage running leader processes
  login          Sign in to Grok
  logout         Sign out and clear cached credentials
  mcp            Manage MCP server configurations
  memory         Manage cross-session memory
  models         List available models and exit
  persist        List, attach to or stop a session that survives terminal disconnects
  plugin         Manage plugins and marketplace sources
  sessions       List, search, or restore sessions
  setup          Fetch and install managed configuration
  team           List the teams of the account this CLI signs in to
  trace          Export or upload session trace data
  update         Check for updates or install a specific version
  usage          Print your plan's usage limit, or a session's persisted token and cost usage
  version        Print version information [aliases: v]
  whoami         Show the account this CLI signs in to
  worker         Run this machine as a Cursor private worker
  worktree       Manage git worktrees
  wrap           Run any command with local clipboard support
```

### `oodi chat`

Run Claude Code, Codex, Antigravity CLI, or Grok Build headless as a chat, shown in the browser over this pane (or, with --split or --window, a new one). Its transcript shows in the pane too, where a number answers a request

```text
Usage: oodi chat [OPTIONS] [AGENT] [-- <PROMPT>...]

Arguments:
  [AGENT]      claude, codex, agy, or grok; default `[chat] default-agent` [possible values: claude, codex, agy, grok]
  [PROMPT]...  The first message

Options:
      --model <MODEL>    The model, as the agent names it; default the agent's
      --effort <EFFORT>  The reasoning effort, as the agent names it; default the agent's
      --resume <RESUME>  Continue the agent's session with this ID
      --split            Open the chat in a new pane beside this one
      --window           Open the chat in a new window
```

### `oodi skill`

Set up coding agents (Claude Code, Codex, Antigravity CLI, Grok Build) to use oodi: a skill that teaches them its CLI, and a hook that tells them which pane they run in. Both take their text from the installed oodi when they run

```text
Usage: oodi skill <COMMAND>

Commands:
  setup   Set up the agents found here (Claude Code, Codex, Gemini CLI, Antigravity CLI, Grok Build), or those given with --agent: hooks that report their state to oodi, for all but Gemini CLI the oodi skill, and for all but Gemini CLI and Grok Build a hook telling them their pane. With no agent found, the skill alone goes into ~/.agents/skills, which most agents read. Safe to run again; it updates what an older oodi installed
  status  Report what is installed for each agent
  remove  Remove what setup installed, leaving a skill oodi didn't install and every other hook alone
  show    Print the guide the skill gives agents
  help    Print this message or the help of the given subcommand(s)
```

#### `oodi skill setup`

Set up the agents found here (Claude Code, Codex, Gemini CLI, Antigravity CLI, Grok Build), or those given with --agent: hooks that report their state to oodi, for all but Gemini CLI the oodi skill, and for all but Gemini CLI and Grok Build a hook telling them their pane. With no agent found, the skill alone goes into ~/.agents/skills, which most agents read. Safe to run again; it updates what an older oodi installed

```text
Usage: oodi skill setup [OPTIONS]

Options:
      --agent <AGENT>  Only this agent. Repeatable [possible values: claude, codex, gemini, agy, grok]
      --dry-run        Report what would change without changing anything
      --force          Replace a skill named oodi that oodi didn't install (moved to the trash)
      --json           Print the result as JSON
```

#### `oodi skill status`

Report what is installed for each agent

```text
Usage: oodi skill status [OPTIONS]

Options:
      --json  Print the result as JSON
```

#### `oodi skill remove`

Remove what setup installed, leaving a skill oodi didn't install and every other hook alone

```text
Usage: oodi skill remove [OPTIONS]

Options:
      --agent <AGENT>  Only this agent. Repeatable [possible values: claude, codex, gemini, agy, grok]
      --dry-run        Report what would change without changing anything
      --json           Print the result as JSON
```

#### `oodi skill show`

Print the guide the skill gives agents

```text
Usage: oodi skill show
```

### `oodi agents`

Print the panes running a coding agent, with their states, as JSON. Inside an oodi pane this targets that pane's server; otherwise the `--profile` server

```text
Usage: oodi agents
```

### `oodi wait`

Wait until the agent in PANE is idle, done, or blocked (or a `--state`), then print its status as JSON. Exits 2 on timeout

```text
Usage: oodi wait [OPTIONS] <PANE>

Arguments:
  <PANE>  Pane ID, as `oodi agents` lists it

Options:
      --state <STATES>     Agent state to wait for: idle, working, waiting, blocked, done, or unknown. Repeatable
      --timeout <TIMEOUT>  Seconds to wait, at most 3600 [default: 600]
```

### `oodi prompt`

Submit PROMPT (or stdin) to the agent in PANE, wait for its turn to finish, and print its status and screen as JSON. Exits 2 on timeout

```text
Usage: oodi prompt [OPTIONS] <PANE> [PROMPT]

Arguments:
  <PANE>    Pane ID, as `oodi agents` lists it
  [PROMPT]  Prompt text; read from stdin if omitted or `-`

Options:
      --no-wait            Return once submitted instead of waiting for the turn
      --timeout <TIMEOUT>  Seconds to wait, at most 3600 [default: 600]
```

### `oodi task`

Create and manage tasks, which agents carry out from a description to a pull request; agents in a task's panes also report with it

```text
Usage: oodi task <COMMAND>

Commands:
  create             Create a task and print its number. Refused in the panes of an unfinished task, except with `--draft`
  edit               Replace a draft's title, description, and settings with these, as `create` takes them. Without `--repo`, the draft keeps its repository
  start              Start a draft. Refused in the panes of an unfinished task, and while its epic is closed. With dependencies not yet merged, it waits, blocked, until they are
  deps               Replace the tasks a draft or blocked task waits for; none clears them. Refused for a blocked task in the panes of an unfinished task
  back-to-draft      Turn a blocked task back into a draft
  duplicate          Save a new draft with a finished task's title, description, and settings as it ran, and print its number
  list               Print every task as JSON, without descriptions and reports
  set-epic           Move a task into an epic, or out of its epic with `none`, at any time: its next step's prompt follows
  profile            Manage task profiles: saved settings that `create --profile` takes
  show               Print a task as JSON, with its description, steps, and reports
  wait               Wait until a task needs the user, is ready, or is finished (or a `--state`), then print it as JSON. Exits 2 on timeout. A draft returns at once, in state `draft`
  cancel             Stop a task's agents, keeping its worktree, branch, and pull request
  retry              Try again after an error
  restart-step       Start the current step again with a new agent
  mark-done          End the current step without its agent's report
  nudge              Remind the current step's agent to report
  dismiss            Dismiss the notice that the agent stopped without reporting or on an error, until it works again
  fix-checks         Have the implementer fix the pull request's failed checks
  resolve-conflicts  Have the implementer resolve the pull request's conflicts with its base
  merge              Ask the forge to merge the pull request
  set-merge          Switch between merging once checks pass (auto) and by you (manual). Manual takes back a merge oodi asked for
  add-review         Add review stages after the others. A task ready to merge goes back to review
  remove-review      Remove a review stage that hasn't started
  clean-up           Remove the worktree, discarding changes in it, and its window
  delete             Remove a finished task or a draft from the list
  report             End this pane's task step: `done` with a summary, or (for a reviewer whose findings the implementer fixes) `findings`. Text is read from stdin when not given
  help               Print this message or the help of the given subcommand(s)
```

#### `oodi task create`

Create a task and print its number. Refused in the panes of an unfinished task, except with `--draft`

```text
Usage: oodi task create [OPTIONS] <TITLE> [BODY]

Arguments:
  <TITLE>
          A short name

  [BODY]
          What should be accomplished; agents read it as written. Read from stdin if `-`, or if omitted and stdin isn't a terminal

Options:
      --repo <REPO>
          A directory in a Git repository, or a URL to clone. By default the profile's, else the current directory

      --base <BASE>
          The branch to start from and merge into; by default the profile's, else the remote's default branch

      --profile <PROFILE>
          Take the agents, stages, questions, and merging from a saved task profile (see `oodi task profile`)

      --plan <AGENT>
          Plan first: AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok

      --plan-review <AGENT>
          A review of the plan: AGENT[,model=MODEL][,effort=EFFORT][,reviser=REVISER], where REVISER is reviewer (default) or planner

      --implementer <AGENT>
          AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok; or `planner`, for the planner to implement its plan

          [default: claude]

      --review <AGENT>
          A review stage: AGENT[,model=MODEL][,effort=EFFORT][,fixer=FIXER], where FIXER is reviewer (default) or implementer; or `self`, for the implementer to review its own work. Repeatable

      --auto-merge
          Merge once checks pass, rather than when the user says so

      --planner-questions <PLANNER_QUESTIONS>
          Whether the planner asks the user questions or decides itself

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: ask]

      --implementer-questions <IMPLEMENTER_QUESTIONS>
          Whether the implementer asks the user questions or decides itself

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: ask]

      --reviewer-questions <REVIEWER_QUESTIONS>
          Whether reviewers ask the user questions or decide themselves

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: decide]

      --interface <INTERFACE>
          Run agents in terminals (tui) or as chats; by default `[tasks] interface`

          Possible values:
          - tui:  The agent's own TUI, in a terminal
          - chat: Headless, shown as a chat over its pane

      --permissions <PERMISSIONS>
          When agents ask before acting: ask (every tool call stalls the step until answered), accept-edits, auto, or bypass (no sandbox, on the host); by default the profile's, else `[tasks] permissions`

          Possible values:
          - ask:          Ask before edits and commands
          - accept-edits: Edit files without asking; ask before commands
          - auto:         The agent decides what needs approval, as its auto mode does
          - bypass:       Never ask

      --draft
          Save it without starting it, for the user to review and start (`oodi task start`) or amend (`oodi task edit`). A draft with `--profile` takes the profile's settings when it starts

      --after <TASK>
          TASK[:unblock]: start only once that task is merged. If it's canceled instead, this one is canceled too, or with `:unblock` starts anyway. Repeatable

      --epic <EPIC>
          Join this epic (E3 or 3), whose docs its agents' prompts quote. A draft created in a task's pane joins that task's epic by default

  -h, --help
          Print help (see a summary with '-h')
```

#### `oodi task edit`

Replace a draft's title, description, and settings with these, as `create` takes them. Without `--repo`, the draft keeps its repository

```text
Usage: oodi task edit [OPTIONS] <ID> <TITLE> [BODY]

Arguments:
  <ID>


  <TITLE>
          A short name

  [BODY]
          What should be accomplished; agents read it as written. Read from stdin if `-`, or if omitted and stdin isn't a terminal

Options:
      --repo <REPO>
          A directory in a Git repository, or a URL to clone. By default the profile's, else the current directory

      --base <BASE>
          The branch to start from and merge into; by default the profile's, else the remote's default branch

      --profile <PROFILE>
          Take the agents, stages, questions, and merging from a saved task profile (see `oodi task profile`)

      --plan <AGENT>
          Plan first: AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok

      --plan-review <AGENT>
          A review of the plan: AGENT[,model=MODEL][,effort=EFFORT][,reviser=REVISER], where REVISER is reviewer (default) or planner

      --implementer <AGENT>
          AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok; or `planner`, for the planner to implement its plan

          [default: claude]

      --review <AGENT>
          A review stage: AGENT[,model=MODEL][,effort=EFFORT][,fixer=FIXER], where FIXER is reviewer (default) or implementer; or `self`, for the implementer to review its own work. Repeatable

      --auto-merge
          Merge once checks pass, rather than when the user says so

      --planner-questions <PLANNER_QUESTIONS>
          Whether the planner asks the user questions or decides itself

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: ask]

      --implementer-questions <IMPLEMENTER_QUESTIONS>
          Whether the implementer asks the user questions or decides itself

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: ask]

      --reviewer-questions <REVIEWER_QUESTIONS>
          Whether reviewers ask the user questions or decide themselves

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: decide]

      --interface <INTERFACE>
          Run agents in terminals (tui) or as chats; by default `[tasks] interface`

          Possible values:
          - tui:  The agent's own TUI, in a terminal
          - chat: Headless, shown as a chat over its pane

      --permissions <PERMISSIONS>
          When agents ask before acting: ask (every tool call stalls the step until answered), accept-edits, auto, or bypass (no sandbox, on the host); by default the profile's, else `[tasks] permissions`

          Possible values:
          - ask:          Ask before edits and commands
          - accept-edits: Edit files without asking; ask before commands
          - auto:         The agent decides what needs approval, as its auto mode does
          - bypass:       Never ask

      --epic <EPIC>
          Move it into this epic (E3 or 3), or out of its epic with `none`

  -h, --help
          Print help (see a summary with '-h')
```

#### `oodi task start`

Start a draft. Refused in the panes of an unfinished task, and while its epic is closed. With dependencies not yet merged, it waits, blocked, until they are

```text
Usage: oodi task start <ID>

Arguments:
  <ID>
```

#### `oodi task deps`

Replace the tasks a draft or blocked task waits for; none clears them. Refused for a blocked task in the panes of an unfinished task

```text
Usage: oodi task deps <ID> [TASK]...

Arguments:
  <ID>
  [TASK]...  TASK[:unblock]: a task to wait for until it's merged. If it's canceled instead, this one is canceled too, or with `:unblock` starts anyway
```

#### `oodi task back-to-draft`

Turn a blocked task back into a draft

```text
Usage: oodi task back-to-draft <ID>

Arguments:
  <ID>
```

#### `oodi task duplicate`

Save a new draft with a finished task's title, description, and settings as it ran, and print its number

```text
Usage: oodi task duplicate <ID>

Arguments:
  <ID>
```

#### `oodi task list`

Print every task as JSON, without descriptions and reports

```text
Usage: oodi task list [OPTIONS]

Options:
      --epic <EPIC>  Only the tasks in this epic (E3 or 3)
```

#### `oodi task set-epic`

Move a task into an epic, or out of its epic with `none`, at any time: its next step's prompt follows

```text
Usage: oodi task set-epic <ID> <EPIC>

Arguments:
  <ID>
  <EPIC>  E3 or 3, or `none`
```

#### `oodi task profile`

Manage task profiles: saved settings that `create --profile` takes

```text
Usage: oodi task profile <COMMAND>

Commands:
  list    Print every task profile as JSON
  show    Print a task profile as JSON
  save    Save a task's settings under a name, replacing a profile of that name
  delete  Delete a task profile
  help    Print this message or the help of the given subcommand(s)
```

##### `oodi task profile list`

Print every task profile as JSON

```text
Usage: oodi task profile list
```

##### `oodi task profile show`

Print a task profile as JSON

```text
Usage: oodi task profile show <NAME>

Arguments:
  <NAME>
```

##### `oodi task profile save`

Save a task's settings under a name, replacing a profile of that name

```text
Usage: oodi task profile save [OPTIONS] <NAME>

Arguments:
  <NAME>


Options:
      --repo <REPO>
          A directory in a Git repository, or a URL to clone, for its tasks

      --base <BASE>
          The branch its tasks start from and merge into

      --plan <AGENT>
          Plan first: AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok

      --plan-review <AGENT>
          A review of the plan: AGENT[,model=MODEL][,effort=EFFORT][,reviser=REVISER], where REVISER is reviewer (default) or planner

      --implementer <AGENT>
          AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok; or `planner`, for the planner to implement its plan

          [default: claude]

      --review <AGENT>
          A review stage: AGENT[,model=MODEL][,effort=EFFORT][,fixer=FIXER], where FIXER is reviewer (default) or implementer; or `self`, for the implementer to review its own work. Repeatable

      --auto-merge
          Merge once checks pass, rather than when the user says so

      --planner-questions <PLANNER_QUESTIONS>
          Whether the planner asks the user questions or decides itself

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: ask]

      --implementer-questions <IMPLEMENTER_QUESTIONS>
          Whether the implementer asks the user questions or decides itself

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: ask]

      --reviewer-questions <REVIEWER_QUESTIONS>
          Whether reviewers ask the user questions or decide themselves

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: decide]

      --interface <INTERFACE>
          Run agents in terminals (tui) or as chats; by default `[tasks] interface`

          Possible values:
          - tui:  The agent's own TUI, in a terminal
          - chat: Headless, shown as a chat over its pane

      --permissions <PERMISSIONS>
          When agents ask before acting: ask (every tool call stalls the step until answered), accept-edits, auto, or bypass (no sandbox, on the host); by default the profile's, else `[tasks] permissions`

          Possible values:
          - ask:          Ask before edits and commands
          - accept-edits: Edit files without asking; ask before commands
          - auto:         The agent decides what needs approval, as its auto mode does
          - bypass:       Never ask

  -h, --help
          Print help (see a summary with '-h')
```

##### `oodi task profile delete`

Delete a task profile

```text
Usage: oodi task profile delete <NAME>

Arguments:
  <NAME>
```

#### `oodi task show`

Print a task as JSON, with its description, steps, and reports

```text
Usage: oodi task show <ID>

Arguments:
  <ID>
```

#### `oodi task wait`

Wait until a task needs the user, is ready, or is finished (or a `--state`), then print it as JSON. Exits 2 on timeout. A draft returns at once, in state `draft`

```text
Usage: oodi task wait [OPTIONS] <ID>

Arguments:
  <ID>


Options:
      --state <STATES>
          Repeatable

          Possible values:
          - draft:     A draft: nothing runs until someone starts it
          - blocked:   Started, waiting for the tasks it depends on to be merged
          - running:   Setting up, working, or merging; nothing to do but wait
          - attention: Waiting for the user; its `attention` says why
          - ready:     Every step is done; waiting for someone to merge it or clean it up
          - finished:  Done or canceled

      --timeout <TIMEOUT>
          Seconds, at most 3600

          [default: 600]

  -h, --help
          Print help (see a summary with '-h')
```

#### `oodi task cancel`

Stop a task's agents, keeping its worktree, branch, and pull request

```text
Usage: oodi task cancel [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --keep-workspace  Hand its workspace back as a standalone one, which you clean up (`oodi workspace rm`), rather than the task
```

#### `oodi task retry`

Try again after an error

```text
Usage: oodi task retry <ID>

Arguments:
  <ID>
```

#### `oodi task restart-step`

Start the current step again with a new agent

```text
Usage: oodi task restart-step <ID>

Arguments:
  <ID>
```

#### `oodi task mark-done`

End the current step without its agent's report

```text
Usage: oodi task mark-done [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --summary <SUMMARY>  Stands in for the agent's summary
```

#### `oodi task nudge`

Remind the current step's agent to report

```text
Usage: oodi task nudge <ID>

Arguments:
  <ID>
```

#### `oodi task dismiss`

Dismiss the notice that the agent stopped without reporting or on an error, until it works again

```text
Usage: oodi task dismiss <ID>

Arguments:
  <ID>
```

#### `oodi task fix-checks`

Have the implementer fix the pull request's failed checks

```text
Usage: oodi task fix-checks <ID>

Arguments:
  <ID>
```

#### `oodi task resolve-conflicts`

Have the implementer resolve the pull request's conflicts with its base

```text
Usage: oodi task resolve-conflicts <ID>

Arguments:
  <ID>
```

#### `oodi task merge`

Ask the forge to merge the pull request

```text
Usage: oodi task merge <ID>

Arguments:
  <ID>
```

#### `oodi task set-merge`

Switch between merging once checks pass (auto) and by you (manual). Manual takes back a merge oodi asked for

```text
Usage: oodi task set-merge <ID> <MERGE>

Arguments:
  <ID>


  <MERGE>
          Possible values:
          - manual: The user merges the pull request
          - auto:   Merged once it's ready and its checks pass

Options:
  -h, --help
          Print help (see a summary with '-h')
```

#### `oodi task add-review`

Add review stages after the others. A task ready to merge goes back to review

```text
Usage: oodi task add-review <ID> <AGENT>...

Arguments:
  <ID>
  <AGENT>...  AGENT[,model=MODEL][,effort=EFFORT][,fixer=FIXER], where FIXER is reviewer (default) or implementer; or `self`, for the implementer to review its own work. One stage each
```

#### `oodi task remove-review`

Remove a review stage that hasn't started

```text
Usage: oodi task remove-review <ID> <STAGE>

Arguments:
  <ID>
  <STAGE>  The stage's number, from 1
```

#### `oodi task clean-up`

Remove the worktree, discarding changes in it, and its window

```text
Usage: oodi task clean-up [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --delete-branch  Also delete the local branch, and the remote branch if merged
```

#### `oodi task delete`

Remove a finished task or a draft from the list

```text
Usage: oodi task delete <ID>

Arguments:
  <ID>
```

#### `oodi task report`

End this pane's task step: `done` with a summary, or (for a reviewer whose findings the implementer fixes) `findings`. Text is read from stdin when not given

```text
Usage: oodi task report <COMMAND>

Commands:
  done      The step is done. SUMMARY says what was done and why; after the implementation, it becomes the pull request's description
  findings  The review found problems for the implementer to fix
  help      Print this message or the help of the given subcommand(s)
```

##### `oodi task report done`

The step is done. SUMMARY says what was done and why; after the implementation, it becomes the pull request's description

```text
Usage: oodi task report done [OPTIONS] [SUMMARY]

Arguments:
  [SUMMARY]  Read from stdin if omitted or `-`

Options:
      --step <STEP>  The step's number, as in its prompt; refused once another is underway
```

##### `oodi task report findings`

The review found problems for the implementer to fix

```text
Usage: oodi task report findings [OPTIONS] [FINDINGS]

Arguments:
  [FINDINGS]  Numbered findings; read from stdin if omitted or `-`

Options:
      --summary <SUMMARY>  A one-line summary
      --step <STEP>        The step's number, as in its prompt; refused once another is underway
```

### `oodi workspace`

Create and manage workspaces: isolated worktrees, each on its own branch with a window and usually an agent, that oodi tracks and cleans up

```text
Usage: oodi workspace <COMMAND>

Commands:
  new      Create a workspace and print its number: a worktree on a new branch (`ws-N`), a named branch, or a detached checkout of `--ref`, with a window in the repository's session and an agent given PROMPT. Refused in the panes of an unfinished task
  list     Print every workspace as JSON
  show     Print a workspace as JSON
  open     Open a window on the workspace's worktree again if its own was closed, and print the workspace as JSON
  rm       Clean a workspace up: stop its agents, close its panes, and remove its worktree, window, and branch (only one oodi created). Refused, with what would be lost, while it has uncommitted changes, commits that no other branch, tag, or remote branch has, on the branch it deletes or a detached HEAD, or programs running (but this command)
  promote  Make a workspace a task's and print the task's number. The task works on the workspace's branch from its base, skipping setup, and its first step goes to the workspace's agent if that is an idle Claude Code or Codex chat and the task runs chats, switched to the task's approval mode, else to a new agent. Takes `oodi task create`'s settings. Refused for a detached checkout until its worktree is on a branch
  delete   Remove a cleaned-up workspace from the list
  help     Print this message or the help of the given subcommand(s)
```

#### `oodi workspace new`

Create a workspace and print its number: a worktree on a new branch (`ws-N`), a named branch, or a detached checkout of `--ref`, with a window in the repository's session and an agent given PROMPT. Refused in the panes of an unfinished task

```text
Usage: oodi workspace new [OPTIONS] [PROMPT]

Arguments:
  [PROMPT]
          The agent's first prompt, sent as written. Read from stdin if `-`, or if omitted and stdin isn't a terminal

Options:
      --repo <REPO>
          A directory in a Git repository, or a URL to clone; by default the current directory

      --base <BASE>
          The branch to start from; by default the remote's default branch

      --ref <REF>
          Check out this tag, branch, or commit detached, with no branch

      --branch <BRANCH>
          The branch: a local one to work on (never deleted on cleanup), else the remote's, through a local branch tracking it that oodi makes (and cleanup deletes, keeping the remote's), else a new one; by default a new `ws-N`

      --agent <AGENT>
          AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok; by default `[chat] default-agent`

      --interface <INTERFACE>
          Run the agent as a chat, in a terminal, or not at all; by default `[workspaces] interface`, else `[tasks] interface`'s

          Possible values:
          - chat:     Headless, shown as a chat over the shell's pane
          - terminal: The agent's own interface, in the shell's pane
          - none:     No agent: just the shell

      --title <TITLE>
          A short name; by default the prompt's first line, else the branch

  -h, --help
          Print help (see a summary with '-h')
```

#### `oodi workspace list`

Print every workspace as JSON

```text
Usage: oodi workspace list
```

#### `oodi workspace show`

Print a workspace as JSON

```text
Usage: oodi workspace show [ID]

Arguments:
  [ID]  The workspace's number (`12` or `W12`); by default this pane's
```

#### `oodi workspace open`

Open a window on the workspace's worktree again if its own was closed, and print the workspace as JSON

```text
Usage: oodi workspace open [ID]

Arguments:
  [ID]  The workspace's number; by default this pane's
```

#### `oodi workspace rm`

Clean a workspace up: stop its agents, close its panes, and remove its worktree, window, and branch (only one oodi created). Refused, with what would be lost, while it has uncommitted changes, commits that no other branch, tag, or remote branch has, on the branch it deletes or a detached HEAD, or programs running (but this command)

```text
Usage: oodi workspace rm [OPTIONS] [ID]

Arguments:
  [ID]  The workspace's number; by default this pane's

Options:
      --force        Clean up anyway, losing what the refusal lists
      --keep-branch  Keep the branch, so its commits don't refuse it
```

#### `oodi workspace promote`

Make a workspace a task's and print the task's number. The task works on the workspace's branch from its base, skipping setup, and its first step goes to the workspace's agent if that is an idle Claude Code or Codex chat and the task runs chats, switched to the task's approval mode, else to a new agent. Takes `oodi task create`'s settings. Refused for a detached checkout until its worktree is on a branch

```text
Usage: oodi workspace promote [OPTIONS] [ID]

Arguments:
  [ID]
          The workspace's number; by default this pane's

Options:
      --title <TITLE>
          The task's title; by default the workspace's

      --body <BODY>
          What should be accomplished; agents read it as written. Read from stdin if `-`

      --base <BASE>
          For a workspace that started as a detached checkout: the branch its pull request goes to; by default the remote's default branch. Others keep the base they started from

      --profile <PROFILE>
          Take the agents, stages, questions, and merging from a saved task profile (see `oodi task profile`)

      --plan <AGENT>
          Plan first: AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok

      --plan-review <AGENT>
          A review of the plan: AGENT[,model=MODEL][,effort=EFFORT][,reviser=REVISER], where REVISER is reviewer (default) or planner

      --implementer <AGENT>
          AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex, agy, or grok; or `planner`, for the planner to implement its plan

          [default: claude]

      --review <AGENT>
          A review stage: AGENT[,model=MODEL][,effort=EFFORT][,fixer=FIXER], where FIXER is reviewer (default) or implementer; or `self`, for the implementer to review its own work. Repeatable

      --auto-merge
          Merge once checks pass, rather than when the user says so

      --planner-questions <PLANNER_QUESTIONS>
          Whether the planner asks the user questions or decides itself

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: ask]

      --implementer-questions <IMPLEMENTER_QUESTIONS>
          Whether the implementer asks the user questions or decides itself

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: ask]

      --reviewer-questions <REVIEWER_QUESTIONS>
          Whether reviewers ask the user questions or decide themselves

          Possible values:
          - ask:    Ask the user
          - decide: Decide and say so in the report; a reviewer whose findings the implementer fixes passes them on as findings

          [default: decide]

      --interface <INTERFACE>
          Run agents in terminals (tui) or as chats; by default `[tasks] interface`

          Possible values:
          - tui:  The agent's own TUI, in a terminal
          - chat: Headless, shown as a chat over its pane

      --permissions <PERMISSIONS>
          When agents ask before acting: ask (every tool call stalls the step until answered), accept-edits, auto, or bypass (no sandbox, on the host); by default the profile's, else `[tasks] permissions`

          Possible values:
          - ask:          Ask before edits and commands
          - accept-edits: Edit files without asking; ask before commands
          - auto:         The agent decides what needs approval, as its auto mode does
          - bypass:       Never ask

  -h, --help
          Print help (see a summary with '-h')
```

#### `oodi workspace delete`

Remove a cleaned-up workspace from the list

```text
Usage: oodi workspace delete [ID]

Arguments:
  [ID]  The workspace's number; by default this pane's
```

### `oodi epic`

Create and manage epics: groups of tasks toward one outcome, sharing a folder of Markdown docs that their agents' prompts quote

```text
Usage: oodi epic <COMMAND>

Commands:
  create      Create an epic and print its number. Its description becomes `index.md` in its docs folder
  list        Print every epic as JSON, with where it stands, its progress, and its docs' token counts
  show        Print an epic as JSON, with its tasks and docs
  docs        Print the path of an epic's docs folder
  context     Print the context prompts quote, as a new agent of its tasks gets it, then its estimated token count on stderr
  include     Quote a doc in full in prompts (the default)
  reference   List a doc in prompts by path and first line only, for agents to read when they need it
  compact     Have an agent rewrite a doc, or every included doc, shorter, in a worktree of the folder, as a chat in a window of the epic's session. Nothing changes until you accept it
  accept      Merge the epic's compaction into its folder as one commit, keeping edits made meanwhile. Review it first on the epic's page, or with `git -C "$(oodi epic docs E3)" show compact-N`
  discard     Delete the epic's compaction: its agent, window, worktree, and branch
  start-all   Start every draft in the epic; dependencies still hold
  cancel-all  Cancel every unfinished task in the epic, drafts too
  close       Close an epic, keeping its docs, and clean up its planner's workspace. Drafts stay drafts, startable once it's reopened. Refused while a started task is unfinished, or the workspace has uncommitted changes, unpushed commits, or programs running but the planner
  planner     Manage an epic's planner
  reopen      Open a closed epic again, so its drafts can start
  delete      Move an epic's docs folder to the trash and forget it, killing its session with every window in it; its tasks stay and leave it. Refused while a task is unfinished
  help        Print this message or the help of the given subcommand(s)
```

#### `oodi epic create`

Create an epic and print its number. Its description becomes `index.md` in its docs folder

```text
Usage: oodi epic create [OPTIONS] <TITLE> [BODY]

Arguments:
  <TITLE>  A short name
  [BODY]   The goal, read from stdin if `-`, or if omitted and stdin isn't a terminal

Options:
      --body <TEXT>                 The goal, as the second argument gives it
      --repo <REPO>                 The primary repository (a directory or a URL to clone), where its planner works
      --planner                     Start its planner: an agent in a new workspace in `--repo` that splits the goal into draft tasks and keeps the docs current
      --planner-starts              Let its planner start the tasks it creates, rather than leave them drafts for you to start
      --from-workspace <WORKSPACE>  Make this standalone workspace (`W12` or `12`) its planner's: its agent becomes the planner, keeping its conversation, and its repository the epic's
```

#### `oodi epic list`

Print every epic as JSON, with where it stands, its progress, and its docs' token counts

```text
Usage: oodi epic list
```

#### `oodi epic show`

Print an epic as JSON, with its tasks and docs

```text
Usage: oodi epic show <ID>

Arguments:
  <ID>
```

#### `oodi epic docs`

Print the path of an epic's docs folder

```text
Usage: oodi epic docs <ID>

Arguments:
  <ID>
```

#### `oodi epic context`

Print the context prompts quote, as a new agent of its tasks gets it, then its estimated token count on stderr

```text
Usage: oodi epic context <ID>

Arguments:
  <ID>
```

#### `oodi epic include`

Quote a doc in full in prompts (the default)

```text
Usage: oodi epic include <ID> <DOC>

Arguments:
  <ID>
  <DOC>  Its path in the folder, such as `design.md`
```

#### `oodi epic reference`

List a doc in prompts by path and first line only, for agents to read when they need it

```text
Usage: oodi epic reference <ID> <DOC>

Arguments:
  <ID>
  <DOC>  Its path in the folder, such as `specs/api.md`
```

#### `oodi epic compact`

Have an agent rewrite a doc, or every included doc, shorter, in a worktree of the folder, as a chat in a window of the epic's session. Nothing changes until you accept it

```text
Usage: oodi epic compact <ID> [DOC]

Arguments:
  <ID>
  [DOC]  The doc, such as `log.md`; omitted, every included doc
```

#### `oodi epic accept`

Merge the epic's compaction into its folder as one commit, keeping edits made meanwhile. Review it first on the epic's page, or with `git -C "$(oodi epic docs E3)" show compact-N`

```text
Usage: oodi epic accept [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --head <COMMIT>    Accept only if its commit is still this one, the one you reviewed
      --current <DOC>    For a doc edited meanwhile in lines the compaction changed: keep the folder's, dropping its compaction
      --compacted <DOC>  For a doc edited meanwhile in lines the compaction changed: take the compaction's, dropping those edits
```

#### `oodi epic discard`

Delete the epic's compaction: its agent, window, worktree, and branch

```text
Usage: oodi epic discard <ID>

Arguments:
  <ID>
```

#### `oodi epic start-all`

Start every draft in the epic; dependencies still hold

```text
Usage: oodi epic start-all <ID>

Arguments:
  <ID>
```

#### `oodi epic cancel-all`

Cancel every unfinished task in the epic, drafts too

```text
Usage: oodi epic cancel-all <ID>

Arguments:
  <ID>
```

#### `oodi epic close`

Close an epic, keeping its docs, and clean up its planner's workspace. Drafts stay drafts, startable once it's reopened. Refused while a started task is unfinished, or the workspace has uncommitted changes, unpushed commits, or programs running but the planner

```text
Usage: oodi epic close [OPTIONS] <ID>

Arguments:
  <ID>

Options:
      --cancel-tasks  Cancel unfinished tasks, drafts too, first
      --force         Clean up the planner's workspace whatever it would lose
```

#### `oodi epic planner`

Manage an epic's planner

```text
Usage: oodi epic planner <ID> <COMMAND>

Commands:
  start  Start the epic's planner in a new workspace in its primary repository, or a new planner agent in its workspace if the last one is gone
  help   Print this message or the help of the given subcommand(s)

Arguments:
  <ID>
```

#### `oodi epic reopen`

Open a closed epic again, so its drafts can start

```text
Usage: oodi epic reopen <ID>

Arguments:
  <ID>
```

#### `oodi epic delete`

Move an epic's docs folder to the trash and forget it, killing its session with every window in it; its tasks stay and leave it. Refused while a task is unfinished

```text
Usage: oodi epic delete <ID>

Arguments:
  <ID>
```

### `oodi events`

Print server events as they happen, one line each, until interrupted: sessions, windows, and panes created, renamed, selected, or closed; agent state changes; notifications; widgets and popups. Inside an oodi pane this targets that pane's server; otherwise the `--profile` server. Reconnects after the server restarts or upgrades. Sandboxed panes can't use it

```text
Usage: oodi events [OPTIONS]

Options:
  -s, --session <SESSION>  Only this session's events (ID or name), exiting once it closes
      --json               Print each event as one line of JSON
```

## From a pane

### `oodi open-editor`

Open FILE (or just the editor), jumping to LINE. In an oodi pane, this opens the `editor` setting's editor over the pane; with `editor = "pane"`, or outside oodi, `$EDITOR` (falling back to `vi`)

```text
Usage: oodi open-editor [OPTIONS] [FILE] [LINE]

Arguments:
  [FILE]


  [LINE]


Options:
      --kind <KIND>
          The editor to use instead of the `editor` setting

          Possible values:
          - native: oodi's own editor
          - pane:   The pane's foreground Neovim, or `$EDITOR` in its shell (for `prefix + [`, in a popup)
          - neovim: The built-in Neovim
          - vscode: VS Code

  -h, --help
          Print help (see a summary with '-h')
```

### `oodi popup`

Run a program in a popup over this pane, closed when it exits, and exit with its status. Outside oodi, or if no tab shows the pane, it runs here instead

```text
Usage: oodi popup [OPTIONS] <COMMAND>...

Arguments:
  <COMMAND>...  The program and its arguments. A single argument is a command line for the shell

Options:
  -d, --cwd <CWD>         Working directory; the current one by default
  -T, --title <TITLE>     Title above the popup; the command by default
  -e, --env <NAME=VALUE>  Set an environment variable, as NAME=VALUE. Repeatable
  -t <TARGET>             The pane to open over, as `oodi list-panes` names it; this one by default
```

### `oodi pick`

Show a menu over this pane and print the chosen item. Items are stdin's lines; a tab starts a description, which is shown but not printed. Exits 1 with no items, 2 if no tab shows the pane, and 130 if canceled

```text
Usage: oodi pick [OPTIONS]

Options:
      --prompt <PROMPT>  Placeholder for the menu's filter
  -q, --query <QUERY>    The filter's initial text
  -m, --multi            Let Tab mark several items, printed in input order
      --no-sort          Keep input order while filtering, rather than ranking label prefixes first
      --read0            Items end in NUL rather than a newline and are taken whole, with no descriptions
      --print0           End printed items in NUL rather than a newline
  -1, --select-1         Print the item without a menu if only one matches the query
  -0, --exit-0           Exit 1 without a menu if nothing matches the query
```

### `oodi fzf`

fzf is an interactive filter program for any kind of list. It implements a "fuzzy" matching algorithm, so you can quickly type in patterns with omitted characters and still get the results you want. Project URL: https://github.com/junegunn/fzf Author: Junegunn Choi <junegunn.c@gmail.com> * See man page for more information: fzf --man

```text
Usage: fzf [options]

  SEARCH
    -e, --exact              Enable exact-match
    +x, --no-extended        Disable extended-search mode
    -i, --ignore-case        Case-insensitive match
    +i, --no-ignore-case     Case-sensitive match
        --smart-case         Smart-case match (default)
    --scheme=SCHEME          Scoring scheme [default|path|history]
    -n, --nth=N[,..]         Comma-separated list of field index expressions
                             for limiting search scope. Each can be a non-zero
                             integer or a range expression ([BEGIN]..[END]).
    --with-nth=N[,..]        Transform the presentation of each line using
                             field index expressions
    --accept-nth=N[,..]      Define which fields to print on accept
    -d, --delimiter=STR      Field delimiter regex (default: AWK-style)
    +s, --no-sort            Do not sort the result
    --literal                Do not normalize latin script letters
    --tail=NUM               Maximum number of items to keep in memory
    --disabled               Do not perform search
    --tiebreak=CRI[,..]      Comma-separated list of sort criteria to apply
                             when the scores are tied
                             [length|chunk|pathname|begin|end|index] (default: length)

  INPUT/OUTPUT
    --read0                  Read input delimited by ASCII NUL characters
    --print0                 Print output delimited by ASCII NUL characters
    --ansi                   Enable processing of ANSI color codes
    --sync                   Synchronous search for multi-staged filtering

  GLOBAL STYLE
    --style=PRESET           Apply a style preset [default|minimal|full[:BORDER_STYLE]
    --color=COLSPEC          Base scheme (dark|light|base16|bw) and/or custom colors
    --no-color               Disable colors
    --no-bold                Do not use bold text

  DISPLAY MODE
    --height=[~][-]HEIGHT[%] Display fzf window below the cursor with the given
                             height instead of using fullscreen.
                             A negative value is calculated as the terminal height
                             minus the given value.
                             If prefixed with '~', fzf will determine the height
                             according to the input size.
    --min-height=HEIGHT[+]   Minimum height when --height is given as a percentage.
                             Add '+' to automatically increase the value
                             according to the other layout options (default: 10+).
    --popup[=OPTS]           Start fzf in a floating pane (requires tmux 3.3+ or Zellij 0.44+)
                             [center|top|bottom|left|right][,SIZE[%]][,SIZE[%]]
                             [,border-native] (default: center,50%)
    --tmux[=OPTS]            Alias for --popup

  LAYOUT
    --layout=LAYOUT          Choose layout: [default|reverse|reverse-list]
    --margin=MARGIN          Screen margin (TRBL | TB,RL | T,RL,B | T,R,B,L)
    --padding=PADDING        Padding inside border (TRBL | TB,RL | T,RL,B | T,R,B,L)
    --border[=STYLE]         Draw border around the finder
                             [rounded|sharp|bold|block|thinblock|double|dashed|horizontal|vertical|
                              top|bottom|left|right|line|none] (default: rounded)
    --border-label=LABEL     Label to print on the border
    --border-label-pos=COL   Position of the border label
                             [POSITIVE_INTEGER: columns from left|
                              NEGATIVE_INTEGER: columns from right][:bottom]
                             (default: 0 or center)

  LIST SECTION
    -m, --multi[=MAX]        Enable multi-select with tab/shift-tab
    --highlight-line         Highlight the whole current line
    --cycle                  Enable cyclic scroll
    --wrap[=MODE]            Enable line wrap (char|word, default: char)
    --wrap-sign=STR          Indicator for wrapped lines
    --no-multi-line          Disable multi-line display of items when using --read0
    --raw                    Enable raw mode (show non-matching items)
    --track                  Track the current selection when the result is updated
    --id-nth=N[,..]          Define item identity fields for cross-reload operations
    --tac                    Reverse the order of the input
    --gap[=N]                Render empty lines between each item
    --gap-line[=STR]         Draw horizontal line on each gap using the string
                             (default: '┈' or '-')
    --freeze-left=N          Number of fields to freeze on the left
    --freeze-right=N         Number of fields to freeze on the right
    --keep-right             Keep the right end of the line visible on overflow
    --scroll-off=LINES       Number of screen lines to keep above or below when
                             scrolling to the top or to the bottom (default: 0)
    --no-hscroll             Disable horizontal scroll
    --hscroll-off=COLS       Number of screen columns to keep to the right of the
                             highlighted substring (default: 10)
    --jump-labels=CHARS      Label characters for jump mode
    --gutter=CHAR            Character used for the gutter column (default: '▌')
    --gutter-raw=CHAR        Character used for the gutter column in raw mode (default: '▖')
    --pointer=STR            Pointer to the current line (default: '▌' or '>')
    --marker=STR             Multi-select marker (default: '┃' or '>')
    --marker-multi-line=STR  Multi-select marker for multi-line entries;
                             3 elements for top, middle, and bottom (default: '╻┃╹')
    --ellipsis=STR           Ellipsis to show when line is truncated (default: '··')
    --tabstop=SPACES         Number of spaces for a tab character (default: 8)
    --scrollbar[=C1[C2]]     Scrollbar character(s)
                             (each for list section and preview window)
    --no-scrollbar           Hide scrollbar
    --list-border[=STYLE]    Draw border around the list section
                             [rounded|sharp|bold|block|thinblock|double|dashed|horizontal|vertical|
                              top|bottom|left|right|none] (default: rounded)
    --list-label=LABEL       Label to print on the list border
    --list-label-pos=COL     Position of the list label
                             [POSITIVE_INTEGER: columns from left|
                              NEGATIVE_INTEGER: columns from right][:bottom]
                             (default: 0 or center)

  INPUT SECTION
    --no-input               Disable and hide the input section
    --prompt=STR             Input prompt (default: '> ')
    --info=STYLE             Finder info style
                             [default|right|hidden|inline[-right][:PREFIX]]
    --info-command=COMMAND   Command to generate info line
    --separator=STR          Draw horizontal separator on info line using the string
                             (default: '─' or '-')
    --no-separator           Hide info line separator
    --ghost=TEXT             Ghost text to display when the input is empty
    --filepath-word          Make word-wise movements respect path separators
    --input-border[=STYLE]   Draw border around the input section
                             [rounded|sharp|bold|block|thinblock|double|dashed|horizontal|vertical|
                              top|bottom|left|right|line|none] (default: rounded)
    --input-label=LABEL      Label to print on the input border
    --input-label-pos=COL    Position of the input label
                             [POSITIVE_INTEGER: columns from left|
                              NEGATIVE_INTEGER: columns from right][:bottom]
                             (default: 0 or center)

  PREVIEW WINDOW
    --preview=COMMAND        Command to preview highlighted line ({})
    --preview-window=OPT     Preview window layout (default: right:50%)
                             [up|down|left|right|next][,SIZE[%]]
                             [,[no]wrap[-word]][,[no]cycle][,[no]follow][,[no]info]
                             [,[no]hidden][,border-STYLE]
                             [,+SCROLL[OFFSETS][/DENOM]][,~HEADER_LINES]
                             [,default][,<SIZE_THRESHOLD(ALTERNATIVE_LAYOUT)]
    --preview-border[=STYLE] Short for --preview-window=border-STYLE
                             [rounded|sharp|bold|block|thinblock|double|dashed|horizontal|vertical|
                              top|bottom|left|right|line|none] (default: rounded)
    --preview-label=LABEL
    --preview-label-pos=N    Same as --border-label and --border-label-pos,
                             but for preview window
    --preview-wrap-sign=STR  Indicator for wrapped lines in the preview window

  HEADER
    --header=STR             String to print as header
    --header-lines=N         The first N lines of the input are treated as header
    --header-first           Print header before the prompt line
    --header-border[=STYLE]  Draw border around the header section
                             [rounded|sharp|bold|block|thinblock|double|dashed|horizontal|vertical|
                              top|bottom|left|right|line|inline|none] (default: rounded)
    --header-lines-border[=STYLE]
                             Display header from --header-lines with a separate border.
                             Pass 'none' to still separate it but without a border.
                             Pass 'inline' to embed it inside the list frame.
    --header-label=LABEL     Label to print on the header border
    --header-label-pos=COL   Position of the header label
                             [POSITIVE_INTEGER: columns from left|
                              NEGATIVE_INTEGER: columns from right][:bottom]
                             (default: 0 or center)

  FOOTER
    --footer=STR             String to print as footer
    --footer-border[=STYLE]  Draw border around the footer section
                             [rounded|sharp|bold|block|thinblock|double|dashed|horizontal|vertical|
                              top|bottom|left|right|line|inline|none] (default: line)
    --footer-label=LABEL     Label to print on the footer border
    --footer-label-pos=COL   Position of the footer label
                             [POSITIVE_INTEGER: columns from left|
                              NEGATIVE_INTEGER: columns from right][:bottom]
                             (default: 0 or center)

  SCRIPTING
    -q, --query=STR          Start the finder with the given query
    -1, --select-1           Automatically select the only match
    -0, --exit-0             Exit immediately when there's no match
    -f, --filter=STR         Print matches for the initial query and exit
    --print-query            Print query as the first line
    --expect=KEYS            Comma-separated list of keys to complete fzf

  KEY/EVENT BINDING
    --bind=BINDINGS          Custom key/event bindings

  ADVANCED
    --with-shell=STR         Shell command and flags to start child processes with
    --listen[=[ADDR:]PORT]   Start HTTP server to receive actions via TCP
                             (To allow remote process execution, use --listen-unsafe)
    --listen=SOCKET_PATH     Start HTTP server to receive actions via Unix domain socket
                             (Path should end with .sock)

  DIRECTORY TRAVERSAL        (Only used when $FZF_DEFAULT_COMMAND is not set)
    --walker=OPTS            [file][,dir][,follow][,hidden] (default: file,follow,hidden)
    --walker-root=DIR [...]  List of directories to walk (default: .)
    --walker-skip=DIRS       Comma-separated list of directory names to skip
                             (default: .git,node_modules)

  HISTORY
    --history=FILE           File to store fzf search history (*not* shell command history)
    --history-size=N         Maximum number of entries to keep in the file (default: 1000)

  SHELL INTEGRATION
    --bash                   Print script to set up Bash shell integration
    --zsh                    Print script to set up Zsh shell integration
    --fish                   Print script to set up Fish shell integration
    --nushell                Print script to set up Nushell integration

  HELP
    --version                Display version information and exit
    --help                   Show this message
    --man                    Show man page

  ENVIRONMENT VARIABLES
    FZF_DEFAULT_COMMAND      Default command to use when input is tty
    FZF_DEFAULT_OPTS         Default options (e.g. '--layout=reverse --info=inline')
    FZF_DEFAULT_OPTS_FILE    Location of the file to read default options from
    FZF_API_KEY              X-API-Key header for HTTP server (--listen)
```

### `oodi confirm`

Ask a yes/no question over this pane. Exits 0 for yes, 1 for no, 2 if no tab shows the pane, and 130 if canceled

```text
Usage: oodi confirm [OPTIONS] <MESSAGE>

Arguments:
  <MESSAGE>  The question

Options:
      --default-yes  Make Enter answer yes rather than no
```

### `oodi input`

Ask for a line of text over this pane and print it. Exits 2 if no tab shows the pane and 130 if canceled

```text
Usage: oodi input [OPTIONS]

Options:
      --prompt <PROMPT>    Label above the text field
      --default <DEFAULT>  Text the field starts with
```

### `oodi send-notification`

Show a notification in every connected browser. Inside an oodi pane this targets that pane's server; otherwise the `--profile` server

```text
Usage: oodi send-notification [OPTIONS] <TITLE>

Arguments:
  <TITLE>  Notification title

Options:
      --body <BODY>    Optional body text
      --level <LEVEL>  [default: info] [possible values: info, attention, success, error]
```

## Sessions, windows, and panes

### `oodi list-sessions`

List sessions as JSON, or one line each with a -F format

```text
Usage: oodi list-sessions [OPTIONS]

Options:
  -F <FORMAT>  Line format, e.g. '#{session_name}'
```

### `oodi list-windows`

List the target session's windows (-a: all) as JSON, or with -F

```text
Usage: oodi list-windows [OPTIONS]

Options:
  -a
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
  -F <FORMAT>
```

### `oodi list-panes`

List the target window's panes (-s: session, -a: all) as JSON, or with -F

```text
Usage: oodi list-panes [OPTIONS]

Options:
  -a
  -s
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
  -F <FORMAT>
```

### `oodi new-session`

Create a session and print its pane's ID

```text
Usage: oodi new-session [OPTIONS]

Options:
  -s <NAME>
  -n <WINDOW_NAME>  Window name
  -c <CWD>          Working directory
  -F <FORMAT>       Print with this format instead of the pane ID
```

### `oodi new-window`

Create a window in the target session and print its pane's ID. With COMMAND, its pane runs that instead of the shell and closes when it exits (unless --keep-open)

```text
Usage: oodi new-window [OPTIONS] [COMMAND]...

Arguments:
  [COMMAND]...  The program and its arguments, run now; a single argument is a command line for the shell. Default: the shell

Options:
  -t <TARGET>      A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
  -n <NAME>
  -c <CWD>         Working directory; with COMMAND, the current one by default
  -d               Don't make it the active window
  -F <FORMAT>      Print with this format instead of the pane ID
  -e <NAME=VALUE>  Set an environment variable for COMMAND, as NAME=VALUE. Repeatable
      --keep-open  Keep the pane, with its output, after its program exits
      --wait       After printing, wait for the program to exit and exit with its status, as `wait-exit` does. Needs COMMAND: a shell starts only once a client shows its pane
```

### `oodi split-window`

Split the target pane and print the new pane's ID. With COMMAND, the new pane runs that instead of the shell and closes when it exits (unless --keep-open)

```text
Usage: oodi split-window [OPTIONS] [COMMAND]...

Arguments:
  [COMMAND]...  The program and its arguments, run now; a single argument is a command line for the shell. Default: the shell

Options:
  -t <TARGET>      A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
  -h               Side by side (new pane on the right)
  -v               Stacked (new pane below); the default
  -b               Put the new pane left or above
  -d               Don't make the new pane active
  -c <CWD>         Working directory; default the target pane's, or with COMMAND the current one
  -F <FORMAT>      Print with this format instead of the pane ID
      --help
  -e <NAME=VALUE>  Set an environment variable for COMMAND, as NAME=VALUE. Repeatable
      --keep-open  Keep the pane, with its output, after its program exits
      --wait       After printing, wait for the program to exit and exit with its status, as `wait-exit` does. Needs COMMAND: a shell starts only once a client shows its pane
```

### `oodi kill-pane`

Kill the target pane. Its window closes with its last pane, and the session with its last window

```text
Usage: oodi kill-pane [OPTIONS]

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
```

### `oodi kill-window`

Kill the target window, and the session with its last window

```text
Usage: oodi kill-window [OPTIONS]

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
```

### `oodi kill-session`

Kill the target session

```text
Usage: oodi kill-session [OPTIONS]

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
```

### `oodi select-pane`

Make the target pane active, and its window

```text
Usage: oodi select-pane [OPTIONS]

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
```

### `oodi select-window`

Make the target window active

```text
Usage: oodi select-window [OPTIONS]

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
```

### `oodi rename-window`

Rename the target window

```text
Usage: oodi rename-window [OPTIONS] <NAME>

Arguments:
  <NAME>

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
```

### `oodi rename-session`

Rename the target session

```text
Usage: oodi rename-session [OPTIONS] <NAME>

Arguments:
  <NAME>

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
```

### `oodi send-keys`

Type into the target pane. Each argument is a key name (Enter, C-c, M-x, Up, F5, ...) or else literal text; no spaces are added between arguments

```text
Usage: oodi send-keys [OPTIONS] [KEYS]...

Arguments:
  [KEYS]...

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
  -l           Send every argument as literal text
```

### `oodi capture-pane`

Print the target pane as rendered text, with wrapped lines joined

```text
Usage: oodi capture-pane [OPTIONS]

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
  -S <START>   History to include: '-' for all, -N for N lines above the screen
```

### `oodi wait-exit`

Wait for the target pane's program (its command, or its shell) to exit, and exit with its status: 128+N if signal N ended it, 1 if the pane closed before it reported one, 124 on timeout. A pane that is kept open, or closed in the last 5 minutes, reports the status it exited with

```text
Usage: oodi wait-exit [OPTIONS]

Options:
  -t <TARGET>              A pane ID (also of a closed pane) or tmux target. Default: this pane
      --timeout <SECONDS>  Seconds to wait, at most a year; without it, wait until the program exits
```

### `oodi new-worktree`

Create a git worktree for BRANCH beside the target pane's repo (the `worktree-path` setting), open a window there in its session, and print its pane's ID. An existing local or remote branch is checked out; a new one starts at the target pane's HEAD

```text
Usage: oodi new-worktree [OPTIONS] <BRANCH>

Arguments:
  <BRANCH>

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
  -d           Don't make it the active window
  -F <FORMAT>  Print with this format instead of the pane ID
```

### `oodi remove-worktree`

Remove the linked git worktree the target pane is in, close every pane in it, and print its path. Refuses uncommitted changes and panes running a program; the branch is kept

```text
Usage: oodi remove-worktree [OPTIONS]

Options:
  -t <TARGET>  A pane, window, or session ID, or SESSION[:WINDOW[.PANE]] by name or index; an empty part is the current one (:1, :.2). Default: this pane
```

### `oodi forward`

Listen on a local port and forward each connection to a TCP port that a program in the pane listens on, such as a dev server, until Ctrl+C. Prints the local URL. Exits 3 when the pane closes

```text
Usage: oodi forward [OPTIONS] [[ADDRESS:]PORT]

Arguments:
  [[ADDRESS:]PORT]  The pane's port, as PORT or ADDRESS:PORT ([::1]:PORT for IPv6) when different programs hold it on different addresses. Default: its only listening port

Options:
  -t <TARGET>                    The pane: an ID or SESSION[:WINDOW[.PANE]]. Default: this pane
      --bind <BIND>              Local address to listen on [default: 127.0.0.1]
      --local-port <LOCAL_PORT>  Local port. Default: the pane's port when it's free here and doesn't stand in the pane's way, else any
      --open                     Open the forwarded URL in the default browser
      --server <URL>             Server URL, such as https://machine.tailnet.ts.net:8004. The token is read from OODI_AUTH_TOKEN
```

## Setup

### `oodi completions`

Print shell completions to stdout

```text
Usage: oodi completions <SHELL>

Arguments:
  <SHELL>  Shell to generate completions for [possible values: bash, elvish, fish, powershell, zsh]
```

### `oodi generate-config`

Print a default config.toml with all settings documented and commented out

```text
Usage: oodi generate-config
```

### `oodi generate-claude-code-hooks`

Print a Claude Code hooks.json snippet for oodi pane notifications

```text
Usage: oodi generate-claude-code-hooks
```

### `oodi generate-codex-hooks`

Print a Codex hooks.json snippet for oodi pane notifications

```text
Usage: oodi generate-codex-hooks
```

### `oodi generate-gemini-cli-hooks`

Print a Gemini CLI settings.json hooks snippet for oodi pane notifications

```text
Usage: oodi generate-gemini-cli-hooks
```

### `oodi generate-antigravity-hooks`

Print an Antigravity CLI hooks.json for oodi pane notifications

```text
Usage: oodi generate-antigravity-hooks
```

### `oodi generate-grok-hooks`

Print a Grok Build hooks file (~/.grok/hooks/oodi.json) for oodi pane notifications

```text
Usage: oodi generate-grok-hooks
```

### `oodi install-fish-integration`

Install the oodi fish theme and a conf.d snippet for oodi panes, which selects it and can make Tab complete through `oodi pick`

```text
Usage: oodi install-fish-integration
```

### `oodi generate-fish-theme`

Print a fish theme that follows the oodi color scheme

```text
Usage: oodi generate-fish-theme
```
