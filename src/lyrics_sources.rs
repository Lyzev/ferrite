//! Lyrics providers, parsing, and cache.
//!
//! LRCLIB (open, no key) is queried first. When it has no synced lyrics,
//! NetEase Cloud Music is tried for a synced match, then Lyrics.ovh for plain
//! text. Results are cached per track id for 30 days.

use crate::auth::form_encode;
use crate::store;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const API_BASE: &str = "https://lrclib.net";
const NETEASE_BASE: &str = "https://music.163.com";
const OVH_BASE: &str = "https://api.lyrics.ovh";
const SOURCE_LRCLIB: &str = "LRCLIB";
const SOURCE_NETEASE: &str = "NetEase Cloud Music";
const SOURCE_OVH: &str = "Lyrics.ovh";
const CACHE_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const NET_ERROR: &str = "Couldn't load lyrics. Check your connection and try again.";
const USER_AGENT: &str = concat!(
    "Ferrite/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/Lyzev/ferrite)"
);

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct LyricLine {
    pub t_ms: u32,
    pub text: String,
}

fn default_source() -> String {
    SOURCE_LRCLIB.to_string()
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct LyricsDoc {
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub instrumental: bool,
    #[serde(default)]
    pub lines: Vec<LyricLine>,
    #[serde(default = "default_source")]
    pub source: String,
}

#[derive(Serialize, Deserialize)]
struct CachedLyrics {
    saved_at: u64,
    doc: LyricsDoc,
}

pub(crate) enum FetchOutcome {
    Doc(LyricsDoc),
    Unavailable,
    RateLimited(u64),
    Error(String),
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

fn cache_name(track_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(track_id.as_bytes());
    let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    format!("lyrics-{hex}")
}

fn http_agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout_read(Duration::from_secs(10))
            .user_agent(USER_AGENT)
            .build()
    })
}

fn enc_q(key: &str, value: &str) -> String {
    format!("{key}={}", form_encode(value))
}

fn get_json<T: serde::de::DeserializeOwned>(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
) -> Result<T, FetchErr> {
    let mut req = agent.get(url);
    for (key, value) in headers {
        req = req.set(key, value);
    }
    match req.call() {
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
        for t in times {
            let t_adj = i64::from(t)
                .saturating_add(offset_ms)
                .clamp(0, i64::from(u32::MAX)) as u32;
            out.push(LyricLine {
                t_ms: t_adj,
                text: text.clone(),
            });
        }
    }
    out.sort_by_key(|l| l.t_ms);
    out
}

fn plain_lines(plain: &str) -> Vec<LyricLine> {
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
    if !lines.iter().any(|l| !l.trim().is_empty()) {
        return Vec::new();
    }
    lines
        .into_iter()
        .map(|text| LyricLine { t_ms: 0, text })
        .collect()
}

