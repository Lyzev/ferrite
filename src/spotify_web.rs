//! Best-effort public Spotify web metadata for features the official Web API
//! does not expose to Personal-tier apps: artist top songs + monthly listeners,
//! and lifetime stream/play counts for tracks.
//!
//! Spotify's embed page hands out a short-lived anonymous web-player token;
//! the public pathfinder GraphQL endpoint then returns play counts. Both are
//! undocumented and can change, so every failure degrades to "no count / no
//! top songs" without breaking the rest of the artist or album page.

use crate::model::{Img, RawArtist, TrackRow};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const GRAPHQL_ENDPOINT: &str = "https://api-partner.spotify.com/pathfinder/v1/query";
const EMBED_BASE: &str = "https://open.spotify.com/embed";
const ARTIST_OVERVIEW_OP: &str = "queryArtistOverview";
const ARTIST_OVERVIEW_HASH: &str =
    "eafb1620d783ece118e72fbfede2b0064483e029d3c1aafafa1c2de0e25a89e7";
const ALBUM_TRACKS_OP: &str = "queryAlbumTracks";
const ALBUM_TRACKS_HASH: &str = "0b6ce3511e1b02e4a40fa95440f992acbe85080eb308af9194322d708fc1914f";
const ALBUM_PAGE_SIZE: u32 = 50;
const USER_AGENT: &str = concat!(
    "Ferrite/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/Lyzev/ferrite)"
);

#[derive(Clone, Default)]
pub(crate) struct ArtistWebData {
    pub top_tracks: Vec<TrackRow>,
    pub monthly_listeners: Option<u64>,
}

#[derive(Clone)]
struct WebToken {
    access: String,
    expires_ms: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn http_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(4))
            .timeout_read(Duration::from_secs(8))
            .user_agent(USER_AGENT)
            .build()
    })
}

fn token_cache() -> &'static Mutex<Option<WebToken>> {
    static CACHE: OnceLock<Mutex<Option<WebToken>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn cached_token() -> Option<WebToken> {
    let guard = token_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_ref()
        .filter(|token| token.expires_ms > now_ms().saturating_add(60_000))
        .cloned()
}

fn store_token(token: WebToken) {
    *token_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(token);
}

fn clear_token() {
    *token_cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn extract_next_data(html: &str) -> Option<&str> {
    let marker = "id=\"__NEXT_DATA__\"";
    let attr = html.find(marker)?;
    let open_end = html[attr..].find('>')? + attr;
    let body_start = open_end + 1;
    let body_end = html[body_start..].find("</script>")? + body_start;
    Some(&html[body_start..body_end])
}

fn parse_embed_token(html: &str) -> Option<WebToken> {
    let data: Value = serde_json::from_str(extract_next_data(html)?).ok()?;
    let session = data.pointer("/props/pageProps/state/settings/session")?;
    let access = session.get("accessToken")?.as_str()?.trim();
    if access.is_empty() {
        return None;
    }
    let expires_ms = session
        .get("accessTokenExpirationTimestampMs")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })?;
    Some(WebToken {
        access: access.to_string(),
        expires_ms,
    })
}

fn fetch_embed_page(kind: &str, id: &str) -> Result<String, String> {
    let url = format!("{EMBED_BASE}/{kind}/{}", crate::auth::form_encode(id));
    http_agent()
        .get(&url)
        .set("Accept", "text/html,application/xhtml+xml")
        .set("Accept-Language", "en-US,en;q=0.9")
        .call()
        .map_err(|err| format!("embed request failed: {err}"))?
        .into_string()
        .map_err(|err| format!("embed read failed: {err}"))
}

fn token_for(embed_kind: &str, id: &str) -> Result<WebToken, String> {
    if let Some(token) = cached_token() {
        return Ok(token);
    }
    let html = fetch_embed_page(embed_kind, id)?;
    let token = parse_embed_token(&html).ok_or_else(|| "embed token missing".to_string())?;
    store_token(token.clone());
    Ok(token)
}

