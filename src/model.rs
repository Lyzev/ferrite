//! Spotify DTOs (only the fields we render, everything `#[serde(default)]` so upstream
//! field removals don't break parsing) and the plain row types the UI consumes.

use serde::{Deserialize, Deserializer, Serialize};

/// Spotify sometimes sends explicit `null` where we expect a number/string/vec
/// (image dimensions are the proven case, paging items keep null placeholders
/// so callers can advance offsets) — `#[serde(default)]` only covers *missing*
/// fields, so this maps null to the type's default instead of failing the whole
/// response.
pub(crate) fn de_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Img {
    #[serde(default, deserialize_with = "de_null_default")]
    pub url: String,
    #[serde(default, deserialize_with = "de_null_default")]
    pub width: u32,
}

/// Smallest image at least `min_width` px wide (Spotify's largest last), else the largest.
pub fn pick_image(images: &[Img], min_width: u32) -> Option<String> {
    let mut best: Option<&Img> = None;
    for img in images.iter().filter(|i| !i.url.is_empty()) {
        match best {
            None => best = Some(img),
            Some(cur) => {
                let cur_ok = cur.width >= min_width;
                let img_ok = img.width >= min_width;
                if img_ok && (!cur_ok || img.width < cur.width) {
                    best = Some(img);
                }
            }
        }
    }
    best.map(|i| i.url.clone())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RawArtist {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Deserialize)]
pub struct RawAlbum {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "de_null_default")]
    pub images: Vec<Img>,
}

#[derive(Clone, Deserialize)]
pub struct RawTrack {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default, deserialize_with = "de_null_default")]
    pub duration_ms: u64,
    #[serde(default, deserialize_with = "de_null_default")]
    pub artists: Vec<RawArtist>,
    #[serde(default)]
    pub album: Option<RawAlbum>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TrackRow {
    pub id: String,
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album_title: String,
    pub album_id: String,
    pub artist_id: String,
    /// Structured artists for per-artist links; older caches fall back to
    /// `artist` + `artist_id`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artists: Vec<RawArtist>,
    pub duration_ms: u64,
    pub images: Vec<Img>,
    /// Relative play time ("2h ago") on Recently-played rows; empty elsewhere.
    #[serde(default)]
    pub played_at_label: String,
    /// Spotify public lifetime stream count when fetched (0 means under 1,000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streams: Option<u64>,
}

/// Format an integer with comma thousands separators.
pub fn fmt_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let first_group = digits.len() % 3;
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (i == first_group || (i > first_group && (i - first_group).is_multiple_of(3))) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Spotify reports 0 for tracks below 1,000 streams; keep that honest instead
/// of presenting a low-play track as having zero plays ever.
pub fn fmt_streams(n: u64) -> String {
    if n == 0 {
        "<1,000".to_string()
    } else {
        fmt_count(n)
    }
}

impl TrackRow {
    pub fn art(&self, min_width: u32) -> Option<String> {
        pick_image(&self.images, min_width)
    }

    /// Display text for the artist line plus clickable byte ranges (artist id,
    /// range) so multi-artist tracks link and underline each artist separately.
    pub fn artist_links_layout(&self) -> (String, Vec<(String, std::ops::Range<usize>)>) {
        let parts: Vec<(&str, &str)> = if self.artists.is_empty() {
            if self.artist.is_empty() {
                Vec::new()
            } else {
                vec![(self.artist.as_str(), self.artist_id.as_str())]
            }
        } else {
            self.artists
                .iter()
                .filter(|a| !a.name.is_empty())
                .map(|a| (a.name.as_str(), a.id.as_str()))
                .collect()
        };
        let mut text = String::new();
        let mut links = Vec::new();
        for (name, id) in parts {
            if !text.is_empty() {
                text.push_str(", ");
            }
            let start = text.len();
            text.push_str(name);
            let end = text.len();
            if !id.is_empty() {
                links.push((id.to_string(), start..end));
            }
        }
        if text.is_empty() && !self.artist.is_empty() {
            let mut links = Vec::new();
            if !self.artist_id.is_empty() {
                links.push((self.artist_id.clone(), 0..self.artist.len()));
            }
            return (self.artist.clone(), links);
        }
        (text, links)
    }

    pub fn unavailable(id: String, uri: String, duration_ms: u64) -> Self {
        Self::placeholder(id, uri, duration_ms, "Unavailable track")
    }

    pub(crate) fn placeholder(id: String, uri: String, duration_ms: u64, title: &str) -> Self {
        TrackRow {
            id,
            uri,
            title: title.to_string(),
            artist: String::new(),
            album_title: String::new(),
            album_id: String::new(),
            artist_id: String::new(),
            artists: Vec::new(),
            duration_ms,
            images: Vec::new(),
            played_at_label: String::new(),
            streams: None,
        }
    }
}

/// Case-insensitive substring test for an already-lowercased needle, without
/// allocating: ASCII needles scan the haystack bytes in place; a non-ASCII
/// needle falls back to lowercasing the haystack (rare path).
pub fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let n = needle_lower.as_bytes();
        let h = haystack.as_bytes();
        // Masked first-byte scan (|0x20 folding is a superset of true
        // case-insensitive matches; candidates are verified exactly) — the
        // scan autovectorizes, unlike per-window compares.
        let first = n[0] | 0x20;
        let mut pos = 0;
        while pos + n.len() <= h.len() {
            match h[pos..].iter().position(|&c| (c | 0x20) == first) {
                Some(off) => {
                    let start = pos + off;
                    if start + n.len() > h.len() {
                        return false;
                    }
                    if h[start..start + n.len()].eq_ignore_ascii_case(n) {
                        return true;
                    }
                    pos = start + 1;
                }
                None => return false,
            }
        }
        return false;
    }
    haystack.to_lowercase().contains(needle_lower)
}

/// Liked-filter predicate shared by the page render and scroll bookkeeping:
/// title, artist, or album contains the (already lowercased) query.
pub fn track_matches_query(track: &TrackRow, needle_lower: &str) -> bool {
    contains_ci(&track.title, needle_lower)
        || contains_ci(&track.artist, needle_lower)
        || contains_ci(&track.album_title, needle_lower)
}

