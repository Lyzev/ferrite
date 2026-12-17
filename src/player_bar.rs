//! Now-playing bar: track identity + like, transport + seek, queue/devices popovers,
//! EQ, volume. Every control shows an honest state: disabled when nothing is loaded,
//! a spinner while a play/pause command awaits confirmation.

use crate::icons;
use crate::model::{RepeatMode, fmt_duration};
use crate::state::{Page, Pop, State};
use crate::theme::{Theme, ty};
use crate::widgets;
use rune::{Cursor, El, col, el, icon, row, text};
use rune_kit::{Loader, Placement, Popover};

pub fn bar(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    let k = crate::theme::kit(t);
    let track = s.playback.track();
    let snapshot = s.playback.snapshot.as_ref();
    let playing = s.playback.is_playing();
    let has_track = track.is_some();
    let duration_ms = snapshot.map(|snap| snap.duration_ms).unwrap_or(0);
    let progress_ms = s.playback.display_ms.min(if duration_ms == 0 {
        s.playback.display_ms
    } else {
        duration_ms
    });
    let pending = s.playback.play_pending;
    let our_id = s.our_device_id();
    let remote_dev = snapshot
        .and_then(|snap| snap.device.as_ref())
        .filter(|d| Some(&d.id) != our_id.as_ref());

    let left = match track {
        Some(tr) => {
            let liked = s.is_liked(&tr.uri);
            let title = if tr.title.is_empty() {
                "Loading track…".to_string()
            } else {
                tr.title.clone()
            };
            let artist = tr.artist.clone();
            let device_suffix = match remote_dev {
                Some(dev) => {
                    let name: String = dev.name.chars().take(28).collect();
                    let ellipsis = if dev.name.chars().count() > 28 {
                        "\u{2026}"
                    } else {
                        ""
                    };
                    format!(" · on {name}{ellipsis}")
                }
                None => String::new(),
            };
            let heart_label = if liked == Some(true) {
                format!("Unlike {title}")
            } else {
                format!("Like {title}")
            };
            let mut heart = el()
                .key("bar-like")
                .role("button")
                .label(heart_label.clone())
                .help(heart_label)
                .checked(liked == Some(true))
                .size(36.0, 36.0)
                .radius(18.0)
                .center()
                .cursor(Cursor::Pointer)
                .hover(t.hover)
                .child(
                    icon(
                        if liked == Some(true) {
                            &icons::HEART_FILLED
                        } else {
                            &icons::HEART
                        },
                        18.0,
                    )
                    .color(if liked == Some(true) {
                        t.accent
                    } else {
                        t.text_secondary
                    }),
                );
            if liked.is_some() {
                let uri = tr.uri.clone();
                heart = heart
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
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
                            s.last_heart_press =
                                Some((std::time::Instant::now(), point.window_x, point.window_y));
                        }
                        s.toggle_like(uri.clone());
                    });
            } else {
                heart = heart.disabled(true);
            }
            row()
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .center_y()
                .child(widgets::art_el(s, tr.art(96).as_deref(), 48.0, 4.0, t))
                .child(
                    // Keep the metadata hug-content so the heart sits next to
                    // short titles/artists; cap it so long text truncates in
                    // the 344px left slot (344 - art 48 - heart 36 - gaps 24).
                    col()
                        .w_fit()
                        .max_w(236.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(title)
                                .font(ty::TRACK_TITLE)
                                .color(t.text)
                                .single_line()
                                .truncate(),
                        )
                        .child(
                            row()
                                .w_fit()
                                .max_w_full()
                                .min_w(0.0)
                                .center_y()
                                .child(
                                    text(artist)
                                        .font(ty::ROW_SECONDARY)
                                        .color(t.text_secondary)
                                        .min_w(0.0)
                                        .single_line()
                                        .truncate()
                                        .shrink_by(1.0),
                                )
                                .child(
                                    text(device_suffix)
                                        .font(ty::ROW_SECONDARY)
                                        .color(t.text_secondary)
                                        .min_w(0.0)
                                        .single_line()
                                        .truncate()
                                        .shrink_by(12.0),
                                ),
                        ),
                )
                .child(heart)
        }
        None => row()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .center_y()
            .child(widgets::art_el(s, None, 48.0, 4.0, t))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text("Nothing playing")
                            .font(ty::ROW_TITLE)
                            .color(t.text_secondary)
                            .single_line()
                            .truncate(),
                    )
                    .child(
                        text("Pick a track to play")
                            .font(ty::ROW_SECONDARY)
                            .color(t.text_faint)
                            .single_line()
                            .truncate(),
                    ),
            )
            // Reserve the heart slot so the text column width matches the loaded state.
            .child(el().size(36.0, 36.0)),
    };

    let shuffle_on = snapshot.map(|snap| snap.shuffle).unwrap_or(false);
    let repeat_mode = snapshot.map(|snap| snap.repeat).unwrap_or(RepeatMode::Off);

    // Four-state play button: nothing loaded (dim, disabled), paused (accent play),
    // playing (accent pause, checked), awaiting confirmation (spinner, still pressable
    // to reverse the pending command).
    let play_btn = if !has_track && pending.is_none() {
        el().key("play-pause")
            .role("button")
            .label("Play")
            .help("Play")
            .checked(false)
            .size(42.0, 42.0)
            .radius(21.0)
            .fill(t.hover)
            .center()
            .disabled(true)
            .child(icon(&icons::PLAY, 28.0).color(t.text_faint.alpha(0.55)))
    } else if let Some(want) = pending {
        el().key("play-pause")
            .role("button")
            .label(if want { "Loading" } else { "Pausing" })
            .help(if want { "Loading" } else { "Pausing" })
            .checked(want)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .size(42.0, 42.0)
            .radius(21.0)
            .fill(t.accent)
            .center()
            .cursor(Cursor::Pointer)
            .hover(t.accent_hover)
            .child(
                Loader::new()
                    .size(26.0)
                    .essential(true)
                    .color(t.accent_ink)
                    .build(&k),
            )
            .on_press(|s: &mut State| s.toggle_play())
    } else {
        let label = if playing { "Pause" } else { "Play" };
        el().key("play-pause")
            .role("button")
            .label(label)
            .help(label)
            .checked(playing)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .size(42.0, 42.0)
            .radius(21.0)
            .fill(t.accent)
            .center()
            .cursor(Cursor::Pointer)
            .hover(t.accent_hover)
            .child(
                icon(if playing { &icons::PAUSE } else { &icons::PLAY }, 28.0).color(t.accent_ink),
            )
            .on_press(|s: &mut State| s.toggle_play())
    };

    let mut shuffle_btn = widgets::toggle_btn(
        &icons::SHUFFLE,
        if shuffle_on { "Shuffle on" } else { "Shuffle" },
        t,
        shuffle_on,
        false,
        !has_track,
    )
    .key("shuffle");
    if has_track {
        shuffle_btn = shuffle_btn.on_press(|s: &mut State| s.toggle_shuffle());
    }
    let mut prev_btn =
        widgets::icon_btn_state(&icons::PREV, "Previous", 42.0, t, false, !has_track).key("prev");
    if has_track {
        prev_btn = prev_btn.on_press(|s: &mut State| s.prev_track());
    }
    let mut next_btn =
        widgets::icon_btn_state(&icons::NEXT, "Next", 42.0, t, false, !has_track).key("next");
    if has_track {
        next_btn = next_btn.on_press(|s: &mut State| s.next_track());
    }
    let mut repeat_btn = widgets::toggle_btn(
        &icons::REPEAT,
        match repeat_mode {
            RepeatMode::Off => "Repeat off",
            RepeatMode::Context => "Repeat all",
            RepeatMode::Track => "Repeat one",
        },
        t,
        repeat_mode != RepeatMode::Off,
        repeat_mode == RepeatMode::Track,
        !has_track,
    )
    .key("repeat");
    if has_track {
        repeat_btn = repeat_btn.on_press(|s: &mut State| s.cycle_repeat());
    }

    let transport = row()
        .gap(8.0)
        .center_y()
        .child(shuffle_btn)
        .child(prev_btn)
        .child(play_btn)
        .child(next_btn)
        .child(repeat_btn);

    let time_color = if duration_ms == 0 {
        t.text_faint
    } else {
        t.text_secondary
    };
    let shown_ms = s
        .playback
        .seek_preview
        .unwrap_or(progress_ms)
        .min(if duration_ms == 0 {
            s.playback.seek_preview.unwrap_or(progress_ms)
        } else {
            duration_ms
        });
    let left_clock = if duration_ms == 0 && has_track {
        "0:00".to_string()
    } else {
        fmt_duration(shown_ms)
    };
    let right_clock = if duration_ms == 0 && has_track {
        "--:--".to_string()
    } else {
        fmt_duration(duration_ms)
    };
    let seek = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            row().w(52.0).justify_end().child(
                text(left_clock)
                    .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                    .color(time_color),
            ),
        )
        .child(
            rune_kit::Slider::new(
                "seek",
                if duration_ms == 0 {
                    0.0
                } else {
                    (shown_ms / 1000) as f32
                },
            )
            .range(0.0..=(duration_ms.max(1000) / 1000) as f32)
            .step(1.0)
            .control_size(rune_kit::ControlSize::Small)
            .label("Seek")
            .hide_label()
            .disabled(duration_ms == 0)
            .value_text(fmt_duration(shown_ms))
            .fill()
            .on_change(|s: &mut State, v, done| {
                if done {
                    s.seek_ms((v * 1000.0) as u64);
                } else {
                    // Preview only: poll/show keep updating the real anchor
                    // underneath without snapping the thumb back.
                    s.playback.seek_preview = Some((v * 1000.0) as u64);
                }
            })
            .on_cancel(|s: &mut State| {
                s.playback.seek_preview = None;
            })
            .build(&k),
        )
        .child(
            row().w(52.0).justify_start().child(
                text(right_clock)
                    .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                    .color(time_color),
            ),
        );

    let center = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .center()
        .child(transport)
        .child(seek);

    let queue_pop = queue_popover(s, t, layer);
    let devices_pop = devices_popover(s, t, layer);
    let eq_btn = eq_button(s, t);

    let lyrics_btn =
        widgets::icon_btn_state(&icons::LYRICS, "Lyrics", 36.0, t, s.lyrics.open, false)
            .key("lyrics-btn")
            .fill(if s.lyrics.open {
                t.selected
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(|s: &mut State| s.toggle_lyrics());

    let right = row()
        .w(344.0)
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .justify_end()
        .child(queue_pop)
        .child(devices_pop)
        .child(eq_btn)
        .child(lyrics_btn)
        .child(el().w(1.0).h(18.0).fill(t.border).mx(4.0))
        .child(volume_controls(
            s,
            t,
            "volume-controls",
            "volume-mute",
            "volume",
            88.0,
        ));

    row()
        .key("now-playing")
        .w_full()
        .h(84.0)
        .px(16.0)
        .gap(16.0)
        .center_y()
        .fill(t.bar)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(row().w(344.0).min_w(0.0).child(left))
        .child(center)
        .child(right)
}

pub(crate) fn queue_popover(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    let k = crate::theme::kit(t);
    let queue_open = s.popover == Some(Pop::Queue);
    let queue_btn = widgets::icon_btn_state(&icons::QUEUE, "Queue", 36.0, t, queue_open, false)
        .key("queue-btn")
        .fill(if queue_open {
            t.selected
        } else {
            rune::Color::TRANSPARENT
        })
        // Toggle lives on the trigger itself (kit-canonical wiring): a press
        // handler on build()'s result never receives the trigger's presses.
        // instant(): the panel mounts whole instead of fading in over ~300ms.
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            tx.instant();
            s.toggle_popover(Pop::Queue);
        });
    Popover::new("queue")
        .trigger(queue_btn)
        .title("Queue")
        .child(crate::popovers::queue_content(s, t))
        .open(queue_open)
        .placement(Placement::Top)
        .arrow(true)
        .on_close(|s: &mut State| s.popover = None)
        .build(&k, layer)
}

