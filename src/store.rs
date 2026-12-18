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
const RELAUNCH_NORMAL_MARKER: &str = ".next-launch-normal";

/// How Ferrite should appear when launched automatically at login.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartupMode {
    #[default]
    Normal,
    Minimized,
    Background,
}

impl StartupMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Minimized => "minimized",
            Self::Background => "background",
        }
    }

    pub fn from_stored(value: &str) -> Self {
        match value {
            "minimized" => Self::Minimized,
            "background" => Self::Background,
            _ => Self::Normal,
        }
    }

    /// Flag written into the OS login item so manual launches always open normally.
    pub const fn login_arg(self) -> Option<&'static str> {
        match self {
            Self::Normal => None,
            Self::Minimized => Some("--minimized"),
            Self::Background => Some("--background"),
        }
    }

    pub fn from_args<I>(args: I) -> Self
    where
        I: IntoIterator<Item = std::ffi::OsString>,
    {
        let mut mode = Self::Normal;
        for arg in args {
            match arg.to_str() {
                Some("--minimized") => mode = Self::Minimized,
                Some("--background") => mode = Self::Background,
                _ => {}
            }
        }
        mode
    }

    pub fn from_process_args() -> Self {
        Self::from_args(std::env::args_os().skip(1))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default = "default_device_name")]
    pub device_name: String,
    #[serde(default)]
    pub force_dark: bool,
    /// Open the window full screen (borderless on Windows/Linux) on launch.
    #[serde(default)]
    pub fullscreen: bool,
    /// Frameless window that still supports dragging and resizing.
    #[serde(default)]
    pub borderless: bool,
    /// Register Ferrite to start automatically at login / system startup.
    #[serde(default)]
    pub launch_at_login: bool,
    /// How Ferrite starts when launched at login: "normal" | "minimized" | "background".
    #[serde(default = "default_startup_mode")]
    pub startup_mode: String,
    /// Keep Ferrite running in the system tray when the window is closed.
    #[serde(default)]
    pub run_in_background: bool,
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
    #[serde(default, deserialize_with = "crate::eq::de_custom_presets")]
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
    /// Always keep the active synced lyric line vertically centered instead
    /// of only scrolling when it leaves the viewport.
    #[serde(default)]
    pub lyrics_center_active: bool,
    /// Smoothly animate the full-window lyrics stage when the song changes.
    #[serde(default = "default_true")]
    pub lyrics_track_transition: bool,
    /// Full-window song transition style: "fade", "slide", or "blur".
    #[serde(default = "default_lyrics_transition_style")]
    pub lyrics_track_transition_style: String,
    /// Full-window song transition duration in milliseconds.
    #[serde(default = "default_lyrics_transition_ms")]
    pub lyrics_track_transition_ms: u32,
    /// Last top-level browsing page, restored on the next launch.
    #[serde(default = "default_last_page")]
    pub last_page: String,
    /// Default lyric delay in milliseconds (positive shows lines later).
    #[serde(default)]
    pub lyrics_offset_ms: i32,
    /// Per-track lyric delay overrides keyed by Spotify track id.
    #[serde(default)]
    pub lyrics_track_offsets: std::collections::HashMap<String, i32>,
}

fn default_device_name() -> String {
    "Ferrite".to_string()
}

