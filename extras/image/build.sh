#!/usr/bin/env bash
# Builds the oodi agent image (agent-image.pkr.hcl): a compressed qcow2 of
# Ubuntu 26.04 with oodi, its tools, and a first-boot service.
#
#   build.sh ARCH [OODI]
#
# ARCH is amd64 or arm64. OODI is an oodi binary for that architecture or a
# release tag (default: the latest release). Needs QEMU (qemu-system-x86_64 or
# qemu-system-aarch64, and qemu-img), for arm64 its UEFI firmware
# (qemu-efi-aarch64 on Debian and Ubuntu), and Packer, which this fetches
# when it isn't on PATH. KVM (Linux) or HVF (macOS) makes it fast when ARCH
# is the host's; otherwise QEMU emulates the machine, which is several
# times slower.
#
# Writes oodi-agent-ubuntu-26.04-ARCH.qcow2 and its .sha256 to
# $OODI_IMAGE_OUT (default target/image).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
HERE="$ROOT/extras/image"
OUT="${OODI_IMAGE_OUT:-$ROOT/target/image}"
CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/oodi-image"
PACKER_VERSION=1.16.3
UBUNTU=26.04
RELEASES=https://github.com/oodi-dev/oodi/releases

die() { echo "build.sh: $*" >&2; exit 1; }

arch="${1:-}"
case "$arch" in
    amd64) machine=x86_64 qemu=qemu-system-x86_64 ;;
    arm64) machine=aarch64 qemu=qemu-system-aarch64 ;;
    *) die "usage: build.sh amd64|arm64 [OODI_BINARY|RELEASE_TAG]" ;;
esac
oodi="${2:-latest}"
name="oodi-agent-ubuntu-$UBUNTU-$arch.qcow2"

command -v "$qemu" >/dev/null || die "$qemu not found; install QEMU"
command -v qemu-img >/dev/null || die "qemu-img not found; install QEMU"
mkdir -p "$OUT" "$CACHE"

# The oodi binary: a file, else a release's asset.
if [[ -f "$oodi" ]]; then
    binary="$(cd "$(dirname "$oodi")" && pwd)/$(basename "$oodi")"
else
    path=latest/download
    [[ "$oodi" == latest ]] || path="download/$oodi"
    binary="$CACHE/oodi-$oodi-$machine"
    curl -fsSL -o "$binary.part" "$RELEASES/$path/oodi-$machine-unknown-linux-gnu" ||
        die "no oodi release $oodi for $machine"
    mv "$binary.part" "$binary"
fi

# The accelerator: the host's hypervisor when it runs this architecture.
host="$(uname -m | sed 's/arm64/aarch64/')"
accelerator=tcg
if [[ "$host" == "$machine" ]]; then
    case "$(uname -s)" in
        Linux) [[ -w /dev/kvm ]] && accelerator=kvm ;;
        Darwin) accelerator=hvf ;;
    esac
fi
[[ "$accelerator" == tcg ]] && echo "build.sh: no KVM or HVF for $arch; emulating, which is slow" >&2

# arm64 boots by UEFI.
efi=()
if [[ "$arch" == arm64 ]]; then
    share="$(dirname "$(command -v "$qemu")")/../share/qemu"
    code='' vars=''
    for pair in \
        /usr/share/AAVMF/AAVMF_CODE.fd:/usr/share/AAVMF/AAVMF_VARS.fd \
        /usr/share/qemu-efi-aarch64/QEMU_EFI.fd:/usr/share/AAVMF/AAVMF_VARS.fd \
        "$share/edk2-aarch64-code.fd:$share/edk2-arm-vars.fd"; do
        if [[ -f "${pair%%:*}" && -f "${pair#*:}" ]]; then
            code="${pair%%:*}" vars="${pair#*:}"
            break
        fi
    done
    [[ -n "$code" ]] || die "no aarch64 UEFI firmware found; install qemu-efi-aarch64"
    efi=(-var "efi_code=$code" -var "efi_vars=$vars")
fi

# Packer, when it isn't installed.
packer="$(command -v packer || true)"
if [[ -z "$packer" ]]; then
    os="$(uname -s | tr '[:upper:]' '[:lower:]')"
    case "$host" in x86_64) parch=amd64 ;; aarch64) parch=arm64 ;; *) die "no Packer for $host" ;; esac
    packer="$CACHE/packer-$PACKER_VERSION/packer"
    if [[ ! -x "$packer" ]]; then
        base="https://releases.hashicorp.com/packer/$PACKER_VERSION"
        zip="packer_${PACKER_VERSION}_${os}_$parch.zip"
        tmp="$(mktemp -d)"
        curl -fsSL -o "$tmp/$zip" "$base/$zip"
        curl -fsSL -o "$tmp/sums" "$base/packer_${PACKER_VERSION}_SHA256SUMS"
        sum="$(awk -v zip="$zip" '$2 == zip {print $1}' "$tmp/sums")"
        [[ -n "$sum" ]] || die "no checksum for $zip"
        echo "$sum  $tmp/$zip" | shasum -a 256 -c - >/dev/null || die "$zip checksum mismatch"
        mkdir -p "$(dirname "$packer")"
        unzip -qo "$tmp/$zip" packer -d "$(dirname "$packer")"
        rm -r "$tmp"
    fi
fi

base="https://cloud-images.ubuntu.com/releases/$UBUNTU/release"
build="$OUT/build-$arch"
rm -rf "$build"
export PACKER_CACHE_DIR="$CACHE/packer_cache"
export PACKER_PLUGIN_PATH="$CACHE/packer_plugins"
"$packer" init "$HERE/agent-image.pkr.hcl"
"$packer" build -force \
    -var "arch=$arch" \
    -var "base_image=$base/ubuntu-$UBUNTU-server-cloudimg-$arch.img" \
    -var "base_checksum=file:$base/SHA256SUMS" \
    -var "oodi_binary=$binary" \
    -var "output_dir=$build" \
    -var "name=$name" \
    -var "accelerator=$accelerator" \
    -var "password=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')" \
    ${efi[@]+"${efi[@]}"} \
    "$HERE/agent-image.pkr.hcl"

mv "$build/$name" "$OUT/$name"
rm -rf "$build"
(cd "$OUT" && shasum -a 256 "$name" >"$name.sha256")
qemu-img info "$OUT/$name" | grep -E 'virtual size|disk size'
ls -l "$OUT/$name"
