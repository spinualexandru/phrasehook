#!/usr/bin/env bash
# Build the release files for this machine's architecture from this checkout, into target/dist/:
#   phrasehook-<version>-<arch>-unknown-linux-gnu.tar.gz   the binary, with the licenses and README
#   phrasehook-<version>-<arch>.AppImage                   the same binary, with desktop integration
#
# Run it on the oldest system they should start on, as the binary needs that system's glibc or
# newer: `just dist` runs it in an Ubuntu 22.04 container, and so does CI.
#
# Environment:
#   UPDATE_INFORMATION  embedded update info, e.g.
#                       "gh-releases-zsync|owner|repo|latest|phrasehook-*-x86_64.AppImage.zsync";
#                       also writes the .zsync file that AppImageUpdate reads. Unset: none.
#   SIGN_KEY            a gpg key id to sign the AppImage with. Unset: unsigned.
#   BLOOD_BIN          Blood executable (defaults to tools/linux-blood).
set -euo pipefail

APP_ID=io.github.spinualexandru.phrasehook

# Pinned packaging tools, checked against these digests.
APPIMAGETOOL_VERSION=1.9.1
RUNTIME_VERSION=20251108
arch=$(uname -m)
case $arch in
    x86_64)
        appimagetool_sha256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
        runtime_sha256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
        ;;
    aarch64)
        appimagetool_sha256=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
        runtime_sha256=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
        ;;
    *)
        echo "build.sh: no AppImage tools pinned for $arch" >&2
        exit 1
        ;;
esac

# Keep the host loader and C runtime. The Vulkan loader and drivers are loaded at runtime.
ALLOWED_LIBS='^(libc|libm|libdl|librt|libpthread|libgcc_s|libstdc\+\+|ld-linux-[a-z0-9-]+)\.so'

here=$(cd "$(dirname "$0")/appimage" && pwd)
root=$(cd "$here/../.." && pwd)
out=$root/target/dist
version=$(sed -n 's/^[[:space:]]*version: "\(.*\)"$/\1/p' "$root/package.blood" | head -n 1)
metainfo=$here/$APP_ID.metainfo.xml

if ! grep -q "<release version=\"$version\"" "$metainfo"; then
    echo "build.sh: $metainfo has no <release> entry for $version" >&2
    exit 1
fi
if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$here/$APP_ID.desktop"
fi
if command -v appstreamcli >/dev/null; then
    appstreamcli validate --no-net --explain "$metainfo"
fi

fetch() { # url sha256 dest
    if [ ! -f "$3" ] || ! echo "$2  $3" | sha256sum --check --status; then
        curl --proto '=https' --tlsv1.2 -fsSL "$1" -o "$3.part"
        echo "$2  $3.part" | sha256sum --check --quiet
        mv "$3.part" "$3"
    fi
}
mkdir -p "$out/tools"
appimagetool=$out/tools/appimagetool-$APPIMAGETOOL_VERSION-$arch.AppImage
runtime=$out/tools/runtime-$RUNTIME_VERSION-$arch
fetch "https://github.com/AppImage/appimagetool/releases/download/$APPIMAGETOOL_VERSION/appimagetool-$arch.AppImage" \
    "$appimagetool_sha256" "$appimagetool"
fetch "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_VERSION/runtime-$arch" \
    "$runtime_sha256" "$runtime"
chmod +x "$appimagetool"

python3 "$root/tools/setup.py"
mkdir -p "$root/target/blood"
"${BLOOD_BIN:-$root/tools/linux-blood}" build -o "$root/target/blood/phrasehook"
bin=$root/target/blood/phrasehook
libraries=$(ldd "$bin")
if [[ $libraries == *"not found"* || $libraries != *"libwgpu_native.so => /"* ]]; then
    echo "Missing desktop renderer or shared library. See the Linux setup in DEVELOPMENT.md." >&2
    echo "$libraries" >&2
    exit 1
fi