fn default_startup_mode() -> String {
    StartupMode::Normal.as_str().to_string()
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

fn default_lyrics_transition_style() -> String {
    "fade".to_string()
}

fn default_lyrics_transition_ms() -> u32 {
    450
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            client_id: None,
            device_name: default_device_name(),
            force_dark: false,
            fullscreen: false,
            borderless: false,
            launch_at_login: false,
            startup_mode: default_startup_mode(),
            run_in_background: false,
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
            lyrics_center_active: false,
            lyrics_track_transition: true,
            lyrics_track_transition_style: default_lyrics_transition_style(),
            lyrics_track_transition_ms: default_lyrics_transition_ms(),
            last_page: default_last_page(),
            lyrics_offset_ms: 0,
            lyrics_track_offsets: std::collections::HashMap::new(),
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
    load_settings_from_path(&settings_path())
}

fn load_settings_from_path(path: &Path) -> Settings {
    let mut settings: Settings = match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str(&raw) {
            Ok(parsed) => parsed,
            Err(_) => {
                // Keep the unreadable file for recovery instead of overwriting it
                // with defaults on the next save.
                let backup = path.with_extension("json.corrupt");
                let _ = std::fs::rename(path, &backup);
                eprintln!(
                    "ferrite: settings.json was unreadable; preserved as {}",
                    backup.display()
                );
                Settings::default()
            }
        },
        Err(_) => Settings::default(),
    };
    normalize_settings(&mut settings);
    settings
}

/// Normalize hand-edited values so the UI and player agree on what's set.
fn normalize_settings(settings: &mut Settings) {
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
    settings.startup_mode = StartupMode::from_stored(&settings.startup_mode)
        .as_str()
        .to_string();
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
    if !matches!(
        settings.lyrics_track_transition_style.as_str(),
        "fade" | "slide" | "blur"
    ) {
        settings.lyrics_track_transition_style = default_lyrics_transition_style();
    }
    settings.lyrics_track_transition_ms = settings.lyrics_track_transition_ms.clamp(150, 1500);
    settings.lyrics_offset_ms = settings.lyrics_offset_ms.clamp(-10_000, 10_000);
    settings.lyrics_track_offsets = std::mem::take(&mut settings.lyrics_track_offsets)
        .into_iter()
        .filter_map(|(id, offset)| {
            let offset = offset.clamp(-10_000, 10_000);
            (!id.is_empty() && offset != 0).then_some((id, offset))
        })
        .collect();
    settings.eq = settings.eq.sanitized();
    settings.custom_presets = std::mem::take(&mut settings.custom_presets)
        .into_iter()
        .map(CustomPreset::sanitized)
        .filter(|p| !p.name.trim().is_empty())
        .collect();
}

#[cfg(unix)]
pub(crate) fn ensure_private_dir(dir: &std::path::Path) {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let _ = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir);
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
pub(crate) fn ensure_private_dir(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
}

pub fn save_settings(settings: &Settings) {
    save_settings_to(&config_dir(), settings);
}

fn save_settings_to(dir: &Path, settings: &Settings) {
    ensure_private_dir(dir);
    let tmp = dir.join("settings.json.tmp");
    if let Ok(raw) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(&tmp, raw);
        let _ = std::fs::rename(&tmp, dir.join("settings.json"));
    }
}

/// A relaunch (for example after toggling borderless mode) keeps the process arguments, so
/// ignore a login startup flag once and open the fresh process as a normal window.
pub fn mark_next_launch_normal() {
    let dir = config_dir();
    ensure_private_dir(&dir);
    let _ = std::fs::write(dir.join(RELAUNCH_NORMAL_MARKER), b"1");
}

