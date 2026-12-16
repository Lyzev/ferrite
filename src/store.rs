//! Persistence: settings.json in the platform config dir (atomic write), the Spotify
//! refresh token in the OS credential store (file fallback where no keyring exists),
//! and Ferrite's cache dir. Nothing secret ever lands in settings.json.

use crate::eq::{CustomPreset, EqSettings};
use rand::RngCore;
use rune::credentials::{CredentialError, Credentials};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SERVICE: &str = "dev.ferrite.spotify";
const ACCOUNT: &str = "refresh";

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default = "default_device_name")]
    pub device_name: String,
    #[serde(default)]
    pub force_dark: bool,
    /// Persistent Spotify Connect device id (stable across launches so phones remember us).
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default = "default_bitrate")]
    pub bitrate: u32,
    #[serde(default = "default_true")]
    pub gapless: bool,
    #[serde(default)]
    pub normalisation: bool,
    /// "auto" | "track" | "album" (librespot NormalisationType).
    #[serde(default = "default_normalisation_type")]
    pub normalisation_type: String,
    /// dB offset added to Spotify's per-track normalization gain.
    #[serde(default)]
    pub normalisation_pregain_db: f64,
    #[serde(default)]
    pub eq: EqSettings,
    #[serde(default)]
    pub custom_presets: Vec<CustomPreset>,
    /// Cached /me profile so later logins skip the profile endpoint entirely
    /// (it has its own small quota bucket and 429s long before others do).
    #[serde(default)]
    pub profile_name: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    /// Ferrite-local pinned playlist ids, newest pin first. (Spotify's Web API
    /// does not expose the official client's pin state.)
    #[serde(default)]
    pub pinned_playlists: Vec<String>,
    #[serde(default = "default_lyrics_width")]
    pub lyrics_width: f32,
    #[serde(default = "default_true")]
    pub lyrics_blur_backdrop: bool,
    #[serde(default = "default_true")]
    pub lyrics_show_cover: bool,
    #[serde(default = "default_true")]
    pub lyrics_glow_active: bool,
    #[serde(default = "default_true")]
    pub lyrics_animate_active: bool,
    /// Last top-level browsing page, restored on the next launch.
    #[serde(default = "default_last_page")]
    pub last_page: String,
}

fn default_device_name() -> String {
    "Ferrite".to_string()
}

fn default_volume() -> f32 {
    0.8
}

fn default_bitrate() -> u32 {
    320
}

fn default_true() -> bool {
    true
}

fn default_normalisation_type() -> String {
    "auto".to_string()
}

fn default_lyrics_width() -> f32 {
    300.0
}

fn default_last_page() -> String {
    "home".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            client_id: None,
            device_name: default_device_name(),
            force_dark: false,
            device_id: None,
            volume: default_volume(),
            bitrate: default_bitrate(),
            gapless: true,
            normalisation: false,
            normalisation_type: default_normalisation_type(),
            normalisation_pregain_db: 0.0,
            eq: EqSettings::default(),
            custom_presets: Vec::new(),
            profile_name: None,
            profile_id: None,
            pinned_playlists: Vec::new(),
            lyrics_width: default_lyrics_width(),
            lyrics_blur_backdrop: true,
            lyrics_show_cover: true,
            lyrics_glow_active: true,
            lyrics_animate_active: true,
            last_page: default_last_page(),
        }
    }
}

/// Returns the persisted device id, generating + saving a fresh UUIDv4 if absent.
pub fn ensure_device_id(settings: &mut Settings) -> String {
    if let Some(id) = &settings.device_id {
        return id.clone();
    }
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let id = format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    );
    settings.device_id = Some(id.clone());
    save_settings(settings);
    id
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ferrite")
}

fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

