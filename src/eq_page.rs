//! Equalizer page: preset chips (built-in + custom), a draggable response curve
//! (points per band), bypass switch, preamp + 10 band sliders. Curve/slider
//! previews write through to the shared EQ params immediately (the audio thread
//! reads them per packet); persistence happens on release.

use crate::eq::{BAND_FREQS, BUILTIN_PRESETS, CustomPreset};
use crate::icons;
use crate::state::State;
use crate::theme::{Theme, ty};
use crate::widgets;
use rune::{El, LineCap, Path, ScrollSpec, Shape, canvas, col, el, row, text, text_input};
use rune_kit::ScrollBar as _;

fn fmt_freq(f: f64) -> String {
    if f >= 1000.0 {
        format!("{} kHz", f / 1000.0)
    } else {
        format!("{f:.0} Hz")
    }
}

/// Built-in preset names are reserved (case-insensitively) so a custom preset
/// can never duplicate or shadow one.
fn builtin_preset_name_exists(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && BUILTIN_PRESETS
            .iter()
            .any(|(builtin, _, _)| builtin.eq_ignore_ascii_case(name))
}

thread_local! {
    static SLIDER_DRAG_ORIGIN: std::cell::RefCell<std::collections::HashMap<&'static str, f32>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn note_slider_drag_start(key: &'static str, current: f32) {
    SLIDER_DRAG_ORIGIN.with(|origins| {
        origins.borrow_mut().entry(key).or_insert(current);
    });
}

fn take_slider_drag_origin(key: &'static str) -> Option<f32> {
    SLIDER_DRAG_ORIGIN.with(|origins| origins.borrow_mut().remove(key))
}

impl State {
    fn persist_eq(&mut self) {
        if let Ok(params) = self.eq_params.read() {
            self.settings.eq = *params;
        }
        crate::store::save_settings(&self.settings.clone());
    }

    fn apply_eq_values(&mut self, gains: [f32; 10], preamp_db: f32) {
        if let Ok(mut params) = self.eq_params.write() {
            params.gains = gains;
            params.preamp_db = preamp_db;
            params.bypass = false;
        }
        self.eq_delete_confirm = None;
        self.persist_eq();
    }

    fn set_band(&mut self, index: Option<usize>, value: f32) {
        {
            let mut params = self.eq_params.write().unwrap_or_else(|e| e.into_inner());
            match index {
                Some(i) => params.gains[i] = value,
                None => params.preamp_db = value,
            }
        }
        self.persist_eq();
    }

    fn restore_eq_slider(&mut self, index: Option<usize>, value: f32) {
        {
            let mut params = self.eq_params.write().unwrap_or_else(|e| e.into_inner());
            match index {
                Some(i) => params.gains[i] = value,
                None => params.preamp_db = value,
            }
        }
        self.persist_eq();
        self.version += 1;
    }

    fn save_custom_preset(&mut self) {
        let name = self.eq_name_input.text.trim().to_string();
        if name.is_empty() || builtin_preset_name_exists(&name) {
            return;
        }
        let params = *self.eq_params.read().unwrap_or_else(|e| e.into_inner());
        self.settings
            .custom_presets
            .retain(|p| !p.name.eq_ignore_ascii_case(&name));
        self.settings.custom_presets.push(CustomPreset {
            name,
            gains: params.gains,
            preamp_db: params.preamp_db,
        });
        self.eq_name_input = rune::TextEdit::new("");
        crate::store::save_settings(&self.settings.clone());
    }

    fn delete_custom_preset(&mut self, name: String) {
        self.settings.custom_presets.retain(|p| p.name != name);
        self.eq_delete_confirm = None;
        crate::store::save_settings(&self.settings.clone());
    }
}

