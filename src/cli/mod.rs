//! Command-line interface for phrasehook.

mod args;
mod control;
mod doctor;
mod init;
mod inspect;
mod logging;
mod model;
mod service;
mod test;
mod ui;

use std::path::PathBuf;

use anyhow::Result;
use console::style;

use args::{Cli, Command, ModelCommand};
use logging::Format;
use ui::{Exit, fail};

use phrasehook_core::daemon::{DaemonOptions, WakeWordDaemon};

/// `phrasehook run`: run the daemon in the foreground until it is stopped.
fn run_daemon(config: Option<PathBuf>, dry_run: bool, hot_reload: bool) -> Result<()> {
    let daemon = WakeWordDaemon::new(DaemonOptions {
        config_path: config,
        hot_reload,
        dry_run,
        ..Default::default()
    })
    .map_err(|err| fail("Startup failed:", format!("{err:#}")))?;

    daemon.run()
}

fn dispatch(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Init {
            format,
            config,
            force,
            no_download,
            ..
        } => init::run(format.into(), config, force, !no_download),
        Command::Run {
            config,
            dry_run,
            no_hot_reload,
            ..
        } => run_daemon(config.config, dry_run, !no_hot_reload),
        Command::Test {
            config,
            wav,
            execute,
            no_vad,
            threshold,
            boost,
        } => test::run(config.config, wav, execute, no_vad, threshold, boost),
        Command::Phrases { config } => inspect::phrases(config.config),
        Command::Devices => inspect::devices(),
        Command::Doctor {
            config,
            no_mic_check,
            ..
        } => doctor::run(config.config, !no_mic_check),
        Command::Status => control::status(),
        Command::Pause => control::pause(),
        Command::Resume => control::resume(),
        Command::Toggle => control::toggle(),
        Command::Reload => control::reload(),
        Command::Stop => control::stop(),
        Command::Model { command } => match command {
            ModelCommand::List => model::list(),
            ModelCommand::Download { name, no_vad, .. } => model::download(&name, !no_vad),
        },
        Command::Service { command } => service::run(command),
        #[cfg(feature = "gui")]
        Command::Gui { config, rune_args } => {
            phrasehook_gui::run(config.config, rune_args);
            Ok(())
        }
    }
}

/// Let a one-shot command exit quietly when its output pipe closes
/// (`phrasehook phrases | head`) instead of panicking on the failed write.
fn restore_default_sigpipe() {
    // SAFETY: changing a signal disposition before any other thread exists.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

/// Parse arguments, run the selected command, and return the process exit code.
pub fn main() -> i32 {
    let cli = Cli::parse_args();
    match &cli.command {
        // The daemon keeps SIGPIPE ignored: losing its log pipe must not kill it.
        Command::Run { verbose, .. } => logging::configure_logging(Format::Daemon, *verbose),
        // So does the window: Rune's clipboard and drag-and-drop writers expect EPIPE when the
        // other side hangs up.
        #[cfg(feature = "gui")]
        Command::Gui { .. } => logging::configure_logging(Format::Tagged, false),
        _ => {
            restore_default_sigpipe();
            logging::configure_logging(Format::Bare, false);
        }
    }

    match dispatch(cli) {
        Ok(()) => 0,
        Err(err) => match err.downcast_ref::<Exit>() {
            Some(Exit(code)) => *code,
            None => {
                eprintln!("{} {err:#}", style("Error:").red().for_stderr());
                1
            }
        },
    }
}
