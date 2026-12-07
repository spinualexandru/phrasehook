<p align="center">
  <img src="assets/brand/phrasehook-app-icon-dark.svg" alt="phrasehook logo" width="128" height="128">
</p>

# phrasehook

A seamless, zero-training, fully local open-vocabulary wake word engine and background service for Linux, written in Rust and shipped as a single self-contained binary.

Edit a TOML or JSON config file, define any custom wake phrases, the names your computer answers to, phonetic `may_sound_like` spellings, and run arbitrary Linux commands - no model training, no cloud APIs, no ALSA config headaches.


## Quickstart

```bash
# 1. Build and install the `phrasehook` binary (CLI, daemon and settings window) into ~/.cargo/bin
cargo install --path .

# 2. Initialize starter config (~/.config/phrasehook/config.toml) and download models (~17 MB total)
phrasehook init

# 3. Inspect expanded wake phrases, phonetic variants, and BPE tokens
phrasehook phrases

# 4. Verify microphone, models, and config
phrasehook doctor

# 5. Live microphone test (dry-run by default; add --execute to run actions)
phrasehook test

# 6. Install & start as a Linux background user service
phrasehook service install

# Once `phrasehook init` has run: edit phrases and settings, and switch the background
# service on and off, from the settings window
phrasehook gui
```

> Tip: `phrasehook service install` (and the settings window's **Run in background** switch) writes the absolute path of the binary you ran it with into the unit file. Run it from the installed binary (`~/.cargo/bin/phrasehook`), not from `target/debug`, and re-run it if you move the binary.

## AppImage

Each release ships, for x86_64 and aarch64, `phrasehook-<version>-<arch>.AppImage` and a plain `phrasehook-<version>-<arch>-unknown-linux-gnu.tar.gz` with just the binary. Both run on any distribution with glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 and later):

```bash
chmod +x phrasehook-*.AppImage
./phrasehook-*.AppImage init        # it is the whole `phrasehook` command line
./phrasehook-*.AppImage service install
```

Opened from a file manager it shows the settings window. The service unit runs the AppImage file itself, so after moving it, run `service install` again (or switch **Run in background** off and on). AppImageUpdate, Gear Lever and AppImageLauncher can update it in place. Capture, notifications and sounds use the host's `pw-cat` / `parec`, `notify-send` and players, as below.

`just dist` builds both from this checkout into `target/dist/`, inside an Ubuntu 22.04 container (podman; `just dist docker` for Docker), with `packaging/build.sh`.

To release, bump `version` in `Cargo.toml`, add a matching `<release>` entry to `packaging/appimage/io.github.spinualexandru.phrasehook.metainfo.xml`, push, and run the **Release** workflow from the Actions tab. It builds both architectures, starts them on newer distributions, and publishes the GitHub release `v<version>` on that commit with the tarballs, AppImages and `SHA256SUMS` (or a draft, if you tick the box).

## Building

Requirements:

- Rust 1.88 or newer (`cargo`) and a C++ runtime (`libstdc++`).
- Network access on the first build: the `sherpa-onnx` crate downloads its prebuilt static libraries (sherpa-onnx + ONNX Runtime), which are linked into the binary.
- For the settings window (the default `gui` feature): `libxkbcommon` and `wayland` at build time.
- At runtime: `pw-cat` (PipeWire) or `parec` (PulseAudio) for capture. Optional helpers: `notify-send` for notifications and `pw-play` / `paplay` / `aplay` for sounds.

```bash
cargo build --release          # binary at target/release/phrasehook
cargo test --workspace         # unit, config, action, daemon, engine and settings-window tests
```

The workspace has three crates:

| Crate | Path | What it holds |
| --- | --- | --- |
| `phrasehook` | `src/` | The binary and its command line; wires the other two together |
| `phrasehook-core` | `crates/phrasehook-core` | Config, phrase expansion, tokenizer, engine, models, audio, actions, the daemon and its control protocol, systemd |
| `phrasehook-gui` | `crates/phrasehook-gui` | The settings window, opened by `phrasehook gui` |

### Headless build

The settings window is the default `gui` feature. For a server or a minimal system, build without it, which leaves out the GPU and Wayland stack:

```bash
cargo install --path . --no-default-features
```

The engine and tokenizer tests use the real `gigaspeech-en` model and Silero VAD, and download them (~17 MB) into the phrasehook data directory on first run if they are not installed yet.

