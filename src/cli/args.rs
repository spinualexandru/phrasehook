//! Command-line argument definitions.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};

use phrasehook_core::config::ConfigFormat;

#[derive(Parser)]
#[command(
    name = "phrasehook",
    version,
    about = "Seamless local open-vocabulary wake word engine and daemon for Linux and Windows.",
    arg_required_else_help = true
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub(super) command: Command,
}

#[derive(Args)]
pub(super) struct ConfigArg {
    /// Path to config.toml or config.json.
    #[arg(short = 'c', long = "config", value_name = "PATH")]
    pub(super) config: Option<PathBuf>,
}

#[derive(Subcommand)]
pub(super) enum Command {
    /// Create starter configuration and download local wake-word models.
    Init {
        /// Config file format.
        #[arg(short = 'f', long = "format", value_enum, default_value_t = FormatArg::Toml)]
        format: FormatArg,
        /// Explicit path for the config file.
        #[arg(short = 'c', long = "config", value_name = "PATH")]
        config: Option<PathBuf>,
        /// Overwrite an existing config file.
        #[arg(long)]
        force: bool,
        /// Download default KWS + VAD models now (default).
        #[arg(long, overrides_with = "no_download")]
        download: bool,
        /// Skip downloading models.
        #[arg(long, overrides_with = "download")]
        no_download: bool,
    },
    /// Run the wake word daemon in the foreground (also used by the background service).
    Run {
        #[command(flatten)]
        config: ConfigArg,
        /// Detect wake words without executing actions.
        #[arg(long)]
        dry_run: bool,
        /// Auto-reload when config changes (default).
        #[arg(long, overrides_with = "no_hot_reload")]
        hot_reload: bool,
        /// Disable automatic config reloading.
        #[arg(long, overrides_with = "hot_reload")]
        no_hot_reload: bool,
        /// Enable debug logging.
        #[arg(short, long)]
        verbose: bool,
        /// Also append the log to this file (the Windows service logs here).
        #[arg(long, value_name = "FILE")]
        log_file: Option<PathBuf>,
    },
    /// Test wake word detection live from your microphone or from a WAV file.
    Test {
        #[command(flatten)]
        config: ConfigArg,
        /// Test against an offline WAV file instead of live microphone.
        #[arg(long, value_name = "FILE")]
        wav: Option<PathBuf>,
        /// Actually execute configured actions (default is dry-run).
        #[arg(long)]
        execute: bool,
        /// Temporarily disable Silero VAD gating during this test.
        #[arg(long)]
        no_vad: bool,
        /// Override default keyword threshold (0.0-1.0).
        #[arg(long)]
        threshold: Option<f64>,
        /// Override default keyword boost score.
        #[arg(long)]
        boost: Option<f64>,
    },
    /// Show all expanded wake phrases, phonetic variants, BPE tokens, and actions.
    Phrases {
        #[command(flatten)]
        config: ConfigArg,
    },
    /// List available microphone input sources.
    Devices,
    /// Diagnose audio, models, config, and service health.
    Doctor {
        #[command(flatten)]
        config: ConfigArg,
        /// Briefly capture audio to verify mic stream (default).
        #[arg(long, overrides_with = "no_mic_check")]
        mic_check: bool,
        /// Skip the live microphone capture probe.
        #[arg(long, overrides_with = "mic_check")]
        no_mic_check: bool,
    },
    /// Show live status of the running phrasehook daemon.
    Status,
    /// Pause wake word listening on the running daemon.
    Pause,
    /// Resume wake word listening on the running daemon.
    Resume,
    /// Toggle pause/resume on the running daemon (great for a desktop keybind!).
    Toggle,
    /// Reload configuration on the running daemon without restarting.
    Reload,
    /// Stop the running daemon cleanly.
    Stop,
    /// Manage local ONNX wake-word and VAD models.
    #[command(arg_required_else_help = true)]
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },
    /// Manage the background service (a systemd --user unit on Linux, a login startup entry
    /// on Windows).
    #[command(arg_required_else_help = true)]
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Open the settings window.
    ///
    /// A debug build also takes Rune's developer flags, such as `--scene NAME --snap FILE.png`
    /// to render a page without a display.
    #[cfg(feature = "gui")]
    Gui {
        #[command(flatten)]
        config: ConfigArg,
        /// Rune's flags as given, filled in by `Cli::try_parse_args`.
        #[arg(skip)]
        rune_args: Vec<String>,
    },
}