pub fn eq_page(s: &State, t: &Theme) -> El {
    let k = crate::theme::kit(t);
    let local = s.is_local_target();
    let eq = s.settings.eq;
    let bypassed = eq.bypass;
    let sliders_disabled = bypassed;
    let active_name = active_preset_name(s);

    let mut presets = row().key("eq-presets").gap(8.0).flex_wrap();
    for (name, gains, preamp) in BUILTIN_PRESETS {
        let is_active = active_name.as_deref() == Some(name);
        presets = presets.child(preset_chip(
            name,
            is_active,
            bypassed && is_active,
            false,
            t,
            move |s: &mut State| {
                s.apply_eq_values(gains, preamp);
            },
        ));
    }
    for custom in &s.settings.custom_presets {
        // Ignore stale saved presets that collide with a built-in name; they
        // must never duplicate or shadow the built-in chip.
        if builtin_preset_name_exists(&custom.name) {
            continue;
        }
        let gains = custom.gains;
        let preamp = custom.preamp_db;
        let name = custom.name.clone();
        let is_active = active_name.as_deref() == Some(custom.name.as_str());
        let confirming = s.eq_delete_confirm.as_deref() == Some(custom.name.as_str());
        let mut chip_row = row().gap(4.0).center_y().child(preset_chip(
            custom.name.clone(),
            is_active,
            bypassed && is_active,
            false,
            t,
            move |s: &mut State| {
                s.apply_eq_values(gains, preamp);
            },
        ));
        if confirming {
            let name2 = name.clone();
            chip_row = chip_row.child(
                el().key(format!("del-preset-{name}"))
                    .role("button")
                    .label(format!("Confirm delete {name} preset"))
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .h(32.0)
                    .px(10.0)
                    .radius(16.0)
                    .fill(t.raised)
                    .border(1.0, t.danger)
                    .center()
                    .cursor(rune::Cursor::Pointer)
                    .hover(t.hover)
                    .child(text("Delete?").font(ty::ROW_TITLE).color(t.danger))
                    .on_press(move |s: &mut State| s.delete_custom_preset(name2.clone())),
            );
        } else {
            let name2 = name.clone();
            chip_row = chip_row.child(
                widgets::icon_btn(
                    &icons::X,
                    &format!("Delete {} preset", custom.name),
                    32.0,
                    t,
                    false,
                )
                .key(format!("del-preset-{name}"))
                .on_press(move |s: &mut State| s.eq_delete_confirm = Some(name2.clone())),
            );
        }
        presets = presets.child(chip_row);
    }

    // Save-current-as lives with the presets it creates, not below the Bands card.
    let preset_name = s.eq_name_input.text.trim().to_string();
    let name_field = text_input(&s.eq_name_input, ty::BODY)
        .key("eq-preset-name")
        .label("New preset name")
        .single_line()
        .placeholder("Name this curve", t.text_faint)
        .color(t.text)
        .w(220.0)
        .h(38.0)
        .padding(10.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .on_edit(|s: &mut State| &mut s.eq_name_input)
        .on_submit(|s: &mut State, _tx| s.save_custom_preset());
    let builtin_conflict = builtin_preset_name_exists(&preset_name);
    let mut save_btn = el()
        .key("eq-save-preset")
        .role("button")
        .label("Save preset")
        .h(38.0)
        .px(16.0)
        .radius(8.0)
        .center();
    if preset_name.is_empty() || builtin_conflict {
        save_btn = save_btn
            .disabled(true)
            .fill(t.raised)
            .child(text("Save").font(ty::ROW_TITLE).color(t.text_faint));
    } else {
        save_btn = save_btn
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .fill(t.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text("Save").font(ty::ROW_TITLE).color(t.accent_ink))
            .on_press(|s: &mut State| s.save_custom_preset());
    }
    let overwrite_hint = !preset_name.is_empty()
        && !builtin_conflict
        && s.settings
            .custom_presets
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&preset_name));
    let save_row = row()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(
            text("Save current as")
                .font(ty::ROW_SECONDARY)
                .color(t.text_secondary),
        )
        .child(name_field)
        .child(save_btn);
    let save_row = if builtin_conflict {
        save_row.child(
            text("Built-in preset names can't be reused")
                .font(ty::ROW_SECONDARY)
                .color(t.danger),
        )
    } else if overwrite_hint {
        save_row.child(
            text(format!("Will replace \u{201c}{preset_name}\u{201d}"))
                .font(ty::ROW_SECONDARY)
                .color(t.danger),
        )
    } else {
        save_row
    };

    let band_row = |label: String, key: &'static str, value: f32, index: Option<usize>| {
        let slider_disabled = sliders_disabled;
        // Bipolar slider on the headless primitive (knobless = linear full-width
        // pointer mapping, a11y value intact) with a custom centre-origin visual:
        // kit's Slider paints fill as a left-fraction progress bar, which lies for
        // a -12..+12 dB range. Fill runs centre -> knob; knob centre is inset by
        // half the knob so it never clips at the extremes (exact centre at 0 dB).
        let width = 440.0f32;
        let frac = ((value + 12.0) / 24.0).clamp(0.0, 1.0);
        let knob_cx = 7.0 + frac * (width - 14.0);
        let centre = width / 2.0;
        let fill_color = if slider_disabled {
            t.text_faint
        } else {
            t.accent
        };
        let knob_fill = if slider_disabled {
            t.raised
        } else {
            rune::Color::WHITE
        };
        let knob = el()
            .size(14.0, 14.0)
            .radius(7.0)
            .fill(knob_fill)
            .border(1.0, t.border)
            .a11y_hidden();
        let mut fill_row = row().h(20.0).center_y().a11y_hidden();
        if frac >= 0.5 {
            // Spacer must end at the knob's LEFT edge (knob_cx-7), not at centre:
            // at frac=0.5 knob_left=213 < centre=220, and centring on 220 would
            // displace the zero knob +7px.
            fill_row = fill_row
                .child(el().w(centre.min(knob_cx - 7.0)))
                .child(
                    el().w((knob_cx - 7.0 - centre).max(0.0))
                        .h(4.0)
                        .radius(2.0)
                        .fill(fill_color),
                )
                .child(knob);
        } else {
            fill_row = fill_row
                .child(el().w((knob_cx - 7.0).max(0.0)))
                .child(knob)
                .child(
                    el().w((centre - knob_cx - 7.0).max(0.0))
                        .h(4.0)
                        .radius(2.0)
                        .fill(fill_color),
                );
        }
        let visual = el()
            .w(width)
            .h(20.0)
            .grid_columns(&[rune::GridTrack::fixed(width)])
            .child(
                el().grid_place(0, 1, 0, 1)
                    .h(4.0)
                    .mt(8.0)
                    .radius(2.0)
                    .fill(t.border)
                    .a11y_hidden(),
            )
            .child(fill_row.grid_place(0, 1, 0, 1));
        let mut slider = rune_kit::headless::Slider::new(key, value)
            .range(-12.0..=12.0)
            .step(0.5)
            .knobless(true)
            .label(label.clone())
            .value_text(format!("{value:+.1} dB"))
            .disabled(slider_disabled)
            .content(visual);
        if !slider_disabled {
            slider = slider
                .on_change(move |s: &mut State, v, done| {
                    if done {
                        let _ = take_slider_drag_origin(key);
                        {
                            let mut params = s.eq_params.write().unwrap_or_else(|e| e.into_inner());
                            match index {
                                Some(i) => params.gains[i] = v,
                                None => params.preamp_db = v,
                            }
                        }
                        s.persist_eq();
                        s.version += 1;
                    } else {
                        let current = match index {
                            Some(i) => s.settings.eq.gains[i],
                            None => s.settings.eq.preamp_db,
                        };
                        note_slider_drag_start(key, current);
                        {
                            let mut params = s.eq_params.write().unwrap_or_else(|e| e.into_inner());
                            match index {
                                Some(i) => params.gains[i] = v,
                                None => params.preamp_db = v,
                            }
                        }
                        if let Ok(params) = s.eq_params.read() {
                            s.settings.eq = *params;
                        }
                    }
                })
                .on_cancel(move |s: &mut State| {
                    let orig = take_slider_drag_origin(key).unwrap_or_else(|| match index {
                        Some(i) => s.settings.eq.gains[i],
                        None => s.settings.eq.preamp_db,
                    });
                    s.restore_eq_slider(index, orig);
                });
        }
        let nonzero = value != 0.0;
        let mut readout = el()
            .key(format!("{key}-reset"))
            .w(64.0)
            .h(32.0)
            .radius(8.0)
            .center()
            .child(
                text(format!("{value:+.1} dB"))
                    .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                    .color(if nonzero && !slider_disabled {
                        t.accent
                    } else {
                        t.text_secondary
                    }),
            );
        if nonzero && !slider_disabled {
            // A nonzero readout reads as a chip (click = reset to 0), not plain text.
            readout = readout
                .role("button")
                .label(format!("Reset {label} to 0 dB"))
                .fill(t.raised)
                .border(1.0, t.border)
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .focus_ring(2.0, 2.0, t.accent)
                .on_press(move |s: &mut State| s.set_band(index, 0.0));
        } else if slider_disabled && nonzero {
            readout = readout
                .role("button")
                .label(format!("Reset {label} to 0 dB"))
                .disabled(true);
        }
        // Zero (enabled or not): plain text -- no dead button semantics.
        row()
            .h(36.0)
            .gap(12.0)
            .center_y()
            .child(text(label).font(ty::BODY).color(t.text_secondary).w(64.0))
            .child(slider.build().focus_ring(2.0, 2.0, t.accent))
            .child(readout)
    };

    let mut bands = col().gap(2.0);
    bands = bands.child(band_row(
        "Preamp".to_string(),
        "eq-preamp",
        eq.preamp_db,
        None,
    ));
    bands = bands.child(el().h(1.0).fill(t.border).my(6.0));
    for (i, freq) in BAND_FREQS.iter().enumerate() {
        let key = match i {
            0 => "eq-b0",
            1 => "eq-b1",
            2 => "eq-b2",
            3 => "eq-b3",
            4 => "eq-b4",
            5 => "eq-b5",
            6 => "eq-b6",
            7 => "eq-b7",
            8 => "eq-b8",
            _ => "eq-b9",
        };
        bands = bands.child(band_row(fmt_freq(*freq), key, eq.gains[i], Some(i)));
    }

    let device_name = s
        .playback
        .snapshot
        .as_ref()
        .and_then(|snap| snap.device.as_ref())
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "another device".to_string());

    let mut content = col()
        .w(680.0)
        .padding(24.0)
        .gap(16.0)
        .child(text("Equalizer").font(ty::PAGE_TITLE).color(t.text));
    if local {
        content = content.child(
            text("Applies to playback on this computer.")
                .font(ty::BODY)
                .color(t.text_secondary),
        );
    } else {
        content = content
            .child(
                col()
                    .w_full()
                    .gap(8.0)
                    .padding(12.0)
                    .radius(8.0)
                    .fill(t.raised)
                    .border(1.0, t.border)
                    .child(
                        text(format!(
                            "Equalizer only affects playback on this computer \u{2014} you\u{2019}re currently on {device_name}."
                        ))
                        .font(ty::BODY)
                        .color(t.text)
                        .wrap(),
                    )
                    .child(
                        el()
                            .key("eq-play-here")
                            .role("button")
                            .label("Play on this computer")
                            .focusable(true)
                            .press_on_return()
                            .focus_ring(2.0, 2.0, t.accent)
                            .h(36.0)
                            .px(14.0)
                            .radius(8.0)
                            .fill(t.accent)
                            .self_start()
                            .center()
                            .cursor(rune::Cursor::Pointer)
                            .child(text("Play on this computer").font(ty::ROW_TITLE).color(t.accent_ink))
                            .on_press(|s: &mut State| s.play_here()),
                    ),
            );
    }

    let mut switch_row = row().gap(12.0).center_y().child(
        rune_kit::Switch::new(!bypassed)
            .flat()
            .label("EQ enabled")
            .on_toggle(|s: &mut State| {
                {
                    let mut params = s.eq_params.write().unwrap_or_else(|e| e.into_inner());
                    params.bypass = !params.bypass;
                }
                s.persist_eq();
            })
            .build(&k),
    );
    if bypassed {
        switch_row = switch_row.child(
            el().key("eq-state-pill")
                .h(24.0)
                .px(10.0)
                .radius(12.0)
                .fill(t.raised)
                .border(1.0, t.border)
                .center()
                .child(
                    text("Bypassed")
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary),
                ),
        );
    } else if active_name.is_none() {
        switch_row = switch_row.child(
            el().key("eq-state-pill")
                .h(24.0)
                .px(10.0)
                .radius(12.0)
                .fill(t.raised)
                .border(1.0, t.border)
                .center()
                .child(
                    text("Custom (modified)")
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary),
                ),
        );
    }

    let mut curve_el = canvas(eq_curve_shape(eq.gains, s.eq_drag_band, bypassed, t))
        .key("eq-curve")
        .label(if bypassed {
            "EQ curve (bypassed). Enable EQ to adjust it."
        } else {
            "EQ curve. Drag a point to adjust its band; the sliders below offer the same control by keyboard."
        })
        .size(CURVE_W, CURVE_H)
        .fill(t.bg)
        .radius(10.0)
        .clip_rounded(10.0)
        .border(1.0, t.border);
    if !bypassed {
        curve_el = curve_el.cursor(rune::Cursor::Pointer).on_drag(
            |s: &mut State, drag: &mut rune::Drag, _tx| {
                match drag.phase {
                    rune::Phase::Down => {
                        let i = nearest_curve_band(drag.x);
                        s.eq_drag_band = Some(i);
                        s.eq_drag_orig = Some(s.settings.eq.gains[i]);
                        set_curve_gain(s, i, gain_at_curve_y(drag.y));
                    }
                    rune::Phase::Move => {
                        if let Some(i) = s.eq_drag_band {
                            set_curve_gain(s, i, gain_at_curve_y(drag.y));
                        }
                    }
                    rune::Phase::Up => {
                        if drag.cancelled() {
                            if let (Some(i), Some(orig)) = (s.eq_drag_band, s.eq_drag_orig) {
                                // A concurrent mid-drag save may have persisted the
                                // dragged value; restore the exact pre-drag gain and
                                // rewrite disk to it.
                                s.restore_eq_slider(Some(i), orig);
                            } else {
                                s.persist_eq();
                            }
                        } else {
                            s.persist_eq();
                        }
                        s.eq_drag_band = None;
                        s.eq_drag_orig = None;
                    }
                }
            },
        );
    }

    content = content
        .child(widgets::section_title("Presets", t))
        .child(presets)
        .child(save_row)
        .child(switch_row)
        .child(widgets::section_title("Curve", t))
        .child(curve_el)
        .child(widgets::section_title("Bands", t))
        .child(
            col()
                .padding(16.0)
                .radius(10.0)
                .fill(t.raised)
                .border(1.0, t.border)
                .child(bands),
        );

    col()
        .key("eq-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
        .scroll_bar_styled(crate::theme::scroll_style(t))
}