pub fn load_settings() -> Settings {
    let path = settings_path();
    let mut settings: Settings = match std::fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str(&raw) {
            Ok(parsed) => parsed,
            Err(_) => {
                // Keep the unreadable file for recovery instead of overwriting it
                // with defaults on the next save.
                let backup = path.with_extension("json.corrupt");
                let _ = std::fs::rename(&path, &backup);
                eprintln!(
                    "ferrite: settings.json was unreadable; preserved as {}",
                    backup.display()
                );
                Settings::default()
            }
        },
        Err(_) => Settings::default(),
    };
    // Normalize hand-edited values so the UI and player agree on what's set.
    if !matches!(
        settings.normalisation_type.as_str(),
        "auto" | "track" | "album"
    ) {
        settings.normalisation_type = default_normalisation_type();
    }
    settings.normalisation_pregain_db = if settings.normalisation_pregain_db.is_finite() {
        settings.normalisation_pregain_db.clamp(-12.0, 12.0)
    } else {
        0.0
    };
    settings.volume = if settings.volume.is_finite() {
        settings.volume.clamp(0.0, 1.0)
    } else {
        default_volume()
    };
    if !matches!(settings.bitrate, 96 | 160 | 320) {
        settings.bitrate = default_bitrate();
    }
    if settings.device_name.trim().is_empty() {
        settings.device_name = default_device_name();
    }
    settings.lyrics_width = if settings.lyrics_width.is_finite() {
        settings.lyrics_width.clamp(240.0, 640.0)
    } else {
        default_lyrics_width()
    };
    settings.eq = settings.eq.sanitized();
    settings.custom_presets = settings
        .custom_presets
        .into_iter()
        .map(CustomPreset::sanitized)
        .filter(|p| !p.name.trim().is_empty())
        .collect();
    settings
}

#[cfg(unix)]
fn ensure_config_dir(dir: &std::path::Path) {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let _ = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir);
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn ensure_config_dir(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
}

pub fn save_settings(settings: &Settings) {
    let dir = config_dir();
    ensure_config_dir(&dir);
    let tmp = dir.join("settings.json.tmp");
    if let Ok(raw) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(&tmp, raw);
        let _ = std::fs::rename(&tmp, settings_path());
    }
}

/// Refresh-token file, used only when the platform has no credential store
/// (e.g. a Linux desktop with no Secret Service provider running).
fn token_path() -> PathBuf {
    config_dir().join("token.json")
}

fn encode_token(client_id: &str, refresh: &str) -> Vec<u8> {
    format!("{client_id}\n{refresh}").into_bytes()
}

fn decode_token(bytes: &[u8]) -> Option<(String, String)> {
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    let (client_id, refresh) = text.split_once('\n')?;
    Some((client_id.to_string(), refresh.trim().to_string()))
}

/// Serializes every credential mutation (login save, token-refresh save,
/// sign-out clear) and generations writes: clearing bumps the generation so a
/// delayed save from a previous session can never resurrect a signed-out
/// credential or overwrite a newer account's token.
static TOKEN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static TOKEN_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Bumped ONLY by clear_refresh_token (sign-out). Login saves key off this so a
/// background refresh-save bumping TOKEN_GEN can't stale-out an explicit login.
static CLEAR_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn token_generation() -> u64 {
    let _guard = TOKEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    TOKEN_GEN.load(std::sync::atomic::Ordering::SeqCst)
}

pub fn clear_generation() -> u64 {
    CLEAR_GEN.load(std::sync::atomic::Ordering::SeqCst)
}

/// Login-path save: valid iff no sign-out clear happened since `clear_gen` was
/// captured; successful writes bump TOKEN_GEN like any other save.
pub fn save_refresh_token_clear_gen(client_id: &str, refresh: &str, clear_gen: u64) -> SaveOutcome {
    let _guard = TOKEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if clear_gen != CLEAR_GEN.load(std::sync::atomic::Ordering::SeqCst) {
        return SaveOutcome::Stale;
    }
    if save_refresh_token_locked(client_id, refresh) {
        let new_gen = TOKEN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        SaveOutcome::Saved(new_gen)
    } else {
        SaveOutcome::Failed
    }
}