### Optional ALSA capture backend

Systems without `pw-cat` or `parec` can capture straight from ALSA. Build with the `alsa` feature (needs the ALSA development headers, e.g. `alsa-lib` / `libasound2-dev`) and set `audio.backend = "alsa"`:

```bash
cargo install --path . --features alsa
```

The backend is implemented with [cpal](https://crates.io/crates/cpal).

### Settings window (`phrasehook gui`)

The settings window lives in `crates/phrasehook-gui` and is built with [Rune](https://github.com/anomalyco/rune). It ships inside the `phrasehook` binary:

```bash
cargo run -- gui                  # open the window
cargo run -- gui -c other.toml    # open it over another config file
cargo test -p phrasehook-gui     # headless layout and interaction tests
cargo run -- gui --scene phrases --snap phrases.png   # render a page without a display
```

`--scene`, `--snap` and Rune's other developer flags work in debug builds only; any other argument is an error.

The **Phrases** page edits the config file the daemon reads (`~/.config/phrasehook/config.toml` or `config.json`, or `--config` / `PHRASEHOOK_CONFIG`): the agent's names and how each may sound, your template variables, and the phrase rules. Switch a rule on or off, change its phrase, and add, change or remove its command, notification, sound and webhook actions; typing `{{` in a phrase or action suggests the variables it can use. Nothing is written until you press **Save**; the running daemon then reloads the file by itself. **Revert** drops unsaved changes and reads the file again.

A save changes only what you edited: comments, key order and every setting the page doesn't show (extra phrasings, a rule's `may_sound_like`, per-rule tuning, an action's `args`, `env`, `timeout`, …) stay as they are in the file. It is refused if the result wouldn't load, or if the file changed on disk since the page read it. The page doesn't create a config; run `phrasehook init` first.

The window has no titlebar: drag it by the sidebar, resize it from its edges, and close it with Ctrl+Q. Its Wayland `app_id` / X11 class is `io.github.spinualexandru.phrasehook`, for compositor window rules.

Rune is pinned to one commit in the root `Cargo.toml`, under `[workspace.dependencies]`, and `[patch.crates-io]` in the same file repeats that commit; change them together.

## Configuration

`phrasehook` automatically loads `~/.config/phrasehook/config.toml` or `~/.config/phrasehook/config.json` (or `--config <path>` / `PHRASEHOOK_CONFIG`).

### TOML Example (`~/.config/phrasehook/config.toml`)

```toml
[engine]
model = "gigaspeech-en"   # or "zh-en" (see note below) or path to a local sherpa-onnx KWS dir
precision = "int8"
num_threads = 2
keywords_score = 1.5      # Higher = easier to trigger
keywords_threshold = 0.25 # 0.0-1.0, lower = more sensitive
cooldown = 2.0            # Per-phrase cooldown in seconds

[vad]
enabled = true
threshold = 0.45
pre_roll_ms = 400
hangover_ms = 800

[audio]
backend = "auto"          # auto | pipewire | pulse | alsa
device = "default"        # follows system default mic, or a device from `phrasehook devices`

[feedback]
# sound = "chime"         # "chime" | "ding" | "pop" | "/path/to/file.wav"; omit for silence
notify = false

[agent]
names = [
  { name = "Orchestrator", may_sound_like = ["Orchestractor", "Or ke' strator"] },
  { name = "Newton", may_sound_like = ["Newtown", "Newawn"] },
]

[[phrases]]
phrase = "Hey, {{name}}"
  [[phrases.actions]]
  type = "command"
  command = "ydotool type 'Hey, {{hostname}}'"

[[phrases]]
phrase = "Bye, {{name}}"
  [[phrases.actions]]
  type = "command"
  command = "poweroff"
```

> Note: with the `zh-en` model, every word of a phrase must be in the model's `en.phone` lexicon. Chinese phrases that need pinyin conversion are not supported.

### JSON Example (`~/.config/phrasehook/config.json`)

The JSON format uses the same keys as TOML:

```json
{
  "agent": {
    "names": [
      {
        "name": "Orchestrator",
        "may_sound_like": ["Orchestractor", "Or ke' strator"]
      },
      {
        "name": "Newton",
        "may_sound_like": ["Newtown", "Newawn"]
      }
    ]
  },
  "phrases": [
    {
      "phrase": "Hey, {{name}}",
      "actions": [
        {
          "type": "command",
          "command": "ydotool type 'Hey, {{hostname}}'"
        }
      ]
    },
    {
      "phrase": "Bye, {{name}}",
      "actions": [
        {
          "type": "command",
          "command": "poweroff"
        }
      ]
    }
  ]
}
```

### Template Variables & Action Types

The agent answers to every name in `[agent]`'s `names` list (`["Computer"]` when the config doesn't say); a name without sound-alikes can be a plain string (`names = ["Computer", "Newton"]`). A phrase that uses `{{name}}` is listened for with each of them. For a phrase only one name should answer to, write the name into it: `phrase = "Hey, Newton"`.

A phrase can use `{{name}}` and your own `vars`. Every action supports template substitution and optional filters (`|shell`, `|upper`, `|lower`):

- `{{name}}` - The agent's name that was heard (e.g. `Newton`)
- `{{phrase}}` - Canonical expanded phrase (e.g. `Hey, Newton`)
- `{{matched}}` - Exact phonetic variant heard (e.g. `Hey, Newtown`)
- `{{hostname}}`, `{{user}}`, `{{timestamp}}`
- Custom `vars` from the `[vars]` table (`{{var.key}}` or `{{key}}`)

Command actions also receive `PHRASEHOOK_NAME`, `PHRASEHOOK_PHRASE`, `PHRASEHOOK_MATCHED`, and `PHRASEHOOK_HOSTNAME` in their environment.

Supported action types:
- `command` - Run a shell command (`command = "..."`) or argv list (`args = [...]`)
- `notify` - Desktop notification via `notify-send`
- `sound` - Play a built-in synthesized chime (`"chime"`, `"ding"`, `"pop"`) or audio file
- `webhook` - Send an HTTP JSON webhook (`url`, `method`, `headers`, `payload`)

## CLI Reference

```bash
phrasehook init                 # Create starter config & download models
phrasehook phrases              # Inspect expanded phrases, variants, and tokens
phrasehook devices              # List PipeWire/PulseAudio microphones
phrasehook doctor               # Check config, mic stream, models, and service
phrasehook test                 # Live microphone tester (dry-run; --execute to run)
phrasehook test --wav clip.wav  # Offline WAV file testing
phrasehook run                  # Run daemon in foreground

phrasehook status               # Query live running daemon status
phrasehook pause / resume       # Pause or resume wake-word listening
phrasehook toggle               # Toggle pause (ideal for a WM/DE shortcut!)
phrasehook reload               # Trigger immediate config reload

phrasehook model list           # Show installed & available models
phrasehook model download       # Download models manually

phrasehook service install      # Install & enable systemd --user service
phrasehook service uninstall    # Disable & remove systemd --user service
phrasehook service start|stop|restart|status
phrasehook service logs -f      # Follow journalctl logs
```

## Why this architecture?

- **Open-Vocabulary Streaming KWS (`sherpa-onnx` Zipformer 3.3M INT8)** - Powered by the Apache-2.0 `sherpa-onnx-kws-zipformer-gigaspeech-3.3M` neural transducer (~16 MB download, ~6 MB active ONNX footprint) with built-in SentencePiece tokenization (pure Rust, no native tokenizer library needed). You can type *any* custom phrase or made-up phonetic alias (`"Orchestractor"`, `"Or ke' strator"`, `"Newawn"`) and it works immediately with zero retraining.
- **Near-Zero Idle CPU (`Silero VAD` pre-roll gating)** - Silero VAD (~640 KB ONNX) gates the KWS engine so the Zipformer transducer only runs when human speech is present, with a configurable 400 ms pre-roll ring buffer so the start of `"Hey..."` is never clipped.
- **Native PipeWire & PulseAudio Capture** - Uses `pw-cat` (PipeWire) or `parec` (PulseAudio) out of the box (with an optional direct ALSA fallback, see [Building](#building)). Automatically follows your active default microphone (e.g., `rnnoise_source`, USB mics, Bluetooth headsets), produces zero ALSA stderr spam, and auto-reconnects if PipeWire restarts.
- **Hot Reload & `systemd --user` Service** - Saving `~/.config/phrasehook/config.toml` (or `config.json`) atomically reloads wake phrases without restarting. One command installs a `systemd --user` service wired cleanly after PipeWire/PulseAudio.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in phrasehook by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
