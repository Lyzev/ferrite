//! Synced/plain lyrics panel, state, and seek-on-click line rendering.

pub(crate) use crate::lyrics_sources::LyricLine;
use crate::lyrics_sources::{self as sources, FetchOutcome};
use crate::model::{RepeatMode, TrackRow, fmt_duration};
use crate::state::State;
use crate::theme::{Theme, ty};
use crate::{icons, store, widgets};
use rune::{El, ScrollSpec, Spring, Transition, col, el, icon, row, text};
use rune_kit::{Loader, ScrollBar as _};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(crate) struct LyricsPoll {
    pub changed: bool,
    pub animate: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KaraokeMode {
    Chars,
    Words,
}

/// Live per-letter colours for the active synced line. The view builds the
/// bindings; the poll hook advances them from the interpolated line timing.
pub struct KaraokeAnim {
    pub line: usize,
    pub mode: KaraokeMode,
    pub unsung: rune::Color,
    pub sung: rune::Color,
    pub colors: Vec<rune::Live<rune::Color>>,
}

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
    /// Monotonic playback position used for lyric timing while playing, so a
    /// slightly stale player position event can't step a line boundary back.
    pub clock_ms: u64,
    pub karaoke: RefCell<Option<KaraokeAnim>>,
    pub(crate) cooldown_until: Option<Instant>,
    /// Manual scrolling suspends auto-centering until the user resumes follow.
    pub scroll_locked: bool,
    /// Ask the next poll to re-center the active line (opening lyrics,
    /// entering full-window mode, or enabling the always-center setting).
    pub recenter_requested: bool,
    /// Last measured height of the lyrics scroll viewport, used to pad the
    /// list so even the first and last lines can sit at its vertical centre.
    pub viewport_h: std::cell::Cell<f32>,
    /// Track whose cover/backdrop/lyrics are currently displayed. In smooth
    /// full-window mode this stays on the previous song while the next song's
    /// lyrics load, then flips in one animated commit.
    pub display_track: Option<TrackRow>,
    /// Track currently loading in the background while the previous song's
    /// lyrics remain visible for the transition.
    pub loading_track: Option<TrackRow>,
}

/// Backwards player-position jumps up to this size are treated as event
/// delivery jitter and absorbed; larger drops are real seeks/loops.
const LYRIC_CLOCK_BACK_TOLERANCE_MS: u64 = 1000;

/// Full-window lyrics top bar: auto-hide after this much pointer inactivity.
const LYRIC_CHROME_HIDE_DELAY: Duration = Duration::from_secs(3);
const LYRIC_CHROME_HIDDEN_OFFSET: [f32; 2] = [0.0, -80.0];
const LYRIC_CHROME_BOTTOM_HIDDEN_OFFSET: [f32; 2] = [0.0, 80.0];
const LYRIC_OFFSET_LIMIT_MS: i32 = 10_000;

/// Effective lyric delay: positive delays line highlighting/karaoke.
fn lyric_offset_ms(s: &State) -> i64 {
    let track_id = s
        .playback
        .track()
        .map(|t| t.id.as_str())
        .or(s.lyrics.track_id.as_deref());
    let per_track = track_id
        .and_then(|id| s.settings.lyrics_track_offsets.get(id))
        .copied()
        .unwrap_or(0);
    i64::from(s.settings.lyrics_offset_ms) + i64::from(per_track)
}

fn shift_lyric_time(pos: u64, offset: i64) -> u64 {
    if offset >= 0 {
        pos.saturating_sub(offset as u64)
    } else {
        pos.saturating_add(offset.unsigned_abs())
    }
}

fn unshift_lyric_time(t_ms: u64, offset: i64) -> u64 {
    if offset >= 0 {
        t_ms.saturating_add(offset as u64)
    } else {
        t_ms.saturating_sub(offset.unsigned_abs())
    }
}

fn format_delay(offset_ms: i64) -> String {
    format!("{:+.1}s", offset_ms as f32 / 1000.0)
}

impl State {
    pub fn toggle_lyrics(&mut self) {
        self.lyrics.open = !self.lyrics.open;
        if !self.lyrics.open {
            self.lyrics.full = false;
            self.reset_lyrics_chrome();
        } else {
            self.lyrics.scroll_locked = false;
            self.lyrics.recenter_requested = true;
            self.ensure_lyrics_art();
            if self.lyrics.status == LyricsStatus::Error {
                // Let the user retry by opening again unless a cooldown is active.
                if self.lyrics.cooldown_until.is_none() {
                    self.lyrics.status = LyricsStatus::Idle;
                }
            }
        }
        self.version += 1;
    }

    /// Warm the high-resolution cover used by the lyrics backdrop and cover art.
    pub fn ensure_lyrics_art(&mut self) {
        let Some(url) = self.playback.track().and_then(|t| t.art(640)) else {
            return;
        };
        if let Some(handle) = self.handle() {
            self.art.request(&url, 640.0, &handle);
        }
    }

    pub fn close_lyrics(&mut self) {
        self.lyrics.open = false;
        self.lyrics.full = false;
        self.lyrics_timing_open = false;
        self.reset_lyrics_chrome();
        self.version += 1;
    }

    pub fn open_lyrics_timing(&mut self) {
        self.lyrics_timing_open = true;
        self.version += 1;
    }

    fn reset_lyrics_chrome(&mut self) {
        self.lyrics_chrome_deadline = None;
        self.lyrics_chrome_live.set(1.0);
        self.lyrics_chrome_offset_live.set([0.0, 0.0]);
        self.lyrics_chrome_bottom_offset_live.set([0.0, 0.0]);
    }

    pub fn leave_lyrics_full(&mut self) {
        self.lyrics.full = false;
        self.lyrics.scroll_locked = false;
        self.lyrics.recenter_requested = true;
        self.reset_lyrics_chrome();
        self.version += 1;
    }

    pub fn toggle_lyrics_full(&mut self, tx: &mut rune::Tx) {
        if self.lyrics.full {
            self.leave_lyrics_full();
            return;
        }
        self.lyrics.full = true;
        self.lyrics.scroll_locked = false;
        self.lyrics.recenter_requested = true;
        self.lyrics_chrome_live.set(1.0);
        self.lyrics_chrome_offset_live.set([0.0, 0.0]);
        self.lyrics_chrome_bottom_offset_live.set([0.0, 0.0]);
        self.lyrics_chrome_deadline = Some(Instant::now() + LYRIC_CHROME_HIDE_DELAY);
        tx.wake_after(LYRIC_CHROME_HIDE_DELAY);
        self.version += 1;
    }

