//! Long-running daemon loop with hot config reload, signals, and the control socket.

use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd};
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, mpsc};
use std::thread::JoinHandle;
#[cfg(windows)]
use std::time::Instant;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow};
#[cfg(unix)]
use interprocess::local_socket::ListenerNonblockingMode;
use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{Listener, ListenerOptions, Stream};

use crate::actions::execute_event_actions;
use crate::audio::{detect_audio_backend, open_microphone};
use crate::config::{AppConfig, find_config_path, load_config_file};
use crate::control::{self, Command, Detection, Request, Response, Status};
use crate::engine::{DetectionEvent, WakeWordEngine, unix_now};
use crate::signals::{self, Signal};
use crate::util::StopFlag;
#[cfg(unix)]
use crate::util::poll_readable;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// A small fixed-size worker pool that runs detection actions off the audio thread.
struct ActionExecutor {
    sender: Mutex<Option<mpsc::Sender<Job>>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl ActionExecutor {
    fn new(max_workers: usize) -> Self {
        let (sender, receiver) = mpsc::channel::<Job>();
        let receiver = Arc::new(Mutex::new(receiver));
        let workers = (0..max_workers)
            .filter_map(|i| {
                let receiver = Arc::clone(&receiver);
                std::thread::Builder::new()
                    .name(format!("hc-action-{i}"))
                    .spawn(move || {
                        loop {
                            let job = {
                                let guard = receiver.lock().unwrap_or_else(|e| e.into_inner());
                                guard.recv()
                            };
                            match job {
                                Ok(job) => job(),
                                Err(_) => break,
                            }
                        }
                    })
                    .ok()
            })
            .collect();
        Self {
            sender: Mutex::new(Some(sender)),
            workers: Mutex::new(workers),
        }
    }

    fn submit(&self, job: impl FnOnce() + Send + 'static) {
        let guard = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sender) = guard.as_ref() {
            let _ = sender.send(Box::new(job));
        }
    }

    /// Stop accepting jobs and wait for queued/in-flight actions to finish.
    fn shutdown(&self) {
        self.sender.lock().unwrap_or_else(|e| e.into_inner()).take();
        let workers = std::mem::take(&mut *self.workers.lock().unwrap_or_else(|e| e.into_inner()));
        for worker in workers {
            let _ = worker.join();
        }
    }
}

type ConfigStat = Option<(Option<SystemTime>, u64)>;

struct State {
    config: AppConfig,
    engine: WakeWordEngine,
    paused: bool,
    backend_name: String,
    detections_total: u64,
    last_detection: Option<Detection>,
}

struct Inner {
    config_path: PathBuf,
    models_dir: Option<PathBuf>,
    socket_path: PathBuf,
    hot_reload: bool,
    dry_run: bool,
    state: Mutex<State>,
    /// Serializes reloads and tracks the file version each attempt started with.
    last_config_attempt: Mutex<ConfigStat>,
    stop_event: StopFlag,
    audio_stop_event: StopFlag,
    reload_requested: AtomicBool,
    /// Whether the control server is in its accept loop, which a stop has to wake.
    #[cfg(windows)]
    control_serving: AtomicBool,
    /// The connection that wakes the control server to stop; see `wake_control_server`.
    #[cfg(windows)]
    wake_conn: Mutex<Option<WakeConn>>,
    started_at: f64,
    executor: ActionExecutor,
}

/// Exit code of `phrasehook run` when another daemon already runs. Nothing should restart a
/// daemon that exits with it: systemd's unit and the Windows launcher both leave it be.
pub const EXIT_ALREADY_RUNNING: i32 = 3;

/// Another daemon already answers on the control socket.
#[derive(Debug)]
pub struct AlreadyRunning(pub PathBuf);

impl std::fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Another phrasehook daemon is already running (it answers on {}).",
            self.0.display()
        )
    }
}

impl std::error::Error for AlreadyRunning {}

