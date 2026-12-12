---
title: "Key bindings"
sidebar:
  order: 2
---

Press and release the prefix, then press the bound key. Use
`<prefix> + ?` to see your current bindings.

Keys depend on the view. The Panes view and the Agents view each have their
own table, and some actions are shared: they mean the same in both views.

| Table            | Holds                                                  |
| ---------------- | ------------------------------------------------------ |
| `[keys]`         | The Panes view's actions, and the shared actions       |
| `[agents-keys]`  | The Agents view's actions: `new-task`, `new-epic`, `new-workspace`, `new-chat` |

```toml
prefix = "C-a"   # the default: Ctrl+A

[keys]
split-vertical = "|"
split-horizontal = "-"
resize-pane-left = "M-ArrowLeft"
agents-tasks = "F2"   # shared: opens Tasks from either view

[agents-keys]
new-task = "n"
```

A key is one character or a name such as `Space`, `Enter`, `Tab`, `Escape`,
`ArrowLeft`, or `F1`-`F12`, with optional `C-` (Ctrl) and `M-` (Alt)
modifiers. Setting a key replaces the action's default binding.

In the Agents view, a key set in `[agents-keys]` comes first, then a shared
action's key set in `[keys]`, then the defaults. A key bound to nothing there
shows a short hint and does nothing; it never switches to the Panes view, not
even for a VS Code key pressed after the prefix. A Panes action picked from
the command palette shows the Panes view first, then runs.

A key you set takes the key from any default bound to it. If two actions you
set share a key, `[agents-keys]` wins in the Agents view, and otherwise the
action first in alphabetical order.

## Panes

| Key                     | Action                                 |
| ----------------------- | -------------------------------------- |
| `%` `"`                 | `split-vertical`, `split-horizontal`   |
| Arrows                  | `navigate-left`, `-right`, `-up`, `-down` |
| `o` `;`                 | `next-pane`, `last-pane`               |
| `x` `z` `q`             | `kill-pane`, `zoom-pane`, `display-panes` |
| `{` `}`                 | `swap-pane-back`, `swap-pane-forward`  |
| `Space`                 | `next-layout`                          |
| `C-Arrow`               | `resize-pane-<direction>`, by 1 cell   |
| `M-Arrow`               | `resize-pane-<direction>-5`, by 5 cells |
| `PageUp` `PageDown`     | `scroll-page-up`, `scroll-page-down`   |
| `/` `[` `]`             | `search-pane`, `capture-pane`, `paste-clipboard` |
| `c` `n` `p`             | `new-window`, `next-window`, `prev-window` |
| `0`-`9`                 | Select a window (not rebindable)       |
| `,` `&`                 | `rename-window`, `kill-window`         |
| `w`                     | `recent-windows`                       |
| `$`                     | `rename-session`                       |
| `W` `X`                 | `new-worktree`, `remove-worktree`      |
| `f` `g` `t`             | `file-browser`, `git-view`, `process-view` |
| `e` `b`                 | `editor`, `browser`                    |
| `T`                     | `new-task`                             |
| `A`                     | `new-chat`                             |
| `m`                     | `toggle-latex`                         |

