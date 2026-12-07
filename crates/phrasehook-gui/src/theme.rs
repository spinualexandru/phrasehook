//! Colours, type and metrics of the settings window, in points as the design draws them.

use std::sync::LazyLock;

use rune::color::hex;
use rune::{Color, Family, TextStyle};
use rune_kit::{Kit, PaletteFocus, PaletteSeed};

/// The window at the size the design draws it.
pub const WINDOW: (f32, f32) = (763.0, 532.0);
pub const WINDOW_MIN: (f32, f32) = (560.0, 360.0);
pub const WINDOW_RADIUS: f32 = 16.0;

pub const SIDEBAR_WIDTH: f32 = 229.0;
pub const SIDEBAR_INSET: f32 = 15.0;
/// From the logo's line down to the first nav row.
pub const NAV_TOP: f32 = 32.0;
pub const NAV_WIDTH: f32 = 195.0;
pub const NAV_ROW_HEIGHT: f32 = 25.0;
pub const NAV_ROW_GAP: f32 = 5.0;
pub const NAV_ROW_RADIUS: f32 = 4.0;
/// A nav row's icon in from the row's edge; the logo starts in line with it.
pub const NAV_ROW_INSET: f32 = 5.0;
pub const NAV_ICON: f32 = 20.0;

pub const PANEL_MARGIN: f32 = 8.0;
pub const PANEL_RADIUS: f32 = 24.0;
/// The page's content in from the panel's edges.
pub const PANEL_PADDING: f32 = 20.0;

pub struct Palette {
    /// The window and sidebar: near-black.
    pub bg: Color,
    pub fg: Color,
    /// The content panel, one step lighter than `bg`.
    pub panel: Color,
    /// The selected sidebar row and the primary button: the text colour, inverted.
    pub selected: Color,
    pub on_selected: Color,
}

/// A neutral greyscale: no hue anywhere but the status colours.
pub fn palette() -> &'static Palette {
    static PALETTE: LazyLock<Palette> = LazyLock::new(|| {
        let rgb = |s: &str| hex(s).expect("a valid hex colour");
        Palette {
            bg: rgb("#0D0D0D"),
            fg: rgb("#EDEDED"),
            panel: rgb("#171717"),
            selected: rgb("#EDEDED"),
            on_selected: rgb("#0D0D0D"),
        }
    });
    &PALETTE
}

/// The component tokens for controls on the content panel. The seed has no chroma, so the
/// surfaces, borders and secondary text the kit derives from it are neutral greys too.
pub fn kit() -> &'static Kit {
    static KIT: LazyLock<Kit> = LazyLock::new(|| {
        let p = palette();
        let seed = PaletteSeed {
            bg: p.panel,
            fg: p.fg,
            accent: p.selected,
        };
        let mut kit = Kit::from_palette_focus(seed, PaletteFocus::Ink);
        // An on switch's track is the light accent: a dark knob reads against it.
        kit.c.knob_on = p.on_selected;
        kit
    });
    &KIT
}

/// The bundled fonts, registered with Rune at startup.
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/UbuntuSans-Regular.ttf"),
    include_bytes!("../assets/fonts/LibertinusSerif-Regular.ttf"),
    include_bytes!("../assets/fonts/LibertinusSerif-Bold.ttf"),
    include_bytes!("../assets/fonts/Inter-Light.ttf"),
];
/// The sans and mono slots: Ubuntu Sans is the UI font.
pub const FAMILIES: (&str, &str) = ("Ubuntu Sans", "ui-monospace");

const SERIF: Family = Family::Named("Libertinus Serif");
const INTER: Family = Family::Named("Inter");

pub const LOGO: TextStyle = TextStyle::new(24.0, 400.0).family(SERIF).lh(28.0);
pub const LOGO_BOLD: TextStyle = TextStyle::new(24.0, 700.0).family(SERIF).lh(28.0);
pub const PAGE_TITLE: TextStyle = TextStyle::new(22.0, 400.0).family(SERIF).lh(28.0);
pub const NAV: TextStyle = TextStyle::new(14.0, 400.0);
pub const VERSION: TextStyle = TextStyle::new(10.0, 300.0).family(INTER).lh(14.5);
pub const FOOTER_ACTION: TextStyle = TextStyle::new(12.0, 300.0).family(INTER).lh(16.0);
