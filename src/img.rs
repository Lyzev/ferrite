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
}

fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    if let Some(bytes) = store::read_art(url) {
        return Some(bytes);
    }
    let agent = crate::api::http_agent();
    let resp = agent.get(url).call().ok()?;
    let mut bytes = Vec::new();
    use std::io::Read as _;
    resp.into_reader().read_to_end(&mut bytes).ok()?;
    store::write_art(url, &bytes);
    Some(bytes)
}
