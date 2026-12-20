default:
    echo 'Hello, world!'

start:
    cargo run -- gui

dev:
    exec watchexec --restart --shell=none -- cargo run -- gui

install:
    cargo run -- service install

status:
    cargo run -- service status

uninstall:
    cargo run -- service uninstall

restart:
    cargo run -- service restart

# Build the release tarball and AppImage into target/dist/ in an Ubuntu 22.04 container, so that
# they run on any system with glibc 2.35 or newer. `just dist docker` uses Docker instead.
dist engine="podman":
    {{engine}} build -t phrasehook-dist-build packaging
    {{engine}} run --rm -v "$PWD:/src:Z" -w /src \
        -v phrasehook-dist-registry:/usr/local/cargo/registry \
        -v phrasehook-dist-git:/usr/local/cargo/git \
        -e CARGO_TARGET_DIR=/src/target/dist/cargo \
        phrasehook-dist-build packaging/build.sh

# Build the Windows release zip and installer into target/dist/ (run on Windows, x86_64 or
# ARM64). Pass -InstallInnoSetup to fetch Inno Setup, or -NoInstaller to skip the installer.
dist-windows *args:
    pwsh -NoProfile -File packaging/windows/build.ps1 {{args}}
