//! Album art: deduped off-thread fetch (disk byte cache first), decoded at display size
//! via Rune's ImageCache when the bytes land. Requested from `on_visible_rows` and page
//! loads — never from `view` (which only reads the finished map).

use crate::state::State;
use crate::store;
use rune::AppHandle;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Default)]
pub struct ArtStore {
    pub images: HashMap<String, rune::Image>,
    pub pending: HashSet<String>,
    /// Logical point size each cached image was decoded for, so a later
    /// larger display of the same URL (e.g. list row -> detail header)
    /// triggers a higher-resolution decode instead of stretching the thumb.
    sizes: HashMap<String, f32>,
    /// Largest requested size for URLs currently queued or in flight.
    targets: HashMap<String, f32>,
    order: VecDeque<String>,
    queue: VecDeque<(String, f32)>,
    in_flight: usize,
    generation: u64,
    cache: Option<rune::ImageCache>,
}

const MAX_IMAGES: usize = 240;
const MAX_ART_FETCHES: usize = 4;

impl ArtStore {
    pub fn attach_cache(&mut self, cache: rune::ImageCache) {
        self.cache = Some(cache);
    }

    pub fn image(&self, url: &str) -> Option<&rune::Image> {
        match self.images.get(url) {
            Some(img) if img.is_ready() => Some(img),
            _ => None,
        }
    }

    /// Queue a fetch for `url` decoded at `size_pt` points. No-op if the
    /// image already exists at least this large or a matching fetch is
    /// already queued/in flight; upgrades to a larger decode when needed.
    pub fn request(&mut self, url: &str, size_pt: f32, handle: &AppHandle<State>) {
        if url.is_empty() || size_pt <= 0.0 {
            return;
        }
        if self.pending.contains(url) {
            let target = self.targets.get(url).copied().unwrap_or(0.0);
            if size_pt > target + 0.01 {
                // A queued/in-flight decode will notice the larger target
                // when it lands (or use it when dequeued).
                self.targets.insert(url.to_string(), size_pt);
            }
            return;
        }
        let decoded = self.sizes.get(url).copied().unwrap_or(0.0);
        if self.images.contains_key(url) && size_pt <= decoded + 0.01 {
            return;
        }
        self.pending.insert(url.to_string());
        self.targets.insert(url.to_string(), size_pt);
        self.queue.push_back((url.to_string(), size_pt));
        self.pump(handle);
    }

    fn pump(&mut self, handle: &AppHandle<State>) {
        while self.in_flight < MAX_ART_FETCHES {
            let Some((url, queued_size)) = self.queue.pop_front() else {
                break;
            };
            if !self.pending.contains(&url) {
                continue;
            }
            // The target may have been upgraded while this entry was queued.
            let size_pt = self.targets.get(&url).copied().unwrap_or(queued_size);
            let size_pt = size_pt.max(queued_size);
            self.in_flight += 1;
            let generation = self.generation;
            let clear_gen = store::clear_generation();
            let handle = handle.clone();
            let key = url.clone();
            if rune::task::spawn("ferrite-art", move || {
                let bytes = fetch_bytes(&url, clear_gen);
                handle.update(move |s, _tx| {
                    if s.art.generation != generation {
                        return;
                    }
                    s.art.in_flight = s.art.in_flight.saturating_sub(1);
                    let target = s.art.targets.get(&url).copied().unwrap_or(size_pt);
                    let settled = if let (Some(bytes), Some(cache)) = (bytes, s.art.cache.as_ref())
                    {
                        let img = cache.load_scaled(bytes, size_pt, 2.0);
                        if !s.art.images.contains_key(&url) {
                            s.art.order.push_back(url.clone());
                        }
                        s.art.images.insert(url.clone(), img);
                        s.art.sizes.insert(url.clone(), size_pt);
                        s.art.evict();
                        // A larger size was requested while this decode was in
                        // flight: decode again from the already cached bytes.
                        target <= size_pt + 0.01
                    } else {
                        true
                    };
                    if settled {
                        s.art.pending.remove(&url);
                        s.art.targets.remove(&url);
                    } else {
                        s.art.queue.push_back((url.clone(), target));
                    }
                    if let Some(handle) = s.handle() {
                        s.art.pump(&handle);
                    }
                });
            })
            .is_err()
            {
                self.in_flight = self.in_flight.saturating_sub(1);
                self.pending.remove(&key);
            }
        }
    }

