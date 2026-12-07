//! Long-running daemon loop with hot config reload, signals, and Unix control socket.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGUSR1};
use signal_hook::iterator::Signals;

use crate::actions::execute_event_actions;
use crate::audio::open_microphone;
use crate::config::{AppConfig, load_config};
use crate::control::{self, Command, Detection, Request, Response, Status};
use crate::engine::{DetectionEvent, WakeWordEngine, unix_now};
use crate::util::{StopFlag, poll_readable};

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
    last_config_stat: ConfigStat,
}

struct Inner {
    config_path: PathBuf,
    models_dir: Option<PathBuf>,
    socket_path: PathBuf,
    hot_reload: bool,
    dry_run: bool,
    state: Mutex<State>,
    stop_event: StopFlag,
    audio_stop_event: StopFlag,
    reload_requested: AtomicBool,
    started_at: f64,
    executor: ActionExecutor,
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
        let (config, config_path) = load_config(options.config_path.as_deref())?;
        let engine = WakeWordEngine::new(&config, options.models_dir.as_deref(), true)?;
        let last_config_stat = stat_config(&config_path);

        Ok(Self {
            inner: Arc::new(Inner {
                socket_path: options.socket_path.unwrap_or_else(control::socket_path),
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
                    last_config_stat,
                }),
                config_path,
                stop_event: StopFlag::new(),
                audio_stop_event: StopFlag::new(),
                reload_requested: AtomicBool::new(false),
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
    }

    /// Wait for queued detection actions to finish and release the worker pool.
    pub fn shutdown(&self) {
        self.stop();
        self.inner.executor.shutdown();
    }

    /// Atomically reload config and rebuild the KWS/VAD engine.
    pub fn reload_config(&self) -> (bool, String) {
        let built = load_config(Some(&self.inner.config_path)).and_then(|(cfg, _)| {
            let engine = WakeWordEngine::new(&cfg, self.inner.models_dir.as_deref(), true)?;
            Ok((cfg, engine))
        });
        let (new_cfg, new_engine) = match built {
            Ok(pair) => pair,
            Err(err) => {
                let msg = format!("Config reload failed (keeping active config): {err:#}");
                log::error!("{msg}");
                return (false, msg);
            }
        };

        let msg = format!(
            "Reloaded config ({} triggers, {} acoustic variants).",
            new_engine.triggers.len(),
            new_engine.compiled_keywords.len()
        );

        let (old_engine, audio_changed) = {
            let mut st = self.state();
            let audio_changed = new_cfg.audio != st.config.audio;
            st.config = new_cfg;
            let old_engine = std::mem::replace(&mut st.engine, new_engine);
            st.last_config_stat = stat_config(&self.inner.config_path);
            (old_engine, audio_changed)
        };
        drop(old_engine);

        if audio_changed {
            log::info!("Audio configuration changed; restarting audio capture stream.");
            self.inner.audio_stop_event.set();
        }

        log::info!("{msg}");
        (true, msg)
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

    fn handle_control_request(&self, raw: &str) -> Response {
        let command = match serde_json::from_str::<Request>(raw) {
            Ok(request) => request.command,
            Err(err) => return Response::failure(format!("Bad request: {err}")),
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
        match command {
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
            Command::Stop => {
                self.stop();
                message(true, "Stopping daemon.".to_string())
            }
        }
    }

    fn serve_connection(&self, mut conn: UnixStream) {
        let _ = conn.set_nonblocking(false);
        let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = conn.set_write_timeout(Some(Duration::from_secs(2)));

        let mut buf = [0u8; 4096];
        let response = match conn.read(&mut buf) {
            Ok(n) => {
                let raw = String::from_utf8_lossy(&buf[..n]);
                self.handle_control_request(raw.trim())
            }
            Err(err) => Response::failure(err.to_string()),
        };
        let mut line = serde_json::to_vec(&response).unwrap_or_default();
        line.push(b'\n');
        let _ = conn.write_all(&line);
    }

    /// Serve the Unix control socket until the daemon is stopped.
    pub fn run_control_server(&self) -> Result<()> {
        let socket_path = &self.inner.socket_path;
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if socket_path.exists() {
            let _ = std::fs::remove_file(socket_path);
        }

        let listener = UnixListener::bind(socket_path)
            .with_context(|| format!("Failed to bind control socket {}", socket_path.display()))?;
        let result = (|| -> Result<()> {
            std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;

            while !self.inner.stop_event.is_set() {
                if !poll_readable(listener.as_raw_fd(), 500) {
                    continue;
                }
                match listener.accept() {
                    Ok((conn, _)) => self.serve_connection(conn),
                    Err(err)
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) => {}
                    Err(err) => return Err(anyhow!("Control socket accept failed: {err}")),
                }
            }
            Ok(())
        })();

        drop(listener);
        let _ = std::fs::remove_file(socket_path);
        result
    }

    fn run_config_watcher(&self) {
        while !self.inner.stop_event.wait(Duration::from_secs(1)) {
            if self.inner.reload_requested.swap(false, Ordering::SeqCst) {
                self.reload_config();
                continue;
            }
            if self.inner.hot_reload {
                let current = stat_config(&self.inner.config_path);
                let changed = {
                    let mut st = self.state();
                    if current.is_some() && current != st.last_config_stat {
                        st.last_config_stat = current;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    // Brief settle wait so editors finish atomic write/rename
                    std::thread::sleep(Duration::from_millis(150));
                    self.reload_config();
                }
            }
        }
    }

    fn spawn_signal_thread(&self) -> Result<(signal_hook::iterator::Handle, JoinHandle<()>)> {
        let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP, SIGUSR1])
            .context("Failed to install signal handlers")?;
        let handle = signals.handle();
        let daemon = self.clone();
        let thread = std::thread::Builder::new()
            .name("hc-signals".to_string())
            .spawn(move || {
                for signal in signals.forever() {
                    match signal {
                        SIGINT | SIGTERM => {
                            log::info!("Received signal {signal}; shutting down cleanly...");
                            daemon.stop();
                        }
                        SIGHUP => {
                            log::info!("Received SIGHUP; scheduling config reload.");
                            daemon.request_reload();
                        }
                        SIGUSR1 => {
                            daemon.toggle_pause();
                        }
                        _ => {}
                    }
                }
            })?;
        Ok((handle, thread))
    }

    fn audio_loop(&self) -> Result<()> {
        let inner = &self.inner;
        while !inner.stop_event.is_set() {
            inner.audio_stop_event.clear();
            if inner.stop_event.is_set() {
                break;
            }

            let audio_cfg = self.state().config.audio.clone();
            let (backend, chunks) = open_microphone(&audio_cfg, inner.audio_stop_event.clone())?;
            self.state().backend_name = backend.as_str().to_string();

            for chunk in chunks {
                if inner.stop_event.is_set() || inner.audio_stop_event.is_set() {
                    break;
                }
                let events = {
                    let mut st = self.state();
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
        let (signal_handle, signal_thread) = self.spawn_signal_thread()?;

        let ctrl_daemon = self.clone();
        let ctrl_thread = std::thread::Builder::new()
            .name("hc-control".to_string())
            .spawn(move || {
                if let Err(err) = ctrl_daemon.run_control_server() {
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
        signal_handle.close();
        let _ = signal_thread.join();
        self.inner.executor.shutdown();
        log::info!("phrasehook stopped.");
        result
    }
}