pub fn take_next_launch_normal() -> bool {
    let path = config_dir().join(RELAUNCH_NORMAL_MARKER);
    if !path.exists() {
        return false;
    }
    let _ = std::fs::remove_file(path);
    true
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
    let text = std::str::from_utf8(bytes).ok()?;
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

/// Shared generation-guarded save under TOKEN_LOCK: `is_current` runs while
/// holding the lock so the generation check and write are atomic.
fn save_refresh_token_if(
    client_id: &str,
    refresh: &str,
    is_current: impl FnOnce() -> bool,
) -> SaveOutcome {
    let _guard = TOKEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !is_current() {
        return SaveOutcome::Stale;
    }
    if save_refresh_token_locked(client_id, refresh) {
        let new_gen = TOKEN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        SaveOutcome::Saved(new_gen)
    } else {
        SaveOutcome::Failed
    }
}

/// Login-path save: valid iff no sign-out clear happened since `clear_gen` was
/// captured; successful writes bump TOKEN_GEN like any other save.
pub fn save_refresh_token_clear_gen(client_id: &str, refresh: &str, clear_gen: u64) -> SaveOutcome {
    save_refresh_token_if(client_id, refresh, || {
        clear_gen == CLEAR_GEN.load(std::sync::atomic::Ordering::SeqCst)
    })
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
    save_refresh_token_if(client_id, refresh, || {
        generation == TOKEN_GEN.load(std::sync::atomic::Ordering::SeqCst)
    })
}

fn save_refresh_token_locked(client_id: &str, refresh: &str) -> bool {
    let secret = encode_token(client_id, refresh);
    match Credentials::system().write(SERVICE, ACCOUNT, &secret) {
        Ok(()) => {
            // A successful keyring write supersedes any legacy no-keyring file.
            let _ = std::fs::remove_file(token_path());
            true
        }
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
        Ok(None) | Err(CredentialError::Unsupported) => load_token_file(&token_path()),
        Err(e) => {
            eprintln!("ferrite: could not read refresh token: {e}");
            None
        }
    }
}

fn load_token_file(path: &Path) -> Option<(String, String)> {
    std::fs::read(path).ok().and_then(|b| decode_token(&b))
}

/// Delete and verify removal from a credential store; retry briefly and fall
/// back to an unreadable empty tombstone if deletion cannot be confirmed.
fn clear_credential_store(credentials: &Credentials) -> bool {
    for attempt in 0..3 {
        match credentials.delete(SERVICE) {
            Ok(_) => match credentials.read(SERVICE) {
                Ok(None) | Err(CredentialError::Unsupported) => return true,
                Ok(Some(_)) => {}
                Err(e) => eprintln!("ferrite: could not verify refresh token deletion: {e}"),
            },
            Err(CredentialError::Unsupported) => return true,
            Err(e) => eprintln!("ferrite: could not delete refresh token: {e}"),
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    match credentials.write(SERVICE, ACCOUNT, b"") {
        Ok(()) => match credentials.read(SERVICE) {
            Ok(None) | Err(CredentialError::Unsupported) => true,
            Ok(Some(cred)) if cred.secret().is_empty() => true,
            Ok(Some(_)) => {
                eprintln!(
                    "ferrite: refresh token could not be deleted or verified in the credential store"
                );
                false
            }
            Err(e) => {
                eprintln!("ferrite: could not verify refresh token revocation: {e}");
                false
            }
        },
        Err(CredentialError::Unsupported) => true,
        Err(e) => {
            eprintln!("ferrite: could not delete or revoke refresh token: {e}");
            false
        }
    }
}

fn remove_token_files(path: &Path) {
    let mut paths = vec![
        path.to_path_buf(),
        path.with_extension("json.tmp"),
        path.with_extension("tmp"),
    ];
    if let Some(dir) = path.parent()
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("token") && name.ends_with(".tmp") {
                paths.push(entry.path());
            }
        }
    }
    paths.sort();
    paths.dedup();
    for path in paths {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!(
                "ferrite: could not remove token file {}: {e}",
                path.display()
            ),
        }
    }
}

pub fn clear_refresh_token() {
    let _guard = TOKEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    TOKEN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    CLEAR_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if !clear_credential_store(&Credentials::system()) {
        eprintln!("ferrite: refresh token could not be fully cleared from the credential store");
    }
    remove_token_files(&token_path());
}

