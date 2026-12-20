//! The settings window: a sidebar that picks a page, and the panel that page fills.

use rune::{
    App, AppSpec, Current, Cx, El, Icon, KeyEvent, ResizeEdge, Tx, WindowOptions, col, el, icon,
    row, spacer, text,
};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use phrasehook_core::audio::list_audio_devices;
use phrasehook_core::config::{DEFAULT_TOML_CONFIG, find_config_path};

use crate::config_file::ConfigFile;
use crate::general::settings::{Settings, demo_sources};
use crate::general::{self, Fake, Service, UserSystemd};
use crate::icons;
use crate::phrases::{self, Editor};
use crate::theme::{self, palette};
use crate::tray;

/// The Wayland `app_id` / X11 `WM_CLASS` compositor window rules match, and the desktop entry
/// and AppStream id (`packaging/appimage/`), so desktops pair the window with its icon.
pub const APP_ID: &str = "io.github.spinualexandru.phrasehook";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    General,
    #[default]
    Phrases,
    Labs,
}

impl Page {
    pub const ALL: [Page; 3] = [Page::General, Page::Phrases, Page::Labs];

    pub fn title(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Phrases => "Phrases",
            Page::Labs => "Labs",
        }
    }

    /// The key of this page's sidebar row.
    pub fn key(self) -> &'static str {
        match self {
            Page::General => "nav-general",
            Page::Phrases => "nav-phrases",
            Page::Labs => "nav-labs",
        }
    }

    fn icon(self) -> &'static Icon {
        match self {
            Page::General => &icons::GENERAL,
            Page::Phrases => &icons::PHRASES,
            Page::Labs => &icons::LABS,
        }
    }
}

pub struct State {
    pub page: Page,
    pub phrases: Editor,
    pub service: Service,
    pub settings: Settings,
    /// The tray icon, when the window runs on a desktop that has one.
    pub tray: Option<tray::Status>,
}

impl State {
    /// The window over the user's config file (`config`, or the one `find_config_path` picks)
    /// and systemd, which it asks once it opens.
    fn load(config: Option<PathBuf>) -> Self {
        Self::with_settings(Self {
            page: Page::default(),
            phrases: Editor::open(&find_config_path(config.as_deref())),
            service: Service::new(Arc::new(UserSystemd { config })),
            settings: Settings::new(Arc::new(list_audio_devices)),
            tray: None,
        })
    }

    /// Ask again what the General page shows: whether the service runs, the input sources, and
    /// the settings in a file the Phrases page may have reverted.
    fn refresh_general(&mut self) {
        self.service.refresh();
        self.settings.refresh();
        self.settings.sync(self.phrases.file());
    }

    /// The window is back from the tray: what the General page shows may have changed while it
    /// was away.
    pub fn reshown(&mut self) {
        if self.page == Page::General {
            self.refresh_general();
        }
    }

    /// `self` with the number fields showing what its config file says.
    pub fn with_settings(mut self) -> Self {
        self.settings.sync(self.phrases.file());
        self
    }

    /// The window over the starter config and a running service, held in memory: what the
    /// scenes show, whatever the machine's own config and systemd say.
    pub fn demo(page: Page) -> Self {
        Self::with_settings(Self {
            page,
            phrases: Editor::with_file(demo_file()),
            service: Service::known(Arc::new(Fake::new(true))),
            settings: Settings::known(Arc::new(demo_sources)),
            tray: None,
        })
    }

    /// The General page with the Engine card's advanced settings open.
    fn demo_advanced() -> Self {
        let mut state = Self::demo(Page::General);
        state.settings.advanced = true;
        state
    }

    /// The Phrases page suggesting variables for a command being typed.
    fn demo_completing() -> Self {
        Self {
            phrases: Editor::demo_completing(demo_file()),
            ..Self::demo(Page::Phrases)
        }
    }

    /// The Phrases page partway through adding a phrase and an action.
    fn demo_adding() -> Self {
        Self {
            phrases: Editor::demo_adding(demo_file()),
            ..Self::demo(Page::Phrases)
        }
    }
}

fn demo_file() -> ConfigFile {
    let path = Path::new("~/.config/phrasehook/config.toml");
    ConfigFile::parse(path, DEFAULT_TOML_CONFIG.to_owned()).expect("the starter config is valid")
}

