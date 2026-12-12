#!/bin/bash
# What the agent image's own oodi server uses, which a sandbox doesn't (its
# browser and VS Code run on the host): Chromium, openvscode-server,
# Tailscale, oodi itself, and the first-boot service. Runs as root after
# provision.sh, on amd64 and arm64. Usage: provision-image.sh OODI_BINARY
set -euo pipefail

binary="${1:?usage: provision-image.sh OODI_BINARY}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
lib=/usr/local/lib/oodi

export DEBIAN_FRONTEND=noninteractive
retry() { for _ in 1 2 3 4 5 6; do "$@" && return; sleep 10; done; return 1; }
apt=(apt-get -q -o DPkg::Lock::Timeout=600)
. /etc/os-release
arch="$(dpkg --print-architecture)"

# Chromium as a deb: Ubuntu's is a snap, which can't write hidden home dirs
# such as the browser surface's profile (~/.local/state/oodi/browser).
retry add-apt-repository -y -n ppa:xtradeb/apps
# Only Chromium from the PPA, which has other apps too.
cat >/etc/apt/preferences.d/xtradeb <<'EOF'
Package: *
Pin: release o=LP-PPA-xtradeb-apps
Pin-Priority: 100

Package: chromium*
Pin: release o=LP-PPA-xtradeb-apps
Pin-Priority: 700
EOF

# Tailscale, from its own repository.
retry curl -fsSL -o /usr/share/keyrings/tailscale-archive-keyring.gpg \
    "https://pkgs.tailscale.com/stable/ubuntu/$VERSION_CODENAME.noarmor.gpg"
retry curl -fsSL -o /etc/apt/sources.list.d/tailscale.list \
    "https://pkgs.tailscale.com/stable/ubuntu/$VERSION_CODENAME.tailscale-keyring.list"

retry "${apt[@]}" update
retry "${apt[@]}" install -y chromium tailscale
# A deb, never the snap's wrapper.
[[ "$(readlink -f "$(command -v chromium)")" != /snap/* ]]
chromium --version

# openvscode-server, on PATH ([vscode] server = "openvscode-server").
if ! /usr/local/bin/openvscode-server --version >/dev/null 2>&1; then
    case "$arch" in amd64) target=x64 ;; *) target="$arch" ;; esac
    tag="$(curl -fsSL -o /dev/null -w '%{url_effective}' \
        https://github.com/gitpod-io/openvscode-server/releases/latest)"
    tag="${tag##*/}"
    tmp="$(mktemp -d)"
    retry curl -fsSL -o "$tmp/server.tar.gz" \
        "https://github.com/gitpod-io/openvscode-server/releases/download/$tag/$tag-linux-$target.tar.gz"
    rm -rf /opt/openvscode-server
    mkdir /opt/openvscode-server
    tar -xzf "$tmp/server.tar.gz" -C /opt/openvscode-server --strip-components=1
    rm -r "$tmp"
    ln -sf /opt/openvscode-server/bin/openvscode-server /usr/local/bin/openvscode-server
fi
openvscode-server --version

# oodi, where a sandbox's guest-shell looks for it (GUEST_BIN), with the
# version it was installed for (INSTALLED_FOR), so a sandbox on the image
# skips the install when versions match.
install -m 0755 "$binary" /usr/local/bin/oodi
mkdir -p "$lib"
/usr/local/bin/oodi version | awk '{print $NF}' >"$lib/installed-for"
cat "$lib/installed-for"

# Keep the kernel's NIC name (eth0). Otherwise the initramfs renames it
# (enp0s1) and brings it up, so on first boot cloud-init can't rename it to
# the eth0 Multipass's network config names, and systemd-networkd-wait-online
# waits its full 2 minutes for eth0.
cat >/etc/default/grub.d/60-oodi-ifnames.cfg <<'EOF'
GRUB_CMDLINE_LINUX="${GRUB_CMDLINE_LINUX:+$GRUB_CMDLINE_LINUX }net.ifnames=0"
EOF
update-grub

# The first-boot service and what it runs.
install -m 0755 "$here/provision.sh" "$here/install-agents.sh" "$here/firstboot.sh" "$lib/"
install -m 0644 "$here/oodi-firstboot.service" /etc/systemd/system/
install -m 0755 "$here/motd.sh" /etc/update-motd.d/90-oodi
mkdir -p /etc/oodi
systemctl enable oodi-firstboot.service

# The image's VS Code is openvscode-server (oodi defaults to `code`).
home=/home/ubuntu
if [[ ! -e "$home/.config/oodi/config.toml" ]]; then
    install -d -o ubuntu -g ubuntu "$home/.config" "$home/.config/oodi"
    install -m 0644 -o ubuntu -g ubuntu /dev/stdin "$home/.config/oodi/config.toml" <<'EOF'
# Written by the oodi agent image.
[vscode]
server = "openvscode-server"
EOF
fi
