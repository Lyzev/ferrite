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
    order: VecDeque<String>,
    cache: Option<rune::ImageCache>,
}

const MAX_IMAGES: usize = 240;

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

    /// Queue a fetch for `url` decoded at `size_pt` points. No-op if present/pending.
    pub fn request(&mut self, url: &str, size_pt: f32, handle: &AppHandle<State>) {
        if url.is_empty() || self.images.contains_key(url) || !self.pending.insert(url.to_string())
        {
            return;
        }
        let url = url.to_string();
        let handle = handle.clone();
        let _ = rune::task::spawn("ferrite-art", move || {
            let bytes = fetch_bytes(&url);
            handle.update(move |s, _tx| {
                s.art.pending.remove(&url);
                if let (Some(bytes), Some(cache)) = (bytes, s.art.cache.as_ref()) {
                    let img = cache.load_scaled(bytes, size_pt, 2.0);
                    s.art.order.push_back(url.clone());
                    s.art.images.insert(url, img);
                    s.art.evict();
                }
            });
        });
    }

    fn evict(&mut self) {
        while self.images.len() > MAX_IMAGES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.images.remove(&oldest);
        }
    }

    pub fn clear(&mut self) {
        self.images.clear();
        self.pending.clear();
        self.order.clear();
    }
}

const MAX_ART_BYTES: u64 = 12 * 1024 * 1024;

/// Art URLs come from Spotify metadata: allow only HTTPS hostnames (no
/// localhost/IP literals, so bad metadata can't probe the local network).
fn art_url_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    !host.is_empty()
        && host != "localhost"
        && !host.ends_with(".localhost")
        && host.parse::<std::net::IpAddr>().is_err()
}

fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    if let Some(bytes) = store::read_art(url) {
        return Some(bytes);
    }
    if !art_url_allowed(url) {
        return None;
    }
    let agent = crate::api::http_agent();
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
    if bytes.is_empty() || bytes.len() as u64 > MAX_ART_BYTES {
        return None;
    }
    store::write_art(url, &bytes);
    Some(bytes)
}
