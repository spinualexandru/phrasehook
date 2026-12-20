//! The background service on Windows: a per-user startup entry that runs the daemon at login.
//!
//! A real Windows service would run in session 0, away from the user's desktop, notifications and
//! microphone permission, so the daemon runs as the user instead:
//!
//! - *installed*: a `phrasehook` value under `HKCU\…\CurrentVersion\Run` holds the command line;
//! - *enabled*: Explorer's `StartupApproved\Run` doesn't mark it off, the same switch as the
//!   Startup apps page in Task Manager and Settings;
//! - *active*: the daemon answers on its control pipe, which also stops it.
//!
//! The entry runs `phrasehookw.exe`, the windowless launcher next to `phrasehook.exe`, so no
//! console window opens at login. The daemon logs to a file, which `phrasehook service logs` reads.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows_registry::{CURRENT_USER, Type};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
};

use crate::control::{self, Command as ControlCommand};
use crate::paths;
use crate::util::which;

/// The startup entry's name.
pub const SERVICE_NAME: &str = "phrasehook";

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NOT_INSTALLED: &str = "phrasehook is not installed as a service.";

/// `StartupApproved` values: the first byte says whether the entry is on (even) or off (odd);
/// the rest is when it was turned off, which Task Manager shows and nothing else needs.
const APPROVED_ON: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const APPROVED_OFF: [u8; 12] = [3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// What a service action printed, as `systemctl` would have.
#[derive(Debug, Clone)]
pub struct ServiceOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl ServiceOutput {
    fn ok(stdout: impl Into<String>) -> Self {
        Self {
            success: true,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }
}

/// Where the background daemon logs.
pub fn log_path() -> PathBuf {
    paths::logs_dir().join("daemon.log")
}

/// Where the startup entry lives, for messages.
pub fn service_location() -> String {
    format!(r"HKCU\{RUN_KEY}\{SERVICE_NAME}")
}

/// The `phrasehook.exe` for the entry to run: the running one, else the one on `%PATH%`.
pub fn daemon_executable() -> Result<PathBuf> {
    std::env::current_exe()
        .ok()
        .filter(|exe| exe.is_file())
        .or_else(|| which("phrasehook"))
        .context("Can't find the phrasehook binary: the running one is gone and none is on PATH.")
}

/// The windowless launcher next to `exe`, if it was installed with it.
fn launcher_for(exe: &Path) -> Option<PathBuf> {
    Some(exe.with_file_name("phrasehookw.exe")).filter(|p| p.is_file())
}

/// Quote one Windows command-line argument. Paths can't hold `"`, so wrapping them is enough.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    format!("\"{}\"", arg.replace('"', "\\\""))
}

/// The entry's command line: the launcher (or `exe` itself) running the daemon, logging to
/// [`log_path`].
pub fn render_command_line(exe: &Path, config_path: Option<&Path>) -> String {
    let program = launcher_for(exe).unwrap_or_else(|| exe.to_path_buf());
    let mut line = format!(
        "{} run --log-file {}",
        quote(&program.to_string_lossy()),
        quote(&log_path().to_string_lossy())
    );
    if let Some(path) = config_path {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        line.push_str(&format!(" --config {}", quote(&path.to_string_lossy())));
    }
    line
}

/// Split a command line into its program and the rest, as Windows reads the program.
fn split_command_line(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    let (program, rest) = match line.strip_prefix('"') {
        Some(quoted) => match quoted.split_once('"') {
            Some((program, rest)) => (program, rest),
            None => (quoted, ""),
        },
        None => line.split_once([' ', '\t']).unwrap_or((line, "")),
    };
    (program, rest.trim_start())
}

/// The command line the entry holds, if installed.
fn installed_command_line() -> Option<String> {
    CURRENT_USER
        .open(RUN_KEY)
        .and_then(|key| key.get_string(SERVICE_NAME))
        .ok()
}

/// Whether the startup entry exists.
pub fn service_installed() -> bool {
    installed_command_line().is_some()
}

/// Whether Explorer has the entry turned off.
fn approved_off() -> bool {
    CURRENT_USER
        .open(APPROVED_KEY)
        .and_then(|key| key.get_value(SERVICE_NAME))
        .is_ok_and(|value| value.first().is_some_and(|b| b & 1 == 1))
}

fn set_approved(on: bool) -> Result<()> {
    let value = if on { APPROVED_ON } else { APPROVED_OFF };
    CURRENT_USER
        .create(APPROVED_KEY)?
        .set_bytes(SERVICE_NAME, Type::Bytes, &value)
        .context("Failed to update the startup entry's state")
}

/// Whether the daemon answers on its control pipe.
fn daemon_running() -> bool {
    control::send(ControlCommand::Status, None, Duration::from_secs(1)).is_ok_and(|r| r.ok)
}

/// Wait up to `timeout` for the daemon to be running (`true`) or gone (`false`).
fn wait_until_running(running: bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if daemon_running() == running {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Start `command_line` with `flags`, in the home directory, inheriting no handles.
///
/// `std::process::Command` lets a child inherit every inheritable handle of this process,
/// whatever its stdio: a daemon started from `phrasehook service start | more` would hold that
/// pipe open, and `more` would wait for it forever.
fn spawn_detached(command_line: &str, flags: u32) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // CreateProcessW may write into the command line, so it gets a buffer of its own.
    let mut line = wide(command_line);
    let cwd = wide(&crate::util::home_dir().to_string_lossy());
    // SAFETY: zeroed STARTUPINFOW and PROCESS_INFORMATION are valid "no options" values.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = size_of::<STARTUPINFOW>() as u32;
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer is either null or valid, NUL-terminated and alive for the call.
    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            FALSE,
            flags,
            std::ptr::null(),
            cwd.as_ptr(),
            &startup,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: both handles were just returned to us, and are closed once.
    unsafe {
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
    Ok(())
}

/// Start the installed entry's command line, away from this process's console and job.
fn start_daemon(line: String) -> Result<()> {
    if daemon_running() {
        return Ok(());
    }
    std::fs::create_dir_all(paths::logs_dir())?;
    // Leave a job the caller runs in (a terminal may kill its jobs when it closes), where the
    // job allows it.
    let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    spawn_detached(&line, flags | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| spawn_detached(&line, flags))
        .with_context(|| format!("Failed to start {}", split_command_line(&line).0))?;
    wait_for_startup(wait_until_running)
}

fn wait_for_startup(wait: impl FnOnce(bool, Duration) -> bool) -> Result<()> {
    // Loading the models takes a moment before the pipe answers.
    let timeout = Duration::from_secs(15);
    if !wait(true, timeout) {
        bail!(
            "The daemon did not answer within {} seconds. See `phrasehook service logs` ({}).",
            timeout.as_secs(),
            log_path().display()
        );
    }
    Ok(())
}

/// Stop the daemon, and the launcher that would start it again.
fn stop_daemon() -> Result<()> {
    // First, so the launcher doesn't take the daemon's exit for a failure, and stops even
    // between restarts, when no daemon answers.
    let supervised = supervisor::stop();
    let status = control::send(ControlCommand::Status, None, Duration::from_secs(1))
        .ok()
        .filter(|res| res.ok);
    // Held before stopping, so they can't be reused for other processes meanwhile.
    let processes = status
        .as_ref()
        .and_then(|res| res.status.as_ref())
        .map(|status| process::daemon_and_launcher(status.pid))
        .unwrap_or_default();
    if status.is_some() {
        control::send(ControlCommand::Stop, None, Duration::from_secs(3))?;
        if !wait_until_running(false, Duration::from_secs(10)) {
            bail!("The daemon did not stop within 10 seconds.");
        }
    }
    if supervised && !supervisor::wait_gone(Duration::from_secs(15)) {
        bail!("phrasehookw.exe, which restarts the daemon, did not exit within 15 seconds.");
    }
    // The pipe and the launcher's lock let go a moment before their processes are gone, and
    // until then their executables are in use: an installer replacing them would find them so.
    for process in processes {
        process.wait(Duration::from_secs(5));
    }
    Ok(())
}

/// Check the startup entry before stopping a possibly manual foreground daemon.
fn restart_daemon(
    command_line: Option<String>,
    stop: impl FnOnce() -> Result<()>,
    start: impl FnOnce(String) -> Result<()>,
) -> Result<()> {
    let line = command_line
        .filter(|line| !split_command_line(line).0.is_empty())
        .context(NOT_INSTALLED)?;
    stop()?;
    start(line)
}

/// The daemon's processes, to wait for.
mod process {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    /// A process handle that can be waited on, closed on drop.
    pub struct Process(HANDLE);

    impl Process {
        fn open(pid: u32) -> Option<Self> {
            // SAFETY: no pointers; a null result is checked.
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, FALSE, pid) };
            (!handle.is_null()).then_some(Self(handle))
        }

        /// Wait up to `timeout` for the process to be gone.
        pub fn wait(&self, timeout: Duration) {
            let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
            // SAFETY: a live process handle opened for waiting.
            unsafe { WaitForSingleObject(self.0, millis) };
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: an open handle of ours, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// The parent of process `pid`, if it's `phrasehookw.exe`: the launcher supervising it.
    fn launcher_of(pid: u32) -> Option<u32> {
        // SAFETY: no pointers; an invalid result is checked.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut parent = None;
        // SAFETY: `entry` is a PROCESSENTRY32W with its size set, live for each call.
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            if entry.th32ProcessID == pid {
                parent = Some(entry.th32ParentProcessID);
                break;
            }
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        let launcher = parent.filter(|&parent| {
            // SAFETY: as above.
            let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
            while more {
                if entry.th32ProcessID == parent {
                    let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(260);
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    return name.eq_ignore_ascii_case("phrasehookw.exe");
                }
                more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
            }
            false
        });
        // SAFETY: the snapshot handle is ours, closed once.
        unsafe { CloseHandle(snapshot) };
        launcher
    }

    /// The daemon's process `pid`, and its launcher's if one supervises it.
    pub fn daemon_and_launcher(pid: u32) -> Vec<Process> {
        // The parent counts only by name: it may have exited, and its ID gone to another process.
        let daemon = Process::open(pid);
        let launcher = daemon
            .as_ref()
            .and_then(|_| launcher_of(pid))
            .and_then(Process::open);
        daemon.into_iter().chain(launcher).collect()
    }
}

/// Talks to `phrasehookw.exe` supervising the daemon. The names must match its `supervisor`.
mod supervisor {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        CloseHandle, FALSE, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        EVENT_MODIFY_STATE, MUTEX_MODIFY_STATE, OpenEventW, OpenMutexW, ReleaseMutex,
        SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
    };

    const MUTEX_NAME: &str = r"Local\phrasehook-supervisor";
    const STOP_EVENT_NAME: &str = r"Local\phrasehook-supervisor-stop";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn close(handle: HANDLE) {
        // SAFETY: an open handle of ours, closed once.
        unsafe { CloseHandle(handle) };
    }

    /// Ask a supervising launcher to stop; whether one was there to ask.
    pub fn stop() -> bool {
        let name = wide(STOP_EVENT_NAME);
        // SAFETY: `name` is NUL-terminated.
        let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, FALSE, name.as_ptr()) };
        if event.is_null() {
            return false;
        }
        // SAFETY: a live event handle we may set.
        unsafe { SetEvent(event) };
        close(event);
        true
    }

    /// Wait up to `timeout` until no launcher supervises; whether none does.
    pub fn wait_gone(timeout: Duration) -> bool {
        let name = wide(MUTEX_NAME);
        let access = SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE;
        // SAFETY: `name` is NUL-terminated.
        let mutex = unsafe { OpenMutexW(access, FALSE, name.as_ptr()) };
        if mutex.is_null() {
            return true;
        }
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: a live mutex handle opened for waiting.
        let woke = unsafe { WaitForSingleObject(mutex, millis) };
        // Ours now, or abandoned to us by a launcher that died.
        let gone = woke == WAIT_OBJECT_0 || woke == WAIT_ABANDONED;
        if gone {
            // Hand it straight back: this thread would own it until it exits, and a long-lived
            // one (the GUI's) would keep any launcher from taking over.
            // SAFETY: a mutex this thread owns, opened with MUTEX_MODIFY_STATE.
            unsafe { ReleaseMutex(mutex) };
        }
        close(mutex);
        gone
    }
}

