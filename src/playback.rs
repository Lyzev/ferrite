//! Playback routing + now-playing state. Ferrite is its own Spotify Connect device
//! (local, via the player thread) by default — that's the point of the app. Explicitly
//! transferring to another device in the picker switches commands to the Web API
//! remote path until you transfer back.

use crate::api::Client;
use crate::model::{Device, PlayerSnapshot, RepeatMode, TrackRow};
use crate::player::{PlayerCfg, PlayerCmd};
use crate::state::State;
use crate::store;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Synthetic playback contexts for list-based surfaces (no Spotify context URI
/// exists for these sections). Resolved against State at play time so the
/// queue contains the section and continues past the clicked track.
pub const CONTEXT_HOME_RECENT: &str = "ferrite:list:home-recent";
pub const CONTEXT_HOME_TOP_TRACKS: &str = "ferrite:list:home-top-tracks";
pub const CONTEXT_SEARCH_TRACKS: &str = "ferrite:list:search-tracks";

type NoDeviceFallback = Box<dyn FnOnce(&mut State) + Send>;

#[derive(Clone, PartialEq, Default, Debug)]
pub enum Target {
    #[default]
    Local,
    Remote(String),
}

/// Last local playback session, persisted so a restart can restore the queue,
/// current track and position paused once no other device is playing.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct SavedSession {
    #[serde(default)]
    pub ui_context: Option<String>,
    #[serde(default)]
    pub tracks: Option<Vec<String>>,
    #[serde(default)]
    pub current_uri: Option<String>,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat_context: bool,
    #[serde(default)]
    pub repeat_track: bool,
}

#[derive(Clone)]
pub(crate) struct SessionOrigin {
    pub ui_context: Option<String>,
    pub tracks: Option<Vec<String>>,
}

#[derive(Serialize)]
struct SavedSessionOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    ui_context: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tracks: Option<&'a [String]>,
    current_uri: Option<&'a str>,
    position_ms: u64,
    shuffle: bool,
    repeat_context: bool,
    repeat_track: bool,
}

#[derive(Default)]
pub struct PlaybackState {
    pub snapshot: Option<PlayerSnapshot>,
    /// Device the snapshot came from (identity/display), regardless of command target.
    pub device_id: Option<String>,
    pub volume: f32,
    pub display_ms: u64,
    pub(crate) anchor_ms: u64,
    pub(crate) anchor_at: Option<Instant>,
    next_poll_at: f64,
    loading: bool,
    seq: u64,
    /// Desired play state awaiting confirmation from the player (button spinner).
    pub play_pending: Option<bool>,
    pub play_pending_since: Option<Instant>,
    /// The local player thread finished building (OAuth/audio init done).
    pub player_built: bool,
    /// Context (playlist/album/artist/collection URI) currently loaded, if known.
    pub context_uri: Option<String>,
    /// How the current local queue was loaded (for paused session restore).
    pub(crate) session_origin: Option<SessionOrigin>,
    pub(crate) session_saved_at: Option<Instant>,
    /// Volume before muting, restored on unmute.
    pub prev_volume: f32,
    /// (context_uri, target) captured before an optimistic context load, restored
    /// if the load fails to start or times out unsettled. Outer None = no load pending.
    pub pending_prev_context: Option<Option<String>>,
    pub pending_prev_target: Option<Target>,
    /// Context the pending load WANTED (stamped onto its TrackStarted snapshot
    /// even if a timeout already restored the previous identity).
    pub pending_wanted_context: Option<Option<String>>,
    /// A context/queue load is in flight (survives timeout-restore until its
    /// confirmation/failure settles it) -- distinct from the prev pair.
    pub load_in_flight: bool,
    /// Desired state of a timed-out pending command, retained so the timeout
    /// status clears only when a snapshot/event actually confirms that state
    /// (not on the next unrelated poll).
    pub timed_out_desired: Option<bool>,
    pub volume_before_drag: Option<f32>,
    pub load_seq: u64,
    /// Every transport command generation (remote_cmd stale-error guard).
    /// Distinct from load_seq, which only load entry points bump -- plain
    /// play/pause must not invalidate the seq stamped on Load events.
    pub cmd_seq: u64,
    /// Scrub preview position while dragging the seek slider (wins over the
    /// polled/interpolated position so drags don't snap back mid-drag).
    pub seek_preview: Option<u64>,
    /// Shuffle/repeat loaded from a saved session, applied to the snapshot
    /// built when the paused restore lands, then consumed.
    pub(crate) restore_controls: Option<(bool, RepeatMode)>,
    /// Fractional percent carried between precise (trackpad) wheel events so
    /// slow scrolls still step the rounded volume display.
    pub(crate) volume_wheel_remainder: f32,
    /// When set, a wheel-scrolled volume is shown immediately but the actual
    /// player/API update is delayed until scrolling settles (or this deadline).
    pub(crate) volume_wheel_due: Option<Instant>,
    /// Local playback was explicitly stopped (MPRIS Stop / player stop), not
    /// merely paused; reflected by MPRIS PlaybackStatus.
    pub stopped: bool,
    /// The local Spirc lost active-session ownership to another Connect device.
    pub local_inactive: bool,
    /// The local player currently has a loaded track/session. False after a
    /// fresh build or a build failure; Play must restore the UI snapshot then.
    pub local_loaded: bool,
    /// One post-command refresh must not undo an explicit target change from a
    /// stale `/me/player` response (transfer/play commands can lag briefly).
    pub(crate) hold_target_once: bool,
}

/// Quiet period after the last volume-wheel event before committing the
/// volume to the player / remote API / settings file.
pub(crate) const VOLUME_WHEEL_SETTLE: Duration = Duration::from_millis(180);

/// Context identity with collection-URI canonicalization: Spotify spells Liked
/// Songs several ways (`spotify:collection:liked`, `spotify:user:{id}:collection`);
/// all of them are the same context.
pub(crate) fn same_context(a: &str, b: &str) -> bool {
    fn canonical(u: &str) -> &str {
        if u.contains(":collection") {
            "spotify:collection:liked"
        } else {
            u
        }
    }
    canonical(a) == canonical(b)
}

pub(crate) const PENDING_TIMEOUT_MSG: &str =
    "That didn't take effect \u{2014} the player may be busy. Try again.";

fn clear_timeout_state(timed_out_desired: &mut Option<bool>, status: &mut Option<String>) {
    *timed_out_desired = None;
    if status.as_deref() == Some(PENDING_TIMEOUT_MSG) {
        *status = None;
    }
}

fn clear_timeout_state_if_confirmed(
    timed_out_desired: &mut Option<bool>,
    status: &mut Option<String>,
    confirmed_playing: bool,
) {
    if *timed_out_desired == Some(confirmed_playing) {
        clear_timeout_state(timed_out_desired, status);
    }
}

/// Poll the Web API while the local player is absent, remote-targeted, or
/// disconnected/inactive. While a local takeover command is settling, skip
/// polling so the pre-takeover remote snapshot cannot retarget the UI.
fn should_poll_remote(
    player_present: bool,
    local_target: bool,
    local_inactive: bool,
    local_dispatch_pending: bool,
) -> bool {
    if local_target && local_inactive && local_dispatch_pending {
        return false;
    }
    !player_present || !local_target || local_inactive
}

/// Return the target implied by a polled snapshot device, or None when the
/// current target already matches (or the snapshot has no usable device).
fn reconciled_target(
    current: &Target,
    device: Option<&Device>,
    ours: Option<&str>,
) -> Option<Target> {
    let device = device.filter(|d| !d.id.is_empty())?;
    let next = if ours == Some(device.id.as_str()) {
        Target::Local
    } else {
        Target::Remote(device.id.clone())
    };
    (next != *current).then_some(next)
}

/// Whether a snapshot confirms the explicitly selected command target.
fn snapshot_matches_target(snapshot: &PlayerSnapshot, target: &Target, ours: Option<&str>) -> bool {
    match target {
        Target::Local => snapshot
            .device
            .as_ref()
            .is_none_or(|d| ours == Some(d.id.as_str())),
        Target::Remote(id) => snapshot
            .device
            .as_ref()
            .is_some_and(|d| d.id.as_str() == id.as_str()),
    }
}

fn settle_load_state(
    playback: &mut PlaybackState,
    target: &mut Target,
    restore: bool,
    keep_wanted: bool,
) {
    if restore {
        if let Some(prev) = playback.pending_prev_context.take() {
            playback.context_uri = prev;
        }
        if let Some(prev_target) = playback.pending_prev_target.take() {
            *target = prev_target;
        }
    } else {
        playback.pending_prev_context = None;
        playback.pending_prev_target = None;
    }
    if !keep_wanted {
        playback.pending_wanted_context = None;
        playback.load_in_flight = false;
    }
}

fn timeout_pending_state(
    playback: &mut PlaybackState,
    target: &mut Target,
    status: &mut Option<String>,
) {
    playback.timed_out_desired = playback.play_pending;
    playback.clear_pending();
    settle_load_state(playback, target, true, true);
    *status = Some(PENDING_TIMEOUT_MSG.to_string());
}

fn supersede_pending_state(
    playback: &mut PlaybackState,
    status: &mut Option<String>,
    desired: bool,
) {
    // A timed-out load still in flight keeps its wanted stamp: the timeout
    // message invites a transport retry press, and that press must not
    // destroy the context the loader's late confirmation will stamp.
    // (Load sites overwrite wanted right after superseding, so preserving
    // here only affects transport presses; thread FIFO keeps Load first.)
    let keep_wanted = playback.load_in_flight && playback.timed_out_desired.is_some();
    playback.timed_out_desired = None;
    if !keep_wanted {
        playback.pending_wanted_context = None;
    }
    if status.as_deref() == Some(PENDING_TIMEOUT_MSG) {
        *status = None;
    }
    playback.play_pending = Some(desired);
    playback.play_pending_since = Some(Instant::now());
    playback.cmd_seq += 1;
}

