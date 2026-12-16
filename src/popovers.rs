//! Devices + Queue popover contents (bounded scroll lists, pinned refresh).

use crate::icons;
use crate::model::fmt_duration;
use crate::state::State;
use crate::theme::{Theme, ty};
use crate::widgets;
use rune::{Cursor, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::ScrollBar as _;

pub(crate) fn device_icon(kind: &str) -> &'static rune::Icon {
    let k = kind.to_lowercase();
    if k.contains("phone") {
        &icons::PHONE
    } else if k.contains("speaker") {
        &icons::VOLUME
    } else {
        &icons::DEVICES
    }
}

pub(crate) fn account_content(s: &State, t: &Theme) -> El {
    let name = s.display_name.clone().unwrap_or_default();
    let initial: String = name
        .trim()
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_string());
    let menu_row = |key: &'static str,
                    label: &'static str,
                    ic: &'static rune::Icon,
                    danger: bool,
                    armed: bool,
                    selected: bool,
                    handler: fn(&mut State)| {
        let ink = if armed {
            t.bar
        } else if danger {
            t.danger
        } else {
            t.text
        };
        el().key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .checked(armed || selected)
            .w_full()
            .h(40.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .fill(if armed {
                t.danger
            } else if selected {
                t.selected
            } else {
                rune::Color::TRANSPARENT
            })
            .cursor(Cursor::Pointer)
            .hover(if armed { t.danger } else { t.hover })
            .child(icon(ic, 18.0).color(if armed {
                t.bar
            } else if danger {
                t.danger
            } else {
                t.text_secondary
            }))
            .child(text(label).font(ty::BODY).color(ink).grow(1.0))
            .on_press(handler)
    };
    let (sign_out_label, sign_out_handler): (&'static str, fn(&mut State)) =
        if s.account_confirm_sign_out {
            ("Confirm sign out?", |s: &mut State| {
                s.popover = None;
                s.sign_out();
            })
        } else {
            ("Sign out", |s: &mut State| {
                s.account_confirm_sign_out = true
            })
        };
    col()
        .w(264.0)
        .gap(2.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .px(10.0)
                .pt(6.0)
                .pb(8.0)
                .child(
                    el().size(32.0, 32.0)
                        .radius(16.0)
                        .fill(t.raised)
                        .center()
                        .child(text(initial).font(ty::SECTION).color(t.text)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(0.0)
                        .child(
                            text(name)
                                .font(ty::ROW_TITLE)
                                .color(t.text)
                                .single_line()
                                .truncate(),
                        )
                        .child(
                            text(crate::view::product_label(&s.product))
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary),
                        ),
                ),
        )
        .child(el().h(1.0).fill(t.border).mx(8.0))
        .child(menu_row(
            "account-settings",
            "Settings",
            &icons::GEAR,
            false,
            false,
            s.page == crate::state::Page::Settings,
            |s: &mut State| s.open_page(crate::state::Page::Settings),
        ))
        .child(menu_row(
            "account-sign-out",
            sign_out_label,
            &icons::LOGOUT,
            true,
            s.account_confirm_sign_out,
            false,
            sign_out_handler,
        ))
}

pub(crate) fn devices_content(s: &State, t: &Theme) -> El {
    let local = s.is_local_target();
    // Pinned "this computer" row: always present, checked when local, plays here when remote.
    let here = if local {
        el().key("device-here")
            .role("button")
            .label("This computer — Ferrite (current)")
            .checked(true)
            .w_full()
            .h(44.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .fill(t.selected)
            .disabled(true)
            .child(icon(&icons::DEVICES, 18.0).color(t.accent))
            .child(
                text("This computer — Ferrite")
                    .font(ty::BODY)
                    .color(t.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line()
                    .truncate(),
            )
            .child(text("Current").font(ty::ROW_SECONDARY).color(t.accent))
    } else {
        el().key("device-here")
            .role("button")
            .label("Play on this computer")
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .w_full()
            .h(44.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .cursor(Cursor::Pointer)
            .hover(t.hover)
            .child(icon(&icons::DEVICES, 18.0).color(t.text_secondary))
            .child(
                text("Play on this computer")
                    .font(ty::BODY)
                    .color(t.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line()
                    .truncate(),
            )
            .child(
                text("Ferrite")
                    .font(ty::ROW_SECONDARY)
                    .color(t.text_secondary),
            )
            .on_press(|s: &mut State| {
                s.play_here();
                s.popover = None;
            })
    };

    let mut list = col().w_full().gap(2.0);
    if s.devices.is_empty() {
        let msg = if s.devices_loading {
            "Loading devices\u{2026}"
        } else {
            "No other devices found. Open Spotify on a phone, speaker, or desktop app, then press Refresh."
        };
        list = list.child(text(msg).font(ty::BODY).color(t.text_secondary).wrap());
    }
    let active_id = s
        .playback
        .snapshot
        .as_ref()
        .and_then(|snap| snap.device.as_ref())
        .map(|d| d.id.clone());
    for dev in &s.devices {
        let is_active = active_id.as_deref() == Some(dev.id.as_str());
        let id = dev.id.clone();
        let mut drow = row()
            .key(format!("device-{}", dev.id))
            .role("button")
            .label(dev.name.clone())
            .checked(is_active)
            .w_full()
            .h(44.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .fill(if is_active {
                t.selected
            } else {
                rune::Color::TRANSPARENT
            })
            .child(icon(device_icon(&dev.kind), 18.0).color(t.text_secondary))
            .child(
                text(dev.name.clone())
                    .font(ty::BODY)
                    .color(t.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line()
                    .truncate(),
            )
            .child(if is_active {
                text("Current").font(ty::ROW_SECONDARY).color(t.accent)
            } else {
                text(match dev.volume_percent {
                    Some(v) => format!("{} \u{00b7} {v}%", dev.kind),
                    None => dev.kind.clone(),
                })
                .font(ty::ROW_SECONDARY)
                .color(t.text_secondary)
            });
        if is_active {
            drow = drow.disabled(true);
        } else {
            drow = drow
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .cursor(Cursor::Pointer)
                .hover(t.hover)
                .on_press(move |s: &mut State| {
                    s.transfer(id.clone());
                    s.popover = None;
                });
        }
        list = list.child(drow);
    }
    // Bounded scroll region sized to the rows present (never taller than ~300pt).
    let list_h = if s.devices.is_empty() {
        72.0
    } else {
        ((s.devices.len() as f32) * 46.0).clamp(46.0, 300.0)
    };
    let list = col()
        .key("devices-scroll")
        .w_full()
        .h(list_h)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
        .scroll_bar_styled(crate::theme::scroll_style(t));

    let mut refresh = el()
        .key("devices-refresh")
        .role("button")
        .label(if s.devices_loading {
            "Refreshing devices…"
        } else {
            "Refresh devices"
        })
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .center()
        .center_y()
        .child(icon(&icons::REFRESH, 15.0).color(t.text_secondary))
        .child(
            text(if s.devices_loading {
                "Refreshing…"
            } else {
                "Refresh"
            })
            .font(ty::ROW_TITLE)
            .color(t.text),
        );
    if !s.devices_loading {
        refresh = refresh
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .cursor(Cursor::Pointer)
            .hover(t.hover)
            .on_press(|s: &mut State| s.refresh_devices());
    } else {
        refresh = refresh.disabled(true);
    }

    col()
        .w(296.0)
        .gap(6.0)
        .padding(6.0)
        .child(here)
        .child(el().h(1.0).fill(t.border))
        .child(list)
        .child(row().w_full().justify_end().child(refresh))
}

pub(crate) fn queue_content(s: &State, t: &Theme) -> El {
    let local = s.is_local_target();
    // Now-playing header row (not clickable): the current track is not part of the
    // upcoming queue lists on either target.
    let current: Option<(String, String, Option<String>, u64)> = if local {
        s.playback
            .track()
            .filter(|tr| !tr.title.is_empty())
            .map(|tr| {
                (
                    tr.title.clone(),
                    tr.artist.clone(),
                    tr.art(64),
                    tr.duration_ms,
                )
            })
    } else {
        s.queue_current.as_ref().map(|tr| {
            (
                tr.title.clone(),
                tr.artist.clone(),
                tr.art(64),
                tr.duration_ms,
            )
        })
    };
    let mut outer = col()
        .key("queue-scroll-wrap")
        .w(296.0)
        .gap(6.0)
        .padding(6.0);
    if let Some((title, artist, art_url, duration_ms)) = current {
        let state = if s.playback.is_playing() {
            "Playing"
        } else {
            "Paused"
        };
        outer = outer.child(
            row()
                .key("queue-current")
                .w_full()
                .h(48.0)
                .px(8.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .fill(t.selected)
                .child(widgets::art_el(s, art_url.as_deref(), 32.0, 4.0, t))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(title)
                                .font(ty::ROW_TITLE)
                                .color(t.accent)
                                .single_line()
                                .truncate(),
                        )
                        .child(
                            text(format!("{artist} \u{00b7} {state}"))
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary)
                                .single_line()
                                .truncate(),
                        ),
                )
                .child(
                    text(fmt_duration(duration_ms))
                        .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                        .color(t.text_secondary),
                ),
        );
        outer = outer.child(el().h(1.0).fill(t.border));
    }

    let mut list = col().w_full().gap(2.0);
    if s.queue_tracks.is_empty() {
        let msg = if s.queue_loading {
            "Loading queue\u{2026}"
        } else {
            "The queue is empty. Right-click a track and choose \u{201c}Add to queue\u{201d}."
        };
        list = list.child(text(msg).font(ty::BODY).color(t.text_secondary).wrap());
    }
    for (i, tr) in s.queue_tracks.iter().enumerate() {
        let mut qrow = row()
            .key(format!("queue-{i}-{}", tr.id))
            .role("button")
            .label(format!("{} \u{2014} {}", tr.title, tr.artist))
            .w_full()
            .h(48.0)
            .px(8.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .child(widgets::art_el(s, tr.art(64).as_deref(), 32.0, 4.0, t))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(tr.title.clone())
                            .font(ty::ROW_TITLE)
                            .color(t.text)
                            .single_line()
                            .truncate(),
                    )
                    .child(
                        text(tr.artist.clone())
                            .font(ty::ROW_SECONDARY)
                            .color(t.text_secondary)
                            .single_line()
                            .truncate(),
                    ),
            )
            .child(
                text(fmt_duration(tr.duration_ms))
                    .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                    .color(t.text_secondary),
            );
        if tr.uri.is_empty() {
            // Placeholder for an unidentifiable queue entry: nothing to jump to.
            qrow = qrow.disabled(true);
        } else {
            qrow = qrow
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .cursor(Cursor::Pointer)
                .hover(t.hover)
                .on_press(move |s: &mut State| s.play_queue_from(i));
        }
        list = list.child(qrow);
    }
    let list_h = if s.queue_tracks.is_empty() {
        56.0
    } else {
        ((s.queue_tracks.len() as f32) * 50.0).clamp(50.0, 320.0)
    };

    let mut refresh = el()
        .key("queue-refresh")
        .role("button")
        .label(if s.queue_loading {
            "Refreshing queue\u{2026}"
        } else {
            "Refresh queue"
        })
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .center()
        .center_y()
        .child(icon(&icons::REFRESH, 15.0).color(t.text_secondary))
        .child(
            text(if s.queue_loading {
                "Refreshing\u{2026}"
            } else {
                "Refresh"
            })
            .font(ty::ROW_TITLE)
            .color(t.text),
        );
    if s.queue_loading {
        refresh = refresh.disabled(true);
    } else {
        refresh = refresh
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .cursor(Cursor::Pointer)
            .hover(t.hover)
            .on_press(|s: &mut State| s.refresh_queue());
    }

    if local && s.queue_uris.len() > 30 {
        outer = outer.child(
            text(format!(
                "Showing the first 30 of {} queued tracks",
                s.queue_uris.len()
            ))
            .font(ty::ROW_SECONDARY)
            .color(t.text_faint),
        );
    }
    outer
        .child(
            col()
                .key("queue-scroll")
                .w_full()
                .h(list_h)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list)
                .scroll_bar_styled(crate::theme::scroll_style(t)),
        )
        .child(row().w_full().justify_end().child(refresh))
}
