//! `phrasehookw run …`: run the daemon, and start it again when it fails, as systemd's
//! `Restart=on-failure` does on Linux.
//!
//! - A daemon that exits cleanly (it was told to stop), or because another daemon already runs,
//!   is left stopped.
//! - Any other exit is a failure: a crash, an error, or Task Manager ending it. The daemon starts
//!   again after [`RESTART_DELAY`], and is told why so its log says so.
//! - After [`MAX_QUICK_RESTARTS`] restarts in a row that each failed within [`STABLE_AFTER`] the
//!   launcher gives up, and says so in a message box: restarting won't fix a broken setup.
//!
//! One launcher supervises at a time: it holds the [`MUTEX_NAME`] mutex. `phrasehook service
//! stop` sets the [`STOP_EVENT_NAME`] event, then waits for that mutex, so a launcher that's
//! between restarts stops too, and none is left once it returns. Both names must match
//! `phrasehook_core::autostart`.

use std::ffi::OsString;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, FALSE, HANDLE, TRUE, WAIT_ABANDONED, WAIT_EVENT, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, ReleaseMutex, ResetEvent, WaitForMultipleObjects,
    WaitForSingleObject,
};

/// Held by the launcher that supervises the daemon.
const MUTEX_NAME: &str = r"Local\phrasehook-supervisor";
/// Set to stop the supervising launcher.
const STOP_EVENT_NAME: &str = r"Local\phrasehook-supervisor-stop";
/// `phrasehook_core::daemon::EXIT_ALREADY_RUNNING`.
const EXIT_ALREADY_RUNNING: i32 = 3;
/// Tells the restarted daemon why it was restarted; `phrasehook run` logs it.
const RESTART_ENV: &str = "PHRASEHOOK_RESTART";

/// How long to wait before starting a failed daemon again: systemd's `RestartSec=3`.
const RESTART_DELAY: Duration = Duration::from_secs(3);
/// A daemon that ran this long before failing was working: the restart count starts over.
const STABLE_AFTER: Duration = Duration::from_secs(60);
/// How many quick failures in a row to restart before giving up.
const MAX_QUICK_RESTARTS: u32 = 5;
/// How long a launcher waits for the supervising one to finish (it may be stopping) before
/// leaving the daemon to it.
const TAKEOVER_WAIT: Duration = Duration::from_secs(10);
/// How long a stopping daemon gets to exit before it's ended.
const STOP_GRACE: Duration = Duration::from_secs(10);

/// `CREATE_NO_WINDOW`: the daemon gets a console, but no window for it.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A kernel handle, closed on drop.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle is ours and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// A wait in milliseconds; [`Duration::MAX`] is forever.
fn millis(duration: Duration) -> u32 {
    if duration == Duration::MAX {
        return INFINITE;
    }
    u32::try_from(duration.as_millis()).unwrap_or(INFINITE - 1)
}

fn wait(handle: HANDLE, timeout: Duration) -> WAIT_EVENT {
    // SAFETY: `handle` is a live waitable handle.
    unsafe { WaitForSingleObject(handle, millis(timeout)) }
}

/// Become the supervising launcher: own the mutex, or wait for the one who does to finish.
/// `None` if it keeps running: it's looking after the daemon already. Otherwise the mutex, and
/// whether this launcher had to wait for it.
fn take_over() -> Option<(Handle, bool)> {
    let name = wide(MUTEX_NAME);
    // SAFETY: `name` is NUL-terminated; default security, not owned yet.
    let mutex = unsafe { CreateMutexW(std::ptr::null(), FALSE, name.as_ptr()) };
    if mutex.is_null() {
        // Can't coordinate; supervising anyway beats not running the daemon.
        return Some((Handle(mutex), false));
    }
    let mutex = Handle(mutex);
    // An abandoned mutex is ours too: its last owner exited without releasing it.
    let owned = |woke| woke == WAIT_OBJECT_0 || woke == WAIT_ABANDONED;
    if owned(wait(mutex.0, Duration::ZERO)) {
        return Some((mutex, false));
    }
    owned(wait(mutex.0, TAKEOVER_WAIT)).then_some((mutex, true))
}

/// The stop event, as it is: set if a stop is pending.
fn stop_event() -> Option<Handle> {
    let name = wide(STOP_EVENT_NAME);
    // SAFETY: `name` is NUL-terminated; default security, manual reset, not set.
    let event = unsafe { CreateEventW(std::ptr::null(), TRUE, FALSE, name.as_ptr()) };
    (!event.is_null()).then_some(Handle(event))
}

