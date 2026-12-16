//! Synced/plain lyrics panel, state, and seek-on-click line rendering.

pub(crate) use crate::lyrics_sources::LyricLine;
use crate::lyrics_sources::{self as sources, FetchOutcome};
use crate::model::TrackRow;
use crate::state::State;
use crate::theme::{Theme, ty};
use crate::{icons, store, widgets};
use rune::{El, ScrollSpec, col, el, icon, row, text};
use rune_kit::ScrollBar as _;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum LyricsStatus {
    #[default]
    Idle,
    Loading,
    Ready,
    Unavailable,
    Error,
}

pub const PANEL_MIN_WIDTH: f32 = 240.0;
pub const PANEL_MAX_WIDTH: f32 = 640.0;

#[derive(Default)]
pub struct LyricsState {
    pub open: bool,
    pub full: bool,
    pub track_id: Option<String>,
    pub status: LyricsStatus,
    pub error: Option<String>,
    pub lines: Vec<LyricLine>,
    pub synced: bool,
    pub instrumental: bool,
    pub source: String,
    pub active: Option<usize>,
    pub(crate) cooldown_until: Option<Instant>,
}

impl State {
    pub fn toggle_lyrics(&mut self) {
        self.lyrics.open = !self.lyrics.open;
        if !self.lyrics.open {
            self.lyrics.full = false;
        } else if self.lyrics.status == LyricsStatus::Error {
            // Let the user retry by opening again unless a cooldown is active.
            if self.lyrics.cooldown_until.is_none() {
                self.lyrics.status = LyricsStatus::Idle;
            }
        }
        self.version += 1;
    }

    pub fn close_lyrics(&mut self) {
        self.lyrics.open = false;
        self.lyrics.full = false;
        self.version += 1;
    }

    pub fn toggle_lyrics_full(&mut self) {
        self.lyrics.full = !self.lyrics.full;
        self.version += 1;
    }

    pub fn retry_lyrics(&mut self) {
        if self
            .lyrics
            .cooldown_until
            .is_some_and(|t| Instant::now() < t)
        {
            return;
        }
        self.lyrics.status = LyricsStatus::Idle;
        self.lyrics.error = None;
        self.version += 1;
    }

    /// Seek to a synced lyric line (also restarts the line when already active).
    pub fn seek_lyric(&mut self, index: usize) {
        if !self.lyrics.synced {
            return;
        }
        let Some(line) = self.lyrics.lines.get(index) else {
            return;
        };
        self.seek_ms(u64::from(line.t_ms));
        self.lyrics.active = Some(index);
        self.version += 1;
    }

    fn start_lyrics_fetch(&mut self, track: TrackRow) {
        self.lyrics_seq += 1;
        let seq = self.lyrics_seq;
        let session = self.session;
        let Some(handle) = self.handle() else {
            return;
        };
        let track_id = track.id.clone();
        let title = track.title;
        let artist = track.artist;
        let album = track.album_title;
        let duration_ms = track.duration_ms;
        let open = self.lyrics.open;
        let full = self.lyrics.full;
        self.lyrics = LyricsState {
            open,
            full,
            track_id: Some(track_id.clone()),
            status: LyricsStatus::Loading,
            ..Default::default()
        };
        let _ = rune::task::spawn("ferrite-lyrics", move || {
            let outcome = sources::load_lyrics(&track_id, &title, &artist, &album, duration_ms);
            handle.update_if(move |s, _| {
                if s.session != session || s.lyrics_seq != seq {
                    return false;
                }
                s.lyrics.cooldown_until = None;
                match outcome {
                    FetchOutcome::Doc(doc) => {
                        s.lyrics.status = LyricsStatus::Ready;
                        s.lyrics.synced = doc.synced;
                        s.lyrics.instrumental = doc.instrumental;
                        s.lyrics.source = doc.source;
                        s.lyrics.lines = doc.lines;
                        s.lyrics.active = None;
                        s.lyrics.error = None;
                    }
                    FetchOutcome::Unavailable => {
                        s.lyrics.status = LyricsStatus::Unavailable;
                        s.lyrics.lines.clear();
                        s.lyrics.error = None;
                    }
                    FetchOutcome::RateLimited(secs) => {
                        s.lyrics.status = LyricsStatus::Error;
                        s.lyrics.error = Some(
                            "Lyrics service is busy \u{2014} retrying shortly\u{2026}".to_string(),
                        );
                        s.lyrics.cooldown_until = Some(Instant::now() + Duration::from_secs(secs));
                    }
                    FetchOutcome::Error(msg) => {
                        s.lyrics.status = LyricsStatus::Error;
                        s.lyrics.error = Some(msg);
                    }
                }
                s.version += 1;
                true
            });
        });
    }

    fn reset_lyrics(&mut self) {
        self.lyrics_seq += 1;
        let open = self.lyrics.open;
        let full = self.lyrics.full;
        self.lyrics = LyricsState {
            open,
            full,
            ..Default::default()
        };
    }

