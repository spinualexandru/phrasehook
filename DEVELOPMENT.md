# Developing Phrasehook in Blood

## Build

Use Blood **0.0.30**, Clang **19 or newer**, Git, and Python 3. The first dependency fetch requires network access. The `just` recipes also prepare the inference runtime.

```sh
just build
just check
just test
target/blood/phrasehook gui
```

For a manual build, run `python3 tools/setup.py` and `blood pkg fetch` from the project root. Setup fetches the exact commit in `vendor/onnxrt.rev` into a separate Git cache under `target/onnxrt.git`. This lets Phrasehook and its runtime use different Git object formats. Setup prepares the library and test fixtures under `target/onnxrt`, omitting the standalone entry point. Rerun setup after changing the pin or cleaning `target/`. The root lockfile pins Blood dependencies.

### Linux

Install development packages for Wayland, xkbcommon, XCB, XCB RandR, HarfBuzz, Fontconfig, FreeType, libsystemd and libpng. Install a Vulkan loader and driver for the settings window. Capture uses `pw-cat`, `parec`, or `arecord`. Notifications use `notify-send` and playback uses `pw-play`, `paplay`, `ffplay`, or `aplay`.

On Linux x86_64 and aarch64, `tools/linux-blood` uses installed wgpu-native v29 headers and libraries when available. Otherwise, install `bubblewrap`, `curl`, and `unzip`. The wrapper downloads the checksummed renderer into `target/wgpu-native` and exposes its headers at `/usr/local/include` in a temporary mount namespace for the compiler. This requires unprivileged user namespaces. Keep the local library beside the build tree. Release packages bundle their own copy.

If user namespaces are disabled, install wgpu-native v29 in your system search paths. The Ubuntu 22.04 build image runs `packaging/setup-wgpu.sh /usr/local` and `ldconfig` as root. Setting `BLOOD_CC` selects a preconfigured compiler and skips the local renderer setup. The Linux release builds use Clang 21.

```sh
mkdir -p target/blood
tools/linux-blood build -o target/blood/phrasehook
```

### Windows

Use Clang, lld-link, the MSVC C++ Build Tools, and Windows SDK. In PowerShell, run `./tools/windows-sdk.ps1 -Arch x64`, `python tools/setup.py`, and `blood pkg fetch`. Blood builds Windows tests for x64 even on ARM64. Run `blood test --engine native --timeout 1200` in this shell.

For a native build on ARM64, open a fresh PowerShell session and run `./tools/windows-sdk.ps1 -Arch arm64`. The packaging script below selects the native target for both executables. CI runs the packaged service and installer checks on each architecture.

On ARM64, if Clang's `intrin.h` uses inline assembly for `__nop`, the build needs write access to `LLVM/lib/clang` to stage a temporary compiler alongside the installed version. It uses the equivalent ARM builtin in the copy and removes the copy when the build exits.

Microphone capture uses a Blood WASAPI/COM adapter. Control uses per-user named pipes with SID-restricted ACLs and server-identity checks. PowerShell supplies desktop toasts, WAV playback, and the tray adapter. The settings window uses Blood's `ui` and `ui.app` libraries.

## Layout

| Files under `src/` | Responsibility |
| --- | --- |
| `config`, `template`, `paths` | Strict TOML/JSON configuration, expansion, templates, discovery |
| `unicode`, `unicode_data`, `tokenizer` | Unicode 17 NFKC, unigram SentencePiece, lexicon compilation |
| `features`, `context`, `inference`, `engine` | Streaming log-mel features, context graph, Zipformer, Silero, cooldowns |
| `models`, `actions`, `capture` | Verified downloads, bounded action workers, microphone adapters |
| `control`, `daemon`, `service` | Control protocol, reload/reconnect lifecycle, login services |
| `windows`, `windows_service`, `supervisor` | Native Windows audio/control and bounded daemon restarts |
| `editor`, `gui` | Comment-aware atomic configuration editing and native settings UI |
| `tray`, `../native/tray.c` | Daemon tray controls, Windows Forms helper and Linux StatusNotifierItem |
| `cli`, `main` | CLI parsing and capability wiring |

Inference uses the CPU provider. Chinese pinyin conversion is not implemented.

## Verification

Default tests run offline once the dependencies are installed. Model and Unicode conformance tests report skips when their data paths are absent. The lint configuration permits `unwired_export` for the vendored runtime's wider library API.

