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
    clangd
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
# The GitHub CLI from GitHub's repository, as Ubuntu's lags by years.
keyring=/etc/apt/keyrings/githubcli-archive-keyring.gpg
if [[ ! -f /etc/apt/sources.list.d/github-cli.list ]]; then
    mkdir -p /etc/apt/keyrings
    retry curl -fsSL -o "$keyring" https://cli.github.com/packages/githubcli-archive-keyring.gpg
    chmod 0644 "$keyring"
    echo "deb [arch=$(dpkg --print-architecture) signed-by=$keyring] https://cli.github.com/packages stable main" \
        >/etc/apt/sources.list.d/github-cli.list
fi
# Only touch APT (and its mirrors) when something is missing.
missing=()
for package in "${packages[@]}"; do
    dpkg-query -W -f='${Status}' "$package" 2>/dev/null | grep -q 'ok installed' ||
        missing+=("$package")
done
# Ubuntu's own build of gh is replaced too.
[[ "$(dpkg-query -W -f='${Status} ${Maintainer}' gh 2>/dev/null)" == *"ok installed GitHub" ]] ||
    missing+=(gh/stable)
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

# The GitLab (glab) and Gitea (gt) CLIs for forge badges and tasks' pull
# requests, from their latest releases, checked against their checksums.
arch="$(dpkg --print-architecture)"
if ! runs glab; then
    tag="$(retry curl -fsSL https://gitlab.com/api/v4/projects/gitlab-org%2Fcli/releases/permalink/latest | jq -r .tag_name)"
    file="glab_${tag#v}_linux_$arch.tar.gz"
    base="https://gitlab.com/gitlab-org/cli/-/releases/$tag/downloads"
    tmp="$(mktemp -d)"
    retry curl -fsSL -o "$tmp/$file" "$base/$file"
    retry curl -fsSL -o "$tmp/checksums.txt" "$base/checksums.txt"
    (cd "$tmp" && grep " $file\$" checksums.txt | sha256sum -c --quiet -)
    tar -xzf "$tmp/$file" -C "$tmp" bin/glab
    install -m 0755 "$tmp/bin/glab" /usr/local/bin/glab
    rm -r "$tmp"
fi
if ! runs gt; then
    tag="$(retry curl -fsSL https://gitea.com/api/v1/repos/gitea/cli/releases/latest | jq -r .tag_name)"
    file="gitea-cli-${tag#v}-linux-$arch.xz"
    base="https://gitea.com/gitea/cli/releases/download/$tag"
    tmp="$(mktemp -d)"
    retry curl -fsSL -o "$tmp/$file" "$base/$file"
    retry curl -fsSL -o "$tmp/$file.sha256" "$base/$file.sha256"
    (cd "$tmp" && sha256sum -c --quiet "$file.sha256")
    xz -d "$tmp/$file"
    install -m 0755 "$tmp/${file%.xz}" /usr/local/bin/gt
    rm -r "$tmp"
fi

# Codex and the Node language servers, in /usr/local whatever npm's config says.
npm_packages=()
runs codex || npm_packages+=(@openai/codex)
runs typescript-language-server || npm_packages+=(typescript-language-server)
# typescript-language-server runs tsserver.js, which TypeScript 7 dropped.
[[ -f /usr/local/lib/node_modules/typescript/lib/tsserver.js ]] || npm_packages+=(typescript@6)
runs basedpyright || npm_packages+=(basedpyright)
# Servers that would start on --version are checked by file.
have() { [[ -x /usr/local/bin/$1 ]]; }
have bash-language-server || npm_packages+=(bash-language-server)
have yaml-language-server || npm_packages+=(yaml-language-server)
have vscode-json-language-server || npm_packages+=(vscode-langservers-extracted)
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

# Other language servers, from their latest GitHub releases, checked against
# the digests GitHub records. github_release REPO ASSET_REGEX prints the
# path of the downloaded asset, in a new temporary directory.
machine="$(uname -m)"
github_release() {
    local release url digest tmp
    release="$(retry curl -fsSL "https://api.github.com/repos/$1/releases/latest")" || return 1
    url="$(jq -r --arg re "$2" '[.assets[] | select(.name | test($re))][0].browser_download_url // empty' <<<"$release")"
    digest="$(jq -r --arg re "$2" '[.assets[] | select(.name | test($re))][0].digest // empty' <<<"$release")"
    [[ -n "$url" && "$digest" == sha256:* ]] || { echo "provision.sh: no $2 with a digest in $1" >&2; return 1; }
    tmp="$(mktemp -d)"
    retry curl -fsSL -o "$tmp/${url##*/}" "$url" &&
        echo "${digest#sha256:}  $tmp/${url##*/}" | sha256sum -c --quiet - >&2 &&
        echo "$tmp/${url##*/}"
}
# Unpacks a release's archive and installs one program from it.
install_from() {
    local archive dir
    archive="$(github_release "$1" "$2")"
    dir="$(dirname "$archive")"
    tar -xzf "$archive" -C "$dir"
    install -m 0755 "$(find "$dir" -type f -name "$3" | head -1)" "/usr/local/bin/$3"
    rm -r "$dir"
}
# Called outside conditionals, so errexit applies in them.
for server in just-lsp:terror/just-lsp rumdl:rvben/rumdl harper-ls:Automattic/harper; do
    name="${server%%:*}"
    have "$name" && continue
    install_from "${server#*:}" "^$name-.*$machine-unknown-linux-gnu\\.tar\\.gz\$" "$name"
