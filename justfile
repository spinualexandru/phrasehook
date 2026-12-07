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

# Build target/appimage/phrasehook-<version>-<arch>.AppImage in an Ubuntu 22.04 container, so that
# it runs on any system with glibc 2.35 or newer. `just appimage docker` uses Docker instead.
appimage engine="podman":
    {{engine}} build -t phrasehook-appimage-build packaging/appimage
    {{engine}} run --rm -v "$PWD:/src:Z" -w /src \
        -v phrasehook-appimage-registry:/usr/local/cargo/registry \
        -v phrasehook-appimage-git:/usr/local/cargo/git \
        -e CARGO_TARGET_DIR=/src/target/appimage/cargo \
        phrasehook-appimage-build packaging/appimage/build.sh