fn invalidate_pending_state(
    playback: &mut PlaybackState,
    status: &mut Option<String>,
    keep_load_seq: bool,
) {
    clear_timeout_state(&mut playback.timed_out_desired, status);
    playback.clear_pending();
    playback.cmd_seq += 1;
    if !keep_load_seq {
        playback.load_seq += 1;
    }
    playback.pending_prev_context = None;
    playback.pending_prev_target = None;
    playback.pending_wanted_context = None;
    playback.load_in_flight = false;
}

fn saved_repeat_mode(repeat_context: bool, repeat_track: bool) -> RepeatMode {
    if repeat_track {
        RepeatMode::Track
    } else if repeat_context {
        RepeatMode::Context
    } else {
        RepeatMode::Off
    }
}

fn restore_volume_pct(prev_volume: f32) -> u32 {
    if prev_volume > 0.0 {
        volume_pct(prev_volume).max(1)
    } else {
        50
    }
}

fn next_repeat_mode(current: Option<RepeatMode>) -> RepeatMode {
    match current {
        Some(RepeatMode::Off) => RepeatMode::Context,
        Some(RepeatMode::Context) => RepeatMode::Track,
        _ => RepeatMode::Off,
    }
}

fn toggled_shuffle(current: Option<bool>) -> bool {
    current.map(|on| !on).unwrap_or(true)
}

fn clamped_volume_percent(percent: u32) -> u32 {
    percent.min(100)
}

const LOCAL_UNAVAILABLE_MSG: &str = "Local player unavailable \u{2014} try again in a moment.";

/// One rounded-percent definition shared by the bar display, mute icon, and
/// toggle_mute (truncation vs rounding disagreed below 1%).
pub(crate) fn volume_pct(v: f32) -> u32 {
    (v * 100.0).round().clamp(0.0, 100.0) as u32
}

fn next_wheel_volume(current_pct: u32, remainder: f32, delta_percent: f32) -> (u32, f32) {
    let total = current_pct as f32 + remainder + delta_percent;
    let clamped = total.clamp(0.0, 100.0);
    let next = clamped.round() as u32;
    let next_remainder = if clamped <= 0.0 || clamped >= 100.0 {
        0.0
    } else {
        clamped - next as f32
    };
    (next, next_remainder)
}

/// Percent change for a vertical wheel/trackpad event over the volume control:
/// five percent per notched wheel step, smoother for precise trackpad deltas.
/// Rune's positive vertical delta moves content down (wheel up), which raises volume.
pub(crate) fn wheel_volume_delta(ev: &rune::WheelEvent) -> Option<f32> {
    let ticks = ev.ticks.filter(|t| t.is_finite()).unwrap_or(0.0);
    if ev.dy.abs() < f32::EPSILON && ticks.abs() < f32::EPSILON {
        return None;
    }
    if ticks.abs() < f32::EPSILON && ev.dx.abs() > ev.dy.abs() {
        return None;
    }
    let delta = if ticks.abs() > f32::EPSILON {
        ticks * 5.0
    } else {
        ev.dy / 24.0
    };
    (delta.abs() > f32::EPSILON).then_some(delta)
}

/// Liked Songs as an explicit remote URI list: preserve the server/display
/// order and keep the clicked track as an offset instead of moving it to index 0.
fn liked_uris_and_offset(
    liked: &[TrackRow],
    offset_uri: Option<&str>,
) -> (Vec<String>, Option<String>) {
    let uris: Vec<String> = liked
        .iter()
        .map(|t| t.uri.clone())
        .filter(|u| !u.is_empty())
        .collect();
    let offset = offset_uri
        .filter(|off| uris.iter().any(|u| u == *off))
        .map(str::to_string);
    (uris, offset)
}

impl PlaybackState {
    pub(crate) fn clear_pending(&mut self) {
        self.play_pending = None;
        self.play_pending_since = None;
    }

    pub(crate) fn mark_paused(&mut self) {
        if let Some(snap) = &mut self.snapshot {
            snap.is_playing = false;
        }
    }

    pub fn is_playing(&self) -> bool {
        self.snapshot
            .as_ref()
            .map(|s| s.is_playing)
            .unwrap_or(false)
    }

    /// Position interpolated from the playback anchor (for lyrics sync).
    pub fn current_position_ms(&self) -> u64 {
        let ms = match (self.anchor_at, self.is_playing()) {
            (Some(at), true) => self.anchor_ms + at.elapsed().as_millis() as u64,
            _ => self.display_ms,
        };
        let duration = self.snapshot.as_ref().map(|s| s.duration_ms).unwrap_or(0);
        if duration == 0 { ms } else { ms.min(duration) }
    }

    pub fn track(&self) -> Option<&TrackRow> {
        self.snapshot.as_ref().and_then(|s| s.track.as_ref())
    }

    /// Install a snapshot as the interpolation anchor (remote poll results and scenes).
    pub fn show(&mut self, snapshot: PlayerSnapshot) {
        let new_uri = snapshot.track.as_ref().map(|t| t.uri.as_str());
        let old_uri = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.track.as_ref())
            .map(|t| t.uri.as_str());
        let track_changed = new_uri != old_uri;
        if track_changed {
            self.seek_preview = None;
        }
        if let Some(dev) = &snapshot.device {
            self.device_id = Some(dev.id.clone());
            if self.volume_wheel_due.is_none()
                && let Some(v) = dev.volume_percent
            {
                self.volume = v as f32 / 100.0;
            }
        }
        if let Some(pending) = self.play_pending
            && pending == snapshot.is_playing
        {
            self.clear_pending();
            self.pending_prev_context = None;
            self.pending_prev_target = None;
            self.pending_wanted_context = None;
            self.load_in_flight = false;
        }
        // Unconditional: a null context (queue/explicit-URI playback) must CLEAR
        // identity, not leave the previous context stale.
        self.context_uri = snapshot.context_uri.clone();
        self.anchor_ms = snapshot.progress_ms;
        self.anchor_at = Some(Instant::now());
        self.display_ms = snapshot.progress_ms;
        self.stopped = false;
        self.snapshot = Some(snapshot);
    }
}

impl State {
    pub fn is_local_target(&self) -> bool {
        matches!(self.target, Target::Local)
    }

    pub(crate) fn remote_device(&self) -> Option<&str> {
        match &self.target {
            Target::Remote(id) => Some(id.as_str()),
            Target::Local => None,
        }
    }

    pub(crate) fn player_cfg(&mut self) -> PlayerCfg {
        let device_id = store::ensure_device_id(&mut self.settings);
        PlayerCfg {
            device_id,
            device_name: self.settings.device_name.clone(),
            volume: self.playback.volume,
            bitrate: self.settings.bitrate,
            gapless: self.settings.gapless,
            normalisation: self.settings.normalisation,
            normalisation_type: self.settings.normalisation_type.clone(),
            normalisation_pregain_db: self.settings.normalisation_pregain_db,
        }
    }

    /// Start the local player thread (idempotent). First start may prompt one browser
    /// login for playback credentials; the resulting blob is cached by librespot.
    pub fn start_local_player(&mut self) {
        if self.player_tx.is_some() {
            return;
        }
        let cfg = self.player_cfg();
        let (tx, rx) = crate::player::channel();
        let Some(handle) = self.handle() else { return };
        self.playback.player_built = false;
        crate::player::spawn(rx, handle, self.eq_params.clone(), cfg, self.session);
        self.player_tx = Some(tx);
        self.audio_dirty = false;
        self.restart_at = None;
    }

