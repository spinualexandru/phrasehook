//! phrasehook-gui - the settings window for the phrasehook daemon, built with Rune and opened
//! by `phrasehook gui`.

mod app;
mod config_file;
mod general;
mod icons;
mod phrases;
mod theme;
mod tray;

use std::path::PathBuf;

pub use rune::tooling::{FlagSpec, FlagValue};

/// Open the settings window over the config file at `config` (or the one `find_config_path`
/// picks) and run it until it quits. Closing the window hides it into the tray; Ctrl+Q or the
/// tray's Quit ends it. When the app already runs, bring its window forward instead.
///
/// `rune_args` are Rune's own flags, without the program name: empty for a normal window, or
/// developer flags such as `--scene phrases --snap phrases.png` to render a page headless,
/// which runs with no tray and alongside any running window. It
/// must be called from the `phrasehook` binary: turning the service on installs a unit that
/// runs that binary as the daemon.
pub fn run(config: Option<PathBuf>, rune_args: Vec<String>) {
    app::run(config, rune_args);
}

/// The developer flags Rune reads from `rune_args` in this build: none in a release build
/// without Rune's `tooling` feature.
pub fn rune_flags() -> &'static [FlagSpec] {
    rune::tooling::flags()
}