    /// Keep full-window lyrics chrome visible and restart its inactivity
    /// timer without marking a handler live-only (for controls that rebuild).
    pub(crate) fn hold_lyrics_chrome(&mut self) {
        if !self.lyrics.full {
            return;
        }
        if self.lyrics_chrome_live.get() < 1.0 {
            self.lyrics_chrome_live.set(1.0);
            self.lyrics_chrome_offset_live.set([0.0, 0.0]);
            self.lyrics_chrome_bottom_offset_live.set([0.0, 0.0]);
        }
        self.lyrics_chrome_deadline = Some(Instant::now() + LYRIC_CHROME_HIDE_DELAY);
    }

    /// Any pointer movement over full-window lyrics brings the top bar back
    /// (or keeps it visible) and restarts the inactivity timer.
    pub(crate) fn lyrics_pointer_activity(&mut self, tx: &mut rune::Tx) {
        if !self.lyrics.full {
            return;
        }
        let schedule = self.lyrics_chrome_deadline.is_none();
        self.hold_lyrics_chrome();
        tx.live_only();
        if schedule {
            tx.wake_after(LYRIC_CHROME_HIDE_DELAY);
        }
    }

    fn poll_lyrics_chrome(&mut self, clock: f64, tx: &mut rune::Tx) -> bool {
        if !self.lyrics.full {
            self.lyrics_chrome_deadline = None;
            return false;
        }
        // Keep chrome up while an overlay/popover is open or the volume slider
        // is being dragged, so controls never fade away under the pointer.
        if self.popover.is_some()
            || self.lyrics_timing_open
            || self.playback.volume_before_drag.is_some()
        {
            let deadline = Instant::now() + LYRIC_CHROME_HIDE_DELAY;
            self.lyrics_chrome_deadline = Some(deadline);
            tx.wake_after(LYRIC_CHROME_HIDE_DELAY);
            return false;
        }
        let Some(deadline) = self.lyrics_chrome_deadline else {
            return false;
        };
        let now = Instant::now();
        if now >= deadline {
            self.lyrics_chrome_deadline = None;
            self.lyrics_chrome_live.set(0.0);
            self.lyrics_chrome_offset_live
                .set(LYRIC_CHROME_HIDDEN_OFFSET);
            self.lyrics_chrome_bottom_offset_live
                .set(LYRIC_CHROME_BOTTOM_HIDDEN_OFFSET);
            true
        } else {
            tx.wake_at(clock + (deadline - now).as_secs_f64().max(0.05));
            false
        }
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
        let mut target = unshift_lyric_time(u64::from(line.t_ms), lyric_offset_ms(self));
        let duration = self
            .playback
            .snapshot
            .as_ref()
            .map(|s| s.duration_ms)
            .unwrap_or(0);
        if duration > 0 {
            target = target.min(duration);
        }
        self.seek_ms(target);
        self.lyrics.active = Some(index);
        self.lyrics.scroll_locked = false;
        self.version += 1;
    }

    /// Centre the scroll on the active line and resume auto-follow.
    pub fn resume_lyrics_follow(&mut self, tx: &mut rune::Tx) {
        self.lyrics.scroll_locked = false;
        if let Some(i) = self.lyrics.active {
            tx.scroll_center_in("lyrics-scroll", format!("lyric-line-{i}"));
        }
        self.version += 1;
    }

    fn sync_lyric_active_to_offset(&mut self) {
        if self.lyrics.status == LyricsStatus::Ready
            && self.lyrics.synced
            && !self.lyrics.lines.is_empty()
        {
            let pos = shift_lyric_time(self.lyrics.clock_ms, lyric_offset_ms(self));
            let idx = self
                .lyrics
                .lines
                .partition_point(|l| u64::from(l.t_ms) <= pos);
            self.lyrics.active = (idx > 0).then_some(idx - 1);
            if self.settings.lyrics_animate_active && !self.reduce_motion.get() {
                self.update_karaoke();
            }
        }
    }

    pub fn adjust_lyric_delay(&mut self, delta_ms: i32, per_track: bool) {
        if per_track {
            let Some(id) = self.track_id_for_lyrics_offset() else {
                return;
            };
            let current = self
                .settings
                .lyrics_track_offsets
                .get(&id)
                .copied()
                .unwrap_or(0);
            let next = current
                .saturating_add(delta_ms)
                .clamp(-LYRIC_OFFSET_LIMIT_MS, LYRIC_OFFSET_LIMIT_MS);
            if next == 0 {
                self.settings.lyrics_track_offsets.remove(&id);
            } else {
                self.settings.lyrics_track_offsets.insert(id, next);
            }
        } else {
            self.settings.lyrics_offset_ms = self
                .settings
                .lyrics_offset_ms
                .saturating_add(delta_ms)
                .clamp(-LYRIC_OFFSET_LIMIT_MS, LYRIC_OFFSET_LIMIT_MS);
        }
        store::save_settings(&self.settings.clone());
        self.sync_lyric_active_to_offset();
        if self.settings.lyrics_center_active {
            self.lyrics.recenter_requested = true;
        }
        self.version += 1;
    }

    pub fn reset_lyric_delay(&mut self, per_track: bool) {
        if per_track {
            let Some(id) = self.track_id_for_lyrics_offset() else {
                return;
            };
            if self.settings.lyrics_track_offsets.remove(&id).is_none() {
                return;
            }
        } else {
            if self.settings.lyrics_offset_ms == 0 {
                return;
            }
            self.settings.lyrics_offset_ms = 0;
        }
        store::save_settings(&self.settings.clone());
        self.sync_lyric_active_to_offset();
        if self.settings.lyrics_center_active {
            self.lyrics.recenter_requested = true;
        }
        self.version += 1;
    }

    fn track_id_for_lyrics_offset(&self) -> Option<String> {
        self.playback
            .track()
            .map(|t| t.id.clone())
            .or_else(|| self.lyrics.track_id.clone())
            .filter(|id| !id.is_empty())
    }