/// Write the startup entry for the daemon binary at `exe`, and optionally turn it on and start
/// it. Returns where the entry lives.
pub fn install_service(
    exe: &Path,
    config_path: Option<&Path>,
    enable: bool,
    start: bool,
) -> Result<String> {
    if launcher_for(exe).is_none() {
        log::warn!(
            "phrasehookw.exe is not next to {}; the service will open a console window at login.",
            exe.display()
        );
    }
    let line = render_command_line(exe, config_path);
    CURRENT_USER
        .create(RUN_KEY)?
        .set_string(SERVICE_NAME, &line)
        .context("Failed to write the startup entry")?;
    set_approved(enable)?;
    if start {
        // Run the command line just written, not an older daemon.
        stop_daemon()?;
        start_daemon(line)?;
    }
    Ok(service_location())
}

/// Stop the daemon and remove the startup entry. Returns whether it was installed.
pub fn uninstall_service() -> Result<bool> {
    let existed = service_installed();
    if existed {
        stop_daemon()?;
    }
    remove_value(RUN_KEY)?;
    remove_value(APPROVED_KEY)?;
    Ok(existed)
}

/// Delete our value under `HKCU\<path>`, if it's there.
fn remove_value(path: &str) -> Result<()> {
    // `Key::open` is read-only, which makes removal fail with "access denied".
    let Ok(key) = CURRENT_USER.options().read().write().open(path) else {
        return Ok(());
    };
    if key.get_value(SERVICE_NAME).is_err() {
        return Ok(());
    }
    key.remove_value(SERVICE_NAME)
        .with_context(|| format!(r"Couldn't remove {SERVICE_NAME} from HKCU\{path}"))
}

