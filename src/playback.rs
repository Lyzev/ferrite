//! Playback routing + now-playing state. Ferrite is its own Spotify Connect device
//! (local, via the player thread) by default — that's the point of the app. Explicitly
//! transferring to another device in the picker switches commands to the Web API
//! remote path until you transfer back.

use crate::api::Client;
use crate::model::{PlayerSnapshot, RepeatMode, TrackRow};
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

#[derive(Clone, PartialEq, Default)]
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

impl PlaybackState {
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
        let new_uri = snapshot.track.as_ref().map(|t| t.uri.clone());
        let old_uri = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.track.as_ref())
            .map(|t| t.uri.clone());
        if new_uri != old_uri {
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
            self.play_pending = None;
            self.play_pending_since = None;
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
        self.snapshot = Some(snapshot);
    }
}

impl State {
    /// Our own Connect device id (generated + persisted on first local start).
    pub fn our_device_id(&self) -> Option<String> {
        self.settings.device_id.clone()
    }

    pub fn is_local_target(&self) -> bool {
        matches!(self.target, Target::Local)
    }

    pub(crate) fn remote_device(&self) -> Option<&str> {
        match &self.target {
            Target::Remote(id) => Some(id.as_str()),
            Target::Local => None,
        }
    }

    /// Start the local player thread (idempotent). First start may prompt one browser
    /// login for playback credentials; the resulting blob is cached by librespot.
    pub fn start_local_player(&mut self) {
        if self.player_tx.is_some() {
            return;
        }
        let device_id = store::ensure_device_id(&mut self.settings);
        let cfg = PlayerCfg {
            device_id,
            device_name: self.settings.device_name.clone(),
            volume: self.playback.volume,
            bitrate: self.settings.bitrate,
            gapless: self.settings.gapless,
            normalisation: self.settings.normalisation,
            normalisation_type: self.settings.normalisation_type.clone(),
            normalisation_pregain_db: self.settings.normalisation_pregain_db,
        };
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
            Some(SessionOrigin {
                ui_context: Some(ctx.to_string()),
                tracks: None,
            })
        } else {
            Some(SessionOrigin {
                ui_context: None,
                tracks: Some(vec![track.uri.clone()]),
            })
        }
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
        self.playback.play_pending = None;
        self.playback.play_pending_since = None;
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: saved.ui_context.clone(),
            tracks: saved.tracks.clone(),
        });
        self.playback.session_saved_at = Some(Instant::now());
        let saved_repeat = if saved.repeat_track {
            RepeatMode::Track
        } else if saved.repeat_context {
            RepeatMode::Context
        } else {
            RepeatMode::Off
        };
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
            self.playback.timed_out_desired = self.playback.play_pending;
            self.playback.play_pending = None;
            self.playback.play_pending_since = None;
            self.settle_load_keep(true, true);
            if self.player_tx.is_some() {
                // Don't let the timed-out load start playing later under the
                // restored identity.
                self.local_cmd(PlayerCmd::Pause);
            }
            self.status = Some(PENDING_TIMEOUT_MSG.to_string());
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
        let should_poll_remote = self.player_tx.is_none() || !self.is_local_target();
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
                        if snapshot.is_none() {
                            s.playback.anchor_ms = 0;
                            s.playback.display_ms = 0;
                            s.playback.context_uri = None;
                            s.playback.seek_preview = None;
                            s.playback.snapshot = None;
                            if matches!(s.target, Target::Remote(_)) {
                                // The remote target went away: fall back to this
                                // computer (Ferrite's own Connect device).
                                s.target = Target::Local;
                                s.invalidate_pending();
                            }
                            s.maybe_restore_saved_session();
                        } else if let Some(snap) = &snapshot {
                            s.pending_restore = None;
                            let device_is_ours = snap
                                .device
                                .as_ref()
                                .map(|d| Some(&d.id) == s.our_device_id().as_ref())
                                .unwrap_or(false);
                            let following_remote =
                                s.player_tx.is_none() || matches!(s.target, Target::Remote(_));
                            if following_remote && !device_is_ours {
                                if let Some(dev) = &snap.device
                                    && !matches!(&s.target, Target::Remote(id) if id == &dev.id)
                                {
                                    s.target = Target::Remote(dev.id.clone());
                                    s.clear_saved_session();
                                }
                            } else if matches!(s.target, Target::Remote(_)) && s.player_tx.is_some()
                            {
                                s.target = Target::Local;
                            }
                            if let Some(track) = &snap.track {
                                s.request_like_states(vec![track.uri.clone()]);
                                if let Some(url) = track.art(300)
                                    && let Some(handle) = s.handle()
                                {
                                    s.art.request(&url, 48.0, &handle);
                                }
                            }
                            if s.player_tx.is_none() || !s.is_local_target() {
                                s.playback.show(snap.clone());
                                if s.playback.timed_out_desired == Some(snap.is_playing) {
                                    s.playback.timed_out_desired = None;
                                    if s.status.as_deref() == Some(PENDING_TIMEOUT_MSG) {
                                        s.status = None;
                                    }
                                }
                            }
                            #[cfg(target_os = "linux")]
                            s.publish_mpris();
                        }
                    }
                    Err(e) => {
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
        let _ = rune::task::spawn(name, move || {
            let result = work(api);
            handle.update(move |s, _| match result {
                Ok(()) => {
                    if s.session != session {
                        return;
                    }
                    s.refresh_player();
                }
                Err(e) => {
                    if s.session != session {
                        return;
                    }
                    let current = s.playback.cmd_seq == load_seq;
                    // Only settle when this command is still the newest load;
                    // a stale error must not roll back a newer load.
                    if clear_pending && current {
                        s.playback.play_pending = None;
                        s.playback.play_pending_since = None;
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

    pub fn play_context(&mut self, context_uri: String, offset_uri: Option<String>) {
        if let Some(device) = self.remote_device().map(str::to_string) {
            if self.playback.pending_prev_context.is_none() {
                self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
                self.playback.pending_prev_target = Some(self.target.clone());
            }
            self.supersede_pending(true);
            self.playback.pending_wanted_context = Some(Some(context_uri.clone()));
            self.playback.load_in_flight = true;
            self.playback.context_uri = Some(context_uri.clone());
            let fallback_ctx = context_uri.clone();
            let fallback_off = offset_uri.clone();
            if context_uri.contains(":collection") && !self.liked.is_empty() {
                let mut uris: Vec<String> = self.liked.iter().map(|t| t.uri.clone()).collect();
                if let Some(offset) = &offset_uri {
                    uris.retain(|u| u != offset);
                    uris.insert(0, offset.clone());
                }
                self.remote_cmd_or_local(
                    "ferrite-play-context",
                    move |api| api.play_uris(Some(&device), &uris),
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
        if self.playback.pending_prev_context.is_none() {
            self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
            self.playback.pending_prev_target = Some(self.target.clone());
        }
        self.supersede_pending(true);
        let prev_load_seq = self.playback.load_seq;
        self.playback.load_seq += 1;
        self.playback.pending_wanted_context = Some(Some(context_uri.clone()));
        self.playback.load_in_flight = true;
        self.target = Target::Local;
        self.playback.context_uri = Some(context_uri.clone());
        self.start_local_player();
        if !self.local_ready() {
            self.playback.load_seq = prev_load_seq;
            return;
        }
        // The Web API only accepts album/artist/playlist contexts; the Liked
        // collection URI is librespot-internal. Locally it works as a context,
        // remotely we fall back to the loaded tracks as an explicit list.
        if context_uri.contains(":collection") && !self.liked.is_empty() {
            let mut uris: Vec<String> = self.liked.iter().map(|t| t.uri.clone()).collect();
            if let Some(offset) = &offset_uri {
                uris.retain(|u| u != offset);
                uris.insert(0, offset.clone());
            }
            self.playback.restore_controls = None;
            self.playback.session_origin = Some(SessionOrigin {
                ui_context: Some(context_uri.clone()),
                tracks: Some(uris.clone()),
            });
            self.local_cmd(PlayerCmd::Load {
                context: None,
                tracks: Some(uris),
                offset_uri: None,
                seq: self.playback.load_seq,
            });
            return;
        }
        self.playback.restore_controls = None;
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: Some(context_uri.clone()),
            tracks: None,
        });
        self.local_cmd(PlayerCmd::Load {
            context: Some(context_uri),
            tracks: None,
            offset_uri,
            seq: self.playback.load_seq,
        });
    }

    pub fn play_uris(&mut self, uris: Vec<String>) {
        if let Some(device) = self.remote_device().map(str::to_string) {
            if self.playback.pending_prev_context.is_none() {
                self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
                self.playback.pending_prev_target = Some(self.target.clone());
            }
            self.supersede_pending(true);
            self.playback.pending_wanted_context = Some(None);
            self.playback.load_in_flight = true;
            self.playback.context_uri = None;
            let fallback_uris = uris.clone();
            self.remote_cmd_or_local(
                "ferrite-play-uris",
                move |api| api.play_uris(Some(&device), &uris),
                move |s| s.play_uris(fallback_uris),
            );
            return;
        }
        if self.playback.pending_prev_context.is_none() {
            self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
            self.playback.pending_prev_target = Some(self.target.clone());
        }
        self.supersede_pending(true);
        let prev_load_seq = self.playback.load_seq;
        self.playback.load_seq += 1;
        self.playback.pending_wanted_context = Some(None);
        self.playback.load_in_flight = true;
        self.target = Target::Local;
        self.playback.context_uri = None;
        self.start_local_player();
        if !self.local_ready() {
            self.playback.load_seq = prev_load_seq;
            return;
        }
        self.playback.restore_controls = None;
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: None,
            tracks: Some(uris.clone()),
        });
        self.local_cmd(PlayerCmd::Load {
            context: None,
            tracks: Some(uris),
            offset_uri: None,
            seq: self.playback.load_seq,
        });
    }

    /// Settle an optimistic context load: restore=(context_uri,target) rolled back
    /// to the pre-load origin (failure/timeout paths), discard=captured origin
    /// dropped (confirmation paths). Also drops the wanted-context stamp.
    pub(crate) fn settle_load(&mut self, restore: bool) {
        self.settle_load_keep(restore, false);
    }

    /// keep_wanted: timeout restore preserves the wanted-context stamp so a
    /// late TrackStarted still stamps the load's own context, not the origin's.
    pub(crate) fn settle_load_keep(&mut self, restore: bool, keep_wanted: bool) {
        if restore {
            if let Some(prev) = self.playback.pending_prev_context.take() {
                self.playback.context_uri = prev;
            }
            if let Some(prev_target) = self.playback.pending_prev_target.take() {
                self.target = prev_target;
            }
        } else {
            self.playback.pending_prev_context = None;
            self.playback.pending_prev_target = None;
        }
        if !keep_wanted {
            self.playback.pending_wanted_context = None;
            self.playback.load_in_flight = false;
        }
    }

    /// Every new play/pause command supersedes any timed-out command: drop the
    /// retained timeout state (and its message) so it can't outlive its command
    /// or clear a newer command's pending state.
    /// Transferring devices invalidates any in-flight command state: pending
    /// spinner, rollback pair, and seqs (late local events become stale).
    pub(crate) fn invalidate_pending(&mut self) {
        self.clear_timed_out();
        self.playback.play_pending = None;
        self.playback.play_pending_since = None;
        self.playback.cmd_seq += 1;
        self.playback.load_seq += 1;
        self.settle_load(false);
    }

    /// Drop retained timeout state (a skip/transfer is a newer command than
    /// whatever timed out; its resolution must not outlive it).
    pub(crate) fn clear_timed_out(&mut self) {
        self.playback.timed_out_desired = None;
        if self.status.as_deref() == Some(PENDING_TIMEOUT_MSG) {
            self.status = None;
        }
    }

    pub(crate) fn supersede_pending(&mut self, desired: bool) {
        // A timed-out load still in flight keeps its wanted stamp: the timeout
        // message invites a transport retry press, and that press must not
        // destroy the context the loader's late confirmation will stamp.
        // (Load sites overwrite wanted right after superseding, so preserving
        // here only affects transport presses; thread FIFO keeps Load first.)
        let keep_wanted = self.playback.load_in_flight && self.playback.timed_out_desired.is_some();
        self.playback.timed_out_desired = None;
        if !keep_wanted {
            self.playback.pending_wanted_context = None;
        }
        if self.status.as_deref() == Some(PENDING_TIMEOUT_MSG) {
            self.status = None;
        }
        self.playback.play_pending = Some(desired);
        self.playback.play_pending_since = Some(Instant::now());
        self.playback.cmd_seq += 1;
    }

    /// After a start attempt: if the local player thread couldn't start, fail the
    /// pending command loudly instead of spinning until the timeout.
    pub(crate) fn local_ready(&mut self) -> bool {
        if self.player_tx.is_some() {
            return true;
        }
        self.playback.play_pending = None;
        self.playback.play_pending_since = None;
        self.settle_load(true);
        self.status = Some("Local player unavailable \u{2014} try again in a moment.".to_string());
        false
    }

    fn mark_pending(&mut self, playing: bool) {
        self.supersede_pending(playing);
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
        self.mark_pending(true);
        if self.is_local_target() {
            let fresh_player = self.player_tx.is_none();
            self.start_local_player();
            if !self.local_ready() {
                return;
            }
            if fresh_player {
                self.reload_snapshot_on_fresh_player();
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

    /// A freshly built local Spirc starts without a loaded track. If the UI
    /// already has a snapshot (for example our Connect device was still shown
    /// by the Web API), a bare Play would be ignored; load that snapshot
    /// instead so Play starts this computer's player.
    fn reload_snapshot_on_fresh_player(&mut self) {
        let Some(track_uri) = self.playback.track().map(|t| t.uri.clone()) else {
            return;
        };
        let ctx = self
            .playback
            .context_uri
            .clone()
            .filter(|c| c.starts_with("spotify:"));
        let origin = self.origin_from_current_snapshot();
        self.playback.load_seq += 1;
        let seq = self.playback.load_seq;
        self.playback.pending_wanted_context =
            Some(ctx.clone().or_else(|| self.playback.context_uri.clone()));
        self.playback.load_in_flight = true;
        self.playback.session_origin = origin;
        self.playback.restore_controls = None;
        if let Some(context) = ctx {
            self.local_cmd(PlayerCmd::Load {
                context: Some(context),
                tracks: None,
                offset_uri: Some(track_uri),
                seq,
            });
        } else {
            self.local_cmd(PlayerCmd::Load {
                context: None,
                tracks: Some(vec![track_uri.clone()]),
                offset_uri: Some(track_uri),
                seq,
            });
        }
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
        self.mark_pending(false);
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
            if self.playback.pending_prev_context.is_none() {
                self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
                self.playback.pending_prev_target = Some(self.target.clone());
            }
            self.supersede_pending(true);
            self.playback.pending_wanted_context = Some(Some(context_uri.to_string()));
            self.playback.load_in_flight = true;
            self.playback.context_uri = Some(context_uri.to_string());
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
        if self.playback.pending_prev_context.is_none() {
            self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
            self.playback.pending_prev_target = Some(self.target.clone());
        }
        self.supersede_pending(true);
        let prev_load_seq = self.playback.load_seq;
        self.playback.load_seq += 1;
        self.playback.pending_wanted_context = Some(Some(context_uri.to_string()));
        self.playback.load_in_flight = true;
        self.target = Target::Local;
        self.playback.context_uri = Some(context_uri.to_string());
        self.start_local_player();
        if !self.local_ready() {
            self.playback.load_seq = prev_load_seq;
            return;
        }
        self.playback.restore_controls = None;
        self.playback.session_origin = Some(SessionOrigin {
            ui_context: Some(context_uri.to_string()),
            tracks: Some(uris.clone()),
        });
        self.local_cmd(PlayerCmd::Load {
            context: None,
            tracks: Some(uris),
            offset_uri: Some(uri.to_string()),
            seq: self.playback.load_seq,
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
    pub fn next_track(&mut self) {
        self.clear_timed_out();
        if self.playback.track().is_none() {
            return;
        }
        if self.is_local_target() {
            self.local_cmd(PlayerCmd::Next);
            return;
        }
        let device = self.remote_device().map(str::to_string);
        self.remote_cmd("ferrite-next", false, move |api| {
            api.next(device.as_deref())
        });
    }

    pub fn prev_track(&mut self) {
        self.clear_timed_out();
        if self.playback.track().is_none() {
            return;
        }
        if self.is_local_target() {
            self.local_cmd(PlayerCmd::Prev);
            return;
        }
        let device = self.remote_device().map(str::to_string);
        self.remote_cmd("ferrite-prev", false, move |api| {
            api.previous(device.as_deref())
        });
    }

    pub fn seek_ms(&mut self, position_ms: u64) {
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
        let percent = percent.min(100);
        self.playback.volume = percent as f32 / 100.0;
        self.settings.volume = self.playback.volume;
        store::save_settings(&self.settings.clone());
        if self.is_local_target() {
            self.local_cmd(PlayerCmd::Volume(self.playback.volume));
            #[cfg(target_os = "linux")]
            self.publish_mpris();
            return;
        }
        let device = self.remote_device().map(str::to_string);
        self.remote_cmd("ferrite-volume", false, move |api| {
            api.set_volume(device.as_deref(), percent)
        });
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
        let on = self
            .playback
            .snapshot
            .as_ref()
            .map(|s| !s.shuffle)
            .unwrap_or(true);
        self.set_shuffle_direct(on);
    }

    pub fn set_repeat_mode(&mut self, mode: RepeatMode) {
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
        let next = match self.playback.snapshot.as_ref().map(|s| s.repeat) {
            Some(RepeatMode::Off) => RepeatMode::Context,
            Some(RepeatMode::Context) => RepeatMode::Track,
            _ => RepeatMode::Off,
        };
        self.set_repeat_mode(next);
    }

    pub fn transfer(&mut self, device_id: String) {
        let ours = store::ensure_device_id(&mut self.settings);
        if device_id == ours {
            self.invalidate_pending();
            self.target = Target::Local;
            if let Some(origin) = self.origin_from_current_snapshot() {
                self.playback.session_origin = Some(origin);
            }
            self.start_local_player();
            self.local_cmd(PlayerCmd::TransferHere(self.playback.load_seq));
            if self.audio_dirty {
                // Delayed well past activate()'s 900ms settle + transfer send
                // so the rebuild can't abort the transfer mid-flight.
                self.schedule_player_restart_after(Duration::from_millis(2500));
            }
            return;
        }
        let prev_target = self.target.clone();
        let was_local = matches!(prev_target, Target::Local);
        let local_was_playing =
            self.playback.is_playing() || self.playback.play_pending == Some(true);
        self.invalidate_pending();
        self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
        self.playback.pending_prev_target = Some(prev_target);
        let load_seq = self.playback.cmd_seq;
        self.target = Target::Remote(device_id.clone());
        if was_local {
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
                        s.refresh_player();
                    }
                    Err(e) => {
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

    /// "Play on this computer" from the device picker (before Ferrite's device exists).
    pub fn play_here(&mut self) {
        self.invalidate_pending();
        self.target = Target::Local;
        if let Some(origin) = self.origin_from_current_snapshot() {
            self.playback.session_origin = Some(origin);
        }
        self.start_local_player();
        self.local_cmd(PlayerCmd::TransferHere(self.playback.load_seq));
        if self.audio_dirty {
            self.schedule_player_restart_after(Duration::from_millis(2500));
        }
    }

    pub fn toggle_mute(&mut self) {
        let pct = volume_pct(self.playback.volume);
        if pct > 0 {
            self.playback.prev_volume = self.playback.volume;
            self.set_volume_percent(0);
        } else {
            let restore_pct = if self.playback.prev_volume > 0.0 {
                volume_pct(self.playback.prev_volume).max(1)
            } else {
                50
            };
            self.set_volume_percent(restore_pct);
        }
    }

    // -- local player events -------------------------------------------------------
}

#[cfg(test)]
mod tests {
    use super::{next_wheel_volume, wheel_volume_delta};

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
    }
}
