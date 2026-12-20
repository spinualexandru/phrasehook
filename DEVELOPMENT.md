# Developing phrasehook

Building, testing, packaging and releasing phrasehook, and how its parts work. For installing and using it, see the [README](README.md).

## Building

Requirements:

- Rust 1.88 or newer (`cargo`) and a C++ runtime (`libstdc++`).
- Network access on the first build: the `sherpa-onnx` crate downloads its prebuilt static libraries (sherpa-onnx + ONNX Runtime), which are linked into the binary.
- For the settings window (the default `gui` feature): `libxkbcommon` and `wayland` at build time.
- At runtime on Linux: `pw-cat` (PipeWire) or `parec` (PulseAudio) for capture. Optional: a notification daemon (any desktop has one) for notifications, and `pw-play` / `paplay` / `aplay` for sounds.

```bash
cargo build --release          # binary at target/release/phrasehook
cargo install --path .         # or install it into ~/.cargo/bin
cargo test --workspace         # unit, config, action, daemon, engine and settings-window tests
```

The engine and tokenizer tests use the real `gigaspeech-en` model and Silero VAD, and download them (~17 MB) into the phrasehook data directory on first run if they are not installed yet.

`phrasehook service install` (and the settings window's **Run in background** switch) writes the absolute path of the binary you ran it with into the unit file or startup entry. Run it from the installed binary (`~/.cargo/bin/phrasehook`), not from `target/debug`, and run it again if you move the binary.

The workspace has four crates:

| Crate | Path | What it holds |
| --- | --- | --- |
| `phrasehook` | `src/` | The binary and its command line; wires the others together |
| `phrasehook-core` | `crates/phrasehook-core` | Config, phrase expansion, tokenizer, engine, models, audio, actions, the daemon and its control protocol, the background service |
| `phrasehook-gui` | `crates/phrasehook-gui` | The settings window, opened by `phrasehook gui` |
| `phrasehookw` | `crates/phrasehookw` | The Windows launcher: runs `phrasehook.exe` without a console window, and restarts a daemon that fails |

### Headless build

The settings window is the default `gui` feature. For a server or a minimal system, build without it, which leaves out the GPU and Wayland stack:

```bash
cargo install --path . --no-default-features
```

### Optional ALSA capture backend

Linux systems without `pw-cat` or `parec` can capture straight from ALSA. Build with the `alsa` feature (needs the ALSA development headers, e.g. `alsa-lib` / `libasound2-dev`) and set `audio.backend = "alsa"`:

```bash
cargo install --path . --features alsa
```

The backend is implemented with [cpal](https://crates.io/crates/cpal). Windows always captures through cpal (WASAPI) and doesn't need the feature.

### Windows

Install Rust with the MSVC build tools rustup asks for, then:

```powershell
cargo install --path .
cargo install --path crates/phrasehookw    # the launcher
```

## Settings window

The settings window lives in `crates/phrasehook-gui` and is built with [Rune](https://github.com/anomalyco/rune). It ships inside the `phrasehook` binary:

```bash
cargo run -- gui                  # open the window
cargo run -- gui -c other.toml    # open it over another config file
cargo test -p phrasehook-gui      # headless layout and interaction tests
cargo run -- gui --scene phrases --snap phrases.png   # render a page without a display
```

`--scene`, `--snap` and Rune's other developer flags work in debug builds only; any other argument is an error.

The **Phrases** page edits the config file the daemon reads (`config.toml` or `config.json`, or `--config` / `PHRASEHOOK_CONFIG`): the agent's names and how each may sound, the template variables, and the phrase rules. Typing `{{` in a phrase or action suggests the variables it can use. Nothing is written until **Save**; the running daemon then reloads the file by itself. **Revert** drops unsaved changes and reads the file again.

A save changes only what was edited: comments, key order and every setting the page doesn't show (extra phrasings, a rule's `may_sound_like`, per-rule tuning, an action's `args`, `env`, `timeout`, …) stay as they are in the file. It is refused if the result wouldn't load, or if the file changed on disk since the page read it. The page doesn't create a config; `phrasehook init` does.

The window's Wayland `app_id` / X11 class is `io.github.spinualexandru.phrasehook`, for compositor window rules.

Rune is pinned to one commit in the root `Cargo.toml`, under `[workspace.dependencies]`, and `[patch.crates-io]` in the same file repeats that commit; change them together.

## Packaging

### Linux

Each release ships, for x86_64 and aarch64, `phrasehook-<version>-<arch>.AppImage` and a plain `phrasehook-<version>-<arch>-unknown-linux-gnu.tar.gz` with just the binary. Both run on any distribution with glibc 2.35 or newer.

`just dist` builds both from this checkout into `target/dist/`, inside an Ubuntu 22.04 container (podman; `just dist docker` for Docker), with `packaging/build.sh`.

The service unit runs the AppImage file itself, so it has to be installed again after the file moves. AppImageUpdate, Gear Lever and AppImageLauncher can update the AppImage in place. Capture, sounds and notifications use the host's programs, as in a normal install.

### Windows

Releases ship two downloads for x86_64 and ARM64:

- `phrasehook-<version>-<arch>-pc-windows-msvc-setup.exe`, the installer. It installs for the user only, into `%LOCALAPPDATA%\Programs\phrasehook`. Running a newer installer upgrades in place, stopping a running daemon first and starting it again after. Uninstalling stops the daemon, closes the settings window, removes the startup entry, and asks before deleting settings and downloaded models. Unattended: `setup.exe /VERYSILENT`, and `unins000.exe /VERYSILENT` (which keeps the settings).
- `phrasehook-<version>-<arch>-pc-windows-msvc.zip`, the same two programs: `phrasehook.exe`, the whole command line, and `phrasehookw.exe`, which runs it without a console window (with no arguments, it opens the settings window). They belong side by side, in a folder on `PATH` that stays put.

`just dist-windows` builds both into `target/dist/`. The installer needs [Inno Setup](https://jrsoftware.org/isinfo.php) 6.3 or later, which `packaging/windows/build.ps1 -InstallInnoSetup` fetches into `target/tools/` (`-NoInstaller` skips the installer).

## Releasing

Bump `version` in `Cargo.toml`, add a matching `<release>` entry to `packaging/appimage/io.github.spinualexandru.phrasehook.metainfo.xml`, push, and run the **Release** workflow from the Actions tab. It builds both architectures, starts them on newer distributions, and publishes the GitHub release `v<version>` on that commit with the tarballs, AppImages and `SHA256SUMS` (or a draft, if you tick the box).

## How the Windows port differs

- **Files**: the config lives in `%APPDATA%\phrasehook\`, and models, sounds and logs in `%LOCALAPPDATA%\phrasehook\`.
- **Capture** goes through WASAPI (`audio.backend = "auto"` or `"wasapi"`). `device = "default"` follows the Windows default microphone; `phrasehook devices` lists the others.
- **Commands** run in Windows PowerShell (`powershell.exe`), and `{{var|shell}}` quotes for it. `args = [...]` runs a program directly, as on Linux.
- **Notifications** are toasts, from "phrasehook". **Sounds** play WAV files only.
- **The background service** is a startup entry for the user (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), not a Windows service, so it hears the user's microphone and shows on their desktop. It runs `phrasehookw.exe run`, which logs to `%LOCALAPPDATA%\phrasehook\logs\daemon.log` (`phrasehook service logs -f` follows it). Whether it starts at login is one setting, shared by the settings window's **Run in background** switch and the Startup apps page in Task Manager and Settings (which leave a running daemon running).
- **Restarts**: like systemd's `Restart=on-failure`, `phrasehookw.exe` starts the daemon again 3 seconds after it crashes or is ended (from Task Manager, say), and the log notes why. After 5 failures in a row, each within a minute of starting, it stops trying and says so in a message box. `phrasehook service stop` and the settings window stop the restarting too.
- **Signals**: Ctrl+C stops a foreground `phrasehook run`, as does closing its console window. There is no SIGHUP or SIGUSR1; `phrasehook reload` and `phrasehook toggle` do their work.

## Notes on behavior

- `phrasehook run` exits with code 3 when another daemon already runs; nothing restarts a daemon that exits with it.
- With the `zh-en` model, every word of a phrase must be in the model's `en.phone` lexicon. Chinese phrases that need pinyin conversion are not supported.
- `engine.model` also takes the path of a local sherpa-onnx KWS directory.
- The agent answers to every name in `[agent]`'s `names` list (`["Computer"]` when the config doesn't say). For a phrase only one name should answer to, write the name into it: `phrase = "Hey, Newton"`.

## Why this architecture?

- **Open-Vocabulary Streaming KWS (`sherpa-onnx` Zipformer 3.3M INT8)** - Powered by the Apache-2.0 `sherpa-onnx-kws-zipformer-gigaspeech-3.3M` neural transducer (~16 MB download, ~6 MB active ONNX footprint) with built-in SentencePiece tokenization (pure Rust, no native tokenizer library needed). You can type *any* custom phrase or made-up phonetic alias (`"Orchestractor"`, `"Or ke' strator"`, `"Newawn"`) and it works immediately with zero retraining.
- **Near-Zero Idle CPU (`Silero VAD` pre-roll gating)** - Silero VAD (~640 KB ONNX) gates the KWS engine so the Zipformer transducer only runs when human speech is present, with a configurable 400 ms pre-roll ring buffer so the start of `"Hey..."` is never clipped.
- **Native PipeWire & PulseAudio Capture** - Uses `pw-cat` (PipeWire) or `parec` (PulseAudio) out of the box (with an optional direct ALSA fallback, see [Building](#building)). Automatically follows your active default microphone (e.g., `rnnoise_source`, USB mics, Bluetooth headsets), produces zero ALSA stderr spam, and auto-reconnects if PipeWire restarts.
- **Hot Reload & `systemd --user` Service** - Saving `~/.config/phrasehook/config.toml` (or `config.json`) atomically reloads wake phrases without restarting. One command installs a `systemd --user` service wired cleanly after PipeWire/PulseAudio.