/// An exit code as people look it up: NTSTATUS errors (crashes) in hex, others in decimal.
fn describe(code: i32) -> String {
    if (0xC000_0000..0xD000_0000).contains(&(code as u32)) {
        format!("0x{:08X}", code as u32)
    } else {
        code.to_string()
    }
}

/// The `--log-file` the daemon was given, for the give-up message.
fn log_file(args: &[OsString]) -> Option<String> {
    let mut args = args.iter().map(|arg| arg.to_string_lossy());
    while let Some(arg) = args.next() {
        if arg == "--log-file" {
            return args.next().map(|path| path.into_owned());
        }
        if let Some(path) = arg.strip_prefix("--log-file=") {
            return Some(path.to_string());
        }
    }
    None
}

fn spawn(exe: &Path, args: &[OsString], restart_reason: Option<&str>) -> Child {
    let mut command = Command::new(exe);
    command.args(args).creation_flags(CREATE_NO_WINDOW);
    if let Some(reason) = restart_reason {
        command.env(RESTART_ENV, reason);
    }
    command
        .spawn()
        .unwrap_or_else(|err| crate::fail(&format!("Can't start {}: {err}", exe.display())))
}

/// Supervise `exe args` until it stops for good, and return the exit code to leave with.
pub fn run(exe: &Path, args: &[OsString]) -> i32 {
    // Opened before taking over, so a stop asked while this launcher waits stays set for it.
    let stop = stop_event();
    let Some((mutex, waited)) = take_over() else {
        return 0;
    };
    if let Some(stop) = &stop {
        if waited && wait(stop.0, Duration::ZERO) == WAIT_OBJECT_0 {
            // Stopped while waiting for the launcher before: the stop is for this one too.
            return 0;
        }
        // Without a wait, no launcher was there to stop: whatever set it is over.
        // SAFETY: a live event handle.
        unsafe { ResetEvent(stop.0) };
    }
    let mut restarts = 0;
    let mut reason: Option<String> = None;
    loop {
        let started = Instant::now();
        let mut child = spawn(exe, args, reason.as_deref());
        let child_handle = child.as_raw_handle() as HANDLE;

        let woke = match &stop {
            Some(stop) => {
                let handles = [child_handle, stop.0];
                // SAFETY: both handles are live for the call.
                unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, INFINITE) }
            }
            None => wait(child_handle, Duration::MAX),
        };
        if woke == WAIT_OBJECT_0 + 1 {
            // Stopping: the daemon is told over its pipe. One that doesn't listen (still
            // loading its models, or stuck) is ended.
            if wait(child_handle, STOP_GRACE) != WAIT_OBJECT_0 {
                let _ = child.kill();
            }
            let _ = child.wait();
            return 0;
        }

        let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
        if code == 0 || code == EXIT_ALREADY_RUNNING {
            return code;
        }
        restarts = if started.elapsed() >= STABLE_AFTER {
            1
        } else {
            restarts + 1
        };
        if restarts > MAX_QUICK_RESTARTS {
            // Let `phrasehook service start` take over while the message is up.
            // SAFETY: the mutex is ours.
            unsafe { ReleaseMutex(mutex.0) };
            drop(mutex);
            give_up(code, args);
            return code;
        }
        reason = Some(format!(
            "after the daemon exited with code {} (restart {restarts} of {MAX_QUICK_RESTARTS})",
            describe(code)
        ));
        match &stop {
            Some(stop) if wait(stop.0, RESTART_DELAY) == WAIT_OBJECT_0 => return code,
            Some(_) => {}
            None => std::thread::sleep(RESTART_DELAY),
        }
    }
}

fn give_up(code: i32, args: &[OsString]) {
    let mut message = format!(
        "phrasehook's background service keeps failing (last exit code {}), so it was left \
         stopped.",
        describe(code)
    );
    if let Some(log) = log_file(args) {
        message.push_str(&format!("\n\nIts log says why: {log}"));
    }
    message.push_str(
        "\n\nOnce it's fixed, start it again with `phrasehook service start` or from \
         phrasehook's settings.",
    );
    crate::message_box(&message, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_codes_read_in_hex() {
        assert_eq!(describe(1), "1");
        assert_eq!(describe(-1), "-1");
        assert_eq!(describe(0xC000_0005_u32 as i32), "0xC0000005");
    }

    #[test]
    fn finds_the_log_file() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            log_file(&args(&["run", "--log-file", r"C:\x\daemon.log", "-c", "y"])).as_deref(),
            Some(r"C:\x\daemon.log")
        );
        assert_eq!(
            log_file(&args(&["run", "--log-file=a.log"])).as_deref(),
            Some("a.log")
        );
        assert_eq!(log_file(&args(&["run"])), None);
    }
}