fn graphql(
    operation: &str,
    hash: &str,
    variables: Value,
    embed_kind: &str,
    id: &str,
) -> Result<Value, String> {
    let body = json!({
        "variables": variables,
        "operationName": operation,
        "extensions": {
            "persistedQuery": {
                "version": 1,
                "sha256Hash": hash,
            }
        }
    })
    .to_string();

    for attempt in 0..2 {
        let token = token_for(embed_kind, id)?;
        let response = http_agent()
            .post(GRAPHQL_ENDPOINT)
            .set("Authorization", &format!("Bearer {}", token.access))
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .send_string(&body);
        match response {
            Ok(resp) => {
                let value: Value = resp
                    .into_json()
                    .map_err(|err| format!("graphql decode failed: {err}"))?;
                if value.get("errors").is_some() {
                    return Err(format!("graphql errors: {}", value["errors"]));
                }
                return Ok(value);
            }
            Err(ureq::Error::Status(code, _)) if attempt == 0 && matches!(code, 401 | 403) => {
                clear_token();
            }
            Err(err) => return Err(format!("graphql request failed: {err}")),
        }
    }
    Err("graphql unauthorized".to_string())
}

fn de_playcount<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(raw.and_then(|v| match v {
        Value::String(s) => s.trim().parse::<u64>().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }))
}

fn track_id_from(uri: &str) -> String {
    uri.strip_prefix("spotify:track:")
        .unwrap_or(uri)
        .to_string()
}

fn cover_width(url: &str) -> u32 {
    if url.contains("00004851") {
        64
    } else if url.contains("00001e02") {
        300
    } else if url.contains("0000b273") {
        640
    } else {
        0
    }
}

fn web_track_to_row(track: WebTrack) -> Option<TrackRow> {
    let id = if track.id.trim().is_empty() {
        let from_uri = track_id_from(&track.uri);
        if from_uri.is_empty() {
            return None;
        }
        from_uri
    } else {
        track.id
    };
    let uri = if track.uri.trim().is_empty() {
        format!("spotify:track:{id}")
    } else {
        track.uri
    };
    let artists: Vec<RawArtist> = track
        .artists
        .items
        .iter()
        .filter(|a| !a.profile.name.is_empty())
        .map(|a| RawArtist {
            id: a
                .uri
                .strip_prefix("spotify:artist:")
                .unwrap_or(&a.uri)
                .to_string(),
            name: a.profile.name.clone(),
        })
        .collect();
    let artist = artists
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let artist_id = artists.first().map(|a| a.id.clone()).unwrap_or_default();
    let (album_id, images) = track
        .album_of_track
        .map(|album| {
            let id = album
                .uri
                .strip_prefix("spotify:album:")
                .unwrap_or(&album.uri)
                .to_string();
            let images = album
                .cover_art
                .map(|art| {
                    art.sources
                        .into_iter()
                        .filter(|s| !s.url.is_empty())
                        .map(|s| Img {
                            width: cover_width(&s.url),
                            url: s.url,
                        })
                        .collect()
                })
                .unwrap_or_default();
            (id, images)
        })
        .unwrap_or_default();
    Some(TrackRow {
        id,
        uri,
        title: track.name,
        artist,
        album_title: String::new(),
        album_id,
        artist_id,
        artists,
        duration_ms: track.duration.total_ms,
        images,
        played_at_label: String::new(),
        streams: track.playcount,
    })
}

fn parse_artist_overview(response: Value) -> ArtistWebData {
    let parsed: ArtistOverviewResponse = serde_json::from_value(response).unwrap_or_default();
    let Some(artist) = parsed.data.and_then(|d| d.artist) else {
        return ArtistWebData::default();
    };
    let top_tracks = artist
        .discography
        .top_tracks
        .items
        .into_iter()
        .flatten()
        .filter_map(|item| item.track)
        .filter_map(web_track_to_row)
        .collect();
    ArtistWebData {
        top_tracks,
        monthly_listeners: artist.stats.monthly_listeners,
    }
}

fn parse_album_streams(response: Value) -> HashMap<String, u64> {
    let parsed: AlbumTracksResponse = serde_json::from_value(response).unwrap_or_default();
    let mut out = HashMap::new();
    let Some(album) = parsed.data.and_then(|d| d.album) else {
        return out;
    };
    for item in album.tracks.items.into_iter().flatten() {
        let Some(track) = item.track else {
            continue;
        };
        let Some(count) = track.playcount else {
            continue;
        };
        let id = if track.id.trim().is_empty() {
            track_id_from(&track.uri)
        } else {
            track.id.clone()
        };
        let uri = if track.uri.trim().is_empty() && !id.is_empty() {
            format!("spotify:track:{id}")
        } else {
            track.uri.clone()
        };
        if !uri.is_empty() {
            out.insert(uri, count);
        }
        if !id.is_empty() {
            out.insert(id, count);
        }
    }
    out
}