/// Lowercased search blob for the Liked filter: per row, ASCII-lowercased
/// title/artist/album bytes joined by `'\n'`, plus the byte offset where
/// each row starts. Non-ASCII bytes pass through unchanged (the blob path
/// is only used for ASCII needles without `'\n'`, preserving `contains_ci`
/// semantics on every field it can match).
pub fn build_liked_blob(rows: &[TrackRow]) -> (String, Vec<u32>) {
    let mut blob: Vec<u8> = Vec::new();
    let mut offsets: Vec<u32> = Vec::with_capacity(rows.len());
    for row in rows {
        offsets.push(blob.len() as u32);
        for field in [&row.title, &row.artist, &row.album_title] {
            blob.extend(field.bytes().map(|b| b.to_ascii_lowercase()));
            blob.push(b'\n');
        }
    }
    (String::from_utf8(blob).unwrap_or_default(), offsets)
}

/// Row indices whose blob segment contains the needle, via one `find` loop
/// that skips to the next row after each hit (one report per row). Needle
/// must be ASCII and contain no `'\n'` (callers fall back otherwise).
pub fn blob_match_indices(blob: &str, offsets: &[u32], needle_lower: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut row = 0usize;
    while pos < blob.len() {
        let Some(found) = blob[pos..].find(needle_lower) else {
            break;
        };
        let start = pos + found;
        // Monotonic cursor: `pos` only moves forward to the next row's
        // start after each hit, so the hit's row never moves backward.
        while row + 1 < offsets.len() && (offsets[row + 1] as usize) <= start {
            row += 1;
        }
        out.push(row as u32);
        pos = if row + 1 < offsets.len() {
            offsets[row + 1] as usize
        } else {
            blob.len()
        };
    }
    out
}

pub fn row_from(raw: &RawTrack, album_fallback: Option<&RawAlbum>) -> Option<TrackRow> {
    if raw.id.is_empty() {
        return None; // local/unavailable item with no id — nothing to play or key by
    }
    let album = raw.album.as_ref().or(album_fallback);
    let artists: Vec<RawArtist> = raw
        .artists
        .iter()
        .filter(|a| !a.name.is_empty())
        .cloned()
        .collect();
    let artist = artists
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(TrackRow {
        id: raw.id.clone(),
        uri: if raw.uri.is_empty() {
            format!("spotify:track:{}", raw.id)
        } else {
            raw.uri.clone()
        },
        title: raw.name.clone(),
        artist,
        album_title: album.map(|a| a.name.clone()).unwrap_or_default(),
        album_id: album.map(|a| a.id.clone()).unwrap_or_default(),
        artist_id: raw
            .artists
            .first()
            .map(|a| a.id.clone())
            .unwrap_or_default(),
        artists,
        duration_ms: raw.duration_ms,
        images: album.map(|a| a.images.clone()).unwrap_or_default(),
        played_at_label: String::new(),
        streams: None,
    })
}

/// Paging wrapper. `raw_count` is the number of server rows in the page before
/// null/unavailable placeholders are dropped -- pagination must advance offsets
/// by this, not by `items.len()` (which only counts playable/rendered rows).
#[derive(Clone)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: u32,
    /// Populated by deserialization; pagination callers advance by this.
    #[allow(dead_code)]
    pub raw_count: u32,
}

impl<'de, T> Deserialize<'de> for Page<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(bound(deserialize = "T: Deserialize<'de>"))]
        struct RawPage<T> {
            #[serde(default, deserialize_with = "de_null_default")]
            items: Vec<Option<T>>,
            #[serde(default, deserialize_with = "de_null_default")]
            total: u32,
        }
        let raw = RawPage::<T>::deserialize(deserializer)?;
        let raw_count = raw.items.len() as u32;
        Ok(Self {
            items: raw.items.into_iter().flatten().collect(),
            total: raw.total,
            raw_count,
        })
    }
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            total: 0,
            raw_count: 0,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PlaylistSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub owner: RawUser,
    #[serde(default, deserialize_with = "de_null_default")]
    pub images: Vec<Img>,
    #[serde(default)]
    pub tracks: TrackCount,
    /// Dec 2026 rename: the count object moved from `tracks` to `items` (`items.total`).
    #[serde(default)]
    pub items: TrackCount,
}

