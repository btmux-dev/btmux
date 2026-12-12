---
title: "Sandboxed sessions"
sidebar:
  order: 9
---

Run shells and coding agents in a [Multipass](https://multipass.run) Ubuntu
VM with access to mounted host directories. On macOS or Linux, install
Multipass on the server. Open the new-session dialog (`<prefix> + C`) and
choose **Multipass sandbox** under **Runs on**. Pick a shell (bash, zsh, or
fish) and a directory to mount. The active pane's worktree is the default.

## How it works

Sandboxed sessions share one VM per profile, `oodi-sandbox` by default.
The first pane shows progress while Multipass downloads oodi's
[agent image](../start/agent-image.md), which has these installed, and
installs what it lacks:

- build tools, Git, ripgrep, fd, fzf, jq, lsof, Node, Bun, and Neovim;
- Rust (through rustup) and Go;
- the GitHub, GitLab, and Gitea CLIs (`gh`, `glab`, `gt`);
- the bash, zsh, and fish shells;
- language servers for the native editor: rust-analyzer, gopls, clangd,
  typescript-language-server, ty, ruff, basedpyright, bash-language-server,
  yaml-language-server, the JSON, CSS, and HTML servers from
  vscode-langservers-extracted, lua-language-server, taplo, just-lsp,
  rumdl, and harper-ls;
- the agents: Claude Code, Codex, Antigravity CLI (`agy`), and Grok Build.

Later panes reuse the VM and start it if needed.

The image is this oodi release's, or the latest release's when this one has
none (a development build, or a release whose images aren't uploaded yet).
When Multipass can't launch it (Multipass before 1.16 on macOS) or the
download or boot fails, the pane says so and oodi uses Ubuntu's stock 26.04 image
instead, installing everything, which takes a few minutes longer. Claude
Code, Antigravity CLI, and Grok Build install when the VM is created either
way, as they aren't in the image.

The mounted directory appears at the **same path** in the instance, so the
file browser, Git mode, and the editors work on a sandboxed pane's directory as
on a local one. A pane `cd`'d outside the mount shows as remote. A worktree
made from a sandboxed session (`<prefix> + W`) is mounted too.

If the mount says "Permission denied" in the instance, Multipass can't read
the directory. On macOS, give `multipassd` Full Disk Access for folders like
`~/Documents`, and avoid directories inside ones only you can open, such as a
per-user temp dir.

oodi puts its own binary in the instance and installs its agent hooks there,
so agent status, notifications, usage, and `oodi pick` work. The instance
reaches the server on the Multipass network with a token that can only report
for sandboxed panes: it can't type into panes, read their output, or create
sessions.

Log in to each agent once in the VM. Sandboxed sessions share
that login.

The status bar's box button shows the instance's state, CPUs, memory, and
disk, and starts, stops, restarts, or deletes it (`multipass delete --purge`),
which you'd do to start over or apply new `[multipass]` settings. When the
instance stops or is deleted, sandboxed panes stay open and offer to start or
create it again: press Enter. Sessions and their layouts are kept.

While a session uses the sandbox, a dot beside the button shows its health,
checked every 20 seconds:

| Dot | Meaning |
| --- | --- |
| Green | Running and answering. |
| Yellow | Starting or stopping. |
| Gray | Stopped, suspended, or not created yet. |
| Red | Not answering, though Multipass says it runs, or Multipass failed. |

A red dot usually means the VM crashed, for example when resuming from
suspend failed. The button's menu then offers **Force stop**, which kills the
VM without shutting it down; start it again, or open a sandboxed pane.

## Your shell config

The instance has its own home directory. To bring your prompt, aliases, and
other dotfiles, list them in `copy`; each pane start copies them to the same
place in the instance's home when they've changed:

```toml
[multipass]
copy = ["~/.config/fish", "~/.config/starship.toml", "~/.gitconfig"]
```

Entries must be in your home directory. Symlinks are followed, so dotfile
managers that link into a store (Home Manager, GNU Stow) work. It's a one-way
copy: changes in the instance don't come back, and files you remove aren't
removed there.

Copy only what the sandbox may see: agents in it can read everything copied,
so leave out config that holds credentials (API keys exported in a shell
config, fish's `fish_variables`, `~/.ssh`). Config that calls tools the
instance lacks (like `starship init`) fails there; install them with your own
`cloud-init`, or guard that part with `if test "$OODI_BIN" = /usr/local/bin/oodi`.

## What the sandbox doesn't cover

- **The mount is read-write, and what the instance writes there can run on
  the host.** That covers build scripts, `.envrc`, editor settings, and Git's
  hooks and config (`core.fsmonitor`, `core.hooksPath`, filters) in the
  repository's `.git`, which is mounted too. Review changes before building
  them or running Git on the host, or run Git in a sandboxed pane. The status
  and diffs oodi shows run none of this; Git mode's actions, such as pull
  and push, run `git`.
- The process viewer doesn't count programs in the instance.
- Shells run over Multipass's SSH connection: if the host sleeps or Multipass
  restarts while the instance keeps running, a pane whose shell was cut off
  closes.
- The browser surface's `localhost` is the server, not the instance.

## Configuration

```toml
[multipass]
instance = "oodi-sandbox"   # default; other profiles append "-<profile>"
# image = "26.04"  # uncomment for Ubuntu's stock image; default: oodi's agent image
cpus = 4
memory = "8G"
disk = "40G"
shell = "fish"     # the shell new sandboxed sessions offer first (default: yours)
cloud-init = "~/oodi-cloud-init.yaml"   # instead of oodi's; a file or URL
copy = ["~/.config/fish"]   # into the instance's home when a pane starts
```

All but `shell` and `copy` apply when oodi creates the instance. To change
them later, delete it from the status bar (or run `multipass delete --purge
oodi-sandbox`); the next sandboxed pane creates it again.

A `cloud-init` of your own replaces oodi's, which runs
[`provision.sh` and `install-agents.sh`](https://github.com/oodi-dev/oodi/tree/main/extras/image)
as root; run them from yours to keep the tools above.
With a `cloud-init` of your own, the default `image` is Ubuntu's stock 26.04,
not the agent image. To use the agent image with it, set `image` to its URL
and write `/etc/oodi/firstboot.disabled` from yours, so the instance doesn't
run an oodi server of its own.

An `image` of your own (a release like `24.04`, a `file://` or `https://`
URL) is launched as it is, with no fallback.

REST (`POST /api/sessions` with `"runtime": {"type": "multipass", "mounts":
["/path"], "shell": "bash"}`) and MCP (`create_session` with `sandbox_mounts`)
create sandboxed sessions too.