    /// Persist the current local queue/track/position for paused restore on the
    /// next launch. Non-forced calls are throttled while playback is running.
    pub(crate) fn persist_local_session(&mut self, force: bool) {
        if !self.is_local_target() || self.playback.session_origin.is_none() {
            return;
        }
        if !force
            && (self.playback.load_in_flight
                || self
                    .playback
                    .session_saved_at
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(5)))
        {
            return;
        }
        {
            let Some(origin) = &self.playback.session_origin else {
                return;
            };
            let Some(track) = self.playback.track() else {
                return;
            };
            let (shuffle, repeat_context, repeat_track) = self
                .playback
                .snapshot
                .as_ref()
                .map(|snap| {
                    (
                        snap.shuffle,
                        snap.repeat == RepeatMode::Context,
                        snap.repeat == RepeatMode::Track,
                    )
                })
                .unwrap_or((false, false, false));
            let saved = SavedSessionOut {
                ui_context: origin.ui_context.as_deref(),
                tracks: origin.tracks.as_deref(),
                current_uri: Some(track.uri.as_str()),
                position_ms: self.playback.current_position_ms(),
                shuffle,
                repeat_context,
                repeat_track,
            };
            store::save_json_cache("playback-session", &saved);
        }
        self.playback.session_saved_at = Some(Instant::now());
    }

    pub(crate) fn clear_saved_session(&mut self) {
        self.pending_restore = None;
        self.playback.session_origin = None;
        self.playback.session_saved_at = None;
        self.playback.restore_controls = None;
        store::delete_json_cache("playback-session");
    }

    fn origin_from_current_snapshot(&self) -> Option<SessionOrigin> {
        let snap = self.playback.snapshot.as_ref()?;
        let track = snap.track.as_ref()?;
        if let Some(ctx) = snap
            .context_uri
            .as_deref()
            .filter(|ctx| ctx.starts_with("spotify:"))
        {
            return Some(SessionOrigin {
                ui_context: Some(ctx.to_string()),
                tracks: None,
            });
        }
        if let Some(ctx) = snap.context_uri.as_deref()
            && let Some(tracks) = self.list_context_uris(ctx)
            && !tracks.is_empty()
        {
            return Some(SessionOrigin {
                ui_context: Some(ctx.to_string()),
                tracks: Some(tracks),
            });
        }
        Some(SessionOrigin {
            ui_context: None,
            tracks: Some(vec![track.uri.clone()]),
        })
    }

    /// Called after the first player poll reports nothing active elsewhere.
    pub(crate) fn maybe_restore_saved_session(&mut self) {
        let Some(saved) = self.pending_restore.take() else {
            return;
        };
        if self.player_tx.is_some()
            || self.playback.track().is_some()
            || !store::local_credentials_present()
        {
            return;
        }
        let Some(current_uri) = saved.current_uri.clone().filter(|u| !u.is_empty()) else {
            return;
        };
        let has_origin = saved.ui_context.as_deref().is_some_and(|c| !c.is_empty())
            || saved.tracks.as_ref().is_some_and(|t| !t.is_empty());
        if !has_origin {
            return;
        }
        self.target = Target::Local;
        self.start_local_player();
        if !self.local_ready() {
            return;
        }
        self.playback.load_seq += 1;
        let seq = self.playback.load_seq;
        self.playback.pending_wanted_context = Some(saved.ui_context.clone());
        self.playback.load_in_flight = true;
        self.playback.context_uri = saved.ui_context.clone();
        self.playback.clear_pending();
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: saved.ui_context.clone(),
            tracks: saved.tracks.clone(),
        });
        self.playback.session_saved_at = Some(Instant::now());
        let saved_repeat = saved_repeat_mode(saved.repeat_context, saved.repeat_track);
        self.playback.restore_controls = Some((saved.shuffle, saved_repeat));
        let load_context = if saved.tracks.is_some() {
            None
        } else {
            saved.ui_context.clone()
        };
        self.local_cmd(PlayerCmd::Restore {
            context: load_context,
            tracks: saved.tracks,
            offset_uri: Some(current_uri),
            position_ms: saved.position_ms,
            shuffle: saved.shuffle,
            repeat_context: saved.repeat_context,
            repeat_track: saved.repeat_track,
            seq,
        });
    }

    pub(crate) fn local_cmd(&self, cmd: PlayerCmd) {
        if let Some(tx) = &self.player_tx {
            crate::player::send(tx, cmd);
        }
    }

    /// Called from `poll`: interpolate seek position between anchors (1 Hz commits
    /// while playing) and, when not locally targeted, poll remote device state.
    pub fn poll_playback(&mut self, clock: f64) -> bool {
        let mut changed = false;
        // While the local player is still building (first-run browser OAuth,
        // audio init), the 10s command deadline must not fire: approving the
        // login takes as long as it takes.
        let waiting_for_build =
            self.is_local_target() && self.player_tx.is_some() && !self.playback.player_built;
        if let Some(since) = self.playback.play_pending_since
            && since.elapsed() > Duration::from_secs(10)
            && !waiting_for_build
        {
            timeout_pending_state(&mut self.playback, &mut self.target, &mut self.status);
            if self.player_tx.is_some() {
                // Don't let the timed-out load start playing later under the
                // restored identity.
                self.local_cmd(PlayerCmd::Pause);
            }
            changed = true;
        }
        if self.playback.is_playing()
            && let Some(at) = self.playback.anchor_at
        {
            let duration = self
                .playback
                .snapshot
                .as_ref()
                .map(|s| s.duration_ms)
                .unwrap_or(0);
            let ms = self.playback.anchor_ms + at.elapsed().as_millis() as u64;
            let shown = ms.min(if duration == 0 { ms } else { duration });
            if shown / 1000 != self.playback.display_ms / 1000 {
                self.playback.display_ms = shown;
                changed = true;
            }
        }
        let should_poll_remote = should_poll_remote(
            self.player_tx.is_some(),
            self.is_local_target(),
            self.playback.local_inactive,
            self.playback.play_pending.is_some() || self.playback.load_in_flight,
        );
        if should_poll_remote
            && self.api().is_some()
            && !self.playback.loading
            && clock >= self.playback.next_poll_at
        {
            self.playback.next_poll_at = clock + 5.0;
            self.refresh_player();
        }
        changed
    }

    pub fn refresh_player(&mut self) {
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.playback.loading = true;
        self.playback.seq += 1;
        let seq = self.playback.seq;
        let session = self.session;
        let _ = rune::task::spawn("ferrite-player-state", move || {
            let result = api.player();
            handle.update_if(move |s, _| {
                if s.session != session || s.playback.seq != seq {
                    return false;
                }
                s.playback.loading = false;
                match result {
                    Ok(snapshot) => {
                        s.status_dismissed = None;
                        let hold_target = std::mem::take(&mut s.playback.hold_target_once);
                        let confirmed = snapshot.as_ref().is_some_and(|snap| {
                            snapshot_matches_target(
                                snap,
                                &s.target,
                                s.settings.device_id.as_deref(),
                            )
                        });
                        // A refresh fired right after a target-changing command must
                        // not let a lagging /me/player response flip the target back
                        // to the device we just left. The next periodic poll retries.
                        if hold_target && !confirmed {
                            return true;
                        }
                        if snapshot.is_none() {
                            s.playback.anchor_ms = 0;
                            s.playback.display_ms = 0;
                            s.playback.context_uri = None;
                            s.playback.seek_preview = None;
                            s.playback.snapshot = None;
                            s.playback.stopped = false;
                            // 204 means no active playback, not that an explicitly
                            // selected remote device vanished. Keep a Remote target;
                            // an explicit NO_DEVICE command error falls back locally.
                            if s.is_local_target() {
                                s.maybe_restore_saved_session();
                            }
                            #[cfg(target_os = "linux")]
                            s.publish_mpris();
                        } else if let Some(snap) = &snapshot {
                            s.pending_restore = None;
                            let ours = s.settings.device_id.clone();
                            let device_is_ours = snap
                                .device
                                .as_ref()
                                .is_some_and(|d| ours.as_deref() == Some(d.id.as_str()));
                            if device_is_ours {
                                s.playback.local_inactive = false;
                            }
                            let busy =
                                s.playback.play_pending.is_some() || s.playback.load_in_flight;
                            let next_target = if busy {
                                None
                            } else {
                                reconciled_target(&s.target, snap.device.as_ref(), ours.as_deref())
                            };
                            let discovered_own_from_remote =
                                matches!(&next_target, Some(Target::Local));
                            if discovered_own_from_remote {
                                // Poll found Ferrite's own Connect device active while
                                // we still targeted Remote: return to Local, drop
                                // stale remote optimistic state, show this snapshot and
                                // restore the local session origin from it.
                                s.invalidate_pending_keep_local_seq();
                                s.target = Target::Local;
                                s.playback.restore_controls = None;
                                s.playback.local_inactive = false;
                                s.playback.show(snap.clone());
                                if let Some(origin) = s.origin_from_current_snapshot() {
                                    s.playback.session_origin = Some(origin);
                                }
                            } else {
                                if let Some(next) = next_target {
                                    let was_local = s.is_local_target();
                                    s.target = next;
                                    s.clear_saved_session();
                                    if was_local && s.player_tx.is_some() {
                                        s.playback.local_inactive = true;
                                    }
                                }
                                if s.player_tx.is_none() || !s.is_local_target() {
                                    s.playback.show(snap.clone());
                                    if snap.is_playing {
                                        s.clear_timed_out();
                                    } else {
                                        s.clear_timed_out_if_confirmed(false);
                                    }
                                }
                            }
                            if s.status.as_deref().is_some_and(|st| {
                                st.starts_with("Playback moved")
                                    || st.starts_with("No active device")
                            }) {
                                s.status = None;
                            }
                            if let Some(track) = &snap.track {
                                s.request_like_states(vec![track.uri.clone()]);
                                if let Some(url) = track.art(300)
                                    && let Some(handle) = s.handle()
                                {
                                    s.art.request(&url, 48.0, &handle);
                                }
                            }
                            #[cfg(target_os = "linux")]
                            s.publish_mpris();
                        }
                    }
                    Err(e) => {
                        s.playback.hold_target_once = false;
                        if s.status_dismissed.as_deref() != Some(e.as_str()) {
                            s.status = Some(e);
                        }
                    }
                }
                true
            });
        });
    }

    pub(crate) fn remote_cmd<F>(&mut self, name: &'static str, clear_pending: bool, work: F)
    where
        F: FnOnce(Arc<Client>) -> Result<(), String> + Send + 'static,
    {
        self.remote_cmd_inner(name, clear_pending, work, None);
    }

    /// Like remote_cmd, but if Spotify reports no active device, switch the
    /// target to this computer and retry the load locally.
    pub(crate) fn remote_cmd_or_local<F, B>(&mut self, name: &'static str, work: F, fallback: B)
    where
        F: FnOnce(Arc<Client>) -> Result<(), String> + Send + 'static,
        B: FnOnce(&mut State) + Send + 'static,
    {
        self.remote_cmd_inner(name, true, work, Some(Box::new(fallback)));
    }

    fn remote_cmd_inner<F>(
        &mut self,
        name: &'static str,
        clear_pending: bool,
        work: F,
        on_no_device: Option<NoDeviceFallback>,
    ) where
        F: FnOnce(Arc<Client>) -> Result<(), String> + Send + 'static,
    {
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        let load_seq = self.playback.cmd_seq;
        let session = self.session;
        // Any poll already in flight predates this remote command; its stale
        // /me/player snapshot must not overwrite the optimistic load/rollback.
        self.invalidate_poll();
        let _ = rune::task::spawn(name, move || {
            let result = work(api);
            handle.update(move |s, _| match result {
                Ok(()) => {
                    if s.session != session {
                        return;
                    }
                    s.playback.hold_target_once = true;
                    s.refresh_player();
                }
                Err(e) => {
                    if s.session != session {
                        return;
                    }
                    s.playback.hold_target_once = false;
                    let current = s.playback.cmd_seq == load_seq;
                    // Only settle when this command is still the newest load;
                    // a stale error must not roll back a newer load.
                    if clear_pending && current {
                        s.playback.clear_pending();
                        s.settle_load(true);
                    }
                    if e == "NO_DEVICE" && current {
                        s.target = Target::Local;
                        if let Some(fallback) = on_no_device {
                            s.status = None;
                            fallback(s);
                            return;
                        }
                    }
                    s.status = Some(if e == "NO_DEVICE" {
                        "No active device — open Spotify somewhere, or pick a device below."
                            .to_string()
                    } else {
                        e
                    });
                }
            });
        });
    }

    // -- transport commands (routed local vs remote) -----------------------------

    fn capture_pending_prev(&mut self) {
        if self.playback.pending_prev_context.is_none() {
            self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
            self.playback.pending_prev_target = Some(self.target.clone());
        }
    }

    pub(crate) fn begin_remote_load(&mut self, context: Option<String>) {
        self.capture_pending_prev();
        self.supersede_pending(true);
        self.playback.pending_wanted_context = Some(context.clone());
        self.playback.load_in_flight = true;
        self.playback.context_uri = context;
    }

    pub(crate) fn begin_local_load(&mut self, context: Option<String>) -> Option<u64> {
        self.invalidate_poll();
        self.capture_pending_prev();
        self.supersede_pending(true);
        let prev_load_seq = self.playback.load_seq;
        self.playback.load_seq += 1;
        self.playback.pending_wanted_context = Some(context.clone());
        self.playback.load_in_flight = true;
        self.playback.context_uri = context;
        self.start_local_player();
        if !self.local_ready() {
            self.playback.load_seq = prev_load_seq;
            return None;
        }
        self.playback.restore_controls = None;
        Some(self.playback.load_seq)
    }

    pub fn play_context(&mut self, context_uri: String, offset_uri: Option<String>) {
        if let Some(device) = self.remote_device().map(str::to_string) {
            self.begin_remote_load(Some(context_uri.clone()));
            let fallback_ctx = context_uri.clone();
            let fallback_off = offset_uri.clone();
            if context_uri.contains(":collection") && !self.liked.is_empty() {
                // The Web API doesn't accept the Liked Songs collection context:
                // pass the loaded rows as an explicit URI list, keeping the
                // server/display order and using offset.uri for the clicked row.
                let (uris, offset) = liked_uris_and_offset(&self.liked, offset_uri.as_deref());
                self.remote_cmd_or_local(
                    "ferrite-play-context",
                    move |api| match offset.as_deref() {
                        Some(offset) => api.play_uris_from(Some(&device), &uris, offset),
                        None => api.play_uris(Some(&device), &uris),
                    },
                    move |s| s.play_context(fallback_ctx, fallback_off),
                );
                return;
            }
            self.remote_cmd_or_local(
                "ferrite-play-context",
                move |api| api.play_context(Some(&device), &context_uri, offset_uri.as_deref()),
                move |s| s.play_context(fallback_ctx, fallback_off),
            );
            return;
        }
        let Some(seq) = self.begin_local_load(Some(context_uri.clone())) else {
            return;
        };
        // Librespot resolves the Liked Songs collection URI natively, so use it
        // as the local context (full collection, not just the loaded subset) and
        // keep the clicked track as an exact offset. The Web API path above is
        // the one that falls back to an explicit URI list.
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: Some(context_uri.clone()),
            tracks: None,
        });
        self.local_cmd(PlayerCmd::Load {
            context: Some(context_uri),
            tracks: None,
            offset_uri,
            seq,
        });
    }

    pub fn play_uris(&mut self, uris: Vec<String>) {
        if let Some(device) = self.remote_device().map(str::to_string) {
            self.begin_remote_load(None);
            let fallback_uris = uris.clone();
            self.remote_cmd_or_local(
                "ferrite-play-uris",
                move |api| api.play_uris(Some(&device), &uris),
                move |s| s.play_uris(fallback_uris),
            );
            return;
        }
        let Some(seq) = self.begin_local_load(None) else {
            return;
        };
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: None,
            tracks: Some(uris.clone()),
        });
        self.local_cmd(PlayerCmd::Load {
            context: None,
            tracks: Some(uris),
            offset_uri: None,
            seq,
        });
    }

    /// Settle an optimistic context load: restore=(context_uri,target) rolled back
    /// to the pre-load origin (failure/timeout paths), discard=captured origin
    /// dropped (confirmation paths). Also drops the wanted-context stamp.
    pub(crate) fn settle_load(&mut self, restore: bool) {
        settle_load_state(&mut self.playback, &mut self.target, restore, false);
    }

    /// Every new play/pause command supersedes any timed-out command: drop the
    /// retained timeout state (and its message) so it can't outlive its command
    /// or clear a newer command's pending state.
    /// Transferring devices invalidates any in-flight command state: pending
    /// spinner, rollback pair, and seqs (late local events become stale).
    pub(crate) fn invalidate_pending(&mut self) {
        invalidate_pending_state(&mut self.playback, &mut self.status, false);
    }

    /// Like invalidate_pending, but keep load_seq so the still-running local
    /// player thread's events (stamped with its existing seq) stay valid.
    fn invalidate_pending_keep_local_seq(&mut self) {
        invalidate_pending_state(&mut self.playback, &mut self.status, true);
    }

    /// Discard any in-flight /me/player poll result and clear its loading gate
    /// so a later refresh can still run.
    fn invalidate_poll(&mut self) {
        self.playback.seq += 1;
        self.playback.loading = false;
    }

    /// Drop retained timeout state (a skip/transfer/Playing confirmation is a
    /// newer outcome than whatever timed out; its resolution must not outlive it).
    pub(crate) fn clear_timed_out(&mut self) {
        clear_timeout_state(&mut self.playback.timed_out_desired, &mut self.status);
    }

    /// A Paused/Stopped or snapshot confirmation clears the timeout banner only
    /// when it matches the desired state. (Playing/TrackStarted uses
    /// clear_timed_out because it resolves either timeout direction.)
    pub(crate) fn clear_timed_out_if_confirmed(&mut self, confirmed_playing: bool) {
        clear_timeout_state_if_confirmed(
            &mut self.playback.timed_out_desired,
            &mut self.status,
            confirmed_playing,
        );
    }

    pub(crate) fn supersede_pending(&mut self, desired: bool) {
        supersede_pending_state(&mut self.playback, &mut self.status, desired);
    }

    /// After a start attempt: if the local player thread couldn't start, fail the
    /// pending command loudly instead of spinning until the timeout.
    pub(crate) fn local_ready(&mut self) -> bool {
        if self.player_tx.is_some() {
            return true;
        }
        self.playback.clear_pending();
        self.settle_load(true);
        self.status = Some(LOCAL_UNAVAILABLE_MSG.to_string());
        false
    }

    /// Reject a local transport command that would otherwise optimistically
    /// mutate state while sending to a non-existent player thread.
    fn require_local_player(&mut self) -> bool {
        if self.player_tx.is_some() {
            return true;
        }
        self.status = Some(LOCAL_UNAVAILABLE_MSG.to_string());
        false
    }

    fn nothing_to_play(&self) -> bool {
        self.playback.track().is_none()
            && self.is_local_target()
            && self.queue_uris.is_empty()
            && self.playback.play_pending.is_none()
    }

    pub fn play(&mut self) {
        if self.nothing_to_play() {
            return;
        }
        // Locally, a redundant Play (already playing, or already pending-play)
        // produces no player event to clear pending -- return without touching
        // the deadline instead of trapping the spinner for 10s.
        if self.is_local_target()
            && (self.playback.play_pending == Some(true)
                || (self.playback.is_playing() && self.playback.play_pending.is_none()))
        {
            return;
        }
        self.supersede_pending(true);
        if self.is_local_target() {
            self.invalidate_poll();
            let fresh_player = self.player_tx.is_none();
            self.start_local_player();
            if !self.local_ready() {
                return;
            }
            if fresh_player || (!self.playback.local_loaded && !self.playback.load_in_flight) {
                if !self.restore_snapshot_locally(true) {
                    self.playback.clear_pending();
                    self.status =
                        Some("Nothing to resume \u{2014} pick a track to play.".to_string());
                }
            } else {
                self.local_cmd(PlayerCmd::Play);
            }
            return;
        }
        let device = self.remote_device().map(str::to_string);
        let fallback_context = self
            .playback
            .context_uri
            .clone()
            .filter(|ctx| ctx.starts_with("spotify:"));
        let fallback_uri = self.playback.track().map(|t| t.uri.clone());
        self.remote_cmd_or_local(
            "ferrite-play",
            move |api| api.resume(device.as_deref()),
            move |s| s.play_after_remote_loss(fallback_context, fallback_uri),
        );
    }

    fn play_after_remote_loss(&mut self, context: Option<String>, uri: Option<String>) {
        if let Some(ctx) = context {
            self.play_context(ctx, uri);
        } else if let Some(uri) = uri {
            self.play_uris(vec![uri]);
        }
    }

    /// Restore the current UI snapshot into the local Spirc (including
    /// controls, synthetic list context and session queue). Used when a fresh
    /// local player has no loaded track, after a remote takeover, or when the
    /// device picker switches playback to this computer.
    fn restore_snapshot_locally(&mut self, start_playing: bool) -> bool {
        let Some(track_uri) = self.playback.track().map(|t| t.uri.clone()) else {
            return false;
        };
        let snap_ctx = self.playback.context_uri.clone();
        let origin = self.playback.session_origin.clone();
        let spotify_ctx = snap_ctx.clone().filter(|c| c.starts_with("spotify:"));
        let (context, tracks) = if let Some(ctx) = spotify_ctx {
            (Some(ctx), None)
        } else {
            let origin_tracks = origin.as_ref().and_then(|o| {
                let tracks = o.tracks.as_ref().filter(|t| !t.is_empty())?;
                (snap_ctx.is_none() || o.ui_context == snap_ctx).then(|| tracks.clone())
            });
            let tracks = if let Some(tracks) = origin_tracks {
                Some(tracks)
            } else if let Some(ctx) = snap_ctx.as_deref()
                && let Some(uris) = self.list_context_uris(ctx)
                && !uris.is_empty()
            {
                Some(uris)
            } else if let Some(tracks) = origin
                .as_ref()
                .and_then(|o| o.tracks.clone())
                .filter(|t| !t.is_empty())
            {
                Some(tracks)
            } else {
                Some(vec![track_uri.clone()])
            };
            (None, tracks)
        };
        let mut tracks = tracks;
        if let Some(list) = &mut tracks
            && !list.iter().any(|u| u == &track_uri)
        {
            list.insert(0, track_uri.clone());
        }
        let (shuffle, repeat) = self
            .playback
            .snapshot
            .as_ref()
            .map(|s| (s.shuffle, s.repeat))
            .unwrap_or((false, RepeatMode::Off));
        let repeat_context = repeat == RepeatMode::Context;
        let repeat_track = repeat == RepeatMode::Track;
        self.playback.load_seq += 1;
        let seq = self.playback.load_seq;
        self.playback.pending_wanted_context = Some(self.playback.context_uri.clone());
        self.playback.load_in_flight = true;
        self.playback.local_loaded = false;
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: self.playback.context_uri.clone(),
            tracks: if context.is_some() {
                None
            } else {
                tracks.clone()
            },
        });
        self.playback.restore_controls = Some((shuffle, repeat));
        self.playback.stopped = false;
        self.local_cmd(PlayerCmd::Restore {
            context,
            tracks,
            offset_uri: Some(track_uri),
            position_ms: self.playback.current_position_ms(),
            shuffle,
            repeat_context,
            repeat_track,
            seq,
        });
        if start_playing {
            // Restore loads paused; Play resumes the freshly loaded track with
            // the captured controls/position.
            self.local_cmd(PlayerCmd::Play);
        }
        true
    }

    pub fn pause(&mut self) {
        if self.playback.track().is_none() && self.playback.play_pending.is_none() {
            return;
        }
        if self.is_local_target()
            && (self.playback.play_pending == Some(false)
                || (!self.playback.is_playing() && self.playback.play_pending.is_none()))
        {
            return;
        }
        if self.is_local_target() && !self.require_local_player() {
            return;
        }
        self.supersede_pending(false);
        if self.is_local_target() {
            self.local_cmd(PlayerCmd::Pause);
            return;
        }
        let device = self.remote_device().map(str::to_string);
        self.remote_cmd_or_local(
            "ferrite-pause",
            move |api| api.pause(device.as_deref()),
            |_s| {},
        );
    }

    /// MPRIS Stop semantics: actually stop the local player (not just pause),
    /// or pause+rewind on a remote target since the Web API has no stop.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn stop(&mut self) {
        if self.playback.track().is_none() && self.playback.play_pending.is_none() {
            return;
        }
        if self.is_local_target() && self.playback.stopped && self.playback.play_pending.is_none() {
            return;
        }
        if self.is_local_target() {
            if !self.require_local_player() {
                return;
            }
            self.supersede_pending(false);
            self.local_cmd(PlayerCmd::Stop);
            return;
        }
        self.supersede_pending(false);
        let device = self.remote_device().map(str::to_string);
        self.remote_cmd_or_local(
            "ferrite-stop",
            move |api| {
                api.pause(device.as_deref())?;
                api.seek(device.as_deref(), 0)
            },
            |_s| {},
        );
    }

    fn list_context_uris(&self, context_uri: &str) -> Option<Vec<String>> {
        let tracks = match context_uri {
            CONTEXT_HOME_RECENT => &self.home_recent,
            CONTEXT_HOME_TOP_TRACKS => &self.home_top_tracks,
            CONTEXT_SEARCH_TRACKS => &self.search_results.tracks,
            _ => return None,
        };
        Some(tracks.iter().map(|t| t.uri.clone()).collect())
    }

    /// Play a list-based section (Home/Search) from the clicked track: the whole
    /// section becomes the queue so playback continues after the track ends.
    fn play_list_context(&mut self, context_uri: &str, uris: Vec<String>, uri: &str) {
        if !uris.iter().any(|u| u == uri) {
            self.play_uris(vec![uri.to_string()]);
            return;
        }
        if let Some(device) = self.remote_device().map(str::to_string) {
            self.begin_remote_load(Some(context_uri.to_string()));
            let current = uri.to_string();
            let fallback_ctx = context_uri.to_string();
            let fallback_uris = uris.clone();
            let fallback_uri = uri.to_string();
            self.remote_cmd_or_local(
                "ferrite-play-list",
                move |api| api.play_uris_from(Some(&device), &uris, &current),
                move |s| s.play_list_context(&fallback_ctx, fallback_uris, &fallback_uri),
            );
            return;
        }
        let Some(seq) = self.begin_local_load(Some(context_uri.to_string())) else {
            return;
        };
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: Some(context_uri.to_string()),
            tracks: Some(uris.clone()),
        });
        self.local_cmd(PlayerCmd::Load {
            context: None,
            tracks: Some(uris),
            offset_uri: Some(uri.to_string()),
            seq,
        });
    }

    pub fn play_track_in_context(&mut self, context_uri: &str, uri: &str) {
        let is_current = self.playback.track().map(|t| t.uri == uri).unwrap_or(false);
        let ctx_matches = context_uri.is_empty()
            || self
                .playback
                .context_uri
                .as_deref()
                .is_some_and(|c| same_context(c, context_uri));
        if is_current && ctx_matches {
            self.toggle_play();
        } else if let Some(uris) = self.list_context_uris(context_uri) {
            self.play_list_context(context_uri, uris, uri);
        } else if context_uri.is_empty() {
            self.play_uris(vec![uri.to_string()]);
        } else {
            self.play_context(context_uri.to_string(), Some(uri.to_string()));
        }
    }

    pub fn toggle_play(&mut self) {
        if self.nothing_to_play() {
            return;
        }
        let want = self
            .playback
            .play_pending
            .map(|pending| !pending)
            .unwrap_or_else(|| !self.playback.is_playing());
        if want {
            self.play();
        } else {
            self.pause();
        }
    }

    /// Play a track inside a context (row button / double-click / Enter): toggles if
    /// it is already the current track, otherwise loads the context at that track.
    fn skip_track(
        &mut self,
        local: PlayerCmd,
        name: &'static str,
        remote: fn(&Client, Option<&str>) -> Result<(), String>,
    ) {
        self.clear_timed_out();
        if self.playback.track().is_none() {
            return;
        }
        if self.is_local_target() {
            if !self.require_local_player() {
                return;
            }
            self.local_cmd(local);
            return;
        }
        let device = self.remote_device().map(str::to_string);
        self.remote_cmd(name, false, move |api| remote(&api, device.as_deref()));
    }

    pub fn next_track(&mut self) {
        self.skip_track(PlayerCmd::Next, "ferrite-next", Client::next);
    }

    pub fn prev_track(&mut self) {
        self.skip_track(PlayerCmd::Prev, "ferrite-prev", Client::previous);
    }

    pub fn seek_ms(&mut self, position_ms: u64) {
        if self.is_local_target() && !self.require_local_player() {
            return;
        }
        self.playback.seek_preview = None;
        self.playback.display_ms = position_ms;
        self.playback.anchor_ms = position_ms;
        self.playback.anchor_at = Some(Instant::now());
        self.lyrics.clock_ms = position_ms;
        if self.is_local_target() {
            self.local_cmd(PlayerCmd::Seek(position_ms));
            self.persist_local_session(true);
            return;
        }
        let device = self.remote_device().map(str::to_string);
        self.remote_cmd("ferrite-seek", false, move |api| {
            api.seek(device.as_deref(), position_ms)
        });
    }

    pub fn set_volume_percent(&mut self, percent: u32) {
        self.playback.volume_wheel_remainder = 0.0;
        self.playback.volume_wheel_due = None;
        self.apply_volume_percent(percent);
    }

    fn apply_volume_percent(&mut self, percent: u32) {
        let percent = clamped_volume_percent(percent);
        self.playback.volume = percent as f32 / 100.0;
        self.settings.volume = self.playback.volume;
        store::save_settings(&self.settings);
        if self.is_local_target() {
            self.local_cmd(PlayerCmd::Volume(self.playback.volume));
        } else {
            let device = self.remote_device().map(str::to_string);
            self.remote_cmd("ferrite-volume", false, move |api| {
                api.set_volume(device.as_deref(), percent)
            });
        }
        #[cfg(target_os = "linux")]
        self.publish_mpris();
    }

    /// Adjust the displayed volume immediately from a fractional percent wheel
    /// delta, but defer the player/remote/settings update until scrolling stops.
    pub fn adjust_volume_wheel(&mut self, delta_percent: f32) {
        if !delta_percent.is_finite() || delta_percent.abs() < f32::EPSILON {
            return;
        }
        let current = volume_pct(self.playback.volume);
        let (next, remainder) =
            next_wheel_volume(current, self.playback.volume_wheel_remainder, delta_percent);
        self.playback.volume_wheel_remainder = remainder;
        let changed = next != current;
        if changed {
            self.playback.volume = next as f32 / 100.0;
            self.version += 1;
        }
        if changed || self.playback.volume_wheel_due.is_some() {
            self.playback.volume_wheel_due = Some(Instant::now() + VOLUME_WHEEL_SETTLE);
        }
    }

    /// Commit a pending wheel-scrolled volume once scrolling has settled.
    pub fn flush_volume_wheel(&mut self) {
        if self.playback.volume_wheel_due.take().is_none() {
            return;
        }
        let percent = volume_pct(self.playback.volume);
        self.apply_volume_percent(percent);
    }

    pub fn set_shuffle_direct(&mut self, on: bool) {
        if self.is_local_target() && !self.require_local_player() {
            return;
        }
        if let Some(snap) = &mut self.playback.snapshot {
            snap.shuffle = on;
        }
        if self.is_local_target() {
            self.local_cmd(PlayerCmd::Shuffle(on));
            self.persist_local_session(true);
        } else {
            let device = self.remote_device().map(str::to_string);
            self.remote_cmd("ferrite-shuffle", false, move |api| {
                api.set_shuffle(device.as_deref(), on)
            });
        }
        #[cfg(target_os = "linux")]
        self.publish_mpris();
    }

    pub fn toggle_shuffle(&mut self) {
        if self.playback.track().is_none() {
            return;
        }
        let on = toggled_shuffle(self.playback.snapshot.as_ref().map(|s| s.shuffle));
        self.set_shuffle_direct(on);
    }

    pub fn set_repeat_mode(&mut self, mode: RepeatMode) {
        if self.is_local_target() && !self.require_local_player() {
            return;
        }
        if let Some(snap) = &mut self.playback.snapshot {
            snap.repeat = mode;
        }
        if self.is_local_target() {
            self.local_cmd(PlayerCmd::Repeat(mode));
            self.persist_local_session(true);
        } else {
            let device = self.remote_device().map(str::to_string);
            self.remote_cmd("ferrite-repeat", false, move |api| {
                api.set_repeat(device.as_deref(), mode)
            });
        }
        #[cfg(target_os = "linux")]
        self.publish_mpris();
    }

    pub fn cycle_repeat(&mut self) {
        if self.playback.track().is_none() {
            return;
        }
        let next = next_repeat_mode(self.playback.snapshot.as_ref().map(|s| s.repeat));
        self.set_repeat_mode(next);
    }

    /// "Play on this computer" from the device picker. Loads the current
    /// snapshot into the local Connect device directly (activating it), so it
    /// works even when the remote device went idle or disappeared.
    pub fn play_here(&mut self) {
        self.invalidate_pending();
        self.invalidate_poll();
        let has_track = self.playback.track().is_some();
        let start_playing = self.playback.is_playing();
        if has_track {
            self.capture_pending_prev();
            if start_playing {
                self.supersede_pending(true);
            }
        }
        self.target = Target::Local;
        self.playback.local_inactive = false;
        if let Some(origin) = self.origin_from_current_snapshot() {
            self.playback.session_origin = Some(origin);
        }
        if has_track {
            self.start_local_player();
            if !self.local_ready() {
                return;
            }
            self.restore_snapshot_locally(start_playing);
        }
        if self.audio_dirty && self.player_tx.is_some() {
            self.schedule_player_restart_after(Duration::from_millis(2500));
        }
    }

    pub fn transfer(&mut self, device_id: String) {
        let ours = store::ensure_device_id(&mut self.settings);
        if device_id == ours {
            self.play_here();
            return;
        }
        let prev_target = self.target.clone();
        let was_local = matches!(prev_target, Target::Local);
        let local_was_playing =
            self.playback.is_playing() || self.playback.play_pending == Some(true);
        self.invalidate_pending();
        self.invalidate_poll();
        self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
        self.playback.pending_prev_target = Some(prev_target);
        let load_seq = self.playback.cmd_seq;
        self.target = Target::Remote(device_id.clone());
        if was_local && !self.playback.local_inactive {
            self.local_cmd(PlayerCmd::Pause);
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            self.settle_load(true);
            if was_local && local_was_playing {
                self.local_cmd(PlayerCmd::Play);
            }
            return;
        };
        let session = self.session;
        let target_id = device_id.clone();
        let _ = rune::task::spawn("ferrite-transfer", move || {
            let result = api.transfer(&device_id);
            handle.update(move |s, _| {
                if s.session != session {
                    return;
                }
                match result {
                    Ok(()) => {
                        if s.playback.cmd_seq == load_seq {
                            s.playback.pending_prev_context = None;
                            s.playback.pending_prev_target = None;
                            s.playback.pending_wanted_context = None;
                            s.playback.load_in_flight = false;
                            if matches!(&s.target, Target::Remote(id) if id == &target_id) {
                                s.clear_saved_session();
                            }
                        }
                        s.playback.hold_target_once = true;
                        s.refresh_player();
                    }
                    Err(e) => {
                        s.playback.hold_target_once = false;
                        if s.playback.cmd_seq == load_seq {
                            // A failed transfer must not strand playback paused
                            // locally with the remote target active.
                            s.settle_load(true);
                            if e == "NO_DEVICE" && !s.is_local_target() {
                                s.target = Target::Local;
                            }
                            if was_local
                                && local_was_playing
                                && s.is_local_target()
                                && s.player_tx.is_some()
                            {
                                s.local_cmd(PlayerCmd::Play);
                            }
                        }
                        s.status = Some(if e == "NO_DEVICE" {
                            "No active device — this computer is now the playback target."
                                .to_string()
                        } else {
                            e
                        });
                    }
                }
            });
        });
    }

    pub fn toggle_mute(&mut self) {
        let pct = volume_pct(self.playback.volume);
        if pct > 0 {
            self.playback.prev_volume = self.playback.volume;
            self.set_volume_percent(0);
        } else {
            let restore_pct = restore_volume_pct(self.playback.prev_volume);
            self.set_volume_percent(restore_pct);
        }
    }

    // -- local player events -------------------------------------------------------
}