pub(crate) fn devices_popover(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    let k = crate::theme::kit(t);
    let devices_open = s.popover == Some(Pop::Devices);
    let devices_btn =
        widgets::icon_btn_state(&icons::DEVICES, "Devices", 36.0, t, devices_open, false)
            .key("devices-btn")
            .fill(if devices_open {
                t.selected
            } else {
                rune::Color::TRANSPARENT
            })
            // instant(): panel mounts whole instead of fading in (see Queue).
            .on_press(|s: &mut State, tx: &mut rune::Tx| {
                tx.instant();
                s.toggle_popover(Pop::Devices);
            });
    Popover::new("devices")
        .trigger(devices_btn)
        .title("Devices")
        .child(crate::popovers::devices_content(s, t))
        .open(devices_open)
        .placement(Placement::Top)
        .arrow(true)
        .on_close(|s: &mut State| s.popover = None)
        .build(&k, layer)
}

pub(crate) fn eq_button(s: &State, t: &Theme) -> El {
    let local = s.is_local_target();
    widgets::icon_btn_state(
        &icons::SLIDERS,
        if local {
            "Equalizer"
        } else {
            "Equalizer (local playback only)"
        },
        36.0,
        t,
        s.page == Page::Eq,
        false,
    )
    .key("eq-btn")
    .fill(if s.page == Page::Eq {
        t.selected
    } else {
        rune::Color::TRANSPARENT
    })
    .on_press(|s: &mut State| {
        if s.page != Page::Eq {
            // Same bookkeeping as a detail hop so Back from EQ restores
            // the exact page (incl. the current detail) it was opened from.
            if s.page == Page::Detail {
                // Snapshot loaded OR loading detail: a loading entry
                // restores its in-flight fetch on Back (no seq bump).
                let cur = s.detail.clone();
                let offset = s.detail_next_offset;
                let loaded = cur.is_some();
                s.nav_history.push((Page::Detail, cur, offset));
                // origin_page deliberately preserved: the history entry
                // (plus detail-parent derivation) is sufficient, and
                // overwriting it would teleport a second Back to Liked.
                if loaded {
                    s.detail_seq += 1;
                    s.detail_more_loading = false;
                }
            } else {
                s.origin_page = Some(s.page);
            }
            s.status = None;
            s.confirm_sign_out = false;
        }
        s.popover = None;
        s.context_menu = None;
        s.account_confirm_sign_out = false;
        s.page = Page::Eq;
        if s.lyrics.full {
            s.leave_lyrics_full();
        }
    })
}