fn parse_embed_artist_tracks(html: &str) -> Vec<TrackRow> {
    let Some(data) = extract_next_data(html).and_then(|s| serde_json::from_str::<Value>(s).ok())
    else {
        return Vec::new();
    };
    let Some(items) = data
        .pointer("/props/pageProps/state/data/entity/trackList")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let uri = item.get("uri")?.as_str()?;
            let id = uri.strip_prefix("spotify:track:")?;
            Some(TrackRow {
                id: id.to_string(),
                uri: uri.to_string(),
                title: item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                artist: item
                    .get("subtitle")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                album_title: String::new(),
                album_id: String::new(),
                artist_id: String::new(),
                artists: Vec::new(),
                duration_ms: item.get("duration").and_then(Value::as_u64).unwrap_or(0),
                images: Vec::new(),
                played_at_label: String::new(),
                streams: None,
            })
        })
        .collect()
}

/// Copy fetched lifetime stream counts onto album tracks by URI (falling back to id).
/// Leaves tracks untouched when the public endpoint gave no counts.
pub(crate) fn apply_album_streams(tracks: &mut [TrackRow], counts: &HashMap<String, u64>) {
    if counts.is_empty() {
        return;
    }
    for track in tracks {
        if let Some(&count) = counts.get(&track.uri).or_else(|| counts.get(&track.id)) {
            track.streams = Some(count);
        }
    }
}

/// Artist top songs + monthly listeners. Returns empty data when Spotify's
/// public web endpoints are unavailable so the artist page still renders.
pub(crate) fn artist_overview(id: &str) -> ArtistWebData {
    let variables = json!({
        "uri": format!("spotify:artist:{id}"),
        "locale": "",
        "includePrerelease": true,
    });
    let mut monthly_listeners = None;
    if let Ok(value) = graphql(
        ARTIST_OVERVIEW_OP,
        ARTIST_OVERVIEW_HASH,
        variables,
        "artist",
        id,
    ) {
        let parsed = parse_artist_overview(value);
        if !parsed.top_tracks.is_empty() {
            return parsed;
        }
        monthly_listeners = parsed.monthly_listeners;
    }
    // Fallback: the embed page's own top-track list (no play counts).
    let top_tracks = fetch_embed_page("artist", id)
        .map(|html| parse_embed_artist_tracks(&html))
        .unwrap_or_default();
    ArtistWebData {
        top_tracks,
        monthly_listeners,
    }
}

/// Lifetime stream counts for one album page, keyed by track URI and id.
/// Empty when the public web endpoints are unavailable.
pub(crate) fn album_streams(id: &str, offset: u32) -> HashMap<String, u64> {
    let variables = json!({
        "uri": format!("spotify:album:{id}"),
        "locale": "",
        "offset": offset,
        "limit": ALBUM_PAGE_SIZE,
    });
    match graphql(ALBUM_TRACKS_OP, ALBUM_TRACKS_HASH, variables, "album", id) {
        Ok(value) => parse_album_streams(value),
        Err(_) => HashMap::new(),
    }
}

// -- GraphQL response shapes -------------------------------------------------

#[derive(Deserialize, Default)]
struct ArtistOverviewResponse {
    #[serde(default)]
    data: Option<ArtistOverviewData>,
}

#[derive(Deserialize, Default)]
struct ArtistOverviewData {
    #[serde(default, rename = "artistUnion")]
    artist: Option<ArtistUnion>,
}

#[derive(Deserialize, Default)]
struct ArtistUnion {
    #[serde(default)]
    discography: ArtistDiscography,
    #[serde(default)]
    stats: ArtistStats,
}

#[derive(Deserialize, Default)]
struct ArtistDiscography {
    #[serde(default, rename = "topTracks")]
    top_tracks: TopTracks,
}

#[derive(Deserialize, Default)]
struct TopTracks {
    #[serde(default)]
    items: Vec<Option<TopTrackItem>>,
}