impl Cli {
    /// Parse the process's arguments, exiting with clap's usage error on a bad one.
    pub(super) fn parse_args() -> Self {
        Self::try_parse_args(std::env::args_os()).unwrap_or_else(|err| err.exit())
    }

    /// Parse `argv`, program name first.
    pub(super) fn try_parse_args<I, T>(argv: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let mut command = Self::command();
        #[cfg(feature = "gui")]
        {
            command = command.mut_subcommand("gui", |gui| gui.args(rune_flags::args()));
        }
        let matches = command.try_get_matches_from_mut(argv)?;
        let cli = Self::from_arg_matches(&matches).map_err(|err| err.format(&mut command))?;
        #[cfg(feature = "gui")]
        let cli = {
            let mut cli = cli;
            if let (Command::Gui { rune_args, .. }, Some(gui)) =
                (&mut cli.command, matches.subcommand_matches("gui"))
            {
                *rune_args = rune_flags::collect(gui);
            }
            cli
        };
        Ok(cli)
    }
}

/// `phrasehook gui` declares the flags Rune reads in this build, from Rune's own table, so clap
/// rejects any other instead of the window opening anyway, and hands Rune back only its own.
#[cfg(feature = "gui")]
mod rune_flags {
    use clap::{Arg, ArgAction, ArgMatches};
    use phrasehook_gui::{FlagSpec, FlagValue, rune_flags};

    fn flags() -> impl Iterator<Item = &'static FlagSpec> {
        // Clap's own `--help` answers for the subcommand.
        rune_flags().iter().filter(|flag| flag.name != "--help")
    }

    fn id(flag: &FlagSpec) -> &'static str {
        flag.name.trim_start_matches('-')
    }

    pub(super) fn args() -> impl Iterator<Item = Arg> {
        flags().filter_map(|flag| {
            let arg = Arg::new(id(flag))
                .long(id(flag))
                .help(flag.description)
                .hide(true);
            let multiple = if flag.repeatable {
                ArgAction::Append
            } else {
                ArgAction::Set
            };
            Some(match flag.value {
                FlagValue::None => arg.action(ArgAction::SetTrue),
                // Rune takes the next argument as the value, whatever it looks like.
                FlagValue::Required(name) => arg
                    .value_name(name)
                    .allow_hyphen_values(true)
                    .action(multiple),
                FlagValue::Optional(name) => arg.value_name(name).num_args(0..=1).action(multiple),
                _ => return None,
            })
        })
    }

    /// The Rune flags in `gui`'s matches, as arguments for Rune to parse again.
    pub(super) fn collect(gui: &ArgMatches) -> Vec<String> {
        let mut argv = Vec::new();
        for flag in flags() {
            if let FlagValue::None = flag.value {
                if gui.get_flag(id(flag)) {
                    argv.push(flag.name.to_owned());
                }
                continue;
            }
            // `try_`: `args` leaves out a flag whose kind of value it doesn't know.
            let occurrences = gui.try_get_occurrences::<String>(id(flag)).ok().flatten();
            for values in occurrences.into_iter().flatten() {
                argv.push(flag.name.to_owned());
                argv.extend(values.cloned());
            }
        }
        argv
    }
}

/// `--format` for `init`.
#[derive(Clone, Copy, ValueEnum)]
pub(super) enum FormatArg {
    Toml,
    Json,
}