done
# lua-language-server runs from its own directory, which it would log to.
if ! have lua-language-server; then
    case "$machine" in x86_64) target=x64 ;; *) target=arm64 ;; esac
    archive="$(github_release LuaLS/lua-language-server "^lua-language-server-.*-linux-$target\\.tar\\.gz\$")"
    rm -rf /opt/lua-language-server
    mkdir /opt/lua-language-server
    tar -xzf "$archive" -C /opt/lua-language-server
    rm -r "$(dirname "$archive")"
    cat >/usr/local/bin/lua-language-server <<'EOF2'
#!/bin/sh
cache="${XDG_CACHE_HOME:-$HOME/.cache}/lua-language-server"
exec /opt/lua-language-server/bin/lua-language-server \
    --logpath="$cache/log" --metapath="$cache/meta" "$@"
EOF2
    chmod 0755 /usr/local/bin/lua-language-server
fi
# taplo's latest release has no digests, so it is pinned.
if ! have taplo; then
    case "$machine" in
        x86_64) sum=8fe196b894ccf9072f98d4e1013a180306e17d244830b03986ee5e8eabeb6156 ;;
        *) sum=033681d01eec8376c3fd38fa3703c79316f5e14bb013d859943b60a07bccdcc3 ;;
    esac
    tmp="$(mktemp -d)"
    retry curl -fsSL -o "$tmp/taplo.gz" \
        "https://github.com/tamasfe/taplo/releases/download/0.10.0/taplo-linux-$machine.gz"
    echo "$sum  $tmp/taplo.gz" | sha256sum -c --quiet -
    gzip -d "$tmp/taplo.gz"
    install -m 0755 "$tmp/taplo" /usr/local/bin/taplo
    rm -r "$tmp"
fi

# Go in /usr/local/go, as go.dev documents, checked against its listed
# checksum, and gopls built with it. Go has no --version.
if ! /usr/local/bin/go version >/dev/null 2>&1; then
    case "$machine" in x86_64) goarch=amd64 ;; *) goarch=arm64 ;; esac
    release="$(retry curl -fsSL 'https://go.dev/dl/?mode=json')"
    file="$(jq -r --arg arch "$goarch" '.[0].files[] | select(.os == "linux" and .arch == $arch and .kind == "archive") | .filename' <<<"$release")"
    sum="$(jq -r --arg file "$file" '.[0].files[] | select(.filename == $file) | .sha256' <<<"$release")"
    tmp="$(mktemp -d)"
    retry curl -fsSL -o "$tmp/$file" "https://go.dev/dl/$file"
    echo "$sum  $tmp/$file" | sha256sum -c --quiet -
    rm -rf /usr/local/go
    tar -xzf "$tmp/$file" -C /usr/local
    rm -r "$tmp"
    ln -sf /usr/local/go/bin/go /usr/local/go/bin/gofmt /usr/local/bin/
fi
if ! have gopls; then
    tmp="$(mktemp -d)"
    retry env GOBIN=/usr/local/bin GOPATH="$tmp/path" GOCACHE="$tmp/cache" \
        go install golang.org/x/tools/gopls@latest
    # The module cache is read-only.
    chmod -R u+w "$tmp"
    rm -r "$tmp"
fi

# Rust through rustup, as the ubuntu user, so agents can add targets and
# install crates; rustup puts ~/.cargo/bin on bash's, zsh's, and fish's PATH.
# Minimal, as the default profile's offline docs are 1 GB. Its errors go to
# stderr; stdout ends with a page of the cc crate's build output.
# In bash, whatever its login shell is.
ubuntu=(su - ubuntu -s /bin/bash -c)
as_ubuntu() { "${ubuntu[@]}" "$1"; }
rust_components=(clippy rustfmt rust-analyzer rust-src)
if ! as_ubuntu '~/.cargo/bin/rustup --version' >/dev/null 2>&1; then
    retry timeout 900 "${ubuntu[@]}" "set -o pipefail; curl -fsSL --proto '=https' --tlsv1.2 https://sh.rustup.rs |
        sh -s -- -y --quiet --profile minimal --component $(IFS=,; echo "${rust_components[*]}") >/dev/null"
fi
# An existing rustup may lack a default toolchain or some components.
if ! as_ubuntu '~/.cargo/bin/rustc --version' >/dev/null 2>&1; then
    retry timeout 900 "${ubuntu[@]}" '~/.cargo/bin/rustup --quiet toolchain install stable --profile minimal >/dev/null'
    as_ubuntu '~/.cargo/bin/rustup --quiet default stable >/dev/null'
fi
# Installed components are named with the host (rust-src without).
host="$(as_ubuntu '~/.cargo/bin/rustc -vV' | sed -n 's/^host: //p')"
installed="$(as_ubuntu '~/.cargo/bin/rustup component list --installed')"
rust_missing=()
for component in "${rust_components[@]}"; do
    grep -qxE "$component(-$host)?" <<<"$installed" || rust_missing+=("$component")
done
if ((${#rust_missing[@]})); then
    retry timeout 900 "${ubuntu[@]}" "~/.cargo/bin/rustup --quiet component add ${rust_missing[*]} >/dev/null"
fi
as_ubuntu 'cd ~/.cargo/bin && ./cargo clippy --version && ./rustfmt --version && ./rust-analyzer --version &&
    test -d "$(./rustc --print sysroot)/lib/rustlib/src/rust/library"' >/dev/null
