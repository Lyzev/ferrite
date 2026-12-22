//! The handful of composites Ferrite hand-rolls on core `El`. Kit handles the rest
//! (Switch, Slider, Menu, Dialog) — these are the shapes kit doesn't fit: sidebar rows
//! with art, flat text rows, and the empty/loading/error line.

use crate::icons;
use crate::model::TrackRow;
use crate::state::State;
use crate::theme::{Theme, ty};
use rune::tok::TextStyle;
use rune::{El, Icon, Link, LinkPaint, col, el, icon, row, text};

/// Render an artist line with one inline link per artist so hover underlines
/// only the hovered name and clicking opens that specific artist.
pub(crate) fn artist_links_text(tr: &TrackRow, style: TextStyle, t: &Theme) -> El {
    let (artist_text, links) = tr.artist_links_layout();
    artist_links_el(&artist_text, &links, style, t)
}

pub(crate) fn artist_links_el(
    artist_text: &str,
    links: &[(String, std::ops::Range<usize>)],
    style: TextStyle,
    t: &Theme,
) -> El {
    let mut label = text(artist_text.to_string())
        .font(style)
        .color(t.text_secondary)
        .min_w(0.0)
        .single_line()
        .truncate();
    for (id, range) in links {
        let name = artist_text
            .get(range.clone())
            .unwrap_or_default()
            .to_string();
        let help = format!("Open artist {name}");
        label = label.link(
            Link::new(range.clone(), id.clone())
                .label(help.clone())
                .help(help)
                .hover(LinkPaint::new().underline(t.text))
                .focused(LinkPaint::new().underline(t.text)),
        );
    }
    label.on_link(|s: &mut State, id: &str, tx: &mut rune::Tx| {
        if tx.press_clicks() > 1 || tx.key_repeat() {
            return;
        }
        s.open_artist(id.to_string());
    })
}

pub(crate) fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_string())
}