/// Outcome of a generation-guarded credential save.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    /// Written; carries the NEW generation the writer must adopt.
    Saved(u64),
    /// A clear/other save already invalidated this writer -- silently skip.
    Stale,
    /// The write itself failed (keyring error); the credential is not stored.
    Failed,
}

pub fn save_refresh_token_gen(client_id: &str, refresh: &str, generation: u64) -> SaveOutcome {
    let _guard = TOKEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if generation != TOKEN_GEN.load(std::sync::atomic::Ordering::SeqCst) {
        return SaveOutcome::Stale;
    }
    if save_refresh_token_locked(client_id, refresh) {
        let new_gen = TOKEN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        SaveOutcome::Saved(new_gen)
    } else {
        SaveOutcome::Failed
    }
}

fn save_refresh_token_locked(client_id: &str, refresh: &str) -> bool {
    let secret = encode_token(client_id, refresh);
    match Credentials::system().write(SERVICE, ACCOUNT, &secret) {
        Ok(()) => true,
        Err(CredentialError::Unsupported) => {
            let path = token_path();
            match write_token_file(&path, &secret) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("ferrite: could not save refresh token file: {e}");
                    false
                }
            }
        }
        Err(e) => {
            eprintln!("ferrite: could not save refresh token: {e}");
            false
        }
    }
}

pub fn load_refresh_token() -> Option<(String, String)> {
    match Credentials::system().read(SERVICE) {
        Ok(Some(cred)) => decode_token(cred.secret()),
        // No stored credential (or no store at all): fall back to the file copy.
        Ok(None) | Err(CredentialError::Unsupported) => std::fs::read(token_path())
            .ok()
            .and_then(|b| decode_token(&b)),
        Err(e) => {
            eprintln!("ferrite: could not read refresh token: {e}");
            None
        }
    }
}

pub fn clear_refresh_token() {
    let _guard = TOKEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    TOKEN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    CLEAR_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let _ = Credentials::system().delete(SERVICE);
    let _ = std::fs::remove_file(token_path());
}

#[cfg(unix)]
fn write_token_file(path: &std::path::Path, secret: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        ensure_config_dir(dir);
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(secret)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[cfg(not(unix))]
fn write_token_file(path: &std::path::Path, secret: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        ensure_config_dir(dir);
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, secret)?;
    std::fs::rename(&tmp, path)
}

/// A library list persisted to disk (stale-while-revalidate): Personal-tier endpoint
/// quotas are small and exhausting one must degrade to last-known data, not empty pages.
#[derive(Serialize, Deserialize)]
pub struct CachedList<T> {
    pub saved_at: u64,
    pub total: u32,
    pub items: Vec<T>,
    /// Liked Songs only: server offset the items were fetched up to (0 elsewhere).
    #[serde(default)]
    pub server_offset: u32,
    /// Liked Songs only: acked likes not yet present in `items` (snap total).
    #[serde(default)]
    pub unlisted: Vec<String>,
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cached_path(name: &str) -> PathBuf {
    cache_dir().join(format!("{name}.json"))
}

pub fn load_cached<T: serde::de::DeserializeOwned>(name: &str) -> Option<CachedList<T>> {
    let raw = std::fs::read_to_string(cached_path(name)).ok()?;
    serde_json::from_str(&raw).ok()
}

static CACHE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serialize-and-write a cached list from borrowed parts (no item clones).
/// Field order matches `CachedList`, so the on-disk JSON is unchanged.
pub fn save_cached_slice<T: Serialize>(
    name: &str,
    total: u32,
    items: &[T],
    server_offset: u32,
    unlisted: &[String],
) {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    save_cached_slice_unlocked(name, total, items, server_offset, unlisted);
}

/// Off-thread writer save: skip if a sign-out cleared credentials since the
/// message was enqueued (prevents a stale queued Liked save resurrecting data).
pub fn save_cached_slice_if_current<T: Serialize>(
    name: &str,
    total: u32,
    items: &[T],
    server_offset: u32,
    unlisted: &[String],
    clear_gen: u64,
) {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if clear_generation() != clear_gen {
        return;
    }
    save_cached_slice_unlocked(name, total, items, server_offset, unlisted);
}

fn save_cached_slice_unlocked<T: Serialize>(
    name: &str,
    total: u32,
    items: &[T],
    server_offset: u32,
    unlisted: &[String],
) {
    #[derive(Serialize)]
    struct CachedListRef<'a, T: Serialize> {
        saved_at: u64,
        total: u32,
        items: &'a [T],
        server_offset: u32,
        unlisted: &'a [String],
    }
    let dir = cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    let list = CachedListRef {
        saved_at: now_unix(),
        total,
        items,
        server_offset,
        unlisted,
    };
    if let Ok(raw) = serde_json::to_string(&list) {
        let tmp = dir.join(format!("{name}.json.tmp"));
        let _ = std::fs::write(&tmp, raw);
        let _ = std::fs::rename(tmp, cached_path(name));
    }
}

