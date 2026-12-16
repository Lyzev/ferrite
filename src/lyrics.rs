//! Synced/plain lyrics via LRCLIB (free, open, no API key). The Web API has no
//! public lyrics endpoint, so the app queries by track metadata and caches the
//! parsed lines per track id.

use crate::model::TrackRow;
use crate::state::State;
use crate::theme::{Theme, ty};
use crate::{icons, store, widgets};
use rune::{El, ScrollSpec, col, el, icon, row, text};
use rune_kit::ScrollBar as _;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

const API_BASE: &str = "https://lrclib.net";
const CACHE_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const USER_AGENT: &str = concat!(
    "Ferrite/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/Lyzev/ferrite)"
);

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum LyricsStatus {
    #[default]
    Idle,
    Loading,
    Ready,
    Unavailable,
    Error,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub t_ms: u32,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct LyricsDoc {
    #[serde(default)]
    synced: bool,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    lines: Vec<LyricLine>,
}

#[derive(Serialize, Deserialize)]
struct CachedLyrics {
    saved_at: u64,
    doc: LyricsDoc,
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
    pub active: Option<usize>,
    pub(crate) cooldown_until: Option<Instant>,
}

#[derive(Deserialize)]
struct LrcRecord {
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    instrumental: bool,
    #[serde(default, rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
    #[serde(default, rename = "plainLyrics")]
    plain_lyrics: Option<String>,
}

enum FetchErr {
    NotFound,
    RateLimited(u64),
    Failed,
}

enum FetchOutcome {
    Doc(LyricsDoc),
    Unavailable,
    RateLimited(u64),
    Error(String),
}

fn cache_name(track_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(track_id.as_bytes());
    let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    format!("lyrics-{hex}")
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(10))
        .user_agent(USER_AGENT)
        .build()
}

fn enc_q(key: &str, value: &str) -> String {
    format!("{key}={}", crate::auth::form_encode(value))
}

fn get_json<T: serde::de::DeserializeOwned>(agent: &ureq::Agent, url: &str) -> Result<T, FetchErr> {
    match agent.get(url).call() {
        Ok(resp) => resp.into_json::<T>().map_err(|_| FetchErr::Failed),
        Err(ureq::Error::Status(404, _)) => Err(FetchErr::NotFound),
        Err(ureq::Error::Status(429, resp)) => {
            let secs = resp
                .header("Retry-After")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(5)
                .clamp(2, 300);
            Err(FetchErr::RateLimited(secs))
        }
        Err(_) => Err(FetchErr::Failed),
    }
}

fn parse_timestamp(tag: &str) -> Option<u32> {
    let (mins, rest) = tag.split_once(':')?;
    let mins: u64 = mins.trim().parse().ok()?;
    let (secs, frac) = rest.split_once('.').unwrap_or((rest, ""));
    let secs: u64 = secs.trim().parse().ok()?;
    let frac_ms = if frac.is_empty() {
        0.0
    } else {
        format!("0.{frac}")
            .parse::<f64>()
            .ok()
            .map(|f| f * 1000.0)
            .unwrap_or(0.0)
    };
    let total = (mins as f64 * 60.0 + secs as f64) * 1000.0 + frac_ms;
    Some(total.clamp(0.0, u32::MAX as f64) as u32)
}

