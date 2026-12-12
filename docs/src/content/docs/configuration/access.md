---
title: "Access tokens"
sidebar:
  order: 6
---

oodi requires an access token even on localhost. Enter it as the browser
password. The desktop app and CLI handle it automatically.

## Token files

Unless `OODI_AUTH_TOKEN` is set, oodi creates an owner-only `state.token`
beside the profile's `state.json` and prints its path at startup.

| Server                 | Default token file                      |
| ---------------------- | --------------------------------------- |
| `oodi`                | `~/.local/state/oodi/state.token`      |
| `oodi --profile NAME` | `~/.local/state/oodi/NAME/state.token` |

On Windows, `%LOCALAPPDATA%` replaces `~/.local/state`. If `XDG_STATE_HOME` is
set, it replaces either. A background service uses the same files, so you can
read its token without reading service logs.

## Rotating the token

To rotate a generated token, stop the server, delete its token file, and start
it again. Alternatively, start the server with `OODI_AUTH_TOKEN` set to at least
4 ASCII letters, digits, `-`, or `_`; this overrides the token file.

:::caution
The token gives full control of your shells and access to your files. Never
put it in a URL.
:::

The browser session uses an HttpOnly, SameSite=Strict cookie; HTTPS public URLs
use Secure cookies. See [Automation authentication](../automation/index.md#authentication)
for API, MCP, and agent-hook clients.

## Reverse proxies

Terminate HTTPS at the reverse proxy and give oodi the public address.

```sh
oodi --public-url https://terminal.example.com
```

Preserve the public `Host` header and forward WebSocket upgrades. oodi
trusts the configured addresses and ignores `X-Forwarded-*` headers for
that check. Use HTTPS to encrypt the token and terminal traffic.

To reach oodi from your other devices without a proxy, see
[Remote access](../features/remote-access.mdx).

## Team mode

Team mode lets a team share one oodi server, usually on a dedicated VM. Each
person signs in as themselves with a passkey, so the server knows who did
what.

### Trust model

Read this before you turn team mode on. Every member's shells and agents run
as the same Unix account. Members can read each other's files and processes,
type into each other's panes, and see each other's sessions. Identities keep
outsiders out and record who did what; they are not a wall between members.
Roles guard against mistakes, not malice. Invite only people you would give
your own login on that machine.

### Turning it on

Set the address members open, which passkeys are bound to, and restart oodi:

```toml
[team]
url = "https://oodi.example.com"
```

It must be an `https://` origin (`http://localhost` works for testing). oodi
allows it as an origin, as `--public-url` does; put a reverse proxy with
HTTPS in front of oodi at that address. Changing the URL later means every
member enrolls a passkey again.

Once a member has signed in, oodi refuses to start if it can't read
`config.toml` or tell whether `[team]` is still set, rather than start with
team mode off. Removing `[team]`, or the file, turns it off.

### The first admin

Until an admin can sign in, opening the team URL shows a setup page. Enter
the access token from the token file, your name, and optionally your email,
then create a passkey. You are now the first admin. After that, the token no
longer signs browsers in.

When the team URL is reached through oodi connect, the token isn't accepted
there. Run `oodi team-setup` on the server instead: it prints a setup link,
good once and for 15 minutes, that takes the token's place on the setup page.

### Signing in and out

Members sign in at the team URL with their passkey; the browser or password
manager offers the right one. The session lasts 7 days. To sign out, run
**Sign out** from the command palette (`<prefix> + :`). This ends the
session on the server, so a copy of its cookie no longer works; your other
browsers stay signed in. On a phone, use a
synced passkey, or the QR code the browser offers to use one from another
device.

### What changes

| | Outside team mode | Team mode |
| --- | --- | --- |
| Browsers | Access token (password prompt, token form, pairing links) | A member's passkey |
| CLI, REST, MCP | Access token as `Authorization: Bearer` | Unchanged, acting as an admin; shells get the token, so `oodi` in any pane does too |
| Pairing links (`/pair`) | Sign a device in | Refused |
| Upgrade and shut down over the API | Anyone signed in | Admins, and the token |
| oodi connect | Your passkeys for the machine | Members sign in there only when its address is the team URL; otherwise relayed requests are refused. The machine's own passkeys can't be enrolled, listed, or removed |

Members, their passkeys, and pending invites are kept in `state.users`
beside `state.json`, readable only by the server's account.