    fn start_lyrics_fetch(&mut self, track: TrackRow) {
        self.lyrics_seq += 1;
        let seq = self.lyrics_seq;
        let session = self.session;
        let Some(handle) = self.handle() else {
            return;
        };
        let art_url = track.art(640);
        let track_id = track.id.clone();
        let title = track.title.clone();
        let artist = track.artist.clone();
        let album = track.album_title.clone();
        let duration_ms = track.duration_ms;
        let open = self.lyrics.open;
        let full = self.lyrics.full;
        if let Some(url) = art_url {
            self.art.request(&url, 640.0, &handle);
        }
        if let Some(doc) = sources::fresh_cached_lyrics(&track_id) {
            // Fresh cache hits render immediately without a Loading flash or
            // provider round-trip.
            self.lyrics = LyricsState {
                open,
                full,
                track_id: Some(track_id),
                status: LyricsStatus::Ready,
                synced: doc.synced,
                instrumental: doc.instrumental,
                source: doc.source,
                lines: doc.lines,
                display_track: Some(track),
                ..Default::default()
            };
            self.version += 1;
            return;
        }
        let has_display = self.lyrics.track_id.is_some()
            && self.lyrics.status != LyricsStatus::Idle
            && self.lyrics.display_track.is_some();
        let hold_previous = has_display
            && full
            && self.settings.lyrics_track_transition
            && !self.reduce_motion.get();
        if hold_previous {
            // Keep the previous song on screen with its own cover/backdrop
            // while the next song's lyrics are fetched; the visual key only
            // flips when the outcome lands, so the whole full-window stage
            // crossfades directly from one song to the next.
            self.lyrics.loading_track = Some(track.clone());
        } else {
            self.lyrics = LyricsState {
                open,
                full,
                track_id: Some(track_id.clone()),
                status: LyricsStatus::Loading,
                display_track: Some(track.clone()),
                ..Default::default()
            };
        }
        let track_id_for_landing = track_id.clone();
        let display_track = track.clone();
        let _ = rune::task::spawn("ferrite-lyrics", move || {
            let outcome = sources::load_lyrics(&track_id, &title, &artist, &album, duration_ms);
            handle.update_if(move |s, tx| {
                if s.session != session || s.lyrics_seq != seq {
                    return false;
                }
                s.lyrics.cooldown_until = None;
                s.lyrics.loading_track = None;
                s.lyrics.track_id = Some(track_id_for_landing.clone());
                s.lyrics.display_track = Some(display_track.clone());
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
                        s.lyrics.active = None;
                        s.lyrics.error = None;
                    }
                    FetchOutcome::RateLimited(secs) => {
                        s.lyrics.status = LyricsStatus::Error;
                        s.lyrics.active = None;
                        s.lyrics.error = Some(
                            "Lyrics service is busy \u{2014} retrying shortly\u{2026}".to_string(),
                        );
                        s.lyrics.cooldown_until = Some(Instant::now() + Duration::from_secs(secs));
                    }
                    FetchOutcome::Error(msg) => {
                        s.lyrics.status = LyricsStatus::Error;
                        s.lyrics.active = None;
                        s.lyrics.error = Some(msg);
                    }
                }
                s.version += 1;
                if s.lyrics.full && s.settings.lyrics_track_transition && !s.reduce_motion.get() {
                    tx.animated();
                }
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

    fn update_karaoke(&self) {
        let Some(active) = self.lyrics.active else {
            return;
        };
        if self.lyrics.lines.get(active).is_none() {
            return;
        }
        let karaoke = self.lyrics.karaoke.borrow();
        let Some(k) = karaoke.as_ref() else {
            return;
        };
        if k.line != active || k.colors.is_empty() {
            return;
        }
        let progress = karaoke_progress(self, active);
        let total = k.colors.len();
        for (i, color) in k.colors.iter().enumerate() {
            color.set(karaoke_unit_color(k.unsung, k.sung, progress, i, total));
        }
    }

    /// Poll hook: lazily loads lyrics for the current track (while the panel is
    /// open), tracks the active synced line, and schedules sub-second updates.
    pub(crate) fn poll_lyrics(&mut self, clock: f64, tx: &mut rune::Tx) -> LyricsPoll {
        if !self.lyrics.open {
            return LyricsPoll {
                changed: false,
                animate: false,
            };
        }
        let chrome_hidden = self.poll_lyrics_chrome(clock, tx);
        let mut changed = chrome_hidden;
        let mut animate = chrome_hidden;
        if self.lyrics_scroll_input.swap(false, Ordering::Relaxed) && !self.lyrics.scroll_locked {
            self.lyrics.scroll_locked = true;
            changed = true;
        }
        if self.lyrics.recenter_requested {
            self.lyrics.recenter_requested = false;
            if !self.lyrics.scroll_locked
                && let Some(i) = self.lyrics.active
                && self.lyrics.lines.get(i).is_some()
            {
                tx.scroll_center_in("lyrics-scroll", format!("lyric-line-{i}"));
                changed = true;
                animate = true;
            }
        }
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
            return LyricsPoll { changed, animate };
        };
        // Local TrackStarted events insert a placeholder row and hydrate its
        // metadata asynchronously. Querying providers with an empty title/artist
        // would cache "unavailable" for the real track, so wait for hydration.
        if track.title.trim().is_empty() || track.artist.trim().is_empty() {
            let hold_previous = self.lyrics.full
                && self.settings.lyrics_track_transition
                && !self.reduce_motion.get()
                && self.lyrics.track_id.is_some()
                && self.lyrics.status != LyricsStatus::Idle
                && self.lyrics.display_track.is_some();
            if !hold_previous
                && (self.lyrics.track_id.is_some() || self.lyrics.status != LyricsStatus::Idle)
            {
                self.reset_lyrics();
                changed = true;
            }
            return LyricsPoll { changed, animate };
        }
        let loading_this = self
            .lyrics
            .loading_track
            .as_ref()
            .is_some_and(|t| t.id == track.id);
        let track_changed = self.lyrics.track_id.as_deref() != Some(track.id.as_str());
        if !loading_this
            && (track_changed || self.lyrics.status == LyricsStatus::Idle)
            && self.lyrics.cooldown_until.is_none()
        {
            self.start_lyrics_fetch(track);
            let animate_stage = self.lyrics.full
                && self.settings.lyrics_track_transition
                && !self.reduce_motion.get()
                && self.lyrics.loading_track.is_none();
            return LyricsPoll {
                changed: true,
                animate: animate_stage,
            };
        }
        if self.lyrics.loading_track.is_none()
            && self.lyrics.status == LyricsStatus::Ready
            && self.lyrics.synced
            && !self.lyrics.lines.is_empty()
        {
            let raw_pos = self.playback.current_position_ms();
            let pos = next_lyric_clock(self.lyrics.clock_ms, raw_pos, self.playback.is_playing());
            self.lyrics.clock_ms = pos;
            let lyric_pos = shift_lyric_time(pos, lyric_offset_ms(self));
            let idx = self
                .lyrics
                .lines
                .partition_point(|l| u64::from(l.t_ms) <= lyric_pos);
            let active = if idx == 0 { None } else { Some(idx - 1) };
            if active != self.lyrics.active {
                self.lyrics.active = active;
                if let Some(i) = active
                    && !self.lyrics.scroll_locked
                {
                    if self.settings.lyrics_center_active {
                        tx.scroll_center_in("lyrics-scroll", format!("lyric-line-{i}"));
                    } else {
                        tx.scroll_center_unless_visible_in(
                            "lyrics-scroll",
                            format!("lyric-line-{i}"),
                        );
                    }
                }
                changed = true;
                animate = true;
            }
            let animate_active = self.settings.lyrics_animate_active && !self.reduce_motion.get();
            if animate_active {
                self.update_karaoke();
            }
            if self.playback.is_playing() {
                let interval = if animate_active { 1.0 / 30.0 } else { 0.2 };
                tx.wake_at(clock + interval);
            }
        }
        LyricsPoll { changed, animate }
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
        .press_on_return()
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

fn delay_button(
    key: String,
    label: &'static str,
    per_track: bool,
    action: Option<i32>,
    t: &Theme,
) -> El {
    let mut b = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .h(32.0)
        .px(11.0)
        .radius(8.0)
        .border(1.0, t.border)
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(t.hover)
        .child(text(label).font(ty::ROW_TITLE).color(t.text));
    b = if action.is_none() {
        b.fill(t.raised)
    } else {
        b.fill(t.bg)
    };
    b.on_press(move |s: &mut State| match action {
        Some(delta) => s.adjust_lyric_delay(delta, per_track),
        None => s.reset_lyric_delay(per_track),
    })
}

fn delay_section(title: &str, value_ms: i64, per_track: bool, prefix: &str, t: &Theme) -> El {
    let mut controls = row().w_full().gap(6.0).center_y();
    for (label, delta) in [
        ("-0.5s", -500),
        ("-0.1s", -100),
        ("+0.1s", 100),
        ("+0.5s", 500),
    ] {
        controls = controls.child(delay_button(
            format!("{prefix}-{delta}"),
            label,
            per_track,
            Some(delta),
            t,
        ));
    }
    controls = controls.child(el().grow(1.0)).child(delay_button(
        format!("{prefix}-reset"),
        "Reset",
        per_track,
        None,
        t,
    ));
    col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(text(title).font(ty::ROW_TITLE).color(t.text).grow(1.0))
                .child(
                    text(format_delay(value_ms))
                        .font(ty::BODY.features(crate::theme::TIME_FEATURES))
                        .color(t.text_secondary),
                ),
        )
        .child(controls)
}

pub(crate) fn timing_open_button(t: &Theme, size: f32) -> El {
    widgets::icon_btn(&icons::CLOCK, "Lyric timing", size, t, false)
        .key("lyrics-timing-open")
        .on_press(|s: &mut State| s.open_lyrics_timing())
}

pub(crate) fn timing_dialog(s: &State, t: &Theme, layer: &mut Vec<El>) {
    let k = crate::theme::kit(t);
    let global = i64::from(s.settings.lyrics_offset_ms);
    let mut body = col().w_full().gap(14.0).child(delay_section(
        "This track",
        lyric_offset_ms(s),
        true,
        "lyrics-delay-track",
        t,
    ));
    if global != 0 {
        body = body.child(
            text(format!(
                "Includes the default delay {}",
                format_delay(global)
            ))
            .font(ty::ROW_SECONDARY)
            .color(t.text_faint),
        );
    }
    body = body
        .child(el().w_full().h(1.0).fill(t.border))
        .child(delay_section(
            "Default for all tracks",
            global,
            false,
            "lyrics-delay-global",
            t,
        ))
        .child(
            text("Positive values show lyric highlighting and karaoke later.")
                .font(ty::ROW_SECONDARY)
                .color(t.text_faint)
                .wrap(),
        );
    let done = el()
        .key("lyrics-timing-done")
        .role("button")
        .label("Done")
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .h(36.0)
        .px(16.0)
        .radius(8.0)
        .fill(t.accent)
        .center()
        .cursor(rune::Cursor::Pointer)
        .child(text("Done").font(ty::ROW_TITLE).color(t.accent_ink))
        .on_press(|s: &mut State| {
            s.lyrics_timing_open = false;
            s.version += 1;
        });
    rune_kit::Dialog::new("lyrics-timing", "Lyric timing")
        .description("Fine-tune when lines highlight without leaving the lyrics.")
        .width(440.0)
        .fit()
        .body_padded(true)
        .open(true)
        .on_close(|s: &mut State| {
            s.lyrics_timing_open = false;
            s.version += 1;
        })
        .child(body)
        .footer(row().w_full().justify_end().child(done))
        .build(&k, layer);
}

fn art_pixels<'a>(s: &'a State, track: &TrackRow) -> Option<&'a rune::Pixels> {
    [640u32, 300, 96].into_iter().find_map(|width| {
        let url = track.art(width)?;
        s.art.image(&url).map(|img| img.pixels())
    })
}

fn cover_art(pixels: Option<&rune::Pixels>, size: f32, radius: f32, t: &Theme) -> El {
    let mut e = el()
        .key("lyrics-cover")
        .size(size, size)
        .radius(radius)
        .clip_rounded(radius)
        .fill(t.art_placeholder)
        .center();
    match pixels {
        Some(px) => e = e.pixels_fit(px, rune::SurfaceFit::Fill),
        None => e = e.child(icon(&icons::MUSIC, size * 0.36).color(t.text_faint)),
    }
    e.shadow(8.0, 24.0, rune::Color::BLACK.alpha(0.35))
}

fn backdrop_layer(pixels: &rune::Pixels, t: &Theme, full: bool) -> El {
    let sigma = if full { 46.0 } else { 30.0 };
    // Keep the blurred cover visible as a tinted wash while holding enough
    // contrast for secondary lyric text and controls even over bright artwork.
    let image_opacity = if full { 0.55 } else { 0.5 };
    let scrim: [(f32, rune::Color); 3] = if full {
        [
            (0.0, t.bg.alpha(0.84)),
            (0.55, t.bg.alpha(0.78)),
            (1.0, t.bg.alpha(0.90)),
        ]
    } else {
        [
            (0.0, t.bg.alpha(0.82)),
            (0.55, t.bg.alpha(0.76)),
            (1.0, t.bg.alpha(0.90)),
        ]
    };
    col()
        .key("lyrics-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(
            el().key("lyrics-backdrop-img")
                .pin(Some(-56.0), Some(-56.0), Some(-56.0), Some(-56.0))
                .pixels_fit(pixels, rune::SurfaceFit::Fill)
                .blur(sigma)
                .opacity(image_opacity),
        )
        .child(
            el().key("lyrics-backdrop-scrim")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .linear_gradient(std::f32::consts::PI, scrim),
        )
}

fn lyrics_source(s: &State) -> &str {
    if s.lyrics.source.is_empty() {
        "LRCLIB"
    } else {
        s.lyrics.source.as_str()
    }
}

fn side_cover_hero(s: &State, pixels: Option<&rune::Pixels>, t: &Theme) -> El {
    let Some(track) = s.playback.track() else {
        return el();
    };
    row()
        .key("lyrics-cover-hero")
        .w_full()
        .gap(12.0)
        .center_y()
        .px(16.0)
        .pt(12.0)
        .pb(4.0)
        .child(cover_art(pixels, 56.0, 8.0, t))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(track.title.clone())
                        .w_full()
                        .font(ty::ROW_TITLE)
                        .color(t.text)
                        .single_line()
                        .truncate(),
                )
                .child(
                    text(track.artist.clone())
                        .w_full()
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary)
                        .single_line()
                        .truncate(),
                ),
        )
}

