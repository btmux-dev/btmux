---
title: "Files and Git"
sidebar:
  order: 1
---

Browse files or manage Git from the active pane's directory. The dialog
footer lists the available keys.

<btmux-demo name="files" label="Demo: the file browser's filter, file search, and content search, then Git mode"></btmux-demo>

## File browser

`<prefix> + f` opens the file browser with a preview of the selected entry.

![The file browser with a rendered Markdown preview](../../../assets/screenshots/file-browser-dark.png)
![The file browser with a rendered Markdown preview](../../../assets/screenshots/file-browser-light.png)

| Key                  | Action                                                                   |
| -------------------- | ------------------------------------------------------------------------ |
| `j` / `k`, arrows    | Move                                                                     |
| `g` / `G`            | First / last entry                                                       |
| `l`, Right           | Enter a directory                                                        |
| `h`, Left, Backspace | Parent directory                                                         |
| `~`                  | Home                                                                     |
| `Enter`              | Open a file in the [editor](editors.md), or `cd` the pane to a directory |
| `Ctrl+Enter`         | Type the path into the pane                                              |
| `/`                  | Filter this directory by name                                            |
| `f` / `s`            | Search file names / file contents below this directory                   |
| `.` / `i`            | Show dotfiles / gitignored files                                         |
| `Space`              | Select several entries                                                   |
| `y` / `x` / `p`      | Copy / cut / paste                                                       |
| `a`                  | New file or folder (end the name with `/` for a folder)                  |
| `r`                  | Rename                                                                   |
| `d` / `D`            | Move to trash / delete permanently (asks first)                          |
| `Ctrl+D` / `Ctrl+U`  | Scroll the preview                                                       |
| `m`, `w`             | Preview fills the dialog, wrap lines                                     |
| `q`, `Esc`           | Close                                                                    |

Previews cover code with syntax highlighting, Markdown, JSON, CSV, images,
PDF, video, audio, and HTML (rendered without scripts; `v` shows the source).
A directory previews as a tree. Binary files open with the server machine's
default app instead of the editor.

Name search uses `fd` and content search uses `rg` when they are installed,
falling back to `find` and `grep`. Both show at most 100 results. Searches
and filters here, as elsewhere in btmux, ignore case unless the query has an
uppercase letter.

## Git mode

`<prefix> + g` opens the pane's Git status and shows the selected file's diff.

![Git mode: staged, unstaged, and untracked files beside a diff](../../../assets/screenshots/git-mode-dark.png)
![Git mode: staged, unstaged, and untracked files beside a diff](../../../assets/screenshots/git-mode-light.png)

| Key              | Action                                                         |
| ---------------- | -------------------------------------------------------------- |
| `s` / `u`        | Stage / unstage the file (on a header: the section)            |
| `S` / `U`        | Stage / unstage everything                                     |
| `d` / `D`        | Discard the file's changes / all unstaged changes (asks first) |
| `c`              | Commit: subject and body, `Ctrl+Enter` to confirm              |
| `Enter`          | Open the file in the editor, at the first change               |
| `o`              | Log: the latest 200 commits with their diffs; `s` returns      |
| `w`              | Ignore whitespace in diffs                                     |
| `+` / `-` / `0`  | More / fewer / default context lines                           |
| `/`              | Filter files, or commits in the log                            |
| `Tab`, `h` / `l` | Fold and unfold sections                                       |
| `q`, `Esc`       | Close                                                          |

### Branches, remotes, stashes

As in Magit, one key opens a popup and a second runs an action. In the fetch,
pull, push, and stash popups, `-` followed by a letter toggles a flag first.

| Key | Popup    | Actions                                                                                            | Flags                                                |
| --- | -------- | -------------------------------------------------------------------------------------------------- | ---------------------------------------------------- |
| `b` | Branch   | `Enter` check out, `c` create and check out, `n` create, `m` rename, `d` delete, `D` force delete  |                                                      |
| `f` | Fetch    | `u` upstream, `e` another remote, `a` all remotes                                                  | `-p` prune, `-t` tags                                |
| `F` | Pull     | `u` upstream, `e` another branch                                                                   | `-r` rebase, `-f` fast-forward only                  |
| `P` | Push     | `u` upstream, `e` elsewhere, `t` tags                                                              | `-f` force with lease, `-h` skip hooks, `-n` dry run |
| `z` | Stash    | `z` stash, `i` index only, `a` apply, `p` pop, `d` drop                                            | `-u` untracked, `-a` all                             |
| `%` | Worktree | `Enter` visit, `c` create and visit, `n` create, `d` delete, `D` force delete, `l` lock, `p` prune |                                                      |

These run the `git` command, so your credentials, hooks, and config apply.

## Worktrees

A worktree gives a branch its own directory, which suits running one agent per
branch.

- `<prefix> + W` asks for a branch and opens a window in a new worktree for
  it. An existing local or remote branch is checked out; otherwise the branch
  starts at the pane's HEAD.
- `<prefix> + X` removes the pane's worktree and closes its panes. The branch
  is kept. It refuses the main worktree, uncommitted changes, a locked
  worktree, and panes still running a program. The worktree popup's `D` forces
  it.

Worktrees are created beside the repository as `<repo>-<branch>`. Change that
with `worktree-path`:

```toml
worktree-path = "~/worktrees/{repo}/{branch}"
```

The [session switcher](../start/first-steps.md#sessions) colors sessions by
repository, shows each window's branch, and marks branches that are ahead,
behind, or have changes.

## Pull request status

A pane on a branch pushed to GitHub, GitLab, or Gitea shows a badge with the
forge's logo, its pull request (a merge request on GitLab, as `!12`), review
status, and check counts (pipeline jobs on GitLab). Click it to open the pull
request or, if there's none, the branch.

btmux asks each forge through its CLI, so it never reads a credential. Install
the one you need and log in:

| Forge  | CLI                                         | Log in            |
| ------ | ------------------------------------------- | ----------------- |
| GitHub | [`gh`](https://cli.github.com)              | `gh auth login`   |
| GitLab | [`glab`](https://gitlab.com/gitlab-org/cli) | `glab auth login` |
| Gitea  | [`gt`](https://gitea.com/gitea/cli)         | `gt auth login`   |

Only github.com, gitlab.com, gitea.com, and the hosts you list are asked, so a
remote can't send a CLI's credentials elsewhere. List self-hosted instances,
or turn a forge off:

```toml
[github]
enabled = true
hosts = ["github.example.com"]   # GitHub Enterprise hosts to ask too

[gitlab]
hosts = ["gitlab.example.com"]

[gitea]
hosts = ["gitea.example.com"]
```

If your Gitea instance uses a custom port or serves from a subpath, list its
full base URL, such as `https://gitea.example.com:8443/git`, and use a web
remote on that URL.

Gitea can't look pull requests up by branch, so badges search the 50 most
recently updated ones.