#[cfg(test)]
mod tests {
    use super::{
        PENDING_TIMEOUT_MSG, PlaybackState, SavedSession, Target, clamped_volume_percent,
        clear_timeout_state, clear_timeout_state_if_confirmed, invalidate_pending_state,
        liked_uris_and_offset, next_repeat_mode, next_wheel_volume, reconciled_target,
        restore_volume_pct, same_context, saved_repeat_mode, settle_load_state, should_poll_remote,
        snapshot_matches_target, supersede_pending_state, timeout_pending_state, toggled_shuffle,
        volume_pct, wheel_volume_delta,
    };
    use crate::model::{Device, PlayerSnapshot, RepeatMode, TrackRow};
    use std::time::{Duration, Instant};

    #[test]
    fn confirmed_playing_clears_any_timeout_direction() {
        let mut desired = Some(false);
        let mut status = Some(PENDING_TIMEOUT_MSG.to_string());
        clear_timeout_state(&mut desired, &mut status);
        assert_eq!(desired, None);
        assert_eq!(status, None);

        let mut desired = Some(true);
        let mut status = Some(PENDING_TIMEOUT_MSG.to_string());
        clear_timeout_state(&mut desired, &mut status);
        assert_eq!(desired, None);
        assert_eq!(status, None);

        let mut desired = Some(false);
        let mut status = Some("Other status".to_string());
        clear_timeout_state(&mut desired, &mut status);
        assert_eq!(desired, None);
        assert_eq!(status.as_deref(), Some("Other status"));
    }