pub fn load_json_cache<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    let raw = std::fs::read_to_string(cached_path(name)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_json_cache<T: Serialize>(name: &str, value: &T) {
    let dir = cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(raw) = serde_json::to_string(value) {
        let tmp = dir.join(format!("{name}.json.tmp"));
        let _ = std::fs::write(&tmp, raw);
        let _ = std::fs::rename(tmp, cached_path(name));
    }
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from(".cache"))
        .join("ferrite")
}

/// Remove all cached account data (library lists, detail pages, art, and
/// librespot playback credentials/audio). Used on sign-out.
pub fn clear_cache() {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(cache_dir());
}

/// Remove one named JSON cache entry (e.g. the saved playback session).
pub fn delete_json_cache(name: &str) {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_file(cached_path(name));
}

/// Whether librespot already has cached playback credentials, so restoring a
/// paused local session cannot unexpectedly open the OAuth browser prompt.
pub fn local_credentials_present() -> bool {
    cache_dir()
        .join("librespot")
        .join("credentials.json")
        .is_file()
}

#[derive(Clone, Copy)]
struct CacheLimits {
    lyrics_max_files: usize,
    lyrics_max_age_secs: u64,
    detail_max_files: usize,
    detail_max_age_secs: u64,
    img_max_bytes: u64,
    img_max_age_secs: u64,
}

const CACHE_LIMITS: CacheLimits = CacheLimits {
    lyrics_max_files: 2000,
    // Expired lyrics stay usable as an offline fallback for a while, then go.
    lyrics_max_age_secs: 90 * 24 * 60 * 60,
    detail_max_files: 300,
    detail_max_age_secs: 90 * 24 * 60 * 60,
    img_max_bytes: 64 * 1024 * 1024,
    img_max_age_secs: 180 * 24 * 60 * 60,
};

/// Bound on-disk cache growth: drop old/excess lyrics and detail JSON plus
/// least-recently-written album art. Never touches librespot's own cache.
pub fn prune_cache() {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    prune_cache_dir(&cache_dir(), now_unix(), CACHE_LIMITS);
}