fn full_cover(pixels: Option<&rune::Pixels>, t: &Theme) -> El {
    col()
        .key("lyrics-cover-col")
        .w(300.0)
        .h_full()
        .center()
        .padding(24.0)
        .child(cover_art(pixels, 220.0, 16.0, t))
}

/// Advance the lyric sync clock: while playing, absorb small backwards jitter
/// from periodic player position reports so line switches and karaoke fill
/// never step backwards; larger drops are real seeks/loops and resync.
fn next_lyric_clock(current: u64, raw: u64, playing: bool) -> u64 {
    if !playing {
        return raw;
    }
    if raw.saturating_add(LYRIC_CLOCK_BACK_TOLERANCE_MS) < current {
        raw
    } else {
        current.max(raw)
    }
}

/// Interpolated `[start, end]` millisecond window for a synced line: from its
/// timestamp to the next distinct timestamp, or a character-based estimate for
/// the final line.
fn line_span(s: &State, index: usize) -> (u64, u64) {
    let lines = &s.lyrics.lines;
    let Some(line) = lines.get(index) else {
        return (0, 1);
    };
    let start = u64::from(line.t_ms);
    let chars = line.text.chars().count() as u64;
    let est = start + (chars * 200).clamp(1600, 8000);
    let next = lines[index + 1..]
        .iter()
        .map(|l| u64::from(l.t_ms))
        .find(|&t| t > start);
    let end = match next {
        Some(t) if t.saturating_sub(start) > 12_000 => est.min(t),
        Some(t) => t,
        None => {
            let duration = s
                .playback
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.duration_ms)
                .unwrap_or(0);
            if duration > start + 800 {
                est.min(duration)
            } else {
                est
            }
        }
    };
    (start, end.max(start + 1))
}