    fn row(uri: &str) -> TrackRow {
        TrackRow {
            id: uri.trim_start_matches("spotify:track:").to_string(),
            uri: uri.to_string(),
            title: String::new(),
            artist: String::new(),
            album_title: String::new(),
            album_id: String::new(),
            artist_id: String::new(),
            artists: Vec::new(),
            duration_ms: 0,
            images: Vec::new(),
            played_at_label: String::new(),
            streams: None,
        }
    }

    #[test]
    fn liked_uris_preserve_server_order_and_clicked_offset() {
        let rows = vec![
            row("spotify:track:a"),
            row("spotify:track:b"),
            row("spotify:track:c"),
        ];
        let (uris, offset) = liked_uris_and_offset(&rows, Some("spotify:track:b"));
        assert_eq!(
            uris,
            vec![
                "spotify:track:a".to_string(),
                "spotify:track:b".to_string(),
                "spotify:track:c".to_string()
            ]
        );
        assert_eq!(offset.as_deref(), Some("spotify:track:b"));
        let (uris, offset) = liked_uris_and_offset(&rows, Some("spotify:track:missing"));
        assert_eq!(uris.len(), 3);
        assert_eq!(offset, None);
        assert_eq!(liked_uris_and_offset(&rows, None).1, None);
    }

