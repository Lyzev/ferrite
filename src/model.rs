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

/// Paging items with null entries dropped (search returns null placeholders).
fn de_items<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<Option<T>>>::deserialize(deserializer)?
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect())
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

// No field defaults: Spotify paging objects always carry items/total/next (next may be
// null), and `#[serde(default)]` on a generic field would drag in a `T: Default` bound.
#[derive(Clone, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Page<T> {
    #[serde(deserialize_with = "de_items")]
    pub items: Vec<T>,
    #[serde(deserialize_with = "de_u32")]
    pub total: u32,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            total: 0,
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
            context_uri: self.context.as_ref().map(|c| c.uri.clone()).filter(|u| !u.is_empty()),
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
}
