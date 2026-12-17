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

    struct Prng(u64);

    impl Prng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: u32) -> u32 {
            (self.next() % u64::from(n)) as u32
        }
    }

    #[test]
    fn art_hosts_enforce_scheme_port_label_and_path_rules() {
        let label63 = "a".repeat(63);
        let label64 = "a".repeat(64);
        assert!(art_url_allowed(&format!("https://{label63}.scdn.co/x")));
        assert!(!art_url_allowed(&format!("https://{label64}.scdn.co/x")));

        for good in [
            "https://scdn.co/x",
            "https://spotifycdn.com/x",
            "https://spotify.com/x",
            "https://spotify.net/x",
            "https://a.b.scdn.co/x",
            "https://I.SCDN.CO:443/x",
            "https://i.scdn.co:443",
            "https://image-cdn-ak.spotifycdn.com/x",
            "https://123.scdn.co/x",
            "https://i.scdn.co/image/a.jpg?size=large#frag",
            "https://i.scdn.co/image/user@host",
            "https://i.scdn.co/a/b?x=1",
        ] {
            assert!(art_url_allowed(good), "should allow {good:?}");
        }

        let cyrillic_o = "sp\u{043e}tify.com";
        let bad = [
            "",
            "not a url",
            "https://",
            "https:///x",
            "https://?x",
            "http://i.scdn.co/x",
            "HTTPS://i.scdn.co/x",
            "https:/i.scdn.co/x",
            "https:i.scdn.co/x",
            "//i.scdn.co/x",
            " https://i.scdn.co/x",
            "https://i.scdn.co:80/x",
            "https://i.scdn.co:4433/x",
            "https://i.scdn.co:0443/x",
            "https://i.scdn.co:/x",
            "https://i.scdn.co:443:443/x",
            "https://i.scdn.co:443.evil/x",
            "https://:443/x",
            "https://localhost/x",
            "https://LOCALHOST/x",
            "https://foo.localhost/x",
            "https://localhost./x",
            "https://127.0.0.1/x",
            "https://0.0.0.0/x",
            "https://169.254.169.254/x",
            "https://[::1]/x",
            "https://::1/x",
            "https://scdn.co.evil.com/x",
            "https://evilscdn.co/x",
            "https://i.scdn.co.evil/x",
            "https://i.scdn.co./x",
            "https://.scdn.co/x",
            "https://i..scdn.co/x",
            "https://i.scdn.co%2f.evil/x",
            "https://i.scdn.co%40evil/x",
            "https://i.scdn.co%00.evil/x",
            "https://-i.scdn.co/x",
            "https://i-.scdn.co/x",
            "https://i.-scdn.co/x",
            "https://i.scdn.co,/x",
            "https://user@i.scdn.co/x",
            "https://user:pass@i.scdn.co/x",
            "https://i.scdn.co@evil.com/x",
            "https://i.scdn.co?x",
            "https://i.scdn.co#x",
            "https://i.scdn.co:443?x",
            "https://i.scdn.co:443#x",
            "https://i.scdn.co\\@evil.com/x",
            "https://i.scdn.co/a\\b",
            "https://i.scdn.co/a b",
            "https://i.scdn.co/a\tb",
            "https://i.scdn.co/a\nb",
            "https://i.scdn.co/a\0b",
            "https://i.scdn.co/a\u{7f}b",
            "https://[i.scdn.co]/x",
            "https://i.scdn.co[:443]/x",
            cyrillic_o,
            "https://i.scdn.co\u{3002}evil/x",
            "https://i.scdn.co\u{200b}.evil/x",
        ];
        for url in bad {
            assert!(!art_url_allowed(url), "should reject {url:?}");
        }
    }

    #[test]
    fn art_hosts_reject_randomized_adversarial_mutations() {
        let mut rng = Prng(0xdead_beef_cafe_f00d);
        let valid_bases = [
            "https://i.scdn.co/image/abc",
            "https://mosaic.scdn.co/640/abc",
            "https://image-cdn-ak.spotifycdn.com/image/abc",
            "https://open.spotify.com/image/abc",
            "https://scdn.co/x",
            "https://a.b.spotify.net:443/x?y=1",
        ];
        for base in valid_bases {
            assert!(art_url_allowed(base), "base {base}");
            let rest = base.strip_prefix("https://").unwrap();
            let authority = rest.split('/').next().unwrap();
            let suffix = &rest[authority.len()..];
            let host = authority
                .split_once(':')
                .map(|(h, _)| h)
                .unwrap_or(authority);
            let mutations = [
                format!("http://{rest}"),
                format!("HTTPS://{rest}"),
                format!("https://evil.com@{rest}"),
                format!("https://{host}@evil.com{suffix}"),
                format!("https://{host}:8443{suffix}"),
                format!("https://{host}:443@evil.com{suffix}"),
                format!("https://{host}.evil.com{suffix}"),
                format!("https://{host}\\@evil.com{suffix}"),
                format!("https://{host}%2f.evil.com{suffix}"),
                format!("https://{host}\n{suffix}"),
                format!("https://{host}[{suffix}"),
                format!(" https://{rest}"),
            ];
            for mutation in mutations {
                assert!(
                    !art_url_allowed(&mutation),
                    "accepted mutation {mutation:?} of {base}"
                );
            }
        }

        let domains = ["scdn.co", "spotifycdn.com", "spotify.com", "spotify.net"];
        for _ in 0..200 {
            let mut labels = Vec::new();
            for _ in 0..rng.below(3) {
                let len = 1 + rng.below(10) as usize;
                let mut label = String::new();
                for i in 0..len {
                    let ch = if i == 0 || i + 1 == len {
                        (b'a' + rng.below(26) as u8) as char
                    } else {
                        let c = rng.below(37);
                        if c < 26 {
                            (b'a' + c as u8) as char
                        } else if c < 36 {
                            (b'0' + (c - 26) as u8) as char
                        } else {
                            '-'
                        }
                    };
                    label.push(ch);
                }
                if rng.below(2) == 0 {
                    label = label.to_ascii_uppercase();
                }
                labels.push(label);
            }
            labels.push(domains[rng.below(domains.len() as u32) as usize].to_string());
            let mut host = labels.join(".");
            if rng.below(3) == 0 {
                host = host.to_ascii_uppercase();
            }
            let port = if rng.below(2) == 0 { "" } else { ":443" };
            let path = if rng.below(2) == 0 {
                "/image/abc.jpg".to_string()
            } else {
                format!("/img/{}?x=1#f", rng.below(1000))
            };
            let url = format!("https://{host}{port}{path}");
            assert!(art_url_allowed(&url), "should allow generated {url}");
        }

        for _ in 0..200 {
            let len = 1 + rng.below(10) as usize;
            let label: String = (0..len)
                .map(|_| (b'a' + rng.below(26) as u8) as char)
                .collect();
            let domain = domains[rng.below(domains.len() as u32) as usize];
            let bad_host = match rng.below(6) {
                0 => format!("{label}.example.com"),
                1 => format!("{domain}.evil.com"),
                2 => format!("{label}..{domain}"),
                3 => format!("-{label}.{domain}"),
                4 => format!("{label}-.{domain}"),
                _ => format!("{}.{domain}", "a".repeat(64)),
            };
            let url = format!("https://{bad_host}/image");
            assert!(!art_url_allowed(&url), "should reject generated {url}");
        }

        let alphabet: Vec<char> = "abcXYZ012.-_:@?#[]/\\% \t\n\u{e9}\u{3002}"
            .chars()
            .collect();
        for _ in 0..500 {
            let mut s = String::new();
            if rng.below(2) == 0 {
                s.push_str("https://");
            }
            for _ in 0..rng.below(50) {
                s.push(alphabet[rng.below(alphabet.len() as u32) as usize]);
            }
            if !art_url_allowed(&s) {
                continue;
            }
            assert!(s.starts_with("https://"));
            assert!(
                !s.bytes()
                    .any(|b| b.is_ascii_control() || b == b' ' || b == b'\\')
            );
            let rest = &s["https://".len()..];
            let authority = rest.split('/').next().unwrap();
            assert!(!authority.is_empty());
            assert!(
                !authority.contains('@')
                    && !authority.contains('?')
                    && !authority.contains('#')
                    && !authority.contains('[')
                    && !authority.contains(']')
            );
            let host = if let Some((host, port)) = authority.split_once(':') {
                assert_eq!(port, "443");
                host
            } else {
                authority
            };
            let host = host.to_ascii_lowercase();
            assert!(!host.is_empty());
            assert_ne!(host, "localhost");
            assert!(!host.ends_with(".localhost"));
            assert!(host.parse::<std::net::IpAddr>().is_err());
            assert!(host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }));
            assert!(
                domains
                    .iter()
                    .any(|domain| { host == *domain || host.ends_with(&format!(".{domain}")) })
            );
        }
    }
}
