//! App state: everything the view reads, plus login/library/search flows. Background
//! work lands via `AppHandle::update_if` (per-resource seq guards); `poll` drains the
//! search `Latest` and drives remote-player polling (see playback.rs).

use crate::api::{Client, Profile};
use crate::img::ArtStore;
use crate::login::env_client_id;
use crate::lyrics::LyricsState;
use crate::model::*;
use crate::playback::PlaybackState;
use crate::store::{self, Settings};
use rune::{AppHandle, Latest, TextEdit, Tx};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Right-click menu anchored state: the track, where it was pressed, and the
/// playback context it was pressed in (for Play / Remove-from-playlist).
pub struct TrackMenu {
    pub track: TrackRow,
    pub press: rune::PointerPress,
    pub context_uri: String,
    pub playlist_id: Option<String>,
    /// "Add to playlist…" submenu open (kit submenu state).
    pub add_playlist_open: bool,
}

/// The track row holding keyboard focus (mirrored so Enter/Space can play it —
/// the app-level key capture runs before the row's own handlers).
#[derive(Clone)]
pub struct FocusedRow {
    pub id: String,
    pub uri: String,
    pub context_uri: String,
    pub scope: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Home,
    Liked,
    Playlists,
    Albums,
    Artists,
    Search,
    Settings,
    Eq,
    Detail,
}