/// Parse LRC text into timestamped lines (ignores metadata tags; applies `[offset:]`).
pub(crate) fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    let mut offset_ms: i64 = 0;
    let mut out: Vec<LyricLine> = Vec::new();
    for raw_line in raw.lines() {
        let mut s = raw_line.trim().trim_start_matches('\u{feff}');
        if s.is_empty() {
            continue;
        }
        let mut times: Vec<u32> = Vec::new();
        while let Some(rest) = s.strip_prefix('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            let tag = &rest[..end];
            if let Some(v) = tag.strip_prefix("offset:") {
                if let Ok(ms) = v.trim().parse::<i64>() {
                    offset_ms = ms;
                }
                s = rest[end + 1..].trim_start();
                continue;
            }
            if let Some(t) = parse_timestamp(tag) {
                times.push(t);
                s = rest[end + 1..].trim_start();
                continue;
            }
            // Metadata tag ([ar:], [ti:], ...) or non-timestamp bracket.
            if times.is_empty() {
                s = "";
            }
            break;
        }
        if times.is_empty() {
            continue;
        }
        let text = s.trim().to_string();
        if text.is_empty() {
            continue;
        }
        for t in times {
            let t_adj = (i64::from(t) + offset_ms).clamp(0, i64::from(u32::MAX)) as u32;
            out.push(LyricLine {
                t_ms: t_adj,
                text: text.clone(),
            });
        }
    }
    out.sort_by_key(|l| l.t_ms);
    out
}

fn doc_from_record(record: &LrcRecord) -> Option<LyricsDoc> {
    if record.instrumental {
        return Some(LyricsDoc {
            synced: false,
            instrumental: true,
            lines: Vec::new(),
        });
    }
    if let Some(lrc) = record.synced_lyrics.as_deref() {
        let lines = parse_lrc(lrc);
        if !lines.is_empty() {
            return Some(LyricsDoc {
                synced: true,
                instrumental: false,
                lines,
            });
        }
    }
    if let Some(plain) = record.plain_lyrics.as_deref() {
        let mut lines: Vec<String> = plain
            .lines()
            .map(|l| l.trim_end_matches('\r').trim_end().to_string())
            .collect();
        while lines.first().is_some_and(|l| l.trim().is_empty()) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        if lines.iter().any(|l| !l.trim().is_empty()) {
            return Some(LyricsDoc {
                synced: false,
                instrumental: false,
                lines: lines
                    .into_iter()
                    .map(|text| LyricLine { t_ms: 0, text })
                    .collect(),
            });
        }
    }
    None
}

fn best_search_record(records: Vec<LrcRecord>, target_secs: u64) -> Option<LrcRecord> {
    let mut best: Option<(i64, LrcRecord)> = None;
    for r in records {
        let synced = r
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let plain = r
            .plain_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !(r.instrumental || synced || plain) {
            continue;
        }
        let delta = (r.duration - target_secs as f64).abs();
        if delta > 15.0 {
            continue;
        }
        let score = (delta * 10.0) as i64
            + if synced {
                0
            } else if r.instrumental {
                5
            } else {
                30
            };
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, r));
        }
    }
    best.map(|(_, r)| r)
}

fn fetch_remote(title: &str, artist: &str, album: &str, duration_ms: u64) -> FetchOutcome {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() || artist.is_empty() {
        return FetchOutcome::Unavailable;
    }
    let agent = http_agent();
    let dur_secs = ((duration_ms + 500) / 1000).clamp(1, 3600);
    let mut query = format!(
        "{}&{}",
        enc_q("track_name", title),
        enc_q("artist_name", artist)
    );
    if !album.trim().is_empty() {
        query.push('&');
        query.push_str(&enc_q("album_name", album.trim()));
    }
    let get_url = format!("{API_BASE}/api/get?{query}&duration={dur_secs}");
    let record = match get_json::<LrcRecord>(&agent, &get_url) {
        Ok(r) => Some(r),
        Err(FetchErr::NotFound) => None,
        Err(FetchErr::RateLimited(secs)) => return FetchOutcome::RateLimited(secs),
        Err(FetchErr::Failed) => {
            return FetchOutcome::Error(
                "Couldn't load lyrics. Check your connection and try again.".to_string(),
            );
        }
    };
    let record = match record {
        Some(r) => Some(r),
        None => {
            let search_url = format!(
                "{API_BASE}/api/search?{}&{}",
                enc_q("track_name", title),
                enc_q("artist_name", artist)
            );
            match get_json::<Vec<LrcRecord>>(&agent, &search_url) {
                Ok(records) => best_search_record(records, dur_secs),
                Err(FetchErr::RateLimited(secs)) => return FetchOutcome::RateLimited(secs),
                Err(FetchErr::NotFound) => None,
                Err(FetchErr::Failed) => {
                    return FetchOutcome::Error(
                        "Couldn't load lyrics. Check your connection and try again.".to_string(),
                    );
                }
            }
        }
    };
    match record.and_then(|r| doc_from_record(&r)) {
        Some(doc) => FetchOutcome::Doc(doc),
        None => FetchOutcome::Unavailable,
    }
}