/// Fail with [`AlreadyRunning`] if a daemon answers on `socket_path`.
fn ensure_not_running(socket_path: &Path) -> Result<()> {
    let answer = control::send(Command::Status, Some(socket_path), Duration::from_secs(2));
    if answer.is_ok_and(|res| res.ok) {
        return Err(AlreadyRunning(socket_path.to_path_buf()).into());
    }
    Ok(())
}

struct ControlSocket {
    listener: Listener,
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
}

#[cfg(unix)]
impl Drop for ControlSocket {
    fn drop(&mut self) {
        if let Ok(meta) = std::fs::symlink_metadata(&self.path)
            && meta.file_type().is_socket()
            && (meta.dev(), meta.ino()) == self.identity
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A connection held only to wake the control server.
#[cfg(windows)]
type WakeConn = interprocess::os::windows::named_pipe::DuplexPipeStream<
    interprocess::os::windows::named_pipe::pipe_mode::Bytes,
>;

/// Connect to the control pipe at `path` without waiting; `None` if every instance of it is
/// taken right now.
///
/// Not `Stream::connect`, which waits for a free instance however long that takes: forever, once
/// the listener is gone and only the instances of clients that linger keep the pipe's name alive.
#[cfg(windows)]
fn connect_now(path: &Path) -> std::io::Result<Option<WakeConn>> {
    use interprocess::ConnectWaitMode;

    match WakeConn::connect_by_path_with_wait_mode(
        path.as_os_str(),
        ConnectWaitMode::Timeout(Duration::ZERO),
    ) {
        Ok(conn) => Ok(Some(conn)),
        Err(err) if err.kind() == std::io::ErrorKind::TimedOut => Ok(None),
        Err(err) => Err(err),
    }
}

/// Wait until the client has read what was written to `conn`. A Unix socket keeps it for the
/// client whatever happens to this end.
#[cfg(unix)]
fn wait_until_read(_: &Stream) {}

/// Wait until the client has read what was written to `conn`, or has gone. A named pipe drops
/// what is unread when its server end closes; `Stream::flush` does nothing, and leaves the
/// waiting to a thread of interprocess's that ends with the process.
#[cfg(windows)]
fn wait_until_read(conn: &Stream) {
    let Stream::NamedPipe(pipe) = conn;
    let _ = pipe.inner().flush();
}

/// Construction options for [`WakeWordDaemon`].
#[derive(Debug, Clone)]
pub struct DaemonOptions {
    pub config_path: Option<PathBuf>,
    pub models_dir: Option<PathBuf>,
    pub socket_path: Option<PathBuf>,
    pub hot_reload: bool,
    pub dry_run: bool,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            config_path: None,
            models_dir: None,
            socket_path: None,
            hot_reload: true,
            dry_run: false,
        }
    }
}

/// Managed wake word service daemon with hot-reload and live control.
#[derive(Clone)]
pub struct WakeWordDaemon {
    inner: Arc<Inner>,
}

