#!/bin/bash
# oodi-firstboot.service on the agent image: on every boot, starts oodi's user
# service (reinstalled when the VM's address changed) and prints where it
# serves, then installs the agents until that succeeds once. Does nothing with
# /etc/oodi/firstboot.disabled (sandboxes, `just vm`). /etc/oodi/firstboot.env
# may set TAILSCALE_AUTHKEY (join the tailnet), OODI_CONNECT_INVITE
# (register with oodi connect), and OODI_PUBLIC_URLS (space-separated extra
# browser addresses, such as a forwarded port's). On the tailnet, by the key
# or a `sudo tailscale up`, oodi serves only there.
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
OODI_PUBLIC_URLS=''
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

# oodi's service runs without a login session. Its PATH comes from the
# login shell that installs it, which has ~/.local/bin (the agents) only if
# it exists.
loginctl enable-linger "$user"
systemctl start "user@$uid.service"
install -d -o "$user" -g "$user" "$home/.local" "$home/.local/bin"

if [[ -n "$TAILSCALE_AUTHKEY" && ! -e "$state/tailscale.done" ]]; then
    say "joining the tailnet"
    joined=''
    for _ in 1 2 3 4 5 6; do
        if timeout 60 tailscale up --auth-key="$TAILSCALE_AUTHKEY" --operator="$user"; then
            joined=1
            break
        fi
        sleep 10
    done
    if [[ -n "$joined" ]]; then
        touch "$state/tailscale.done"
    else
        say "couldn't join the tailnet; oodi serves on loopback only. Fix" \
            "TAILSCALE_AUTHKEY in /etc/oodi/firstboot.env and reboot"
    fi
fi

# Logged in to a tailnet, by the key or an interactive `tailscale up`.
# tailscaled is NoState or Starting until it reaches the control server and
# DERP; NeedsLogin, NeedsMachineAuth, and Stopped mean off the tailnet until
# someone acts. Anything else (no daemon, a hung CLI, still starting after
# 30 s) keeps the last binding, so a slow tailnet never opens oodi on the LAN.
tailnet=''
if [[ -n "$TAILSCALE_AUTHKEY" ]]; then
    tailnet=1
elif command -v tailscale >/dev/null; then
    backend=''
    for _ in $(seq 30); do
        backend="$(timeout 5 tailscale status --json 2>/dev/null | jq -r '.BackendState // empty' 2>/dev/null)"
        [[ -z "$backend" || "$backend" == NoState || "$backend" == Starting ]] || break
        sleep 1
    done
    case "$backend" in
    Running) tailnet=1 ;;
    NeedsLogin | NeedsMachineAuth | Stopped) ;;
    *)
        # The unit's arguments, joined by spaces, which URLs lack; `args`
        # for a VM whose unit predates `installed`.
        installed="$(cat "$state/installed" 2>/dev/null || cat "$state/args" 2>/dev/null)"
        if [[ " $installed " == *" --tailscale "* ]]; then
            say "Tailscale's state is ${backend:-unknown}; keeping oodi on the tailnet"
            tailnet=1
        fi
        ;;
    esac
    if [[ -n "$tailnet" ]]; then
        # oodi runs `tailscale serve` as the user, which needs the operator.
        timeout 10 tailscale set --operator="$user" ||
            say "couldn't make $user Tailscale's operator; oodi may not serve on the tailnet"
    fi
fi