fn karaoke_progress(s: &State, index: usize) -> f32 {
    let (start, end) = line_span(s, index);
    let pos = shift_lyric_time(s.lyrics.clock_ms, lyric_offset_ms(s));
    ((pos.saturating_sub(start)) as f32 / (end - start) as f32).clamp(0.0, 1.0)
}

fn karaoke_unit_color(
    unsung: rune::Color,
    sung: rune::Color,
    progress: f32,
    index: usize,
    total: usize,
) -> rune::Color {
    if total == 0 {
        return unsung;
    }
    let slot = progress * total as f32 - index as f32;
    if slot <= 0.0 {
        unsung
    } else if slot >= 1.0 {
        sung
    } else {
        unsung.mix(sung, slot)
    }
}

/// Rune draws each character as its own shaped text node for per-letter
/// karaoke fill, which would break joining scripts and combining marks.
/// Restrict letter-level timing to scripts that shape independently; other
/// lines fall back to one live-coloured unit per word so shaping stays intact.
fn karaoke_chars_safe(text: &str) -> bool {
    if text.chars().count() > 140 || text.split_whitespace().any(|w| w.chars().count() > 24) {
        return false;
    }
    text.chars().all(|c| {
        c.is_ascii()
            || matches!(c as u32,
                0x00A0..=0x024F
                | 0x0370..=0x04FF
                | 0x2000..=0x206F
                | 0x3000..=0x30FF
                | 0x4E00..=0x9FFF
                | 0xAC00..=0xD7AF
                | 0xFF01..=0xFF5E)
    })
}

fn karaoke_mode(line: &str) -> KaraokeMode {
    if karaoke_chars_safe(line) {
        KaraokeMode::Chars
    } else {
        KaraokeMode::Words
    }
}

