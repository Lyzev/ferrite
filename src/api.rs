//! Thin blocking Spotify Web API client (ureq on background threads only — never the
//! UI thread). One endpoint fn per call; see model.rs for the DTOs.

use crate::auth::{self, Token};
use crate::model::*;
use crate::store;
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Client {
    token: Arc<Mutex<Token>>,
    agent: ureq::Agent,
    /// This client's credential generation (adopted on each successful save).
    epoch: Arc<std::sync::atomic::AtomicU64>,
    /// Permanently set when this client's credential is superseded/revoked.
    revoked: Arc<std::sync::atomic::AtomicBool>,
    save_warning: Arc<std::sync::atomic::AtomicBool>,
    /// Backoff deadline from a 429 Retry-After so workers stop hammering Spotify.
    rate_limited_until: Arc<Mutex<Option<std::time::Instant>>>,
}

#[derive(Clone, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub product: String,
}

#[derive(Deserialize)]
struct PlaylistDetail {
    #[serde(default)]
    name: String,
    #[serde(default, deserialize_with = "crate::model::de_string")]
    description: String,
    #[serde(default, deserialize_with = "crate::model::de_vec")]
    images: Vec<Img>,
    #[serde(default)]
    owner: RawUser,
    #[serde(default)]
    tracks: TrackCount,
}

pub struct PlaylistPage {
    pub name: String,
    pub description: String,
    pub images: Vec<Img>,
    pub owner: String,
    pub total: u32,
    pub tracks: Vec<TrackRow>,
    /// Raw server rows in the fetched page (before null/unavailable filtering) --
    /// pagination must advance by this, not by the filtered row count.
    pub raw_count: u32,
}

pub struct AlbumPage {
    pub album: AlbumSummary,
    pub tracks: Vec<TrackRow>,
    pub raw_count: u32,
}

pub fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build()
}

/// Process-wide pooled HTTP agent for image fetches and one-shot requests.
pub(crate) fn shared_http_agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(http_agent)
}

impl Client {
    pub fn new(token: Token) -> Arc<Self> {
        Arc::new(Self {
            token: Arc::new(Mutex::new(token)),
            agent: http_agent(),
            epoch: Arc::new(std::sync::atomic::AtomicU64::new(store::token_generation())),
            revoked: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            save_warning: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rate_limited_until: Arc::new(Mutex::new(None)),
        })
    }

