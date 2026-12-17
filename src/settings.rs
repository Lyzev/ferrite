use crate::state::State;
use crate::theme::{Theme, ty};
use rune::{El, ScrollSpec, col, el, icon, row, text, text_input};
use rune_kit::ScrollBar as _;
use std::cell::Cell;

thread_local! {
    static PREGAIN_BEFORE_DRAG: Cell<Option<f64>> = const { Cell::new(None) };
    static TRANSITION_BEFORE_DRAG: Cell<Option<u32>> = const { Cell::new(None) };
}

const SHORTCUTS: &[(&str, &str)] = &[
    ("Space", "Play / pause (or play the focused track row)"),
    ("Enter", "Play the focused track row"),
    ("N / P", "Next / previous track"),
    ("S", "Shuffle on/off"),
    ("R", "Repeat off \u{2192} all \u{2192} one"),
    ("L", "Like the current track or focused row"),
    ("/", "Open Search"),
    (
        "Ctrl/Cmd+F",
        "Search, or focus the filter on Liked Songs and playlists/albums",
    ),
    ("Alt+Left", "Back from a detail page or Equalizer"),
    ("Esc", "Exit full-window lyrics, or clear a list filter"),
    ("F11", "Toggle fullscreen"),
    ("Media keys", "Always work, even while typing"),
];