fn active_line_content(
    s: &State,
    line_index: usize,
    line: &str,
    t: &Theme,
    glow: bool,
    animate: bool,
    full: bool,
) -> El {
    let font = if full { ty::LYRIC_FULL } else { ty::LYRIC };
    let stylize = |el: El| -> El {
        if !glow {
            return el;
        }
        el.text_shadow(
            0.0,
            0.0,
            if full { 12.0 } else { 10.0 },
            t.accent.alpha(0.65),
        )
        .text_shadow(
            0.0,
            0.0,
            if full { 24.0 } else { 20.0 },
            t.accent.alpha(0.32),
        )
    };
    if !animate {
        *s.lyrics.karaoke.borrow_mut() = None;
        return stylize(
            text(line.to_string())
                .key(format!("lyric-active-{line_index}"))
                .w_fit()
                .font(font)
                .color(t.text)
                .transition(Transition::none())
                .wrap(),
        );
    }
    let mode = karaoke_mode(line);
    let total = match mode {
        KaraokeMode::Chars => line.chars().filter(|c| !c.is_whitespace()).count(),
        KaraokeMode::Words => line.split_whitespace().count(),
    };
    let progress = karaoke_progress(s, line_index);
    let unsung = t.text_secondary;
    let sung = t.accent;
    let reused = {
        let karaoke = s.lyrics.karaoke.borrow();
        karaoke.as_ref().and_then(|k| {
            (k.line == line_index
                && k.mode == mode
                && k.unsung == unsung
                && k.sung == sung
                && k.colors.len() == total)
                .then(|| k.colors.clone())
        })
    };
    let colors = match reused {
        Some(colors) => colors,
        None => {
            let colors: Vec<rune::Live<rune::Color>> = (0..total)
                .map(|i| rune::Live::new(karaoke_unit_color(unsung, sung, progress, i, total)))
                .collect();
            *s.lyrics.karaoke.borrow_mut() = Some(KaraokeAnim {
                line: line_index,
                mode,
                unsung,
                sung,
                colors: colors.clone(),
            });
            colors
        }
    };
    // Reused handles may have last been written before a seek while paused.
    for (i, color) in colors.iter().enumerate() {
        color.set(karaoke_unit_color(unsung, sung, progress, i, total));
    }
    let mut out = row()
        .key(format!("lyric-active-{line_index}"))
        .w_fit()
        .flex_wrap()
        .gaps(if full { 8.0 } else { 6.0 }, if full { 7.0 } else { 5.0 })
        .transition(Transition::none());
    match mode {
        KaraokeMode::Chars => {
            let mut unit = 0usize;
            for word in line.split_whitespace() {
                let mut word_el = row().gap(0.0).transition(Transition::none());
                for ch in word.chars() {
                    let Some(color) = colors.get(unit) else {
                        break;
                    };
                    word_el = word_el.child(stylize(
                        text(ch.to_string())
                            .font(font)
                            .color(unsung)
                            .transition(Transition::none())
                            .live_text_color(color),
                    ));
                    unit += 1;
                }
                out = out.child(word_el);
            }
        }
        KaraokeMode::Words => {
            for (unit, word) in line.split_whitespace().enumerate() {
                let Some(color) = colors.get(unit) else {
                    break;
                };
                out = out.child(stylize(
                    text(word.to_string())
                        .font(font)
                        .color(unsung)
                        .transition(Transition::none())
                        .wrap()
                        .live_text_color(color),
                ));
            }
        }
    }
    out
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
        )
        .child(retry_button(t)),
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
            let (text_font, gap, base_pt, base_pb): (rune::tok::TextStyle, f32, f32, f32) = if full
            {
                (ty::LYRIC_FULL, 16.0, 110.0, 140.0)
            } else {
                (ty::LYRIC, 10.0, 96.0, 120.0)
            };
            let (pt, pb) = if s.settings.lyrics_center_active {
                let viewport_h = s.lyrics.viewport_h.get();
                let line_h = if full { 38.0 } else { 30.0 };
                let center_pad = ((viewport_h - line_h) * 0.5).max(0.0);
                (base_pt.max(center_pad), base_pb.max(center_pad))
            } else {
                (base_pt, base_pb)
            };
            let mut list = col().w_full().gap(gap).pt(pt).pb(pb);
            if !full {
                list = list.px(20.0);
            } else {
                list = list.max_w(760.0);
            }
            let clickable = s.lyrics.synced && s.lyrics.loading_track.is_none();
            let glow_active = s.settings.lyrics_glow_active;
            let animate_active = s.settings.lyrics_animate_active && !s.reduce_motion.get();
            for (i, line) in s.lyrics.lines.iter().enumerate() {
                if line.text.trim().is_empty() {
                    list = list.child(
                        row()
                            .key(format!("lyric-line-{i}"))
                            .w_full()
                            .h(if full { 38.0 } else { 26.0 })
                            .justify_center()
                            .center_y()
                            .child(
                                icon(&icons::MUSIC, if full { 16.0 } else { 13.0 })
                                    .color(t.text_faint),
                            ),
                    );
                } else {
                    let active = clickable && s.lyrics.active == Some(i);
                    let mut item = el().key(format!("lyric-line-{i}")).w_full();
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
                            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                                s.seek_lyric(i);
                                s.resume_lyrics_follow(tx);
                            });
                    }
                    let mut chip = el()
                        .key(format!("lyric-chip-{i}"))
                        .w_fit()
                        .max_w_full()
                        .radius(6.0)
                        .px(10.0)
                        .py(3.0)
                        .hover(t.hover);
                    if active {
                        // One matched pill morphs its position, width and height
                        // between the fit-content line chips on line switches.
                        chip = chip.child(
                            el().key(format!("lyric-pill-{i}"))
                                .matched("lyrics-active-pill")
                                .matched_motion(Spring::new(0.50, -0.04))
                                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                                .radius(6.0)
                                .fill(t.accent.alpha(0.09))
                                .transition(Transition::none()),
                        );
                    }
                    let body = if active {
                        active_line_content(s, i, &line.text, t, glow_active, animate_active, full)
                    } else {
                        text(line.text.clone())
                            .key(format!("lyric-idle-{i}"))
                            .w_fit()
                            .font(text_font)
                            .color(t.text_secondary)
                            .transition(Transition::none())
                            .wrap()
                    };
                    list = list.child(item.child(chip.child(body)));
                }
            }
            let content: El = if full {
                row().w_full().justify_center().child(list)
            } else {
                list
            };
            let scroll_input = s.lyrics_scroll_input.clone();
            let mut body = col().w_full().grow(1.0).min_h(0.0).child(
                col()
                    .key("lyrics-scroll")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .on_layout(|s: &mut State, rect: [f32; 4]| {
                        let h = rect[3];
                        if (s.lyrics.viewport_h.get() - h).abs() > 0.5 {
                            s.lyrics.viewport_h.set(h);
                            if s.settings.lyrics_center_active {
                                s.lyrics.recenter_requested = true;
                            }
                        }
                    })
                    .chain_scroll_offset(move |pos: rune::ScrollPos| {
                        if matches!(
                            pos.source,
                            rune::ScrollSource::Direct | rune::ScrollSource::Momentum
                        ) {
                            scroll_input.store(true, Ordering::Relaxed);
                        }
                    })
                    .child(content)
                    .scroll_bar_styled(crate::theme::scroll_style(t)),
            );
            if !full {
                let mut source_row = row().w_full().justify_center().center_y().gap(2.0).child(
                    text(format!("Lyrics via {}", lyrics_source(s)))
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_faint),
                );
                if clickable && !s.lyrics.lines.is_empty() {
                    source_row = source_row.child(timing_open_button(t, 26.0));
                }
                body = body.child(row().w_full().py(6.0).child(source_row));
            }
            body
        }
    }
}

