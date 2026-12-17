//! Ferrite's whole visual system in one file: opaque graphite palette + one green accent,
//! the kit derived from it, and the type scale. Dark-first; light is the same code path.

use rune::tok::TextStyle;
use rune::{Color, color};
use rune_kit::{Kit, PaletteSeed, Radius};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color,
    pub sidebar: Color,
    pub bar: Color,
    pub raised: Color,
    pub hover: Color,
    pub selected: Color,
    pub accent: Color,
    pub accent_ink: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_faint: Color,
    pub border: Color,
    pub danger: Color,
    pub art_placeholder: Color,
}

fn hex(s: &str) -> Color {
    color::hex(s).expect("static hex colour")
}

pub fn theme(dark: bool) -> Theme {
    if dark {
        Theme {
            dark,
            bg: hex("#101214"),
            sidebar: hex("#0B0C0E"),
            bar: hex("#15171A"),
            raised: hex("#1B1E22"),
            hover: hex("#21252A"),
            selected: hex("#17251E"),
            accent: hex("#2ECC7A"),
            accent_ink: hex("#04140B"),
            text: hex("#F2F4F5"),
            text_secondary: hex("#A9B0B6"),
            text_faint: hex("#8A929A"),
            border: hex("#26292E"),
            danger: hex("#FF6B5E"),
            art_placeholder: hex("#1B1E22"),
        }
    } else {
        Theme {
            dark,
            bg: hex("#F3F4F5"),
            sidebar: hex("#E9EBEC"),
            bar: hex("#FFFFFF"),
            raised: hex("#FFFFFF"),
            hover: hex("#E7E9EB"),
            selected: hex("#E3F2E9"),
            accent: hex("#0F7A42"),
            accent_ink: hex("#FFFFFF"),
            text: hex("#16181B"),
            text_secondary: hex("#5A626A"),
            text_faint: hex("#5E666E"),
            border: hex("#DCE0E2"),
            danger: hex("#C73526"),
            art_placeholder: hex("#E2E5E7"),
        }
    }
}

/// Kit (menus, sliders, switches, dialogs) derived from our three seed colours so its
/// surfaces solve contrast against our palette instead of a generic one.
pub fn kit(t: &Theme) -> Kit {
    let mut k = Kit::from_palette(PaletteSeed {
        bg: t.bg,
        fg: t.text,
        accent: t.accent,
    });
    k.radius = Radius {
        xs: 4.0,
        sm: 6.0,
        md: 8.0,
        lg: 10.0,
        xl: 12.0,
    };
    k.popover_escape = true;
    k
}

/// Scroll bar style matching Ferrite's palette: a slim always-visible pill while
/// content overflows, brightening and widening under the pointer.
pub fn scroll_style(t: &Theme) -> rune_kit::ScrollBarStyle {
    rune_kit::ScrollBarStyle::from_kit(&kit(t))
        .width(3.0)
        .hover_width(4.5)
        .thumb(t.text_faint)
        .thumb_hover(t.text_secondary)
        .thumb_press(t.accent)
        .always_visible()
}

/// Overlay scroll bar that only reveals while scrolling (or over its thumb) and
/// fades out shortly afterwards; used in full-window lyrics where chrome auto-hides.
pub fn scroll_style_overlay(t: &Theme) -> rune_kit::ScrollBarStyle {
    rune_kit::ScrollBarStyle::scroll_view(&kit(t))
        .thumb(t.text_faint)
        .thumb_hover(t.text_secondary)
        .thumb_press(t.accent)
        .scroll_only()
}

pub mod ty {
    use super::TextStyle;
    pub const PAGE_TITLE: TextStyle = TextStyle::new(32.0, 650.0).lh(36.0);
    pub const SECTION: TextStyle = TextStyle::new(15.0, 600.0).lh(20.0);
    pub const ROW_TITLE: TextStyle = TextStyle::new(14.0, 500.0).lh(18.0);
    pub const ROW_SECONDARY: TextStyle = TextStyle::new(12.5, 400.0).lh(16.0);
    pub const SIDEBAR: TextStyle = TextStyle::new(13.0, 500.0).lh(18.0);
    pub const SIDEBAR_ACTIVE: TextStyle = TextStyle::new(13.0, 600.0).lh(18.0);
    pub const LABEL_CAPS: TextStyle = TextStyle::new(11.0, 600.0).lh(14.0);
    pub const BODY: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);
    pub const TIME: TextStyle = TextStyle::new(12.0, 500.0).lh(16.0);
    pub const LYRIC: TextStyle = TextStyle::new(16.0, 500.0).lh(24.0);
    pub const LYRIC_FULL: TextStyle = TextStyle::new(22.0, 500.0).lh(32.0);
}

/// Tabular figures for durations/clocks — durations must not jitter sideways.
pub const TIME_FEATURES: &str = "'tnum' 1";