#[cfg(unix)]
fn write_token_file(path: &std::path::Path, secret: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        ensure_private_dir(dir);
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
        ensure_private_dir(dir);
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

pub(crate) fn cache_hash(input: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let digest = Sha256::digest(input.as_bytes());
    let mut hex = String::with_capacity(24);
    for b in &digest[..12] {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn unix_secs(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_unix() -> u64 {
    unix_secs(std::time::SystemTime::now())
}

fn cached_path(name: &str) -> PathBuf {
    cache_dir().join(format!("{name}.json"))
}

static CACHE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn cached_list_raw<T: Serialize>(
    total: u32,
    items: &[T],
    server_offset: u32,
    unlisted: &[String],
) -> Option<String> {
    #[derive(Serialize)]
    struct CachedListRef<'a, T: Serialize> {
        saved_at: u64,
        total: u32,
        items: &'a [T],
        server_offset: u32,
        unlisted: &'a [String],
    }
    serde_json::to_string(&CachedListRef {
        saved_at: now_unix(),
        total,
        items,
        server_offset,
        unlisted,
    })
    .ok()
}

type CacheWriteMsg = (String, String, u64);

fn enqueue_cache_write(name: String, raw: String) {
    static WRITER: std::sync::OnceLock<std::sync::mpsc::Sender<CacheWriteMsg>> =
        std::sync::OnceLock::new();
    let tx = WRITER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<CacheWriteMsg>();
        std::thread::Builder::new()
            .name("ferrite-cache-writer".into())
            .spawn(move || {
                while let Ok((name, raw, clear_gen)) = rx.recv() {
                    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                    if clear_generation() != clear_gen {
                        continue;
                    }
                    write_cache_raw_unlocked(&name, &raw);
                }
            })
            .expect("spawn ferrite-cache-writer");
        tx
    });
    let _ = tx.send((name, raw, clear_generation()));
}

fn write_cache_raw_unlocked(name: &str, raw: &str) {
    write_cache_raw_in(&cache_dir(), name, raw);
}

fn write_cache_raw_in(dir: &Path, name: &str, raw: &str) {
    ensure_private_dir(dir);
    let tmp = dir.join(format!("{name}.json.tmp"));
    if std::fs::write(&tmp, raw).is_ok() {
        let _ = std::fs::rename(tmp, dir.join(format!("{name}.json")));
    }
}

pub fn save_cached_slice<T: Serialize>(
    name: &str,
    total: u32,
    items: &[T],
    server_offset: u32,
    unlisted: &[String],
) {
    if let Some(raw) = cached_list_raw(total, items, server_offset, unlisted) {
        enqueue_cache_write(name.to_string(), raw);
    }
}

fn load_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str(&raw) {
        Ok(value) => Some(value),
        Err(_) => {
            let _ = std::fs::remove_file(path);
            None
        }
    }
}

/// Serialize-and-write a cached list off the UI thread; skips if a sign-out
/// clear happened after enqueue.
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
    if let Some(raw) = cached_list_raw(total, items, server_offset, unlisted) {
        write_cache_raw_unlocked(name, &raw);
    }
}

pub fn load_json_cache<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    load_json_file(&cached_path(name))
}

/// Small durable cache writes (lyrics fallback, playback session): synchronous
/// but locked and private. Larger library/detail writes use the async helpers.
pub fn save_json_cache<T: Serialize>(name: &str, value: &T) {
    if let Ok(raw) = serde_json::to_string(value) {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        write_cache_raw_unlocked(name, &raw);
    }
}