#[derive(Deserialize, Default)]
struct TopTrackItem {
    #[serde(default)]
    track: Option<WebTrack>,
}

#[derive(Deserialize, Default)]
struct ArtistStats {
    #[serde(default, rename = "monthlyListeners")]
    monthly_listeners: Option<u64>,
}

#[derive(Deserialize, Default)]
struct WebTrack {
    #[serde(default)]
    id: String,
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    artists: WebArtists,
    #[serde(default)]
    duration: WebDuration,
    #[serde(default, deserialize_with = "de_playcount")]
    playcount: Option<u64>,
    #[serde(default, rename = "albumOfTrack")]
    album_of_track: Option<WebAlbumRef>,
}

#[derive(Deserialize, Default)]
struct WebArtists {
    #[serde(default)]
    items: Vec<WebArtist>,
}

#[derive(Deserialize, Default)]
struct WebArtist {
    #[serde(default)]
    profile: WebArtistProfile,
    #[serde(default)]
    uri: String,
}

#[derive(Deserialize, Default)]
struct WebArtistProfile {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize, Default)]
struct WebDuration {
    #[serde(default, rename = "totalMilliseconds")]
    total_ms: u64,
}

#[derive(Deserialize, Default)]
struct WebAlbumRef {
    #[serde(default, rename = "coverArt")]
    cover_art: Option<WebCoverArt>,
    #[serde(default)]
    uri: String,
}

#[derive(Deserialize, Default)]
struct WebCoverArt {
    #[serde(default)]
    sources: Vec<WebCoverSource>,
}

#[derive(Deserialize, Default)]
struct WebCoverSource {
    #[serde(default)]
    url: String,
}

#[derive(Deserialize, Default)]
struct AlbumTracksResponse {
    #[serde(default)]
    data: Option<AlbumTracksData>,
}

#[derive(Deserialize, Default)]
struct AlbumTracksData {
    #[serde(default, rename = "albumUnion")]
    album: Option<AlbumTracksUnion>,
}

#[derive(Deserialize, Default)]
struct AlbumTracksUnion {
    #[serde(default, rename = "tracksV2")]
    tracks: AlbumTracks,
}

#[derive(Deserialize, Default)]
struct AlbumTracks {
    #[serde(default)]
    items: Vec<Option<AlbumTrackItem>>,
}

#[derive(Deserialize, Default)]
struct AlbumTrackItem {
    #[serde(default)]
    track: Option<WebTrack>,
}

