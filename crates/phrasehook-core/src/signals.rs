//! Requests that reach the process from outside, as signals on Unix and console control events
//! on Windows.

use anyhow::Result;

/// What the process is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// SIGINT or SIGTERM; on Windows Ctrl+C, Ctrl+Break, the console closing or the system
    /// shutting down.
    Stop,
    /// SIGHUP (Unix only).
    Reload,
    /// SIGUSR1 (Unix only).
    TogglePause,
}

/// Calls a handler for the signals it watches until it is dropped.
///
/// Drop it once the stop it asked for is done, not before: on Windows a console that is closing
/// (or a system shutting down) holds the process only until every `Watch` is gone.
pub struct Watch {
    #[cfg(unix)]
    handle: signal_hook::iterator::Handle,
    #[cfg(unix)]
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(windows)]
    id: u64,
}

/// Call `handler` for every [`Signal::Stop`] and, with `control`, every [`Signal::Reload`] and
/// [`Signal::TogglePause`], until the returned [`Watch`] is dropped. Without `control`, SIGHUP
/// and SIGUSR1 keep their default action.
pub fn watch(control: bool, handler: impl Fn(Signal) + Send + Sync + 'static) -> Result<Watch> {
    imp::watch(control, handler)
}

#[cfg(unix)]
mod imp {
    use anyhow::{Context, Result};
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGUSR1};
    use signal_hook::iterator::Signals;

    use super::{Signal, Watch};

    pub(super) fn watch(
        control: bool,
        handler: impl Fn(Signal) + Send + Sync + 'static,
    ) -> Result<Watch> {
        let mut kinds = vec![SIGINT, SIGTERM];
        if control {
            kinds.extend([SIGHUP, SIGUSR1]);
        }
        let mut signals = Signals::new(kinds).context("Failed to install signal handlers")?;
        let handle = signals.handle();
        let thread = std::thread::Builder::new()
            .name("hc-signals".to_string())
            .spawn(move || {
                for signal in signals.forever() {
                    match signal {
                        SIGINT | SIGTERM => handler(Signal::Stop),
                        SIGHUP => handler(Signal::Reload),
                        SIGUSR1 => handler(Signal::TogglePause),
                        _ => {}
                    }
                }
            })?;
        Ok(Watch {
            handle,
            thread: Some(thread),
        })
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.handle.close();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::time::Duration;

    use anyhow::{Result, bail};
    use windows_sys::Win32::Foundation::{FALSE, TRUE};
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_SHUTDOWN_EVENT,
        SetConsoleCtrlHandler,
    };
    use windows_sys::core::BOOL;

    use super::{Signal, Watch};

    type Handler = Arc<dyn Fn(Signal) + Send + Sync>;

    /// Windows has one console handler list per process, so one handler here serves every
    /// `Watch`.
    static HANDLERS: Mutex<Vec<(u64, Handler)>> = Mutex::new(Vec::new());
    /// Notified when a `Watch` is dropped.
    static UNWATCHED: Condvar = Condvar::new();
    /// How long a closing console waits for the watchers to finish. Windows gives a process
    /// about this long before it ends it anyway.
    const CLOSE_GRACE: Duration = Duration::from_secs(5);
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    static INSTALLED: OnceLock<bool> = OnceLock::new();

    fn handlers() -> std::sync::MutexGuard<'static, Vec<(u64, Handler)>> {
        HANDLERS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs on a thread the system starts for each console event. `CTRL_LOGOFF_EVENT` is left
    /// alone: it comes when any user logs off, not only this one.
    unsafe extern "system" fn on_console_event(event: u32) -> BOOL {
        match event {
            CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_SHUTDOWN_EVENT => {
                let current: Vec<Handler> = handlers().iter().map(|(_, h)| h.clone()).collect();
                if current.is_empty() {
                    return FALSE;
                }
                for handler in current {
                    handler(Signal::Stop);
                }
                if matches!(event, CTRL_CLOSE_EVENT | CTRL_SHUTDOWN_EVENT) {
                    // Windows ends the process as soon as this returns: stay until whoever
                    // watches has stopped, which dropping its `Watch` says.
                    let _ = UNWATCHED.wait_timeout_while(handlers(), CLOSE_GRACE, |watching| {
                        !watching.is_empty()
                    });
                }
                TRUE
            }
            _ => FALSE,
        }
    }

    pub(super) fn watch(
        _control: bool,
        handler: impl Fn(Signal) + Send + Sync + 'static,
    ) -> Result<Watch> {
        // SAFETY: `on_console_event` matches PHANDLER_ROUTINE and lives for the whole process.
        let installed = *INSTALLED
            .get_or_init(|| unsafe { SetConsoleCtrlHandler(Some(on_console_event), TRUE) != 0 });
        if !installed {
            bail!(
                "Failed to install the console control handler: {}",
                std::io::Error::last_os_error()
            );
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        handlers().push((id, Arc::new(handler)));
        Ok(Watch { id })
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            handlers().retain(|(id, _)| *id != self.id);
            UNWATCHED.notify_all();
        }
    }
}