    fn evict(&mut self) {
        while self.images.len() > MAX_IMAGES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.images.remove(&oldest);
            self.sizes.remove(&oldest);
        }
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.images.clear();
        self.pending.clear();
        self.sizes.clear();
        self.targets.clear();
        self.order.clear();
        self.queue.clear();
        self.in_flight = 0;
    }

    /// Debug scenes: decode cached art synchronously so headless snapshots are
    /// deterministic and complete on frame 0.
    #[cfg(debug_assertions)]
    pub fn preload_cached(&mut self, url: &str, size_pt: f32) {
        if url.is_empty()
            || (self.images.get(url).is_some_and(|img| img.is_ready())
                && self.sizes.get(url).copied().unwrap_or(0.0) >= size_pt)
        {
            return;
        }
        let Some(bytes) = store::read_art(url) else {
            return;
        };
        if !valid_raster(&bytes) {
            return;
        }
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let img = cache.load_scaled(bytes, size_pt, 2.0);
        if img.wait().is_err() {
            return;
        }
        if !self.images.contains_key(url) {
            self.order.push_back(url.to_string());
        }
        self.images.insert(url.to_string(), img);
        self.sizes.insert(url.to_string(), size_pt);
    }
}

const MAX_ART_BYTES: u64 = 12 * 1024 * 1024;

/// Art URLs come from Spotify metadata: allow only HTTPS Spotify-hosted
/// hostnames (no localhost/IP literals or arbitrary hosts, so bad metadata
/// can't probe the local network or other services).
fn art_url_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    // Reject characters a URL parser would fold into the authority/path
    // boundary. Backslashes are treated as '/' for special schemes.
    if rest.is_empty()
        || rest
            .bytes()
            .any(|b| b.is_ascii_control() || b == b' ' || b == b'\\')
    {
        return false;
    }
    // The authority ends at the first path slash. Query/fragment markers
    // before it (or userinfo) are not valid Spotify CDN URLs: reject rather
    // than parse past them and accidentally trust a suffix after '@'.
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('?')
        || authority.contains('#')
        || authority.contains('[')
        || authority.contains(']')
    {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((host, "443")) => host,
        Some(_) => return false,
        None => authority,
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<std::net::IpAddr>().is_ok()
    {
        return false;
    }
    let valid_labels = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    if !valid_labels {
        return false;
    }
    ["scdn.co", "spotifycdn.com", "spotify.com", "spotify.net"]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn valid_raster(bytes: &[u8]) -> bool {
    rune::probe_raster(bytes, rune::ImageLimits::new()).is_ok()
}

fn fetch_bytes(url: &str, clear_gen: u64) -> Option<Vec<u8>> {
    if let Some(bytes) = store::read_art(url)
        && valid_raster(&bytes)
    {
        return Some(bytes);
    }
    if !art_url_allowed(url) {
        return None;
    }
    let agent = crate::api::shared_http_agent();
    let resp = agent.get(url).call().ok()?;
    if resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .is_some_and(|n| n > MAX_ART_BYTES)
    {
        return None;
    }
    let mut bytes = Vec::new();
    use std::io::Read as _;
    resp.into_reader()
        .take(MAX_ART_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_ART_BYTES || !valid_raster(&bytes) {
        return None;
    }
    if store::clear_generation() == clear_gen {
        store::write_art(url, &bytes, clear_gen);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::art_url_allowed;

    #[test]
    fn art_hosts_are_spotify_only() {
        assert!(art_url_allowed("https://i.scdn.co/image/abc"));
        assert!(art_url_allowed("https://mosaic.scdn.co/640/abc"));
        assert!(art_url_allowed(
            "https://image-cdn-ak.spotifycdn.com/image/abc"
        ));
        assert!(art_url_allowed("https://open.spotify.com/image/abc"));
        assert!(art_url_allowed("https://i.scdn.co:443/image/abc"));
        assert!(art_url_allowed("https://I.SCDN.CO/image/abc"));
        assert!(!art_url_allowed("http://i.scdn.co/image/abc"));
        assert!(!art_url_allowed("https://example.com/a.jpg"));
        assert!(!art_url_allowed("https://scdn.co.evil.test/a.jpg"));
        assert!(!art_url_allowed("https://127.0.0.1/a.jpg"));
        assert!(!art_url_allowed("https://localhost/a.jpg"));
        assert!(!art_url_allowed("https://[::1]/a.jpg"));
    }

    #[test]
    fn art_hosts_reject_authority_bypasses() {
        assert!(!art_url_allowed("https://evil.com?@i.scdn.co/x"));
        assert!(!art_url_allowed("https://evil.com#@i.scdn.co/x"));
        assert!(!art_url_allowed("https://evil.com/@i.scdn.co/x"));
        assert!(!art_url_allowed("https://user@i.scdn.co/x"));
        assert!(!art_url_allowed("https://evil.com@i.scdn.co/x"));
        assert!(!art_url_allowed("https://i.scdn.co@evil.com/x"));
        assert!(!art_url_allowed("https://i.scdn.co:8443/x"));
        assert!(!art_url_allowed("https://i..scdn.co/x"));
        assert!(!art_url_allowed("https://.scdn.co/x"));
        assert!(!art_url_allowed("https://i.scdn.co./x"));
        assert!(!art_url_allowed("https://i.scdn.co\\@evil.com/x"));
        assert!(!art_url_allowed("https://i.scdn.co\n/x"));
        assert!(!art_url_allowed("https://i.scdn.co?x"));
    }
}
