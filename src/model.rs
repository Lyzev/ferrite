//! Spotify DTOs (only the fields we render, everything `#[serde(default)]` so upstream
//! field removals don't break parsing) and the plain row types the UI consumes.

use serde::{Deserialize, Deserializer, Serialize};

/// Spotify sometimes sends explicit `null` where we expect a number/string (image
/// dimensions are the proven case) — `#[serde(default)]` only covers *missing* fields,
/// so these map null to the zero value instead of failing the whole response.
fn de_u32<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<u32>::deserialize(deserializer)?.unwrap_or(0))
}

fn de_u64<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<u64>::deserialize(deserializer)?.unwrap_or(0))
}

pub(crate) fn de_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

/// Paging items keeping null placeholders (search returns null rows) so the
/// caller can record the raw page size used to advance server offsets.
fn de_raw_items<'de, D, T>(deserializer: D) -> Result<Vec<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<Option<T>>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Null → empty vec (image-less playlists/albums send `"images": null`).
pub(crate) fn de_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Img {
    #[serde(default, deserialize_with = "de_string")]
    pub url: String,
    #[serde(default, deserialize_with = "de_u32")]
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
    #[serde(default, deserialize_with = "de_vec")]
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
    #[serde(default, deserialize_with = "de_u64")]
    pub duration_ms: u64,
    #[serde(default, deserialize_with = "de_vec")]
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
    pub duration_ms: u64,
    pub images: Vec<Img>,
    /// Relative play time ("2h ago") on Recently-played rows; empty elsewhere.
    #[serde(default)]
    pub played_at_label: String,
}

impl TrackRow {
    pub fn art(&self, min_width: u32) -> Option<String> {
        pick_image(&self.images, min_width)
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
    let artist = raw
        .artists
        .iter()
        .map(|a| a.name.as_str())
        .filter(|n| !n.is_empty())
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
        duration_ms: raw.duration_ms,
        images: album.map(|a| a.images.clone()).unwrap_or_default(),
        played_at_label: String::new(),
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
            #[serde(default, deserialize_with = "de_raw_items")]
            items: Vec<Option<T>>,
            #[serde(default, deserialize_with = "de_u32")]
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
    #[serde(default, deserialize_with = "de_vec")]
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
    #[serde(default, deserialize_with = "de_u32")]
    pub total: u32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct RawUser {
    #[serde(default, deserialize_with = "de_string")]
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
    #[serde(default, deserialize_with = "de_vec")]
    pub images: Vec<Img>,
    #[serde(default, deserialize_with = "de_vec")]
    pub artists: Vec<RawArtist>,
    #[serde(default)]
    pub release_date: String,
    #[serde(default, deserialize_with = "de_u32")]
    pub total_tracks: u32,
    #[serde(default)]
    pub album_group: String,
}

impl AlbumSummary {
    pub fn artist(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.clone())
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
    #[serde(default, deserialize_with = "de_vec")]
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
            duration_ms: 1,
            images: Vec::new(),
            played_at_label: String::new(),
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