pub fn view(s: &State, _: &mut Cx<State>) -> El {
    let mut layer = Vec::new();
    let window = row()
        .key("window")
        .w_full()
        .h_full()
        .items_stretch()
        .fill(palette().bg)
        .radius(theme::WINDOW_RADIUS)
        .child(sidebar(s))
        .child(panel(s, &mut layer))
        .children(resize_handles());
    rune_kit::root(window, layer)
}

/// The whole sidebar moves the window: the window has no titlebar of its own.
fn sidebar(s: &State) -> El {
    col()
        .key("sidebar")
        .w(theme::SIDEBAR_WIDTH)
        .pl(theme::SIDEBAR_INSET)
        .window_drag()
        .child(logo())
        .child(nav(s))
        .child(spacer())
        .child(footer())
}

/// The name, its first word in bold.
fn logo() -> El {
    let fg = palette().fg;
    row()
        .key("logo")
        .role("heading")
        .label("phrasehook")
        // On the page title's line, and in from the sidebar's edge as far as the nav icons.
        .mt(theme::PANEL_MARGIN + theme::PANEL_PADDING)
        .pl(theme::NAV_ROW_INSET)
        .gap(1.0)
        .child(text("phrase").font(theme::LOGO_BOLD).color(fg))
        .child(text("hook").font(theme::LOGO).color(fg))
}

fn nav(s: &State) -> El {
    col()
        .key("nav")
        .role("list")
        .label("Sections")
        .focus_group()
        .w(theme::NAV_WIDTH)
        .mt(theme::NAV_TOP)
        .gap(theme::NAV_ROW_GAP)
        .children(Page::ALL.map(|page| nav_row(page, s.page)))
}

fn nav_row(page: Page, current: Page) -> El {
    let p = palette();
    let selected = page == current;
    let fg = if selected { p.on_selected } else { p.fg };
    let r = row()
        .key(page.key())
        .label(page.title())
        .w_full()
        .h(theme::NAV_ROW_HEIGHT)
        .pl(theme::NAV_ROW_INSET)
        .pt(2.5)
        .gap(12.0)
        .items_start()
        .radius(theme::NAV_ROW_RADIUS)
        .focusable(true)
        .focus_selected(selected)
        .focus_ring(2.0, 2.0, p.fg)
        .on_press(move |s: &mut State| {
            s.page = page;
            // The service, the input sources and the file (through Phrases' Revert) may have
            // changed since the page was last shown.
            if page == Page::General {
                s.refresh_general();
            }
        })
        .child(icon(page.icon(), theme::NAV_ICON).color(fg))
        .child(text(page.title()).font(theme::NAV).color(fg));
    let r = if selected {
        r.fill(p.selected).current(Current::Page)
    } else {
        r.hover_fill(p.panel)
    };
    // After `on_press`, which would make the row a button.
    r.role("listitem")
}

fn footer() -> El {
    let fg = palette().fg;
    col()
        .key("footer")
        .pl(theme::NAV_ROW_INSET)
        .pb(6.0)
        .child(
            text(concat!("Version ", env!("CARGO_PKG_VERSION")))
                .key("version")
                .font(theme::VERSION)
                .color(fg),
        )
        .child(
            text("Check for updates")
                .font(theme::FOOTER_ACTION)
                .color(fg),
        )
}

/// The selected page's surface. Labs has no content yet.
fn panel(s: &State, layer: &mut Vec<El>) -> El {
    let panel = col()
        .key("panel")
        .role("region")
        .label(s.page.title())
        .grow(1.0)
        .min_w(0.0)
        .my(theme::PANEL_MARGIN)
        .mr(theme::PANEL_MARGIN)
        .radius(theme::PANEL_RADIUS)
        .fill(palette().panel);
    match s.page {
        Page::General => panel.child(general::view(s, theme::kit(), layer)),
        Page::Phrases => panel.child(phrases::view(&s.phrases, theme::kit(), layer)),
        Page::Labs => panel,
    }
}