    pub fn adopt_epoch(&self, generation: u64) {
        self.epoch
            .store(generation, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn take_save_warning(&self) -> bool {
        self.save_warning
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    fn signed_out_error() -> String {
        "Your sign-in ended. Please sign in again.".to_string()
    }

    fn check_current_locked(&self) -> Result<(), String> {
        if self.revoked.load(std::sync::atomic::Ordering::SeqCst)
            || self.epoch.load(std::sync::atomic::Ordering::SeqCst) != store::token_generation()
        {
            self.revoked
                .store(true, std::sync::atomic::Ordering::SeqCst);
            return Err(Self::signed_out_error());
        }
        Ok(())
    }

    fn check_current(&self) -> Result<(), String> {
        let _guard = self
            .token
            .lock()
            .map_err(|_| "Sign-in state error \u{2014} please restart the app.".to_string())?;
        self.check_current_locked()
    }

    /// Current access token, refreshing first if expired (or within a minute of it).
    /// Serialized by the mutex: concurrent workers wait for the one hourly refresh.
    fn access_token(&self) -> Result<String, String> {
        let mut guard = self
            .token
            .lock()
            .map_err(|_| "Sign-in state error \u{2014} please restart the app.".to_string())?;
        self.check_current_locked()?;
        if guard.refresh_needed() {
            self.refresh_locked(&mut guard)?;
        }
        self.check_current_locked()?;
        Ok(guard.access.clone())
    }

    /// Force one refresh-token validation round-trip (used at startup even when
    /// the profile is cached so a revoked token never installs a dead client).
    pub(crate) fn validate_refresh_token(&self) -> Result<(), String> {
        let mut guard = self
            .token
            .lock()
            .map_err(|_| "Sign-in state error \u{2014} please restart the app.".to_string())?;
        self.check_current_locked()?;
        self.refresh_locked(&mut guard)?;
        self.check_current_locked()?;
        Ok(())
    }

    fn refresh_locked(&self, guard: &mut Token) -> Result<(), String> {
        // Capture THIS client's epoch before the network call: a sign-out or
        // another client's save bumps the global generation, making this
        // writer stale even if it only STARTS refreshing afterwards.
        let epoch = self.epoch.load(std::sync::atomic::Ordering::SeqCst);
        if self.revoked.load(std::sync::atomic::Ordering::SeqCst)
            || epoch != store::token_generation()
        {
            self.revoked
                .store(true, std::sync::atomic::Ordering::SeqCst);
            return Err(Self::signed_out_error());
        }
        // Refresh into a temporary copy so a stale/revoked client never keeps a
        // partially-updated credential in its guard.
        let mut next = guard.clone();
        auth::refresh(&self.agent, &mut next)?;
        match store::save_refresh_token_gen(&next.client_id, &next.refresh, epoch) {
            store::SaveOutcome::Saved(new_gen) => {
                *guard = next;
                self.adopt_epoch(new_gen);
                self.save_warning
                    .store(false, std::sync::atomic::Ordering::SeqCst);
            }
            store::SaveOutcome::Stale => {
                // Sign-out or another login superseded this client: permanently
                // poison it so it can never issue another API call.
                self.revoked
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return Err(Self::signed_out_error());
            }
            store::SaveOutcome::Failed => {
                *guard = next;
                self.save_warning
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        Ok(())
    }

    pub(crate) fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<ureq::Response, String> {
        self.check_current()?;
        if let Some(until) = *self
            .rate_limited_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            && std::time::Instant::now() < until
        {
            return Err(RATE_LIMIT_MSG.to_string());
        }
        for attempt in 0..2 {
            self.check_current()?;
            let access = self.access_token()?;
            let url = format!("https://api.spotify.com/v1{path}");
            let mut req = match method {
                "GET" => self.agent.get(&url),
                "PUT" => self.agent.put(&url),
                "POST" => self.agent.post(&url),
                "DELETE" => self.agent.delete(&url),
                _ => unreachable!(),
            }
            .set("Authorization", &format!("Bearer {access}"));
            self.check_current()?;
            let result = if let Some(body) = body {
                req = req.set("Content-Type", "application/json");
                req.send_string(body)
            } else if method == "GET" {
                req.call()
            } else {
                // Explicit empty body: several player endpoints answer 411
                // (Length Required) to bodiless PUTs without Content-Length.
                req.send_string("")
            };
            match result {
                Ok(resp) => return Ok(resp),
                Err(ureq::Error::Status(502 | 503, _))
                    if attempt == 0 && retryable_502_503(method, path) =>
                {
                    // Spotify's player endpoints flake with 502s; one delayed retry
                    // (we're on a worker thread) covers most of them. Never retry
                    // POST mutations (next/previous/queue-add/create/playlist add).
                    std::thread::sleep(Duration::from_millis(700));
                }
                Err(ureq::Error::Status(401, _)) if attempt == 0 => {
                    let mut guard = self.token.lock().map_err(|_| {
                        "Sign-in state error \u{2014} please restart the app.".to_string()
                    })?;
                    self.refresh_locked(&mut guard)?;
                }
                Err(ureq::Error::Status(404, _)) if path.starts_with("/me/player") => {
                    return Err("NO_DEVICE".to_string());
                }
                Err(ureq::Error::Status(429, resp)) => {
                    let wait = retry_after_secs(resp.header("Retry-After"));
                    *self
                        .rate_limited_until
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) =
                        Some(std::time::Instant::now() + Duration::from_secs(wait));
                    return Err(RATE_LIMIT_MSG.to_string());
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let detail = resp.into_string().unwrap_or_default();
                    let preview: String = detail.chars().take(300).collect();
                    eprintln!("Spotify API {code} {method} {path}: {preview}");
                    return Err(friendly_status(code, &detail));
                }
                Err(_) => {
                    return Err(
                        "Couldn't reach Spotify. Check your connection and try again.".to_string(),
                    );
                }
            }
        }
        Err("Something went wrong. Try again in a moment.".to_string())
    }

    pub(crate) fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, String> {
        self.request("GET", path, None)?
            .into_json::<T>()
            .map_err(|_| "Couldn't read Spotify's response. Try again in a moment.".to_string())
    }

    pub(crate) fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
    ) -> Result<(), String> {
        self.request(method, path, body.as_deref()).map(|_| ())
    }

    pub(crate) fn with_device(path: &str, device_id: Option<&str>) -> String {
        match device_id {
            Some(id) => format!("{path}?device_id={}", auth::form_encode(id)),
            None => path.to_string(),
        }
    }

    // -- profile & library -----------------------------------------------------

    pub fn me(&self) -> Result<Profile, String> {
        self.get("/me")
    }

    pub fn my_playlists(&self, offset: u32) -> Result<Page<PlaylistSummary>, String> {
        self.get(&format!("/me/playlists?limit=50&offset={offset}"))
    }

    pub fn create_playlist(&self, name: &str) -> Result<PlaylistSummary, String> {
        let body = serde_json::json!({ "name": name, "public": false }).to_string();
        self.request("POST", "/me/playlists", Some(&body))?
            .into_json::<PlaylistSummary>()
            .map_err(|_| "Couldn't read Spotify's response. Try again in a moment.".to_string())
    }

    pub fn playlist(&self, id: &str, offset: u32) -> Result<PlaylistPage, String> {
        #[derive(Deserialize)]
        struct Items {
            #[serde(default)]
            items: Vec<Option<Item>>,
            #[serde(default)]
            total: u32,
        }
        #[derive(Deserialize)]
        struct Item {
            #[serde(default)]
            item: Option<RawTrack>,
        }
        let id = auth::form_encode(id);
        let detail: PlaylistDetail = self.get(&format!("/playlists/{id}"))?;
        let page: Items = self.get(&format!("/playlists/{id}/items?limit=100&offset={offset}"))?;
        let tracks = page
            .items
            .iter()
            .filter_map(|i| {
                i.as_ref()
                    .and_then(|it| it.item.as_ref())
                    .and_then(|t| row_from(t, None))
            })
            .collect();
        let raw_count = page.items.len() as u32;
        Ok(PlaylistPage {
            raw_count,
            name: detail.name,
            description: detail.description,
            images: detail.images,
            owner: detail.owner.display_name,
            total: page.total.max(detail.tracks.total),
            tracks,
        })
    }

    pub fn liked(&self, offset: u32) -> Result<(Vec<TrackRow>, u32), String> {
        #[derive(Deserialize)]
        struct Items {
            #[serde(default)]
            items: Vec<Option<Item>>,
            #[serde(default)]
            total: u32,
        }
        #[derive(Deserialize)]
        struct Item {
            #[serde(default)]
            track: Option<RawTrack>,
        }
        let page: Items = self.get(&format!("/me/tracks?limit=50&offset={offset}"))?;
        let tracks = page
            .items
            .iter()
            .filter_map(|i| {
                i.as_ref()
                    .and_then(|it| it.track.as_ref())
                    .and_then(|t| row_from(t, None))
            })
            .collect();
        Ok((tracks, page.total))
    }

    pub fn my_albums(&self, offset: u32) -> Result<(Vec<AlbumSummary>, u32), String> {
        #[derive(Deserialize)]
        struct Items {
            #[serde(default)]
            items: Vec<Option<Item>>,
            #[serde(default)]
            total: u32,
        }
        #[derive(Deserialize)]
        struct Item {
            #[serde(default)]
            album: Option<AlbumSummary>,
        }
        let page: Items = self.get(&format!("/me/albums?limit=50&offset={offset}"))?;
        Ok((
            page.items
                .iter()
                .filter_map(|i| i.as_ref().and_then(|it| it.album.clone()))
                .collect(),
            page.total,
        ))
    }

    pub fn album(&self, id: &str, offset: u32) -> Result<AlbumPage, String> {
        let id = auth::form_encode(id);
        let album: AlbumSummary = self.get(&format!("/albums/{id}"))?;
        let page: Page<RawTrack> =
            self.get(&format!("/albums/{id}/tracks?limit=50&offset={offset}"))?;
        let raw_count = page.raw_count;
        let tracks = page
            .items
            .iter()
            .filter_map(|t| row_from(t, Some(&album_raw(&album))))
            .collect();
        Ok(AlbumPage {
            album,
            tracks,
            raw_count,
        })
    }

    pub fn following_artists(&self, offset: u32) -> Result<(Vec<ArtistSummary>, u32), String> {
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            artists: Page<ArtistSummary>,
        }
        let wrap: Wrap = self.get(&format!(
            "/me/following?type=artist&limit=50&offset={offset}"
        ))?;
        Ok((wrap.artists.items, wrap.artists.total))
    }

    pub fn artist(&self, id: &str) -> Result<ArtistSummary, String> {
        self.get(&format!("/artists/{}", auth::form_encode(id)))
    }

    pub fn artist_albums(&self, id: &str, offset: u32) -> Result<Page<AlbumSummary>, String> {
        self.get(&format!(
            "/artists/{}/albums?include_groups=album,single,ep&limit=10&offset={offset}",
            auth::form_encode(id)
        ))
    }

    pub fn track(&self, id: &str) -> Result<TrackRow, String> {
        let raw: RawTrack = self.get(&format!("/tracks/{}", auth::form_encode(id)))?;
        row_from(&raw, None).ok_or_else(|| "track metadata unavailable".to_string())
    }

    pub fn recently_played(&self) -> Result<Vec<TrackRow>, String> {
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            #[serde(default)]
            track: Option<RawTrack>,
            #[serde(default)]
            played_at: String,
        }
        let wrap: Wrap = self.get("/me/player/recently-played?limit=20")?;
        Ok(wrap
            .items
            .iter()
            .filter_map(|i| {
                let mut row = i.track.as_ref().and_then(|t| row_from(t, None))?;
                row.played_at_label = relative_time(&i.played_at);
                Some(row)
            })
            .collect())
    }

    pub fn top_tracks(&self) -> Result<Vec<TrackRow>, String> {
        let page: Page<RawTrack> = self.get("/me/top/tracks?limit=20&time_range=medium_term")?;
        Ok(page
            .items
            .iter()
            .filter_map(|t| row_from(t, None))
            .collect())
    }

    pub fn top_artists(&self) -> Result<Vec<ArtistSummary>, String> {
        let page: Page<ArtistSummary> =
            self.get("/me/top/artists?limit=12&time_range=medium_term")?;
        Ok(page.items)
    }

    pub fn search(&self, query: &str, offset: u32) -> Result<SearchResults, String> {
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            tracks: Page<RawTrack>,
            #[serde(default)]
            albums: Page<AlbumSummary>,
            #[serde(default)]
            artists: Page<ArtistSummary>,
            #[serde(default)]
            playlists: Page<PlaylistSummary>,
        }
        let wrap: Wrap = self.get(&search_path(query, offset))?;
        Ok(SearchResults {
            tracks: wrap
                .tracks
                .items
                .iter()
                .filter_map(|t| row_from(t, None))
                .collect(),
            albums: wrap.albums.items,
            artists: wrap.artists.items,
            playlists: wrap.playlists.items,
            tracks_total: wrap.tracks.total,
            albums_total: wrap.albums.total,
            artists_total: wrap.artists.total,
            playlists_total: wrap.playlists.total,
        })
    }

