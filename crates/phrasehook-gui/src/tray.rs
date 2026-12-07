//! The tray icon that keeps the settings window a click away after it closes: a click on it
//! (or its Open item) shows the window again with the state it closed with, its Enabled item
//! flips the General page's service switch, and Quit ends the app.

use rune::{AppHandle, Tray, TrayError, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::app::{APP_ID, State};
use crate::general::Service;

const OPEN: &str = "open";
const ENABLED: &str = "enabled";
const QUIT: &str = "quit";

/// The tray icon, and the menu it last showed.
pub struct Status {
    tray: Tray,
    shown: Option<Vec<TrayItem>>,
}

impl Status {
    /// Put the icon in the tray, for as long as the returned `Status` lives. Its menu fills in
    /// on the first `sync`.
    pub fn spawn(app: AppHandle<State>) -> Result<Self, TrayError> {
        let spec = TraySpec::new(APP_ID, "phrasehook", icon()?).tooltip("phrasehook settings");
        let tray = Tray::new(spec, move |event| match event {
            TrayEvent::Activate { token } => show(&app, token),
            TrayEvent::Menu(id) if id == OPEN => show(&app, None),
            TrayEvent::Menu(id) if id == ENABLED => app.update(|s, _| s.service.toggle()),
            TrayEvent::Menu(id) if id == QUIT => app.quit(),
            _ => {}
        })?;
        Ok(Self { tray, shown: None })
    }

    /// Show `service` in the menu, sending it to the tray host only when it changed.
    pub fn sync(&mut self, service: &Service) {
        let menu = menu(service);
        if self.shown.as_ref() != Some(&menu) {
            self.tray.set_menu(menu.clone());
            self.shown = Some(menu);
        }
    }
}

/// The app icon, at the sizes tray hosts draw most; each host picks the closest.
fn icon() -> Result<TrayIcon, TrayError> {
    let small = TrayIcon::from_png(include_bytes!(
        "../../../assets/brand/icons/dark/phrasehook-32.png"
    ))?;
    let large = TrayIcon::from_png(include_bytes!(
        "../../../assets/brand/icons/dark/phrasehook-64.png"
    ))?;
    Ok(small.with_representation(large))
}

/// Enabled is the General page's service switch, greyed out whenever the switch is.
fn menu(service: &Service) -> Vec<TrayItem> {
    vec![
        TrayItem::action(OPEN, "Open settings"),
        TrayItem::check(ENABLED, "Enabled", service.shows_enabled()).enabled(service.can_toggle()),
        TrayItem::Separator,
        TrayItem::action(QUIT, "Quit"),
    ]
}

/// Bring the window back, focused when the tray host handed over an activation token, with the
/// General page asking again what may have changed while it was away.
fn show(app: &AppHandle<State>, token: Option<String>) {
    app.update(|s, tx| {
        s.reshown();
        tx.instant();
    });
    match token {
        Some(token) => app.activate(token),
        None => app.open(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::general::Fake;

    /// The Enabled item: (checked, can be picked).
    fn enabled_item(service: &Service) -> (bool, bool) {
        menu(service)
            .into_iter()
            .find_map(|item| match item {
                TrayItem::Check {
                    id,
                    checked,
                    enabled,
                    ..
                } if id == ENABLED => Some((checked, enabled)),
                _ => None,
            })
            .expect("the menu has an Enabled item")
    }

    #[test]
    fn the_icon_decodes() {
        icon().expect("the bundled PNGs decode");
    }

    #[test]
    fn enabled_follows_the_service() {
        let mut service = Service::known(Arc::new(Fake::new(true)));
        assert_eq!(enabled_item(&service), (true, true));

        // Unchecked straight away, and greyed out until systemctl reports.
        service.toggle();
        assert_eq!(enabled_item(&service), (false, false));
        service.settle();
        assert_eq!(enabled_item(&service), (false, true));
    }

    #[test]
    fn enabled_waits_for_systemd() {
        let service = Service::new(Arc::new(Fake::new(true)));
        assert_eq!(enabled_item(&service), (false, false));
    }
}
