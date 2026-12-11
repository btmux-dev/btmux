---
title: "Profiles and persistence"
sidebar:
  order: 5
---

## What is saved

oodi saves its sessions, windows, pane layouts, names, and each pane's
directory to a state file:

```text
~/.local/state/oodi/state.json
```

The state file follows `$XDG_STATE_HOME`. After a restart, panes start fresh
shells in their saved directories.
[`oodi upgrade`](../internals/upgrade.md) preserves running programs and
scrollback.

## Profiles

A profile is a separate server with its own sessions, state file, and
[access token](access.md#token-files):

```sh
oodi --profile work --port 8005
oodi --profile personal --port 8006
```

A profile's files are in `~/.local/state/oodi/<profile>/`. Only one server
can run a profile at a time.