    #[test]
    fn wheel_delta_is_five_percent_per_notch_and_scales_trackpads() {
        let notch_up = rune::WheelEvent::new(0.0, 120.0)
            .ticks(Some(1.0))
            .notch(true);
        let notch_down = rune::WheelEvent::new(0.0, -120.0)
            .ticks(Some(-1.0))
            .notch(true);
        assert_eq!(wheel_volume_delta(&notch_up), Some(5.0));
        assert_eq!(wheel_volume_delta(&notch_down), Some(-5.0));

        let trackpad_up = rune::WheelEvent::new(0.0, 12.0).precise(true);
        assert_eq!(wheel_volume_delta(&trackpad_up), Some(0.5));
        assert_eq!(wheel_volume_delta(&rune::WheelEvent::new(24.0, 0.0)), None);
        assert_eq!(wheel_volume_delta(&rune::WheelEvent::new(0.0, 0.0)), None);
    }

    #[test]
    fn wheel_volume_accumulates_and_clamps() {
        let (pct, rem) = next_wheel_volume(50, 0.0, 0.4);
        assert_eq!(pct, 50);
        assert!((rem - 0.4).abs() < 1e-5);
        let (pct, rem) = next_wheel_volume(pct, rem, 0.4);
        assert_eq!(pct, 51);
        assert!((rem + 0.2).abs() < 1e-5);
        assert_eq!(next_wheel_volume(99, 0.8, 5.0), (100, 0.0));
        assert_eq!(next_wheel_volume(1, -0.8, -5.0), (0, 0.0));
        // Clamping at either end drops any fractional carry.
        assert_eq!(next_wheel_volume(0, 0.6, -5.0), (0, 0.0));
        assert_eq!(next_wheel_volume(100, -0.6, 5.0), (100, 0.0));
        let (pct, rem) = next_wheel_volume(50, 0.0, -0.4);
        assert_eq!(pct, 50);
        assert!((rem + 0.4).abs() < 1e-5);
        let (pct, rem) = next_wheel_volume(pct, rem, -0.4);
        assert_eq!(pct, 49);
        assert!((rem - 0.2).abs() < 1e-5);
        let (pct, rem) = next_wheel_volume(50, 0.3, 0.0);
        assert_eq!(pct, 50);
        assert!((rem - 0.3).abs() < 1e-5);
    }