fn mtime_unix(modified: std::time::SystemTime) -> u64 {
    modified
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn prune_prefixed_files(dir: &Path, prefix: &str, now: u64, max_age_secs: u64, max_files: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut kept: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(prefix) || !name.ends_with(".json") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        if now.saturating_sub(mtime_unix(modified)) > max_age_secs {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        kept.push((modified, path));
    }
    if kept.len() > max_files {
        kept.sort_by_key(|(modified, _)| *modified);
        let excess = kept.len() - max_files;
        for (_, path) in kept.into_iter().take(excess) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn prune_images(dir: &Path, now: u64, max_bytes: u64, max_age_secs: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut kept: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("bin") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        if now.saturating_sub(mtime_unix(modified)) > max_age_secs {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        kept.push((modified, meta.len(), path));
    }
    let mut total: u64 = kept.iter().map(|(_, len, _)| *len).sum();
    if total > max_bytes {
        kept.sort_by_key(|(modified, _, _)| *modified);
        for (_, len, path) in kept {
            if total <= max_bytes {
                break;
            }
            let _ = std::fs::remove_file(path);
            total = total.saturating_sub(len);
        }
    }
}

fn prune_cache_dir(dir: &Path, now: u64, limits: CacheLimits) {
    prune_prefixed_files(
        dir,
        "lyrics-",
        now,
        limits.lyrics_max_age_secs,
        limits.lyrics_max_files,
    );
    prune_prefixed_files(
        dir,
        "detail-",
        now,
        limits.detail_max_age_secs,
        limits.detail_max_files,
    );
    prune_images(
        &dir.join("img"),
        now,
        limits.img_max_bytes,
        limits.img_max_age_secs,
    );
}

/// Raw album-art bytes keyed by a stable FNV-1a hash of the URL (decode stays in img.rs;
/// the cache stores exactly what the CDN sent).
fn art_path(url: &str) -> PathBuf {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in url.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    cache_dir().join("img").join(format!("{hash:016x}.bin"))
}

pub fn read_art(url: &str) -> Option<Vec<u8>> {
    std::fs::read(art_path(url)).ok()
}

pub fn write_art(url: &str, bytes: &[u8]) {
    let path = art_path(url);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("bin.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn token_file_is_private_and_atomic() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ferrite-token-test-{}", std::process::id()));
        let path = dir.join("token.json");
        write_token_file(&path, b"client\nrefresh").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"client\nrefresh");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_at(path: &Path, bytes: &[u8], when: std::time::SystemTime) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[test]
    fn cache_prune_bounds_old_and_excess_files_without_touching_librespot() {
        let base = std::env::temp_dir().join(format!("ferrite-cache-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let now = 1_800_000_000u64;
        let age = |days: u64| {
            std::time::UNIX_EPOCH
                + std::time::Duration::from_secs(now.saturating_sub(days * 24 * 60 * 60))
        };
        let limits = CacheLimits {
            lyrics_max_files: 2,
            lyrics_max_age_secs: 90 * 24 * 60 * 60,
            detail_max_files: 1,
            detail_max_age_secs: 90 * 24 * 60 * 60,
            img_max_bytes: 10,
            img_max_age_secs: 180 * 24 * 60 * 60,
        };
        write_at(&base.join("lyrics-old.json"), b"x", age(100));
        write_at(&base.join("lyrics-a.json"), b"x", age(3));
        write_at(&base.join("lyrics-b.json"), b"x", age(2));
        write_at(&base.join("lyrics-c.json"), b"x", age(1));
        write_at(&base.join("detail-old.json"), b"x", age(100));
        write_at(&base.join("detail-a.json"), b"x", age(2));
        write_at(&base.join("detail-b.json"), b"x", age(1));
        write_at(&base.join("img/old.bin"), &[0u8; 4], age(200));
        write_at(&base.join("img/a.bin"), &[0u8; 4], age(3));
        write_at(&base.join("img/b.bin"), &[0u8; 4], age(2));
        write_at(&base.join("img/c.bin"), &[0u8; 4], age(1));
        write_at(&base.join("librespot/credentials.json"), b"{}", age(500));
        write_at(&base.join("playback-session.json"), b"{}", age(500));

        prune_cache_dir(&base, now, limits);

        assert!(!base.join("lyrics-old.json").exists());
        assert!(!base.join("lyrics-a.json").exists());
        assert!(base.join("lyrics-b.json").exists());
        assert!(base.join("lyrics-c.json").exists());
        assert!(!base.join("detail-old.json").exists());
        assert!(!base.join("detail-a.json").exists());
        assert!(base.join("detail-b.json").exists());
        assert!(!base.join("img/old.bin").exists());
        assert!(!base.join("img/a.bin").exists());
        assert!(base.join("img/b.bin").exists());
        assert!(base.join("img/c.bin").exists());
        assert!(base.join("librespot/credentials.json").exists());
        assert!(base.join("playback-session.json").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
