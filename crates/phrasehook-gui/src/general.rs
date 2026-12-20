//! The General page: whether the daemon runs in the background, as a systemd user service or a
//! Windows startup entry, and the audio and engine settings (`settings.rs`).

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};
use phrasehook_core::config::find_config_path;
use phrasehook_core::service::{
    SERVICE_NAME, daemon_executable, install_service, service_active_state, service_enabled,
    service_installed, set_service_enabled,
};
use rune::{El, ScrollSpec, Waker, col, rich, row, text};
use rune_kit::{Kit, Switch, scroll_bar};

use crate::app::State;
use crate::theme;

pub mod settings;

/// What systemd says about the service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    /// It starts with the user's session.
    pub enabled: bool,
    /// `systemctl is-active`'s answer, or `not-installed` or `systemd-unavailable`.
    pub state: String,
}

/// The systemctl calls the page makes, each on a worker thread.
pub trait Systemd: Send + Sync {
    fn query(&self) -> Unit;
    /// Start the service now and with every login, or stop it and keep it from starting.
    fn set_enabled(&self, enabled: bool) -> Result<()>;
}

/// The user's own systemd, running the daemon on the config file at `config` (`--config`), or
/// the one `find_config_path` picks.
pub struct UserSystemd {
    pub config: Option<PathBuf>,
}

impl Systemd for UserSystemd {
    fn query(&self) -> Unit {
        Unit {
            enabled: service_enabled(),
            state: service_active_state(),
        }
    }

    fn set_enabled(&self, enabled: bool) -> Result<()> {
        if !enabled || service_installed() {
            return set_service_enabled(enabled);
        }
        let path = find_config_path(self.config.as_deref());
        if !path.is_file() {
            bail!("There is no config file yet. Run `phrasehook init` first.");
        }
        // Bind the unit to the file this window edits when `--config` or the environment picked
        // it: the service gets neither.
        let explicit = self.config.is_some()
            || std::env::var_os("PHRASEHOOK_CONFIG").is_some_and(|v| !v.is_empty());
        let config = explicit.then_some(path);
        install_service(&daemon_executable()?, config.as_deref(), true, true).map(drop)
    }
}

/// A systemd held in memory, for the scenes and tests: it starts and stops nothing.
pub struct Fake(Mutex<Unit>);

impl Fake {
    pub fn new(enabled: bool) -> Self {
        Self(Mutex::new(Unit {
            enabled,
            state: if enabled { "active" } else { "inactive" }.into(),
        }))
    }
}

impl Systemd for Fake {
    fn query(&self) -> Unit {
        self.0.lock().unwrap().clone()
    }

    fn set_enabled(&self, enabled: bool) -> Result<()> {
        *self.0.lock().unwrap() = Fake::new(enabled).query();
        Ok(())
    }
}

/// A worker's answer: how its change went, if it made one, and the unit afterwards.
struct Report {
    generation: u64,
    outcome: Result<(), String>,
    unit: Unit,
}

pub struct Service {
    systemd: Arc<dyn Systemd>,
    /// `None` until the first query answers.
    unit: Option<Unit>,
    /// Where the switch is going while systemctl moves it.
    pending: Option<bool>,
    /// Why the last change failed.
    error: Option<String>,
    /// Counts the jobs started; only the latest job's report lands.
    generation: u64,
    reports: (Sender<Report>, Receiver<Report>),
    waker: Option<Waker>,
}

impl Service {
    /// The service as `systemd` reports it, once `refresh` has asked.
    pub fn new(systemd: Arc<dyn Systemd>) -> Self {
        Self {
            systemd,
            unit: None,
            pending: None,
            error: None,
            generation: 0,
            reports: channel(),
            waker: None,
        }
    }

    /// The service as `systemd` reports it right now, already asked.
    pub fn known(systemd: Arc<dyn Systemd>) -> Self {
        let unit = systemd.query();
        Self {
            unit: Some(unit),
            ..Self::new(systemd)
        }
    }

    /// Wake the window when a worker reports.
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Ask systemd again; a change underway answers for itself.
    pub fn refresh(&mut self) {
        if self.pending.is_none() {
            self.spawn(|_| Ok(()));
        }
    }

    /// Flip the switch.
    pub fn toggle(&mut self) {
        if !self.can_toggle() {
            return;
        }
        let enabled = !self.is_enabled();
        self.pending = Some(enabled);
        self.error = None;
        self.spawn(move |systemd| {
            systemd
                .set_enabled(enabled)
                .map_err(|err| format!("{err:#}"))
        });
    }

