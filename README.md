<p align="center">
  <img src="assets/brand/phrasehook-app-icon-dark.svg" alt="phrasehook logo" width="128" height="128">
</p>

# phrasehook

Say a phrase, and your computer runs a command.

Phrasehook listens for wake phrases you choose, such as “Hey, Newton”, and responds with a command, notification, sound or webhook. Speech recognition runs locally on Linux and Windows without training. Audio stays on your computer. Webhooks send the data you configure to the URL you choose.

## Install

Downloads are on the [releases page](https://github.com/spinualexandru/phrasehook/releases).

**Windows 10 and 11.** Run `phrasehook-<version>-<arch>-pc-windows-msvc-setup.exe`. It needs no administrator rights, adds a Start menu shortcut for the settings window, and puts `phrasehook` on your `PATH`. There is also a `.zip` with the same programs, if you would rather place them yourself.

**Linux.** Download the AppImage and make it executable:

```bash
chmod +x phrasehook-*.AppImage
./phrasehook-*.AppImage init
```

Run the AppImage wherever this page uses `phrasehook`. Opening it from a file manager shows the settings window. It needs glibc 2.35 or newer and a microphone backend such as PipeWire, PulseAudio, or ALSA. The settings window uses Wayland or X11 and requires a working Vulkan driver. The renderer is bundled.

**From source.** Install Blood 0.0.30, Clang 19 or newer, Python 3, Git, `just`, and the [native UI dependencies](DEVELOPMENT.md#linux). From the project root on Linux, run

```bash
just build
target/blood/phrasehook gui
```

[DEVELOPMENT.md](DEVELOPMENT.md) also covers Windows builds and verification. Phrasehook uses `onnxrt-blood` for inference and Blood's native UI for settings.

## Get started

```bash
phrasehook init              # write a starter config and download the models (~17 MB)
phrasehook test              # say "Hey, Computer" and watch it being heard
phrasehook service install   # keep listening in the background, from every login
```

`phrasehook test` only shows what it hears. Add `--execute` to run the actions too.

If something doesn't work, `phrasehook doctor` checks your microphone, models and config, and says what is wrong.

## Settings window

`phrasehook gui` (or the Start menu shortcut on Windows) opens the native Blood settings window, creating a starter configuration if necessary.

- **General** shows the service status and lets you choose a microphone, speech model, and detection feedback. Open **Manage** for startup options or **Advanced settings** to tune recognition, voice activity detection, and audio capture.
- **Phrases** edits the names your computer answers to and the phrases it listens for. Expand a phrase's action count to edit what happens when you say it. **Advanced** shows phonetic aliases, additional phrases, and the full action JSON.
- **Labs** checks the saved configuration, local models, and microphone. It also shows expanded phrases and lets you edit template variables.

**Save changes** validates the configuration, detects external edits, and writes atomically. The running service picks up the change automatically. Editing individual fields preserves neighboring TOML comments and layout.

Closing Settings leaves the background service running.

## System tray

While the service is running, right-click the Phrasehook icon in the system tray:

- **Disable** pauses detection. The menu then shows **Enable** to resume it.
- **Settings** opens the configuration used by the running service.
- **Quit** stops the service and removes the icon. It leaves your start-at-login preference unchanged.

Linux needs a panel with StatusNotifierItem support. On GNOME, you may need the AppIndicator extension. The service also works without a tray.

## Configuration

Everything the settings window does, and more, lives in one file:

- Linux: `~/.config/phrasehook/config.toml`
- Windows: `%APPDATA%\phrasehook\config.toml`

Save it, and the running service reloads it. A `config.json` with the same keys works too, and `--config <path>` (or `PHRASEHOOK_CONFIG`) points at a file somewhere else.

```toml
[agent]
# The names your computer answers to, and other ways each may be heard.
names = [
  "Computer",
  { name = "Newton", may_sound_like = ["Newtown", "Newawn"] },
]

[feedback]
sound = "chime"           # "chime", "ding", "pop" or a sound file; leave out for silence
notify = false            # show a notification on every match

[[phrases]]
phrase = "Hey, {{name}}"  # listened for with each name: "Hey, Computer", "Hey, Newton"
  [[phrases.actions]]
  type = "notify"
  title = "phrasehook"
  body = "Heard '{{phrase}}'"

[[phrases]]
phrase = "Goodnight, Newton"
  [[phrases.actions]]
  type = "command"
  command = "systemctl suspend"
```

The starter config from `phrasehook init` includes the model, detection threshold and microphone settings. Run `phrasehook phrases` to see the active phrases and their pronunciations.

**High CPU while idle?** Set `num_threads = 1` under `[engine]` and enable voice activity gating, or adjust those settings on the **General** page.

**Heard wrong, or not at all?** Add the way it comes out to `may_sound_like`, spelled as it sounds. Made-up words are fine.

### Actions

| Type | What it does |
| --- | --- |
| `command` | Runs `command = "..."` in a shell (`/bin/sh` on Linux, PowerShell on Windows), or a program directly with `args = [...]` |
| `notify` | Shows a desktop notification (`title`, `body`) |
| `sound` | Plays `"chime"`, `"ding"`, `"pop"` or a sound file |
| `webhook` | Sends an HTTP request (`url`, `method`, `headers`, `payload`). Objects use JSON and strings use plain text unless you set `Content-Type` |

### Variables

Actions can use these, and so can a phrase for `{{name}}` and your own variables:

| Variable | Is |
| --- | --- |
| `{{name}}` | The name that was heard: `Newton` |
| `{{phrase}}` | The phrase as you wrote it: `Hey, Newton` |
| `{{matched}}` | What was actually heard: `Hey, Newtown` |
| `{{hostname}}`, `{{user}}`, `{{timestamp}}` | This computer, you, and the time |
| `{{key}}` | Your own, from a `[vars]` table |

Add `|upper` or `|lower` to change case. In a command, write `{{name|shell}}` so the text reaches the shell safely quoted. Commands also get `PHRASEHOOK_NAME`, `PHRASEHOOK_PHRASE`, `PHRASEHOOK_MATCHED` and `PHRASEHOOK_HOSTNAME` in their environment.

## Commands

```bash
phrasehook init                 # Write a starter config and download the models
phrasehook gui                  # Open the settings window
phrasehook doctor               # Check the config, microphone, models and service
phrasehook phrases              # Show the phrases it listens for
phrasehook devices              # List microphones
phrasehook test                 # Try your phrases live (add --execute to run actions)
phrasehook test --wav clip.wav  # Try them on a recording
phrasehook test --json          # Print one JSON object per live detection
phrasehook run                  # Listen in this terminal, until Ctrl+C
phrasehook stop                 # Stop it from another terminal

phrasehook status               # What the running service is doing
phrasehook pause / resume       # Stop and start listening
phrasehook toggle               # Flip between the two (good for a keyboard shortcut)
phrasehook reload               # Read the config again now

phrasehook service install      # Run in the background from every login
phrasehook service uninstall    # Stop doing that
phrasehook service start|stop|restart|status
phrasehook service logs -f      # Follow what the service logs

phrasehook model list           # Show installed and available models
phrasehook model download       # Download a model
```

## Good to know

**Linux**

- The background service is a `systemd --user` service.
- It records with `pw-cat` (PipeWire), `parec` (PulseAudio), or `arecord` (ALSA). The ALSA backend needs no special build.
- Sounds play through `pw-play`, `paplay`, `ffplay` or `aplay`.

**Windows**

- The first time, Windows asks whether desktop apps may use the microphone (Settings → Privacy & security → Microphone).
- The background service is a startup entry for your user. You can also switch it under Startup apps in Task Manager. If it crashes it starts again by itself.
- Models, sounds and logs are in `%LOCALAPPDATA%\phrasehook\`.
- Sound files must be WAV.
- Uninstall from Settings → Apps. It asks before deleting your settings and models.

**Both**

- The service remembers where the `phrasehook` program was when you installed it. After moving the program (or the AppImage), run `phrasehook service install` again.

## How it works

Phrasehook runs the Zipformer keyword models distributed by [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) through [onnxrt-blood](https://github.com/spinualexandru/onnxrt-blood). Feature extraction, Unicode normalization, SentencePiece tokenization, streaming decoding, Silero voice gating, and inference run in Blood on your computer.

More detail, and how to build and package phrasehook, is in [DEVELOPMENT.md](DEVELOPMENT.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in phrasehook by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