#[cfg(test)]
mod tests {
    use super::{
        WebToken, apply_album_streams, cover_width, parse_album_streams, parse_artist_overview,
        parse_embed_artist_tracks, parse_embed_token,
    };
    use crate::model::TrackRow;
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn embed_token_and_fallback_tracks_parse_from_next_data() {
        let html = r#"<html><head><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{"trackList":[{"uri":"spotify:track:abc","title":"Song","subtitle":"Artist","duration":1234},{"uri":"bad","title":"Skip"}]}},"settings":{"session":{"accessToken":"tok","accessTokenExpirationTimestampMs":9999999999999}}}}}}</script></head></html>"#;
        let token = parse_embed_token(html).unwrap();
        assert_eq!(token.access, "tok");
        assert_eq!(token.expires_ms, 9_999_999_999_999);
        let tracks = parse_embed_artist_tracks(html);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "abc");
        assert_eq!(tracks[0].title, "Song");
        assert_eq!(tracks[0].artist, "Artist");
        assert_eq!(tracks[0].duration_ms, 1234);
        assert_eq!(tracks[0].streams, None);
    }

    #[test]
    fn artist_overview_parses_top_tracks_streams_and_listeners() {
        let data = json!({
            "data": {
                "artistUnion": {
                    "stats": { "monthlyListeners": 99881135 },
                    "discography": {
                        "topTracks": {
                            "items": [
                                { "track": {
                                    "id": "t1",
                                    "uri": "spotify:track:t1",
                                    "name": "First",
                                    "playcount": "1845628809",
                                    "duration": { "totalMilliseconds": 226073 },
                                    "artists": { "items": [
                                        { "profile": { "name": "Artist" }, "uri": "spotify:artist:a1" }
                                    ]},
                                    "albumOfTrack": {
                                        "uri": "spotify:album:al1",
                                        "coverArt": { "sources": [
                                            { "url": "https://i.scdn.co/image/ab67616d00004851x" }
                                        ]}
                                    }
                                }},
                                null,
                                { "track": {
                                    "id": "t2",
                                    "uri": "spotify:track:t2",
                                    "name": "Zero",
                                    "playcount": "0",
                                    "artists": { "items": [] }
                                }}
                            ]
                        }
                    }
                }
            }
        });
        let parsed = parse_artist_overview(data);
        assert_eq!(parsed.monthly_listeners, Some(99_881_135));
        assert_eq!(parsed.top_tracks.len(), 2);
        let first = &parsed.top_tracks[0];
        assert_eq!(first.id, "t1");
        assert_eq!(first.title, "First");
        assert_eq!(first.artist, "Artist");
        assert_eq!(first.artist_id, "a1");
        assert_eq!(first.artists.len(), 1);
        assert_eq!(first.artists[0].id, "a1");
        assert_eq!(first.artists[0].name, "Artist");
        assert_eq!(first.album_id, "al1");
        assert_eq!(first.duration_ms, 226_073);
        assert_eq!(first.streams, Some(1_845_628_809));
        assert_eq!(first.images[0].width, 64);
        assert_eq!(parsed.top_tracks[1].streams, Some(0));
        assert_eq!(parsed.top_tracks[1].uri, "spotify:track:t2");
    }

    #[test]
    fn album_streams_parse_by_uri_and_derived_id() {
        let data = json!({
            "data": {
                "albumUnion": {
                    "tracksV2": {
                        "items": [
                            { "track": {
                                "uri": "spotify:track:albumtrack1",
                                "name": "One",
                                "playcount": "429050304"
                            }},
                            { "track": {
                                "id": "albumtrack2",
                                "uri": "spotify:track:albumtrack2",
                                "name": "Two",
                                "playcount": 0
                            }},
                            { "track": { "uri": "spotify:track:nocount", "name": "No count" } },
                            null
                        ]
                    }
                }
            }
        });
        let counts = parse_album_streams(data);
        assert_eq!(counts.get("spotify:track:albumtrack1"), Some(&429_050_304));
        assert_eq!(counts.get("albumtrack1"), Some(&429_050_304));
        assert_eq!(counts.get("albumtrack2"), Some(&0));
        assert_eq!(counts.get("spotify:track:albumtrack2"), Some(&0));
        assert!(!counts.contains_key("nocount"));
    }

    #[test]
    fn album_streams_apply_by_uri_and_id_without_touching_missing() {
        let mut tracks: Vec<TrackRow> = ["t1", "t2", "t3"]
            .into_iter()
            .map(|id| {
                serde_json::from_value(json!({
                    "id": id,
                    "uri": format!("spotify:track:{id}"),
                    "title": id,
                    "artist": "A",
                    "album_title": "B",
                    "album_id": "al",
                    "artist_id": "ar",
                    "duration_ms": 1000,
                    "images": [],
                }))
                .unwrap()
            })
            .collect();
        let mut counts = HashMap::new();
        counts.insert("spotify:track:t1".to_string(), 1_234);
        counts.insert("t2".to_string(), 0);
        apply_album_streams(&mut tracks, &counts);
        assert_eq!(tracks[0].streams, Some(1_234));
        assert_eq!(tracks[1].streams, Some(0));
        assert_eq!(tracks[2].streams, None);

        tracks[0].streams = Some(9);
        apply_album_streams(&mut tracks, &HashMap::new());
        assert_eq!(tracks[0].streams, Some(9));
    }

    #[test]
    fn cover_width_handles_known_spotify_size_markers() {
        assert_eq!(cover_width("https://i.scdn.co/image/ab67616d00004851x"), 64);
        assert_eq!(
            cover_width("https://i.scdn.co/image/ab67616d00001e02x"),
            300
        );
        assert_eq!(
            cover_width("https://i.scdn.co/image/ab67616d0000b273x"),
            640
        );
        assert_eq!(cover_width("https://i.scdn.co/image/other"), 0);
        assert_eq!(
            WebToken {
                access: String::new(),
                expires_ms: 0
            }
            .expires_ms,
            0
        );
    }
}