/// Off-thread disk write for detail/list caches; skipped if sign-out cleared.
pub fn save_json_cache_async<T: Serialize>(name: &str, value: &T) {
    if let Ok(raw) = serde_json::to_string(value) {
        enqueue_cache_write(name.to_string(), raw);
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
    let dir = cache_dir();
    ensure_private_dir(&dir);
    for sub in ["img", "librespot"] {
        let path = dir.join(sub);
        if path.is_dir() {
            ensure_private_dir(&path);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let creds = dir.join("librespot").join("credentials.json");
        if creds.is_file() {
            let _ = std::fs::set_permissions(&creds, std::fs::Permissions::from_mode(0o600));
        }
    }
    prune_cache_dir(&dir, now_unix(), CACHE_LIMITS);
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
        if now.saturating_sub(unix_secs(modified)) > max_age_secs {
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
        if now.saturating_sub(unix_secs(modified)) > max_age_secs {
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

pub fn write_art(url: &str, bytes: &[u8], clear_gen: u64) {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if clear_generation() != clear_gen {
        return;
    }
    let path = art_path(url);
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent);
    }
    let tmp = path.with_extension("bin.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

#[cfg(test)]
mod startup_mode_tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn startup_mode_flags_and_stored_values_round_trip() {
        let args = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(StartupMode::from_args(args(&[])), StartupMode::Normal);
        assert_eq!(
            StartupMode::from_args(args(&["--minimized"])),
            StartupMode::Minimized
        );
        assert_eq!(
            StartupMode::from_args(args(&["--background"])),
            StartupMode::Background
        );
        assert_eq!(
            StartupMode::from_args(args(&["--other", "--background"])),
            StartupMode::Background
        );
        assert_eq!(
            StartupMode::from_stored(StartupMode::Background.as_str()),
            StartupMode::Background
        );
        assert_eq!(StartupMode::from_stored("bogus"), StartupMode::Normal);
        assert_eq!(StartupMode::Normal.login_arg(), None);
        assert_eq!(StartupMode::Minimized.login_arg(), Some("--minimized"));
        assert_eq!(StartupMode::Background.login_arg(), Some("--background"));
    }
}

#[cfg(test)]
mod settings_resilience_tests {
    use super::*;

    #[test]
    fn malformed_custom_preset_does_not_discard_other_settings() {
        let raw = r#"{
            "volume": 0.42,
            "device_name": "Desk",
            "eq": { "preamp_db": 1.0, "gains": [1.0, 2.0], "bypass": false },
            "custom_presets": [
                { "name": "Broken", "gains": "nope", "preamp_db": "bad" },
                "not-an-object",
                null,
                { "gains": [1.0, 2.0] },
                { "name": "Good", "gains": [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0], "preamp_db": -2.0 }
            ]
        }"#;
        let settings: Settings = serde_json::from_str(raw).unwrap();
        assert_eq!(settings.volume, 0.42);
        assert_eq!(settings.device_name, "Desk");
        assert_eq!(settings.eq.preamp_db, 1.0);
        assert_eq!(settings.eq.gains[0], 1.0);
        assert_eq!(settings.eq.gains[2], 0.0);
        assert_eq!(settings.custom_presets.len(), 2);
        assert_eq!(settings.custom_presets[0].name, "Broken");
        assert_eq!(settings.custom_presets[0].gains, [0.0; 10]);
        assert_eq!(settings.custom_presets[1].name, "Good");
        assert_eq!(settings.custom_presets[1].preamp_db, -2.0);
    }

    #[test]
    fn credential_store_clear_deletes_and_verifies() {
        let credentials = Credentials::memory();
        credentials
            .write(SERVICE, ACCOUNT, b"client\nrefresh")
            .unwrap();
        assert!(credentials.read(SERVICE).unwrap().is_some());
        assert!(clear_credential_store(&credentials));
        assert!(credentials.read(SERVICE).unwrap().is_none());
        assert!(clear_credential_store(&credentials));
    }

    #[test]
    fn normalize_settings_clamps_and_sanitizes_hand_edited_values() {
        let mut s = Settings {
            normalisation_type: "loud".to_string(),
            normalisation_pregain_db: f64::NAN,
            startup_mode: "bogus".to_string(),
            volume: f32::INFINITY,
            bitrate: 128,
            device_name: "   ".to_string(),
            lyrics_width: 10.0,
            lyrics_track_transition_style: "spin".to_string(),
            lyrics_track_transition_ms: 5,
            lyrics_offset_ms: -50_000,
            ..Settings::default()
        };
        s.lyrics_track_offsets.insert(String::new(), 500);
        s.lyrics_track_offsets.insert("zero".to_string(), 0);
        s.lyrics_track_offsets
            .insert("too-high".to_string(), 50_000);
        s.lyrics_track_offsets
            .insert("too-low".to_string(), -50_000);
        s.lyrics_track_offsets.insert("ok".to_string(), -42);

        normalize_settings(&mut s);

        assert_eq!(s.normalisation_type, "auto");
        assert_eq!(s.normalisation_pregain_db, 0.0);
        assert_eq!(s.startup_mode, "normal");
        assert_eq!(s.volume, 0.8);
        assert_eq!(s.bitrate, 320);
        assert_eq!(s.device_name, "Ferrite");
        assert_eq!(s.lyrics_width, 240.0);
        assert_eq!(s.lyrics_track_transition_style, "fade");
        assert_eq!(s.lyrics_track_transition_ms, 150);
        assert_eq!(s.lyrics_offset_ms, -10_000);
        assert_eq!(s.lyrics_track_offsets.len(), 3);
        assert_eq!(s.lyrics_track_offsets.get("too-high"), Some(&10_000));
        assert_eq!(s.lyrics_track_offsets.get("too-low"), Some(&-10_000));
        assert_eq!(s.lyrics_track_offsets.get("ok"), Some(&-42));
        assert!(!s.lyrics_track_offsets.contains_key(""));

        s.normalisation_type = "album".to_string();
        s.normalisation_pregain_db = 99.0;
        s.startup_mode = "background".to_string();
        s.volume = 2.0;
        s.bitrate = 96;
        s.device_name = "Desk".to_string();
        s.lyrics_width = 999.0;
        s.lyrics_track_transition_style = "blur".to_string();
        s.lyrics_track_transition_ms = 9999;
        s.lyrics_offset_ms = 99_999;
        normalize_settings(&mut s);
        assert_eq!(s.normalisation_type, "album");
        assert_eq!(s.normalisation_pregain_db, 12.0);
        assert_eq!(s.startup_mode, "background");
        assert_eq!(s.volume, 1.0);
        assert_eq!(s.bitrate, 96);
        assert_eq!(s.device_name, "Desk");
        assert_eq!(s.lyrics_width, 640.0);
        assert_eq!(s.lyrics_track_transition_style, "blur");
        assert_eq!(s.lyrics_track_transition_ms, 1500);
        assert_eq!(s.lyrics_offset_ms, 10_000);

        s.volume = f32::NAN;
        s.normalisation_pregain_db = f64::INFINITY;
        s.lyrics_width = f32::NEG_INFINITY;
        normalize_settings(&mut s);
        assert_eq!(s.volume, 0.8);
        assert_eq!(s.normalisation_pregain_db, 0.0);
        assert_eq!(s.lyrics_width, 300.0);
    }

    #[test]
    fn settings_load_from_path_handles_missing_corrupt_and_partial_files() {
        let dir =
            std::env::temp_dir().join(format!("ferrite-settings-load-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        // Missing file -> defaults.
        assert_eq!(load_settings_from_path(&path).bitrate, 320);

        // Partial JSON -> serde defaults, then normalization of supplied values.
        std::fs::write(
            &path,
            r#"{"volume": 7.5, "bitrate": 123, "startup_mode": "nope"}"#,
        )
        .unwrap();
        let partial = load_settings_from_path(&path);
        assert_eq!(partial.volume, 1.0);
        assert_eq!(partial.bitrate, 320);
        assert_eq!(partial.startup_mode, "normal");
        assert_eq!(partial.device_name, "Ferrite");
        assert!(partial.gapless);

        // Corrupt file -> defaults and the original is preserved for recovery.
        std::fs::write(&path, b"{ not json").unwrap();
        let corrupt = load_settings_from_path(&path);
        assert_eq!(corrupt.bitrate, 320);
        assert!(!path.exists());
        let backup = path.with_extension("json.corrupt");
        assert_eq!(std::fs::read(&backup).unwrap(), b"{ not json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_save_to_path_is_atomic_and_overwrites() {
        let dir =
            std::env::temp_dir().join(format!("ferrite-settings-save-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut settings = Settings {
            volume: 0.25,
            device_name: "First".to_string(),
            ..Settings::default()
        };
        save_settings_to(&dir, &settings);
        assert!(!dir.join("settings.json.tmp").exists());
        let loaded = load_settings_from_path(&dir.join("settings.json"));
        assert_eq!(loaded.device_name, "First");
        assert_eq!(loaded.volume, 0.25);

        settings.volume = 0.75;
        settings.device_name = "Second".to_string();
        save_settings_to(&dir, &settings);
        assert!(!dir.join("settings.json.tmp").exists());
        let loaded = load_settings_from_path(&dir.join("settings.json"));
        assert_eq!(loaded.device_name, "Second");
        assert_eq!(loaded.volume, 0.75);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_encoding_round_trips_and_rejects_malformed_bytes() {
        assert_eq!(
            decode_token(&encode_token("client-1", "refresh-token")),
            Some(("client-1".to_string(), "refresh-token".to_string()))
        );
        // Trailing whitespace/newlines on the refresh token are trimmed.
        assert_eq!(
            decode_token(b"client-2\nrefresh-2 \r\n"),
            Some(("client-2".to_string(), "refresh-2".to_string()))
        );
        // Empty refresh is representable; missing separator and bad UTF-8 are not.
        assert_eq!(
            decode_token(b"client-3\n"),
            Some(("client-3".to_string(), String::new()))
        );
        assert_eq!(decode_token(b"no-separator"), None);
        assert_eq!(decode_token(&[0xff, 0xfe, b'\n', b'x']), None);
    }

    #[test]
    fn token_file_fallback_reads_valid_and_ignores_malformed_files() {
        let dir = std::env::temp_dir().join(format!(
            "ferrite-token-fallback-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("token.json");
        assert_eq!(load_token_file(&path), None);
        std::fs::write(&path, b"bad").unwrap();
        assert_eq!(load_token_file(&path), None);
        std::fs::write(&path, b"client\nrefresh\n").unwrap();
        assert_eq!(
            load_token_file(&path),
            Some(("client".to_string(), "refresh".to_string()))
        );
        // A directory at the token path is treated as unreadable, not a panic.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(load_token_file(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn remove_token_files_cleans_main_and_temp_artifacts() {
        let dir =
            std::env::temp_dir().join(format!("ferrite-token-cleanup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "token.json",
            "token.json.tmp",
            "token.tmp",
            "token-legacy.tmp",
            "unrelated.txt",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        remove_token_files(&dir.join("token.json"));
        assert!(!dir.join("token.json").exists());
        assert!(!dir.join("token.json.tmp").exists());
        assert!(!dir.join("token.tmp").exists());
        assert!(!dir.join("token-legacy.tmp").exists());
        assert!(dir.join("unrelated.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_cache_dirs_use_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "ferrite-cache-perms-test-{}-nested",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        ensure_private_dir(&dir);
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    #[test]
    fn token_file_overwrites_atomically_without_leaving_temp() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "ferrite-token-overwrite-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("token.json");
        write_token_file(&path, b"first\none").unwrap();
        write_token_file(&path, b"second\ntwo").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second\ntwo");
        assert!(!dir.join("token.json.tmp").exists());
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_write_is_atomic_private_and_json_load_removes_corrupt_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("ferrite-cache-write-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_cache_raw_in(&dir, "detail-x", r#"{"n":1}"#);
        assert!(!dir.join("detail-x.json.tmp").exists());
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let value: serde_json::Value =
            load_json_file(&dir.join("detail-x.json")).expect("valid cache");
        assert_eq!(value["n"], 1);

        write_cache_raw_in(&dir, "detail-x", r#"{"n":2}"#);
        assert!(!dir.join("detail-x.json.tmp").exists());
        let value: serde_json::Value =
            load_json_file(&dir.join("detail-x.json")).expect("overwritten cache");
        assert_eq!(value["n"], 2);

        std::fs::write(dir.join("broken.json"), b"{ nope").unwrap();
        assert_eq!(
            load_json_file::<serde_json::Value>(&dir.join("broken.json")),
            None
        );
        assert!(!dir.join("broken.json").exists());
        assert_eq!(
            load_json_file::<serde_json::Value>(&dir.join("missing.json")),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_prefixed_files_respects_boundaries_and_ignores_other_entries() {
        let base = std::env::temp_dir().join(format!(
            "ferrite-prune-boundary-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let now = 1_800_000_000u64;
        let at = |days_old: u64| {
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(now - days_old * 24 * 60 * 60)
        };
        let max_age = 10 * 24 * 60 * 60;
        write_at(&base.join("lyrics-exact.json"), b"x", at(10));
        write_at(
            &base.join("lyrics-old.json"),
            b"x",
            at(10) - std::time::Duration::from_secs(1),
        );
        write_at(&base.join("lyrics-a.json"), b"x", at(1));
        write_at(&base.join("lyrics-b.json"), b"x", at(2));
        write_at(&base.join("lyrics-note.txt"), b"x", at(100));
        write_at(&base.join("other.json"), b"x", at(100));
        std::fs::create_dir_all(base.join("lyrics-dir.json")).unwrap();

        // Age boundary: exactly max_age is retained; one second older is removed.
        prune_prefixed_files(&base, "lyrics-", now, max_age, 10);
        assert!(base.join("lyrics-exact.json").exists());
        assert!(!base.join("lyrics-old.json").exists());
        assert!(base.join("lyrics-a.json").exists());
        assert!(base.join("lyrics-b.json").exists());
        assert!(base.join("lyrics-note.txt").exists());
        assert!(base.join("other.json").exists());
        assert!(base.join("lyrics-dir.json").is_dir());

        // File cap keeps only the newest eligible file (a is 1d old, b is 2d).
        prune_prefixed_files(&base, "lyrics-", now, max_age, 1);
        assert!(!base.join("lyrics-exact.json").exists());
        assert!(!base.join("lyrics-b.json").exists());
        assert!(base.join("lyrics-a.json").exists());
        assert!(base.join("lyrics-note.txt").exists());
        assert!(base.join("other.json").exists());
        assert!(base.join("lyrics-dir.json").is_dir());

        // max_files=0 removes every eligible json file (directories untouched).
        prune_prefixed_files(&base, "lyrics-", now, max_age, 0);
        assert!(!base.join("lyrics-a.json").exists());
        assert!(base.join("lyrics-note.txt").exists());
        assert!(base.join("other.json").exists());
        assert!(base.join("lyrics-dir.json").is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn prune_images_respects_byte_budget_and_age_boundaries() {
        let base =
            std::env::temp_dir().join(format!("ferrite-prune-image-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let now = 1_800_000_000u64;
        let age = |days: u64| {
            std::time::UNIX_EPOCH
                + std::time::Duration::from_secs(now.saturating_sub(days * 24 * 60 * 60))
        };
        let max_age = 10 * 24 * 60 * 60;
        write_at(&base.join("exact.bin"), &[0u8; 4], age(10));
        write_at(
            &base.join("old.bin"),
            &[0u8; 4],
            age(10) - std::time::Duration::from_secs(1),
        );
        write_at(&base.join("new.bin"), &[0u8; 4], age(1));
        write_at(&base.join("ignored.txt"), &[0u8; 100], age(100));
        std::fs::create_dir_all(base.join("dir.bin")).unwrap();

        // Exactly max_bytes (8) and exactly max_age are retained.
        prune_images(&base, now, 8, max_age);
        assert!(base.join("exact.bin").exists());
        assert!(!base.join("old.bin").exists());
        assert!(base.join("new.bin").exists());
        assert!(base.join("ignored.txt").exists());
        assert!(base.join("dir.bin").is_dir());

        // Shrinking the budget evicts the oldest remaining file first.
        prune_images(&base, now, 4, max_age);
        assert!(!base.join("exact.bin").exists());
        assert!(base.join("new.bin").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