fn load_lyrics(
    track_id: &str,
    title: &str,
    artist: &str,
    album: &str,
    duration_ms: u64,
) -> FetchOutcome {
    let name = cache_name(track_id);
    let cached = store::load_json_cache::<CachedLyrics>(&name);
    if let Some(c) = &cached
        && store::now_unix().saturating_sub(c.saved_at) < CACHE_TTL_SECS
    {
        return FetchOutcome::Doc(c.doc.clone());
    }
    let outcome = fetch_remote(title, artist, album, duration_ms);
    if let FetchOutcome::Doc(doc) = &outcome {
        store::save_json_cache(
            &name,
            &CachedLyrics {
                saved_at: store::now_unix(),
                doc: doc.clone(),
            },
        );
        return outcome;
    }
    if let Some(c) = cached {
        return FetchOutcome::Doc(c.doc);
    }
    outcome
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
            let outcome = load_lyrics(&track_id, &title, &artist, &album, duration_ms);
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
                self.lyrics_seq += 1;
                let open = self.lyrics.open;
                let full = self.lyrics.full;
                self.lyrics = LyricsState {
                    open,
                    full,
                    ..Default::default()
                };
                changed = true;
            }
            return changed;
        };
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
            "This track doesn't have lyrics in the LRCLIB database.",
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
            for (i, line) in s.lyrics.lines.iter().enumerate() {
                if line.text.trim().is_empty() {
                    list = list.child(el().key(format!("lyric-line-{i}")).w_full().h(if full {
                        12.0
                    } else {
                        8.0
                    }));
                } else {
                    let active = s.lyrics.synced && s.lyrics.active == Some(i);
                    list = list.child(
                        el().key(format!("lyric-line-{i}")).w_full().child(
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
                        text("Lyrics via LRCLIB")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc_timestamps_and_metadata() {
        let raw = "[ar:Artist]\n[ti:Title]\n[offset:+100]\n[00:01.50]First line\n[00:10.00][00:20.5]Repeated\n\n[01:02.345]Last line";
        let lines = parse_lrc(raw);
        assert_eq!(lines.len(), 4);
        assert_eq!(
            (lines[0].t_ms, lines[0].text.as_str()),
            (1600, "First line")
        );
        assert_eq!((lines[1].t_ms, lines[1].text.as_str()), (10100, "Repeated"));
        assert_eq!((lines[2].t_ms, lines[2].text.as_str()), (20600, "Repeated"));
        assert_eq!(
            (lines[3].t_ms, lines[3].text.as_str()),
            (62445, "Last line")
        );
    }

    #[test]
    fn plain_and_instrumental_documents() {
        let plain = LrcRecord {
            duration: 100.0,
            instrumental: false,
            synced_lyrics: None,
            plain_lyrics: Some("\nline one\nline two\n\n".to_string()),
        };
        let doc = doc_from_record(&plain).unwrap();
        assert!(!doc.synced);
        assert_eq!(doc.lines.len(), 2);
        let instrumental = LrcRecord {
            duration: 100.0,
            instrumental: true,
            synced_lyrics: None,
            plain_lyrics: None,
        };
        assert!(doc_from_record(&instrumental).unwrap().instrumental);
    }
}
