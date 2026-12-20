//! Stderr logger: timestamped lines for the daemon, tagged lines for the settings window, bare
//! messages for one-shot commands. The daemon can also append its lines to a log file.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A log file past this size starts over, its old lines kept in `<file>.1`.
const MAX_LOG_BYTES: u64 = 1024 * 1024;

/// The daemon's log file: appended to, and started over whenever it is full, also while the
/// daemon runs (a background one runs for months).
struct LogFile {
    path: PathBuf,
    file: File,
    /// The file's size, as far as this process knows.
    size: u64,
    max_size: u64,
}

impl LogFile {
    /// Open `path` for appending, first moving a full one aside to `<path>.1`.
    fn open(path: &Path, max_size: u64) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::metadata(path).is_ok_and(|m| m.len() > max_size) {
            let _ = std::fs::rename(path, Self::old_path(path));
        }
        let file = Self::append_to(path)?;
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path: path.to_path_buf(),
            file,
            size,
            max_size,
        })
    }

    fn old_path(path: &Path) -> PathBuf {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        old.into()
    }

    fn append_to(path: &Path) -> std::io::Result<File> {
        File::options().create(true).append(true).open(path)
    }

    fn write_line(&mut self, line: &str) {
        if self.size > self.max_size {
            self.start_over();
        }
        if writeln!(self.file, "{line}").is_ok() {
            self.size += line.len() as u64 + 1;
        }
    }

    /// Move the full file aside and open a new one. Where that fails the log goes on in the
    /// file it has, and tries again once it has grown by another `max_size`.
    fn start_over(&mut self) {
        self.size = 0;
        if std::fs::rename(&self.path, Self::old_path(&self.path)).is_ok()
            && let Ok(file) = Self::append_to(&self.path)
        {
            self.file = file;
        }
    }
}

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
    file: Option<Mutex<LogFile>>,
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
        let line = match self.format {
            Format::Daemon => format!(
                "{} [{level}] {}",
                chrono::Local::now().format("%H:%M:%S"),
                record.args()
            ),
            #[cfg(feature = "gui")]
            Format::Tagged => format!("[{level} {}] {}", record.target(), record.args()),
            Format::Bare => record.args().to_string(),
        };
        eprintln!("{line}");
        if let Some(file) = &self.file {
            let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
            // The file has the date the terminal's scrollback doesn't need.
            file.write_line(&format!(
                "{} {line}",
                chrono::Local::now().format("%Y-%m-%d")
            ));
        }
    }

    fn flush(&self) {
        if let Some(file) = &self.file {
            let _ = file.lock().unwrap_or_else(|e| e.into_inner()).file.flush();
        }
    }
}

pub(super) fn configure_logging(format: Format, verbose: bool, log_file: Option<&Path>) {
    let level = match (format, verbose) {
        (_, true) => log::LevelFilter::Debug,
        (Format::Daemon, false) => log::LevelFilter::Info,
        (_, false) => log::LevelFilter::Warn,
    };
    let file = log_file.and_then(|path| match LogFile::open(path, MAX_LOG_BYTES) {
        Ok(file) => Some(Mutex::new(file)),
        Err(err) => {
            eprintln!("Can't open log file {}: {err}", path.display());
            None
        }
    });
    let logger = StderrLogger {
        format,
        level,
        file,
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_starts_over_while_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs").join("daemon.log");
        let old = LogFile::old_path(&path);
        let mut log = LogFile::open(&path, 20).unwrap();

        log.write_line("first line of the log");
        assert!(!old.exists());
        // The file is full now, so this line starts a new one.
        log.write_line("second");
        log.write_line("third, and past the size again");
        assert_eq!(
            std::fs::read_to_string(&old).unwrap(),
            "first line of the log\n"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "second\nthird, and past the size again\n"
        );

        // A daemon starting on a full file moves it aside too, replacing the older one.
        drop(log);
        let mut log = LogFile::open(&path, 20).unwrap();
        log.write_line("after a restart");
        assert_eq!(
            std::fs::read_to_string(&old).unwrap(),
            "second\nthird, and past the size again\n"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after a restart\n");
    }
}
