//! Stderr logger: timestamped lines for the daemon, tagged lines for the settings window, bare
//! messages for one-shot commands.

/// How each log line reads.
#[derive(Clone, Copy)]
pub(super) enum Format {
    /// `HH:MM:SS [LEVEL] message`, at INFO and above.
    Daemon,
    /// `[LEVEL target] message`, at WARN and above: the window's lines come mostly from the
    /// crates under it (wgpu, winit), and the target says which.
    #[cfg(feature = "gui")]
    Tagged,
    /// Just the message, at WARN and above.
    Bare,
}

struct StderrLogger {
    format: Format,
    level: log::LevelFilter,
}

fn level_name(level: log::Level) -> &'static str {
    match level {
        log::Level::Error => "ERROR",
        log::Level::Warn => "WARN",
        log::Level::Info => "INFO",
        log::Level::Debug | log::Level::Trace => "DEBUG",
    }
}

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        // Third-party crates only get a voice at INFO and above.
        metadata.level() <= self.level
            && (metadata.level() <= log::Level::Info || metadata.target().starts_with("phrasehook"))
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let level = level_name(record.level());
        match self.format {
            Format::Daemon => eprintln!(
                "{} [{level}] {}",
                chrono::Local::now().format("%H:%M:%S"),
                record.args()
            ),
            #[cfg(feature = "gui")]
            Format::Tagged => eprintln!("[{level} {}] {}", record.target(), record.args()),
            Format::Bare => eprintln!("{}", record.args()),
        }
    }

    fn flush(&self) {}
}

pub(super) fn configure_logging(format: Format, verbose: bool) {
    let level = match (format, verbose) {
        (_, true) => log::LevelFilter::Debug,
        (Format::Daemon, false) => log::LevelFilter::Info,
        (_, false) => log::LevelFilter::Warn,
    };
    let logger = StderrLogger { format, level };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }
}
