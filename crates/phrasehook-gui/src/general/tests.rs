use rune::{Env, Runtime};

use super::*;
use crate::app::{Page, view};

/// A systemd whose every change fails.
struct Broken;

impl Systemd for Broken {
    fn query(&self) -> Unit {
        Unit {
            enabled: false,
            state: "inactive".into(),
        }
    }

    fn set_enabled(&self, _: bool) -> Result<()> {
        bail!("'systemctl --user enable --now phrasehook.service' failed: Access denied")
    }
}

fn runtime(service: Service) -> Runtime<State> {
    let state = State {
        service,
        ..State::demo(Page::General)
    };
    let mut rt = Runtime::new(state, view, theme::WINDOW, Env::default());
    rt.frame(0.0);
    rt
}

fn press(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is mounted"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

/// Let the worker report, and draw what it said.
fn settle(rt: &mut Runtime<State>) {
    rt.update(|s, _| s.service.settle());
    rt.frame(1.0 / 60.0);
}

#[test]
fn the_switch_stops_and_starts_the_service() {
    let mut rt = runtime(Service::known(Arc::new(Fake::new(true))));
    assert!(rt.state.service.is_enabled());
    assert_eq!(
        rt.state.service.status(),
        format!("Running · {SERVICE_NAME}")
    );

    press(&mut rt, "service-switch");
    assert_eq!(rt.state.service.status(), "Stopping…");
    settle(&mut rt);
    assert!(!rt.state.service.is_enabled());
    assert_eq!(
        rt.state.service.status(),
        format!("Stopped · {SERVICE_NAME}")
    );

    press(&mut rt, "service-switch");
    settle(&mut rt);
    assert!(rt.state.service.is_enabled());
}

#[test]
fn the_switch_holds_still_while_systemctl_runs() {
    let mut rt = runtime(Service::known(Arc::new(Fake::new(false))));
    press(&mut rt, "service-switch");
    press(&mut rt, "service-switch");
    settle(&mut rt);
    assert!(rt.state.service.is_enabled(), "the second press is ignored");
}

#[test]
fn a_failed_change_says_why_and_keeps_the_service_as_it_was() {
    let mut rt = runtime(Service::known(Arc::new(Broken)));
    press(&mut rt, "service-switch");
    settle(&mut rt);
    assert!(!rt.state.service.is_enabled());
    assert!(rt.find("service-error").is_some());
    assert!(
        rt.state
            .service
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Access denied"))
    );
}

#[test]
fn nothing_moves_until_systemd_answers() {
    let mut rt = runtime(Service::new(Arc::new(Fake::new(true))));
    assert_eq!(rt.state.service.status(), "Checking…");
    press(&mut rt, "service-switch");
    assert!(rt.state.service.pending.is_none(), "the switch is disabled");

    rt.update(|s, _| s.service.refresh());
    settle(&mut rt);
    assert!(rt.state.service.is_enabled());
}

#[test]
fn without_systemd_the_switch_is_off_limits() {
    let mut service = Service::new(Arc::new(Fake::new(false)));
    service.unit = Some(Unit {
        enabled: false,
        state: "systemd-unavailable".into(),
    });
    let mut rt = runtime(service);
    press(&mut rt, "service-switch");
    assert!(rt.state.service.pending.is_none());
}

#[test]
fn a_report_overtaken_by_a_later_job_is_dropped() {
    let mut service = Service::known(Arc::new(Fake::new(false)));
    service.refresh();
    service.toggle();
    service.settle();
    assert!(service.is_enabled());
    assert!(!service.poll(), "the refresh's report is stale");
}

#[test]
fn opening_general_asks_systemd_again() {
    let fake = Arc::new(Fake::new(false));
    let mut rt = runtime(Service::known(fake.clone()));
    // Enabled from a terminal while the window was open.
    fake.set_enabled(true).unwrap();
    press(&mut rt, "nav-phrases");
    press(&mut rt, "nav-general");
    settle(&mut rt);
    assert!(rt.state.service.is_enabled());
}