fn full_chrome_transport(s: &State, t: &Theme, k: &rune_kit::Kit) -> El {
    let has_track = s.playback.track().is_some();
    let playing = s.playback.is_playing();
    let pending = s.playback.play_pending;
    let snapshot = s.playback.snapshot.as_ref();
    let shuffle_on = snapshot.map(|snap| snap.shuffle).unwrap_or(false);
    let repeat_mode = snapshot.map(|snap| snap.repeat).unwrap_or(RepeatMode::Off);

    let play_btn = if !has_track && pending.is_none() {
        el().key("lyrics-play-pause")
            .role("button")
            .label("Play")
            .checked(false)
            .size(44.0, 44.0)
            .radius(22.0)
            .fill(t.hover)
            .center()
            .disabled(true)
            .child(icon(&icons::PLAY, 22.0).color(t.text_faint))
    } else if let Some(want) = pending {
        el().key("lyrics-play-pause")
            .role("button")
            .label(if want { "Loading" } else { "Pausing" })
            .checked(want)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .size(44.0, 44.0)
            .radius(22.0)
            .fill(t.accent)
            .center()
            .cursor(rune::Cursor::Pointer)
            .hover(t.accent)
            .child(
                Loader::new()
                    .size(22.0)
                    .essential(true)
                    .color(t.accent_ink)
                    .build(k),
            )
            .on_press(|s: &mut State| s.toggle_play())
    } else {
        el().key("lyrics-play-pause")
            .role("button")
            .label(if playing { "Pause" } else { "Play" })
            .checked(playing)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .size(44.0, 44.0)
            .radius(22.0)
            .fill(t.accent)
            .center()
            .cursor(rune::Cursor::Pointer)
            .hover(t.accent)
            .child(
                icon(if playing { &icons::PAUSE } else { &icons::PLAY }, 22.0).color(t.accent_ink),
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
    .key("lyrics-shuffle");
    if has_track {
        shuffle_btn = shuffle_btn.on_press(|s: &mut State| s.toggle_shuffle());
    }
    let mut prev_btn =
        widgets::icon_btn_state(&icons::PREV, "Previous", 42.0, t, false, !has_track)
            .key("lyrics-prev");
    if has_track {
        prev_btn = prev_btn.on_press(|s: &mut State| s.prev_track());
    }
    let mut next_btn = widgets::icon_btn_state(&icons::NEXT, "Next", 42.0, t, false, !has_track)
        .key("lyrics-next");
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
    .key("lyrics-repeat");
    if has_track {
        repeat_btn = repeat_btn.on_press(|s: &mut State| s.cycle_repeat());
    }

    let duration_ms = snapshot.map(|snap| snap.duration_ms).unwrap_or(0);
    let progress_ms = s.playback.display_ms.min(if duration_ms == 0 {
        s.playback.display_ms
    } else {
        duration_ms
    });
    let shown_ms = s
        .playback
        .seek_preview
        .unwrap_or(progress_ms)
        .min(if duration_ms == 0 {
            s.playback.seek_preview.unwrap_or(progress_ms)
        } else {
            duration_ms
        });
    let time_color = if duration_ms == 0 {
        t.text_faint
    } else {
        t.text_secondary
    };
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
            row().w(48.0).justify_end().child(
                text(left_clock)
                    .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                    .color(time_color),
            ),
        )
        .child(
            rune_kit::Slider::new(
                "lyrics-seek",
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
                    s.playback.seek_preview = Some((v * 1000.0) as u64);
                }
            })
            .on_cancel(|s: &mut State| {
                s.playback.seek_preview = None;
            })
            .build(k),
        )
        .child(
            row().w(48.0).justify_end().child(
                text(right_clock)
                    .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                    .color(time_color),
            ),
        );

    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .justify_center()
                .center_y()
                .gap(8.0)
                .child(shuffle_btn)
                .child(prev_btn)
                .child(play_btn)
                .child(next_btn)
                .child(repeat_btn),
        )
        .child(seek)
}

fn full_bottom_chrome(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    let k = crate::theme::kit(t);
    let queue_pop = crate::player_bar::queue_popover(s, t, layer);
    let devices_pop = crate::player_bar::devices_popover(s, t, layer);
    let eq_btn = crate::player_bar::eq_button(s, t);
    let volume = crate::player_bar::volume_controls(
        s,
        t,
        "lyrics-volume-controls",
        "lyrics-volume-mute",
        "lyrics-volume",
        120.0,
    );
    let extras = row()
        .w_full()
        .center_y()
        .gap(4.0)
        .child(queue_pop)
        .child(devices_pop)
        .child(eq_btn)
        .child(el().grow(1.0))
        .child(volume);
    col()
        .key("lyrics-chrome-bottom")
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .w_full()
        .fill(t.bg.alpha(0.93))
        .live_opacity(s.lyrics_chrome_live.smooth(Spring::new(0.24, 0.0)))
        .live_offset(
            s.lyrics_chrome_bottom_offset_live
                .smooth(Spring::new(0.30, -0.05)),
        )
        .child(el().w_full().h(1.0).fill(t.border))
        .child(
            row().w_full().justify_center().child(
                col()
                    .w_full()
                    .max_w(760.0)
                    .px(24.0)
                    .pt(10.0)
                    .pb(14.0)
                    .gap(6.0)
                    .child(full_chrome_transport(s, t, &k))
                    .child(extras),
            ),
        )
}

fn full_song_transition(s: &State) -> (Transition, f32, bool) {
    if !s.settings.lyrics_track_transition || s.reduce_motion.get() {
        return (Transition::none(), 0.0, false);
    }
    let secs = (s.settings.lyrics_track_transition_ms.clamp(150, 1500) as f32) / 1000.0;
    let tr = match s.settings.lyrics_track_transition_style.as_str() {
        "slide" => Transition::push(rune::Edge::Bottom),
        "blur" => Transition::blur_replace(),
        _ => Transition::opacity(),
    };
    (tr, secs, true)
}