    /// Poll hook: lazily loads lyrics for the current track (while the panel is
    /// open), tracks the active synced line, and schedules sub-second updates.
    pub(crate) fn poll_lyrics(&mut self, clock: f64, tx: &mut rune::Tx) -> bool {
        if !self.lyrics.open {
            return false;
        }
        let mut changed = false;
        if let Some(until) = self.lyrics.cooldown_until {
            let now = Instant::now();
            if now < until {
                tx.wake_at(clock + (until - now).as_secs_f64().max(0.1));
            } else {
                self.lyrics.cooldown_until = None;
                if self.lyrics.status == LyricsStatus::Error {
                    self.lyrics.status = LyricsStatus::Idle;
                    self.lyrics.error = None;
                    changed = true;
                }
            }
        }
        let Some(track) = self.playback.track().cloned() else {
            if self.lyrics.track_id.is_some() || self.lyrics.status != LyricsStatus::Idle {
                self.reset_lyrics();
                changed = true;
            }
            return changed;
        };
        // Local TrackStarted events insert a placeholder row and hydrate its
        // metadata asynchronously. Querying providers with an empty title/artist
        // would cache "unavailable" for the real track, so wait for hydration.
        if track.title.trim().is_empty() || track.artist.trim().is_empty() {
            if self.lyrics.track_id.is_some() || self.lyrics.status != LyricsStatus::Idle {
                self.reset_lyrics();
                changed = true;
            }
            return changed;
        }
        let track_changed = self.lyrics.track_id.as_deref() != Some(track.id.as_str());
        if (track_changed || self.lyrics.status == LyricsStatus::Idle)
            && self.lyrics.cooldown_until.is_none()
        {
            self.start_lyrics_fetch(track);
            return true;
        }
        if self.lyrics.status == LyricsStatus::Ready
            && self.lyrics.synced
            && !self.lyrics.lines.is_empty()
        {
            let pos = self.playback.current_position_ms();
            let idx = self
                .lyrics
                .lines
                .partition_point(|l| u64::from(l.t_ms) <= pos);
            let active = if idx == 0 { None } else { Some(idx - 1) };
            if active != self.lyrics.active {
                self.lyrics.active = active;
                if let Some(i) = active {
                    tx.scroll_center_unless_visible_in("lyrics-scroll", format!("lyric-line-{i}"));
                }
                changed = true;
            }
            if self.playback.is_playing() {
                tx.wake_at(clock + 0.2);
            }
        }
        changed
    }
}

