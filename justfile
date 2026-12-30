blood := if os() == "linux" { "./tools/linux-blood" } else { "blood" }

default:
    @just --list

setup:
    python3 tools/setup.py
    blood pkg fetch

build: setup
    mkdir -p target/blood
    {{blood}} build -o target/blood/phrasehook

check: setup
    blood check
    blood lint

test: setup
    {{blood}} test --engine native --timeout 1200

start: setup
    {{blood}} run -- gui

dev: setup
    exec watchexec --restart --shell=none -- {{blood}} run -- gui

install: build
    target/blood/phrasehook service install

status: setup
    {{blood}} run -- service status

uninstall: setup
    {{blood}} run -- service uninstall

restart: setup
    {{blood}} run -- service restart

# Build the Linux tarball and AppImage on Ubuntu 22.04 with Podman or Docker.
dist engine="podman":
    {{engine}} build -f packaging/Containerfile -t phrasehook-dist-build packaging
    {{engine}} run --rm -v "$PWD:/src:Z" -w /src \
        -v phrasehook-dist-blood:/root/.cache/blood \
        phrasehook-dist-build packaging/build.sh

# Build the Windows zip and installer on Windows x86_64 or ARM64.
dist-windows *args:
    pwsh -NoProfile -File packaging/windows/build.ps1 {{args}}