const CURVE_W: f32 = 632.0;
const CURVE_H: f32 = 176.0;
const CURVE_PAD_X: f32 = 16.0;
const CURVE_MID_Y: f32 = CURVE_H / 2.0;
const CURVE_HALF_H: f32 = (CURVE_H - 40.0) / 2.0;

fn curve_x(i: usize) -> f32 {
    let lo = 31.0f64.log2();
    let hi = 16_000.0f64.log2();
    let f = BAND_FREQS[i].log2();
    CURVE_PAD_X + ((f - lo) / (hi - lo)) as f32 * (CURVE_W - 2.0 * CURVE_PAD_X)
}

fn curve_y(gain: f32) -> f32 {
    CURVE_MID_Y - (gain / 12.0) * CURVE_HALF_H
}

fn gain_at_curve_y(y: f32) -> f32 {
    (((CURVE_MID_Y - y) / CURVE_HALF_H) * 12.0).clamp(-12.0, 12.0)
}

fn nearest_curve_band(x: f32) -> usize {
    (0..10)
        .min_by(|&a, &b| {
            (curve_x(a) - x)
                .abs()
                .partial_cmp(&(curve_x(b) - x).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(0)
}

/// Live curve-drag write: shared params immediately (audible), settings synced
/// for the view; persistence waits for the release (Up), like slider `done`.
fn set_curve_gain(s: &mut State, i: usize, v: f32) {
    let v = (v * 10.0).round() / 10.0;
    {
        let mut params = s.eq_params.write().unwrap_or_else(|e| e.into_inner());
        params.gains[i] = v;
    }
    if let Ok(params) = s.eq_params.read() {
        s.settings.eq = *params;
    }
}

fn curve_circle(cx: f32, cy: f32, r: f32) -> Path {
    let mut path = Path::new();
    for i in 0..16 {
        let a = i as f32 * std::f32::consts::TAU / 16.0;
        let (sin, cos) = a.sin_cos();
        let p = [cx + cos * r, cy + sin * r];
        path = if i == 0 {
            path.move_to(p)
        } else {
            path.line_to(p)
        };
    }
    path.close()
}

fn eq_curve_shape(gains: [f32; 10], dragged: Option<usize>, bypassed: bool, t: &Theme) -> Shape {
    let ink = if bypassed { t.text_faint } else { t.accent };
    let fill_ink = rune::Color { a: 0.14, ..ink };
    let grid = rune::Color {
        a: 0.45,
        ..t.border
    };
    let pts: Vec<[f32; 2]> = (0..10).map(|i| [curve_x(i), curve_y(gains[i])]).collect();
    let mut shape = Shape::new();
    for g in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        let y = curve_y(g);
        let zero = g == 0.0;
        shape = shape.line(
            [CURVE_PAD_X, y],
            [CURVE_W - CURVE_PAD_X, y],
            if zero { 1.0 } else { 0.5 },
            LineCap::Butt,
            if zero { t.border } else { grid },
        );
    }
    let mut area = pts.clone();
    area.push([pts[9][0], CURVE_H - 8.0]);
    area.push([pts[0][0], CURVE_H - 8.0]);
    shape = shape.fill(area, fill_ink);
    // Smooth stroke through the band points (Catmull-Rom -> cubic).
    let mut path = Path::new().move_to(pts[0]);
    for i in 0usize..9 {
        let p0 = pts[i.saturating_sub(1)];
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = pts[(i + 2).min(9)];
        let c1 = [p1[0] + (p2[0] - p0[0]) / 6.0, p1[1] + (p2[1] - p0[1]) / 6.0];
        let c2 = [p2[0] - (p3[0] - p1[0]) / 6.0, p2[1] - (p3[1] - p1[1]) / 6.0];
        path = path.cubic_to(c1, c2, p2);
    }
    shape = shape.stroke_path(&path, 2.0, LineCap::Round, ink);
    for (i, p) in pts.iter().enumerate() {
        let r = if dragged == Some(i) { 8.5 } else { 6.5 };
        shape = shape.fill_path(&curve_circle(p[0], p[1], r), ink);
        shape = shape.fill_path(&curve_circle(p[0], p[1], 2.4), t.bg);
    }
    shape.view_box(CURVE_W, CURVE_H)
}

fn preset_chip<F>(
    name: impl Into<String>,
    active: bool,
    dimmed_by_bypass: bool,
    disabled: bool,
    t: &Theme,
    on_press: F,
) -> El
where
    F: Fn(&mut State) + 'static,
{
    let name = name.into();
    let (fill, border, ink) = if disabled && active {
        (t.raised, t.accent, t.accent)
    } else if disabled {
        (t.raised, t.border, t.text_faint)
    } else if active && !dimmed_by_bypass {
        (t.accent, t.accent, t.accent_ink)
    } else if active {
        (t.raised, t.accent, t.accent)
    } else {
        (t.raised, t.border, t.text)
    };
    let display = if name.chars().count() > 24 {
        format!("{}\u{2026}", name.chars().take(24).collect::<String>())
    } else {
        name.clone()
    };
    let mut chip = el()
        .key(format!("preset-{name}"))
        .role("button")
        .label(name.clone())
        .checked(active)
        .h(34.0)
        .px(14.0)
        .radius(17.0)
        .fill(fill)
        .border(1.0, border)
        .center()
        .child(text(display).font(ty::ROW_TITLE).color(ink));
    if disabled {
        chip = chip.disabled(true);
    } else {
        chip = chip
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .cursor(rune::Cursor::Pointer)
            .hover(fill)
            .on_press(on_press);
    }
    chip
}

fn active_preset_name(s: &State) -> Option<String> {
    let eq = s.settings.eq;
    // Name is reported even while bypassed so the underlying chip can stay lit
    // (dimmed); the "Bypassed" pill next to the switch carries the bypass state.
    let same_curve = |gains: [f32; 10]| {
        eq.gains
            .iter()
            .zip(gains)
            .all(|(a, b)| (a - b).abs() < 0.01)
    };
    for (name, gains, preamp) in BUILTIN_PRESETS {
        if same_curve(gains) && (eq.preamp_db - preamp).abs() < 0.01 {
            return Some(name.to_string());
        }
    }
    for custom in &s.settings.custom_presets {
        if builtin_preset_name_exists(&custom.name) {
            continue;
        }
        if same_curve(custom.gains) && (eq.preamp_db - custom.preamp_db).abs() < 0.01 {
            return Some(custom.name.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{builtin_preset_name_exists, note_slider_drag_start, take_slider_drag_origin};

    #[test]
    fn builtin_preset_names_are_reserved_case_insensitively() {
        assert!(builtin_preset_name_exists("Flat"));
        assert!(builtin_preset_name_exists("flat"));
        assert!(builtin_preset_name_exists("  BASS BOOST  "));
        assert!(!builtin_preset_name_exists("My Flat Curve"));
        assert!(!builtin_preset_name_exists(""));
    }

    #[test]
    fn slider_drag_origin_keeps_pre_drag_value_until_finished() {
        let key = "eq-test-cancel-origin";
        let _ = take_slider_drag_origin(key);
        note_slider_drag_start(key, 3.5);
        note_slider_drag_start(key, 7.0);
        assert_eq!(take_slider_drag_origin(key), Some(3.5));
        assert_eq!(take_slider_drag_origin(key), None);
    }
}