fn doc_from_record(record: &LrcRecord, source: &str) -> Option<LyricsDoc> {
    if record.instrumental {
        return Some(LyricsDoc {
            synced: false,
            instrumental: true,
            lines: Vec::new(),
            source: source.to_string(),
        });
    }
    if let Some(lrc) = record.synced_lyrics.as_deref() {
        let lines = parse_lrc(lrc);
        if lines.iter().any(|l| !l.text.trim().is_empty()) {
            return Some(LyricsDoc {
                synced: true,
                instrumental: false,
                lines,
                source: source.to_string(),
            });
        }
    }
    if let Some(plain) = record.plain_lyrics.as_deref() {
        let lines = plain_lines(plain);
        if !lines.is_empty() {
            return Some(LyricsDoc {
                synced: false,
                instrumental: false,
                lines,
                source: source.to_string(),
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
        if target_secs > 0 && delta > 15.0 {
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

fn primary_artist(artist: &str) -> Option<&str> {
    let trimmed = artist.trim();
    let mut split = trimmed;
    if let Some(i) = split.find([',', '&']) {
        split = split[..i].trim();
    }
    let lower = split.to_ascii_lowercase();
    for sep in [" feat.", " ft.", " with "] {
        if let Some(i) = lower.find(sep) {
            split = split[..i].trim();
        }
    }
    (split != trimmed && !split.is_empty()).then_some(split)
}

fn fetch_lrclib(
    agent: &ureq::Agent,
    title: &str,
    artist: &str,
    album: &str,
    duration_ms: u64,
) -> FetchOutcome {
    let dur_secs = if duration_ms == 0 {
        0
    } else {
        ((duration_ms + 500) / 1000).clamp(1, 3600)
    };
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
    match get_json::<LrcRecord>(agent, &get_url, &[]) {
        Ok(record) => {
            if let Some(doc) = doc_from_record(&record, SOURCE_LRCLIB) {
                return FetchOutcome::Doc(doc);
            }
        }
        Err(FetchErr::NotFound) => {}
        Err(FetchErr::RateLimited(secs)) => return FetchOutcome::RateLimited(secs),
        Err(FetchErr::Failed) => return FetchOutcome::Error(NET_ERROR.to_string()),
    }
    let mut artists = vec![artist];
    if let Some(primary) = primary_artist(artist)
        && primary != artist
    {
        artists.push(primary);
    }
    for name in artists {
        let search_url = format!(
            "{API_BASE}/api/search?{}&{}",
            enc_q("track_name", title),
            enc_q("artist_name", name)
        );
        match get_json::<Vec<LrcRecord>>(agent, &search_url, &[]) {
            Ok(records) => {
                if let Some(record) = best_search_record(records, dur_secs)
                    && let Some(doc) = doc_from_record(&record, SOURCE_LRCLIB)
                {
                    return FetchOutcome::Doc(doc);
                }
            }
            Err(FetchErr::NotFound) => {}
            Err(FetchErr::RateLimited(secs)) => return FetchOutcome::RateLimited(secs),
            Err(FetchErr::Failed) => return FetchOutcome::Error(NET_ERROR.to_string()),
        }
    }
    FetchOutcome::Unavailable
}

#[derive(Deserialize)]
struct NeSearch {
    #[serde(default)]
    result: Option<NeSearchResult>,
}

#[derive(Deserialize)]
struct NeSearchResult {
    #[serde(default)]
    songs: Vec<NeSong>,
}

#[derive(Deserialize)]
struct NeArtist {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct NeSong {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    artists: Vec<NeArtist>,
    #[serde(default)]
    duration: u64,
}

#[derive(Deserialize)]
struct NeLyrics {
    #[serde(default)]
    lrc: Option<NeLrc>,
}

#[derive(Deserialize)]
struct NeLrc {
    #[serde(default)]
    lyric: String,
}

/// Case-folded alphanumeric tokens separated by single spaces.
fn normalize(s: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in s.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            out.push(ch);
            pending_space = false;
        } else {
            pending_space = true;
        }
    }
    out
}

/// Normalized title without trailing version/parenthetical suffixes.
fn base_title(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut cut = lower.len();
    for marker in [" (", " [", " - ", " \u{2013} ", " \u{2014} "] {
        if let Some(i) = lower.find(marker) {
            cut = cut.min(i);
        }
    }
    normalize(&lower[..cut])
}

fn best_netease_song<'a>(
    songs: &'a [NeSong],
    title: &str,
    artist: &str,
    duration_ms: u64,
) -> Option<&'a NeSong> {
    let want_title = normalize(title);
    let want_base = base_title(title);
    let want_artist = normalize(artist);
    if want_title.is_empty() || want_artist.is_empty() {
        return None;
    }
    let mut best: Option<(i64, &NeSong)> = None;
    for song in songs {
        if song.id == 0 {
            continue;
        }
        let song_title = normalize(&song.name);
        let title_penalty = if song_title == want_title {
            0
        } else if !want_base.is_empty() && base_title(&song.name) == want_base {
            8
        } else {
            continue;
        };
        let names: Vec<String> = song
            .artists
            .iter()
            .map(|a| normalize(&a.name))
            .filter(|n| !n.is_empty())
            .collect();
        if names.is_empty() {
            continue;
        }
        let joined = names.join(" ");
        let artist_penalty = if joined == want_artist {
            0
        } else if joined.contains(&want_artist)
            || want_artist.contains(&joined)
            || names
                .iter()
                .any(|n| want_artist.contains(n.as_str()) || n.contains(&want_artist))
        {
            25
        } else {
            continue;
        };
        let mut score = title_penalty + artist_penalty;
        if duration_ms > 0 && song.duration > 0 {
            let delta = song.duration.abs_diff(duration_ms);
            if delta > 20_000 {
                continue;
            }
            score += (delta / 1000) as i64 * 4;
        }
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, song));
        }
    }
    best.map(|(_, song)| song)
}

/// Credit roles NetEase embeds as timed lines at the top of many LRC files.
fn is_credit_line(text: &str) -> bool {
    let t = text.trim();
    let Some(idx) = t.find([':', '\u{ff1a}']) else {
        return false;
    };
    let role = t[..idx].trim().to_lowercase();
    if role.is_empty() || role.chars().count() > 24 {
        return false;
    }
    const EN: &[&str] = &[
        "lyrics",
        "lyrics by",
        "lyricist",
        "composed",
        "composed by",
        "composer",
        "arranged",
        "arranged by",
        "arranger",
        "produced",
        "produced by",
        "producer",
        "mixed",
        "mixed by",
        "mix",
        "mix by",
        "mastered",
        "mastered by",
        "mastering",
        "written",
        "written by",
        "recorded",
        "recorded by",
        "recording",
        "engineer",
        "engineered by",
        "vocals",
        "backing vocals",
        "op",
        "sp",
    ];
    if EN.contains(&role.as_str()) {
        return true;
    }
    const CN: &[&str] = &[
        "作词", "作曲", "编曲", "制作", "监制", "混音", "母带", "录音", "出品", "发行", "和声",
        "吉他", "贝斯", "弦乐", "企划", "统筹", "词", "曲",
    ];
    CN.iter().any(|k| role.contains(k))
}