    #[test]
    fn context_canonicalization_treats_collection_spellings_as_liked() {
        assert!(same_context(
            "spotify:collection:liked",
            "spotify:user:abc:collection"
        ));
        assert!(same_context(
            "spotify:user:abc:collection",
            "spotify:user:xyz:collection"
        ));
        assert!(same_context(
            "spotify:collection:liked",
            "spotify:collection:liked"
        ));
        assert!(!same_context(
            "spotify:collection:liked",
            "spotify:playlist:liked"
        ));
        assert!(same_context("spotify:playlist:a", "spotify:playlist:a"));
        assert!(!same_context("spotify:playlist:a", "spotify:playlist:b"));
        assert!(!same_context("", "spotify:collection:liked"));
        assert!(same_context("", ""));
    }

    #[test]
    fn timeout_pending_restores_origin_but_keeps_wanted_and_in_flight() {
        for desired in [true, false] {
            let mut playback = PlaybackState {
                context_uri: Some("spotify:album:new".to_string()),
                pending_prev_context: Some(Some("spotify:playlist:prev".to_string())),
                pending_prev_target: Some(Target::Remote("phone".to_string())),
                pending_wanted_context: Some(Some("spotify:album:new".to_string())),
                load_in_flight: true,
                play_pending: Some(desired),
                play_pending_since: Some(Instant::now()),
                ..Default::default()
            };
            let mut target = Target::Local;
            let mut status = None;

            timeout_pending_state(&mut playback, &mut target, &mut status);

            assert_eq!(playback.timed_out_desired, Some(desired));
            assert_eq!(playback.play_pending, None);
            assert!(playback.play_pending_since.is_none());
            assert_eq!(
                playback.context_uri.as_deref(),
                Some("spotify:playlist:prev")
            );
            assert!(target == Target::Remote("phone".to_string()));
            assert_eq!(playback.pending_prev_context, None);
            assert_eq!(playback.pending_prev_target, None);
            assert_eq!(
                playback.pending_wanted_context,
                Some(Some("spotify:album:new".to_string()))
            );
            assert!(playback.load_in_flight);
            assert_eq!(status.as_deref(), Some(PENDING_TIMEOUT_MSG));
        }
    }

    #[test]
    fn settle_load_restore_discard_and_keep_wanted_transitions() {
        let mut playback = PlaybackState {
            context_uri: Some("new".to_string()),
            pending_prev_context: Some(None),
            pending_prev_target: Some(Target::Remote("dev".to_string())),
            pending_wanted_context: Some(Some("new".to_string())),
            load_in_flight: true,
            ..Default::default()
        };
        let mut target = Target::Local;

        settle_load_state(&mut playback, &mut target, true, true);

        assert_eq!(playback.context_uri, None);
        assert!(target == Target::Remote("dev".to_string()));
        assert_eq!(playback.pending_prev_context, None);
        assert_eq!(playback.pending_prev_target, None);
        assert_eq!(
            playback.pending_wanted_context,
            Some(Some("new".to_string()))
        );
        assert!(playback.load_in_flight);

        playback.context_uri = Some("current".to_string());
        playback.pending_prev_context = Some(Some("old".to_string()));
        playback.pending_prev_target = Some(Target::Local);
        playback.pending_wanted_context = Some(Some("wanted".to_string()));
        playback.load_in_flight = true;
        target = Target::Remote("x".to_string());

        settle_load_state(&mut playback, &mut target, false, false);

        assert_eq!(playback.context_uri.as_deref(), Some("current"));
        assert!(target == Target::Remote("x".to_string()));
        assert_eq!(playback.pending_prev_context, None);
        assert_eq!(playback.pending_prev_target, None);
        assert_eq!(playback.pending_wanted_context, None);
        assert!(!playback.load_in_flight);
    }

    #[test]
    fn confirmed_timeout_clears_only_matching_direction_and_timeout_status() {
        let mut desired = Some(false);
        let mut status = Some(PENDING_TIMEOUT_MSG.to_string());
        clear_timeout_state_if_confirmed(&mut desired, &mut status, true);
        assert_eq!(desired, Some(false));
        assert_eq!(status.as_deref(), Some(PENDING_TIMEOUT_MSG));

        clear_timeout_state_if_confirmed(&mut desired, &mut status, false);
        assert_eq!(desired, None);
        assert_eq!(status, None);

        let mut desired = Some(true);
        let mut status = Some("Other status".to_string());
        clear_timeout_state_if_confirmed(&mut desired, &mut status, true);
        assert_eq!(desired, None);
        assert_eq!(status.as_deref(), Some("Other status"));
    }

    #[test]
    fn supersede_pending_drops_or_preserves_wanted_context() {
        let mut playback = PlaybackState {
            cmd_seq: 3,
            load_in_flight: true,
            pending_wanted_context: Some(Some("wanted".to_string())),
            play_pending: Some(false),
            ..Default::default()
        };
        let mut status = Some(PENDING_TIMEOUT_MSG.to_string());

        supersede_pending_state(&mut playback, &mut status, true);

        assert_eq!(playback.play_pending, Some(true));
        assert!(playback.play_pending_since.is_some());
        assert_eq!(playback.cmd_seq, 4);
        assert_eq!(playback.timed_out_desired, None);
        assert_eq!(playback.pending_wanted_context, None);
        assert_eq!(status, None);

        let mut playback = PlaybackState {
            load_in_flight: true,
            timed_out_desired: Some(false),
            pending_wanted_context: Some(None),
            ..Default::default()
        };
        let mut status = Some(PENDING_TIMEOUT_MSG.to_string());
        supersede_pending_state(&mut playback, &mut status, false);
        assert_eq!(playback.play_pending, Some(false));
        assert_eq!(playback.timed_out_desired, None);
        assert_eq!(playback.pending_wanted_context, Some(None));
        assert_eq!(status, None);

        let mut playback = PlaybackState::default();
        let mut status = Some("Keep me".to_string());
        supersede_pending_state(&mut playback, &mut status, true);
        assert_eq!(status.as_deref(), Some("Keep me"));
    }

    #[test]
    fn invalidate_pending_bumps_seqs_and_optionally_keeps_load_seq() {
        let mut playback = PlaybackState {
            cmd_seq: 5,
            load_seq: 7,
            timed_out_desired: Some(true),
            play_pending: Some(true),
            play_pending_since: Some(Instant::now()),
            pending_prev_context: Some(Some("prev".to_string())),
            pending_prev_target: Some(Target::Remote("dev".to_string())),
            pending_wanted_context: Some(Some("wanted".to_string())),
            load_in_flight: true,
            ..Default::default()
        };
        let mut status = Some(PENDING_TIMEOUT_MSG.to_string());

        invalidate_pending_state(&mut playback, &mut status, false);
        assert_eq!(playback.cmd_seq, 6);
        assert_eq!(playback.load_seq, 8);
        assert_eq!(playback.timed_out_desired, None);
        assert_eq!(playback.play_pending, None);
        assert!(playback.play_pending_since.is_none());
        assert_eq!(playback.pending_prev_context, None);
        assert_eq!(playback.pending_prev_target, None);
        assert_eq!(playback.pending_wanted_context, None);
        assert!(!playback.load_in_flight);
        assert_eq!(status, None);

        playback.cmd_seq = 10;
        playback.load_seq = 20;
        playback.play_pending = Some(false);
        let mut status = Some("Other".to_string());
        invalidate_pending_state(&mut playback, &mut status, true);
        assert_eq!(playback.cmd_seq, 11);
        assert_eq!(playback.load_seq, 20);
        assert_eq!(playback.play_pending, None);
        assert_eq!(status.as_deref(), Some("Other"));
    }

    #[test]
    fn saved_session_defaults_roundtrip_and_repeat_mapping() {
        let defaults: SavedSession = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults.ui_context, None);
        assert_eq!(defaults.tracks, None);
        assert_eq!(defaults.current_uri, None);
        assert_eq!(defaults.position_ms, 0);
        assert!(!defaults.shuffle);
        assert!(!defaults.repeat_context);
        assert!(!defaults.repeat_track);

        let saved = SavedSession {
            ui_context: Some("spotify:playlist:p".to_string()),
            tracks: Some(vec!["spotify:track:a".to_string()]),
            current_uri: Some("spotify:track:a".to_string()),
            position_ms: 1234,
            shuffle: true,
            repeat_context: true,
            repeat_track: false,
        };
        let json = serde_json::to_string(&saved).unwrap();
        let back: SavedSession = serde_json::from_str(&json).unwrap();
        assert_eq!(back.ui_context.as_deref(), Some("spotify:playlist:p"));
        assert_eq!(back.tracks, Some(vec!["spotify:track:a".to_string()]));
        assert_eq!(back.current_uri.as_deref(), Some("spotify:track:a"));
        assert_eq!(back.position_ms, 1234);
        assert!(back.shuffle);
        assert!(back.repeat_context);
        assert!(!back.repeat_track);