    // -- library save state ------------------------------------------------------

    pub fn library_contains(&self, uris: &[String]) -> Result<Vec<bool>, String> {
        if uris.is_empty() {
            return Ok(Vec::new());
        }
        self.get(&library_uris_path("/me/library/contains", uris))
    }

    pub fn add_to_playlist(&self, playlist_id: &str, uris: &[String]) -> Result<(), String> {
        let body = serde_json::json!({ "uris": uris }).to_string();
        self.send(
            "POST",
            &format!("/playlists/{}/items", auth::form_encode(playlist_id)),
            Some(body),
        )
    }

    pub fn remove_from_playlist(&self, playlist_id: &str, uris: &[String]) -> Result<(), String> {
        let tracks: Vec<serde_json::Value> = uris
            .iter()
            .map(|u| serde_json::json!({ "uri": u }))
            .collect();
        let body = serde_json::json!({ "tracks": tracks }).to_string();
        self.send(
            "DELETE",
            &format!("/playlists/{}/items", auth::form_encode(playlist_id)),
            Some(body),
        )
    }

    pub fn library_save(&self, uris: &[String]) -> Result<(), String> {
        self.send("PUT", &library_uris_path("/me/library", uris), None)
    }

    pub fn library_remove(&self, uris: &[String]) -> Result<(), String> {
        self.send("DELETE", &library_uris_path("/me/library", uris), None)
    }
}