fn parse_netease_lrc(raw: &str) -> Vec<LyricLine> {
    let mut lines = parse_lrc(raw);
    lines.retain(|l| !is_credit_line(&l.text));
    lines
}

fn fetch_netease(agent: &ureq::Agent, title: &str, artist: &str, duration_ms: u64) -> FetchOutcome {
    const HEADERS: &[(&str, &str)] = &[
        ("Referer", "https://music.163.com/"),
        ("Cookie", "os=pc; appver=2.9.7"),
    ];
    let query = format!("{} {}", title.trim(), artist.trim());
    let search_url = format!(
        "{NETEASE_BASE}/api/search/get?{}&type=1&limit=8&offset=0",
        enc_q("s", query.trim())
    );
    let search: NeSearch = match get_json(agent, &search_url, HEADERS) {
        Ok(v) => v,
        Err(FetchErr::NotFound) => return FetchOutcome::Unavailable,
        Err(FetchErr::RateLimited(secs)) => return FetchOutcome::RateLimited(secs),
        Err(FetchErr::Failed) => return FetchOutcome::Error(NET_ERROR.to_string()),
    };
    let songs = search.result.map(|r| r.songs).unwrap_or_default();
    let Some(song) = best_netease_song(&songs, title, artist, duration_ms) else {
        return FetchOutcome::Unavailable;
    };
    let lyric_url = format!(
        "{NETEASE_BASE}/api/song/lyric?id={}&lv=1&kv=1&tv=-1",
        song.id
    );
    let resp: NeLyrics = match get_json(agent, &lyric_url, HEADERS) {
        Ok(v) => v,
        Err(FetchErr::NotFound) => return FetchOutcome::Unavailable,
        Err(FetchErr::RateLimited(secs)) => return FetchOutcome::RateLimited(secs),
        Err(FetchErr::Failed) => return FetchOutcome::Error(NET_ERROR.to_string()),
    };
    let lines = parse_netease_lrc(&resp.lrc.map(|l| l.lyric).unwrap_or_default());
    if !lines.iter().any(|l| !l.text.trim().is_empty()) {
        return FetchOutcome::Unavailable;
    }
    FetchOutcome::Doc(LyricsDoc {
        synced: true,
        instrumental: false,
        lines,
        source: SOURCE_NETEASE.to_string(),
    })
}

#[derive(Deserialize)]
struct OvhLyrics {
    #[serde(default)]
    lyrics: String,
}

fn fetch_lyrics_ovh(agent: &ureq::Agent, title: &str, artist: &str) -> FetchOutcome {
    let url = format!(
        "{OVH_BASE}/v1/{}/{}",
        form_encode(artist.trim()),
        form_encode(title.trim())
    );
    let resp: OvhLyrics = match get_json(agent, &url, &[]) {
        Ok(v) => v,
        Err(FetchErr::NotFound) => return FetchOutcome::Unavailable,
        Err(FetchErr::RateLimited(secs)) => return FetchOutcome::RateLimited(secs),
        Err(FetchErr::Failed) => return FetchOutcome::Error(NET_ERROR.to_string()),
    };
    let lines = plain_lines(&resp.lyrics);
    if lines.is_empty() {
        return FetchOutcome::Unavailable;
    }
    FetchOutcome::Doc(LyricsDoc {
        synced: false,
        instrumental: false,
        lines,
        source: SOURCE_OVH.to_string(),
    })
}

fn fetch_remote(title: &str, artist: &str, album: &str, duration_ms: u64) -> FetchOutcome {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() || artist.is_empty() {
        return FetchOutcome::Unavailable;
    }
    let agent = http_agent();
    let mut plain: Option<LyricsDoc> = None;
    let mut rate_limit: Option<u64> = None;
    let mut failed = false;

    match fetch_lrclib(agent, title, artist, album, duration_ms) {
        FetchOutcome::Doc(doc) if doc.synced || doc.instrumental => return FetchOutcome::Doc(doc),
        FetchOutcome::Doc(doc) => plain = Some(doc),
        FetchOutcome::RateLimited(secs) => rate_limit = Some(secs),
        FetchOutcome::Error(_) => failed = true,
        FetchOutcome::Unavailable => {}
    }
    match fetch_netease(agent, title, artist, duration_ms) {
        FetchOutcome::Doc(doc) => return FetchOutcome::Doc(doc),
        FetchOutcome::RateLimited(secs) => {
            rate_limit = Some(rate_limit.map_or(secs, |old| old.max(secs)));
        }
        FetchOutcome::Error(_) => failed = true,
        FetchOutcome::Unavailable => {}
    }
    if let Some(doc) = plain {
        return FetchOutcome::Doc(doc);
    }
    match fetch_lyrics_ovh(agent, title, artist) {
        FetchOutcome::Doc(doc) => return FetchOutcome::Doc(doc),
        FetchOutcome::RateLimited(secs) => {
            rate_limit = Some(rate_limit.map_or(secs, |old| old.max(secs)));
        }
        FetchOutcome::Error(_) => failed = true,
        FetchOutcome::Unavailable => {}
    }
    if let Some(secs) = rate_limit {
        FetchOutcome::RateLimited(secs)
    } else if failed {
        FetchOutcome::Error(NET_ERROR.to_string())
    } else {
        FetchOutcome::Unavailable
    }
}