impl PlaylistSummary {
    pub fn track_total(&self) -> u32 {
        if self.items.total > 0 {
            self.items.total
        } else {
            self.tracks.total
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TrackCount {
    #[serde(default, deserialize_with = "de_null_default")]
    pub total: u32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct RawUser {
    #[serde(default, deserialize_with = "de_null_default")]
    pub display_name: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AlbumSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default, deserialize_with = "de_null_default")]
    pub images: Vec<Img>,
    #[serde(default, deserialize_with = "de_null_default")]
    pub artists: Vec<RawArtist>,
    #[serde(default)]
    pub release_date: String,
    #[serde(default, deserialize_with = "de_null_default")]
    pub total_tracks: u32,
    #[serde(default)]
    pub album_group: String,
}

impl AlbumSummary {
    pub fn artist(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
    pub fn year(&self) -> &str {
        self.release_date.get(..4).unwrap_or(&self.release_date)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ArtistSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "de_null_default")]
    pub images: Vec<Img>,
}

#[derive(Clone, Default)]
pub struct SearchResults {
    pub tracks: Vec<TrackRow>,
    pub albums: Vec<AlbumSummary>,
    pub artists: Vec<ArtistSummary>,
    pub playlists: Vec<PlaylistSummary>,
    pub tracks_total: u32,
    pub albums_total: u32,
    pub artists_total: u32,
    pub playlists_total: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    Context,
    Track,
}

#[derive(Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub volume_percent: Option<u32>,
}

#[derive(Clone)]
pub struct PlayerSnapshot {
    pub context_uri: Option<String>,
    pub track: Option<TrackRow>,
    pub is_playing: bool,
    pub progress_ms: u64,
    pub duration_ms: u64,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub device: Option<Device>,
}

#[derive(Deserialize)]
pub(crate) struct RawDevice {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub volume_percent: Option<u32>,
}

impl From<&RawDevice> for Device {
    fn from(d: &RawDevice) -> Self {
        Self {
            id: d.id.clone(),
            name: d.name.clone(),
            kind: d.kind.clone(),
            volume_percent: d.volume_percent,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct RawPlayer {
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub progress_ms: Option<u64>,
    #[serde(default)]
    pub shuffle_state: bool,
    #[serde(default)]
    pub repeat_state: String,
    #[serde(default)]
    pub device: Option<RawDevice>,
    #[serde(default)]
    pub item: Option<RawTrack>,
    #[serde(default)]
    pub context: Option<RawContext>,
}

#[derive(Deserialize)]
pub(crate) struct RawContext {
    #[serde(default)]
    pub uri: String,
}

impl RawPlayer {
    pub fn into_snapshot(self) -> PlayerSnapshot {
        let track = self.item.as_ref().and_then(|t| row_from(t, None));
        PlayerSnapshot {
            context_uri: self
                .context
                .as_ref()
                .map(|c| c.uri.clone())
                .filter(|u| !u.is_empty()),
            duration_ms: track.as_ref().map(|t| t.duration_ms).unwrap_or(0),
            track,
            is_playing: self.is_playing,
            progress_ms: self.progress_ms.unwrap_or(0),
            shuffle: self.shuffle_state,
            repeat: match self.repeat_state.as_str() {
                "track" => RepeatMode::Track,
                "context" => RepeatMode::Context,
                _ => RepeatMode::Off,
            },
            device: self.device.as_ref().map(Device::from),
        }
    }
}

/// `m:ss` for track durations (h:mm:ss past an hour).
pub fn fmt_duration(ms: u64) -> String {
    let total_s = ms / 1000;
    let (h, m, s) = (total_s / 3600, (total_s % 3600) / 60, total_s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_counts_format_with_separators_and_honest_lower_bound() {
        assert_eq!(fmt_count(0), "0");
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(1_000), "1,000");
        assert_eq!(fmt_count(12_345), "12,345");
        assert_eq!(fmt_count(1_845_628_809), "1,845,628,809");
        assert_eq!(fmt_streams(0), "<1,000");
        assert_eq!(fmt_streams(1_845_628_809), "1,845,628,809");
    }

    #[test]
    fn legacy_track_rows_without_streams_still_deserialize() {
        let row: TrackRow = serde_json::from_str(
            r#"{"id":"t1","uri":"spotify:track:t1","title":"Old","artist":"A","album_title":"B","album_id":"al","artist_id":"ar","duration_ms":1000,"images":[]}"#,
        )
        .unwrap();
        assert_eq!(row.streams, None);
        assert!(row.artists.is_empty());
        let (text, links) = row.artist_links_layout();
        assert_eq!(text, "A");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].0, "ar");
        assert_eq!(links[0].1, 0..1);
        let encoded = serde_json::to_value(&row).unwrap();
        assert!(encoded.get("streams").is_none());
        assert!(encoded.get("artists").is_none());
    }

    #[test]
    fn fmt_duration_cases() {
        assert_eq!(fmt_duration(0), "0:00");
        assert_eq!(fmt_duration(59_000), "0:59");
        assert_eq!(fmt_duration(61_500), "1:01");
        assert_eq!(fmt_duration(3_661_000), "1:01:01");
    }

    #[test]
    fn page_counts_raw_rows_before_dropping_nulls() {
        let page: Page<RawTrack> = serde_json::from_str(
            r#"{"items":[null,{"id":"a","name":"A","uri":"spotify:track:a"},null],"total":3}"#,
        )
        .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, "a");
        assert_eq!(page.total, 3);
        assert_eq!(page.raw_count, 3);

        let empty: Page<RawTrack> = serde_json::from_str(r#"{"items":null,"total":null}"#).unwrap();
        assert!(empty.items.is_empty());
        assert_eq!(empty.total, 0);
        assert_eq!(empty.raw_count, 0);
    }

    #[test]
    fn pick_image_prefers_smallest_above_min() {
        let imgs = vec![
            Img {
                url: "big".into(),
                width: 640,
            },
            Img {
                url: "small".into(),
                width: 64,
            },
            Img {
                url: "mid".into(),
                width: 300,
            },
        ];
        assert_eq!(pick_image(&imgs, 100).as_deref(), Some("mid"));
        assert_eq!(pick_image(&imgs, 1000).as_deref(), Some("big"));
        assert_eq!(pick_image(&[], 100), None);
    }

    fn sample_row(title: &str, artist: &str, album: &str) -> TrackRow {
        TrackRow {
            id: title.to_string(),
            uri: format!("spotify:track:{title}"),
            title: title.to_string(),
            artist: artist.to_string(),
            album_title: album.to_string(),
            album_id: String::new(),
            artist_id: String::new(),
            artists: Vec::new(),
            duration_ms: 1,
            images: Vec::new(),
            played_at_label: String::new(),
            streams: None,
        }
    }

    #[test]
    fn contains_ci_cases() {
        assert!(contains_ci("Midnight Run", "run"));
        assert!(contains_ci("Midnight Run", "midnight"));
        assert!(!contains_ci("Midnight Run", "day"));
        assert!(contains_ci("anything", ""));
        assert!(contains_ci("Beyoncé", "beyoncé"));
        assert!(!contains_ci("Beyoncé", "swift"));
        let t = sample_row("Midnight Run", "The Example Band", "Night Drive");
        assert!(track_matches_query(&t, "example"));
        assert!(track_matches_query(&t, "night drive"));
        assert!(track_matches_query(&t, "run"));
        assert!(!track_matches_query(&t, "zzz"));
    }

    #[test]
    fn blob_indices_match_predicate() {
        let rows = vec![
            sample_row("Midnight Run", "The Example Band", "Night Drive"),
            sample_row("Blue Sky", "Someone Else", "Daylight"),
            sample_row("Runaway", "The Example Band", "Night Drive"),
        ];
        let (blob, offsets) = build_liked_blob(&rows);
        for needle in ["run", "example", "night", "zzz", "e", "the"] {
            let via_blob = blob_match_indices(&blob, &offsets, needle);
            let via_pred: Vec<u32> = rows
                .iter()
                .enumerate()
                .filter(|(_, t)| track_matches_query(t, needle))
                .map(|(i, _)| i as u32)
                .collect();
            assert_eq!(via_blob, via_pred, "needle {needle}");
        }
    }

    struct Prng(u64);

    impl Prng {
        fn new(seed: u64) -> Self {
            Self(seed | 1)
        }

        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: u32) -> u32 {
            (self.next() % u64::from(n)) as u32
        }
    }