# Where oodi listens and which origins it allows: loopback, served on the
# tailnet with --tailscale, else every IPv4 address of the machine.
lan=()
lan_urls() {
    local addresses address
    for _ in $(seq 30); do
        mapfile -t addresses < <(ip -4 -o addr show scope global | awk '{split($4, a, "/"); print a[1]}')
        ((${#addresses[@]})) && break
        sleep 1
    done
    for address in "${addresses[@]}"; do
        lan+=("http://$address:$port")
    done
}
if [[ -n "$tailnet" ]]; then
    args=(--host 127.0.0.1 --port "$port" --tailscale)
else
    args=(--host 0.0.0.0 --port "$port")
    lan_urls
    for url in "${lan[@]}"; do
        args+=(--public-url "$url")
    done
fi
# An origin oodi refuses would stop it from starting, so skip those (as
# oodi's parse_origin: no credentials, path, query, or fragment; URL
# parsers take a backslash for a slash).
origin='^https?://[^/?#@\]+/?$'
extra=()
read -ra configured <<<"$OODI_PUBLIC_URLS"
for url in "${configured[@]}"; do
    if [[ "$url" =~ $origin ]]; then
        extra+=("$url")
        args+=(--public-url "$url")
    else
        say "ignoring $url in OODI_PUBLIC_URLS: not an http(s) origin without a path"
    fi
done

# (Re)install and restart the service when its arguments changed (a new
# address), unless someone replaced the unit this script wrote: `oodi
# install` doesn't restart a running service. The arguments are recorded
# once the new server answers.
unit="$home/.config/systemd/user/oodi.service"
exec_start() { grep -m1 '^ExecStart=' "$unit" 2>/dev/null; }
changed=''
if [[ ! -e "$state/service" || "$(exec_start)" == "$(cat "$state/service")" ]]; then
    if [[ "$(cat "$state/args" 2>/dev/null)" != "${args[*]}" || ! -e "$unit" ]]; then
        say "starting oodi's service: oodi ${args[*]}"
        if as_user "oodi ${args[*]@Q} install >/dev/null"; then
            # This script's unit now, even if it fails to start.
            exec_start >"$state/service"
            # Applied ($state/args) only once the new server answers, so a
            # failed start is retried even with the last working arguments.
            printf '%s' "${args[*]}" >"$state/installed"
            rm -f "$state/args"
            if ! as_user "systemctl --user restart oodi.service"; then
                say "couldn't restart oodi's service; see journalctl --user -u oodi as $user"
                exit 1
            fi
            changed=1
        else
            say "oodi install failed"
        fi
    fi
fi

# Ready once an authenticated request gets an answer, and the record the
# CLI finds the server by is written.
info=''
for _ in $(seq 120); do
    token="$(cat "$oodi_state/state.token" 2>/dev/null)"
    if [[ -n "$token" && -e "$oodi_state/state.server" ]] &&
        info="$(curl -fsS -m 2 -H "Authorization: Bearer $token" "http://127.0.0.1:$port/api/info" 2>/dev/null)"; then
        break
    fi
    info=''
    sleep 1
done
if [[ -z "$info" ]]; then
    say "oodi didn't start; see journalctl --user -u oodi as $user"
    exit 1
fi
[[ -z "$changed" ]] || printf '%s' "${args[*]}" >"$state/args"

# Show where the server that answered serves, as someone may have replaced
# its unit: on the tailnet when it has a Tailscale status (--tailscale).
on_tailnet=''
jq -e '.tailscale' <<<"$info" >/dev/null 2>&1 && on_tailnet=1
if [[ -n "$on_tailnet" ]]; then
    lan=()
elif [[ -n "$tailnet" ]]; then
    say "oodi's service isn't run with --tailscale; showing its LAN addresses"
    lan_urls
fi
urls=("${lan[@]}")
if [[ -n "$on_tailnet" ]]; then
    # Serving once Tailscale has a certificate for the machine.
    serving=''
    for _ in $(seq 60); do
        tailscale="$(curl -fsS -m 2 -H "Authorization: Bearer $token" \
            "http://127.0.0.1:$port/api/info" 2>/dev/null | jq -c '.tailscale // empty')"
        serving="$(jq -r 'select(.state == "serving") | .url' <<<"$tailscale" 2>/dev/null)"
        [[ -n "$serving" ]] && break
        sleep 2
    done
    if [[ -n "$serving" ]]; then
        urls+=("$serving")
    else
        say "oodi isn't served on the tailnet yet: $(jq -r '.message // .state // "no status"' <<<"$tailscale" 2>/dev/null)"
        urls+=("http://127.0.0.1:$port (in the VM; not on the tailnet yet)")
    fi
fi

if [[ -n "$OODI_CONNECT_INVITE" && ! -e "$oodi_state/state.connect" ]]; then
    say "registering with oodi connect"
    # Setting the invite agrees to Let's Encrypt's terms for the certificate.
    as_user "oodi connect --accept-acme-terms ${OODI_CONNECT_INVITE@Q}" ||
        say "oodi connect failed; it's tried again at the next boot"
fi

# The extra addresses only when the running unit is this script's with
# these arguments, not one replaced or left by a failed install.
if ((${#extra[@]})); then
    if [[ "$(cat "$state/args" 2>/dev/null)" == "${args[*]}" &&
        "$(exec_start)" == "$(cat "$state/service" 2>/dev/null)" ]]; then
        urls+=("${extra[@]}")
    else
        say "oodi's service doesn't run with OODI_PUBLIC_URLS; not showing them"
    fi
fi
# No address yet (no network); a forwarded port still reaches it.
((${#urls[@]})) || urls=("http://localhost:$port (with port $port forwarded)")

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

# The agents and their oodi hooks, after oodi is up since their downloads
# can take long; retried at each boot until all succeed.
if [[ ! -e "$state/agents.done" ]]; then
    say "installing the agents (Claude Code, Antigravity, Grok Build)"
    ok=1
    bash "$lib/install-agents.sh" || { ok=''; say "some agents failed to install"; }
    as_user 'oodi skill setup >/dev/null' || { ok=''; say "oodi skill setup failed"; }
    as_user 'oodi install-fish-integration >/dev/null' || { ok=''; say "fish integration failed"; }
    if [[ -n "$ok" ]]; then
        touch "$state/agents.done"
        say "agents installed; log in to each from an oodi pane"
    else
        say "rerun at the next boot, or now: sudo systemctl restart oodi-firstboot"
        exit 1
    fi
fi