impl Page {
    fn saved_key(self) -> Option<&'static str> {
        match self {
            Page::Home => Some("home"),
            Page::Liked => Some("liked"),
            Page::Playlists => Some("playlists"),
            Page::Albums => Some("albums"),
            Page::Artists => Some("artists"),
            Page::Search => Some("search"),
            Page::Settings | Page::Eq | Page::Detail => None,
        }
    }

    fn from_saved(key: &str) -> Option<Self> {
        match key {
            "home" => Some(Page::Home),
            "liked" => Some(Page::Liked),
            "playlists" => Some(Page::Playlists),
            "albums" => Some(Page::Albums),
            "artists" => Some(Page::Artists),
            "search" => Some(Page::Search),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pop {
    Devices,
    Queue,
    Account,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    Liked,
    Playlists,
    Albums,
    Artists,
    DetailTracks,
    ArtistAlbums,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Detail {
    Playlist {
        id: String,
        name: String,
        description: String,
        owner: String,
        images: Vec<Img>,
        total: u32,
        tracks: Vec<TrackRow>,
    },
    Album {
        album: AlbumSummary,
        total: u32,
        tracks: Vec<TrackRow>,
    },
    Artist {
        artist: ArtistSummary,
        albums: Vec<AlbumSummary>,
        total: u32,
    },
}

/// Disk-cache wrapper for a loaded detail page (stale-while-revalidate:
/// rendered instantly on open, refreshed by the background fetch).
#[derive(Clone, Serialize, Deserialize)]
pub struct DetailCacheEntry {
    pub saved_at: u64,
    pub detail: Detail,
    /// Server raw offset the cached tracks were fetched up to (load-more resumes here).
    /// Required: legacy entries without it fail to parse (cache miss) rather than
    /// resuming load-more at offset 0 and duplicating tracks.
    pub next_offset: u32,
}

/// Detail prefetch bookkeeping, all behind one mutex. Kinds: 0 playlist, 1 album,
/// 2 artist. Sets are keyed by owned id and queried with &str (no per-check clone).
#[derive(Default)]
pub struct DetailPrefetch {
    /// Rows of the current viewport waiting behind the concurrency cap (FIFO).
    pub queue: std::collections::VecDeque<(u8, String)>,
    pub in_flight: [std::collections::HashSet<String>; 3],
    /// Warm or attempted this session: never refetch on re-reports/failure.
    pub done: [std::collections::HashSet<String>; 3],
    /// Visible window awaiting the dwell debounce: (kind, start, end, due).
    pub pending: Option<(u8, usize, usize, Instant)>,
    /// A coalesced dwell timer task is currently waiting to fire.
    pub timer_scheduled: bool,
    /// Bumped on sign-out so in-flight landings from the old session are dropped.
    pub epoch: u64,
}

/// Memoized track-list snapshot: (source ptr, len, version, rows).
type TrackSnap = Option<(usize, usize, u64, std::sync::Arc<[TrackRow]>)>;
/// Memoized filtered Liked snapshot: (query, liked_gen, source ptr, len, rows).
type LikedFilterSnap = Option<(String, u64, usize, usize, std::sync::Arc<[u32]>)>;
/// Memoized unfiltered Liked snapshot: (liked_gen, source ptr, len, rows).
type LikedSnap = Option<(u64, usize, usize, std::sync::Arc<[TrackRow]>)>;
/// Warm lowercase search blob: (liked_gen, ptr, len, passes, (blob, offsets)
/// once built on the second pass of a generation).
type LikedBlob = Option<(
    u64,
    usize,
    usize,
    u32,
    Option<(std::sync::Arc<str>, std::sync::Arc<[u32]>)>,
)>;

pub struct State {
    pub page: Page,
    pub display_name: Option<String>,
    pub product: String,
    pub user_id: String,
    pub status: Option<String>,
    pub busy: bool,
    pub settings: Settings,
    /// How this process was launched (login startup flags only affect login launches).
    startup_launch: store::StartupMode,
    pub client_id_input: TextEdit,
    pub device_name_input: TextEdit,
    pub search_input: TextEdit,
    pub liked_filter_input: TextEdit,
    pub detail_filter_input: TextEdit,
    pub eq_name_input: TextEdit,
    pub show_create_playlist: bool,
    pub new_playlist_name: TextEdit,
    pub search: Latest<Result<(String, SearchResults), (String, String)>>,
    pub search_results: SearchResults,
    pub search_ran: bool,
    pub playlists: Vec<PlaylistSummary>,
    pub playlists_total: u32,
    pub home_recent: Vec<TrackRow>,
    pub home_top_tracks: Vec<TrackRow>,
    pub home_top_artists: Vec<ArtistSummary>,
    pub liked: Vec<TrackRow>,
    /// Memoized track-list snapshots for virtual-row rendering, keyed by
    /// (source ptr, len, version). Without these every view rebuild cloned
    /// every row (and its strings) just to hand closures an owned snapshot.
    pub track_snap: std::cell::RefCell<TrackSnap>,
    pub liked_filter_snap: std::cell::RefCell<LikedFilterSnap>,
    pub detail_filter_snap: std::cell::RefCell<LikedFilterSnap>,
    pub liked_snap: std::cell::RefCell<LikedSnap>,
    /// Bumped at every Liked-list mutation; snapshot-cache key (the global
    /// `version` also bumps on unrelated changes and would re-clone needlessly).
    pub liked_gen: u64,
    /// Bumped at every detail-track mutation; detail snapshot-cache key.
    pub detail_gen: u64,
    /// Sequence for the async liked-cache load (split from fetch `liked_seq`
    /// so a toggle during the load can't strand `liked_cache_loading`).
    pub liked_cache_seq: u64,
    /// FIFO off-thread writer for Liked cache saves (serialize + write).
    pub liked_writer:
        std::sync::Mutex<Option<std::sync::mpsc::Sender<crate::library::LikedSaveMsg>>>,
    pub liked_blob: std::cell::RefCell<LikedBlob>,
    /// Detail prefetch queue/in-flight/done bookkeeping (single mutex).
    pub prefetch: std::sync::Mutex<DetailPrefetch>,
    /// Liked disk-cache load (async): in flight / attempted this session.
    pub liked_cache_loading: bool,
    pub liked_cache_done: bool,
    pub liked_total: u32,
    pub albums: Vec<AlbumSummary>,
    pub albums_total: u32,
    pub artists: Vec<ArtistSummary>,
    pub artists_total: u32,
    pub detail: Option<Detail>,
    pub lyrics: LyricsState,
    /// Live-bound width of the side lyrics panel (drag resizes without view rebuilds).
    pub lyrics_width_live: rune::Live<f32>,
    /// Full-window lyrics chrome auto-hide state (live opacity/offset, deadline).
    pub lyrics_chrome_deadline: Option<Instant>,
    pub lyrics_chrome_live: rune::Live<f32>,
    pub lyrics_chrome_offset_live: rune::Live<[f32; 2]>,
    /// Full-window bottom transport chrome offset (auto-hides with the top bar).
    pub lyrics_chrome_bottom_offset_live: rune::Live<[f32; 2]>,
    pub lyrics_timing_open: bool,
    pub detail_loading: bool,
    pub devices: Vec<Device>,
    pub queue_tracks: Vec<TrackRow>,
    pub popover: Option<Pop>,
    pub context_menu: Option<TrackMenu>,
    pub origin_page: Option<Page>,
    pub nav_history: Vec<(Page, Option<Detail>, u32)>,
    /// Local queue URIs from Spirc SetQueue events (metadata fetched lazily).
    pub queue_uris: Vec<String>,
    pub playback: PlaybackState,
    /// System Reduce Motion preference, refreshed by the root view each frame.
    pub reduce_motion: std::cell::Cell<bool>,
    /// Set by the lyrics scroll observer when the user scrolls directly.
    pub lyrics_scroll_input: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Last local playback session read from disk; restored paused once the
    /// first player poll reports nothing active elsewhere.
    pub(crate) pending_restore: Option<crate::playback::SavedSession>,
    pub target: crate::playback::Target,
    pub player_tx: Option<crate::player::CmdSender>,
    pub eq_params: crate::eq::SharedEq,
    #[cfg(target_os = "linux")]
    pub mpris: crate::mpris::SharedSnapshot,
    #[cfg(target_os = "linux")]
    pub(crate) mpris_started: bool,
    pub like_state: HashMap<String, bool>,
    pub selected_id: Option<(String, String)>,
    pub hovered_id: Option<(String, String)>,
    /// Detail-list link key currently under the pointer (artist/album links).
    pub hovered_link: Option<String>,
    pub focused_row: Option<FocusedRow>,
    pub version: u64,
    pub art: ArtStore,
    /// Decoded Ferrite app icon for the sidebar/login logo.
    pub app_icon: Option<rune::Image>,
    /// System tray icon kept alive while "run in background when closed" is enabled.
    /// On desktops without a tray host (for example GNOME without an extension) the
    /// icon simply isn't shown; background windows are restored by relaunching Ferrite.
    tray: Option<rune::Tray>,
    tray_events: Option<std::sync::mpsc::Receiver<rune::TrayEvent>>,
    /// Generation for async login-item updates so stale completions/errors from
    /// older user choices cannot roll back newer settings.
    login_item_gen: u64,
    api: Option<Arc<Client>>,
    handle: Option<AppHandle<State>>,
    pub(crate) seq: u64,
    /// Bumped whenever the signed-in account changes (login/sign-out); background
    /// landings from an older session are dropped.
    pub(crate) session: u64,
    pub(crate) liked_seq: u64,
    pub(crate) playlists_seq: u64,
    pub(crate) albums_seq: u64,
    pub(crate) artists_seq: u64,
    pub(crate) detail_seq: u64,
    pub(crate) lyrics_seq: u64,
    pub devices_loading: bool,
    pub queue_loading: bool,
    pub creating_playlist: bool,
    pub create_playlist_error: Option<String>,
    pub confirm_sign_out: bool,
    /// Account-menu-local sign-out confirm (separate from the Settings page's
    /// `confirm_sign_out` so arming one surface never pre-arms the other).
    pub account_confirm_sign_out: bool,
    pub search_pending: bool,
    pub search_query: String,
    pub search_results_query: String,
    pub search_filter: u8,
    /// Last landed page-start offset per result type, in filter order:
    /// 0 tracks, 1 albums, 2 artists, 3 playlists.
    pub search_offsets: [u32; 4],
    pub search_append: bool,
    /// Result kind (filter number 1..=4) targeted by an append request.
    pub search_pending_kind: u8,
    pub home_recent_expanded: bool,
    pub home_top_expanded: bool,
    pub home_artists_expanded: bool,
    pub liked_load_all: bool,
    pub liked_removals: std::collections::HashSet<String>,
    pub liked_raw_total: u32,
    pub liked_unlisted_likes: std::collections::HashSet<String>,
    pub like_gen: std::collections::HashMap<String, u64>,
    pub liked_pending_toggles: std::collections::HashSet<String>,
    pub liked_pending_offset: Option<u32>,
    pub last_heart_press: Option<(Instant, f32, f32)>,
    pub liked_server_offset: u32,
    pub home_seq: u64,
    pub restart_at: Option<Instant>,
    pub audio_dirty: bool,
    pub pending_add_uri: Option<String>,
    pub eq_delete_confirm: Option<String>,
    /// Curve-editor drag state: band being dragged + its pre-drag gain (cancel restore).
    pub eq_drag_band: Option<usize>,
    pub eq_drag_orig: Option<f32>,
    pub login_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub login_cancelling: bool,
    pub login_url: Option<String>,
    pub queue_current: Option<TrackRow>,
    pub status_dismissed: Option<String>,
    pub status_set_at: Option<Instant>,
    pub(crate) devices_seq: u64,
    pub(crate) queue_seq: u64,
    pub detail_error: Option<String>,
    pub detail_is_artist: bool,
    pub detail_pending: Option<(u8, String)>,
    pub detail_next_offset: u32,
    pub search_error: Option<String>,
    pub search_pending_offset: u32,
    pub search_failed_append: bool,
    pub home_recent_failed: bool,
    pub home_error: Option<String>,
    pub home_top_failed: bool,
    pub home_artists_failed: bool,
    pub home_recent_tried: bool,
    pub home_top_tried: bool,
    pub home_artists_tried: bool,
    pub home_loading: bool,
    pub(crate) liked_loading: bool,
    pub(crate) playlists_loading: bool,
    pub(crate) albums_loading: bool,
    pub(crate) artists_loading: bool,
    pub(crate) detail_more_loading: bool,
}

impl State {
    pub fn new(handle: AppHandle<State>, startup_launch: store::StartupMode) -> Self {
        let settings = store::load_settings();
        let eq_params = crate::eq::shared(&settings.eq);
        let mut playback0 = PlaybackState::default();
        playback0.volume = settings.volume;
        let pending_restore =
            store::load_json_cache::<crate::playback::SavedSession>("playback-session");
        let page = Page::from_saved(&settings.last_page).unwrap_or(Page::Home);
        let client_id = env_client_id()
            .or_else(|| settings.client_id.clone())
            .unwrap_or_default();
        Self {
            page,
            display_name: None,
            product: String::new(),
            user_id: String::new(),
            status: None,
            busy: false,
            device_name_input: TextEdit::new(&settings.device_name),
            client_id_input: TextEdit::new(&client_id),
            search_input: TextEdit::new(""),
            liked_filter_input: TextEdit::new(""),
            detail_filter_input: TextEdit::new(""),
            eq_name_input: TextEdit::new(""),
            show_create_playlist: false,
            new_playlist_name: TextEdit::new(""),
            search: Latest::default().debounce(Duration::from_millis(150)),
            search_results: SearchResults::default(),
            search_ran: false,
            playlists: Vec::new(),
            playlists_total: 0,
            home_recent: Vec::new(),
            home_top_tracks: Vec::new(),
            home_top_artists: Vec::new(),
            liked: Vec::new(),
            track_snap: std::cell::RefCell::new(None),
            liked_filter_snap: std::cell::RefCell::new(None),
            detail_filter_snap: std::cell::RefCell::new(None),
            liked_snap: std::cell::RefCell::new(None),
            liked_gen: 0,
            detail_gen: 0,
            liked_cache_seq: 0,
            liked_writer: std::sync::Mutex::new(None),
            liked_blob: std::cell::RefCell::new(None),
            prefetch: std::sync::Mutex::new(DetailPrefetch::default()),
            liked_cache_loading: false,
            liked_cache_done: false,
            liked_total: 0,
            albums: Vec::new(),
            albums_total: 0,
            artists: Vec::new(),
            artists_total: 0,
            detail: None,
            lyrics: LyricsState::default(),
            lyrics_width_live: rune::Live::new(settings.lyrics_width),
            lyrics_chrome_deadline: None,
            lyrics_chrome_live: rune::Live::new(1.0),
            lyrics_chrome_offset_live: rune::Live::new([0.0, 0.0]),
            lyrics_chrome_bottom_offset_live: rune::Live::new([0.0, 0.0]),
            lyrics_timing_open: false,
            detail_loading: false,
            devices: Vec::new(),
            queue_tracks: Vec::new(),
            popover: None,
            context_menu: None,
            origin_page: None,
            nav_history: Vec::new(),
            queue_uris: Vec::new(),
            playback: playback0,
            reduce_motion: std::cell::Cell::new(false),
            lyrics_scroll_input: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending_restore,
            target: crate::playback::Target::default(),
            player_tx: None,
            eq_params,
            #[cfg(target_os = "linux")]
            mpris: std::sync::Arc::new(std::sync::Mutex::new(
                crate::mpris::MprisSnapshot::default(),
            )),
            #[cfg(target_os = "linux")]
            mpris_started: false,
            like_state: HashMap::new(),
            selected_id: None,
            hovered_id: None,
            hovered_link: None,
            focused_row: None,
            version: 0,
            art: ArtStore::default(),
            app_icon: None,
            tray: None,
            tray_events: None,
            login_item_gen: 0,
            settings,
            startup_launch,
            api: None,
            handle: Some(handle),
            seq: 0,
            session: 0,
            liked_seq: 0,
            playlists_seq: 0,
            albums_seq: 0,
            artists_seq: 0,
            detail_seq: 0,
            lyrics_seq: 0,
            devices_loading: false,
            queue_loading: false,
            creating_playlist: false,
            create_playlist_error: None,
            confirm_sign_out: false,
            account_confirm_sign_out: false,
            search_pending: false,
            search_query: String::new(),
            search_results_query: String::new(),
            search_filter: 0,
            search_offsets: [0; 4],
            search_append: false,
            search_pending_kind: 0,
            home_recent_expanded: false,
            home_top_expanded: false,
            home_artists_expanded: false,
            liked_load_all: false,
            liked_removals: std::collections::HashSet::new(),
            liked_raw_total: 0,
            liked_unlisted_likes: std::collections::HashSet::new(),
            like_gen: std::collections::HashMap::new(),
            liked_pending_toggles: std::collections::HashSet::new(),
            liked_pending_offset: None,
            last_heart_press: None,
            liked_server_offset: 0,
            home_seq: 0,
            restart_at: None,
            audio_dirty: false,
            pending_add_uri: None,
            eq_delete_confirm: None,
            eq_drag_band: None,
            eq_drag_orig: None,
            login_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            login_cancelling: false,
            login_url: None,
            queue_current: None,
            status_dismissed: None,
            status_set_at: None,
            devices_seq: 0,
            queue_seq: 0,
            detail_error: None,
            detail_is_artist: false,
            detail_pending: None,
            detail_next_offset: 0,
            search_error: None,
            search_pending_offset: 0,
            search_failed_append: false,
            home_recent_failed: false,
            home_error: None,
            home_top_failed: false,
            home_artists_failed: false,
            home_recent_tried: false,
            home_top_tried: false,
            home_artists_tried: false,
            home_loading: false,
            liked_loading: false,
            playlists_loading: false,
            albums_loading: false,
            artists_loading: false,
            detail_more_loading: false,
        }
    }

    pub fn attach_setup(&mut self, waker: rune::Waker) {
        self.search.set_waker(waker.clone());
        let cache = rune::ImageCache::new(waker);
        self.app_icon =
            Some(cache.load_scaled(include_bytes!("../assets/ferrite.png").to_vec(), 56.0, 2.0));
        self.art.attach_cache(cache);
        let _ = rune::task::spawn("ferrite-cache-prune", store::prune_cache);
        if self.settings.run_in_background || self.startup_launch == store::StartupMode::Background
        {
            self.ensure_tray();
        }
        // Fixture scenes seed a signed-in profile before setup; real launches
        // start signed out and restore saved credentials here.
        if self.display_name.is_none() {
            self.kick_saved_login();
        }
        self.sync_login_item_status();
    }

    pub fn dark(&self, system_dark: bool) -> bool {
        self.settings.force_dark || system_dark
    }

    /// Toggle the window between windowed and borderless full screen.
    pub fn toggle_window_fullscreen(&mut self, tx: &mut Tx) {
        tx.toggle_full_screen();
        self.settings.fullscreen = !self.settings.fullscreen;
        store::save_settings(&self.settings.clone());
    }

    /// Enter or leave full screen (borderless over the display on Windows/Linux).
    pub fn set_window_fullscreen(&mut self, fullscreen: bool, tx: &mut Tx) {
        tx.set_full_screen(fullscreen);
        if self.settings.fullscreen != fullscreen {
            self.settings.fullscreen = fullscreen;
            store::save_settings(&self.settings.clone());
        }
    }

    /// Register or remove Ferrite from the OS login / startup items.
    pub fn set_launch_at_login(&mut self, enabled: bool) {
        let previous = self.settings.launch_at_login;
        self.settings.launch_at_login = enabled;
        store::save_settings(&self.settings.clone());
        let Some(handle) = self.handle.clone() else {
            return;
        };
        self.login_item_gen += 1;
        let generation = self.login_item_gen;
        let options = login_item_options(&self.settings);
        let _ =
            rune::task::spawn(
                "ferrite-login-item",
                move || match rune::login_item::set_enabled_with(enabled, &options) {
                    Ok(status) => {
                        handle.update_if(move |s, _tx| {
                            if s.login_item_gen != generation {
                                return false;
                            }
                            s.apply_login_item_status(status);
                            true
                        });
                    }
                    Err(err) => {
                        eprintln!("ferrite: launch at login failed: {err}");
                        let message = format!("Couldn't update launch at login: {err}");
                        handle.update_if(move |s, _tx| {
                            if s.login_item_gen != generation {
                                return false;
                            }
                            s.settings.launch_at_login = previous;
                            store::save_settings(&s.settings.clone());
                            s.status = Some(message);
                            true
                        });
                    }
                },
            );
    }

    /// Choose how Ferrite appears when launched automatically at login.
    pub fn set_startup_mode(&mut self, mode: store::StartupMode) {
        if store::StartupMode::from_stored(&self.settings.startup_mode) == mode {
            return;
        }
        let previous =
            std::mem::replace(&mut self.settings.startup_mode, mode.as_str().to_string());
        store::save_settings(&self.settings.clone());
        if !self.settings.launch_at_login {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        self.login_item_gen += 1;
        let generation = self.login_item_gen;
        let options = login_item_options(&self.settings);
        let _ = rune::task::spawn("ferrite-login-item-startup", move || {
            match rune::login_item::set_enabled_with(true, &options) {
                Ok(status) => {
                    handle.update_if(move |s, _tx| {
                        if s.login_item_gen != generation {
                            return false;
                        }
                        s.apply_login_item_status(status);
                        true
                    });
                }
                Err(err) => {
                    eprintln!("ferrite: startup mode update failed: {err}");
                    let message = format!("Couldn't update startup mode: {err}");
                    handle.update_if(move |s, _tx| {
                        if s.login_item_gen != generation {
                            return false;
                        }
                        s.settings.startup_mode = previous;
                        store::save_settings(&s.settings.clone());
                        s.status = Some(message);
                        true
                    });
                }
            }
        });
    }

    fn apply_login_item_status(&mut self, status: rune::LoginItemStatus) {
        let active = status.is_enabled();
        if self.settings.launch_at_login != active {
            self.settings.launch_at_login = active;
            store::save_settings(&self.settings.clone());
        }
        if matches!(status, rune::LoginItemStatus::RequiresApproval) {
            self.status = Some(
                "Ferrite is registered for launch at login, but your system has disabled it in startup apps. Enable it there to finish."
                    .to_string(),
            );
        }
    }

    /// Toggle keeping Ferrite alive in the system tray after the window closes.
    pub fn set_run_in_background(&mut self, enabled: bool) {
        if self.settings.run_in_background == enabled {
            return;
        }
        self.settings.run_in_background = enabled;
        store::save_settings(&self.settings.clone());
        if enabled {
            self.ensure_tray();
        } else {
            self.tray = None;
            self.tray_events = None;
        }
    }

    fn ensure_tray(&mut self) {
        if self.tray.is_some() {
            return;
        }
        let icon =
            match rune::TrayIcon::from_png_resized(include_bytes!("../assets/ferrite.png"), 32) {
                Ok(icon) => icon,
                Err(err) => {
                    eprintln!("ferrite: tray icon unavailable: {err}");
                    return;
                }
            };
        let menu = vec![
            rune::TrayItem::Action {
                id: "show".to_string(),
                label: "Show Ferrite".to_string(),
                enabled: true,
            },
            rune::TrayItem::Separator,
            rune::TrayItem::Action {
                id: "quit".to_string(),
                label: "Quit Ferrite".to_string(),
                enabled: true,
            },
        ];
        let spec = rune::TraySpec::new("dev.ferrite.Ferrite", "Ferrite", icon)
            .tooltip("Ferrite")
            .menu(menu);
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Arc::new(std::sync::Mutex::new(tx));
        let handle = self.handle.clone();
        match rune::Tray::new(spec, move |event| {
            if let Ok(tx) = tx.lock() {
                let _ = tx.send(event);
            }
            if let Some(handle) = &handle {
                handle.wake();
            }
        }) {
            Ok(tray) => {
                self.tray = Some(tray);
                self.tray_events = Some(rx);
            }
            Err(err) => eprintln!("ferrite: system tray unavailable: {err}"),
        }
    }

    fn sync_login_item_status(&self) {
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let options = login_item_options(&self.settings);
        let generation = self.login_item_gen;
        let _ = rune::task::spawn("ferrite-login-item-status", move || {
            let status = rune::login_item::status_with(&options);
            handle.update_if(move |s, _tx| {
                if s.login_item_gen != generation {
                    return false;
                }
                s.apply_login_item_status(status);
                true
            });
        });
    }

    /// Switch between a framed window and a frameless window that can still be
    /// dragged and resized. Window decorations are chosen at creation, so this
    /// persists the choice and relaunches Ferrite.
    pub fn set_borderless_window(&mut self, borderless: bool, tx: &mut Tx) {
        if self.settings.borderless == borderless {
            return;
        }
        self.settings.borderless = borderless;
        self.settings.fullscreen = false;
        store::save_settings(&self.settings.clone());
        store::mark_next_launch_normal();
        tx.relaunch();
    }

    pub fn api(&self) -> Option<Arc<Client>> {
        self.api.clone()
    }

    pub fn handle(&self) -> Option<AppHandle<State>> {
        self.handle.clone()
    }

    /// Rows snapshot for virtual-row rendering: cloned once per
    /// (source, version) change, refcount-cloned thereafter.
    pub fn track_snapshot(&self, tracks: &[TrackRow]) -> std::sync::Arc<[TrackRow]> {
        let key = (tracks.as_ptr() as usize, tracks.len(), self.detail_gen);
        if let Some((p, l, v, data)) = &*self.track_snap.borrow()
            && (*p, *l, *v) == key
        {
            return data.clone();
        }
        let data: std::sync::Arc<[TrackRow]> = std::sync::Arc::from(tracks);
        *self.track_snap.borrow_mut() = Some((key.0, key.1, key.2, data.clone()));
        data
    }

    /// Filtered Liked Songs snapshot, memoized by (query, version, source).
    /// Indices into `liked` matching the query (construction clones no rows:
    /// O(matches) once per (query, gen), resolved against `liked_snapshot()`).
    /// Blob-backed indices when due: the lowercase blob is built lazily on
    /// the second filter pass of a generation (a cold single pass loses to
    /// build cost; repeated keystrokes win 2-3x). None -> baseline pass.
    fn blob_indices_for(&self, query: &str) -> Option<std::sync::Arc<[u32]>> {
        let mut slot = self.liked_blob.borrow_mut();
        let key = (
            self.liked_gen,
            self.liked.as_ptr() as usize,
            self.liked.len(),
        );
        match &mut *slot {
            Some((g, p, l, passes, blob)) if (*g, *p, *l) == key => {
                *passes += 1;
                if blob.is_none() {
                    if *passes < 2 {
                        return None;
                    }
                    let (text, offsets) = crate::model::build_liked_blob(&self.liked);
                    if text.is_empty() && !self.liked.is_empty() {
                        return None;
                    }
                    *blob = Some((std::sync::Arc::from(text), std::sync::Arc::from(offsets)));
                }
                let (text, offsets) = blob.as_ref().unwrap();
                Some(std::sync::Arc::from(crate::model::blob_match_indices(
                    text, offsets, query,
                )))
            }
            _ => {
                *slot = Some((key.0, key.1, key.2, 1, None));
                None
            }
        }
    }

    pub fn liked_filtered_indices(&self, query: &str) -> std::sync::Arc<[u32]> {
        let key = (
            query.to_string(),
            self.liked_gen,
            self.liked.as_ptr() as usize,
            self.liked.len(),
        );
        if let Some((q, v, p, l, data)) = &*self.liked_filter_snap.borrow()
            && q == &key.0
            && *v == key.1
            && *p == key.2
            && *l == key.3
        {
            return data.clone();
        }
        let blobbed = (query.is_ascii() && !query.contains('\n'))
            .then(|| self.blob_indices_for(query))
            .flatten();
        let data: std::sync::Arc<[u32]> = match blobbed {
            Some(indices) => indices,
            None => {
                let owned: Vec<u32> = self
                    .liked
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| crate::model::track_matches_query(t, query))
                    .map(|(i, _)| i as u32)
                    .collect();
                std::sync::Arc::from(owned)
            }
        };
        *self.liked_filter_snap.borrow_mut() = Some((key.0, key.1, key.2, key.3, data.clone()));
        data
    }

    pub fn detail_filtered_indices(
        &self,
        tracks: &[TrackRow],
        query: &str,
    ) -> std::sync::Arc<[u32]> {
        let key = (
            query.to_string(),
            self.detail_gen,
            tracks.as_ptr() as usize,
            tracks.len(),
        );
        if let Some((q, v, p, l, data)) = &*self.detail_filter_snap.borrow()
            && q == &key.0
            && *v == key.1
            && *p == key.2
            && *l == key.3
        {
            return data.clone();
        }
        let data: std::sync::Arc<[u32]> = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| crate::model::track_matches_query(t, query))
            .map(|(i, _)| i as u32)
            .collect::<Vec<_>>()
            .into();
        *self.detail_filter_snap.borrow_mut() = Some((key.0, key.1, key.2, key.3, data.clone()));
        data
    }

    /// Unfiltered Liked snapshot, keyed by the dedicated liked generation.
    pub fn liked_snapshot(&self) -> std::sync::Arc<[TrackRow]> {
        let key = (
            self.liked_gen,
            self.liked.as_ptr() as usize,
            self.liked.len(),
        );
        if let Some((g, p, l, data)) = &*self.liked_snap.borrow()
            && (*g, *p, *l) == key
        {
            return data.clone();
        }
        let data: std::sync::Arc<[TrackRow]> = std::sync::Arc::from(&self.liked[..]);
        *self.liked_snap.borrow_mut() = Some((key.0, key.1, key.2, data.clone()));
        data
    }

    pub fn liked_context_uri(&self) -> String {
        if self.user_id.is_empty() {
            "spotify:collection:liked".to_string()
        } else {
            format!("spotify:user:{}:collection", self.user_id)
        }
    }

    pub fn save_settings_from_inputs(&mut self) {
        let client_id = self.client_id_input.text.trim().to_string();
        self.settings.client_id = (!client_id.is_empty()).then_some(client_id);
        let name = self.device_name_input.text.trim().to_string();
        self.settings.device_name = if name.is_empty() {
            "Ferrite".to_string()
        } else {
            name
        };
        store::save_settings(&self.settings.clone());
    }

    /// Flush live previews (EQ sliders/curve drags, sliders) and unsubmitted
    /// settings-field edits on quit. Live-preview controls update `settings`
    /// before writing it, so saving unconditionally captures a mid-drag value;
    /// the shared EQ params are authoritative and copied back first.
    fn flush_pending_settings(&mut self) {
        let params = *self.eq_params.read().unwrap_or_else(|e| e.into_inner());
        self.settings.eq = params;
        let client_id = self.client_id_input.text.trim().to_string();
        let cid_saved = self.settings.client_id.clone().unwrap_or_default();
        let device_input = self.device_name_input.text.trim().to_string();
        let device_saved = if self.settings.device_name.is_empty() {
            "Ferrite".to_string()
        } else {
            self.settings.device_name.clone()
        };
        let device = if device_input.is_empty() {
            "Ferrite".to_string()
        } else {
            device_input
        };
        if client_id != cid_saved || device != device_saved {
            self.save_settings_from_inputs();
        } else {
            store::save_settings(&self.settings.clone());
        }
    }

    pub(crate) fn apply_login(&mut self, client: Arc<Client>, profile: Profile) {
        self.session += 1;
        self.user_id = profile.id.clone();
        self.display_name = Some(profile.display_name.clone());
        self.product = profile.product.clone();
        if !profile.id.is_empty() && !profile.display_name.is_empty() {
            self.settings.profile_id = Some(profile.id.clone());
            self.settings.profile_name = Some(profile.display_name.clone());
            store::save_settings(&self.settings.clone());
        }
        self.api = Some(client);
        self.login_url = None;
        self.queue_uris.clear();
        self.status = None;
        self.status_set_at = None;
        self.busy = false;
        // Land on a populated page (whichever is showing) with live playback state.
        match self.page {
            Page::Home => self.ensure_home(),
            Page::Playlists => self.ensure_playlists(),
            Page::Albums => self.ensure_albums(),
            Page::Artists => self.ensure_artists(),
            _ => self.ensure_liked(),
        }
        if !self.settings.pinned_playlists.is_empty() {
            self.ensure_playlists();
        }
        self.refresh_player();
        #[cfg(target_os = "linux")]
        self.start_mpris();
    }

    // -- navigation & library loads --------------------------------------------

    pub fn is_playlist_pinned(&self, id: &str) -> bool {
        self.settings.pinned_playlists.iter().any(|p| p == id)
    }

    /// Persist a local pin/unpin for a playlist (newest pin first).
    pub fn toggle_playlist_pin(&mut self, id: &str) {
        toggle_pin_state(&mut self.settings.pinned_playlists, id);
        store::save_settings(&self.settings);
        self.warm_pinned_playlist_art();
        self.version += 1;
    }

    /// Display order for the Playlists page: pinned playlists first (in pin
    /// order), then the rest in server order. Values index `self.playlists`.
    pub fn ordered_playlist_indices(&self) -> Vec<usize> {
        compute_playlist_order(&self.settings.pinned_playlists, &self.playlists)
    }

    pub fn open_page(&mut self, page: Page) {
        self.reset_prefetch_view();
        self.context_menu = None;
        self.status = None;
        self.status_set_at = None;
        self.confirm_sign_out = false;
        self.account_confirm_sign_out = false;
        self.selected_id = None;
        self.hovered_id = None;
        self.hovered_link = None;
        self.focused_row = None;
        if page != Page::Detail {
            self.detail_seq += 1;
            self.detail_loading = false;
            self.detail_more_loading = false;
            self.detail_error = None;
            self.detail_pending = None;
        }
        if page != Page::Detail {
            self.nav_history.clear();
        }
        self.page = page;
        if let Some(key) = page.saved_key()
            && self.settings.last_page != key
        {
            self.settings.last_page = key.to_string();
            store::save_settings(&self.settings);
        }
        self.popover = None;
        match page {
            Page::Home => self.ensure_home(),
            Page::Liked => self.ensure_liked(),
            Page::Playlists => self.ensure_playlists(),
            Page::Albums => self.ensure_albums(),
            Page::Artists => self.ensure_artists(),
            _ => {}
        }
    }

    pub fn on_search_edit(&mut self) {
        self.focused_row = None;
        let query = self.search_input.text.trim().to_string();
        self.search_query = query.clone();
        self.search_offsets = [0; 4];
        self.search_pending_offset = 0;
        self.search_pending_kind = 0;
        self.search_append = false;
        self.search_failed_append = false;
        if query.chars().count() < 2 {
            // Cancel in-flight work so a late landing can't resurrect results
            // for a query the user has already cleared.
            self.search.cancel();
            self.search_pending = false;
            self.search_error = None;
            if self.search_ran || !self.search_results.tracks.is_empty() {
                self.search_results = SearchResults::default();
                self.search_results_query.clear();
                self.search_ran = false;
                self.version += 1;
            }
            return;
        }
        let Some(api) = self.api() else {
            self.search.cancel();
            self.search_pending = false;
            self.search_append = false;
            return;
        };
        self.search_pending = true;
        self.search_error = None;
        self.search.request(query.clone(), move |q| {
            api.search(&q, 0)
                .map(|r| (q.clone(), r))
                .map_err(|e| (q, e))
        });
    }

    /// Server-consumed result count for a filter kind (1 Tracks, 2 Albums,
    /// 3 Artists, 4 Playlists), based on that kind's own landed page offset.
    pub fn search_consumed(&self, filter: u8) -> u32 {
        search_slot(filter).map_or(0, |slot| {
            search_consumed_from_offset(self.search_offsets[slot])
        })
    }

    pub fn show_more_search(&mut self) {
        let Some((filter, offset)) =
            next_search_page_offset(&self.search_offsets, self.search_filter)
        else {
            return;
        };
        if self.search_consumed(filter) >= search_total_for(&self.search_results, filter) {
            return;
        }
        self.request_more_search(filter, offset);
    }

    fn request_more_search(&mut self, kind: u8, offset: u32) {
        if self.search_pending
            || self.search_query.chars().count() < 2
            || self.search_results_query != self.search_query
            || search_slot(kind).is_none()
        {
            return;
        }
        let Some(api) = self.api() else { return };
        // Offset applies only when the page lands (poll); an error keeps the
        // old per-kind offset so a retry re-requests the same page instead of
        // skipping it.
        self.search_pending_kind = kind;
        self.search_pending_offset = offset;
        self.search_append = true;
        self.search_pending = true;
        self.search_error = None;
        self.search_failed_append = false;
        let query = self.search_query.clone();
        self.search.request(query, move |q| {
            api.search(&q, offset)
                .map(|r| (q.clone(), r))
                .map_err(|e| (q, e))
        });
    }

    /// Retry after a surfaced search error: repeat a failed "Show more" append
    /// for the result kind it targeted, or rerun a failed fresh search.
    pub fn retry_search_error(&mut self) {
        self.search_error = None;
        if self.search_failed_append {
            self.search_failed_append = false;
            let kind = self.search_pending_kind;
            let offset = self.search_pending_offset;
            self.request_more_search(kind, offset);
        } else {
            self.on_search_edit();
        }
    }

    /// Liked filter edits: filtering only covers loaded tracks, so a non-empty query
    /// loads every remaining page first (meta line says "loading" until then).
    pub fn on_liked_filter_change(&mut self) {
        self.focused_row = None;
        self.version += 1;
        let query = self.liked_filter_input.text.trim().to_string();
        if query.is_empty() {
            self.liked_load_all = false;
            return;
        }
        if self.liked_server_offset < self.liked_raw_total {
            self.liked_load_all = true;
            if !self.liked_loading {
                self.fetch_liked(self.liked_server_offset);
            }
        }
    }

    pub fn close_create_playlist(&mut self) {
        self.context_menu = None;
        self.show_create_playlist = false;
        self.new_playlist_name = TextEdit::new("");
        self.create_playlist_error = None;
        self.pending_add_uri = None;
    }

    // -- login ---------------------------------------------------------------------

    pub fn sign_out(&mut self) {
        self.session += 1;
        // Take the sender up front so no new command can be queued after this
        // point; the old player is shut down before account caches are cleared.
        let old_player_tx = self.player_tx.take();
        self.api = None;
        self.display_name = None;
        self.product.clear();
        self.user_id.clear();
        self.status = None;
        self.busy = false;
        self.login_url = None;
        self.confirm_sign_out = false;
        self.account_confirm_sign_out = false;
        self.seq += 1;
        self.playlists.clear();
        self.playlists_seq += 1;
        self.liked.clear();
        self.liked_gen += 1;
        self.liked_cache_loading = false;
        self.liked_cache_done = false;
        self.liked_cache_seq += 1;
        self.detail_gen += 1;
        {
            let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
            pre.epoch += 1;
            pre.queue.clear();
            pre.pending = None;
            pre.timer_scheduled = false;
            for set in &mut pre.in_flight {
                set.clear();
            }
            for set in &mut pre.done {
                set.clear();
            }
        }
        self.albums.clear();
        self.albums_seq += 1;
        self.artists.clear();
        self.artists_seq += 1;
        self.detail = None;
        self.detail_pending = None;
        self.nav_history.clear();
        self.detail_seq += 1;
        self.lyrics_seq += 1;
        self.lyrics = LyricsState::default();
        self.detail_loading = false;
        self.detail_more_loading = false;
        self.detail_next_offset = 0;
        self.origin_page = None;
        self.detail_error = None;
        self.detail_is_artist = false;
        self.like_state.clear();
        self.search_results = SearchResults::default();
        self.search_ran = false;
        self.playback = playback_after_sign_out(self.settings.volume);
        self.target = crate::playback::Target::default();
        self.restart_at = None;
        self.audio_dirty = false;
        self.eq_delete_confirm = None;
        self.eq_drag_band = None;
        self.eq_drag_orig = None;
        self.devices.clear();
        self.devices_seq += 1;
        self.queue_seq += 1;
        self.devices_loading = false;
        self.queue_loading = false;
        self.popover = None;
        self.context_menu = None;
        self.status_set_at = None;
        self.search.cancel();
        self.search_pending = false;
        self.search_query.clear();
        self.search_results_query.clear();
        self.search_error = None;
        self.search_append = false;
        self.search_offsets = [0; 4];
        self.search_pending_offset = 0;
        self.search_pending_kind = 0;
        self.search_filter = 0;
        self.search_failed_append = false;
        self.liked_total = 0;
        self.search_input = TextEdit::new("");
        self.liked_filter_input = TextEdit::new("");
        self.detail_filter_input = TextEdit::new("");
        self.detail_filter_snap.borrow_mut().take();
        self.home_recent_expanded = false;
        self.home_top_expanded = false;
        self.home_artists_expanded = false;
        self.home_recent.clear();
        self.home_top_tracks.clear();
        self.home_top_artists.clear();
        self.home_loading = false;
        self.home_recent_tried = false;
        self.home_top_tried = false;
        self.home_artists_tried = false;
        self.home_recent_failed = false;
        self.home_error = None;
        self.home_top_failed = false;
        self.home_artists_failed = false;
        self.home_seq += 1;
        self.liked_seq += 1;
        self.liked_load_all = false;
        self.liked_loading = false;
        self.liked_removals.clear();
        self.liked_raw_total = 0;
        self.liked_unlisted_likes.clear();
        self.like_gen.clear();
        self.liked_pending_toggles.clear();
        self.liked_pending_offset = None;
        self.last_heart_press = None;
        self.liked_server_offset = 0;
        self.selected_id = None;
        self.hovered_id = None;
        self.hovered_link = None;
        self.focused_row = None;
        self.show_create_playlist = false;
        self.creating_playlist = false;
        self.create_playlist_error = None;
        self.pending_add_uri = None;
        self.new_playlist_name = TextEdit::new("");
        self.queue_tracks.clear();
        self.queue_uris.clear();
        self.queue_current = None;
        self.status_dismissed = None;
        self.detail_error = None;
        self.art.clear();
        self.settings.profile_name = None;
        self.settings.profile_id = None;
        self.settings.last_page = "home".to_string();
        self.settings.lyrics_track_offsets.clear();
        self.lyrics_timing_open = false;
        self.pending_restore = None;
        self.playback.session_origin = None;
        self.playback.session_saved_at = None;
        store::save_settings(&self.settings);
        // Stop the old player and drop its sender before clearing account
        // data. Give librespot's cache writer a moment to finish so a late
        // write can't recreate the cache after it is removed.
        if let Some(tx) = old_player_tx {
            shutdown_player_sender(tx);
            std::thread::sleep(Duration::from_millis(250));
        }
        // Bump CLEAR_GEN before clearing cache so queued Liked saves from the
        // old session are discarded instead of resurrecting liked.json.
        store::clear_refresh_token();
        store::clear_cache();
        #[cfg(target_os = "linux")]
        self.publish_mpris();
    }

    pub fn toggle_popover(&mut self, pop: Pop) {
        // Switching/closing popovers never carries an armed account confirm.
        self.account_confirm_sign_out = false;
        self.popover = if self.popover == Some(pop) {
            None
        } else {
            Some(pop)
        };
        if self.popover == Some(pop) {
            match pop {
                Pop::Devices => self.refresh_devices(),
                Pop::Queue => self.refresh_queue(),
                Pop::Account => {}
            }
        }
    }
}

fn toggle_pin_state(pinned: &mut Vec<String>, id: &str) {
    if let Some(pos) = pinned.iter().position(|p| p == id) {
        pinned.remove(pos);
    } else {
        pinned.insert(0, id.to_string());
    }
}

fn compute_playlist_order(pinned: &[String], playlists: &[PlaylistSummary]) -> Vec<usize> {
    let index: HashMap<&str, usize> = playlists
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id.as_str(), i))
        .collect();
    let mut taken = vec![false; playlists.len()];
    let mut out = Vec::with_capacity(playlists.len());
    for id in pinned {
        if let Some(&i) = index.get(id.as_str())
            && !taken[i]
        {
            taken[i] = true;
            out.push(i);
        }
    }
    for (i, &is_taken) in taken.iter().enumerate() {
        if !is_taken {
            out.push(i);
        }
    }
    out
}