/// Run start/stop/restart/reload/status, the way `systemctl --user` would.
pub fn service_action(action: &str) -> Result<ServiceOutput> {
    match action {
        "start" => start_daemon(installed_command_line().context(NOT_INSTALLED)?)
            .map(|()| ServiceOutput::ok("")),
        "stop" => stop_daemon().map(|()| ServiceOutput::ok("")),
        "restart" => restart_daemon(installed_command_line(), stop_daemon, start_daemon)
            .map(|()| ServiceOutput::ok("")),
        "reload" => {
            let res = control::send(ControlCommand::Reload, None, Duration::from_secs(10))?;
            let message = res.message.or(res.error).unwrap_or_default();
            if !res.ok {
                bail!("Reload failed: {message}");
            }
            Ok(ServiceOutput::ok(message))
        }
        "status" => Ok(ServiceOutput::ok(status_text())),
        other => bail!("Unknown service action '{other}'."),
    }
}

fn status_text() -> String {
    let mut lines = vec![format!("{SERVICE_NAME} - background wake word daemon")];
    match installed_command_line() {
        Some(line) => {
            lines.push(format!("  Startup entry: {}", service_location()));
            lines.push(format!("  Command: {line}"));
            let state = if approved_off() {
                "disabled"
            } else {
                "enabled"
            };
            lines.push(format!("  At login: {state}"));
        }
        None => lines.push("  Startup entry: not installed".to_string()),
    }
    match control::send(ControlCommand::Status, None, Duration::from_secs(1)) {
        Ok(res) => {
            let paused = if res.paused == Some(true) {
                "paused"
            } else {
                "listening"
            };
            match res.status {
                Some(st) => lines.push(format!(
                    "  Active: active ({paused}), pid {}, up {:.0}s, {} detections",
                    st.pid, st.uptime_seconds, st.detections_total
                )),
                None => lines.push(format!("  Active: active ({paused})")),
            }
        }
        Err(_) => lines.push("  Active: inactive".to_string()),
    }
    lines.push(format!("  Log: {}", log_path().display()));
    lines.join("\n")
}