/// Library save/remove/contains all take `uris` as a comma-separated query parameter.
fn library_uris_path(path: &str, uris: &[String]) -> String {
    format!("{path}?uris={}", auth::form_encode(&uris.join(",")))
}

fn search_path(query: &str, offset: u32) -> String {
    format!(
        "/search?q={}&type=track,album,artist,playlist&limit=10&offset={offset}",
        crate::auth::form_encode(query)
    )
}

/// Parse a 429 `Retry-After` header (seconds): clamp to 1..=3600, default 60.
fn retry_after_secs(header: Option<&str>) -> u64 {
    header
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.clamp(1, 3600))
        .unwrap_or(60)
}

fn album_raw(album: &AlbumSummary) -> RawAlbum {
    RawAlbum {
        id: album.id.clone(),
        name: album.name.clone(),
        images: album.images.clone(),
    }
}

pub(crate) const RATE_LIMIT_MSG: &str =
    "Spotify's request limit is reached \u{2014} cached data stays available; try again later.";

/// One delayed retry on 502/503 is only safe for read-only requests and
/// idempotent player transport calls; never for POST mutations.
fn retryable_502_503(method: &str, path: &str) -> bool {
    method == "GET" || (matches!(method, "PUT" | "DELETE") && path.starts_with("/me/player"))
}