fn stat_config(path: &Path) -> ConfigStat {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

impl WakeWordDaemon {
    pub fn new(options: DaemonOptions) -> Result<Self> {
        // Before loading the models, which takes a while.
        let socket_path = options.socket_path.unwrap_or_else(control::socket_path);
        ensure_not_running(&socket_path)?;
        let config_path = find_config_path(options.config_path.as_deref());
        let last_config_attempt = stat_config(&config_path);
        let config = load_config_file(&config_path)?;
        let engine = WakeWordEngine::new(&config, options.models_dir.as_deref(), true)?;

        Ok(Self {
            inner: Arc::new(Inner {
                socket_path,
                models_dir: options.models_dir,
                hot_reload: options.hot_reload,
                dry_run: options.dry_run,
                state: Mutex::new(State {
                    config,
                    engine,
                    paused: false,
                    backend_name: String::new(),
                    detections_total: 0,
                    last_detection: None,
                }),
                last_config_attempt: Mutex::new(last_config_attempt),
                config_path,
                stop_event: StopFlag::new(),
                audio_stop_event: StopFlag::new(),
                reload_requested: AtomicBool::new(false),
                #[cfg(windows)]
                control_serving: AtomicBool::new(false),
                #[cfg(windows)]
                wake_conn: Mutex::new(None),
                started_at: unix_now(),
                executor: ActionExecutor::new(4),
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn config_path(&self) -> &Path {
        &self.inner.config_path
    }

    pub fn socket_path(&self) -> &Path {
        &self.inner.socket_path
    }

    /// The daemon's state, as the control socket reports it.
    pub fn status(&self) -> Status {
        self.status_of(&self.state())
    }

    fn status_of(&self, st: &State) -> Status {
        Status {
            pid: std::process::id(),
            uptime_seconds: ((unix_now() - self.inner.started_at) * 10.0).round() / 10.0,
            config_path: self.inner.config_path.to_string_lossy().into_owned(),
            model: st.engine.kws_model.name.clone(),
            vad_enabled: st.config.vad.enabled,
            audio_backend: st.backend_name.clone(),
            audio_device: st.config.audio.device.clone(),
            triggers: st.engine.triggers.len(),
            variants: st.engine.compiled_keywords.len(),
            detections_total: st.detections_total,
            last_detection: st.last_detection.clone(),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.state().paused
    }

    fn set_paused(st: &mut State, paused: bool) {
        if st.paused != paused {
            st.paused = paused;
            st.engine.reset();
            log::info!(
                "Wake word detection {}.",
                if paused { "paused" } else { "resumed" }
            );
        }
    }

    pub fn pause(&self) {
        Self::set_paused(&mut self.state(), true);
    }

    pub fn resume(&self) {
        Self::set_paused(&mut self.state(), false);
    }

    /// Flip the paused state and return the new value.
    pub fn toggle_pause(&self) -> bool {
        let mut st = self.state();
        let paused = !st.paused;
        Self::set_paused(&mut st, paused);
        paused
    }

    pub fn request_reload(&self) {
        self.inner.reload_requested.store(true, Ordering::SeqCst);
    }

    pub fn stop(&self) {
        self.inner.stop_event.set();
        self.inner.audio_stop_event.set();
        #[cfg(windows)]
        self.wake_control_server();
    }

    /// Wait for queued detection actions to finish and release the worker pool.
    pub fn shutdown(&self) {
        self.stop();
        self.inner.executor.shutdown();
    }

    /// Atomically reload config and rebuild the KWS/VAD engine.
    pub fn reload_config(&self) -> (bool, String) {
        self.reload_if_needed(true, |cfg| self.build_engine(cfg))
            .expect("an explicit reload always attempts to load the config")
    }

    fn build_engine(&self, cfg: &AppConfig) -> Result<WakeWordEngine> {
        WakeWordEngine::new(cfg, self.inner.models_dir.as_deref(), true)
    }

    fn reload_if_needed(
        &self,
        force: bool,
        build_engine: impl FnOnce(&AppConfig) -> Result<WakeWordEngine>,
    ) -> Option<(bool, String)> {
        let last_attempt = &self.inner.last_config_attempt;
        let mut last_attempt = if force {
            last_attempt.lock().unwrap_or_else(|e| e.into_inner())
        } else {
            match last_attempt.try_lock() {
                Ok(guard) => guard,
                // A reload is already reading or building. Check again on the next poll.
                Err(TryLockError::WouldBlock) => return None,
                Err(TryLockError::Poisoned(err)) => err.into_inner(),
            }
        };
        let path = &self.inner.config_path;
        if !force {
            let current = stat_config(path);
            if current.is_none() || current == *last_attempt {
                return None;
            }
            // Give editors time to finish writing or renaming the file.
            if self.inner.stop_event.wait(Duration::from_millis(150)) {
                return None;
            }
        }
        // Record this before reading the file so edits during the build can trigger another
        // reload. Record failed attempts too, so the watcher waits for another edit to retry.
        *last_attempt = stat_config(path);
        let built = load_config_file(path).and_then(|cfg| {
            if cfg.audio.backend != self.state().config.audio.backend {
                detect_audio_backend(cfg.audio.backend)?;
            }
            let engine = build_engine(&cfg)?;
            Ok((cfg, engine))
        });
        let (new_cfg, new_engine) = match built {
            Ok(pair) => pair,
            Err(err) => {
                let msg = format!("Config reload failed (keeping active config): {err:#}");
                log::error!("{msg}");
                return Some((false, msg));
            }
        };

        let msg = format!(
            "Reloaded config ({} triggers, {} acoustic variants).",
            new_engine.triggers.len(),
            new_engine.compiled_keywords.len()
        );

        let old_engine = {
            let mut st = self.state();
            if new_cfg.audio != st.config.audio {
                log::info!("Audio configuration changed; restarting audio capture stream.");
                self.inner.audio_stop_event.set();
            }
            st.config = new_cfg;
            std::mem::replace(&mut st.engine, new_engine)
        };
        drop(old_engine);

        log::info!("{msg}");
        Some((true, msg))
    }

    fn handle_detection(&self, event: DetectionEvent) {
        if event.suppressed {
            log::debug!(
                "Suppressed duplicate detection (cooldown): {:?} (matched {:?})",
                event.trigger.canonical_phrase,
                event.variant.spoken_text
            );
            return;
        }

        let feedback = {
            let mut st = self.state();
            st.detections_total += 1;
            st.last_detection = Some(Detection {
                phrase: event.trigger.canonical_phrase.clone(),
                matched: event.variant.spoken_text.clone(),
                name: event.trigger.name.clone(),
                timestamp: event.detected_at,
            });
            st.config.feedback.clone()
        };

        log::info!(
            "Wake word detected: {:?} (matched={:?})",
            event.trigger.canonical_phrase,
            event.variant.spoken_text
        );
        let dry_run = self.inner.dry_run;
        self.inner.executor.submit(move || {
            execute_event_actions(&event, Some(&feedback), dry_run);
        });
    }

    /// Do what the request `raw` asks, short of stopping. Returns the answer, and whether the
    /// daemon is to stop once the client has it.
    fn handle_control_request(&self, raw: &str) -> (Response, bool) {
        let command = match serde_json::from_str::<Request>(raw) {
            Ok(request) => request.command,
            Err(err) => return (Response::failure(format!("Bad request: {err}")), false),
        };

        let paused = |paused| Response {
            paused: Some(paused),
            ..Response::success()
        };
        let message = |ok, message| Response {
            ok,
            message: Some(message),
            ..Response::default()
        };
        let response = match command {
            Command::Status => {
                // One lock, so `paused` and the status describe the same moment.
                let st = self.state();
                Response {
                    status: Some(self.status_of(&st)),
                    ..paused(st.paused)
                }
            }
            Command::Pause => {
                self.pause();
                paused(true)
            }
            Command::Resume => {
                self.resume();
                paused(false)
            }
            Command::Toggle => paused(self.toggle_pause()),
            Command::Reload => {
                let (ok, msg) = self.reload_config();
                message(ok, msg)
            }
            Command::Stop => message(true, "Stopping daemon.".to_string()),
        };
        (response, command == Command::Stop)
    }

    /// Answer one request. Each connection gets its own thread: named pipes have no read
    /// timeout, so a client that never writes must not hold up the others.
    fn serve_connection(&self, mut conn: Stream) {
        // Unix sockets take timeouts; named pipes refuse them, and their thread waits instead.
        let _ = conn.set_recv_timeout(Some(Duration::from_secs(2)));
        let _ = conn.set_send_timeout(Some(Duration::from_secs(2)));

        let mut buf = [0u8; 4096];
        let (response, stop) = match conn.read(&mut buf) {
            Ok(n) => {
                let raw = String::from_utf8_lossy(&buf[..n]);
                self.handle_control_request(raw.trim())
            }
            Err(err) => (Response::failure(err.to_string()), false),
        };
        let mut line = serde_json::to_vec(&response).unwrap_or_default();
        line.push(b'\n');
        let _ = conn.write_all(&line);
        let _ = conn.flush();
        if stop {
            // Only now: stopping ends the process, which nothing makes wait for this thread, and
            // an answer the client hasn't read goes with it.
            wait_until_read(&conn);
            self.stop();
        }
    }

    /// Bind the control socket: a Unix socket file only the user can open, replacing a stale
    /// one, or a named pipe that fails to bind while another daemon holds it.
    fn bind_control_socket(&self) -> Result<ControlSocket> {
        let socket_path = &self.inner.socket_path;
        let options = ListenerOptions::new().name(control::socket_name(socket_path)?);
        #[cfg(unix)]
        let options = {
            use interprocess::os::unix::local_socket::ListenerOptionsExt;
            if let Some(parent) = socket_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if socket_path.exists() {
                // A socket file is stale only if nothing answers on it.
                ensure_not_running(socket_path)?;
                let _ = std::fs::remove_file(socket_path);
            }
            options
                .mode(0o600)
                .nonblocking(ListenerNonblockingMode::Accept)
                // ControlSocket checks the file's identity before unlinking it.
                .reclaim_name(false)
        };
        // A pipe only the user can open, and owns: see `control::pipe`.
        #[cfg(windows)]
        let options = {
            use interprocess::os::windows::local_socket::ListenerOptionsExt;
            let security = control::pipe::security_descriptor()
                .context("Failed to describe who may use the control pipe")?;
            options.security_descriptor(security)
        };
        let listener = options.create_sync().or_else(|err| {
            // Lost a race with another daemon starting at the same time?
            ensure_not_running(socket_path)?;
            Err(err).with_context(|| {
                format!(
                    "Failed to bind control socket {} (is another phrasehook daemon running?)",
                    socket_path.display()
                )
            })
        })?;
        #[cfg(unix)]
        let identity = {
            let meta = std::fs::symlink_metadata(socket_path).with_context(|| {
                format!("Failed to inspect control socket {}", socket_path.display())
            })?;
            if !meta.file_type().is_socket() {
                return Err(anyhow!(
                    "Control socket {} was replaced",
                    socket_path.display()
                ));
            }
            (meta.dev(), meta.ino())
        };
        Ok(ControlSocket {
            listener,
            #[cfg(unix)]
            path: socket_path.clone(),
            #[cfg(unix)]
            identity,
        })
    }

    /// Wake the control server's blocking accept so it sees the daemon has stopped.
    ///
    /// The connection is kept until the server is done: a named pipe client that has gone
    /// before `accept` looks is passed over, and `accept` would wait on for the next one.
    #[cfg(windows)]
    fn wake_control_server(&self) {
        let inner = &self.inner;
        let mut wake = inner.wake_conn.lock().unwrap_or_else(|e| e.into_inner());
        // The server ends long before this: it only bounds the wait should its thread die.
        let deadline = Instant::now() + Duration::from_secs(5);
        // A server that isn't in its loop sees the stop when it gets there, or is done.
        while wake.is_none() && inner.control_serving.load(Ordering::SeqCst) {
            match connect_now(&inner.socket_path) {
                Ok(Some(conn)) => *wake = Some(conn),
                // Another client has the pipe. Accepting it ends the server just as well,
                // unless it goes first: try again until the server says it's done.
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => break,
            }
        }
    }

    /// Serve the control socket until the daemon is stopped.
    pub fn run_control_server(&self) -> Result<()> {
        let listener = self.bind_control_socket()?;
        self.serve_control(listener)
    }

    /// Answer control connections on `socket` until the daemon is stopped.
    fn serve_control(&self, socket: ControlSocket) -> Result<()> {
        #[cfg(unix)]
        let fd = {
            let Listener::UdSocket(listener) = &socket.listener;
            listener.as_fd().as_raw_fd()
        };
        // Before the first look at the stop flag: a stop from here on wakes `accept`.
        #[cfg(windows)]
        self.inner.control_serving.store(true, Ordering::SeqCst);
        let result = loop {
            if self.inner.stop_event.is_set() {
                break Ok(());
            }
            // Poll the listener itself so shutdown works even when its pathname is gone.
            #[cfg(unix)]
            if !poll_readable(fd, 100) {
                continue;
            }
            match socket.listener.accept() {
                Ok(_) if self.inner.stop_event.is_set() => break Ok(()),
                Ok(conn) => {
                    let daemon = self.clone();
                    let spawned = std::thread::Builder::new()
                        .name("hc-control-conn".to_string())
                        .spawn(move || daemon.serve_connection(conn));
                    if let Err(err) = spawned {
                        log::warn!("Control connection dropped: {err}");
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                #[cfg(unix)]
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => break Err(anyhow!("Control socket accept failed: {err}")),
            }
        };

        #[cfg(windows)]
        {
            // First, so a stop that is still trying to wake this server gives up.
            self.inner.control_serving.store(false, Ordering::SeqCst);
            drop(socket);
            self.inner
                .wake_conn
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
        }
        result
    }

    fn run_config_watcher(&self) {
        while !self.inner.stop_event.wait(Duration::from_secs(1)) {
            if self.inner.reload_requested.swap(false, Ordering::SeqCst) {
                self.reload_config();
                continue;
            }
            if self.inner.hot_reload {
                self.reload_if_needed(false, |cfg| self.build_engine(cfg));
            }
        }
    }

    /// Stop on SIGINT / SIGTERM (Ctrl+C, Ctrl+Break, closing the console on Windows), reload on
    /// SIGHUP and toggle pause on SIGUSR1.
    fn watch_signals(&self) -> Result<signals::Watch> {
        let daemon = self.clone();
        signals::watch(true, move |signal| match signal {
            Signal::Stop => {
                log::info!("Received a stop signal; shutting down cleanly...");
                daemon.stop();
            }
            Signal::Reload => {
                log::info!("Received SIGHUP; scheduling config reload.");
                daemon.request_reload();
            }
            Signal::TogglePause => {
                daemon.toggle_pause();
            }
        })
    }

    fn audio_loop(&self) -> Result<()> {
        let inner = &self.inner;
        while !inner.stop_event.is_set() {
            let audio_cfg = {
                let st = self.state();
                inner.audio_stop_event.clear();
                st.config.audio.clone()
            };
            if inner.stop_event.is_set() {
                break;
            }

            let (backend, chunks) = open_microphone(&audio_cfg, inner.audio_stop_event.clone())?;
            self.state().backend_name = backend.as_str().to_string();

            for chunk in chunks {
                let events = {
                    let mut st = self.state();
                    if inner.stop_event.is_set() || inner.audio_stop_event.is_set() {
                        break;
                    }
                    if st.paused {
                        continue;
                    }
                    st.engine.process_chunk(&chunk)
                };
                for event in events {
                    self.handle_detection(event);
                }
            }
        }
        Ok(())
    }

    /// Start control server, config watcher, and streaming wake word loop.
    pub fn run(&self) -> Result<()> {
        // Bound here rather than on its thread, so a daemon that can't own the socket doesn't
        // start: it would listen and act alongside the one that does.
        let listener = self.bind_control_socket()?;
        let signal_watch = self.watch_signals()?;

        let ctrl_daemon = self.clone();
        let ctrl_thread = std::thread::Builder::new()
            .name("hc-control".to_string())
            .spawn(move || {
                if let Err(err) = ctrl_daemon.serve_control(listener) {
                    log::error!("Control server stopped: {err:#}");
                }
            })?;

        let watch_daemon = self.clone();
        let watch_thread = std::thread::Builder::new()
            .name("hc-watcher".to_string())
            .spawn(move || watch_daemon.run_config_watcher())?;

        {
            let st = self.state();
            log::info!(
                "phrasehook started (config={}, model={}, vad={}, triggers={}, variants={})",
                self.inner.config_path.display(),
                st.engine.kws_model.name,
                if st.config.vad.enabled { "on" } else { "off" },
                st.engine.triggers.len(),
                st.engine.compiled_keywords.len(),
            );
        }

        let result = self.audio_loop();

        self.stop();
        let _ = ctrl_thread.join();
        let _ = watch_thread.join();
        self.inner.executor.shutdown();
        log::info!("phrasehook stopped.");
        // Last: on Windows a closing console waits for this before it ends the process.
        drop(signal_watch);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_PHRASE: &str = "[vad]\nenabled = false\n[[phrases]]\nphrase = \"Hey computer\"\n";
    const SECOND_PHRASE: &str = "[[phrases]]\nphrase = \"Bye computer\"\n";

    fn test_daemon() -> (tempfile::TempDir, WakeWordDaemon) {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(&config_path, ONE_PHRASE).unwrap();
        #[cfg(unix)]
        let socket_path = dir.path().join("control.sock");
        #[cfg(windows)]
        let socket_path = PathBuf::from(format!(
            r"\\.\pipe\phrasehook-reload-test-{}",
            dir.path().file_name().unwrap().to_string_lossy()
        ));
        let daemon = WakeWordDaemon::new(DaemonOptions {
            config_path: Some(config_path),
            socket_path: Some(socket_path),
            ..Default::default()
        })
        .unwrap();
        (dir, daemon)
    }

    #[test]
    fn watcher_sees_an_edit_during_engine_construction() {
        let (_dir, daemon) = test_daemon();
        let first = daemon.reload_if_needed(true, |cfg| {
            std::fs::write(daemon.config_path(), format!("{ONE_PHRASE}{SECOND_PHRASE}")).unwrap();
            daemon.build_engine(cfg)
        });
        assert!(first.unwrap().0);
        assert_eq!(daemon.status().triggers, 1);

        let watched = daemon.reload_if_needed(false, |cfg| daemon.build_engine(cfg));
        assert!(
            watched
                .expect("the watcher must see the intervening edit")
                .0
        );
        assert_eq!(daemon.status().triggers, 2);
        daemon.shutdown();
    }

    #[test]
    fn concurrent_reloads_wait_before_reading_the_config() {
        let (_dir, daemon) = test_daemon();
        std::fs::write(daemon.config_path(), format!("{ONE_PHRASE}{SECOND_PHRASE}")).unwrap();

        let (first_read, first_read_rx) = mpsc::channel();
        let (release_first, release_first_rx) = mpsc::channel();
        let first_daemon = daemon.clone();
        let first = std::thread::spawn(move || {
            first_daemon.reload_if_needed(true, |cfg| {
                first_read.send(()).unwrap();
                release_first_rx
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                first_daemon.build_engine(cfg)
            })
        });
        first_read_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let (second_started, second_started_rx) = mpsc::channel();
        let (second_read, second_read_rx) = mpsc::channel();
        let second_daemon = daemon.clone();
        let second = std::thread::spawn(move || {
            second_started.send(()).unwrap();
            second_daemon.reload_if_needed(true, |cfg| {
                second_read.send(()).unwrap();
                second_daemon.build_engine(cfg)
            })
        });
        second_started_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let second_read_early = second_read_rx
            .recv_timeout(Duration::from_millis(100))
            .is_ok();

        std::fs::write(daemon.config_path(), ONE_PHRASE).unwrap();
        assert!(
            daemon
                .reload_if_needed(false, |_| panic!(
                    "the watcher built during a control reload"
                ))
                .is_none()
        );
        release_first.send(()).unwrap();
        assert!(first.join().unwrap().unwrap().0);
        assert!(second.join().unwrap().unwrap().0);
        assert!(
            !second_read_early,
            "the second reload read during the first build"
        );
        assert_eq!(daemon.status().triggers, 1);
        daemon.shutdown();
    }
}