pub fn settings_page(s: &State, t: &Theme, fullscreen: bool) -> El {
    let k = crate::theme::kit(t);
    let field = |edit: &rune::TextEdit,
                 key: &'static str,
                 label: &'static str,
                 placeholder: &'static str| {
        text_input(edit, ty::BODY)
            .key(key)
            .label(label)
            .single_line()
            .placeholder(placeholder, t.text_faint)
            .color(t.text)
            .w_full()
            .h(40.0)
            .padding(11.0)
            .radius(8.0)
            .fill(t.bg)
            .border(1.0, t.border)
    };

    // Explicit Save: fields used to persist only on Enter with no hint anywhere.
    let cid_input = s.client_id_input.text.trim();
    let cid_saved = s.settings.client_id.as_deref().unwrap_or("");
    let dev_input = if s.device_name_input.text.trim().is_empty() {
        "Ferrite"
    } else {
        s.device_name_input.text.trim()
    };
    let dirty = cid_input != cid_saved || dev_input != s.settings.device_name;
    let mut save_row = row().gap(10.0).center_y();
    if dirty {
        save_row = save_row
            .child(
                el().key("settings-save")
                    .role("button")
                    .label("Save changes")
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .h(36.0)
                    .px(14.0)
                    .radius(8.0)
                    .fill(t.accent)
                    .center()
                    .cursor(rune::Cursor::Pointer)
                    .child(text("Save changes").font(ty::ROW_TITLE).color(t.accent_ink))
                    .on_press(|s: &mut State| s.save_settings_from_inputs()),
            )
            .child(
                text("or press Enter in a field")
                    .font(ty::ROW_SECONDARY)
                    .color(t.text_faint),
            );
    }

    let switch_row = |label: &'static str, value: bool, on_toggle: fn(&mut State)| {
        row()
            .w_full()
            .center_y()
            .child(text(label).font(ty::BODY).color(t.text).grow(1.0))
            .child(
                rune_kit::Switch::new(value)
                    .flat()
                    .label(label)
                    .hide_label()
                    .on_toggle(on_toggle)
                    .build(&k),
            )
    };

    let general = col()
        .gap(12.0)
        .padding(16.0)
        .radius(10.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(text("Spotify Client ID").font(ty::ROW_TITLE).color(t.text))
        .child(
            field(
                &s.client_id_input,
                "settings-client-id",
                "Spotify Client ID",
                "Paste the ID from your Spotify developer app",
            )
            .on_edit(|s: &mut State| &mut s.client_id_input)
            .on_submit(|s: &mut State, _tx| s.save_settings_from_inputs()),
        )
        .child(
            text("A Client ID is a public identifier, not a secret \u{2014} it only matters that it matches your app registration.")
                .font(ty::ROW_SECONDARY)
                .color(t.text_faint)
                .wrap(),
        )
        .child(text("Connect device name").font(ty::ROW_TITLE).color(t.text))
        .child(
            field(
                &s.device_name_input,
                "settings-device-name",
                "Connect device name",
                "Ferrite (default)",
            )
            .on_edit(|s: &mut State| &mut s.device_name_input)
            .on_submit(|s: &mut State, _tx| s.save_settings_from_inputs()),
        )
        .child(
            text("Applies when local playback (re)starts.")
                .font(ty::ROW_SECONDARY)
                .color(t.text_faint),
        )
        .child(save_row)
        .child(switch_row("Always dark", s.settings.force_dark, |s: &mut State| {
            s.settings.force_dark = !s.settings.force_dark;
            crate::store::save_settings(&s.settings.clone());
        }))
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text("Launch at login").font(ty::BODY).color(t.text))
                        .child(
                            text("Start Ferrite automatically when you sign in")
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(
                    rune_kit::Switch::new(s.settings.launch_at_login)
                        .flat()
                        .label("Launch at login")
                        .hide_label()
                        .on_toggle(|s: &mut State| {
                            s.set_launch_at_login(!s.settings.launch_at_login);
                        })
                        .build(&k),
                ),
        )
        .child({
            let selected = crate::store::StartupMode::from_stored(&s.settings.startup_mode);
            let mode_btn = |mode: crate::store::StartupMode, label: &'static str| {
                let is_selected = selected == mode;
                el().key(format!("startup-mode-{}", mode.as_str()))
                    .role("radio")
                    .label(label)
                    .checked(is_selected)
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .h(34.0)
                    .px(12.0)
                    .radius(8.0)
                    .fill(if is_selected { t.accent } else { t.bg })
                    .border(1.0, if is_selected { t.accent } else { t.border })
                    .center()
                    .cursor(rune::Cursor::Pointer)
                    .hover(if is_selected { t.accent } else { t.hover })
                    .child(text(label).font(ty::ROW_TITLE).color(if is_selected {
                        t.accent_ink
                    } else {
                        t.text
                    }))
                    .on_press(move |s: &mut State| s.set_startup_mode(mode))
            };
            col()
                .w_full()
                .gap(8.0)
                .child(
                    col()
                        .w_full()
                        .gap(2.0)
                        .child(text("When launched at login").font(ty::BODY).color(t.text))
                        .child(
                            text("Normal opens a window, Minimized starts minimized, and Background starts hidden with no window. Reopen Ferrite to show a hidden window.")
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(
                    row()
                        .role("radiogroup")
                        .focus_group()
                        .gap(8.0)
                        .flex_wrap()
                        .child(mode_btn(crate::store::StartupMode::Normal, "Normal"))
                        .child(mode_btn(crate::store::StartupMode::Minimized, "Minimized"))
                        .child(mode_btn(crate::store::StartupMode::Background, "Background")),
                )
        })
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Run in background when closed")
                                .font(ty::BODY)
                                .color(t.text),
                        )
                        .child(
                            text("Keep playing when the window is closed; use the tray icon or reopen Ferrite to show it again")
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(
                    rune_kit::Switch::new(s.settings.run_in_background)
                        .flat()
                        .label("Run in background when closed")
                        .hide_label()
                        .on_toggle(|s: &mut State| {
                            s.set_run_in_background(!s.settings.run_in_background);
                        })
                        .build(&k),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text("Fullscreen").font(ty::BODY).color(t.text))
                        .child(
                            text("Normal fullscreen window (F11 toggles it anytime)")
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(
                    rune_kit::Switch::new(fullscreen)
                        .flat()
                        .label("Fullscreen")
                        .hide_label()
                        .on_toggle_tx(move |s: &mut State, tx: &mut rune::Tx| {
                            s.set_window_fullscreen(!fullscreen, tx);
                        })
                        .build(&k),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text("Borderless window").font(ty::BODY).color(t.text))
                        .child(
                            text("Frameless window that fills the display and keeps drag/resize handles (restarts Ferrite)")
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(
                    rune_kit::Switch::new(s.settings.borderless)
                        .flat()
                        .label("Borderless window")
                        .hide_label()
                        .on_toggle_tx(move |s: &mut State, tx: &mut rune::Tx| {
                            s.set_borderless_window(!s.settings.borderless, tx);
                        })
                        .build(&k),
                ),
        );

    let bitrate_btn = |kbps: u32, label: &'static str| {
        let selected = s.settings.bitrate == kbps;
        el().key(format!("bitrate-{kbps}"))
            .role("radio")
            .label(label)
            .checked(selected)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .h(36.0)
            .px(14.0)
            .radius(8.0)
            .fill(if selected { t.accent } else { t.bg })
            .border(1.0, if selected { t.accent } else { t.border })
            .center()
            .cursor(rune::Cursor::Pointer)
            .hover(if selected { t.accent } else { t.hover })
            .child(text(label).font(ty::ROW_TITLE).color(if selected {
                t.accent_ink
            } else {
                t.text
            }))
            .on_press(move |s: &mut State| {
                if s.settings.bitrate == kbps {
                    return;
                }
                s.settings.bitrate = kbps;
                crate::store::save_settings(&s.settings.clone());
                s.schedule_player_restart();
            })
    };
    let pregain_db = s.settings.normalisation_pregain_db.clamp(-12.0, 12.0);
    let norm_btn = |kind: &'static str, label: &'static str| {
        let selected = s.settings.normalisation_type == kind;
        el().key(format!("norm-type-{kind}"))
            .role("radio")
            .label(label)
            .checked(selected)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .h(34.0)
            .px(12.0)
            .radius(8.0)
            .fill(if selected { t.accent } else { t.bg })
            .border(1.0, if selected { t.accent } else { t.border })
            .center()
            .cursor(rune::Cursor::Pointer)
            .hover(if selected { t.accent } else { t.hover })
            .child(text(label).font(ty::ROW_TITLE).color(if selected {
                t.accent_ink
            } else {
                t.text
            }))
            .on_press(move |s: &mut State| {
                if s.settings.normalisation_type == kind {
                    return;
                }
                s.settings.normalisation_type = kind.to_string();
                crate::store::save_settings(&s.settings.clone());
                // Live update the running player (a no-op while normalization
                // is off; the choice just persists for next time).
                if s.settings.normalisation {
                    s.apply_normalisation();
                }
            })
    };
    let type_row = row()
        .w_full()
        .center_y()
        .flex_wrap()
        .gap(8.0)
        .child(
            text("Normalize by")
                .font(ty::BODY)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            row()
                .role("radiogroup")
                .focus_group()
                .gap(8.0)
                .flex_wrap()
                .child(norm_btn("auto", "Auto"))
                .child(norm_btn("track", "Per track"))
                .child(norm_btn("album", "Per album")),
        );
    let slider_row = row()
        .w_full()
        .center_y()
        .flex_wrap()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(200.0)
                .gap(2.0)
                .child(text("Loudness offset").font(ty::BODY).color(t.text))
                .child(
                    text("Shifts the normalized level up or down")
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        )
        .child(
            row()
                .gap(12.0)
                .center_y()
                .child(
                    rune_kit::Slider::new("norm-pregain", pregain_db as f32)
                        .range(-12.0..=12.0)
                        .step(0.5)
                        .control_size(rune_kit::ControlSize::Small)
                        .label("Loudness offset")
                        .hide_label()
                        .value_text(format!("{pregain_db:+.1} dB"))
                        .width(180.0)
                        .disabled(!s.settings.normalisation)
                        .on_change(|s: &mut State, v, done| {
                            let value = v.clamp(-12.0, 12.0) as f64;
                            if done {
                                PREGAIN_BEFORE_DRAG.with(|cell| cell.set(None));
                                s.settings.normalisation_pregain_db = value;
                                crate::store::save_settings(&s.settings.clone());
                                s.apply_normalisation();
                                s.version += 1;
                            } else {
                                PREGAIN_BEFORE_DRAG.with(|cell| {
                                    if cell.get().is_none() {
                                        cell.set(Some(s.settings.normalisation_pregain_db));
                                    }
                                });
                                s.settings.normalisation_pregain_db = value;
                            }
                        })
                        .on_cancel(|s: &mut State| {
                            let before = PREGAIN_BEFORE_DRAG.with(|cell| cell.take());
                            if let Some(before) = before {
                                s.settings.normalisation_pregain_db = before.clamp(-12.0, 12.0);
                                crate::store::save_settings(&s.settings.clone());
                                s.apply_normalisation();
                                s.version += 1;
                            }
                        })
                        .build(&k),
                )
                .child(
                    text(format!("{pregain_db:+.1} dB"))
                        .font(ty::ROW_TITLE)
                        .color(t.text_secondary)
                        .w(56.0),
                ),
        );
    let audio = col()
        .gap(12.0)
        .padding(16.0)
        .radius(10.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(
            el()
                .key("settings-eq")
                .role("button")
                .label("Equalizer")
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .w_full()
                .h(44.0)
                .px(12.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .fill(t.bg)
                .border(1.0, t.border)
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .child(icon(&crate::icons::SLIDERS, 18.0).color(t.text_secondary))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(0.0)
                        .child(text("Equalizer").font(ty::ROW_TITLE).color(t.text))
                        .child(
                            text("Tone controls for playback on this computer")
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary)
                                .single_line()
                                .truncate(),
                        ),
                )
                .child(icon(&crate::icons::CHEVRON_RIGHT, 16.0).color(t.text_faint))
                .on_press(|s: &mut State| {
                    s.origin_page = Some(crate::state::Page::Settings);
                    s.page = crate::state::Page::Eq;
                    s.popover = None;
                    s.context_menu = None;
                    s.account_confirm_sign_out = false;
                    s.status = None;
                    s.confirm_sign_out = false;
                }),
        )
        .child(text("Streaming quality").font(ty::ROW_TITLE).color(t.text))
        .child(
            row()
                .w_full()
                .role("radiogroup")
                .focus_group()
                .gap(8.0)
                .flex_wrap()
                .child(bitrate_btn(96, "96 kbps \u{00b7} Data saver"))
                .child(bitrate_btn(160, "160 kbps \u{00b7} Balanced"))
                .child(bitrate_btn(320, "320 kbps \u{00b7} Highest")),
        )
        .child(switch_row("Gapless playback", s.settings.gapless, |s: &mut State| {
            s.settings.gapless = !s.settings.gapless;
            crate::store::save_settings(&s.settings.clone());
            s.schedule_player_restart();
        }))
        .child(switch_row(
            "Normalize loudness",
            s.settings.normalisation,
            |s: &mut State| {
                s.settings.normalisation = !s.settings.normalisation;
                crate::store::save_settings(&s.settings.clone());
                s.apply_normalisation();
            },
        ))
        .child(type_row)
        .child(slider_row)
        .child(
            text(if s.is_local_target() {
                "Applies to local playback immediately, without interrupting the current track."
            } else {
                "Applies when playing on this computer; you\u{2019}re currently on another device, so nothing audible changes here."
            })
            .font(ty::ROW_SECONDARY)
            .color(t.text_faint)
            .wrap(),
        );

    let lyrics = col()
        .gap(12.0)
        .padding(16.0)
        .radius(10.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(switch_row(
            "Show cover art",
            s.settings.lyrics_show_cover,
            |s: &mut State| {
                s.settings.lyrics_show_cover = !s.settings.lyrics_show_cover;
                crate::store::save_settings(&s.settings.clone());
                s.ensure_lyrics_art();
            },
        ))
        .child(switch_row(
            "Blurred cover backdrop",
            s.settings.lyrics_blur_backdrop,
            |s: &mut State| {
                s.settings.lyrics_blur_backdrop = !s.settings.lyrics_blur_backdrop;
                crate::store::save_settings(&s.settings.clone());
                s.ensure_lyrics_art();
            },
        ))
        .child(switch_row(
            "Glow active line",
            s.settings.lyrics_glow_active,
            |s: &mut State| {
                s.settings.lyrics_glow_active = !s.settings.lyrics_glow_active;
                crate::store::save_settings(&s.settings.clone());
            },
        ))
        .child(switch_row(
            "Animate active lyrics",
            s.settings.lyrics_animate_active,
            |s: &mut State| {
                s.settings.lyrics_animate_active = !s.settings.lyrics_animate_active;
                crate::store::save_settings(&s.settings.clone());
            },
        ))
        .child(switch_row(
            "Always center active lyric",
            s.settings.lyrics_center_active,
            |s: &mut State| {
                s.settings.lyrics_center_active = !s.settings.lyrics_center_active;
                if s.settings.lyrics_center_active {
                    s.lyrics.scroll_locked = false;
                    s.lyrics.recenter_requested = true;
                }
                crate::store::save_settings(&s.settings.clone());
                s.version += 1;
            },
        ))
        .child(switch_row(
            "Smooth song transitions",
            s.settings.lyrics_track_transition,
            |s: &mut State| {
                s.settings.lyrics_track_transition = !s.settings.lyrics_track_transition;
                crate::store::save_settings(&s.settings.clone());
                s.version += 1;
            },
        ))
        .child({
            let selected_style = s.settings.lyrics_track_transition_style.as_str();
            let style_btn = |kind: &'static str, label: &'static str| {
                let selected = selected_style == kind;
                el().key(format!("lyrics-transition-style-{kind}"))
                    .role("radio")
                    .label(label)
                    .checked(selected)
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .h(32.0)
                    .px(12.0)
                    .radius(8.0)
                    .fill(if selected { t.accent } else { t.bg })
                    .border(1.0, if selected { t.accent } else { t.border })
                    .center()
                    .cursor(rune::Cursor::Pointer)
                    .hover(if selected { t.accent } else { t.hover })
                    .child(text(label).font(ty::ROW_TITLE).color(if selected {
                        t.accent_ink
                    } else {
                        t.text
                    }))
                    .on_press(move |s: &mut State| {
                        if s.settings.lyrics_track_transition_style == kind {
                            return;
                        }
                        s.settings.lyrics_track_transition_style = kind.to_string();
                        crate::store::save_settings(&s.settings.clone());
                        s.version += 1;
                    })
            };
            row()
                .w_full()
                .center_y()
                .flex_wrap()
                .gap(8.0)
                .child(
                    text("Full-window transition style")
                        .font(ty::BODY)
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .role("radiogroup")
                        .focus_group()
                        .gap(8.0)
                        .flex_wrap()
                        .child(style_btn("fade", "Fade"))
                        .child(style_btn("slide", "Slide"))
                        .child(style_btn("blur", "Blur")),
                )
        })
        .child({
            let ms = s
                .settings
                .lyrics_track_transition_ms
                .clamp(150, 1500);
            row()
                .w_full()
                .center_y()
                .flex_wrap()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(200.0)
                        .gap(2.0)
                        .child(text("Transition speed").font(ty::BODY).color(t.text))
                        .child(
                            text("Duration of full-window song changes")
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(
                    row()
                        .gap(12.0)
                        .center_y()
                        .child(
                            rune_kit::Slider::new("lyrics-transition-speed", ms as f32)
                                .range(150.0..=1500.0)
                                .step(50.0)
                                .control_size(rune_kit::ControlSize::Small)
                                .label("Transition speed")
                                .hide_label()
                                .value_text(format!("{:.2}s", ms as f32 / 1000.0))
                                .width(160.0)
                                .disabled(!s.settings.lyrics_track_transition)
                                .on_change(|s: &mut State, v, done| {
                                    let ms = v.round().clamp(150.0, 1500.0) as u32;
                                    if done {
                                        TRANSITION_BEFORE_DRAG.with(|cell| cell.set(None));
                                        s.settings.lyrics_track_transition_ms = ms;
                                        crate::store::save_settings(&s.settings.clone());
                                        s.version += 1;
                                    } else {
                                        TRANSITION_BEFORE_DRAG.with(|cell| {
                                            if cell.get().is_none() {
                                                cell.set(Some(
                                                    s.settings.lyrics_track_transition_ms,
                                                ));
                                            }
                                        });
                                        s.settings.lyrics_track_transition_ms = ms;
                                    }
                                })
                                .on_cancel(|s: &mut State| {
                                    let before = TRANSITION_BEFORE_DRAG.with(|cell| cell.take());
                                    if let Some(before) = before {
                                        s.settings.lyrics_track_transition_ms = before;
                                        crate::store::save_settings(&s.settings.clone());
                                        s.version += 1;
                                    }
                                })
                                .build(&k),
                        )
                        .child(
                            text(format!("{:.2}s", ms as f32 / 1000.0))
                                .font(ty::ROW_TITLE)
                                .color(t.text_secondary)
                                .w(48.0),
                        ),
                )
        })
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text("Lyric timing").font(ty::ROW_TITLE).color(t.text))
                        .child(
                            text("Fine-tune this track or set a default delay for all tracks.")
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_faint)
                                .wrap(),
                        ),
                )
                .child(
                    el().key("settings-lyrics-timing")
                        .role("button")
                        .label("Adjust lyric timing")
                        .focusable(true)
                        .press_on_return()
                        .focus_ring(2.0, 2.0, t.accent)
                        .h(34.0)
                        .px(12.0)
                        .radius(8.0)
                        .fill(t.bg)
                        .border(1.0, t.border)
                        .center()
                        .cursor(rune::Cursor::Pointer)
                        .hover(t.hover)
                        .child(text("Adjust\u{2026}").font(ty::ROW_TITLE).color(t.text))
                        .on_press(|s: &mut State| s.open_lyrics_timing()),
                ),
        )
        .child(
            text("Visuals for the lyrics panel. Animated characters fill in with the active synced line's timing while music is playing and respect Reduce Motion. Full-window transitions also respect Reduce Motion.")
                .font(ty::ROW_SECONDARY)
                .color(t.text_faint)
                .wrap(),
        );

    let name = s.display_name.clone().unwrap_or_default();
    let mut sign_out_btn = el()
        .key("sign-out")
        .role("button")
        .label("Sign out")
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .h(40.0)
        .px(16.0)
        .radius(8.0)
        .center();
    if name.is_empty() {
        sign_out_btn = sign_out_btn
            .disabled(true)
            .fill(t.bg)
            .border(1.0, t.border)
            .child(text("Sign out").font(ty::ROW_TITLE).color(t.text_faint));
    } else if s.confirm_sign_out {
        sign_out_btn = sign_out_btn
            .fill(t.danger)
            .cursor(rune::Cursor::Pointer)
            .child(text("Confirm sign out?").font(ty::ROW_TITLE).color(t.bar))
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                s.sign_out();
                tx.focus("client-id", true);
            });
    } else {
        sign_out_btn = sign_out_btn
            .fill(t.bg)
            .border(1.0, t.danger)
            .cursor(rune::Cursor::Pointer)
            .hover(t.hover)
            .child(text("Sign out").font(ty::ROW_TITLE).color(t.danger))
            .on_press(|s: &mut State| s.confirm_sign_out = true);
    }
    let mut account_row = row()
        .w_full()
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(if name.is_empty() {
                        "Not signed in".to_string()
                    } else {
                        name.clone()
                    })
                    .font(ty::SECTION)
                    .color(t.text)
                    .single_line()
                    .truncate(),
                )
                .child(
                    text(product_label(&s.product))
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary)
                        .single_line()
                        .truncate(),
                ),
        )
        .child(sign_out_btn);
    if s.confirm_sign_out {
        account_row = account_row.child(
            el().key("sign-out-cancel")
                .role("button")
                .label("Keep signed in")
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .h(40.0)
                .px(12.0)
                .radius(8.0)
                .center()
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .child(text("Keep signed in").font(ty::ROW_TITLE).color(t.text))
                .on_press(|s: &mut State| s.confirm_sign_out = false),
        );
    }
    let account = col()
        .gap(4.0)
        .padding(16.0)
        .radius(10.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(account_row);

    let mut keys_col = col().gap(8.0);
    for &(key, desc) in SHORTCUTS {
        keys_col = keys_col.child(
            row()
                .w_full()
                .gap(16.0)
                .child(text(key).font(ty::ROW_TITLE).color(t.text).w(120.0))
                .child(
                    text(desc)
                        .font(ty::BODY)
                        .color(t.text_secondary)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        );
    }
    let keyboard = col()
        .gap(12.0)
        .padding(16.0)
        .radius(10.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(keys_col);

    let about = col()
        .gap(8.0)
        .padding(16.0)
        .radius(10.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(
            text(format!(
                "Ferrite {} \u{00b7} AGPL-3.0 License",
                env!("CARGO_PKG_VERSION")
            ))
            .font(ty::BODY)
            .color(t.text),
        )
        .child(
            text("Native Spotify client built with Rust, Rune, and librespot. Not affiliated with or endorsed by Spotify.")
                .font(ty::ROW_SECONDARY)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(
            el()
                .key("about-source")
                .role("button")
                .label("Source code on GitHub")
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .h(32.0)
                .center_y()
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .child(text("github.com/Lyzev/ferrite").font(ty::ROW_TITLE).color(t.accent))
                .on_press(|_: &mut State, tx: &mut rune::Tx| {
                    let _ = tx.open_url("https://github.com/Lyzev/ferrite");
                }),
        );

    col()
        .key("settings-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .max_w(680.0)
                .min_w(0.0)
                .padding(24.0)
                .gap(16.0)
                .child(text("Settings").font(ty::PAGE_TITLE).color(t.text))
                .child(crate::widgets::section_title("Account", t))
                .child(account)
                .child(crate::widgets::section_title("General", t))
                .child(general)
                .child(crate::widgets::section_title("Audio", t))
                .child(audio)
                .child(crate::widgets::section_title("Lyrics", t))
                .child(lyrics)
                .child(crate::widgets::section_title("Keyboard", t))
                .child(keyboard)
                .child(crate::widgets::section_title("About", t))
                .child(about),
        )
        .scroll_bar_styled(crate::theme::scroll_style(t))
}

fn product_label(product: &str) -> String {
    match product {
        "" => "Spotify account".to_string(),
        "premium" => "Premium account".to_string(),
        "free" => "Free account".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{SHORTCUTS, product_label};

    #[test]
    fn shortcut_list_documents_back_escape_fullscreen_and_filter_search() {
        let find = |key: &str| {
            SHORTCUTS
                .iter()
                .find(|(entry, _)| *entry == key)
                .map(|(_, desc)| *desc)
        };
        assert!(find("Esc").is_some_and(|d| d.contains("full-window lyrics")));
        assert!(find("F11").is_some_and(|d| d == "Toggle fullscreen"));
        assert!(find("Alt+Left").is_some_and(|d| d.contains("Back")));
        assert!(find("Ctrl/Cmd+F").is_some_and(|d| d.contains("filter") && d.contains("Search")));
        assert!(find("/").is_some_and(|d| d.contains("Search")));
    }

    #[test]
    fn shortcut_list_entries_are_unique_and_trimmed() {
        use std::collections::HashSet;

        let mut keys = HashSet::new();
        for &(key, desc) in SHORTCUTS {
            assert!(!key.is_empty(), "empty shortcut key");
            assert_eq!(key.trim(), key, "untrimmed shortcut key {key:?}");
            assert!(!desc.is_empty(), "empty description for {key:?}");
            assert_eq!(desc.trim(), desc, "untrimmed description for {key:?}");
            assert!(keys.insert(key), "duplicate shortcut key {key:?}");
        }
        let required = [
            "Space",
            "Enter",
            "N / P",
            "S",
            "R",
            "L",
            "/",
            "Ctrl/Cmd+F",
            "Alt+Left",
            "Esc",
            "F11",
            "Media keys",
        ];
        for key in required {
            assert!(keys.contains(key), "missing shortcut {key:?}");
        }
    }

    #[test]
    fn product_label_maps_known_products_and_preserves_unknowns() {
        assert_eq!(product_label(""), "Spotify account");
        assert_eq!(product_label("premium"), "Premium account");
        assert_eq!(product_label("free"), "Free account");

        for other in [
            "Premium",
            "FREE",
            "premium ",
            " premium",
            "open",
            "premium\u{00a0}",
            "\u{e9}premium",
            "unknown-product",
        ] {
            assert_eq!(product_label(other), other, "input {other:?}");
        }

        for known in ["premium", "free", ""] {
            let prefixed = format!("x{known}");
            assert_eq!(product_label(&prefixed), prefixed);
            let suffixed = format!("{known}x");
            assert_eq!(product_label(&suffixed), suffixed);
        }
    }
}
