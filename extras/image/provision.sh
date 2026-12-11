#!/bin/bash
# Tools for agent VMs: `just vm`, sandboxed sessions, and the agent image.
# Runs as root, any number of times, on amd64 and arm64.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive

# DNS can fail early in the first boot, so retry.
retry() { for _ in 1 2 3 4 5 6; do "$@" && return; sleep 10; done; return 1; }

# Wait for the dpkg lock, which unattended-upgrades may hold on first boot,
# as cloud-init's packages module did.
apt=(apt-get -q -o DPkg::Lock::Timeout=600)
retry "${apt[@]}" update
retry "${apt[@]}" install -y \
    build-essential \
    ca-certificates \
    curl \
    fish \
    git \
    jq \
    nodejs \
    npm \
    pkg-config \
    ripgrep \
    unzip \
    zsh

# Neovim 0.12+ for the built-in editor (distro packages lag).
nvim_ok() {
    local version
    version="$(/usr/local/bin/nvim --version 2>/dev/null | sed -n '1s/^NVIM v\([0-9]*\)\.\([0-9]*\).*/\1 \2/p')"
    [[ -n "$version" ]] && read -r major minor <<<"$version" && ((major > 0 || minor >= 12))
}
if ! nvim_ok; then
    arch="$(uname -m | sed 's/aarch64/arm64/')"
    tmp="$(mktemp -d)"
    retry curl -fsSL -o "$tmp/nvim.tar.gz" \
        "https://github.com/neovim/neovim/releases/latest/download/nvim-linux-$arch.tar.gz"
    rm -rf "/opt/nvim-linux-$arch"
    tar -xzf "$tmp/nvim.tar.gz" -C /opt
    rm -r "$tmp"
    ln -sf "/opt/nvim-linux-$arch/bin/nvim" /usr/local/bin/nvim
fi