fn spotify_error_message(detail: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(detail)
        .ok()?
        .get("error")?
        .get("message")?
        .as_str()
        .map(str::to_string)
}

fn friendly_status(code: u16, detail: &str) -> String {
    match code {
        401 => "Session expired \u{2014} sign in again.".to_string(),
        403 => match spotify_error_message(detail) {
            Some(message) if message.to_ascii_lowercase().contains("scope") => {
                "Spotify login is missing a permission \u{2014} sign out and sign in again to grant access.".to_string()
            }
            Some(message) if message.to_ascii_lowercase().contains("premium") => {
                "Spotify Premium is required for this request.".to_string()
            }
            Some(message) => format!("Spotify refused that request: {message}"),
            None => "Spotify refused that request \u{2014} check your Premium plan, app allowlist, or permissions.".to_string(),
        },
        404 => "That item may have been removed or is no longer available.".to_string(),
        429 => RATE_LIMIT_MSG.to_string(),
        _ => "Spotify returned an error. Try again in a moment.".to_string(),
    }
}

/// "2h ago" from Spotify's ISO-8601 `played_at`; empty when unparseable (row just
/// shows its artist line as usual).
fn relative_time(iso: &str) -> String {
    relative_time_at(iso, crate::store::now_unix() as i64)
}