/// Sidebar navigation row (32pt, one row shape for every section).
/// Caller chains `.on_press(..)`.
pub fn nav_row(
    ic: &'static Icon,
    label: &'static str,
    active: bool,
    t: &Theme,
    hint: Option<&'static str>,
) -> El {
    let rail = el().w(3.0).h(16.0).radius(1.5).fill(if active {
        t.accent
    } else {
        rune::Color::TRANSPARENT
    });
    let icon_slot = el().w(24.0).center().child(icon(ic, 18.0).color(if active {
        t.accent
    } else {
        t.text_secondary
    }));
    let mut row = row()
        .key(label)
        .role("tab")
        .label(label)
        .checked(active)
        .focus_selected(active)
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .h(36.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .fill(if active {
            t.selected
        } else {
            rune::Color::TRANSPARENT
        })
        .focus_ring(2.0, 2.0, t.accent)
        .child(row().gap(5.0).center_y().child(rail).child(icon_slot))
        .child(
            text(label)
                .font(if active {
                    ty::SIDEBAR_ACTIVE
                } else {
                    ty::SIDEBAR
                })
                .color(if active { t.text } else { t.text_secondary }),
        );
    row = row.hover(if active { t.selected_hover } else { t.hover });
    if let Some(hint) = hint {
        row = row.child(el().grow(1.0)).child(
            el().h(20.0)
                .px(6.0)
                .radius(4.0)
                .fill(t.raised)
                .border(1.0, t.border)
                .center()
                .child(text(hint).font(ty::ROW_SECONDARY).color(t.text_secondary)),
        );
    }
    row
}

fn control_color(t: &Theme, active: bool, disabled: bool) -> rune::Color {
    if disabled {
        t.text_faint.alpha(0.55)
    } else if active {
        t.accent
    } else {
        t.text_secondary
    }
}

fn finish_icon_button(mut b: El, disabled: bool, t: &Theme) -> El {
    if disabled {
        b = b.disabled(true);
    } else {
        b = b
            .focusable(true)
            .press_on_return()
            .hover(t.hover)
            .cursor(rune::Cursor::Pointer)
            .focus_ring(2.0, 2.0, t.accent);
    }
    b
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn outline_button(
    key: &'static str,
    label: &str,
    visible: &str,
    height: f32,
    px: f32,
    self_start: bool,
    t: &Theme,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .h(height)
        .px(px)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border);
    if self_start {
        button = button.self_start();
    }
    button
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(t.hover)
        .child(text(visible).font(ty::ROW_TITLE).color(t.text))
        .on_press(on_press)
}

pub fn icon_btn(ic: &'static Icon, label: &str, size: f32, t: &Theme, active: bool) -> El {
    icon_btn_state(ic, label, size, t, active, false)
}

/// Icon button that can be truly disabled (dimmed, unfocusable, no hover) — transport
/// and popover triggers use this so a dead control never looks alive.
pub fn icon_btn_state(
    ic: &'static Icon,
    label: &str,
    size: f32,
    t: &Theme,
    active: bool,
    disabled: bool,
) -> El {
    let color = control_color(t, active, disabled);
    let b = el()
        .role("button")
        .label(label)
        .help(label)
        .checked(active)
        .size(size, size)
        .radius(size / 2.0)
        .center()
        .child(icon(ic, size * 0.55).color(color));
    finish_icon_button(b, disabled, t)
}

/// Shuffle/repeat toggle: icon plus a reserved badge row (dot, or "1" for repeat-one)
/// so on/off states never shift layout and repeat-one reads differently from repeat-all.
pub fn toggle_btn(
    ic: &'static Icon,
    label: &str,
    t: &Theme,
    active: bool,
    repeat_one: bool,
    disabled: bool,
) -> El {
    let color = control_color(t, active, disabled);
    let badge: El = if disabled {
        el().size(4.0, 4.0)
    } else if repeat_one {
        text("1").font(ty::LABEL_CAPS).color(t.accent)
    } else if active {
        el().w(10.0).h(2.0).radius(1.0).fill(t.accent)
    } else {
        el().size(4.0, 4.0)
    };
    let b = el()
        .role("button")
        .label(label)
        .help(label)
        .checked(active)
        .size(42.0, 42.0)
        .radius(21.0)
        .center()
        .child(
            col()
                .gap(1.0)
                // Top pad equal to the badge row lifts the icon to the
                // button's optical center (badge stays reserved below it,
                // so toggling never shifts the glyph).
                .pt(11.0)
                .center()
                .child(icon(ic, 18.0).color(color))
                .child(el().h(10.0).center().child(badge)),
        );
    finish_icon_button(b, disabled, t)
}

/// Shared guarded like toggle for player bar and track rows: ignores
/// double-clicks/key-repeat and a second press at the same point within the
/// double-click interval (the next row sliding under the cursor after an
/// unlike arrives as a fresh press on a new path).
pub(crate) fn guarded_toggle_like(s: &mut State, tx: &mut rune::Tx, uri: &str) {
    if tx.press_clicks() > 1 || tx.key_repeat() {
        return;
    }
    if let Some(point) = tx.press_point() {
        let dup = s.last_heart_press.is_some_and(|(at, x, y)| {
            at.elapsed().as_secs_f64() < tx.double_click_interval()
                && (point.window_x - x).abs() <= 16.0
                && (point.window_y - y).abs() <= 16.0
        });
        if dup {
            return;
        }
        s.last_heart_press = Some((std::time::Instant::now(), point.window_x, point.window_y));
    }
    s.toggle_like(uri.to_string());
}

/// Album art at display size: finished image if decoded, otherwise the placeholder block.
pub fn art_el(s: &State, url: Option<&str>, size: f32, radius: f32, t: &Theme) -> El {
    let mut e = el()
        .size(size, size)
        .radius(radius)
        .clip_rounded(radius)
        .fill(t.art_placeholder)
        .center();
    match url.and_then(|u| s.art.image(u)) {
        Some(img) => e = e.pixels_fit(img.pixels(), rune::SurfaceFit::Fill),
        None => e = e.child(icon(&icons::MUSIC, size * 0.45).color(t.text_faint)),
    }
    e
}

pub fn section_title(label: &str, t: &Theme) -> El {
    text(label.to_uppercase())
        .font(ty::LABEL_CAPS)
        .color(t.text_faint)
}

/// Centered empty-state for a page that has loaded but has nothing to show.
pub fn empty_state(title: &str, body: &str, t: &Theme) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .child(icon(&icons::MUSIC, 40.0).color(t.text_faint))
        .child(text(title).font(ty::SECTION).color(t.text))
        .child(text(body).font(ty::BODY).color(t.text_secondary))
}

/// Left-aligned empty state inside a list (detail pages, filtered views) — the centered
/// page version above reads wrong mid-list.
pub fn empty_block(title: &str, body: &str, t: &Theme) -> El {
    col()
        .w_full()
        .gap(4.0)
        .padding(12.0)
        .child(text(title).font(ty::SECTION).color(t.text))
        .child(text(body).font(ty::BODY).color(t.text_secondary).wrap())
}

/// Plain sidebar-weight label for rows that are buttons themselves (back row).
pub fn nav_row_text(label: String, t: &Theme) -> El {
    text(label).font(ty::SIDEBAR).color(t.text_secondary)
}