fn message(title: &str, body: &str, t: &Theme) -> El {
    let mut out = col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .padding(24.0)
        .child(icon(&icons::LYRICS, 26.0).color(t.text_faint))
        .child(text(title.to_string()).font(ty::SECTION).color(t.text));
    if !body.is_empty() {
        out = out.child(
            text(body.to_string())
                .font(ty::ROW_SECONDARY)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    out
}

fn retry_button(t: &Theme) -> El {
    el().key("lyrics-retry")
        .role("button")
        .label("Retry lyrics")
        .focusable(true)
        .focus_ring(2.0, 2.0, t.accent)
        .h(32.0)
        .px(12.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(t.hover)
        .child(text("Retry").font(ty::ROW_TITLE).color(t.text))
        .on_press(|s: &mut State| s.retry_lyrics())
}

fn panel_body(s: &State, t: &Theme, full: bool) -> El {
    if s.playback.track().is_none() {
        return message("Nothing playing", "Play a track to see its lyrics.", t);
    }
    match s.lyrics.status {
        LyricsStatus::Idle | LyricsStatus::Loading => message("Looking for lyrics\u{2026}", "", t),
        LyricsStatus::Unavailable => message(
            "No lyrics found",
            "This track isn't in LRCLIB, NetEase Cloud Music, or Lyrics.ovh.",
            t,
        ),
        LyricsStatus::Error => {
            let msg = s
                .lyrics
                .error
                .clone()
                .unwrap_or_else(|| "Lyrics couldn't be loaded.".to_string());
            col()
                .w_full()
                .grow(1.0)
                .center()
                .gap(10.0)
                .padding(24.0)
                .child(icon(&icons::LYRICS, 26.0).color(t.text_faint))
                .child(text("Lyrics unavailable").font(ty::SECTION).color(t.text))
                .child(
                    text(msg)
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary)
                        .wrap(),
                )
                .child(retry_button(t))
        }
        LyricsStatus::Ready => {
            if s.lyrics.instrumental {
                return message("Instrumental", "No lyrics for this track.", t);
            }
            let (text_font, active_font, gap, pt, pb) = if full {
                (ty::LYRIC_FULL, ty::LYRIC_FULL_ACTIVE, 16.0, 110.0, 140.0)
            } else {
                (ty::LYRIC, ty::LYRIC_ACTIVE, 10.0, 96.0, 120.0)
            };
            let mut list = col().w_full().gap(gap).pt(pt).pb(pb);
            if !full {
                list = list.px(20.0);
            } else {
                list = list.max_w(760.0);
            }
            let clickable = s.lyrics.synced;
            for (i, line) in s.lyrics.lines.iter().enumerate() {
                if line.text.trim().is_empty() {
                    list = list.child(el().key(format!("lyric-line-{i}")).w_full().h(if full {
                        12.0
                    } else {
                        8.0
                    }));
                } else {
                    let active = clickable && s.lyrics.active == Some(i);
                    let mut item = el()
                        .key(format!("lyric-line-{i}"))
                        .w_full()
                        .radius(6.0)
                        .px(10.0)
                        .py(3.0);
                    if clickable {
                        item = item
                            .role("button")
                            .label(format!(
                                "Jump to {} \u{2014} {}",
                                crate::model::fmt_duration(u64::from(line.t_ms)),
                                line.text
                            ))
                            .focusable(true)
                            .focus_ring(2.0, 2.0, t.accent)
                            .cursor(rune::Cursor::Pointer)
                            .hover(t.hover)
                            .on_press(move |s: &mut State| s.seek_lyric(i));
                    }
                    list = list.child(
                        item.child(
                            text(line.text.clone())
                                .w_full()
                                .font(if active { active_font } else { text_font })
                                .color(if active { t.text } else { t.text_secondary })
                                .wrap(),
                        ),
                    );
                }
            }
            let content: El = if full {
                row().w_full().justify_center().child(list)
            } else {
                list
            };
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(
                    col()
                        .key("lyrics-scroll")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(content)
                        .scroll_bar_styled(crate::theme::scroll_style(t)),
                )
                .child(
                    row().w_full().justify_center().px(16.0).py(10.0).child(
                        text(format!(
                            "Lyrics via {}",
                            if s.lyrics.source.is_empty() {
                                "LRCLIB"
                            } else {
                                s.lyrics.source.as_str()
                            }
                        ))
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_faint),
                    ),
                )
        }
    }
}

pub fn panel(s: &State, t: &Theme) -> El {
    let full = s.lyrics.full;
    let title: El = if full {
        let mut left = row()
            .grow(1.0)
            .min_w(0.0)
            .gap(12.0)
            .center_y()
            .child(text("Lyrics").font(ty::SECTION).color(t.text));
        if let Some(tr) = s.playback.track() {
            left = left.child(
                text(format!("{} \u{00b7} {}", tr.title, tr.artist))
                    .font(ty::BODY)
                    .color(t.text_secondary)
                    .single_line()
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            );
        }
        left
    } else {
        text("Lyrics").font(ty::SECTION).color(t.text).grow(1.0)
    };
    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .px(if full { 24.0 } else { 16.0 })
        .pt(if full { 16.0 } else { 14.0 })
        .pb(12.0)
        .child(title)
        .child(
            widgets::icon_btn_state(
                if full {
                    &icons::COLLAPSE
                } else {
                    &icons::EXPAND
                },
                if full {
                    "Exit full-window lyrics"
                } else {
                    "Full-window lyrics"
                },
                32.0,
                t,
                full,
                false,
            )
            .key("lyrics-full-toggle")
            .on_press(|s: &mut State| s.toggle_lyrics_full()),
        )
        .child(
            widgets::icon_btn_state(&icons::X, "Hide lyrics", 32.0, t, false, false)
                .key("lyrics-close")
                .on_press(|s: &mut State| s.close_lyrics()),
        );
    let mut panel = col().key("lyrics-panel").h_full();
    panel = if full {
        panel.w_full().fill(t.bg)
    } else {
        panel
            .w(s.settings
                .lyrics_width
                .clamp(PANEL_MIN_WIDTH, PANEL_MAX_WIDTH))
            .live_width(&s.lyrics_width_live)
            .fill(t.bar)
            .border(1.0, t.border)
    };
    panel
        .child(header)
        .child(el().w_full().h(1.0).fill(t.border))
        .child(panel_body(s, t, full))
}

/// Drag handle between the main area and the side lyrics panel.
pub fn resize_handle(_s: &State, t: &Theme) -> El {
    el().key("lyrics-resize")
        .role("separator")
        .label("Resize lyrics panel")
        .w(6.0)
        .h_full()
        .cursor(rune::Cursor::ResizeEw)
        .hover(t.hover)
        .child(el().w(1.0).h_full().fill(t.border))
        .on_drag(
            |s: &mut State, drag: &mut rune::Drag, tx: &mut rune::Tx| match drag.phase {
                rune::Phase::Down => {
                    drag.data = s.settings.lyrics_width;
                }
                rune::Phase::Move => {
                    let w = (drag.data - drag.dx).clamp(PANEL_MIN_WIDTH, PANEL_MAX_WIDTH);
                    s.lyrics_width_live.set(w);
                    // Live width reflows the panel in place; skip rerunning the view.
                    tx.live_only();
                }
                rune::Phase::Up => {
                    let w = if drag.cancelled() {
                        drag.data
                    } else {
                        (drag.data - drag.dx).clamp(PANEL_MIN_WIDTH, PANEL_MAX_WIDTH)
                    };
                    s.settings.lyrics_width = w;
                    s.lyrics_width_live.set(w);
                    if !drag.cancelled() {
                        store::save_settings(&s.settings);
                    }
                    s.version += 1;
                }
            },
        )
}
