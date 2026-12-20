//! Small shared helpers: PATH lookup, shell quoting, user/host lookups, stop flags.

#[cfg(unix)]
use std::ffi::CStr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Locate an executable on `$PATH`.
#[cfg(unix)]
pub fn which(name: &str) -> Option<PathBuf> {
    let is_executable = |p: &Path| {
        p.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    };
    if name.contains('/') {
        let p = PathBuf::from(name);
        return is_executable(&p).then_some(p);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

/// Locate an executable on `%PATH%`, trying each `%PATHEXT%` extension when `name` has none.
#[cfg(windows)]
pub fn which(name: &str) -> Option<PathBuf> {
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let find = |base: PathBuf| -> Option<PathBuf> {
        if base.extension().is_some() && base.is_file() {
            return Some(base);
        }
        pathext
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| {
                let mut file = base.clone().into_os_string();
                file.push(ext);
                PathBuf::from(file)
            })
            .find(|candidate| candidate.is_file())
    };
    if name.contains(['/', '\\']) {
        return find(PathBuf::from(name));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| find(dir.join(name)))
}

/// Quote a string for safe use as a single POSIX shell word.
#[cfg(unix)]
pub fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    let safe = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// Quote a string for safe use as a single PowerShell word: a verbatim (single-quoted) string,
/// in which PowerShell also takes the typographic single quotes as quotes.
///
/// Always quoted, however plain the text: where PowerShell reads an expression (a method
/// argument, the right of `=`) a bare `Newton` is a command to run and a bare `007` the number 7.
#[cfg(windows)]
pub fn shell_quote(s: &str) -> String {
    const QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];
    let mut quoted = String::with_capacity(s.len() + 2);
    quoted.push('\'');
    for c in s.chars() {
        if QUOTES.contains(&c) {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

/// One argument of a command line as people read it in a summary: quoted as [`shell_quote`]
/// does, but only when it needs to be. Not for text a shell will read.
pub fn display_arg(s: &str) -> String {
    #[cfg(windows)]
    {
        let plain = !s.is_empty()
            && !s.starts_with('-')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_:./\\-".contains(c));
        if plain {
            return s.to_string();
        }
    }
    shell_quote(s)
}

/// The current user's home directory: `$HOME` (`%USERPROFILE%` on Windows), else the passwd
/// entry's, else `/`.
pub fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// Expand a leading `~` / `~/` (and `~\` on Windows) to the user's home directory.
pub fn expand_user(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    match path.to_str() {
        Some("~") => home_dir(),
        Some(s) if s.starts_with("~/") || (cfg!(windows) && s.starts_with("~\\")) => {
            home_dir().join(&s[2..])
        }
        _ => path.to_path_buf(),
    }
}

/// Windows: the AppUserModelID phrasehook's Start menu shortcut, window and notifications share.
#[cfg(windows)]
pub const APP_USER_MODEL_ID: &str = "io.github.spinualexandru.phrasehook";

/// Windows: give this process phrasehook's AppUserModelID, so the taskbar groups its windows
/// with the Start menu shortcut, and pins and relaunches them through it. Call it before
/// opening a window.
#[cfg(windows)]
pub fn set_app_user_model_id() {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    let id: Vec<u16> = APP_USER_MODEL_ID.encode_utf16().chain([0]).collect();
    // SAFETY: `id` is NUL-terminated UTF-16 that outlives the call.
    let hr = unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
    if hr < 0 {
        log::warn!("Could not set the AppUserModelID (0x{:08X}).", hr as u32);
    }
}

/// The machine's hostname.
#[cfg(unix)]
pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: buf is valid for buf.len() bytes; gethostname NUL-terminates on success.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) };
    if rc != 0 {
        return "localhost".to_string();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// The machine's name.
#[cfg(windows)]
pub fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "localhost".to_string())
}

/// The current login name.
pub fn username() -> String {
    for var in ["LOGNAME", "USER", "LNAME", "USERNAME"] {
        if let Ok(val) = std::env::var(var)
            && !val.is_empty()
        {
            return val;
        }
    }
    #[cfg(unix)]
    // SAFETY: getpwuid returns a pointer to static storage (or null); we copy the string out.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            return CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
        }
    }
    "unknown".to_string()
}

/// Wait up to `timeout_ms` for `fd` to become readable (or hit EOF / error).
#[cfg(unix)]
pub fn poll_readable(fd: i32, timeout_ms: i32) -> bool {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: pfd is a valid pollfd for the duration of the call and nfds is 1.
    unsafe { libc::poll(&mut pfd, 1, timeout_ms) > 0 }
}

/// A cloneable, waitable boolean flag.
#[derive(Clone, Default)]
pub struct StopFlag(Arc<(Mutex<bool>, Condvar)>);

impl StopFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_set(&self) -> bool {
        *self.0.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set(&self) {
        *self.0.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.0.1.notify_all();
    }

    pub fn clear(&self) {
        *self.0.0.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }

    /// Block until the flag is set or `timeout` elapses. Returns whether the flag is set.
    pub fn wait(&self, timeout: Duration) -> bool {
        let guard = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = self
            .0
            .1
            .wait_timeout_while(guard, timeout, |set| !*set)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn shell_quote_escapes_only_when_needed() {
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("abc-1.2_x/y"), "abc-1.2_x/y");
        assert_eq!(shell_quote("Hey, Newton"), "'Hey, Newton'");
        assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
    }

    #[cfg(windows)]
    #[test]
    fn shell_quote_always_quotes() {
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("Newton"), "'Newton'");
        assert_eq!(shell_quote("007"), "'007'");
        assert_eq!(shell_quote(r"abc-1.2_x\y:z"), r"'abc-1.2_x\y:z'");
        assert_eq!(shell_quote("-flag"), "'-flag'");
        assert_eq!(shell_quote("Hey, Newton"), "'Hey, Newton'");
        assert_eq!(shell_quote("$env:PATH"), "'$env:PATH'");
        assert_eq!(shell_quote("it's"), "'it''s'");
        assert_eq!(shell_quote("it\u{2019}s"), "'it\u{2019}\u{2019}s'");
    }

    #[cfg(windows)]
    #[test]
    fn display_arg_quotes_only_when_needed() {
        assert_eq!(display_arg(r"C:\bin\tool.exe"), r"C:\bin\tool.exe");
        assert_eq!(display_arg("-flag"), "'-flag'");
        assert_eq!(display_arg("two words"), "'two words'");
        assert_eq!(display_arg(""), "''");
    }

    #[cfg(windows)]
    #[test]
    fn which_finds_pathext_programs() {
        let found = which("cmd").expect("cmd.exe is on PATH");
        assert!(found.to_string_lossy().to_lowercase().ends_with("cmd.exe"));
        assert!(which("cmd.exe").is_some());
        assert!(which("phrasehook-no-such-program").is_none());
    }

    #[test]
    fn stop_flag_wait() {
        let flag = StopFlag::new();
        assert!(!flag.wait(Duration::from_millis(5)));
        flag.set();
        assert!(flag.wait(Duration::from_millis(5)));
        flag.clear();
        assert!(!flag.is_set());
    }
}
