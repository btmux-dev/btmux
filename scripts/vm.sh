#!/usr/bin/env bash
# Linux VM (Multipass) running oodi as a user service, reachable from the host.
set -euo pipefail

VM="${OODI_VM:-oodi}"
IMAGE="${OODI_VM_IMAGE:-26.04}"
CPUS="${OODI_VM_CPUS:-4}"
MEMORY="${OODI_VM_MEMORY:-8G}"
DISK="${OODI_VM_DISK:-40G}"
PORT="${OODI_VM_PORT:-8004}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STATE_DIR=/home/ubuntu/.local/state/oodi

usage() {
    cat <<EOF
usage: $0 <command> [args]

  up              create (or start) the VM
  deploy          build this working tree in the VM and (re)start oodi
  release [TAG]   install a release binary (default: latest) and (re)start oodi
  info            print the URL and access token
  cloud-init      print the cloud-init \`up\` launches with
  shell           open a shell in the VM
  stop            stop the VM
  delete          delete and purge the VM

Environment: OODI_VM ($VM), OODI_VM_IMAGE ($IMAGE), OODI_VM_CPUS ($CPUS),
OODI_VM_MEMORY ($MEMORY), OODI_VM_DISK ($DISK), OODI_VM_PORT ($PORT).
EOF
}

# Not a login shell: ~/.bash_logout turns `set -e; exit 0` into status 1.
vsh() { multipass exec "$VM" -- bash -c ". /etc/profile.d/oodi-vm.sh; $1"; }

vm_state() { multipass info "$VM" 2>/dev/null | awk '/^State:/ {print $2}'; }

vm_ip() { multipass info "$VM" | awk '/^IPv4:/ {print $2; exit}'; }

# A write_files entry for stdin, base64 so YAML indentation can't break it.
write_file() {
    local data
    data="$(base64)" || return 1
    printf '  - path: %s\n    permissions: "%s"\n    encoding: b64\n    content: %s\n' \
        "$1" "$2" "${data//$'\n'/}"
}

# The shared provisioning (extras/image), plus what only this VM wants.
cloud_init() {
    local lib=/usr/local/lib/oodi
    echo '#cloud-config'
    echo 'write_files:'
    write_file "$lib/provision.sh" 0755 <"$ROOT/extras/image/provision.sh" || return 1
    write_file "$lib/install-agents.sh" 0755 <"$ROOT/extras/image/install-agents.sh" || return 1
    # On the agent image, `deploy` and `release` run oodi, not its first boot.
    write_file /etc/oodi/firstboot.disabled 0644 <<<'Run by just vm.' || return 1
    write_file /etc/profile.d/oodi-vm.sh 0644 <<'EOF' || return 1
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.bun/bin:$PATH"
EOF
    # runcmd is one sh script, which otherwise goes on after a failure.
    cat <<EOF
runcmd:
  - set -e
  - bash $lib/provision.sh
  # Run the oodi user service without an SSH session.
  - loginctl enable-linger ubuntu
  # Git repo for demos to work in.
  - su - ubuntu -c 'git clone --quiet https://github.com/oodi-dev/oodi.git ~/oodi'
  - bash $lib/install-agents.sh
EOF
}

up() {
    local config
    case "$(vm_state)" in
        "")
            config="$(cloud_init)" || { echo "can't generate the cloud-init" >&2; exit 1; }
            multipass launch "$IMAGE" --name "$VM" --cpus "$CPUS" --memory "$MEMORY" \
                --disk "$DISK" --cloud-init - --timeout 1800 <<<"$config"
            ;;
        Running) ;;
        *) multipass start "$VM" ;;
    esac
    # SSH can briefly fail right after launch or start.
    for _ in $(seq 30); do multipass exec "$VM" -- true 2>/dev/null && break; sleep 2; done
    # Status 2 is done with recoverable errors, such as Multipass's
    # interface rename on 26.04.
    vsh 'cloud-init status --wait >/dev/null; s=$?; [ $s -eq 0 ] || [ $s -eq 2 ]' || {
        echo "cloud-init failed; see /var/log/cloud-init-output.log in the VM" >&2
        exit 1
    }
}

# Install or upgrade the service. Reinstalls when the VM's address changed.
start_service() {
    local url
    url="http://$(vm_ip):$PORT"
    vsh "set -e
        unit=~/.config/systemd/user/oodi.service
        if systemctl --user is-active --quiet oodi && grep -qF -- '$url' \"\$unit\"; then
            oodi upgrade || oodi restart
        else
            oodi --host 0.0.0.0 --port $PORT --public-url $url install
        fi
        for _ in \$(seq 50); do [ -s $STATE_DIR/state.token ] && exit 0; sleep 0.2; done
        echo 'oodi did not start; see journalctl --user -u oodi' >&2
        exit 1"
    info
}

deploy() {
    up
    local tarball
    tarball="$(mktemp "${TMPDIR:-/tmp}/oodi-src.XXXXXX")"
    # Tracked and untracked files, minus ignored ones and deleted ones.
    git -C "$ROOT" ls-files -z -co --exclude-standard --deduplicate |
        (cd "$ROOT" && while IFS= read -r -d '' f; do
            if [[ -e "$f" && "$f" != *.mp4 ]]; then printf '%s\0' "$f"; fi
        done) |
        COPYFILE_DISABLE=1 tar -C "$ROOT" --null -T - -czf "$tarball"
    multipass transfer "$tarball" "$VM:/home/ubuntu/oodi-src.tar.gz"
    rm -f "$tarball"
    vsh 'set -e
        command -v cargo >/dev/null || curl -fsSL https://sh.rustup.rs |
            sh -s -- -y --profile minimal --default-toolchain none --no-modify-path
        command -v bun >/dev/null || curl -fsSL https://bun.sh/install | bash >/dev/null
        mkdir -p ~/oodi-src && cd ~/oodi-src
        find . -mindepth 1 -maxdepth 1 ! -name target -exec rm -rf {} +
        tar -xzf ~/oodi-src.tar.gz && rm ~/oodi-src.tar.gz
        rustup toolchain install
        (cd frontend && bun install --frozen-lockfile)
        cargo build --release
        mkdir -p ~/.local/bin
        cp target/release/oodi ~/.local/bin/oodi.new && mv ~/.local/bin/oodi.new ~/.local/bin/oodi'
    start_service
}

release() {
    up
    local path=latest/download
    [[ -n "${1:-}" ]] && path="download/$1"
    vsh "set -e
        mkdir -p ~/.local/bin
        curl -fsSL https://github.com/oodi-dev/oodi/releases/$path/oodi-\$(uname -m)-unknown-linux-gnu \
            -o ~/.local/bin/oodi.new
        chmod +x ~/.local/bin/oodi.new && mv ~/.local/bin/oodi.new ~/.local/bin/oodi
        oodi version"
    start_service
}

token() { multipass exec "$VM" -- cat "$STATE_DIR/state.token"; }

info() {
    echo
    echo "oodi:    http://$(vm_ip):$PORT"
    echo "username: oodi"
    echo "token:    $(token)"
}

case "${1:-}" in
    up) up ;;
    deploy) deploy ;;
    release) release "${2:-}" ;;
    info) info ;;
    cloud-init) cloud_init || exit 1 ;;
    shell) multipass shell "$VM" ;;
    stop) multipass stop "$VM" ;;
    delete) multipass delete --purge "$VM" ;;
    *) usage; exit 1 ;;
esac
