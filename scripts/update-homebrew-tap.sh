#!/usr/bin/env bash
# Write Formula/oodi.rb and Casks/oodi.rb for a GitHub release into a tap checkout,
# replacing btmux's, with renames so `brew upgrade` moves btmux installs over.
# Usage: update-homebrew-tap.sh TAP_DIR [VERSION]
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "usage: $0 TAP_DIR [VERSION]" >&2
  exit 1
fi

tap_dir="$1"
version="${2:-}"
repo="oodi-dev/oodi"

if [[ -z "$version" ]]; then
  echo "looking up the latest GitHub release"
  version="$({
    curl --fail --location --silent --show-error --retry 5 --retry-delay 20 \
      --header 'Accept: application/vnd.github+json' \
      "https://api.github.com/repos/$repo/releases/latest"
  } | sed -n 's/.*"tag_name": *"v\([^"]*\)".*/\1/p')"
fi
version="${version#v}"

if [[ -z "$version" ]]; then
  echo "error: could not determine the release version" >&2
  exit 1
fi

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT

sha256() {
  local name="$1"
  local url="https://github.com/$repo/releases/download/v$version/$name"
  echo "fetching $url" >&2
  curl --fail --location --silent --show-error --retry 5 --retry-delay 20 --output "$tmp_dir/$name" "$url"
  shasum -a 256 "$tmp_dir/$name" | cut -d' ' -f1
}

aarch64_darwin="$(sha256 oodi-aarch64-apple-darwin)"
aarch64_linux="$(sha256 oodi-aarch64-unknown-linux-gnu)"
x86_64_linux="$(sha256 oodi-x86_64-unknown-linux-gnu)"
desktop_darwin="$(sha256 oodi-desktop-aarch64-apple-darwin.zip)"

mkdir -p "$tap_dir/Formula" "$tap_dir/Casks"

cat > "$tap_dir/Formula/oodi.rb" <<EOF
class Oodi < Formula
  desc "Persistent terminal workspace for desktop, browser, and mobile"
  homepage "https://github.com/$repo"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/$repo/releases/download/v$version/oodi-aarch64-apple-darwin"
      sha256 "$aarch64_darwin"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/$repo/releases/download/v$version/oodi-aarch64-unknown-linux-gnu"
      sha256 "$aarch64_linux"
    end
    on_intel do
      url "https://github.com/$repo/releases/download/v$version/oodi-x86_64-unknown-linux-gnu"
      sha256 "$x86_64_linux"
    end
  end

  def install
    bin.install Dir["oodi-*"].first => "oodi"
  end

  def caveats
    <<~EOS
      The oodi cask installs this command too; install only one of them.
      A running background service keeps the old version until restarted:
        oodi restart
      If you installed it with an older oodi, re-run \`oodi install\` once so
      it follows future upgrades.
      Coming from btmux: its service and agent hooks stay behind. See
        https://github.com/$repo/blob/main/CHANGELOG.md
      for moving your sessions and config over.
    EOS
  end

  test do
    assert_match "Browser-based tmux", shell_output("#{bin}/oodi --help")
  end
end
EOF

cat > "$tap_dir/Casks/oodi.rb" <<EOF
cask "oodi" do
  version "$version"
  sha256 "$desktop_darwin"

  url "https://github.com/$repo/releases/download/v#{version}/oodi-desktop-aarch64-apple-darwin.zip"
  name "oodi"
  desc "Desktop client for oodi"
  homepage "https://github.com/$repo"

  depends_on arch: :arm64
  depends_on :macos

  app "oodi.app"
  binary "#{appdir}/oodi.app/Contents/MacOS/oodi"

  zap trash: [
    "~/Library/Application Support/oodi-desktop",
    "~/Library/Application Support/com.oodi-dev.desktop",
    "~/Library/Caches/oodi-desktop",
    "~/Library/Caches/com.oodi-dev.desktop",
    "~/Library/WebKit/oodi-desktop",
    "~/Library/WebKit/com.oodi-dev.desktop",
  ]
end
EOF

rm -f "$tap_dir/Formula/btmux.rb" "$tap_dir/Casks/btmux.rb"
echo '{ "btmux": "oodi" }' > "$tap_dir/formula_renames.json"
echo '{ "btmux": "oodi" }' > "$tap_dir/cask_renames.json"

echo "updated Homebrew tap to $version"
