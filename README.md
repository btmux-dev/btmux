# oodi

[![Release](https://img.shields.io/github/v/release/oodi-dev/oodi)](https://github.com/oodi-dev/oodi/releases/latest)
[![CI](https://github.com/oodi-dev/oodi/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/oodi-dev/oodi/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/github/license/oodi-dev/oodi)](LICENSE)

A persistent terminal workspace and session manager for desktop, browser, and
mobile. tmux-style UI, built-in dev tools, and coding agent support. Runs on
macOS, Linux, and Windows. Powered by
[wterm](https://github.com/vercel-labs/wterm),
[libghostty](https://github.com/ghostty-org/ghostty), and
[Tauri](https://github.com/tauri-apps/tauri).

**[Documentation](https://oodi-dev.github.io/oodi/)** ·
[Installation](https://oodi-dev.github.io/oodi/start/installation/) ·
[First steps](https://oodi-dev.github.io/oodi/start/first-steps/) ·
[Changelog](https://oodi-dev.github.io/oodi/project/changelog/)

<https://github.com/user-attachments/assets/36f35b0c-d70f-4bf5-b0dd-b8609383c50e>

## Highlights

- tmux-style sessions, windows, splits, zoom, and key bindings
- Server-side sessions with simultaneous clients
- Coding agent support:
  - Status tracking and notifications
  - Usage and plan limits
  - Chat and TUI mode
  - Tasks: agents plan, implement, and review a change in a worktree, through to a merged pull request
- File and Git browser, process viewer, and web browser
- Tailscale HTTPS access with QR sign-in for mobile devices
- Choice of editors:
  - Built-in modern editor with LSP support and vim mode.
  - Neovim GUI
  - VS Code integration
- Sandboxed sessions using [Multipass](https://canonical.com/multipass)
- LaTeX rendering, shader wallpapers, and base16/base24 themes
- Automation and agent use: CLI, REST API, MCP server, and agent skill
- Nix package and Home Manager module
- Single self-contained binary

## Install

**Desktop app** on macOS:

```sh
brew install --cask oodi-dev/tap/oodi
```

On Linux and Windows, get the `.deb` or the setup `.exe` from
[Releases](https://github.com/oodi-dev/oodi/releases/latest). Windows support is
experimental.

**Server only**, to use oodi in a browser, on macOS or Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/oodi-dev/oodi/main/scripts/install.sh | bash
# or: brew install oodi-dev/tap/oodi
```

[Installation](https://oodi-dev.github.io/oodi/start/installation/) covers
Windows, running as a service, upgrading, Nix, and building from source.

## Quick start

Open the **desktop app** to start its own server or choose an existing one.

Run `oodi` to start the **standalone server**. It opens
`http://127.0.0.1:8004` and prints the path to its token file. Sign in as
`oodi` with the token as your password.

Key bindings start with a prefix, as in tmux, by default `Ctrl+A`. Press
`<prefix> + ?` to see them all, or `<prefix> + :` to open the command palette.
Coming from tmux? See
[oodi for tmux users](https://oodi-dev.github.io/oodi/start/tmux/).

## Contributing

[Development](https://oodi-dev.github.io/oodi/project/development/) covers
building and running oodi from a checkout.

## License

[MIT](LICENSE)
