<p align="center">
  <img src="assets/brand/phrasehook-app-icon-dark.svg" alt="phrasehook logo" width="128" height="128">
</p>

# phrasehook

Say a phrase, and your computer runs a command.

phrasehook listens for wake phrases you choose ("Hey, Newton") and answers with a command, a notification, a sound or a webhook. It runs entirely on your own machine, on Linux and Windows: nothing to train, and nothing sent to the cloud.

## Install

Downloads are on the [releases page](https://github.com/spinualexandru/phrasehook/releases).

**Windows 10 and 11.** Run `phrasehook-<version>-<arch>-pc-windows-msvc-setup.exe`. It needs no administrator rights, adds a Start menu shortcut for the settings window, and puts `phrasehook` on your `PATH`. There is also a `.zip` with the same programs, if you would rather place them yourself.

**Linux.** Download the AppImage and make it executable:

```bash
chmod +x phrasehook-*.AppImage
./phrasehook-*.AppImage init
```

The AppImage is the whole `phrasehook` command: wherever this page says `phrasehook`, run the file instead. Opened from a file manager, it shows the settings window. It needs PipeWire or PulseAudio, and glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 and later).

**From source.** `cargo install --path .`; see [DEVELOPMENT.md](DEVELOPMENT.md).

## Get started

```bash
phrasehook init              # write a starter config and download the models (~17 MB)
phrasehook test              # say "Hey, Computer" and watch it being heard
phrasehook service install   # keep listening in the background, from every login
```

`phrasehook test` only shows what it hears. Add `--execute` to run the actions too.

If something doesn't work, `phrasehook doctor` checks your microphone, models and config, and says what is wrong.

## Settings window

`phrasehook gui` (or the Start menu shortcut on Windows) opens the settings window. Run `phrasehook init` once before using it.

- **General** switches the background service on and off (**Run in background**).
- **Phrases** edits the names your computer answers to, your phrases, and what each one does. Press **Save**, and the running service picks up the change by itself.

Saving changes only what you edited: comments and settings the window doesn't show stay as they are in the file.

The window has no title bar. Drag it by the sidebar, and resize it from its edges. Ctrl+W closes it into the tray, and Ctrl+Q quits.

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

The starter config from `phrasehook init` explains the other settings in its comments: the model, how sensitive it is, and which microphone it uses. `phrasehook phrases` shows every phrase phrasehook is listening for.

**High CPU while idle?** Older starter configs set `num_threads = 2` under `[engine]`. Set it to `1` (the new default) or choose **General → Engine → Advanced → Threads** in the settings window. Extra model threads can spend CPU time waiting for audio.

**Heard wrong, or not at all?** Add the way it comes out to `may_sound_like`, spelled as it sounds. Made-up words are fine.

### Actions

| Type | What it does |
| --- | --- |
| `command` | Runs `command = "..."` in a shell (`/bin/sh` on Linux, PowerShell on Windows), or a program directly with `args = [...]` |
| `notify` | Shows a desktop notification (`title`, `body`) |
| `sound` | Plays `"chime"`, `"ding"`, `"pop"` or a sound file |
| `webhook` | Sends an HTTP request with a JSON body (`url`, `method`, `headers`, `payload`) |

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
- It records with `pw-cat` (PipeWire) or `parec` (PulseAudio), and follows your default microphone. Without either, see the ALSA build in [DEVELOPMENT.md](DEVELOPMENT.md).
- Sounds play through `pw-play`, `paplay` or `aplay`.

**Windows**

- The first time, Windows asks whether desktop apps may use the microphone (Settings → Privacy & security → Microphone).
- The background service is a startup entry for your user. You can also switch it under Startup apps in Task Manager. If it crashes it starts again by itself.
- Models, sounds and logs are in `%LOCALAPPDATA%\phrasehook\`.
- Sound files must be WAV.
- Uninstall from Settings → Apps. It asks before deleting your settings and models.

**Both**

- The service remembers where the `phrasehook` program was when you installed it. After moving the program (or the AppImage), run `phrasehook service install` again.

## How it works

phrasehook spots your phrases with a small speech model ([sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)) that understands words it was never trained on, which is why any phrase or made-up name works straight away. A second, tiny model notices when someone is speaking, so the first one only runs then and phrasehook uses almost no CPU in a quiet room. Both run on your computer.

More detail, and how to build and package phrasehook, is in [DEVELOPMENT.md](DEVELOPMENT.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in phrasehook by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
