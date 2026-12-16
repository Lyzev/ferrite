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
}