Set both model paths to test real speech and voice gating. The GigaSpeech vocabulary also enables 400 SentencePiece examples and 400 keyword tokenizer examples in `tests/data/`.

```sh
PHRASEHOOK_TEST_MODELS=/path/to/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01 \
PHRASEHOOK_TEST_VAD=/path/to/silero_vad.onnx \
  tools/linux-blood test src/engine_tests.blood src/inference_tests.blood src/tokenizer_tests.blood --engine native --timeout 1200

python3 tools/smoke.py target/blood/phrasehook
python3 tools/smoke-service.py target/blood/phrasehook
xvfb-run -a python3 tools/smoke-gui.py target/blood/phrasehook
python3 tools/smoke-inference.py target/blood/phrasehook /path/to/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01
```

The Linux smoke tests isolate configuration, data, and runtime directories. They exercise reloads during model installation, service validation, log rotation, signal handling, and cleanup with substitute microphone and systemd commands. The inference test uses real audio, including a 96 kHz recording, and sends webhooks to a loopback server.

The window test needs `xvfb`, `xauth`, `python3-xlib`, `dbus-daemon`, `python3-dbus`, `python3-gi`, fonts, and a Vulkan driver such as Mesa lavapipe. It verifies an explicit startup failure without a display, opens the settings window under Xvfb, and answers its initial status request with a simulated daemon. It then runs the real daemon against a private D-Bus tray watcher to test the icon, menu actions, CLI changes, panel restart and shutdown. CI repeats this test on the packaged AppImage. The Windows service smoke test runs on a disposable GitHub-hosted runner. Verify real microphones and device switching on each OS.

Unicode tables are generated from the Unicode 17.0.0 files `UnicodeData.txt`,
`DerivedNormalizationProps.txt` and `SpecialCasing.txt`.

```sh
python3 tools/generate-unicode.py /path/to/ucd
PHRASEHOOK_NORMALIZATION_TEST=/path/to/ucd/NormalizationTest.txt \
  tools/linux-blood test src/unicode_tests.blood --engine native --timeout 1200
```

The checked-in tables make Python/UCD unnecessary at runtime. Generated source
records input checksums. Third-party notices are in `THIRD_PARTY.md`.

## Configuration and UI

All pages share one unsaved state. Save validates the result, refuses external
changes, and saves through symlinks with an atomic rename that preserves existing POSIX mode bits. Changed TOML leaves retain
comments and shorthand in neighboring fields. Rules can be added/removed without
rewriting surviving rules. Advanced JSON inputs support arbitrary action options,
variables, and additional phrasings. Revert reloads from disk.

GUI commands run in two bounded workers. The window tracks pending commands by
tag so each button can show its own progress. A status check runs every five
seconds. It updates the service summary silently and leaves notices and other
commands alone. Closing the application cancels active commands and reaps their
processes. The daemon owns the tray independently of the settings window. Linux
uses sd-bus to register with the panel and serve a D-Bus menu. Windows uses a
PowerShell helper with a pipe in each direction for state updates and clicks.
Both use the same pause and shutdown paths as the daemon controls.

## Packaging

`just dist` builds the Linux tarball and AppImage in Ubuntu 22.04. `just dist docker`
uses Docker. `packaging/build.sh` bundles the pinned renderer and fallback copies
of the desktop libraries. It prefers the system's font and keyboard libraries
so they match the installed configuration. It requires `patchelf` and the pinned
AppImage tools.
Capture/playback/notification utilities remain host dependencies.

On Windows, run `packaging/windows/build.ps1 -NoInstaller` for the zip or use
`-InstallInnoSetup` to build the installer. Blood embeds the icon and product
metadata from `package.blood`. The packaging script copies the CLI executable to
`phrasehookw.exe` and sets its PE subsystem to WINDOWS_GUI. The executable name
selects forwarding and supervision.

Install the service using the final binary path. Linux uses systemd user services.
Windows uses the current user's Run/StartupApproved registry entries. The
supervisor stops after five consecutive short failures, and logs why.

## Release checks

Update the version in `package.blood` and `src/cli.blood`, then add the release
to the AppStream metadata in `packaging/appimage/`. The settings window uses the
CLI version. The Linux smoke test checks it against the package version.

The Blood toolchain and its TLS implementation are pre-alpha. The release workflow checks Linux on x86_64 and aarch64, and builds and tests the Windows zip and installer on both architectures. Complete the native platform checks before publishing a release.