pub(crate) fn fresh_cached_lyrics(track_id: &str) -> Option<LyricsDoc> {
    let cached = store::load_json_cache::<CachedLyrics>(&cache_name(track_id))?;
    if store::now_unix().saturating_sub(cached.saved_at) < CACHE_TTL_SECS {
        Some(cached.doc)
    } else {
        None
    }
}

pub(crate) fn load_lyrics(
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
    fn timed_empty_lines_survive_as_interludes() {
        let lines = parse_lrc("[00:01.00]First\n[00:05.00]\n[00:09.50]Second");
        assert_eq!(lines.len(), 3);
        assert_eq!((lines[1].t_ms, lines[1].text.as_str()), (5000, ""));
        assert_eq!((lines[2].t_ms, lines[2].text.as_str()), (9500, "Second"));
    }

    #[test]
    fn plain_and_instrumental_documents() {
        let plain = LrcRecord {
            duration: 100.0,
            instrumental: false,
            synced_lyrics: None,
            plain_lyrics: Some("\nline one\nline two\n\n".to_string()),
        };
        let doc = doc_from_record(&plain, SOURCE_LRCLIB).unwrap();
        assert!(!doc.synced);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.source, SOURCE_LRCLIB);
        let instrumental = LrcRecord {
            duration: 100.0,
            instrumental: true,
            synced_lyrics: None,
            plain_lyrics: None,
        };
        assert!(
            doc_from_record(&instrumental, SOURCE_LRCLIB)
                .unwrap()
                .instrumental
        );
    }

    #[test]
    fn netease_filter_credits_and_matches_song() {
        let raw = "[00:00.000] 作词 : A/B\n[00:01.000] 作曲 : C\n[00:10.970] Real line\n[00:12.500] Lyrics by : D\n[00:14.000] Second line";
        let lines = parse_netease_lrc(raw);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].t_ms, 10970);
        assert_eq!(lines[0].text, "Real line");
        assert_eq!(lines[1].t_ms, 14000);

        let songs = vec![
            NeSong {
                id: 1,
                name: "Cruel Summer (Live)".to_string(),
                artists: vec![NeArtist {
                    name: "Taylor Swift".to_string(),
                }],
                duration: 229_000,
            },
            NeSong {
                id: 2,
                name: "Cruel Summer".to_string(),
                artists: vec![NeArtist {
                    name: "Taylor Swift".to_string(),
                }],
                duration: 178_400,
            },
            NeSong {
                id: 3,
                name: "Cruel Summer".to_string(),
                artists: vec![NeArtist {
                    name: "Someone Else".to_string(),
                }],
                duration: 178_400,
            },
        ];
        let best = best_netease_song(&songs, "Cruel Summer", "Taylor Swift", 178_425).unwrap();
        assert_eq!(best.id, 2);
        assert_eq!(
            primary_artist("Taylor Swift, Sabrina Carpenter"),
            Some("Taylor Swift")
        );
        assert_eq!(primary_artist("ZAYN & Taylor Swift"), Some("ZAYN"));
        assert_eq!(primary_artist("Taylor Swift"), None);
    }

    fn record(
        duration: f64,
        instrumental: bool,
        synced: Option<&str>,
        plain: Option<&str>,
    ) -> LrcRecord {
        LrcRecord {
            duration,
            instrumental,
            synced_lyrics: synced.map(str::to_string),
            plain_lyrics: plain.map(str::to_string),
        }
    }

    fn song(id: u64, name: &str, artists: &[&str], duration: u64) -> NeSong {
        NeSong {
            id,
            name: name.to_string(),
            artists: artists
                .iter()
                .map(|name| NeArtist {
                    name: (*name).to_string(),
                })
                .collect(),
            duration,
        }
    }

    #[test]
    fn parse_timestamp_handles_forms_malformed_and_extremes() {
        assert_eq!(parse_timestamp("00:00"), Some(0));
        assert_eq!(parse_timestamp("00:01"), Some(1_000));
        assert_eq!(parse_timestamp(" 1 : 2 "), Some(62_000));
        assert_eq!(parse_timestamp("1:2.5"), Some(62_500));
        assert_eq!(parse_timestamp("01:02.345"), Some(62_345));
        assert_eq!(parse_timestamp("00:59.999"), Some(59_999));
        // Seconds/minutes above their conventional range are still linear ms.
        assert_eq!(parse_timestamp("00:90.5"), Some(90_500));
        assert_eq!(parse_timestamp("60:00"), Some(3_600_000));
        // Empty/malformed fractions are ignored rather than failing the tag.
        assert_eq!(parse_timestamp("00:01."), Some(1_000));
        assert_eq!(parse_timestamp("00:01.abc"), Some(1_000));
        assert_eq!(parse_timestamp("00:01.-5"), Some(1_000));
        // Malformed/negative/overflowing tags are rejected.
        assert_eq!(parse_timestamp(""), None);
        assert_eq!(parse_timestamp("1"), None);
        assert_eq!(parse_timestamp(":"), None);
        assert_eq!(parse_timestamp("a:01"), None);
        assert_eq!(parse_timestamp("01:a"), None);
        assert_eq!(parse_timestamp("-1:02"), None);
        assert_eq!(parse_timestamp("01:-2"), None);
        assert_eq!(parse_timestamp("01:02:03"), None);
        assert_eq!(parse_timestamp("999999999999999999999:00"), None);
        // Huge but parseable timestamps saturate to u32::MAX ms.
        assert_eq!(
            parse_timestamp("18446744073709551615:59.999"),
            Some(u32::MAX)
        );
        assert_eq!(parse_timestamp("999999999999999999:00"), Some(u32::MAX));
    }

    #[test]
    fn lrc_offset_tags_apply_sequentially_clamp_and_ignore_malformed() {
        let raw = "\
[offset:+250]
[00:01.00]A
[offset: -500 ]
[00:02.00]B
[offset:bad]
[00:00.10]C
[offset:99999]
[00:00.00]D
[offset:-99999]
[00:00.00]E
[offset:100][00:01.00]Inline";
        let lines = parse_lrc(raw);
        assert_eq!(
            lines
                .iter()
                .map(|l| (l.t_ms, l.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (0, "C"),
                (0, "E"),
                (1_100, "Inline"),
                (1_250, "A"),
                (1_500, "B"),
                (99_999, "D"),
            ]
        );

        // Extreme offset values saturate instead of overflowing.
        let extreme = parse_lrc(
            "[offset:9223372036854775807]\n[00:00.01]High\n\
             [offset:-9223372036854775808]\n[00:00.01]Low",
        );
        assert_eq!(
            extreme
                .iter()
                .map(|l| (l.t_ms, l.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(0, "Low"), (u32::MAX, "High")]
        );
    }

    #[test]
    fn lrc_crlf_bom_metadata_malformed_negative_and_out_of_order() {
        let raw = "\u{feff}[ti:Song]\r\n\
                   [ar:Artist]\r\n\
                   [00:10.00][00:05.5]Repeated\r\n\
                   \r\n\
                   [00:03.000]Early\r\n\
                   \u{feff}[00:04.00]Bom\r\n\
                   [garbage] ignored\r\n\
                   [00:20.00 no close\r\n\
                   [00:00.00]\r\n\
                   [-00:01]negative\r\n\
                   [99:99.999]Late\r\n";
        let lines = parse_lrc(raw);
        assert_eq!(
            lines
                .iter()
                .map(|l| (l.t_ms, l.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (0, ""),
                (3_000, "Early"),
                (4_000, "Bom"),
                (5_500, "Repeated"),
                (10_000, "Repeated"),
                (6_039_999, "Late"),
            ]
        );
        // CRLF and LF parse identically for ordinary text.
        assert_eq!(
            parse_lrc(raw)
                .iter()
                .map(|l| (l.t_ms, l.text.clone()))
                .collect::<Vec<_>>(),
            parse_lrc(&raw.replace("\r\n", "\n"))
                .iter()
                .map(|l| (l.t_ms, l.text.clone()))
                .collect::<Vec<_>>()
        );
        // Empty/whitespace/plain-only input yields no synced lines.
        assert!(parse_lrc("").is_empty());
        assert!(parse_lrc("  \n\t\r\n").is_empty());
        assert!(parse_lrc("[ar:Artist]\n[ti:Title]\nplain words").is_empty());
        assert!(parse_lrc("just plain lyrics\nsecond line").is_empty());
        // Dangling bracket and huge timestamps do not panic.
        assert!(parse_lrc("[00:01.00").is_empty());
        let huge = parse_lrc("[18446744073709551615:59.999]Huge\n[00:00.00]Zero");
        assert_eq!(
            huge.iter()
                .map(|l| (l.t_ms, l.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(0, "Zero"), (u32::MAX, "Huge")]
        );
    }

    #[test]
    fn document_fallback_prefers_instrumental_then_synced_then_plain() {
        // Instrumental wins even when both lyric fields are populated.
        let instrumental = record(200.0, true, Some("[00:01.00]Ignored"), Some("Also ignored"));
        let doc = doc_from_record(&instrumental, "Src").unwrap();
        assert!(doc.instrumental);
        assert!(!doc.synced);
        assert!(doc.lines.is_empty());
        assert_eq!(doc.source, "Src");

        // Synced with at least one non-empty line wins over plain.
        let synced = record(
            200.0,
            false,
            Some("[00:02.00]Synced\n[00:01.00]\n[00:03.00]More"),
            Some("plain"),
        );
        let doc = doc_from_record(&synced, SOURCE_LRCLIB).unwrap();
        assert!(doc.synced);
        assert!(!doc.instrumental);
        assert_eq!(doc.lines.len(), 3);
        assert_eq!(
            doc.lines
                .iter()
                .map(|l| (l.t_ms, l.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(1_000, ""), (2_000, "Synced"), (3_000, "More")]
        );

        // Synced text that parses to only empty lines falls back to plain.
        for bad_synced in [
            "",
            "  \n\t",
            "[00:01.00]\n[00:02.00]   ",
            "[ar:Artist]\nnot timed",
        ] {
            let fallback = record(
                200.0,
                false,
                Some(bad_synced),
                Some("\r\n  first  \r\n\r\nsecond\r\n \t \r\n"),
            );
            let doc = doc_from_record(&fallback, SOURCE_OVH).unwrap();
            assert!(!doc.synced, "bad synced {bad_synced:?} should fall back");
            assert!(!doc.instrumental);
            assert_eq!(doc.source, SOURCE_OVH);
            assert_eq!(
                doc.lines
                    .iter()
                    .map(|l| (l.t_ms, l.text.as_str()))
                    .collect::<Vec<_>>(),
                vec![(0, "  first"), (0, ""), (0, "second")]
            );
        }

        // Nothing usable -> None.
        for empty in [
            record(200.0, false, None, None),
            record(200.0, false, Some("  "), Some("\n \t\r\n")),
            record(200.0, false, Some("[00:01.00]"), None),
        ] {
            assert!(doc_from_record(&empty, SOURCE_LRCLIB).is_none());
        }
        assert!(plain_lines("").is_empty());
        assert!(plain_lines(" \n\t\n").is_empty());
    }

    #[test]
    fn lrclib_search_record_ranking_filters_and_ties() {
        // Duration mismatch beyond 15s is excluded even for synced lyrics.
        let records = vec![
            record(260.0, false, Some("[00:01.00]far"), None),
            record(200.0, false, None, Some("plain")),
        ];
        assert_eq!(
            best_search_record(records, 200)
                .unwrap()
                .plain_lyrics
                .as_deref(),
            Some("plain")
        );

        // Prefer synced over closer plain and over instrumental at equal delta.
        let records = vec![
            record(200.0, false, None, Some("plain")),
            record(201.0, true, None, None),
            record(201.0, false, Some("[00:01.00]synced"), None),
        ];
        let best = best_search_record(records, 200).unwrap();
        assert_eq!(best.synced_lyrics.as_deref(), Some("[00:01.00]synced"));

        // Blank lyric fields and instrumental-only records are handled.
        let records = vec![
            record(200.0, false, Some("   "), Some("  ")),
            record(200.0, true, Some(""), None),
        ];
        assert!(best_search_record(records, 200).unwrap().instrumental);

        // Target duration 0 disables the duration filter; target-match delta
        // still ranks nearer durations first.
        let far_only = vec![record(9_999.0, false, Some("[00:01.00]a"), None)];
        assert_eq!(
            best_search_record(far_only, 0)
                .unwrap()
                .synced_lyrics
                .as_deref(),
            Some("[00:01.00]a")
        );
        let records = vec![
            record(9_999.0, false, Some("[00:01.00]a"), None),
            record(12.0, false, Some("[00:01.00]b"), None),
        ];
        assert_eq!(
            best_search_record(records, 0)
                .unwrap()
                .synced_lyrics
                .as_deref(),
            Some("[00:01.00]b")
        );

        // Equal scores keep the first record (stable).
        let records = vec![
            record(200.0, false, None, Some("first")),
            record(200.0, false, None, Some("second")),
        ];
        assert_eq!(
            best_search_record(records, 200)
                .unwrap()
                .plain_lyrics
                .as_deref(),
            Some("first")
        );

        // All filtered out -> None.
        let records = vec![
            record(300.0, false, Some("[00:01.00]far"), None),
            record(200.0, false, None, None),
        ];
        assert!(best_search_record(records, 200).is_none());
        assert!(best_search_record(Vec::new(), 200).is_none());
    }

    #[test]
    fn normalize_and_base_title_are_idempotent_and_strip_suffixes() {
        for (input, expected) in [
            ("  Hello,   World!  ", "hello world"),
            ("AC/DC", "ac dc"),
            ("---", ""),
            ("ÄÖÜ ßeta", "äöü ßeta"),
            (
                "Cruel Summer (Taylor's Version)",
                "cruel summer taylor s version",
            ),
            ("Song\t\nName", "song name"),
        ] {
            assert_eq!(normalize(input), expected);
            assert_eq!(normalize(&normalize(input)), expected);
        }

        assert_eq!(base_title("Cruel Summer (Live)"), "cruel summer");
        assert_eq!(base_title("Cruel Summer [Deluxe]"), "cruel summer");
        assert_eq!(base_title("Cruel Summer - Remastered"), "cruel summer");
        assert_eq!(base_title("Cruel Summer \u{2013} Live"), "cruel summer");
        assert_eq!(base_title("Cruel Summer \u{2014} Live"), "cruel summer");
        assert_eq!(
            base_title("Cruel Summer (Live) - Remastered"),
            "cruel summer"
        );
        assert_eq!(base_title("Plain Title"), "plain title");
        assert_eq!(base_title("  "), "");
    }

    #[test]
    fn netease_credit_lines_filter_english_and_chinese_roles() {
        for credit in [
            "Lyrics: Someone",
            "Lyrics by : Someone",
            "lyricist: Someone",
            "Composed by: Someone",
            "Arranged: Someone",
            "Produced by: Someone",
            "Mixed by: Someone",
            "Mastered: Someone",
            "Written by: Someone",
            "Vocals: Someone",
            "OP: Someone",
            "SP: Someone",
            "作词 : A/B",
            "作曲：C",
            "编曲 : D",
            "制作人: E",
            "混音: F",
            "母带: G",
            "录音: H",
            "和声: I",
            "吉他: J",
            "词: K",
        ] {
            assert!(is_credit_line(credit), "expected credit: {credit:?}");
        }
        for lyric in [
            "Hello world",
            "Wait: I said no",
            "Artist: not a known role",
            ": no role",
            "",
            "this role name is far too long to be a credit: text",
            "作词人的名字?",
        ] {
            assert!(
                !is_credit_line(lyric),
                "unexpected classification for {lyric:?}"
            );
        }

        // parse_netease_lrc removes credits and keeps timed empties/lyrics.
        let raw = "[00:00.00] 作词 : A\n[00:01.00]\n[00:10.97] Real line\n\
                   [00:12.50] Lyrics by : D\n[00:14.00] Second line\n[00:15.00]Wait: I said";
        let lines = parse_netease_lrc(raw);
        assert_eq!(
            lines
                .iter()
                .map(|l| (l.t_ms, l.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (1_000, ""),
                (10_970, "Real line"),
                (14_000, "Second line"),
                (15_000, "Wait: I said"),
            ]
        );
    }

    #[test]
    fn netease_song_matching_handles_duration_artist_title_and_limits() {
        // Blank inputs and id 0 are rejected.
        let s = song(1, "Song", &["Artist"], 100_000);
        assert!(best_netease_song(&[s], "", "Artist", 0).is_none());
        let s = song(1, "Song", &["Artist"], 100_000);
        assert!(best_netease_song(&[s], "Song", "  ", 0).is_none());
        let s = song(0, "Song", &["Artist"], 100_000);
        assert!(best_netease_song(&[s], "Song", "Artist", 100_000).is_none());

        // Exact title+artist beats base-title match; duration tolerance is 20s.
        let songs = vec![
            song(1, "Song (Live)", &["Artist"], 100_000),
            song(2, "Song", &["Artist"], 120_000),
            song(3, "Song", &["Artist"], 120_001),
        ];
        assert_eq!(
            best_netease_song(&songs, "Song", "Artist", 100_000)
                .unwrap()
                .id,
            1
        );
        let songs = vec![
            song(1, "Song (Live)", &["Artist"], 100_000),
            song(2, "Song", &["Artist"], 120_001),
        ];
        assert_eq!(
            best_netease_song(&songs, "Song", "Artist", 100_000)
                .unwrap()
                .id,
            1
        );
        // A closer duration can beat the base-title penalty.
        let songs = vec![
            song(1, "Song (Live)", &["Artist"], 110_000),
            song(2, "Song", &["Artist"], 100_000),
        ];
        assert_eq!(
            best_netease_song(&songs, "Song", "Artist", 100_000)
                .unwrap()
                .id,
            2
        );
        // Zero durations bypass the duration filter/penalty.
        let songs = vec![song(1, "Song", &["Artist"], 0)];
        assert_eq!(
            best_netease_song(&songs, "Song", "Artist", 999_000)
                .unwrap()
                .id,
            1
        );
        let songs = vec![song(1, "Song", &["Artist"], 999_000)];
        assert_eq!(
            best_netease_song(&songs, "Song", "Artist", 0).unwrap().id,
            1
        );

        // Artist matching accepts joined lists, contains, and per-artist hits.
        let songs = vec![
            song(1, "Song", &["Other"], 100_000),
            song(2, "Song", &["Taylor Swift Tribute"], 100_000),
            song(3, "Song", &["Taylor Swift", "Ed Sheeran"], 100_000),
            song(4, "Song", &["  ", ""], 100_000),
            song(5, "Song", &["Taylor Swift"], 100_000),
        ];
        assert_eq!(
            best_netease_song(&songs, "Song", "Taylor Swift", 100_000)
                .unwrap()
                .id,
            5
        );
        assert_eq!(
            best_netease_song(&songs, "Song", "Taylor Swift Ed Sheeran", 100_000)
                .unwrap()
                .id,
            3
        );
        let songs = vec![
            song(1, "Song", &["Taylor Swift Tribute"], 100_000),
            song(2, "Song", &["Taylor"], 100_000),
        ];
        assert_eq!(
            best_netease_song(&songs, "Song", "Taylor Swift", 100_000)
                .unwrap()
                .id,
            1
        );
        let songs = vec![song(1, "Song", &["Taylor Swift"], 100_000)];
        assert_eq!(
            best_netease_song(&songs, "Song", "Taylor", 100_000)
                .unwrap()
                .id,
            1
        );
        let songs = vec![song(1, "Song", &["Someone Else"], 100_000)];
        assert!(best_netease_song(&songs, "Song", "Taylor", 100_000).is_none());

        // Base title matching tolerates version markers; typos do not match.
        let songs = vec![
            song(1, "Song (Live)", &["Artist"], 100_000),
            song(2, "Song Remix", &["Artist"], 100_000),
        ];
        assert_eq!(
            best_netease_song(&songs, "Song", "Artist", 100_000)
                .unwrap()
                .id,
            1
        );
        let songs = vec![song(1, "Completely Different", &["Artist"], 100_000)];
        assert!(best_netease_song(&songs, "Song", "Artist", 100_000).is_none());
    }

    #[test]
    fn primary_artist_splits_common_collaboration_forms() {
        assert_eq!(primary_artist("A, B & C"), Some("A"));
        assert_eq!(primary_artist("A & B"), Some("A"));
        assert_eq!(primary_artist("A feat. B"), Some("A"));
        assert_eq!(primary_artist("A FEAT. B"), Some("A"));
        assert_eq!(primary_artist("A ft. B"), Some("A"));
        assert_eq!(primary_artist("A FT. B"), Some("A"));
        assert_eq!(primary_artist("A with B"), Some("A"));
        assert_eq!(primary_artist("A WITH B"), Some("A"));
        assert_eq!(primary_artist("  Björk feat. Guest  "), Some("Björk"));
        assert_eq!(primary_artist("Solo Artist"), None);
        assert_eq!(primary_artist("   "), None);
        assert_eq!(primary_artist("feat. Guest"), None);
        assert_eq!(primary_artist(", B"), None);
        assert_eq!(primary_artist("A, B feat. C"), Some("A"));
    }

    /// Deterministic pseudo-fuzz: arbitrary bracket/timestamp soup must never
    /// panic, must stay sorted, and CRLF input must match LF input.
    #[test]
    fn lrc_parser_invariants_on_deterministic_generated_input() {
        let tokens = [
            "[",
            "]",
            ":",
            ".",
            "-",
            "+",
            " ",
            "\t",
            "offset:",
            "offset:+100",
            "offset:-250",
            "offset:abc",
            "00:01",
            "00:01.5",
            "12:34.567",
            "99:99.999",
            "18446744073709551615:59.999",
            "ar:x",
            "ti:y",
            "00:00.00",
            "abc",
            "lyric",
            "曲",
            "\u{feff}",
        ];
        let mut seed: u32 = 0x9e37_79b9;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for _ in 0..300 {
            let line_count = (next() % 7) as usize;
            let mut raw = String::new();
            for li in 0..line_count {
                if li > 0 {
                    raw.push('\n');
                }
                let token_count = (next() % 6) as usize;
                for _ in 0..token_count {
                    raw.push_str(tokens[(next() as usize) % tokens.len()]);
                }
            }
            let parsed = parse_lrc(&raw);
            for pair in parsed.windows(2) {
                assert!(
                    pair[0].t_ms <= pair[1].t_ms,
                    "unsorted output for {raw:?}: {:?}",
                    parsed.iter().map(|l| l.t_ms).collect::<Vec<_>>()
                );
            }
            for line in &parsed {
                assert!(!line.text.contains('\n'));
                assert!(!line.text.contains('\r'));
            }
            let crlf = raw.replace('\n', "\r\n");
            let parsed_crlf = parse_lrc(&crlf);
            assert_eq!(
                parsed
                    .iter()
                    .map(|l| (l.t_ms, l.text.as_str()))
                    .collect::<Vec<_>>(),
                parsed_crlf
                    .iter()
                    .map(|l| (l.t_ms, l.text.as_str()))
                    .collect::<Vec<_>>(),
                "CRLF mismatch for {raw:?}"
            );
            let with_meta = format!("[ti:M]\n[ar:A]\n{raw}");
            assert_eq!(
                parsed
                    .iter()
                    .map(|l| (l.t_ms, l.text.as_str()))
                    .collect::<Vec<_>>(),
                parse_lrc(&with_meta)
                    .iter()
                    .map(|l| (l.t_ms, l.text.as_str()))
                    .collect::<Vec<_>>(),
                "metadata changed parse for {raw:?}"
            );
        }
    }
}