const SEARCH_PAGE_SIZE: u32 = 10;

fn search_slot(filter: u8) -> Option<usize> {
    match filter {
        1 => Some(0),
        2 => Some(1),
        3 => Some(2),
        4 => Some(3),
        _ => None,
    }
}

fn search_consumed_from_offset(page_start: u32) -> u32 {
    page_start.saturating_add(SEARCH_PAGE_SIZE)
}

fn next_search_page_offset(offsets: &[u32; 4], filter: u8) -> Option<(u8, u32)> {
    let slot = search_slot(filter)?;
    Some((filter, offsets[slot].saturating_add(SEARCH_PAGE_SIZE)))
}

fn search_total_for(results: &SearchResults, kind: u8) -> u32 {
    match kind {
        1 => results.tracks_total,
        2 => results.albums_total,
        3 => results.artists_total,
        4 => results.playlists_total,
        _ => 0,
    }
}

fn playback_after_sign_out(volume: f32) -> PlaybackState {
    let mut playback = PlaybackState::default();
    playback.volume = if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        Settings::default().volume
    };
    playback
}

/// Deliver Shutdown to the old player without blocking the UI if its command
/// queue is momentarily full. The detached helper owns the sender until the
/// command is queued (or the receiver is gone), then drops it.
fn shutdown_player_sender(tx: crate::player::CmdSender) {
    match tx.try_send(crate::player::PlayerCmd::Shutdown) {
        Ok(()) | Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
        Err(tokio::sync::mpsc::error::TrySendError::Full(cmd)) => {
            let _ = std::thread::Builder::new()
                .name("ferrite-player-shutdown".into())
                .spawn(move || {
                    let _ = tx.blocking_send(cmd);
                });
        }
    }
}