`new-workspace`, `new-epic`, `kill-session`, `last-window`, `editor-native`,
`editor-neovim`, `editor-vscode`, `toggle-chat`, and the
[native editor](../features/native-editor.md#actions)'s `editor-*` actions
are unbound.

## Agents

Lowercase keys go to a page, uppercase ones create something. The pages are
shared actions: they have these keys only in the Agents view, and setting one
in `[keys]` moves it in both views.

| Key                     | Action                                 |
| ----------------------- | -------------------------------------- |
| `n`                     | `agents-needs-you`                     |
| `e` `E`                 | `agents-epics`, `new-epic`             |
| `t` `T`                 | `agents-tasks`, `new-task`             |
| `w` `W`                 | `agents-workspaces`, `new-workspace`   |
| `l`                     | `agents-live`                          |
| `u`                     | `agents-usage`                         |
| `A`                     | `new-chat`                             |

A page's key on that page goes back to its list. While the epic page's
editor has focus, keys `[keys]` gives `editor-*` actions work there too.

## Shared

These are set in `[keys]` and work in both views.

| Key                     | Action                                 |
| ----------------------- | -------------------------------------- |
| `a`                     | `agents` (toggles between the views)   |
| `C` `s`                 | `new-session`, `choose-session`        |
| `(` `)` `L`             | `prev-session`, `next-session`, `last-session` |
| `?` `:`                 | `list-keys`, `command-palette`         |

The pages (`agents-needs-you`, `agents-epics`, `agents-tasks`,
`agents-workspaces`, `agents-live`, `agents-usage`) are unbound in the Panes
view. `panes` (back to the Panes view), `choose-tree`, `choose-colors`, `choose-appearance`,
`choose-font`, `choose-font-weight`, `dismiss-notifications`,
`toggle-key-overlay` (the [key overlay](../features/key-overlay.md)),
`shut-down-neovim`, and `shut-down-vscode` are unbound.

Every action is also in the command palette. An action oodi doesn't know in
`[keys]` or `[root-keys]`, or one `[agents-keys]` doesn't take, is a config
error.

## Keys without the prefix

`[root-keys]` binds keys that run an action on their own, like tmux's
`bind -n`. Use it for keys you press often, such as moving between panes with
`Ctrl+H`/`J`/`K`/`L`. It takes action names and keys as `[keys]` does.

```toml
[root-keys]
navigate-left = "C-h"
navigate-down = "C-j"
navigate-up = "C-k"
navigate-right = "C-l"
```

A key bound here never reaches the program in the pane. To shells,
`Ctrl+H`, `J`, `K`, and `L` are Backspace, newline, kill-line, and
clear-screen, so nothing is bound by default. Vim in a pane loses them too.

They work only while a terminal or popup has focus. The native editor,
Neovim, VS Code, and the browser shown over a pane keep them while they have
focus, as do menus, text fields, dialogs, and a task's terminal in the Agents
view. After the prefix, the next key
is always the prefix's, as in tmux. Shift counts: `C-g` and `C-G` are
different keys. Key help (`<prefix> + ?`) lists them under **No prefix**.

## VS Code keys

These work without the prefix, as in VS Code, in the pane or popup that has
focus. While VS Code has focus, they go to VS Code. The prefix comes first: a
`prefix = "C-,"` or `"C-g"` keeps its key, and a key bound after the prefix
runs its binding. They aren't rebindable; `vscode-keys = false` turns them
off, also in Settings.

```toml
vscode-keys = false
```

| macOS             | Windows and Linux | Action                                         |
| ----------------- | ----------------- | ---------------------------------------------- |
| `Cmd+Shift+P`     | `Ctrl+Shift+P`    | `command-palette`                              |
| `Cmd+P`           |                   | `editor-quick-open` (with `editor = "native"`) |
| `Cmd+Shift+E`     | `Ctrl+Shift+E`    | `file-browser`                                 |
| `Ctrl+Shift+G`    | `Ctrl+Shift+G`    | `git-view`                                     |
| ``Ctrl+Shift+` `` | ``Ctrl+Shift+` `` | `new-window`                                   |
| `Cmd+,`           | `Ctrl+,`          | Settings                                       |
| `Cmd+F`           |                   | `search-pane`, in a terminal                   |
| `Cmd+\`           | `Ctrl+Shift+5`    | `split-vertical`, in a terminal                |

Off macOS, VS Code's plain `Ctrl` keys are left to the shell: `Ctrl+P` and
`Ctrl+F` are readline keys. On a layout without Latin letters, letter keys
count by their position.

## Popup keys

Use one [`[[popup]]` table](../automation/popups.md#on-a-key) per command.
Each key follows the prefix and replaces any existing binding.

## Prefix twice

`<prefix> <prefix>` sends the prefix key itself to the pane, so `C-a C-a`
reaches a nested tmux or readline's beginning-of-line. In the Agents view, it
goes to the task terminal, chat, or epic editor that has focus, else nowhere.

## Resizing

`resize-pane-<direction>` moves the pane's edge in that direction by one cell.
Any `resize-pane-<direction>-<cells>` name works as an action. macOS reserves
Ctrl+Arrow for Spaces, so rebind the one-cell keys there.

## Repeating keys

`repeat-time` sets how many milliseconds you can repeat a navigation, resize,
or page-scroll key without the prefix. Other keys end the repeat and go to
the terminal. The default is `0` (off).

```toml
repeat-time = 500
```

## Vi-style navigation

`h` `j` `k` `l` move between panes like the arrow keys, unless you bind those
keys to something else.

## macOS editing keys

On macOS, panes translate Cmd editing chords as Ghostty does:

| Keys                     | Sends                                      |
| ------------------------ | ------------------------------------------ |
| Cmd+Left, Cmd+Right      | `C-a`, `C-e` (line start, line end)        |
| Cmd+Backspace            | `C-u` (delete to line start)               |
| Cmd+Delete               | `C-k` (delete to line end)                 |
| Shift+Cmd+Left/Right     | The arrow with shift and super, for programs that select to the line edge |
| Option+Left/Right, Option+Backspace | Move and delete by word         |

Set `[terminal] macos-edit-keys = false` to leave Cmd chords to the browser.

## Key repeat on macOS

Holding a letter key on macOS opens the accent menu instead of repeating the
key, so holding `l` in Vim or `less` stops after one step. A web page can't
turn this off. The desktop app turns it off for itself; in a browser, turn it
off for that browser and restart it:

```sh
defaults write com.google.Chrome ApplePressAndHoldEnabled -bool false
```

Use `com.apple.Safari` for Safari. If that has no effect, turn it off for
every app with `defaults write -g ApplePressAndHoldEnabled -bool false`.