    fn spawn(&mut self, job: impl FnOnce(&dyn Systemd) -> Result<(), String> + Send + 'static) {
        self.generation += 1;
        let generation = self.generation;
        let systemd = self.systemd.clone();
        let reports = self.reports.0.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let outcome = job(&*systemd);
            let unit = systemd.query();
            let _ = reports.send(Report {
                generation,
                outcome,
                unit,
            });
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    /// Land the workers' reports; say whether anything the page shows changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(report) = self.reports.1.try_recv() {
            changed |= self.land(report);
        }
        changed
    }

    /// Wait for the latest job's report and land it.
    #[cfg(test)]
    pub fn settle(&mut self) {
        let timeout = std::time::Duration::from_secs(5);
        loop {
            let report = (self.reports.1.recv_timeout(timeout)).expect("a job is underway");
            if self.land(report) {
                return;
            }
        }
    }

    fn land(&mut self, report: Report) -> bool {
        if report.generation != self.generation {
            return false;
        }
        self.unit = Some(report.unit);
        self.pending = None;
        self.error = report.outcome.err();
        true
    }

    pub fn is_enabled(&self) -> bool {
        self.unit.as_ref().is_some_and(|unit| unit.enabled)
    }

    /// Which way the switch shows: where it's going while systemctl moves it.
    pub fn shows_enabled(&self) -> bool {
        self.pending.unwrap_or(self.is_enabled())
    }

    /// Whether the switch can flip now: systemd has answered, runs the service, and isn't
    /// moving it already.
    pub fn can_toggle(&self) -> bool {
        self.pending.is_none() && self.unit.as_ref().is_some_and(available)
    }

    /// The line under the switch.
    pub fn status(&self) -> String {
        let Some(unit) = &self.unit else {
            return "Checking…".into();
        };
        match self.pending {
            Some(true) => return "Starting…".into(),
            Some(false) => return "Stopping…".into(),
            None => {}
        }
        match unit.state.as_str() {
            "active" => format!("Running · {SERVICE_NAME}"),
            "activating" | "reloading" => format!("Starting · {SERVICE_NAME}"),
            "deactivating" => format!("Stopping · {SERVICE_NAME}"),
            "inactive" => format!("Stopped · {SERVICE_NAME}"),
            "failed" => "Stopped by an error · see `phrasehook service logs`".into(),
            "not-installed" => "Not installed".into(),
            "systemd-unavailable" => "Needs systemd, which this system doesn't run".into(),
            other => format!("{other} · {SERVICE_NAME}"),
        }
    }
}

/// Whether systemd is there to run the service.
fn available(unit: &Unit) -> bool {
    unit.state != "systemd-unavailable"
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let service = &s.service;
    let mut list = col()
        .w_full()
        .gap(10.0)
        .pb(4.0)
        .child(service_card(service, k));
    if let Some(error) = &service.error {
        list = list.child(
            rich(error.as_str(), Vec::new())
                .key("service-error")
                .w_full()
                .font(k.ty.small)
                .color(k.c.danger.fg),
        );
    }
    let list = list.children(settings::view(s, k, layer));
    let viewport = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(list);
    col()
        .key("general")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(theme::PANEL_PADDING)
        .gap(12.0)
        .child(
            text("General")
                .role("heading")
                .font(theme::PAGE_TITLE)
                .color(k.c.text_base),
        )
        .child(
            scroll_bar(k, "general-area", "general-scroll", viewport)
                .w_full()
                .grow(1.0)
                .min_h(0.0),
        )
}

fn service_card(service: &Service, k: &Kit) -> El {
    let switch = Switch::new(service.shows_enabled())
        .label("Run in background")
        .hide_label()
        .on_toggle(|s: &mut State| s.service.toggle())
        .disabled(!service.can_toggle())
        .build(k)
        .key("service-switch");
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text("Run in background").font(k.ty.ui).color(k.c.text_base))
        .child(
            rich(
                if cfg!(windows) {
                    "Listen for your phrases from login, as a Windows startup app."
                } else {
                    "Listen for your phrases from login, as a systemd user service."
                },
                Vec::new(),
            )
            .w_full()
            .font(k.ty.small)
            .color(k.c.text_muted),
        )
        .child(
            text(service.status())
                .key("service-state")
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    row()
        .key("service")
        .role("group")
        .label("Background service")
        .w_full()
        .padding(12.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .fill(k.c.layer_01)
        .child(words)
        .child(switch)
}

#[cfg(test)]
mod tests;