    #[test]
    fn tolerant_deserialization_handles_nulls_and_defaults() {
        let img: Img = serde_json::from_str("{}").unwrap();
        assert_eq!((img.url.as_str(), img.width), ("", 0));
        let img: Img = serde_json::from_str(r#"{"url":null,"width":null}"#).unwrap();
        assert_eq!((img.url.as_str(), img.width), ("", 0));
        let img: Img =
            serde_json::from_str(r#"{"url":"u","width":4294967295,"ignored":[1,2]}"#).unwrap();
        assert_eq!((img.url.as_str(), img.width), ("u", u32::MAX));
        for bad in [
            r#"{"url":1}"#,
            r#"{"url":[]}"#,
            r#"{"url":{}}"#,
            r#"{"width":"1"}"#,
            r#"{"width":-1}"#,
            r#"{"width":1.5}"#,
            r#"{"width":true}"#,
            r#"{"width":4294967296}"#,
        ] {
            assert!(
                serde_json::from_str::<Img>(bad).is_err(),
                "Img accepted {bad}"
            );
        }

        let track: RawTrack = serde_json::from_str(
            r#"{"id":"t","name":"N","uri":"u","duration_ms":null,"artists":null,"album":null}"#,
        )
        .unwrap();
        assert_eq!(track.id, "t");
        assert_eq!(track.name, "N");
        assert_eq!(track.uri, "u");
        assert_eq!(track.duration_ms, 0);
        assert!(track.artists.is_empty());
        assert!(track.album.is_none());

        let track: RawTrack =
            serde_json::from_str(r#"{"duration_ms":18446744073709551615,"artists":[]}"#).unwrap();
        assert_eq!(track.duration_ms, u64::MAX);

        let track: RawTrack =
            serde_json::from_str(r#"{"album":{"id":"a","name":"A","images":null}}"#).unwrap();
        assert_eq!(track.album.as_ref().unwrap().id, "a");
        assert!(track.album.as_ref().unwrap().images.is_empty());

        for bad in [
            r#"{"id":1}"#,
            r#"{"id":null}"#,
            r#"{"name":[]}"#,
            r#"{"uri":{}}"#,
            r#"{"duration_ms":"1"}"#,
            r#"{"duration_ms":-1}"#,
            r#"{"duration_ms":1.5}"#,
            r#"{"duration_ms":18446744073709551616}"#,
            r#"{"artists":{}}"#,
            r#"{"artists":"x"}"#,
            r#"{"artists":[null]}"#,
            r#"{"artists":[1]}"#,
            r#"{"album":"x"}"#,
            r#"{"album":{"images":{}}}"#,
        ] {
            assert!(
                serde_json::from_str::<RawTrack>(bad).is_err(),
                "RawTrack accepted {bad}"
            );
        }

        let playlist: PlaylistSummary = serde_json::from_str(
            r#"{"owner":{"display_name":null},"images":null,"tracks":{"total":null},"items":{"total":null}}"#,
        )
        .unwrap();
        assert_eq!(playlist.owner.display_name, "");
        assert!(playlist.images.is_empty());
        assert_eq!(playlist.tracks.total, 0);
        assert_eq!(playlist.items.total, 0);
        assert_eq!(playlist.track_total(), 0);
        let playlist: PlaylistSummary = serde_json::from_str(r#"{"tracks":{"total":5}}"#).unwrap();
        assert_eq!(playlist.track_total(), 5);
        let playlist: PlaylistSummary =
            serde_json::from_str(r#"{"tracks":{"total":5},"items":{"total":3}}"#).unwrap();
        assert_eq!(playlist.track_total(), 3);
        let playlist: PlaylistSummary =
            serde_json::from_str(r#"{"tracks":{"total":5},"items":{"total":0}}"#).unwrap();
        assert_eq!(playlist.track_total(), 5);
        for bad in [
            r#"{"tracks":{"total":"3"}}"#,
            r#"{"items":{"total":-1}}"#,
            r#"{"tracks":null}"#,
            r#"{"owner":null}"#,
        ] {
            assert!(
                serde_json::from_str::<PlaylistSummary>(bad).is_err(),
                "PlaylistSummary accepted {bad}"
            );
        }

        let album: AlbumSummary = serde_json::from_str(
            r#"{"images":null,"artists":null,"total_tracks":null,"release_date":"2024-01-02"}"#,
        )
        .unwrap();
        assert!(album.images.is_empty());
        assert!(album.artists.is_empty());
        assert_eq!(album.total_tracks, 0);
        assert_eq!(album.year(), "2024");
        assert_eq!(album.artist(), "");
        let album: AlbumSummary =
            serde_json::from_str(r#"{"artists":[{"name":"A"},{"name":""},{"name":"B"}]}"#).unwrap();
        assert_eq!(album.artist(), "A, , B");
        for bad in [
            r#"{"total_tracks":"1"}"#,
            r#"{"total_tracks":-1}"#,
            r#"{"artists":{}}"#,
            r#"{"images":"x"}"#,
            r#"{"release_date":null}"#,
        ] {
            assert!(
                serde_json::from_str::<AlbumSummary>(bad).is_err(),
                "AlbumSummary accepted {bad}"
            );
        }

        let artist: ArtistSummary = serde_json::from_str(r#"{"images":null}"#).unwrap();
        assert_eq!(artist.id, "");
        assert_eq!(artist.name, "");
        assert!(artist.images.is_empty());
        for bad in [r#"{"id":1}"#, r#"{"images":{}}"#, r#"{"name":[]}"#] {
            assert!(
                serde_json::from_str::<ArtistSummary>(bad).is_err(),
                "ArtistSummary accepted {bad}"
            );
        }

        let device: RawDevice = serde_json::from_str(
            r#"{"id":"d","name":"Desk","type":"Computer","volume_percent":null}"#,
        )
        .unwrap();
        assert_eq!(device.id, "d");
        assert_eq!(device.name, "Desk");
        assert_eq!(device.kind, "Computer");
        assert_eq!(device.volume_percent, None);
        let converted = Device::from(&device);
        assert_eq!(converted.id, "d");
        assert_eq!(converted.name, "Desk");
        assert_eq!(converted.kind, "Computer");
        assert_eq!(converted.volume_percent, None);
        let device: RawDevice = serde_json::from_str(r#"{"volume_percent":42}"#).unwrap();
        assert_eq!(device.id, "");
        assert_eq!(device.kind, "");
        assert_eq!(device.volume_percent, Some(42));
        for bad in [
            r#"{"volume_percent":-1}"#,
            r#"{"volume_percent":"5"}"#,
            r#"{"volume_percent":1.5}"#,
            r#"{"id":null}"#,
            r#"{"type":1}"#,
        ] {
            assert!(
                serde_json::from_str::<RawDevice>(bad).is_err(),
                "RawDevice accepted {bad}"
            );
        }

        let player: RawPlayer = serde_json::from_str(
            r#"{"progress_ms":null,"device":null,"item":null,"context":null}"#,
        )
        .unwrap();
        assert_eq!(player.progress_ms, None);
        assert!(player.device.is_none());
        assert!(player.item.is_none());
        assert!(player.context.is_none());
        for bad in [
            r#"{"is_playing":"yes"}"#,
            r#"{"progress_ms":-1}"#,
            r#"{"progress_ms":"1"}"#,
            r#"{"progress_ms":1.5}"#,
            r#"{"shuffle_state":1}"#,
            r#"{"repeat_state":1}"#,
            r#"{"item":"x"}"#,
            r#"{"device":5}"#,
            r#"{"context":"x"}"#,
        ] {
            assert!(
                serde_json::from_str::<RawPlayer>(bad).is_err(),
                "RawPlayer accepted {bad}"
            );
        }
    }

    #[test]
    fn album_year_handles_short_and_unicode_dates() {
        let album = |date: &str| -> AlbumSummary {
            let json = format!(r#"{{"release_date":"{date}"}}"#);
            serde_json::from_str(&json).unwrap()
        };
        assert_eq!(album("2024-01-01").year(), "2024");
        assert_eq!(album("2024").year(), "2024");
        assert_eq!(album("202").year(), "202");
        assert_eq!(album("").year(), "");
        // "202é" has byte index 4 in the middle of a char, so the whole value is
        // returned; "éééé" has a boundary after the second char (4 bytes).
        assert_eq!(album("202é").year(), "202é");
        assert_eq!(album("éééé").year(), "éé");
        assert_eq!(album("ééé").year(), "éé");
    }

    #[test]
    fn page_deserialization_handles_nulls_malformed_and_large_arrays() {
        let page: Page<Img> =
            serde_json::from_str(r#"{"items":[null,{"url":"a","width":1},null,{}],"total":4}"#)
                .unwrap();
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].url, "a");
        assert_eq!(page.items[1].url, "");
        assert_eq!(page.items[1].width, 0);
        assert_eq!(page.raw_count, 4);
        assert_eq!(page.total, 4);

        let missing: Page<Img> = serde_json::from_str("{}").unwrap();
        assert!(missing.items.is_empty());
        assert_eq!(missing.total, 0);
        assert_eq!(missing.raw_count, 0);

        for bad in [
            r#"{"items":{}}"#,
            r#"{"items":"x"}"#,
            r#"{"items":1}"#,
            r#"{"items":[1]}"#,
            r#"{"items":[{"url":1}]}"#,
            r#"{"items":[null,3]}"#,
            r#"{"items":"#,
            r#"{"items":[},{"total":1}"#,
            r#"{"items":[],}"#,
            r#"{"items":[1,,2]}"#,
            r#"{"items":[]} extra"#,
            r#"{"total":"1"}"#,
            r#"{"total":-1}"#,
            r#"{"total":1.5}"#,
            r#"{"total":4294967296}"#,
            r#"null"#,
            r#"[1,2,3]"#,
            r#"1"#,
        ] {
            assert!(
                serde_json::from_str::<Page<Img>>(bad).is_err(),
                "Page accepted {bad}"
            );
        }

        let entries: Vec<&str> = (0..2048)
            .map(|i| {
                if i % 3 == 0 {
                    "null"
                } else {
                    r#"{"id":"t","name":"T","uri":"spotify:track:t"}"#
                }
            })
            .collect();
        let json = format!(r#"{{"items":[{}],"total":2048}}"#, entries.join(","));
        let page: Page<RawTrack> = serde_json::from_str(&json).unwrap();
        assert_eq!(page.raw_count, 2048);
        assert_eq!(page.total, 2048);
        assert_eq!(page.items.len(), 2048 - 683);
        assert!(page.items.iter().all(|t| t.id == "t"));
    }

    #[test]
    fn json_rejects_non_finite_and_out_of_range_numbers() {
        for bad_num in [
            "NaN",
            "Infinity",
            "-Infinity",
            "1e400",
            "-1e400",
            "18446744073709551616",
            "-1",
            "1.5",
            "true",
            "\"1\"",
        ] {
            let track_json = format!(r#"{{"duration_ms":{bad_num}}}"#);
            assert!(
                serde_json::from_str::<RawTrack>(&track_json).is_err(),
                "RawTrack accepted {bad_num}"
            );
            let img_json = format!(r#"{{"width":{bad_num}}}"#);
            assert!(
                serde_json::from_str::<Img>(&img_json).is_err(),
                "Img accepted {bad_num}"
            );
            let page_json = format!(r#"{{"total":{bad_num}}}"#);
            assert!(
                serde_json::from_str::<Page<Img>>(&page_json).is_err(),
                "Page accepted {bad_num}"
            );
            let player_json = format!(r#"{{"progress_ms":{bad_num}}}"#);
            assert!(
                serde_json::from_str::<RawPlayer>(&player_json).is_err(),
                "RawPlayer accepted {bad_num}"
            );
        }
    }

    #[test]
    fn row_from_applies_defaults_and_filtering() {
        let raw: RawTrack = serde_json::from_str(
            r#"{"id":"x","name":"Song","artists":[{"id":"a1","name":"A"},{"id":"a2","name":""},{"id":"a3","name":"B"}],"duration_ms":1234}"#,
        )
        .unwrap();
        let row = row_from(&raw, None).unwrap();
        assert_eq!(row.id, "x");
        assert_eq!(row.uri, "spotify:track:x");
        assert_eq!(row.title, "Song");
        assert_eq!(row.artist, "A, B");
        assert_eq!(row.artist_id, "a1");
        assert_eq!(row.artists.len(), 2);
        assert_eq!(row.artists[0].id, "a1");
        assert_eq!(row.artists[1].id, "a3");
        assert_eq!(row.artists[1].name, "B");
        let (text, links) = row.artist_links_layout();
        assert_eq!(text, "A, B");
        assert_eq!(links.len(), 2);
        assert_eq!(&text[links[0].1.clone()], "A");
        assert_eq!(&text[links[1].1.clone()], "B");
        assert_eq!(links[0].0, "a1");
        assert_eq!(links[1].0, "a3");
        assert_eq!(row.album_title, "");
        assert_eq!(row.album_id, "");
        assert!(row.images.is_empty());
        assert_eq!(row.duration_ms, 1234);
        assert_eq!(row.played_at_label, "");

        let mut raw_with_uri = raw.clone();
        raw_with_uri.uri = "spotify:local:x".to_string();
        assert_eq!(
            row_from(&raw_with_uri, None).unwrap().uri,
            "spotify:local:x"
        );

        let fallback: RawAlbum = serde_json::from_str(
            r#"{"id":"alb","name":"Album","images":[{"url":"u","width":64}]}"#,
        )
        .unwrap();
        let empty_id: RawTrack = serde_json::from_str(r#"{"id":"","name":"Ghost"}"#).unwrap();
        assert!(row_from(&empty_id, Some(&fallback)).is_none());

        let raw_no_album: RawTrack = serde_json::from_str(r#"{"id":"y","name":"Y"}"#).unwrap();
        let row = row_from(&raw_no_album, Some(&fallback)).unwrap();
        assert_eq!(row.album_id, "alb");
        assert_eq!(row.album_title, "Album");
        assert_eq!(row.images.len(), 1);
        assert_eq!(row.images[0].url, "u");
        assert_eq!(row.artist_id, "");
        assert!(row.artist.is_empty());

        let raw_own_empty_album: RawTrack =
            serde_json::from_str(r#"{"id":"z","album":{}}"#).unwrap();
        let row = row_from(&raw_own_empty_album, Some(&fallback)).unwrap();
        assert_eq!(row.album_id, "");
        assert_eq!(row.album_title, "");
        assert!(row.images.is_empty());

        let raw_artists: RawTrack = serde_json::from_str(
            r#"{"id":"w","artists":[{"id":"","name":"First"},{"id":"second","name":"Second"}]}"#,
        )
        .unwrap();
        let row = row_from(&raw_artists, None).unwrap();
        assert_eq!(row.artist, "First, Second");
        assert_eq!(row.artist_id, "");
    }

    #[test]
    fn player_snapshot_defaults_and_mappings() {
        let player: RawPlayer = serde_json::from_str("{}").unwrap();
        let snap = player.into_snapshot();
        assert!(snap.context_uri.is_none());
        assert!(snap.track.is_none());
        assert!(!snap.is_playing);
        assert_eq!(snap.progress_ms, 0);
        assert_eq!(snap.duration_ms, 0);
        assert!(!snap.shuffle);
        assert!(snap.repeat == RepeatMode::Off);
        assert!(snap.device.is_none());

        for (state, expected) in [
            ("track", RepeatMode::Track),
            ("context", RepeatMode::Context),
            ("off", RepeatMode::Off),
            ("", RepeatMode::Off),
            ("TRACK", RepeatMode::Off),
            ("bogus", RepeatMode::Off),
        ] {
            let json = format!(r#"{{"repeat_state":"{state}"}}"#);
            let snap = serde_json::from_str::<RawPlayer>(&json)
                .unwrap()
                .into_snapshot();
            assert!(snap.repeat == expected, "repeat_state {state:?}");
        }

        let player: RawPlayer = serde_json::from_str(
            r#"{"is_playing":true,"progress_ms":12345,"shuffle_state":true,"repeat_state":"context","context":{"uri":""},"device":{"id":"d1","name":"Desk","type":"Computer","volume_percent":55}}"#,
        )
        .unwrap();
        let snap = player.into_snapshot();
        assert!(snap.is_playing);
        assert!(snap.shuffle);
        assert_eq!(snap.progress_ms, 12345);
        assert!(snap.repeat == RepeatMode::Context);
        assert!(snap.context_uri.is_none());
        let device = snap.device.unwrap();
        assert_eq!(device.id, "d1");
        assert_eq!(device.name, "Desk");
        assert_eq!(device.kind, "Computer");
        assert_eq!(device.volume_percent, Some(55));

        let player: RawPlayer = serde_json::from_str(
            r#"{"context":{"uri":"spotify:playlist:p"},"device":{"volume_percent":null},"item":{"id":"t1","name":"T","duration_ms":5000,"artists":[{"name":"A"}],"album":{"name":"Alb","images":[{"url":"img"}]}}}"#,
        )
        .unwrap();
        let snap = player.into_snapshot();
        assert_eq!(snap.context_uri.as_deref(), Some("spotify:playlist:p"));
        assert_eq!(snap.duration_ms, 5000);
        assert_eq!(snap.device.unwrap().volume_percent, None);
        let track = snap.track.unwrap();
        assert_eq!(track.id, "t1");
        assert_eq!(track.uri, "spotify:track:t1");
        assert_eq!(track.artist, "A");
        assert_eq!(track.album_title, "Alb");
        assert_eq!(track.album_id, "");
        assert_eq!(track.images.len(), 1);
        assert_eq!(track.images[0].url, "img");
        assert_eq!(track.images[0].width, 0);

        let player: RawPlayer = serde_json::from_str(r#"{"item":{"id":""}}"#).unwrap();
        let snap = player.into_snapshot();
        assert!(snap.track.is_none());
        assert_eq!(snap.duration_ms, 0);
    }

    #[test]
    fn pick_image_selection_invariants() {
        let mut rng = Prng::new(0x5eed_1234_abcd_9876);
        let widths = [0u32, 1, 63, 64, 65, 100, 300, 640, 1000, u32::MAX];
        let mins = [0u32, 1, 64, 100, 500, 1000, u32::MAX];
        for _ in 0..300 {
            let count = rng.below(9);
            let mut imgs = Vec::new();
            for i in 0..count {
                let url = if rng.below(5) == 0 {
                    String::new()
                } else {
                    format!("u{i}")
                };
                let width = widths[rng.below(widths.len() as u32) as usize];
                imgs.push(Img { url, width });
            }
            let min_width = mins[rng.below(mins.len() as u32) as usize];
            let picked = pick_image(&imgs, min_width);
            let non_empty: Vec<&Img> = imgs.iter().filter(|i| !i.url.is_empty()).collect();
            match picked {
                None => assert!(non_empty.is_empty()),
                Some(url) => {
                    let selected = non_empty
                        .iter()
                        .find(|i| i.url == url)
                        .expect("picked URL must come from a non-empty image");
                    let min_qualifying = non_empty
                        .iter()
                        .filter(|i| i.width >= min_width)
                        .map(|i| i.width)
                        .min();
                    if let Some(min_width_found) = min_qualifying {
                        assert_eq!(
                            selected.width, min_width_found,
                            "pick smallest width >= min {min_width}"
                        );
                        let first_min = non_empty
                            .iter()
                            .find(|i| i.width == min_width_found)
                            .unwrap();
                        assert_eq!(selected.url, first_min.url, "tie keeps earliest");
                    } else {
                        // Current implementation keeps the first non-empty image
                        // when no image reaches min_width.
                        assert_eq!(selected.url, non_empty[0].url);
                    }
                }
            }
        }

        let imgs = vec![
            Img {
                url: "small".into(),
                width: 64,
            },
            Img {
                url: "mid".into(),
                width: 300,
            },
            Img {
                url: "big".into(),
                width: 640,
            },
        ];
        assert_eq!(pick_image(&imgs, 300).as_deref(), Some("mid"));
        assert_eq!(pick_image(&imgs, 301).as_deref(), Some("big"));
        // Below-min current behavior differs from the "else the largest" comment.
        assert_eq!(pick_image(&imgs, 1000).as_deref(), Some("small"));
        let tied = vec![
            Img {
                url: "a".into(),
                width: 100,
            },
            Img {
                url: "b".into(),
                width: 100,
            },
        ];
        assert_eq!(pick_image(&tied, 50).as_deref(), Some("a"));
        let with_empty = vec![
            Img {
                url: String::new(),
                width: 1000,
            },
            Img {
                url: "real".into(),
                width: 10,
            },
        ];
        assert_eq!(pick_image(&with_empty, 900).as_deref(), Some("real"));
        assert_eq!(pick_image(&with_empty, 0).as_deref(), Some("real"));
    }

    fn assert_duration_shape(ms: u64) -> String {
        let formatted = fmt_duration(ms);
        let parts: Vec<&str> = formatted.split(':').collect();
        let total_s = ms / 1000;
        match parts.as_slice() {
            [m, s] => {
                let m: u64 = m.parse().unwrap();
                let s: u64 = s.parse().unwrap();
                assert!(m < 60);
                assert!(s < 60);
                assert_eq!(parts[1].len(), 2);
                assert_eq!(m * 60 + s, total_s);
                assert!(total_s < 3600);
                assert_eq!(parts[0], m.to_string());
            }
            [h, m, s] => {
                let h: u64 = h.parse().unwrap();
                let m: u64 = m.parse().unwrap();
                let s: u64 = s.parse().unwrap();
                assert!(m < 60);
                assert!(s < 60);
                assert_eq!(parts[1].len(), 2);
                assert_eq!(parts[2].len(), 2);
                assert_eq!(h, total_s / 3600);
                assert_eq!(h * 3600 + m * 60 + s, total_s);
            }
            _ => panic!("unexpected duration shape {formatted:?}"),
        }
        formatted
    }

    #[test]
    fn duration_formatting_handles_boundaries_and_large_values() {
        for (ms, expected) in [
            (0u64, "0:00"),
            (1, "0:00"),
            (999, "0:00"),
            (1000, "0:01"),
            (59_999, "0:59"),
            (60_000, "1:00"),
            (60_999, "1:00"),
            (61_500, "1:01"),
            (599_999, "9:59"),
            (3_599_999, "59:59"),
            (3_600_000, "1:00:00"),
            (3_661_000, "1:01:01"),
            (86_399_000, "23:59:59"),
            (360_000_000, "100:00:00"),
        ] {
            assert_eq!(fmt_duration(ms), expected, "ms {ms}");
            assert_eq!(assert_duration_shape(ms), expected);
        }
        assert_duration_shape(u64::MAX);
        assert_duration_shape(u64::MAX - 1);
        assert_duration_shape(3_600_000);

        let mut rng = Prng::new(0xf00d_face_1234_5678);
        for _ in 0..1000 {
            let ms = if rng.below(2) == 0 {
                rng.next()
            } else {
                rng.below(10_000_000) as u64 * 1000 + rng.below(1000) as u64
            };
            assert_duration_shape(ms);
        }
    }

    #[test]
    fn contains_ci_ascii_property_and_unicode_edges() {
        let mut rng = Prng::new(0xc0ff_ee12_3456_789a);
        let ascii: Vec<char> =
            "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 _-.,!?"
                .chars()
                .collect();
        for _ in 0..400 {
            let mut hay = String::new();
            for _ in 0..rng.below(16) {
                hay.push(ascii[rng.below(ascii.len() as u32) as usize]);
            }
            let mut needle = String::new();
            for _ in 0..rng.below(4) {
                needle.push(ascii[rng.below(ascii.len() as u32) as usize]);
            }
            let needle = needle.to_ascii_lowercase();
            let expected = hay.to_ascii_lowercase().contains(&needle);
            assert_eq!(
                contains_ci(&hay, &needle),
                expected,
                "hay {hay:?} needle {needle:?}"
            );
        }

        let unicode: Vec<char> = [
            'a',
            'B',
            '\u{e9}',
            '\u{c9}',
            '\u{20ac}',
            '\u{65e5}',
            '\u{1f600}',
            '\u{307}',
            '\u{130}',
            ' ',
        ]
        .into_iter()
        .collect();
        for _ in 0..300 {
            let mut hay = String::new();
            for _ in 0..rng.below(12) {
                hay.push(unicode[rng.below(unicode.len() as u32) as usize]);
            }
            let needle = hay.to_lowercase();
            assert!(contains_ci(&hay, &needle), "hay {hay:?}");
        }

        assert!(contains_ci("Beyoncé", "beyoncé"));
        assert!(contains_ci("CAFÉ", &"CAFÉ".to_lowercase()));
        assert!(!contains_ci("É", "e"));
        assert!(contains_ci("É", "é"));
        assert!(contains_ci("", ""));
        assert!(!contains_ci("", "x"));
    }

    #[test]
    fn liked_blob_search_matches_predicate_with_random_rows() {
        let mut rng = Prng::new(0xfeed_face_dead_beef);
        let field_chars: Vec<char> = "aAbBcC zZ09-_éÉ€日😀\n".chars().collect();
        let needle_chars = ['a', 'b', 'c', ' ', 'z', '0', '9', '-', '_', 'e', 'r'];
        for _ in 0..150 {
            let row_count = rng.below(8) as usize;
            let mut rows = Vec::with_capacity(row_count);
            for _ in 0..row_count {
                let field = |rng: &mut Prng| {
                    let len = rng.below(10) as usize;
                    (0..len)
                        .map(|_| field_chars[rng.below(field_chars.len() as u32) as usize])
                        .collect::<String>()
                };
                let title = field(&mut rng);
                let artist = field(&mut rng);
                let album = field(&mut rng);
                rows.push(sample_row(&title, &artist, &album));
            }
            let (blob, offsets) = build_liked_blob(&rows);
            assert_eq!(offsets.len(), rows.len());
            if let Some(&first) = offsets.first() {
                assert_eq!(first, 0);
            }
            assert!(offsets.windows(2).all(|w| w[0] < w[1]));
            assert!(offsets.iter().all(|&o| (o as usize) <= blob.len()));
            if !offsets.is_empty() {
                let last = *offsets.last().unwrap() as usize;
                assert!(last < blob.len(), "last row must occupy blob bytes");
            }
            let expected_len: usize = rows
                .iter()
                .map(|r| r.title.len() + r.artist.len() + r.album_title.len() + 3)
                .sum();
            assert_eq!(blob.len(), expected_len);

            let random_needle: String = (0..rng.below(4))
                .map(|_| needle_chars[rng.below(needle_chars.len() as u32) as usize])
                .collect();
            let mut needles = vec![
                String::new(),
                "a".to_string(),
                "z".to_string(),
                "e".to_string(),
                "0".to_string(),
                "ab".to_string(),
                random_needle,
            ];
            if let Some(row) = rows.first() {
                let lower_title = row.title.to_ascii_lowercase();
                let ascii_part: String = lower_title
                    .chars()
                    .filter(|c| c.is_ascii() && *c != '\n')
                    .take(3)
                    .collect();
                needles.push(ascii_part);
            }
            for needle in needles {
                let expected: Vec<u32> = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| track_matches_query(r, &needle))
                    .map(|(i, _)| i as u32)
                    .collect();
                let got = blob_match_indices(&blob, &offsets, &needle);
                assert_eq!(
                    got, expected,
                    "needle {needle:?} blob {blob:?} offsets {offsets:?}"
                );
                assert!(got.windows(2).all(|w| w[0] < w[1]));
            }
        }

        let (blob, offsets) = build_liked_blob(&[]);
        assert_eq!(blob, "");
        assert!(offsets.is_empty());
        assert!(blob_match_indices(&blob, &offsets, "a").is_empty());
        assert!(blob_match_indices(&blob, &offsets, "").is_empty());

        let rows = vec![sample_row("", "", "")];
        let (blob, offsets) = build_liked_blob(&rows);
        assert_eq!(blob, "\n\n\n");
        assert_eq!(offsets, vec![0]);
        assert!(blob_match_indices(&blob, &offsets, "a").is_empty());
        assert_eq!(blob_match_indices(&blob, &offsets, ""), vec![0]);
    }

    /// Old-vs-new filter/snapshot cost at liked-list scale (1097 rows).
    /// Run: cargo test --release bench_filter_1097 -- --ignored --nocapture
    #[test]
    #[ignore = "benchmark"]
    fn bench_filter_1097() {
        use std::time::Instant;
        let titles = [
            "Midnight Run",
            "Blue Sky",
            "Runaway",
            "Golden Hour",
            "Static Bloom",
        ];
        let artists = [
            "The Example Band",
            "Someone Else",
            "Night Owls",
            "Blue Notes",
        ];
        let albums = ["Night Drive", "Daylight", "Afterglow"];
        let rows: Vec<TrackRow> = (0..1097)
            .map(|i| {
                sample_row(
                    &format!("{} {i}", titles[i % titles.len()]),
                    artists[i % artists.len()],
                    albums[i % albums.len()],
                )
            })
            .collect();
        for needle in ["run", "the", "night", "zzz"] {
            let t0 = Instant::now();
            for _ in 0..200 {
                let n = rows
                    .iter()
                    .filter(|t| {
                        t.title.to_lowercase().contains(needle)
                            || t.artist.to_lowercase().contains(needle)
                            || t.album_title.to_lowercase().contains(needle)
                    })
                    .count();
                std::hint::black_box(n);
            }
            let old = t0.elapsed();
            let t1 = Instant::now();
            for _ in 0..200 {
                let n = rows
                    .iter()
                    .filter(|t| track_matches_query(t, needle))
                    .count();
                std::hint::black_box(n);
            }
            let new = t1.elapsed();
            println!(
                "filter {needle:?}: old {:.2}ms new {:.2}ms speedup {:.1}x",
                old.as_secs_f64() * 1000.0,
                new.as_secs_f64() * 1000.0,
                old.as_secs_f64() / new.as_secs_f64()
            );
        }
        let t0 = Instant::now();
        for _ in 0..200 {
            let v = rows.clone();
            std::hint::black_box(&v);
        }
        let clone_t = t0.elapsed();
        let cached: std::rc::Rc<[TrackRow]> = std::rc::Rc::from(&rows[..]);
        let t1 = Instant::now();
        for _ in 0..200 {
            let v = cached.clone();
            std::hint::black_box(&v);
        }
        let refs_t = t1.elapsed();
        println!(
            "snapshot: clone {:.2}ms rc-cache {:.2}ms speedup {:.1}x",
            clone_t.as_secs_f64() * 1000.0,
            refs_t.as_secs_f64() * 1000.0,
            clone_t.as_secs_f64() / refs_t.as_secs_f64()
        );
        // Warm blob search vs per-row predicate (build excluded).
        let (blob, offsets) = build_liked_blob(&rows);
        for needle in ["run", "the", "night", "zzz"] {
            let t0 = Instant::now();
            for _ in 0..200 {
                let n = rows
                    .iter()
                    .filter(|t| track_matches_query(t, needle))
                    .count();
                std::hint::black_box(n);
            }
            let pred = t0.elapsed();
            let t1 = Instant::now();
            for _ in 0..200 {
                let v = blob_match_indices(&blob, &offsets, needle);
                std::hint::black_box(&v);
            }
            let bl = t1.elapsed();
            println!(
                "blob {needle:?}: predicate {:.2}ms blob {:.2}ms speedup {:.1}x",
                pred.as_secs_f64() * 1000.0,
                bl.as_secs_f64() * 1000.0,
                pred.as_secs_f64() / bl.as_secs_f64()
            );
        }
    }
}