/// Run the daemon at every login and start it now, or stop it and keep it from starting.
pub fn set_service_enabled(enabled: bool) -> Result<()> {
    let line = installed_command_line().context(NOT_INSTALLED)?;
    set_approved(enabled)?;
    if enabled {
        start_daemon(line)
    } else {
        stop_daemon()
    }
}

/// Whether the daemon starts at login.
pub fn service_enabled() -> bool {
    service_installed() && !approved_off()
}

/// `active` or `inactive` as the control pipe has it, or `not-installed`.
pub fn service_active_state() -> String {
    if !service_installed() {
        return "not-installed".to_string();
    }
    if daemon_running() {
        "active"
    } else {
        "inactive"
    }
    .to_string()
}

/// Print the last `lines` lines of the daemon's log, and with `follow` keep printing what it
/// adds until interrupted. Returns the exit code.
pub fn show_service_logs(lines: u32, follow: bool) -> Result<i32> {
    let path = log_path();
    let mut file = std::fs::File::open(&path)
        .with_context(|| format!("No daemon log yet at {}", path.display()))?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let all: Vec<&str> = text.lines().collect();
    for line in &all[all.len().saturating_sub(lines as usize)..] {
        println!("{line}");
    }
    if !follow {
        return Ok(0);
    }
    let mut pos = file.stream_position()?;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if len < pos {
            // The daemon started a new log.
            file = std::fs::File::open(&path)?;
            pos = 0;
        }
        if len > pos {
            file.seek(SeekFrom::Start(pos))?;
            let mut added = String::new();
            file.read_to_string(&mut added)?;
            print!("{added}");
            pos = file.stream_position()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn startup_timeout_returns_an_error_with_log_location() {
        let err = wait_for_startup(|running, timeout| {
            assert!(running);
            assert_eq!(timeout, Duration::from_secs(15));
            false
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("did not answer within 15 seconds"));
        assert!(err.contains("phrasehook service logs"));
        assert!(err.contains(&log_path().display().to_string()));
    }

    #[test]
    fn startup_succeeds_when_daemon_answers() {
        wait_for_startup(|_, _| true).unwrap();
    }

    #[test]
    fn restart_without_an_installed_command_does_not_stop_the_daemon() {
        for line in [None, Some(" \t".to_string())] {
            let err = restart_daemon(
                line,
                || panic!("a running daemon must be left alone"),
                |_| panic!("there is no command to start"),
            )
            .unwrap_err();
            assert_eq!(err.to_string(), NOT_INSTALLED);
        }
    }

    #[test]
    fn restart_stops_then_starts_the_installed_command() {
        let line = r#""C:\Program Files\phrasehook\phrasehookw.exe" run --log-file x"#;
        let calls = RefCell::new(Vec::new());
        restart_daemon(
            Some(line.to_string()),
            || {
                calls.borrow_mut().push("stop");
                Ok(())
            },
            |command| {
                assert_eq!(command, line);
                calls.borrow_mut().push("start");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(calls.into_inner(), ["stop", "start"]);
    }

    #[test]
    fn command_line_splits_like_windows() {
        assert_eq!(
            split_command_line(r#""C:\Program Files\phrasehook\phrasehookw.exe" run --log-file x"#),
            (
                r"C:\Program Files\phrasehook\phrasehookw.exe",
                "run --log-file x"
            )
        );
        assert_eq!(
            split_command_line(r"C:\bin\phrasehook.exe run"),
            (r"C:\bin\phrasehook.exe", "run")
        );
        assert_eq!(split_command_line("phrasehook"), ("phrasehook", ""));
    }

    #[test]
    fn command_line_quotes_paths_with_spaces() {
        let exe = Path::new(r"C:\Program Files\phrasehook\phrasehook.exe");
        let line = render_command_line(exe, Some(Path::new(r"C:\cfg dir\config.toml")));
        assert!(
            line.starts_with(r#""C:\Program Files\phrasehook\phrasehook.exe" run --log-file "#)
        );
        assert!(line.ends_with(r#" --config "C:\cfg dir\config.toml""#));
        let (program, _) = split_command_line(&line);
        assert_eq!(program, exe.to_str().unwrap());
    }
}
