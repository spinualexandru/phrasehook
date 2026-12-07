#!/usr/bin/env bash
# Install what packaging/appimage/build.sh needs on Ubuntu 22.04, the AppImage's oldest
# supported base: its glibc (2.35) is the floor for every system the AppImage runs on.
# Used by the Containerfile (`just appimage`) and by CI.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
    build-essential pkg-config ca-certificates curl file git \
    libwayland-dev libxkbcommon-dev \
    desktop-file-utils appstream zsync gnupg

if ! command -v cargo >/dev/null; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
        sh -s -- -y --profile minimal --default-toolchain "${RUST_TOOLCHAIN:-stable}"
fi
