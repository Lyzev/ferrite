//! Synced/plain lyrics panel, state, and seek-on-click line rendering.

pub(crate) use crate::lyrics_sources::LyricLine;
use crate::lyrics_sources::{self as sources, FetchOutcome};
use crate::model::TrackRow;
use crate::state::State;
use crate::theme::{Theme, ty};
use crate::{icons, store, widgets};
use rune::{El, ScrollSpec, Spring, Transition, col, el, icon, row, text};
use rune_kit::ScrollBar as _;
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
    i64::from(s.settings.lyrics_offset_ms) + per_track_lyric_offset_ms(s)
}

/// Current playback track id used for per-track lyric delay. Deliberately does
/// not fall back to `lyrics.track_id`: when nothing is playing that id is stale
/// from the last track (especially after the lyrics panel was closed).
fn active_lyric_track_id(s: &State) -> Option<&str> {
    s.playback
        .track()
        .map(|t| t.id.as_str())
        .filter(|id| !id.is_empty())
}

fn per_track_offset(
    offsets: &std::collections::HashMap<String, i32>,
    track_id: Option<&str>,
) -> i64 {
    let Some(id) = track_id else {
        return 0;
    };
    i64::from(offsets.get(id).copied().unwrap_or(0))
}

fn per_track_lyric_offset_ms(s: &State) -> i64 {
    per_track_offset(&s.settings.lyrics_track_offsets, active_lyric_track_id(s))
}

/// Carry layout-only lyrics state across a per-track reset so the rendered
/// list keeps its measured viewport padding and, when centering is on,
/// re-centers once the new track's lines arrive.
fn carry_lyrics_layout(prev: &LyricsState, next: &mut LyricsState, center_active: bool) {
    next.viewport_h.set(prev.viewport_h.get());
    next.recenter_requested = prev.recenter_requested || center_active;
}

