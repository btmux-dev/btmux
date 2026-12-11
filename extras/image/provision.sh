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
packages=(
    build-essential
    ca-certificates
    curl
    fd-find
    fish
    fzf
    git
    jq
    lsof
    nodejs
    npm
    pkg-config
    ripgrep
    unzip
    zsh
)
# Only touch APT (and its mirrors) when something is missing.
missing=()
for package in "${packages[@]}"; do
    dpkg-query -W -f='${Status}' "$package" 2>/dev/null | grep -q 'ok installed' ||
        missing+=("$package")
done
if ((${#missing[@]})); then
    retry "${apt[@]}" update
    retry "${apt[@]}" install -y "${missing[@]}"
fi
# Ubuntu names it fdfind, as another package had the name.
ln -sf /usr/bin/fdfind /usr/local/bin/fd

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

# Everything below goes to /usr/local/bin, on every user's PATH, so the
# ubuntu user and `multipass exec` login shells find it.
runs() { /usr/local/bin/"$1" --version >/dev/null 2>&1; }

# Bun.
if ! runs bun; then
    case "$(uname -m)" in
        x86_64) target=x64 && { grep -q avx2 /proc/cpuinfo || target=x64-baseline; } ;;
        *) target=aarch64 ;;
    esac
    tmp="$(mktemp -d)"
    retry curl -fsSL -o "$tmp/bun.zip" \
        "https://github.com/oven-sh/bun/releases/latest/download/bun-linux-$target.zip"
    unzip -q "$tmp/bun.zip" -d "$tmp"
    install -m 0755 "$tmp/bun-linux-$target/bun" /usr/local/bin/bun
    rm -r "$tmp"
fi
ln -sf bun /usr/local/bin/bunx

# Codex and the Node language servers, in /usr/local whatever npm's config says.
npm_packages=()
runs codex || npm_packages+=(@openai/codex)
runs typescript-language-server || npm_packages+=(typescript-language-server)
# typescript-language-server runs tsserver.js, which TypeScript 7 dropped.
[[ -f /usr/local/lib/node_modules/typescript/lib/tsserver.js ]] || npm_packages+=(typescript@6)
runs basedpyright || npm_packages+=(basedpyright)
if ((${#npm_packages[@]})); then
    retry timeout 600 npm install -g --prefix /usr/local --no-fund --no-audit "${npm_packages[@]}"
fi

# ty and ruff, from Astral's installers, without their updater or PATH edits.
for tool in ty ruff; do
    runs "$tool" && continue
    upper="${tool^^}"
    retry env "${upper}_UNMANAGED_INSTALL=/usr/local/bin" \
        bash -c "set -o pipefail; curl -fsSL https://astral.sh/$tool/install.sh | sh"
done