# Prefer the system desktop stack so Fontconfig and xkbcommon understand the
# host's font rules and compose tables. Keep the pinned renderer first, and
# ship fallback libraries for minimal systems without a full desktop.
bundle_libs() {
    local dest=$1 library name package copyright directory
    local system="/usr/lib/$arch-linux-gnu:/usr/lib64:/usr/lib"
    mkdir -p "$dest/lib/fallback" "$dest/library-licenses"
    while read -r library; do
        name=$(basename "$library")
        if [[ ! $name =~ $ALLOWED_LIBS ]]; then
            directory=$dest/lib/fallback
            if [[ $name == libwgpu_native.so ]]; then directory=$dest/lib; fi
            install -m755 "$library" "$directory/$name"
            patchelf --set-rpath "$system:\$ORIGIN" "$directory/$name"
            if command -v dpkg-query >/dev/null; then
                # ldd reports /lib sonames, while merged-/usr systems can index
                # only the resolved, versioned filename in /usr/lib.
                package=$(dpkg-query -S "$library" "$(readlink -f "$library")" 2>/dev/null |
                    head -n 1 | cut -d: -f1 || true)
                copyright=/usr/share/doc/$package/copyright
                if [ -n "$package" ] && [ -f "$copyright" ]; then
                    cp -L "$copyright" "$dest/library-licenses/$package.txt"
                fi
            fi
        fi
    done < <(printf '%s\n' "$libraries" | sed -nE 's|^.*=> (/.*) \(0x[0-9a-f]+\)$|\1|p')
    patchelf --set-rpath "\$ORIGIN/lib:$system:\$ORIGIN/lib/fallback" "$dest/phrasehook"
    test -s "$dest/lib/libwgpu_native.so"
}
glibc=$(objdump -T "$bin" | grep -o 'GLIBC_[0-9.]*' | sort -V | tail -n 1)
echo "build.sh: the binary needs ${glibc/_/ } or newer"

# Keep the platform triple in release archive names for existing installers.
tarball=phrasehook-$version-$arch-unknown-linux-gnu
rm -rf "${out:?}/$tarball" "$out/$tarball.tar.gz"
install -Dm755 "$bin" "$out/$tarball/phrasehook"
bundle_libs "$out/$tarball"
strip "$out/$tarball/phrasehook"
install -Dm644 -t "$out/$tarball" "$root/README.md" "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$root/THIRD_PARTY.md"
cp -r "$root/third-party" "$out/$tarball/"
tar -C "$out" --owner=0 --group=0 --numeric-owner -czf "$out/$tarball.tar.gz" "$tarball"
rm -rf "${out:?}/$tarball"

appdir=$out/AppDir
rm -rf "$appdir"
install -Dm755 "$bin" "$appdir/usr/bin/phrasehook"
bundle_libs "$appdir/usr/bin"
strip "$appdir/usr/bin/phrasehook"
install -Dm755 "$here/AppRun" "$appdir/AppRun"
install -Dm644 "$here/$APP_ID.desktop" "$appdir/usr/share/applications/$APP_ID.desktop"
# appimagetool reads (and validates) AppStream metadata only under the older `.appdata.xml` name.
install -Dm644 "$metainfo" "$appdir/usr/share/metainfo/$APP_ID.appdata.xml"
install -Dm644 -t "$appdir/usr/share/licenses/phrasehook" "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$root/THIRD_PARTY.md"
cp -r "$root/third-party" "$appdir/usr/share/licenses/phrasehook/"
for size in 16 32 48 64 128 256 512; do
    install -Dm644 "$root/assets/brand/icons/dark/phrasehook-$size.png" \
        "$appdir/usr/share/icons/hicolor/${size}x$size/apps/$APP_ID.png"
done
install -Dm644 "$root/assets/brand/phrasehook-app-icon-dark.svg" \
    "$appdir/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
ln -s "usr/share/applications/$APP_ID.desktop" "$appdir/$APP_ID.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$APP_ID.png" "$appdir/$APP_ID.png"
ln -s "$APP_ID.png" "$appdir/.DirIcon"

image=$out/phrasehook-$version-$arch.AppImage
args=(--runtime-file "$runtime")
if [ -n "${UPDATE_INFORMATION:-}" ]; then
    args+=(--updateinformation "$UPDATE_INFORMATION")
fi
if [ -n "${SIGN_KEY:-}" ]; then
    args+=(--sign --sign-key "$SIGN_KEY")
fi
rm -f "$image" "$image.zsync"
# Extracting instead of mounting works without FUSE, as in containers.
(cd "$out" && APPIMAGE_EXTRACT_AND_RUN=1 ARCH=$arch "$appimagetool" "${args[@]}" "$appdir" "$image")

APPIMAGE_EXTRACT_AND_RUN=1 "$image" --version
echo "build.sh: built $out/$tarball.tar.gz and $image"