/// Edge and corner bands that resize the window, which has no frame for the compositor to
/// offer its own on.
fn resize_handles() -> [El; 8] {
    const BAND: f32 = 5.0;
    const CORNER: f32 = 12.0;
    let edge = |left, top, right, bottom| el().pin(left, top, right, bottom);
    let near = Some(0.0);
    let inset = Some(CORNER);
    [
        edge(inset, near, inset, None)
            .h(BAND)
            .window_resize(ResizeEdge::North),
        edge(inset, None, inset, near)
            .h(BAND)
            .window_resize(ResizeEdge::South),
        edge(near, inset, None, inset)
            .w(BAND)
            .window_resize(ResizeEdge::West),
        edge(None, inset, near, inset)
            .w(BAND)
            .window_resize(ResizeEdge::East),
        edge(near, near, None, None)
            .size(CORNER, CORNER)
            .window_resize(ResizeEdge::NorthWest),
        edge(None, near, near, None)
            .size(CORNER, CORNER)
            .window_resize(ResizeEdge::NorthEast),
        edge(near, None, None, near)
            .size(CORNER, CORNER)
            .window_resize(ResizeEdge::SouthWest),
        edge(None, None, near, near)
            .size(CORNER, CORNER)
            .window_resize(ResizeEdge::SouthEast),
    ]
}

/// The window draws no close button: Ctrl+W closes it (into the tray, when there is one) and
/// Ctrl+Q quits.
fn on_key(_: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('w') {
        tx.close_window();
    } else if ev.is_command('q') {
        tx.quit();
    } else {
        return false;
    }
    true
}

fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        min_size: Some(theme::WINDOW_MIN),
        scenes: &[
            ("general", |s| *s = State::demo(Page::General)),
            ("general-advanced", |s| *s = State::demo_advanced()),
            ("phrases", |s| *s = State::demo(Page::Phrases)),
            ("phrases-adding", |s| *s = State::demo_adding()),
            ("phrases-completing", |s| *s = State::demo_completing()),
            ("labs", |s| *s = State::demo(Page::Labs)),
        ],
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        on_key: Some(on_key),
        setup: Some(|s, waker| {
            s.service.set_waker(waker.clone());
            s.settings.set_waker(waker);
        }),
        poll: Some(|s, _, _| s.service.poll() | s.settings.poll()),
        ..AppSpec::new("phrasehook", theme::WINDOW, || State::load(None), view)
    }
}

pub fn run(config: Option<PathBuf>, rune_args: Vec<String>) {
    // Developer flags render headless or drive a window of their own: no tray, and no handing
    // over to a window that already runs.
    let desktop = rune_args.is_empty();
    // A second launch brings the running window forward (out of the tray, too) and exits.
    if desktop && !rune::single_instance(APP_ID) {
        return;
    }
    rune::prewarm_gpu();
    let app = App::new(spec()).args(rune_args);
    let tray = if desktop {
        tray::Status::spawn(app.handle())
            .inspect_err(|err| eprintln!("phrasehook: no tray icon, closing quits: {err}"))
            .ok()
    } else {
        None
    };
    let in_tray = tray.is_some();
    let app = app.init(move || State {
        tray,
        ..State::load(config)
    });
    let mut first_ready = Some(app.handle());
    let mut app = app
        .on_ready(move |_| {
            // Ask systemd once the window shows; a recreated window has the answer already.
            if let Some(handle) = first_ready.take() {
                handle.update(|s, tx| {
                    s.service.refresh();
                    s.settings.refresh();
                    tx.instant();
                });
            }
        })
        // After every turn, whatever changed the service (the General page's switch, the tray's
        // own item, a systemctl worker reporting), so the tray's menu shows it.
        .turn_scope(
            |_| {},
            |s| {
                if let Some(tray) = &mut s.tray {
                    tray.sync(&s.service);
                }
            },
        )
        .on_reopen(|s, _, _| {
            s.reshown();
            // Rune's default shows the window.
            false
        })
        .app_id(APP_ID)
        .float_on_open()
        .window_options(WindowOptions {
            transparent: true,
            borderless: true,
            ..Default::default()
        });
    if in_tray {
        // Closing hides the window into the tray, and lets go of the GPU while it waits there.
        app = app.keep_running().release_gpu_when_closed();
    }
    // The window's and the taskbar's icon: the one phrasehook.exe embeds (its build script);
    // and the identity that ties the window to the installer's Start menu shortcut.
    #[cfg(windows)]
    {
        rune::set_app_icon_resource(1);
        phrasehook_core::util::set_app_user_model_id();
    }
    app.run();
}

#[cfg(test)]
mod tests;