pub fn panel(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    let full = s.lyrics.full;
    let art_track = if full {
        s.lyrics
            .display_track
            .as_ref()
            .or_else(|| s.playback.track())
    } else {
        s.playback.track()
    };
    let art = art_track.and_then(|tr| art_pixels(s, tr));
    let full_toggle = widgets::icon_btn_state(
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
    .on_press(|s: &mut State, tx: &mut rune::Tx| s.toggle_lyrics_full(tx));
    let close_btn = widgets::icon_btn_state(&icons::X, "Hide lyrics", 32.0, t, false, false)
        .key("lyrics-close")
        .on_press(|s: &mut State| s.close_lyrics());
    let header_inner = if full {
        let mut left = col().grow(1.0).min_w(0.0).gap(1.0);
        if let Some(tr) = s.playback.track() {
            left = left.child(
                text(format!("{} \u{00b7} {}", tr.title, tr.artist))
                    .w_full()
                    .font(ty::ROW_TITLE)
                    .color(t.text)
                    .single_line()
                    .truncate(),
            );
        }
        left = left.child(
            text(format!("Lyrics via {}", lyrics_source(s)))
                .w_full()
                .font(ty::ROW_SECONDARY)
                .color(t.text_secondary)
                .single_line()
                .truncate(),
        );
        let mut right = row().gap(8.0).center_y().child(left);
        if s.lyrics.status == LyricsStatus::Ready
            && s.lyrics.synced
            && !s.lyrics.instrumental
            && !s.lyrics.lines.is_empty()
        {
            right = right.child(timing_open_button(t, 32.0));
        }
        right
            .child(full_toggle)
            .child(close_btn)
            .w_full()
            .px(24.0)
            .pt(12.0)
            .pb(10.0)
    } else {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .px(16.0)
            .pt(14.0)
            .pb(12.0)
            .child(text("Lyrics").font(ty::SECTION).color(t.text).grow(1.0))
            .child(full_toggle)
            .child(close_btn)
    };
    let header = if full {
        let chrome = col()
            .key("lyrics-chrome")
            .pin(Some(0.0), Some(0.0), Some(0.0), None)
            .w_full()
            .fill(t.bg.alpha(0.93))
            .live_opacity(s.lyrics_chrome_live.smooth(Spring::new(0.24, 0.0)))
            .live_offset(s.lyrics_chrome_offset_live.smooth(Spring::new(0.30, -0.05)))
            .child(header_inner);
        chrome.child(el().w_full().h(1.0).fill(t.border))
    } else {
        header_inner
    };
    if full {
        let track_key = s.lyrics.track_id.as_deref().unwrap_or("none");
        let status_key = match s.lyrics.status {
            LyricsStatus::Idle => "idle",
            LyricsStatus::Loading => "loading",
            LyricsStatus::Ready => "ready",
            LyricsStatus::Unavailable => "unavailable",
            LyricsStatus::Error => "error",
        };
        let (tr, secs, animate) = full_song_transition(s);
        let mut song = col()
            .key(format!(
                "lyrics-full-song-{track_key}-{status_key}-{}-{}",
                s.lyrics.lines.len(),
                u8::from(s.lyrics.instrumental)
            ))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .w_full()
            .h_full()
            .clip_rounded(0.0)
            .transition(tr);
        if animate {
            song = song
                .transition_motion(
                    rune::Curve::tween(secs, rune::Easing::EASE_OUT),
                    rune::Curve::tween(secs * 0.75, rune::Easing::EASE_IN),
                )
                .transition_opacity_motion(
                    rune::Curve::tween(secs, rune::Easing::EASE_OUT),
                    rune::Curve::tween(secs * 0.75, rune::Easing::EASE_IN),
                );
        }
        if s.settings.lyrics_blur_backdrop
            && let Some(pixels) = art
        {
            song = song.child(backdrop_layer(pixels, t, true));
        }
        let mut stage = row().w_full().h_full().min_h(0.0);
        if s.settings.lyrics_show_cover {
            stage = stage.child(full_cover(art, t));
        }
        stage = stage.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .child(panel_body(s, t, true)),
        );
        song = song.child(stage);
        col()
            .key("lyrics-panel")
            .w_full()
            .h_full()
            .fill(t.bg)
            .clip_rounded(0.0)
            .on_pointer_move_local(|s: &mut State, _p, tx| s.lyrics_pointer_activity(tx))
            .child(song)
            .child(header)
            .child(full_bottom_chrome(s, t, layer))
    } else {
        let mut panel = col()
            .key("lyrics-panel")
            .h_full()
            .w(s.settings
                .lyrics_width
                .clamp(PANEL_MIN_WIDTH, PANEL_MAX_WIDTH))
            .live_width(&s.lyrics_width_live)
            .fill(t.bar)
            .border(1.0, t.border);
        if s.settings.lyrics_blur_backdrop
            && let Some(pixels) = art
        {
            panel = panel
                .clip_rounded(0.0)
                .child(backdrop_layer(pixels, t, false));
        }
        let mut content = col().w_full().grow(1.0).min_h(0.0);
        if s.settings.lyrics_show_cover {
            content = content.child(side_cover_hero(s, art, t));
        }
        content = content.child(panel_body(s, t, false));
        panel
            .child(header)
            .child(el().w_full().h(1.0).fill(t.border))
            .child(content)
    }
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

#[cfg(test)]
mod tests {
    use super::{
        format_delay, karaoke_chars_safe, karaoke_unit_color, next_lyric_clock, shift_lyric_time,
        unshift_lyric_time,
    };

    #[test]
    fn karaoke_chars_restrict_to_simple_scripts() {
        assert!(karaoke_chars_safe("Cruel Summer (Taylor's Version)"));
        assert!(karaoke_chars_safe("7 M\u{e4}dchen \u{2013} HardTekk"));
        assert!(karaoke_chars_safe("\u{541b}\u{306e}\u{540d}\u{306f}"));
        assert!(!karaoke_chars_safe("\u{645}\u{631}\u{62d}\u{628}\u{627}"));
        assert!(!karaoke_chars_safe(
            "\u{939}\u{92e}\u{938}\u{94d}\u{924}\u{947}"
        ));
        assert!(!karaoke_chars_safe("e\u{0301}clair"));
        assert!(!karaoke_chars_safe(&"a".repeat(141)));
    }

    #[test]
    fn karaoke_units_fill_one_after_another() {
        let unsung = rune::Color::BLACK;
        let sung = rune::Color::WHITE;
        assert_eq!(karaoke_unit_color(unsung, sung, 0.0, 0, 4), unsung);
        assert_eq!(karaoke_unit_color(unsung, sung, 0.5, 0, 4), sung);
        assert_eq!(karaoke_unit_color(unsung, sung, 0.5, 1, 4), sung);
        assert_eq!(karaoke_unit_color(unsung, sung, 0.5, 2, 4), unsung);
        let mid = karaoke_unit_color(unsung, sung, 0.375, 1, 4);
        assert!(mid.r > 0.0 && mid.r < 1.0);
        assert_eq!(karaoke_unit_color(unsung, sung, 1.0, 3, 4), sung);
    }

    #[test]
    fn lyric_offset_delays_and_round_trips_seek_targets() {
        // Positive delay means lines activate later: lyric time = playback - delay.
        assert_eq!(shift_lyric_time(10_500, 500), 10_000);
        assert_eq!(shift_lyric_time(200, 500), 0);
        // Negative delay means lines activate earlier.
        assert_eq!(shift_lyric_time(10_000, -500), 10_500);
        // Seeking to a line at t with delay 500 lands playback at t + 500,
        // whose shifted lyric time is exactly t again.
        assert_eq!(unshift_lyric_time(10_000, 500), 10_500);
        assert_eq!(
            shift_lyric_time(unshift_lyric_time(10_000, 500), 500),
            10_000
        );
        assert_eq!(unshift_lyric_time(10_000, -500), 9_500);
        assert_eq!(format_delay(500), "+0.5s");
        assert_eq!(format_delay(-100), "-0.1s");
        assert_eq!(format_delay(0), "+0.0s");
    }

    #[test]
    fn lyric_clock_holds_against_position_jitter_and_resyncs_on_seeks() {
        // A periodic position report that lands slightly behind the
        // interpolated clock must not flip the active line back.
        assert_eq!(next_lyric_clock(12_040, 11_920, true), 12_040);
        // Forward progress is followed.
        assert_eq!(next_lyric_clock(12_040, 12_120, true), 12_120);
        // A real backwards seek (or loop) resyncs the clock.
        assert_eq!(next_lyric_clock(40_000, 12_000, true), 12_000);
        // Paused playback follows the exact reported position.
        assert_eq!(next_lyric_clock(40_000, 12_000, false), 12_000);
    }
}