pub(crate) fn volume_controls(
    s: &State,
    t: &Theme,
    controls_key: &'static str,
    mute_key: &'static str,
    slider_key: &'static str,
    slider_width: f32,
) -> El {
    let k = crate::theme::kit(t);
    let pct = crate::playback::volume_pct(s.playback.volume);
    let (vol_icon, vol_label) = if pct == 0 {
        (&icons::VOLUME_OFF, "Unmute")
    } else if pct <= 50 {
        (&icons::VOLUME_LOW, "Mute")
    } else {
        (&icons::VOLUME, "Mute")
    };
    let vol_btn = widgets::icon_btn_state(vol_icon, vol_label, 36.0, t, false, false)
        .key(mute_key)
        .on_press(|s: &mut State| {
            s.toggle_mute();
            s.hold_lyrics_chrome();
        });
    row()
        .key(controls_key)
        .gap(4.0)
        .center_y()
        .hit()
        .on_wheel(|s: &mut State, ev: rune::WheelEvent, tx| {
            if ev.phase == rune::GesturePhase::Ended {
                s.playback.volume_wheel_remainder = 0.0;
                s.flush_volume_wheel();
                return ev.dy.abs() > f32::EPSILON || ev.ticks.is_some();
            }
            let Some(delta) = crate::playback::wheel_volume_delta(&ev) else {
                return false;
            };
            s.adjust_volume_wheel(delta);
            s.hold_lyrics_chrome();
            if s.playback.volume_wheel_due.is_some() {
                tx.wake_after(crate::playback::VOLUME_WHEEL_SETTLE);
            }
            true
        })
        .child(vol_btn)
        .child(
            rune_kit::Slider::new(slider_key, pct as f32)
                .range(0.0..=100.0)
                .step(1.0)
                .control_size(rune_kit::ControlSize::Small)
                .label("Volume")
                .hide_label()
                .value_text(format!("{pct}%"))
                .width(slider_width)
                .on_change(|s: &mut State, v, done| {
                    if !done && s.playback.volume_before_drag.is_none() {
                        s.playback.volume_before_drag = Some(s.playback.volume);
                        s.playback.volume_wheel_due = None;
                    }
                    s.playback.volume = v / 100.0;
                    s.hold_lyrics_chrome();
                    if done {
                        s.playback.volume_before_drag = None;
                        // Only the resting value becomes the unmute point --
                        // a drag ending at 0 must not overwrite it with ~1%.
                        if v > 0.0 {
                            s.playback.prev_volume = v / 100.0;
                        }
                        s.set_volume_percent(crate::playback::volume_pct(v / 100.0));
                    }
                })
                .on_cancel(|s: &mut State| {
                    let before = s.playback.volume_before_drag.take();
                    if let Some(v) = before {
                        s.playback.volume = v;
                    }
                })
                .build(&k),
        )
        .child(
            row().w(36.0).justify_end().child(
                text(format!("{pct}%"))
                    .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                    .color(t.text_secondary),
            ),
        )
}