fn relative_time_at(iso: &str, now: i64) -> String {
    let Some(then) = parse_iso_unix(iso) else {
        return String::new();
    };
    let delta = now - then;
    if delta < 60 {
        "just now".to_string()
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3600)
    } else if delta < 2_592_000 {
        format!("{}d ago", delta / 86_400)
    } else {
        iso.get(..10).unwrap_or(iso).to_string()
    }
}

fn parse_iso_unix(iso: &str) -> Option<i64> {
    let parse = |s: &str| s.parse::<i64>().ok();
    let year = parse(iso.get(0..4)?)?;
    let month = parse(iso.get(5..7)?)?;
    let day = parse(iso.get(8..10)?)?;
    let hh = parse(iso.get(11..13)?).unwrap_or(0);
    let mm = parse(iso.get(14..16)?).unwrap_or(0);
    let ss = parse(iso.get(17..19)?).unwrap_or(0);
    // Days-from-civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

#[cfg(test)]
mod tests {
    use super::{
        Client, friendly_status, library_uris_path, parse_iso_unix, relative_time_at,
        retry_after_secs, retryable_502_503, search_path, spotify_error_message,
    };

    #[test]
    fn only_safe_or_player_requests_retry_502_503() {
        assert!(retryable_502_503("GET", "/me/player"));
        assert!(retryable_502_503("GET", "/me/playlists"));
        assert!(retryable_502_503("PUT", "/me/player/pause"));
        assert!(retryable_502_503("DELETE", "/me/player/queue"));
        assert!(!retryable_502_503("POST", "/me/player/next"));
        assert!(!retryable_502_503("POST", "/me/player/queue?uri=x"));
        assert!(!retryable_502_503("POST", "/me/playlists"));
        assert!(!retryable_502_503("PUT", "/me/library?uris=x"));
        assert!(!retryable_502_503("DELETE", "/me/library?uris=x"));
        assert!(retryable_502_503("GET", "/me/library"));
        assert!(!retryable_502_503("PUT", "/playlists/p/items"));
        assert!(!retryable_502_503("DELETE", "/playlists/p/items"));
        assert!(!retryable_502_503("post", "/me/player/pause"));
    }

    #[test]
    fn library_uris_are_query_encoded() {
        let uris = vec![
            "spotify:track:7a3LWj5xSFhFRYmztS8wgK".to_string(),
            "spotify:track:4cOdK2wGLETKBW3PvgPWqT".to_string(),
        ];
        assert_eq!(
            library_uris_path("/me/library", &uris),
            "/me/library?uris=spotify%3Atrack%3A7a3LWj5xSFhFRYmztS8wgK%2Cspotify%3Atrack%3A4cOdK2wGLETKBW3PvgPWqT"
        );
        assert_eq!(
            library_uris_path("/me/library/contains", &[]),
            "/me/library/contains?uris="
        );
        assert_eq!(
            library_uris_path("/me/library", &["a b&c=d".to_string()]),
            "/me/library?uris=a%20b%26c%3Dd"
        );
    }

    #[test]
    fn search_path_encodes_query_and_carries_offset() {
        assert_eq!(
            search_path("hello world & more", 20),
            "/search?q=hello%20world%20%26%20more&type=track,album,artist,playlist&limit=10&offset=20"
        );
        assert_eq!(
            search_path("a/b?c=d", 0),
            "/search?q=a%2Fb%3Fc%3Dd&type=track,album,artist,playlist&limit=10&offset=0"
        );
        assert!(search_path("", u32::MAX).contains("offset=4294967295"));
    }

    #[test]
    fn with_device_encodes_only_when_present() {
        assert_eq!(Client::with_device("/me/player", None), "/me/player");
        assert_eq!(
            Client::with_device("/me/player", Some("dev 1&x=2")),
            "/me/player?device_id=dev%201%26x%3D2"
        );
    }

    #[test]
    fn retry_after_header_parsing_clamps_and_defaults() {
        assert_eq!(retry_after_secs(None), 60);
        assert_eq!(retry_after_secs(Some("")), 60);
        assert_eq!(retry_after_secs(Some("not-a-number")), 60);
        assert_eq!(retry_after_secs(Some("-5")), 60);
        assert_eq!(retry_after_secs(Some("0")), 1);
        assert_eq!(retry_after_secs(Some("30")), 30);
        assert_eq!(retry_after_secs(Some(" 30 ")), 30);
        assert_eq!(retry_after_secs(Some("3601")), 3600);
        assert_eq!(retry_after_secs(Some("999999999999999999999")), 60);
    }

    #[test]
    fn spotify_error_and_friendly_status_map_known_cases() {
        assert_eq!(spotify_error_message("{}"), None);
        assert_eq!(spotify_error_message("not json"), None);
        assert_eq!(
            spotify_error_message(r#"{"error":{"message":"nope"}}"#),
            Some("nope".to_string())
        );
        assert_eq!(spotify_error_message(r#"{"error":{"message":5}}"#), None);

        assert_eq!(
            friendly_status(401, ""),
            "Session expired \u{2014} sign in again."
        );
        assert!(
            friendly_status(403, r#"{"error":{"message":"Missing SCOPE"}}"#).contains("permission")
        );
        assert_eq!(
            friendly_status(403, r#"{"error":{"message":"Premium required"}}"#),
            "Spotify Premium is required for this request."
        );
        assert_eq!(
            friendly_status(403, r#"{"error":{"message":"Blocked"}}"#),
            "Spotify refused that request: Blocked"
        );
        assert!(friendly_status(403, "not json").contains("Spotify refused that request"));
        assert_eq!(
            friendly_status(404, ""),
            "That item may have been removed or is no longer available."
        );
        assert_eq!(friendly_status(429, ""), super::RATE_LIMIT_MSG);
        assert_eq!(
            friendly_status(500, ""),
            "Spotify returned an error. Try again in a moment."
        );
    }

    #[test]
    fn iso_timestamps_parse_and_relative_time_boundaries_hold() {
        assert_eq!(parse_iso_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_unix("2000-01-01T00:00:00Z"), Some(946_684_800));
        assert_eq!(parse_iso_unix("2020-01-02T03:04:05Z"), Some(1_577_934_245));
        assert_eq!(parse_iso_unix("2024-02-29T12:34:56Z"), Some(1_709_210_096));
        assert_eq!(parse_iso_unix("2024-01-02"), None);
        assert_eq!(parse_iso_unix("garbage"), None);
        assert_eq!(parse_iso_unix(""), None);

        let now = 1_709_210_096;
        assert_eq!(relative_time_at("2024-02-29T12:34:56Z", now), "just now");
        assert_eq!(
            relative_time_at("2024-02-29T12:34:56Z", now + 59),
            "just now"
        );
        assert_eq!(relative_time_at("2024-02-29T12:34:56Z", now + 60), "1m ago");
        assert_eq!(
            relative_time_at("2024-02-29T12:34:56Z", now + 3599),
            "59m ago"
        );
        assert_eq!(
            relative_time_at("2024-02-29T12:34:56Z", now + 3600),
            "1h ago"
        );
        assert_eq!(
            relative_time_at("2024-02-29T12:34:56Z", now + 86_399),
            "23h ago"
        );
        assert_eq!(
            relative_time_at("2024-02-29T12:34:56Z", now + 86_400),
            "1d ago"
        );
        assert_eq!(
            relative_time_at("2024-02-29T12:34:56Z", now + 2_591_999),
            "29d ago"
        );
        assert_eq!(
            relative_time_at("2024-02-29T12:34:56Z", now + 2_592_000),
            "2024-02-29"
        );
        assert_eq!(relative_time_at("garbage", now), "");
    }
}
