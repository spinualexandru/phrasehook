#!/usr/bin/env bash
# Blood UI v29 headers and shared library. Default to an unprivileged project-local install.
set -euo pipefail

prefix=${1:-"$(cd "$(dirname "$0")/.." && pwd)/target/wgpu-native"}
version=v29.0.1.1
arch=$(uname -m)
case $arch in
    x86_64) digest=95a4d90c071005a98d03eab348beaa6b07e16eb00d1dcdb9f8348f75eb97ec5a ;;
    aarch64) digest=015fcdf1dbae82e614a783cc38017e5399ae0927a889fe9b69c9b664bc61b47a ;;
    *) echo "No pinned Linux renderer for $arch" >&2; exit 1 ;;
esac
if [[ -f "$prefix/lib/phrasehook-wgpu.sha256" ]] &&
   (cd "$prefix" && grep -qx "# $digest" lib/phrasehook-wgpu.sha256 &&
       sha256sum --quiet -c lib/phrasehook-wgpu.sha256); then
    exit 0
fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
url=https://github.com/gfx-rs/wgpu-native/releases/download/$version/wgpu-linux-$arch-release.zip
curl -fLsS --retry 3 "$url" -o "$stage/wgpu.zip"
echo "$digest  $stage/wgpu.zip" | sha256sum -c -
files=(include/webgpu/webgpu.h include/webgpu/wgpu.h lib/libwgpu_native.so)
unzip -q "$stage/wgpu.zip" "${files[@]}" -d "$stage"
for file in "${files[@]}"; do
    install -Dm644 "$stage/$file" "$prefix/$file"
done
(cd "$prefix" && { echo "# $digest"; sha256sum "${files[@]}"; } > lib/phrasehook-wgpu.sha256)