fn login_item_options(settings: &Settings) -> rune::LoginItemOptions {
    let mut options = rune::LoginItemOptions::new()
        .app_id("dev.ferrite.Ferrite")
        .display_name("Ferrite");
    if let Some(arg) = store::StartupMode::from_stored(&settings.startup_mode).login_arg() {
        options = options.arg(arg);
    }
    options
}

/// Window close hook: stay alive in the tray when background mode is on,
/// otherwise quit the app normally. Hiding does not depend on a tray host:
/// desktops without one (for example GNOME) restore the window when Ferrite
/// is relaunched via single-instance `open()`.
pub fn on_close(s: &mut State, tx: &mut Tx) {
    if !s.settings.run_in_background {
        tx.quit();
    }
}

/// `AppSpec::poll` hook: drain search results, drive remote playback polling/interpolation.
/// Flush pending edits and the local playback session synchronously before the
/// app exits so the latest volume/EQ/settings/track state survives a close.
pub fn on_quit(s: &mut State, _tx: &mut Tx) {
    s.flush_volume_wheel();
    s.flush_pending_settings();
    s.persist_local_session(true);
}

pub fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    let tray_events: Vec<rune::TrayEvent> = s
        .tray_events
        .as_ref()
        .map(|rx| rx.try_iter().collect())
        .unwrap_or_default();
    for event in tray_events {
        match event {
            rune::TrayEvent::Activate { token } => {
                if let Some(handle) = s.handle() {
                    if let Some(token) = token {
                        handle.activate(token);
                    } else {
                        handle.open();
                    }
                }
            }
            rune::TrayEvent::Menu(id) => match id.as_str() {
                "show" => {
                    if let Some(handle) = s.handle() {
                        handle.open();
                    }
                }
                "quit" => tx.quit(),
                _ => {}
            },
            _ => {}
        }
    }
    if let Some(api) = s.api()
        && api.take_save_warning()
    {
        s.status = Some(
            "Your sign-in couldn't be saved on this device \u{2014} you may be signed out next launch."
                .to_string(),
        );
        changed = true;
    }
    if let Some(result) = s.search.take() {
        match result {
            Ok((landed_query, mut results)) => {
                // Drop landings for a query the user has moved past (or cleared).
                if landed_query == s.search_query && landed_query.chars().count() >= 2 {
                    let urls: Vec<String> =
                        results.tracks.iter().filter_map(|t| t.art(64)).collect();
                    let like_uris: Vec<String> =
                        results.tracks.iter().map(|t| t.uri.clone()).collect();
                    if s.search_append && s.search_results_query == landed_query {
                        let kind = s.search_pending_kind;
                        if let Some(slot) = search_slot(kind) {
                            // Append only the result type that asked for the page:
                            // the search endpoint's offset is shared across types,
                            // so other types keep their own loaded range and offset.
                            match kind {
                                1 => {
                                    let mut seen: std::collections::HashSet<String> = s
                                        .search_results
                                        .tracks
                                        .iter()
                                        .map(|t| t.id.clone())
                                        .collect();
                                    for t in results.tracks.drain(..) {
                                        if seen.insert(t.id.clone()) {
                                            s.search_results.tracks.push(t);
                                        }
                                    }
                                    s.search_results.tracks_total = results.tracks_total;
                                }
                                2 => {
                                    let mut seen: std::collections::HashSet<String> = s
                                        .search_results
                                        .albums
                                        .iter()
                                        .map(|a| a.id.clone())
                                        .collect();
                                    for a in results.albums.drain(..) {
                                        if seen.insert(a.id.clone()) {
                                            s.search_results.albums.push(a);
                                        }
                                    }
                                    s.search_results.albums_total = results.albums_total;
                                }
                                3 => {
                                    let mut seen: std::collections::HashSet<String> = s
                                        .search_results
                                        .artists
                                        .iter()
                                        .map(|a| a.id.clone())
                                        .collect();
                                    for a in results.artists.drain(..) {
                                        if seen.insert(a.id.clone()) {
                                            s.search_results.artists.push(a);
                                        }
                                    }
                                    s.search_results.artists_total = results.artists_total;
                                }
                                4 => {
                                    let mut seen: std::collections::HashSet<String> = s
                                        .search_results
                                        .playlists
                                        .iter()
                                        .map(|p| p.id.clone())
                                        .collect();
                                    for p in results.playlists.drain(..) {
                                        if seen.insert(p.id.clone()) {
                                            s.search_results.playlists.push(p);
                                        }
                                    }
                                    s.search_results.playlists_total = results.playlists_total;
                                }
                                _ => {}
                            }
                            s.search_offsets[slot] = s.search_pending_offset;
                        }
                    } else {
                        s.search_results = results;
                        s.search_offsets = [0; 4];
                    }
                    s.search_results_query = landed_query;
                    s.search_pending = false;
                    s.search_append = false;
                    s.search_pending_offset = 0;
                    s.search_pending_kind = 0;
                    s.search_failed_append = false;
                    s.search_error = None;
                    s.search_ran = true;
                    s.request_like_states(like_uris);
                    if let Some(handle) = s.handle() {
                        for url in urls {
                            s.art.request(&url, 40.0, &handle);
                        }
                        // Warm non-track section art too (summary rows are cache-only).
                        let extra: Vec<(String, f32)> = s
                            .search_results
                            .albums
                            .iter()
                            .filter_map(|a| {
                                crate::model::pick_image(&a.images, 96).map(|u| (u, 44.0))
                            })
                            .chain(s.search_results.artists.iter().filter_map(|a| {
                                crate::model::pick_image(&a.images, 96).map(|u| (u, 44.0))
                            }))
                            .chain(s.search_results.playlists.iter().filter_map(|p| {
                                crate::model::pick_image(&p.images, 96).map(|u| (u, 44.0))
                            }))
                            .collect();
                        for (url, size) in extra {
                            s.art.request(&url, size, &handle);
                        }
                    }
                } else if !s.search.is_pending() {
                    // Dropped landing with no successor in flight: don't strand
                    // the spinner/append state forever.
                    s.search_pending = false;
                    s.search_append = false;
                }
            }
            Err((landed_query, e)) => {
                if landed_query == s.search_query {
                    // Rollback: offsets only advance on a successful landing.
                    // Keep the failed append's kind/offset for its Retry.
                    s.search_failed_append = s.search_append;
                    s.search_pending = false;
                    s.search_append = false;
                    s.search_error = Some(e);
                    if !s.search_failed_append {
                        s.search_pending_offset = 0;
                        s.search_pending_kind = 0;
                    }
                } else if !s.search.is_pending() {
                    s.search_pending = false;
                    s.search_append = false;
                }
            }
        }
        s.version += 1;
        changed = true;
    }
    if let Some(at) = s.restart_at
        && Instant::now() >= at
    {
        s.restart_at = None;
        s.restart_player_with_settings();
        changed = true;
    }
    if s.playback
        .volume_wheel_due
        .is_some_and(|due| Instant::now() >= due)
    {
        s.flush_volume_wheel();
    }
    if let Some(due) = s.playback.volume_wheel_due {
        let now = Instant::now();
        if due > now {
            tx.wake_after(due - now);
        }
    }
    changed |= s.poll_playback(clock);
    let lyrics_poll = s.poll_lyrics(clock, tx);
    let lyrics_animate = lyrics_poll.animate;
    changed |= lyrics_poll.changed;
    // Self-heal: a success timestamp whose status was overwritten/cleared
    // elsewhere must not arm the 1Hz wake forever.
    if s.status_set_at.is_some()
        && !s
            .status
            .as_deref()
            .is_some_and(|st| st.starts_with("Added to "))
    {
        s.status_set_at = None;
    }
    if s.restart_at.is_some() || s.playback.play_pending.is_some() || s.status_set_at.is_some() {
        tx.wake_at(clock + 1.0);
    }
    // Success statuses ("Added to X") auto-expire; errors stay until dismissed.
    if s.status
        .as_deref()
        .is_some_and(|st| st.starts_with("Added to "))
        && s.status_set_at
            .is_some_and(|at| at.elapsed() > Duration::from_secs(3))
    {
        s.status = None;
        s.status_set_at = None;
        changed = true;
    }
    if s.api().is_some() && (s.player_tx.is_none() || !s.is_local_target()) {
        // Keep poll re-entering only while remote polling is active (local playback
        // pushes events instead). At rest the host draws no frames and would
        // otherwise never poll again; 1s cadence drives the 5s remote fetch +
        // seek interpolation without a wake loop.
        tx.wake_at(clock + 1.0);
    }
    if changed {
        if lyrics_animate {
            // Auto line switches glide the scroll and play the active-line
            // entrance instead of snapping under the poll's default instant commit.
            tx.animated();
        } else {
            tx.instant();
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::{
        Page, compute_playlist_order, login_item_options, next_search_page_offset,
        playback_after_sign_out, search_consumed_from_offset, search_slot, search_total_for,
        toggle_pin_state,
    };
    use crate::model::{PlaylistSummary, RawUser, SearchResults, TrackCount};
    use crate::store::{Settings, StartupMode};

    fn playlist(id: &str) -> PlaylistSummary {
        PlaylistSummary {
            id: id.to_string(),
            name: String::new(),
            owner: RawUser::default(),
            images: Vec::new(),
            tracks: TrackCount::default(),
            items: TrackCount::default(),
        }
    }

    #[test]
    fn sign_out_playback_preserves_settings_volume_and_clears_snapshot() {
        let mut playback = playback_after_sign_out(0.37);
        assert!((playback.volume - 0.37).abs() < 1e-6);
        assert!(playback.track().is_none());
        assert!(!playback.is_playing());
        assert!((playback_after_sign_out(2.0).volume - 1.0).abs() < 1e-6);
        assert!((playback_after_sign_out(-0.5).volume - 0.0).abs() < 1e-6);
        let snapshot = crate::model::PlayerSnapshot {
            context_uri: None,
            track: None,
            is_playing: true,
            progress_ms: 0,
            duration_ms: 0,
            shuffle: false,
            repeat: Default::default(),
            device: None,
        };
        playback.show(snapshot);
        assert!(playback.snapshot.is_some());
        let reset = playback_after_sign_out(0.42);
        assert!(reset.snapshot.is_none());
    }

    #[test]
    fn search_pagination_tracks_offsets_per_result_type() {
        assert_eq!(search_slot(0), None);
        assert_eq!(search_slot(1), Some(0));
        assert_eq!(search_slot(2), Some(1));
        assert_eq!(search_slot(3), Some(2));
        assert_eq!(search_slot(4), Some(3));
        assert_eq!(search_slot(5), None);

        let mut offsets = [0u32; 4];
        // Loading a second Tracks page advances only Tracks' offset.
        offsets[0] = 10;
        assert_eq!(search_consumed_from_offset(offsets[0]), 20);
        assert_eq!(search_consumed_from_offset(offsets[1]), 10);
        assert_eq!(next_search_page_offset(&offsets, 1), Some((1, 20)));
        // Switching to Albums requests Albums' own next page, not Tracks' 20.
        assert_eq!(next_search_page_offset(&offsets, 2), Some((2, 10)));
        assert_eq!(next_search_page_offset(&offsets, 3), Some((3, 10)));
        assert_eq!(next_search_page_offset(&offsets, 4), Some((4, 10)));
        assert_eq!(next_search_page_offset(&offsets, 0), None);
    }

    #[test]
    fn login_item_options_carry_startup_mode_argument() {
        let normal = Settings {
            startup_mode: StartupMode::Normal.as_str().to_string(),
            ..Settings::default()
        };
        assert!(login_item_options(&normal).launch_args().is_empty());
        let minimized = Settings {
            startup_mode: StartupMode::Minimized.as_str().to_string(),
            ..Settings::default()
        };
        assert_eq!(
            login_item_options(&minimized).launch_args(),
            ["--minimized".to_string()].as_slice()
        );
        let background = Settings {
            startup_mode: StartupMode::Background.as_str().to_string(),
            ..Settings::default()
        };
        assert_eq!(
            login_item_options(&background).launch_args(),
            ["--background".to_string()].as_slice()
        );
    }

    #[test]
    fn saved_page_parsing_roundtrips_only_savable_pages() {
        let pages = [
            (Page::Home, "home"),
            (Page::Liked, "liked"),
            (Page::Playlists, "playlists"),
            (Page::Albums, "albums"),
            (Page::Artists, "artists"),
            (Page::Search, "search"),
        ];
        for (page, key) in pages {
            assert_eq!(page.saved_key(), Some(key));
            assert!(Page::from_saved(key) == Some(page));
        }
        for page in [Page::Settings, Page::Eq, Page::Detail] {
            assert_eq!(page.saved_key(), None);
        }
        for raw in ["", "Home", "detail", "settings", "eq", "unknown"] {
            assert!(Page::from_saved(raw).is_none());
        }
    }

    #[test]
    fn search_offsets_saturate_and_totals_cover_all_kinds() {
        assert_eq!(search_consumed_from_offset(0), 10);
        assert_eq!(search_consumed_from_offset(u32::MAX), u32::MAX);
        let offsets = [u32::MAX; 4];
        assert_eq!(next_search_page_offset(&offsets, 1), Some((1, u32::MAX)));
        assert_eq!(next_search_page_offset(&offsets, 4), Some((4, u32::MAX)));
        assert_eq!(next_search_page_offset(&offsets, 5), None);

        let results = SearchResults {
            tracks_total: 11,
            albums_total: 22,
            artists_total: 33,
            playlists_total: 44,
            ..Default::default()
        };
        assert_eq!(search_total_for(&results, 1), 11);
        assert_eq!(search_total_for(&results, 2), 22);
        assert_eq!(search_total_for(&results, 3), 33);
        assert_eq!(search_total_for(&results, 4), 44);
        assert_eq!(search_total_for(&results, 0), 0);
        assert_eq!(search_total_for(&results, 5), 0);
    }

    #[test]
    fn playlist_pin_toggle_and_ordering_skip_unknown_and_duplicate_ids() {
        let mut pins = Vec::new();
        toggle_pin_state(&mut pins, "a");
        assert_eq!(pins, vec!["a".to_string()]);
        toggle_pin_state(&mut pins, "b");
        assert_eq!(pins, vec!["b".to_string(), "a".to_string()]);
        toggle_pin_state(&mut pins, "c");
        assert_eq!(
            pins,
            vec!["c".to_string(), "b".to_string(), "a".to_string()]
        );
        toggle_pin_state(&mut pins, "b");
        assert_eq!(pins, vec!["c".to_string(), "a".to_string()]);
        toggle_pin_state(&mut pins, "b");
        assert_eq!(
            pins,
            vec!["b".to_string(), "c".to_string(), "a".to_string()]
        );

        let playlists = vec![playlist("a"), playlist("b"), playlist("c"), playlist("d")];
        let stored_pins = vec![
            "missing".to_string(),
            "c".to_string(),
            "a".to_string(),
            "a".to_string(),
            "unknown".to_string(),
        ];
        assert_eq!(
            compute_playlist_order(&stored_pins, &playlists),
            vec![2, 0, 1, 3]
        );
        assert_eq!(compute_playlist_order(&[], &playlists), vec![0, 1, 2, 3]);
        let all_pins = vec!["d".to_string(), "b".to_string()];
        assert_eq!(
            compute_playlist_order(&all_pins, &playlists),
            vec![3, 1, 0, 2]
        );
        assert!(compute_playlist_order(&stored_pins, &[]).is_empty());
    }

    #[test]
    fn sign_out_replaces_non_finite_volume_with_default() {
        let fallback = Settings::default().volume;
        for volume in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let playback = playback_after_sign_out(volume);
            assert!((playback.volume - fallback).abs() < 1e-6);
        }
    }
}
