#!/bin/bash
# oodi-firstboot.service on the agent image: on the first boot, installs the
# agents and oodi's user service; on every boot, prints where oodi serves
# and follows a changed address. Does nothing with
# /etc/oodi/firstboot.disabled (sandboxes, `just vm`). /etc/oodi/firstboot.env
# may set TAILSCALE_AUTHKEY (serve on the tailnet only) and
# OODI_CONNECT_INVITE (register with oodi connect).
set -uo pipefail

user=ubuntu
port=8004
lib=/usr/local/lib/oodi
state=/var/lib/oodi
say() { printf 'oodi-firstboot: %s\n' "$*"; }

if [[ -e /etc/oodi/firstboot.disabled ]]; then
    say "disabled by /etc/oodi/firstboot.disabled"
    exit 0
fi
TAILSCALE_AUTHKEY=''
OODI_CONNECT_INVITE=''
if [[ -r /etc/oodi/firstboot.env ]]; then
    set -a
    # shellcheck disable=SC1091
    . /etc/oodi/firstboot.env
    set +a
fi

uid="$(id -u "$user")" || { say "no user $user"; exit 1; }
home="$(getent passwd "$user" | cut -d: -f6)"
oodi_state="$home/.local/state/oodi"
mkdir -p "$state"
chmod 0700 "$state"

# A login shell as the user, which puts ~/.local/bin (the agents) on PATH,
# with the user manager that linger keeps running.
as_user() {
    runuser -l "$user" -c "export XDG_RUNTIME_DIR=/run/user/$uid \
        DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus; $1"
}

# Grow the root file system to a larger disk, as cloud-init does when it runs.
root="$(findmnt -no SOURCE /)"
disk="/dev/$(lsblk -no PKNAME "$root")"
partition="$(cat "/sys/class/block/${root#/dev/}/partition" 2>/dev/null)"
if [[ -n "$partition" ]] && growpart "$disk" "$partition" >/dev/null; then
    resize2fs "$root" >/dev/null 2>&1 && say "grew the root file system to fill $disk"
fi

# The image has no host keys; cloud-init makes them when it runs.
ssh-keygen -A >/dev/null && systemctl try-restart ssh.service

if [[ ! -e "$state/agents.done" ]]; then
    say "installing the agents (Claude Code, Antigravity, Grok Build)"
    bash "$lib/install-agents.sh" || say "some agents failed to install; rerun $lib/install-agents.sh"
    as_user 'oodi skill setup >/dev/null' || say "oodi skill setup failed"
    as_user 'oodi install-fish-integration >/dev/null' || true
    touch "$state/agents.done"
fi

# oodi's service runs without a login session.
loginctl enable-linger "$user"
systemctl start "user@$uid.service"

if [[ -n "$TAILSCALE_AUTHKEY" && ! -e "$state/tailscale.done" ]]; then
    say "joining the tailnet"
    for _ in 1 2 3 4 5 6; do
        tailscale up --auth-key="$TAILSCALE_AUTHKEY" --operator="$user" && break
        sleep 10
    done && touch "$state/tailscale.done"
fi

# Where oodi listens and which origins it allows: the tailnet's HTTPS URL
# (served on loopback), else every IPv4 address of the machine.
urls=()
if [[ -n "$TAILSCALE_AUTHKEY" ]]; then
    args=(--host 127.0.0.1 --port "$port" --tailscale)
    name="$(tailscale status --json 2>/dev/null | jq -r '.Self.DNSName // empty')"
    [[ -n "$name" ]] && urls+=("https://${name%.}:$port")
else
    args=(--host 0.0.0.0 --port "$port")
    for _ in $(seq 30); do
        mapfile -t addresses < <(ip -4 -o addr show scope global | awk '{split($4, a, "/"); print a[1]}')
        ((${#addresses[@]})) && break
        sleep 1
    done
    for address in "${addresses[@]}"; do
        urls+=("http://$address:$port")
        args+=(--public-url "http://$address:$port")
    done
fi

# (Re)install the service when its arguments changed (a new address), unless
# someone replaced the unit this script wrote.
unit="$home/.config/systemd/user/oodi.service"
exec_start() { grep -m1 '^ExecStart=' "$unit" 2>/dev/null; }
if [[ ! -e "$state/service" || "$(exec_start)" == "$(cat "$state/service")" ]]; then
    if [[ "$(cat "$state/args" 2>/dev/null)" != "${args[*]}" || ! -e "$unit" ]]; then
        say "starting oodi's service: oodi ${args[*]}"
        if as_user "oodi ${args[*]@Q} install >/dev/null"; then
            printf '%s' "${args[*]}" >"$state/args"
            exec_start >"$state/service"
        else
            say "oodi install failed"
        fi
    fi
fi

for _ in $(seq 60); do [[ -s "$oodi_state/state.token" ]] && break; sleep 1; done
token="$(cat "$oodi_state/state.token" 2>/dev/null)"
if [[ -z "$token" ]]; then
    say "oodi isn't running; see journalctl --user -u oodi as $user"
    exit 1
fi

if [[ -n "$OODI_CONNECT_INVITE" && ! -e "$oodi_state/state.connect" ]]; then
    say "registering with oodi connect"
    # Setting the invite agrees to Let's Encrypt's terms for the certificate.
    as_user "oodi connect --accept-acme-terms ${OODI_CONNECT_INVITE@Q}" ||
        say "oodi connect failed"
fi

# For the console's login prompt, the MOTD (motd.sh), and now.
printf '%s\n' "${urls[@]}" >"$state/urls"
banner="$(
    echo
    echo "oodi is serving at:"
    printf '  %s\n' "${urls[@]}"
    echo "  access token: $token"
    echo
)"
install -d /etc/issue.d
install -m 0600 /dev/null /etc/issue.d/oodi.issue
# agetty expands backslash escapes.
printf '%s\n\n' "${banner//\\/\\\\}" >/etc/issue.d/oodi.issue
agetty --reload 2>/dev/null || true
echo "$banner"