        assert!(saved_repeat_mode(false, false) == RepeatMode::Off);
        assert!(saved_repeat_mode(true, false) == RepeatMode::Context);
        assert!(saved_repeat_mode(false, true) == RepeatMode::Track);
        assert!(saved_repeat_mode(true, true) == RepeatMode::Track);
    }

    #[test]
    fn volume_boundaries_round_clamp_and_restore() {
        assert_eq!(volume_pct(-0.2), 0);
        assert_eq!(volume_pct(0.0), 0);
        assert_eq!(volume_pct(0.004), 0);
        assert_eq!(volume_pct(0.005), 1);
        assert_eq!(volume_pct(0.125), 13);
        assert_eq!(volume_pct(0.994), 99);
        assert_eq!(volume_pct(0.995), 100);
        assert_eq!(volume_pct(1.0), 100);
        assert_eq!(volume_pct(1.5), 100);

        assert_eq!(clamped_volume_percent(0), 0);
        assert_eq!(clamped_volume_percent(50), 50);
        assert_eq!(clamped_volume_percent(100), 100);
        assert_eq!(clamped_volume_percent(101), 100);
        assert_eq!(clamped_volume_percent(u32::MAX), 100);

        assert_eq!(restore_volume_pct(0.001), 1);
        assert_eq!(restore_volume_pct(0.004), 1);
        assert_eq!(restore_volume_pct(0.5), 50);
        assert_eq!(restore_volume_pct(1.0), 100);
        assert_eq!(restore_volume_pct(0.0), 50);
        assert_eq!(restore_volume_pct(-0.1), 50);
        assert_eq!(restore_volume_pct(f32::NAN), 50);
    }

    #[test]
    fn wheel_delta_ignores_non_finite_ticks_and_tiny_motion() {
        let nan_ticks = rune::WheelEvent::new(0.0, 24.0).ticks(Some(f32::NAN));
        assert_eq!(wheel_volume_delta(&nan_ticks), Some(1.0));
        let inf_ticks = rune::WheelEvent::new(0.0, 0.0).ticks(Some(f32::INFINITY));
        assert_eq!(wheel_volume_delta(&inf_ticks), None);
        let diagonal_ticks = rune::WheelEvent::new(24.0, 0.0).ticks(Some(1.0));
        assert_eq!(wheel_volume_delta(&diagonal_ticks), Some(5.0));
        let trackpad_down = rune::WheelEvent::new(0.0, -12.0).precise(true);
        assert_eq!(wheel_volume_delta(&trackpad_down), Some(-0.5));
        let tiny = rune::WheelEvent::new(0.0, 1e-9).precise(true);
        assert_eq!(wheel_volume_delta(&tiny), None);
    }

    #[test]
    fn liked_uris_skip_empty_entries_without_reordering() {
        let rows = vec![
            row(""),
            row("spotify:track:a"),
            row("spotify:track:b"),
            row("spotify:track:c"),
        ];
        let (uris, offset) = liked_uris_and_offset(&rows, Some("spotify:track:c"));
        assert_eq!(
            uris,
            vec![
                "spotify:track:a".to_string(),
                "spotify:track:b".to_string(),
                "spotify:track:c".to_string()
            ]
        );
        assert_eq!(offset.as_deref(), Some("spotify:track:c"));
        let (uris, offset) = liked_uris_and_offset(&rows, Some(""));
        assert_eq!(uris.len(), 3);
        assert_eq!(offset, None);
        let empty_rows = vec![row("")];
        assert_eq!(
            liked_uris_and_offset(&empty_rows, Some("")),
            (Vec::new(), None)
        );
    }

    #[test]
    fn shuffle_and_repeat_helpers_cycle_boundaries() {
        assert!(next_repeat_mode(None) == RepeatMode::Off);
        assert!(next_repeat_mode(Some(RepeatMode::Off)) == RepeatMode::Context);
        assert!(next_repeat_mode(Some(RepeatMode::Context)) == RepeatMode::Track);
        assert!(next_repeat_mode(Some(RepeatMode::Track)) == RepeatMode::Off);

        assert!(toggled_shuffle(None));
        assert!(!toggled_shuffle(Some(true)));
        assert!(toggled_shuffle(Some(false)));
    }

    fn snapshot(
        uri: &str,
        context: Option<&str>,
        playing: bool,
        progress_ms: u64,
        duration_ms: u64,
        device_volume: Option<u32>,
    ) -> PlayerSnapshot {
        PlayerSnapshot {
            context_uri: context.map(str::to_string),
            track: Some(row(uri)),
            is_playing: playing,
            progress_ms,
            duration_ms,
            shuffle: false,
            repeat: RepeatMode::Off,
            device: Some(Device {
                id: "dev".to_string(),
                name: "Ferrite".to_string(),
                kind: "Speaker".to_string(),
                volume_percent: device_volume,
            }),
        }
    }

    #[test]
    fn reconciled_target_follows_active_device_without_empty_ids() {
        let device = |id: &str| Device {
            id: id.to_string(),
            name: "Device".to_string(),
            kind: "Speaker".to_string(),
            volume_percent: None,
        };
        assert_eq!(
            reconciled_target(&Target::Local, Some(&device("phone")), Some("ours")),
            Some(Target::Remote("phone".to_string()))
        );
        assert_eq!(
            reconciled_target(
                &Target::Remote("phone".to_string()),
                Some(&device("ours")),
                Some("ours")
            ),
            Some(Target::Local)
        );
        assert_eq!(
            reconciled_target(
                &Target::Remote("old".to_string()),
                Some(&device("new")),
                Some("ours")
            ),
            Some(Target::Remote("new".to_string()))
        );
        assert_eq!(
            reconciled_target(
                &Target::Remote("phone".to_string()),
                Some(&device("phone")),
                Some("ours")
            ),
            None
        );
        assert_eq!(
            reconciled_target(
                &Target::Remote("phone".to_string()),
                Some(&device("")),
                Some("ours")
            ),
            None
        );
        assert_eq!(reconciled_target(&Target::Local, None, Some("ours")), None);
    }

    #[test]
    fn snapshot_match_requires_the_explicit_remote_target() {
        let ours = snapshot("spotify:track:a", None, true, 0, 100, None);
        assert!(snapshot_matches_target(&ours, &Target::Local, Some("dev")));
        assert!(!snapshot_matches_target(
            &ours,
            &Target::Remote("phone".to_string()),
            Some("dev")
        ));
        assert!(snapshot_matches_target(
            &ours,
            &Target::Remote("dev".to_string()),
            Some("dev")
        ));
    }

    #[test]
    fn remote_polling_continues_while_local_session_is_inactive() {
        assert!(should_poll_remote(false, true, false, false));
        assert!(!should_poll_remote(true, true, false, false));
        assert!(should_poll_remote(true, false, false, false));
        assert!(should_poll_remote(true, true, true, false));
        // During an in-flight local takeover, don't poll the stale remote state.
        assert!(!should_poll_remote(true, true, true, true));
    }

    #[test]
    fn show_updates_anchors_context_pending_confirmation_and_volume_lock() {
        let mut playback = PlaybackState {
            stopped: true,
            seek_preview: Some(42),
            ..Default::default()
        };
        playback.show(snapshot(
            "spotify:track:a",
            Some("spotify:album:x"),
            false,
            1500,
            3000,
            Some(40),
        ));
        assert_eq!(playback.context_uri.as_deref(), Some("spotify:album:x"));
        assert_eq!(playback.display_ms, 1500);
        assert_eq!(playback.anchor_ms, 1500);
        assert!(playback.anchor_at.is_some());
        assert_eq!(playback.device_id.as_deref(), Some("dev"));
        assert!((playback.volume - 0.40).abs() < 1e-6);
        assert!(!playback.stopped);
        assert_eq!(playback.seek_preview, None);
        assert_eq!(
            playback.track().map(|t| t.uri.as_str()),
            Some("spotify:track:a")
        );
        assert!(!playback.is_playing());

        playback.seek_preview = Some(777);
        playback.volume_wheel_due = Some(Instant::now());
        playback.show(snapshot(
            "spotify:track:a",
            Some("spotify:album:x"),
            true,
            200,
            3000,
            Some(90),
        ));
        assert_eq!(playback.seek_preview, Some(777));
        assert!((playback.volume - 0.40).abs() < 1e-6);
        assert!(playback.is_playing());

        playback.volume_wheel_due = None;
        playback.show(snapshot("spotify:track:a", None, true, 300, 3000, Some(55)));
        assert_eq!(playback.context_uri, None);
        assert!((playback.volume - 0.55).abs() < 1e-6);

        playback.play_pending = Some(true);
        playback.play_pending_since = Some(Instant::now());
        playback.pending_prev_context = Some(Some("prev".to_string()));
        playback.pending_prev_target = Some(Target::Remote("phone".to_string()));
        playback.pending_wanted_context = Some(Some("wanted".to_string()));
        playback.load_in_flight = true;
        playback.show(snapshot(
            "spotify:track:b",
            Some("wanted"),
            false,
            0,
            100,
            None,
        ));
        assert_eq!(playback.play_pending, Some(true));
        assert!(playback.load_in_flight);
        playback.show(snapshot(
            "spotify:track:b",
            Some("wanted"),
            true,
            0,
            100,
            None,
        ));
        assert_eq!(playback.play_pending, None);
        assert!(playback.play_pending_since.is_none());
        assert_eq!(playback.pending_prev_context, None);
        assert_eq!(playback.pending_prev_target, None);
        assert_eq!(playback.pending_wanted_context, None);
        assert!(!playback.load_in_flight);

        playback.play_pending = Some(false);
        playback.play_pending_since = Some(Instant::now());
        playback.show(snapshot(
            "spotify:track:b",
            Some("wanted"),
            false,
            0,
            100,
            None,
        ));
        assert_eq!(playback.play_pending, None);
    }

    #[test]
    fn current_position_interpolates_and_clamps_to_duration() {
        let mut playback = PlaybackState::default();
        playback.show(snapshot("spotify:track:a", None, false, 1200, 1000, None));
        assert_eq!(playback.current_position_ms(), 1000);

        let mut playback = PlaybackState::default();
        playback.show(snapshot("spotify:track:a", None, true, 500, 1000, None));
        playback.anchor_at = Some(Instant::now() - Duration::from_secs(2));
        assert_eq!(playback.current_position_ms(), 1000);

        let mut playback = PlaybackState::default();
        playback.show(snapshot("spotify:track:a", None, false, 750, 0, None));
        assert_eq!(playback.current_position_ms(), 750);

        let mut playback = PlaybackState::default();
        playback.show(snapshot("spotify:track:a", None, true, 100, 5000, None));
        playback.anchor_at = Some(Instant::now());
        let pos = playback.current_position_ms();
        assert!((100..1000).contains(&pos));

        playback.anchor_at = None;
        playback.display_ms = 234;
        assert_eq!(playback.current_position_ms(), 234);
    }
}