fn retry_remaining_secs(until: Option<Instant>, now: Instant) -> Option<u64> {
    let remaining = until?.checked_duration_since(now)?;
    Some(((remaining.as_millis() as u64).saturating_add(999) / 1000).max(1))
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

fn next_lyric_offset(current: i32, delta: i32) -> i32 {
    current
        .saturating_add(delta)
        .clamp(-LYRIC_OFFSET_LIMIT_MS, LYRIC_OFFSET_LIMIT_MS)
}

fn apply_track_offset_delta(
    offsets: &mut std::collections::HashMap<String, i32>,
    id: String,
    delta: i32,
) {
    let current = offsets.get(&id).copied().unwrap_or(0);
    let next = next_lyric_offset(current, delta);
    if next == 0 {
        offsets.remove(&id);
    } else {
        offsets.insert(id, next);
    }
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
        // Keep chrome up while an overlay/popover is open, the volume slider
        // is being dragged, or keyboard focus sits inside the top/bottom
        // chrome, so controls never fade away under the pointer or focus.
        let keyboard_in_chrome =
            tx.focus_within("lyrics-chrome") || tx.focus_within("lyrics-chrome-bottom");
        if self.popover.is_some()
            || self.context_menu.is_some()
            || self.lyrics_timing_open
            || self.playback.volume_before_drag.is_some()
            || keyboard_in_chrome
        {
            let was_hidden = self.lyrics_chrome_live.get() < 1.0;
            self.hold_lyrics_chrome();
            tx.wake_after(LYRIC_CHROME_HIDE_DELAY);
            return was_hidden;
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
        if self.lyrics.status != LyricsStatus::Ready || !self.lyrics.synced {
            return;
        }
        // Never seek using lines left over from a previous track.
        let Some(track) = self.playback.track() else {
            return;
        };
        if self.lyrics.track_id.as_deref() != Some(track.id.as_str()) {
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
            apply_track_offset_delta(&mut self.settings.lyrics_track_offsets, id, delta_ms);
        } else {
            self.settings.lyrics_offset_ms =
                next_lyric_offset(self.settings.lyrics_offset_ms, delta_ms);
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
            .filter(|id| !id.is_empty())
    }

    /// Replace the lyrics state while preserving viewport padding/recenter
    /// intent across per-track resets.
    fn replace_lyrics(&mut self, mut next: LyricsState) {
        carry_lyrics_layout(&self.lyrics, &mut next, self.settings.lyrics_center_active);
        self.lyrics = next;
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
            self.replace_lyrics(LyricsState {
                open,
                full,
                track_id: Some(track_id),
                status: LyricsStatus::Ready,
                synced: doc.synced,
                instrumental: doc.instrumental,
                source: doc.source,
                lines: doc.lines,
                ..Default::default()
            });
            self.version += 1;
            return;
        }
        // Switch to the new track right away (Loading state) instead of
        // holding the previous song on screen while the provider responds.
        self.replace_lyrics(LyricsState {
            open,
            full,
            track_id: Some(track_id.clone()),
            status: LyricsStatus::Loading,
            ..Default::default()
        });
        let track_id_for_landing = track_id.clone();
        let _ = rune::task::spawn("ferrite-lyrics", move || {
            let outcome = sources::load_lyrics(&track_id, &title, &artist, &album, duration_ms);
            handle.update_if(move |s, _tx| {
                if s.session != session || s.lyrics_seq != seq {
                    return false;
                }
                s.lyrics.cooldown_until = None;
                s.lyrics.track_id = Some(track_id_for_landing.clone());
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
                true
            });
        });
    }

    fn reset_lyrics(&mut self) {
        self.lyrics_seq += 1;
        let open = self.lyrics.open;
        let full = self.lyrics.full;
        self.replace_lyrics(LyricsState {
            open,
            full,
            ..Default::default()
        });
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
        let metadata_ready = !track.title.trim().is_empty() && !track.artist.trim().is_empty();
        let track_changed = self.lyrics.track_id.as_deref() != Some(track.id.as_str());
        if track_changed {
            let open = self.lyrics.open;
            let full = self.lyrics.full;
            let animate_stage =
                full && self.settings.lyrics_track_transition && !self.reduce_motion.get();
            if metadata_ready {
                self.start_lyrics_fetch(track);
            } else {
                // Local TrackStarted events insert a placeholder row and hydrate
                // its metadata asynchronously. Switch the full-window stage to
                // the new song immediately in its waiting state so the previous
                // song never remains on screen while metadata/lyrics load.
                // Bump the sequence so a fetch for the previous track can't land
                // into this placeholder state and overwrite it.
                self.lyrics_seq += 1;
                self.replace_lyrics(LyricsState {
                    open,
                    full,
                    track_id: Some(track.id.clone()),
                    status: LyricsStatus::Idle,
                    ..Default::default()
                });
            }
            return LyricsPoll {
                changed: true,
                animate: animate_stage,
            };
        }
        // Querying providers with an empty title/artist would cache "unavailable"
        // for the real track, so wait for metadata hydration.
        if !metadata_ready {
            return LyricsPoll { changed, animate };
        }
        if self.lyrics.status == LyricsStatus::Idle && self.lyrics.cooldown_until.is_none() {
            self.start_lyrics_fetch(track);
            return LyricsPoll {
                changed: true,
                animate,
            };
        }
        if self.lyrics.status == LyricsStatus::Ready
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

fn retry_button(s: &State, t: &Theme) -> El {
    let cooldown = retry_remaining_secs(s.lyrics.cooldown_until, Instant::now());
    let mut b = el()
        .key("lyrics-retry")
        .role("button")
        .focus_ring(2.0, 2.0, t.accent)
        .h(32.0)
        .px(12.0)
        .radius(8.0)
        .border(1.0, t.border)
        .center();
    if let Some(secs) = cooldown {
        b = b
            .label(format!("Retry lyrics (available in {secs}s)"))
            .help(format!(
                "Lyrics service is cooling down; try again in {secs}s."
            ))
            .disabled(true)
            .fill(t.raised)
            .child(
                text(format!("Retry in {secs}s"))
                    .font(ty::ROW_TITLE)
                    .color(t.text_faint),
            );
    } else {
        b = b
            .label("Retry lyrics")
            .focusable(true)
            .press_on_return()
            .fill(t.raised)
            .cursor(rune::Cursor::Pointer)
            .hover(t.hover)
            .child(text("Retry").font(ty::ROW_TITLE).color(t.text))
            .on_press(|s: &mut State| s.retry_lyrics());
    }
    b
}

fn delay_button(
    key: String,
    label: &'static str,
    per_track: bool,
    action: Option<i32>,
    enabled: bool,
    t: &Theme,
) -> El {
    let mut b = el()
        .key(key)
        .role("button")
        .focus_ring(2.0, 2.0, t.accent)
        .h(32.0)
        .px(11.0)
        .radius(8.0)
        .border(1.0, t.border)
        .center();
    if enabled {
        b = b
            .label(label)
            .focusable(true)
            .press_on_return()
            .cursor(rune::Cursor::Pointer)
            .hover(t.hover)
            .child(text(label).font(ty::ROW_TITLE).color(t.text));
        b = if action.is_none() {
            b.fill(t.raised)
        } else {
            b.fill(t.bg)
        };
        b = b.on_press(move |s: &mut State| match action {
            Some(delta) => s.adjust_lyric_delay(delta, per_track),
            None => s.reset_lyric_delay(per_track),
        });
    } else {
        b = b
            .label(format!("{label} (unavailable)"))
            .disabled(true)
            .fill(t.raised)
            .child(text(label).font(ty::ROW_TITLE).color(t.text_faint));
    }
    b
}

fn delay_section(
    title: &str,
    value_ms: i64,
    per_track: bool,
    enabled: bool,
    prefix: &str,
    t: &Theme,
) -> El {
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
            enabled,
            t,
        ));
    }
    controls = controls.child(el().grow(1.0)).child(delay_button(
        format!("{prefix}-reset"),
        "Reset",
        per_track,
        None,
        enabled,
        t,
    ));
    let value_color = if enabled {
        t.text_secondary
    } else {
        t.text_faint
    };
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
                        .color(value_color),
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
    let has_track = active_lyric_track_id(s).is_some();
    let track_delay = per_track_lyric_offset_ms(s);
    let mut body = col().w_full().gap(14.0).child(delay_section(
        "This track",
        track_delay,
        true,
        has_track,
        "lyrics-delay-track",
        t,
    ));
    if has_track && global != 0 {
        body = body.child(
            text(format!(
                "Plus the default delay {} (effective {})",
                format_delay(global),
                format_delay(lyric_offset_ms(s))
            ))
            .font(ty::ROW_SECONDARY)
            .color(t.text_faint),
        );
    }
    if !has_track {
        body = body.child(
            text("Play a track to set a per-track delay.")
                .font(ty::ROW_SECONDARY)
                .color(t.text_faint)
                .wrap(),
        );
    }
    body = body
        .child(el().w_full().h(1.0).fill(t.border))
        .child(delay_section(
            "Default for all tracks",
            global,
            false,
            true,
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

fn known_lyrics_source(status: LyricsStatus, source: &str) -> Option<&str> {
    if status != LyricsStatus::Ready {
        return None;
    }
    let source = source.trim();
    (!source.is_empty()).then_some(source)
}

fn lyrics_source(s: &State) -> Option<&str> {
    known_lyrics_source(s.lyrics.status, &s.lyrics.source)
}

fn lyric_vertical_padding(full: bool, center_active: bool, viewport_h: f32) -> (f32, f32) {
    let (base_pt, base_pb, line_h): (f32, f32, f32) = if full {
        (110.0, 140.0, 38.0)
    } else {
        (96.0, 120.0, 30.0)
    };
    if center_active {
        let center_pad = ((viewport_h - line_h) * 0.5).max(0.0);
        (base_pt.max(center_pad), base_pb.max(center_pad))
    } else {
        (base_pt, base_pb)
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

fn full_cover(pixels: Option<&rune::Pixels>, t: &Theme, window_size: (f32, f32)) -> El {
    let (win_w, win_h) = window_size;
    let size = (win_h * 0.5).min(win_w * 0.30).clamp(220.0, 520.0);
    let padding = (size * 0.12).clamp(24.0, 52.0);
    col()
        .key("lyrics-cover-col")
        .w(size + padding * 2.0)
        .h_full()
        .center()
        .padding(padding)
        .child(cover_art(pixels, size, 20.0, t))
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
fn line_span_for(lines: &[LyricLine], duration_ms: u64, index: usize) -> (u64, u64) {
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
            if duration_ms > start + 800 {
                est.min(duration_ms)
            } else {
                est
            }
        }
    };
    (start, end.max(start + 1))
}

fn karaoke_progress_for(
    lines: &[LyricLine],
    duration_ms: u64,
    clock_ms: u64,
    offset_ms: i64,
    index: usize,
) -> f32 {
    let (start, end) = line_span_for(lines, duration_ms, index);
    let pos = shift_lyric_time(clock_ms, offset_ms);
    ((pos.saturating_sub(start)) as f32 / (end - start) as f32).clamp(0.0, 1.0)
}

fn karaoke_progress(s: &State, index: usize) -> f32 {
    let duration = s
        .playback
        .snapshot
        .as_ref()
        .map(|snapshot| snapshot.duration_ms)
        .unwrap_or(0);
    karaoke_progress_for(
        &s.lyrics.lines,
        duration,
        s.lyrics.clock_ms,
        lyric_offset_ms(s),
        index,
    )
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
    let Some(current) = s.playback.track() else {
        return message("Nothing playing", "Play a track to see its lyrics.", t);
    };
    if s.lyrics.track_id.as_deref() != Some(current.id.as_str()) {
        return message("Looking for lyrics\u{2026}", "", t);
    }
    match s.lyrics.status {
        LyricsStatus::Idle | LyricsStatus::Loading => message("Looking for lyrics\u{2026}", "", t),
        LyricsStatus::Unavailable => message(
            "No lyrics found",
            "This track isn't in LRCLIB, NetEase Cloud Music, or Lyrics.ovh.",
            t,
        )
        .child(retry_button(s, t)),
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
                .child(retry_button(s, t))
        }
        LyricsStatus::Ready => {
            if s.lyrics.instrumental {
                return message("Instrumental", "No lyrics for this track.", t);
            }
            let (text_font, gap): (rune::tok::TextStyle, f32) = if full {
                (ty::LYRIC_FULL, 16.0)
            } else {
                (ty::LYRIC, 10.0)
            };
            let (pt, pb) = lyric_vertical_padding(
                full,
                s.settings.lyrics_center_active,
                s.lyrics.viewport_h.get(),
            );
            let mut list = col().w_full().gap(gap).pt(pt).pb(pb);
            if !full {
                list = list.px(20.0);
            } else {
                list = list.max_w(760.0);
            }
            let clickable = s.lyrics.synced;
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
                            .press_on_return()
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
                    .scroll_bar_styled(if full {
                        crate::theme::scroll_style_overlay(t)
                    } else {
                        crate::theme::scroll_style(t)
                    }),
            );
            if !full {
                let source = lyrics_source(s);
                let show_timing = clickable && !s.lyrics.lines.is_empty();
                if source.is_some() || show_timing {
                    let mut source_row = row().w_full().justify_center().center_y().gap(2.0);
                    if let Some(source) = source {
                        source_row = source_row.child(
                            text(format!("Lyrics via {source}"))
                                .font(ty::ROW_SECONDARY)
                                .color(t.text_faint),
                        );
                    }
                    if show_timing {
                        source_row = source_row.child(timing_open_button(t, 26.0));
                    }
                    body = body.child(row().w_full().py(6.0).child(source_row));
                }
            }
            body
        }
    }
}

fn full_bottom_chrome(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    col()
        .key("lyrics-chrome-bottom")
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .w_full()
        .live_opacity(s.lyrics_chrome_live.smooth(Spring::new(0.24, 0.0)))
        .live_offset(
            s.lyrics_chrome_bottom_offset_live
                .smooth(Spring::new(0.30, -0.05)),
        )
        .child(crate::player_bar::bar(s, t, layer))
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

pub fn panel(s: &State, t: &Theme, layer: &mut Vec<El>, window_size: (f32, f32)) -> El {
    let full = s.lyrics.full;
    let art = s.playback.track().and_then(|tr| art_pixels(s, tr));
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
            let heading = if tr.title.trim().is_empty() {
                "Loading track\u{2026}".to_string()
            } else if tr.artist.trim().is_empty() {
                tr.title.clone()
            } else {
                format!("{} \u{00b7} {}", tr.title, tr.artist)
            };
            left = left.child(
                text(heading)
                    .w_full()
                    .font(ty::ROW_TITLE)
                    .color(t.text)
                    .single_line()
                    .truncate(),
            );
        }
        if let Some(source) = lyrics_source(s) {
            left = left.child(
                text(format!("Lyrics via {source}"))
                    .w_full()
                    .font(ty::ROW_SECONDARY)
                    .color(t.text_secondary)
                    .single_line()
                    .truncate(),
            );
        }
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
        let track_key = s
            .playback
            .track()
            .map(|tr| tr.id.as_str())
            .or(s.lyrics.track_id.as_deref())
            .unwrap_or("none");
        let (tr, secs, animate) = full_song_transition(s);
        let mut song = col()
            .key(format!("lyrics-full-song-{track_key}"))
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
            stage = stage.child(full_cover(art, t, window_size));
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
        KaraokeMode, LYRIC_OFFSET_LIMIT_MS, LyricLine, LyricsState, LyricsStatus,
        apply_track_offset_delta, carry_lyrics_layout, format_delay, karaoke_chars_safe,
        karaoke_mode, karaoke_progress_for, karaoke_unit_color, known_lyrics_source, line_span_for,
        lyric_vertical_padding, next_lyric_clock, next_lyric_offset, per_track_offset,
        retry_remaining_secs, shift_lyric_time, unshift_lyric_time,
    };
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    fn lyric_line(t_ms: u32, text: &str) -> LyricLine {
        LyricLine {
            t_ms,
            text: text.to_string(),
        }
    }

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

    #[test]
    fn lyrics_state_reset_keeps_viewport_and_recenter_intent() {
        let mut prev = LyricsState::default();
        prev.viewport_h.set(720.0);
        prev.scroll_locked = true;
        let mut next = LyricsState::default();
        carry_lyrics_layout(&prev, &mut next, false);
        assert_eq!(next.viewport_h.get(), 720.0);
        assert!(!next.recenter_requested);
        assert!(!next.scroll_locked);

        let mut next = LyricsState::default();
        carry_lyrics_layout(&prev, &mut next, true);
        assert_eq!(next.viewport_h.get(), 720.0);
        assert!(next.recenter_requested);
    }

    #[test]
    fn centered_active_lyric_pads_using_measured_viewport() {
        let side = lyric_vertical_padding(false, false, 800.0);
        assert_eq!(side, (96.0, 120.0));
        let centered = lyric_vertical_padding(false, true, 800.0);
        assert_eq!(centered, (385.0, 385.0));
        // A short/unmeasured viewport falls back to the base padding.
        assert_eq!(lyric_vertical_padding(true, true, 0.0), (110.0, 140.0));
        assert_eq!(lyric_vertical_padding(true, false, 800.0), (110.0, 140.0));
    }

    #[test]
    fn lyrics_source_requires_ready_status_and_nonempty_source() {
        assert_eq!(
            known_lyrics_source(LyricsStatus::Ready, "LRCLIB"),
            Some("LRCLIB")
        );
        assert_eq!(
            known_lyrics_source(LyricsStatus::Ready, "  NetEase Cloud Music  "),
            Some("NetEase Cloud Music")
        );
        assert_eq!(known_lyrics_source(LyricsStatus::Ready, ""), None);
        assert_eq!(known_lyrics_source(LyricsStatus::Loading, "LRCLIB"), None);
        assert_eq!(known_lyrics_source(LyricsStatus::Error, "LRCLIB"), None);
    }

    #[test]
    fn retry_cooldown_is_disabled_until_deadline() {
        let now = Instant::now();
        assert_eq!(retry_remaining_secs(None, now), None);
        assert_eq!(
            retry_remaining_secs(Some(now + Duration::from_millis(1_200)), now),
            Some(2)
        );
        assert_eq!(
            retry_remaining_secs(Some(now + Duration::from_secs(5)), now),
            Some(5)
        );
        assert_eq!(
            retry_remaining_secs(Some(now - Duration::from_secs(1)), now),
            None
        );
    }

    #[test]
    fn per_track_delay_requires_a_playing_track_id() {
        let mut offsets = HashMap::new();
        offsets.insert("track-a".to_string(), 250);
        assert_eq!(per_track_offset(&offsets, Some("track-a")), 250);
        assert_eq!(per_track_offset(&offsets, Some("track-b")), 0);
        assert_eq!(per_track_offset(&offsets, None), 0);
    }

    #[test]
    fn lyric_clock_tolerance_boundary_and_saturation() {
        // Exactly at the backwards-jitter tolerance the clock holds.
        assert_eq!(next_lyric_clock(5_000, 4_000, true), 5_000);
        // One millisecond beyond it is a real backwards seek and resyncs.
        assert_eq!(next_lyric_clock(5_000, 3_999, true), 3_999);
        // Forward reports always move the clock.
        assert_eq!(next_lyric_clock(5_000, 5_001, true), 5_001);
        // Paused playback follows every report, forward or backwards.
        assert_eq!(next_lyric_clock(5_000, 4_000, false), 4_000);
        assert_eq!(next_lyric_clock(5_000, 9_000, false), 9_000);
        // Saturating arithmetic near u64::MAX never wraps/panics.
        assert_eq!(next_lyric_clock(0, u64::MAX, true), u64::MAX);
        // A drop from u64::MAX to 0 exceeds tolerance, so it resyncs.
        assert_eq!(next_lyric_clock(u64::MAX, 0, true), 0);
        assert_eq!(next_lyric_clock(u64::MAX, 0, false), 0);
        assert_eq!(next_lyric_clock(u64::MAX - 500, u64::MAX, true), u64::MAX);
        assert_eq!(next_lyric_clock(u64::MAX, u64::MAX, true), u64::MAX);
    }

    #[test]
    fn offset_shifts_clamp_round_trip_and_saturate() {
        for offset in [-10_000i64, -500, -1, 0, 1, 500, 10_000] {
            for pos in (0..=20_000u64).step_by(500) {
                let shifted = shift_lyric_time(pos, offset);
                if offset >= 0 {
                    assert_eq!(shifted, pos.saturating_sub(offset as u64));
                } else {
                    assert_eq!(shifted, pos.saturating_add(offset.unsigned_abs()));
                }
                // Without saturation, shift then unshift restores position.
                if (offset >= 0 && pos >= offset as u64)
                    || (offset < 0 && pos <= u64::MAX - offset.unsigned_abs())
                {
                    assert_eq!(unshift_lyric_time(shifted, offset), pos);
                }
            }
        }
        assert_eq!(shift_lyric_time(0, 10_000), 0);
        assert_eq!(unshift_lyric_time(0, -10_000), 0);
        assert_eq!(shift_lyric_time(u64::MAX, -10), u64::MAX);
        assert_eq!(unshift_lyric_time(u64::MAX, 10), u64::MAX);
        assert_eq!(shift_lyric_time(50, i64::MIN), 50 + (1u64 << 63));
        assert_eq!(unshift_lyric_time(0, i64::MAX), i64::MAX as u64);
    }

    #[test]
    fn lyric_offset_delta_clamps_at_limit_and_track_entries_cleanup() {
        assert_eq!(LYRIC_OFFSET_LIMIT_MS, 10_000);
        assert_eq!(next_lyric_offset(0, 500), 500);
        assert_eq!(next_lyric_offset(500, -500), 0);
        assert_eq!(next_lyric_offset(9_800, 500), 10_000);
        assert_eq!(next_lyric_offset(10_000, 1), 10_000);
        assert_eq!(next_lyric_offset(-9_800, -500), -10_000);
        assert_eq!(next_lyric_offset(-10_000, -1), -10_000);
        assert_eq!(next_lyric_offset(0, i32::MAX), 10_000);
        assert_eq!(next_lyric_offset(0, i32::MIN), -10_000);
        assert_eq!(next_lyric_offset(i32::MAX, i32::MAX), 10_000);
        assert_eq!(next_lyric_offset(i32::MIN, i32::MIN), -10_000);

        let mut offsets = HashMap::new();
        apply_track_offset_delta(&mut offsets, "a".to_string(), 500);
        assert_eq!(offsets.get("a"), Some(&500));
        apply_track_offset_delta(&mut offsets, "a".to_string(), -200);
        assert_eq!(offsets.get("a"), Some(&300));
        // Returning to zero removes the override instead of storing zero.
        apply_track_offset_delta(&mut offsets, "a".to_string(), -300);
        assert!(!offsets.contains_key("a"));
        assert_eq!(per_track_offset(&offsets, Some("a")), 0);
        // Limits apply per track and stay stored once clamped.
        apply_track_offset_delta(&mut offsets, "b".to_string(), 99_999);
        assert_eq!(offsets.get("b"), Some(&10_000));
        apply_track_offset_delta(&mut offsets, "b".to_string(), 500);
        assert_eq!(offsets.get("b"), Some(&10_000));
        apply_track_offset_delta(&mut offsets, "c".to_string(), -99_999);
        assert_eq!(offsets.get("c"), Some(&-10_000));
        apply_track_offset_delta(&mut offsets, "d".to_string(), 0);
        assert!(!offsets.contains_key("d"));
    }

    #[test]
    fn line_span_handles_duplicates_gaps_estimates_and_duration_clamps() {
        let lines = vec![
            lyric_line(1_000, "a"),
            lyric_line(1_000, "dup"),
            lyric_line(3_000, "b"),
            lyric_line(20_000, "long"),
        ];
        // Next distinct timestamp (skipping duplicate at same start).
        assert_eq!(line_span_for(&lines, 100_000, 0), (1_000, 3_000));
        assert_eq!(line_span_for(&lines, 100_000, 1), (1_000, 3_000));
        // A gap over 12s uses the character estimate (1 char -> 1.6s min).
        assert_eq!(line_span_for(&lines, 100_000, 2), (3_000, 4_600));
        // Final line uses estimate, capped by playback duration.
        assert_eq!(line_span_for(&lines, 100_000, 3), (20_000, 21_600));
        assert_eq!(line_span_for(&lines, 21_000, 3), (20_000, 21_000));
        assert_eq!(line_span_for(&lines, 20_800, 3), (20_000, 21_600));
        assert_eq!(line_span_for(&lines, 0, 3), (20_000, 21_600));
        // Missing line index has a safe non-zero fallback span.
        assert_eq!(line_span_for(&lines, 100_000, 4), (0, 1));

        // Gap boundary is exactly 12_000ms (inclusive next timestamp).
        assert_eq!(
            line_span_for(&[lyric_line(0, "x"), lyric_line(12_000, "y")], 60_000, 0),
            (0, 12_000)
        );
        // One ms over uses the estimate (min 1600ms).
        assert_eq!(
            line_span_for(&[lyric_line(0, "x"), lyric_line(12_001, "y")], 60_000, 0),
            (0, 1_600)
        );
        // Long line estimate is capped at 8s.
        let long = "a".repeat(100);
        assert_eq!(
            line_span_for(&[lyric_line(0, &long)], 60_000, 0),
            (0, 8_000)
        );
        // Unicode scalar count, not UTF-8 byte length.
        assert_eq!(
            line_span_for(&[lyric_line(0, "曲曲")], 60_000, 0),
            (0, 1_600)
        );
        // Duration clamp only applies when duration exceeds start + 800ms.
        let single = [lyric_line(10_000, "x")];
        assert_eq!(line_span_for(&single, 10_800, 0), (10_000, 11_600));
        assert_eq!(line_span_for(&single, 10_801, 0), (10_000, 10_801));
        // Out-of-order earlier timestamps are skipped in the next-distinct scan.
        let unordered = [
            lyric_line(5_000, "a"),
            lyric_line(4_000, "b"),
            lyric_line(6_000, "c"),
        ];
        assert_eq!(line_span_for(&unordered, 60_000, 0), (5_000, 6_000));
    }

    #[test]
    fn karaoke_progress_clamps_and_respects_offsets() {
        let lines = [lyric_line(10_000, "ab")];
        // "ab" -> 2 chars -> estimate 1600ms, duration allows the estimate.
        assert_eq!(line_span_for(&lines, 20_000, 0), (10_000, 11_600));
        assert_eq!(karaoke_progress_for(&lines, 20_000, 0, 0, 0), 0.0);
        assert_eq!(karaoke_progress_for(&lines, 20_000, 9_999, 0, 0), 0.0);
        assert_eq!(karaoke_progress_for(&lines, 20_000, 10_000, 0, 0), 0.0);
        assert_eq!(karaoke_progress_for(&lines, 20_000, 10_800, 0, 0), 0.5);
        assert_eq!(karaoke_progress_for(&lines, 20_000, 11_600, 0, 0), 1.0);
        assert_eq!(karaoke_progress_for(&lines, 20_000, 99_000, 0, 0), 1.0);
        // Positive delay makes lyric time lag: progress arrives later.
        assert_eq!(karaoke_progress_for(&lines, 20_000, 10_800, 500, 0), 0.1875);
        assert_eq!(karaoke_progress_for(&lines, 20_000, 10_300, 500, 0), 0.0);
        // Negative delay advances lyric time.
        assert_eq!(
            karaoke_progress_for(&lines, 20_000, 10_800, -500, 0),
            0.8125
        );
        assert_eq!(karaoke_progress_for(&lines, 20_000, 11_100, -500, 0), 1.0);
        // Missing index uses the safe fallback span and stays finite/clamped.
        let missing = karaoke_progress_for(&lines, 20_000, 10_800, 0, 5);
        assert!(missing.is_finite() && (0.0..=1.0).contains(&missing));
        assert_eq!(karaoke_progress_for(&lines, 20_000, 0, 0, 5), 0.0);
    }

    #[test]
    fn karaoke_script_classification_covers_range_boundaries() {
        // Safe scripts: ASCII, Latin-extended, Cyrillic, CJK, Hangul, fullwidth.
        let max_line = [
            "a".repeat(24),
            "a".repeat(24),
            "a".repeat(24),
            "a".repeat(24),
            "a".repeat(24),
            "a".repeat(15),
        ]
        .join(" ");
        assert_eq!(max_line.chars().count(), 140);
        let max_word = "x".repeat(24);
        for safe in [
            "",
            "ASCII words 123",
            "\u{00a0}\u{024f}",
            "\u{0370}\u{04ff}",
            "\u{2000}\u{206f}",
            "\u{3000}\u{30ff}",
            "\u{4e00}\u{9fff}",
            "\u{ac00}\u{d7af}",
            "\u{ff01}\u{ff5e}",
            max_line.as_str(),
            max_word.as_str(),
        ] {
            assert!(karaoke_chars_safe(safe), "expected chars mode for {safe:?}");
            assert_eq!(karaoke_mode(safe), KaraokeMode::Chars);
        }
        // Unsafe scripts/marks/gaps or length limits fall back to word units.
        let over_line = [
            "a".repeat(24),
            "a".repeat(24),
            "a".repeat(24),
            "a".repeat(24),
            "a".repeat(24),
            "a".repeat(16),
        ]
        .join(" ");
        assert_eq!(over_line.chars().count(), 141);
        let over_word = "x".repeat(25);
        for unsafe_line in [
            "\u{0250}",
            "\u{036f}",
            "\u{0500}",
            "\u{2070}",
            "\u{2fff}",
            "\u{3100}",
            "\u{4dff}",
            "\u{a000}",
            "\u{abff}",
            "\u{d7b0}",
            "\u{ff00}",
            "\u{ff5f}",
            "\u{009f}",
            "\u{645}\u{631}\u{62d}\u{628}\u{627}",
            "\u{939}\u{92e}\u{938}\u{94d}\u{924}\u{947}",
            "e\u{0301}clair",
            "😀",
            over_line.as_str(),
            over_word.as_str(),
        ] {
            assert!(
                !karaoke_chars_safe(unsafe_line),
                "expected words mode for {unsafe_line:?}"
            );
            assert_eq!(karaoke_mode(unsafe_line), KaraokeMode::Words);
        }
        // Per-word length limit: a 25-char word even with spaces is unsafe.
        assert!(!karaoke_chars_safe("short 1234567890123456789012345"));
        assert!(karaoke_chars_safe("short 123456789012345678901234"));
        assert_eq!(
            karaoke_mode("short 1234567890123456789012345"),
            KaraokeMode::Words
        );
    }

    #[test]
    fn karaoke_unit_colors_cover_boundaries_and_degenerate_totals() {
        let unsung = rune::Color::BLACK;
        let sung = rune::Color::WHITE;
        // No units -> always unsung.
        assert_eq!(karaoke_unit_color(unsung, sung, 0.5, 0, 0), unsung);
        assert_eq!(karaoke_unit_color(unsung, sung, 1.0, 3, 0), unsung);
        // Progress <= 0 -> all unsung; progress >= 1 -> all sung.
        for i in 0..4 {
            assert_eq!(karaoke_unit_color(unsung, sung, 0.0, i, 4), unsung);
            assert_eq!(karaoke_unit_color(unsung, sung, -0.5, i, 4), unsung);
            assert_eq!(karaoke_unit_color(unsung, sung, 1.0, i, 4), sung);
            assert_eq!(karaoke_unit_color(unsung, sung, 1.5, i, 4), sung);
        }
        // Exact slot boundaries: fractional 1/total fills exactly unit 0.
        assert_eq!(karaoke_unit_color(unsung, sung, 0.25, 0, 4), sung);
        assert_eq!(karaoke_unit_color(unsung, sung, 0.25, 1, 4), unsung);
        // Slot at exactly 1 is fully sung; slot at 0 stays unsung.
        assert_eq!(karaoke_unit_color(unsung, sung, 0.75, 2, 4), sung);
        assert_eq!(karaoke_unit_color(unsung, sung, 0.75, 3, 4), unsung);
        // Out-of-range index resolves by the same slot math without panic.
        assert_eq!(karaoke_unit_color(unsung, sung, 0.5, 9, 4), unsung);
        assert_eq!(karaoke_unit_color(unsung, sung, 2.0, 9, 4), unsung);
        assert_eq!(karaoke_unit_color(unsung, sung, 4.0, 9, 4), sung);
        // Partial slot mixes endpoints.
        let mid = karaoke_unit_color(unsung, sung, 0.375, 1, 4);
        assert!(mid.r > 0.0 && mid.r < 1.0);
        assert_eq!(mid.g, mid.r);
        assert_eq!(mid.b, mid.r);
        // Mixing identical colors stays exact.
        let same = karaoke_unit_color(unsung, unsung, 0.375, 1, 4);
        assert_eq!((same.r, same.g, same.b), (0.0, 0.0, 0.0));
    }

    #[test]
    fn lyric_padding_and_source_edges() {
        // Full mode uses larger base padding and per-line height.
        assert_eq!(lyric_vertical_padding(true, false, 0.0), (110.0, 140.0));
        assert_eq!(lyric_vertical_padding(true, true, 0.0), (110.0, 140.0));
        // Center padding grows linearly with viewport height and never shrinks
        // below the base padding.
        assert_eq!(lyric_vertical_padding(false, true, 100.0), (96.0, 120.0));
        assert_eq!(lyric_vertical_padding(false, true, 800.0), (385.0, 385.0));
        assert_eq!(
            lyric_vertical_padding(true, true, 1000.0),
            ((1000.0 - 38.0) / 2.0, (1000.0 - 38.0) / 2.0)
        );
        for status in [
            LyricsStatus::Idle,
            LyricsStatus::Loading,
            LyricsStatus::Ready,
            LyricsStatus::Unavailable,
            LyricsStatus::Error,
        ] {
            let source = known_lyrics_source(status, "  LRCLIB  ");
            if status == LyricsStatus::Ready {
                assert_eq!(source, Some("LRCLIB"));
            } else {
                assert_eq!(source, None);
            }
        }
        assert_eq!(known_lyrics_source(LyricsStatus::Ready, " \t "), None);
        assert_eq!(retry_remaining_secs(None, Instant::now()), None);
        let now = Instant::now();
        assert_eq!(
            retry_remaining_secs(Some(now + Duration::from_millis(1)), now),
            Some(1)
        );
        assert_eq!(
            retry_remaining_secs(Some(now + Duration::from_millis(1_001)), now),
            Some(2)
        );
    }
}