impl From<FormatArg> for ConfigFormat {
    fn from(format: FormatArg) -> Self {
        match format {
            FormatArg::Toml => Self::Toml,
            FormatArg::Json => Self::Json,
        }
    }
}

#[derive(Subcommand)]
pub(super) enum ModelCommand {
    /// List available wake word and VAD models.
    List,
    /// Download and verify a KWS model (and Silero VAD) locally.
    Download {
        /// Model preset name ('gigaspeech-en' or 'zh-en').
        #[arg(default_value = "gigaspeech-en")]
        name: String,
        /// Also download Silero VAD model (default).
        #[arg(long, overrides_with = "no_vad")]
        vad: bool,
        /// Skip the Silero VAD model.
        #[arg(long, overrides_with = "vad")]
        no_vad: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum ServiceCommand {
    /// Install and enable the background service.
    Install {
        /// Bind service to a specific config file path.
        #[arg(short = 'c', long = "config", value_name = "PATH")]
        config: Option<PathBuf>,
        #[arg(long, overrides_with = "no_enable")]
        enable: bool,
        #[arg(long, overrides_with = "enable")]
        no_enable: bool,
        #[arg(long, overrides_with = "no_start")]
        start: bool,
        #[arg(long, overrides_with = "start")]
        no_start: bool,
    },
    /// Stop, disable, and remove the background service.
    Uninstall,
    /// Start the background service.
    Start,
    /// Stop the background service.
    Stop,
    /// Restart the background service.
    Restart,
    /// Show the background service's status.
    Status,
    /// View the background service's logs (journalctl on Linux, its log file on Windows).
    Logs {
        /// Number of log lines.
        #[arg(short = 'n', long, default_value_t = 50)]
        lines: u32,
        /// Follow live logs.
        #[arg(short, long)]
        follow: bool,
    },
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::*;

    fn parse(argv: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_args(std::iter::once("phrasehook").chain(argv.iter().copied()))
    }

    fn gui(argv: &[&str]) -> (Option<PathBuf>, Vec<String>) {
        match parse(argv).unwrap().command {
            Command::Gui { config, rune_args } => (config.config, rune_args),
            _ => panic!("not the gui command"),
        }
    }

    #[test]
    fn gui_takes_a_config() {
        assert_eq!(gui(&["gui"]), (None, vec![]));
        let config = Some(PathBuf::from("other.toml"));
        assert_eq!(
            gui(&["gui", "--config", "other.toml"]),
            (config.clone(), vec![])
        );
        assert_eq!(gui(&["gui", "-c", "other.toml"]), (config, vec![]));
    }

    #[test]
    fn gui_rejects_unknown_flags() {
        for argv in [
            &["gui", "--version"][..],
            &["gui", "--frobnicate"],
            &["gui", "stray"],
            &["gui", "--config"],
        ] {
            assert!(parse(argv).is_err(), "{argv:?} parsed");
        }
    }

    #[test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "Rune reads its flags only in debug builds"
    )]
    fn gui_forwards_rune_flags() {
        let (config, rune_args) = gui(&[
            "gui",
            "--scene",
            "phrases",
            "-c",
            "other.toml",
            "--snap",
            "phrases.png",
        ]);
        assert_eq!(config, Some(PathBuf::from("other.toml")));
        assert_eq!(rune_args, ["--snap", "phrases.png", "--scene", "phrases"]);

        // Switches, repeated flags and values that start with a hyphen.
        let (_, rune_args) = gui(&[
            "gui",
            "--list-scenes",
            "--at",
            "-1",
            "--crop",
            "a",
            "--crop",
            "b",
        ]);
        assert_eq!(
            rune_args,
            ["--list-scenes", "--at", "-1", "--crop", "a", "--crop", "b"]
        );
        assert!(parse(&["gui", "--scene"]).is_err());
    }
}
