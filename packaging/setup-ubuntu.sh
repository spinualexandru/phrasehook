#!/usr/bin/env bash
# Install what packaging/build.sh needs on Ubuntu 22.04, the oldest supported base: its glibc
# (2.35) is the floor for every system the release binaries run on.
# Used by the Containerfile (`just dist`) and by CI.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
    build-essential pkg-config ca-certificates curl file git python3 patchelf unzip \
    libwayland-dev libxkbcommon-dev libxcb1-dev libxcb-randr0-dev \
    libharfbuzz-dev libfontconfig1-dev libfreetype-dev libsystemd-dev libpng-dev \
    desktop-file-utils appstream zsync gnupg

if ! command -v clang-21 >/dev/null; then
    mkdir -p /etc/apt/keyrings
    curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key -o /etc/apt/keyrings/llvm.asc
    echo 'deb [signed-by=/etc/apt/keyrings/llvm.asc] https://apt.llvm.org/jammy/ llvm-toolchain-jammy-21 main' \
        > /etc/apt/sources.list.d/llvm.list
    apt-get update
    apt-get install -y --no-install-recommends clang-21 lld-21
fi
"$(dirname "$0")/setup-wgpu.sh" /usr/local
ldconfig

# Install a pinned compiler release and verify its published archive checksum.
version=0.0.30
case $(uname -m) in x86_64) host=linux-x86_64 ;; aarch64) host=linux-arm64 ;; *) exit 1 ;; esac
base=https://github.com/anomalyco/blood/releases/download/v$version
archive=blood-$version-$host.tar.gz
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
curl -fsSL "$base/$archive" -o "$dir/$archive"
curl -fsSL "$base/SHA256SUMS.txt" -o "$dir/SHA256SUMS.txt"
(cd "$dir" && grep "  $archive\$" SHA256SUMS.txt | sha256sum -c -)
mkdir -p /opt/blood
tar -xzf "$dir/$archive" -C /opt/blood
ln -sf /opt/blood/blood /usr/local/bin/blood
