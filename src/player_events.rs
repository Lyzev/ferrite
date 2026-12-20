//! Local player thread events applied to app state (TrackStarted/Paused/... and
//! the metadata fetch that fills in a fresh snapshot's track).

use crate::model::{Device, PlayerSnapshot, TrackRow};
use crate::playback::Target;
use crate::player::PlayerEvt;
use crate::state::State;
use std::time::{Duration, Instant};

fn forces_session_save(evt: &PlayerEvt) -> bool {
    matches!(
        evt,
        PlayerEvt::TrackStarted(..)
            | PlayerEvt::Paused(..)
            | PlayerEvt::Stopped(..)
            | PlayerEvt::Seeked(..)
            | PlayerEvt::Failed(..)
    )
}

/// Local-thread events that must never mutate the bar while a remote device
/// is targeted (late local Playing/Paused would overwrite remote state;
/// transfer-away also makes our spirc disconnect, whose Failed would
/// otherwise stick an error status over healthy remote playback).
fn is_local_only_event(evt: &PlayerEvt) -> bool {
    matches!(
        evt,
        PlayerEvt::TrackStarted(..)
            | PlayerEvt::Paused(..)
            | PlayerEvt::Stopped(..)
            | PlayerEvt::Position(_)
            | PlayerEvt::Seeked(_)
            | PlayerEvt::Volume(_)
            | PlayerEvt::QueueChanged(_)
            | PlayerEvt::Failed(..)
            | PlayerEvt::SessionActive
            | PlayerEvt::SessionInactive
    )
}

impl State {
    pub fn apply_player_event(&mut self, evt: PlayerEvt) {
        let force_session_save = forces_session_save(&evt);
        // Track local Connect ownership even while a remote device is targeted;
        // later transfers and device-picker state need to know this player is
        // currently inactive/disconnected.
        match &evt {
            PlayerEvt::SessionInactive => self.playback.local_inactive = true,
            PlayerEvt::SessionActive => self.playback.local_inactive = false,
            _ => {}
        }
        if !self.is_local_target() && is_local_only_event(&evt) {
            return;
        }
        match evt {
            PlayerEvt::TrackStarted(uri, seq) => {
                if seq != self.playback.load_seq {
                    return;
                }
                self.playback.local_inactive = false;
                self.playback.local_loaded = true;
                if self
                    .status
                    .as_deref()
                    .is_some_and(|st| st.starts_with("Playback moved"))
                {
                    self.status = None;
                }
                let restore_controls = self.playback.restore_controls.take();
                let wanted_pending = self.playback.pending_wanted_context.is_some();
                if let Some(wanted) = self.playback.pending_wanted_context.take() {
                    self.playback.context_uri = wanted;
                }
                self.playback.stopped = false;
                // A confirmed Playing/TrackStarted resolves any timed-out
                // command, including a timed-out Pause (desired=false).
                self.clear_timed_out();
                self.playback.seek_preview = None;
                if self.playback.play_pending != Some(false) {
                    self.playback.clear_pending();
                }
                self.settle_load(false);
                self.target = Target::Local;
                let id = uri.trim_start_matches("spotify:track:").to_string();
                let current_id = self.playback.track().map(|t| t.id.clone());
                if current_id.as_deref() != Some(id.as_str()) {
                    self.playback.snapshot = Some(PlayerSnapshot {
                        track: Some(TrackRow::placeholder(id.clone(), uri.clone(), 0, "")),
                        context_uri: self.playback.context_uri.clone(),
                        is_playing: self.playback.play_pending != Some(false),
                        progress_ms: 0,
                        duration_ms: 0,
                        shuffle: self
                            .playback
                            .snapshot
                            .as_ref()
                            .map(|s| s.shuffle)
                            .unwrap_or(false),
                        repeat: self
                            .playback
                            .snapshot
                            .as_ref()
                            .map(|s| s.repeat)
                            .unwrap_or_default(),
                        device: Some(Device {
                            id: self.settings.device_id.clone().unwrap_or_default(),
                            name: self.settings.device_name.clone(),
                            kind: "Speaker".to_string(),
                            volume_percent: Some((self.playback.volume * 100.0) as u32),
                        }),
                    });
                    self.playback.anchor_ms = 0;
                    self.playback.anchor_at = Some(Instant::now());
                    self.playback.display_ms = 0;
                    self.fetch_track_metadata(id);
                } else if let Some(snap) = &mut self.playback.snapshot {
                    snap.is_playing = self.playback.play_pending != Some(false);
                    if wanted_pending {
                        snap.context_uri = self.playback.context_uri.clone();
                    }
                }
                if let Some((shuffle, repeat)) = restore_controls
                    && let Some(snap) = &mut self.playback.snapshot
                {
                    snap.shuffle = shuffle;
                    snap.repeat = repeat;
                }
            }
            PlayerEvt::Paused(position_ms, track_uri, seq) => {
                if seq != self.playback.load_seq {
                    return;
                }
                self.playback.local_inactive = false;
                self.playback.local_loaded = true;
                let load_pending = self.playback.load_in_flight;
                let current_uri = self.playback.track().map(|t| t.uri.clone());
                let is_new_track = track_uri
                    .as_ref()
                    .is_some_and(|u| Some(u) != current_uri.as_ref());
                self.playback.stopped = false;
                if load_pending && (is_new_track || self.playback.play_pending.is_none()) {
                    // Load landed paused on a new track, or a paused Restore
                    // acknowledged the same track: build/stamp its snapshot via
                    // the TrackStarted path (which also settles the load), then
                    // apply the paused position/state below.
                    let uri = track_uri.unwrap_or_else(|| {
                        self.playback
                            .track()
                            .map(|t| t.uri.clone())
                            .unwrap_or_default()
                    });
                    let seq = self.playback.load_seq;
                    let timed_out_before = self.playback.timed_out_desired;
                    let status_before = self.status.clone();
                    self.apply_player_event(PlayerEvt::TrackStarted(uri, seq));
                    // The synthetic TrackStarted only builds the snapshot; this
                    // event is Paused, so it must not confirm a timed-out Play.
                    if timed_out_before == Some(true) && self.playback.timed_out_desired.is_none() {
                        self.playback.timed_out_desired = Some(true);
                        if self.status.is_none()
                            && status_before.as_deref()
                                == Some(crate::playback::PENDING_TIMEOUT_MSG)
                        {
                            self.status = status_before;
                        }
                    }
                } else if !load_pending {
                    self.settle_load(false);
                }
                // A pending PAUSE is fulfilled by any Paused event; an in-flight
                // load keeps its rollback pair, wanted stamp, and deadline.
                self.clear_timed_out_if_confirmed(false);
                if self.playback.play_pending == Some(false) {
                    self.playback.clear_pending();
                }
                self.playback.seek_preview = None;
                self.set_position_anchor(position_ms);
                self.playback.mark_paused();
            }
            PlayerEvt::Position(position_ms) => {
                if !(self.playback.load_in_flight && self.playback.play_pending == Some(true)) {
                    // Old-track ticks must not move the seekbar mid-load.
                    self.set_position_anchor(position_ms);
                }
            }
            PlayerEvt::Seeked(position_ms) => {
                if !(self.playback.load_in_flight && self.playback.play_pending == Some(true)) {
                    self.set_position_anchor(position_ms);
                    self.lyrics.clock_ms = position_ms as u64;
                }
            }
            PlayerEvt::Stopped(_track_uri, seq) => {
                if seq != self.playback.load_seq {
                    return;
                }
                self.playback.local_loaded = true;
                self.playback.stopped = true;
                if !(self.playback.load_in_flight && self.playback.play_pending == Some(true)) {
                    self.settle_load(true);
                    self.playback.seek_preview = None;
                    if self.playback.play_pending != Some(true) {
                        self.playback.clear_pending();
                    }
                }
                self.clear_timed_out_if_confirmed(false);
                self.playback.mark_paused();
            }
            PlayerEvt::Volume(volume) => {
                // Don't let a late echo of an older volume overwrite the
                // optimistic preview while wheel scrolling is still settling.
                if self.playback.volume_wheel_due.is_none() {
                    self.playback.volume = volume as f32 / u16::MAX as f32;
                }
            }
            PlayerEvt::Failed(message, seq) => {
                // Stale failure from a superseded load: never settle/roll back
                // the current load or show its error.
                if seq != self.playback.load_seq {
                    return;
                }
                self.playback.restore_controls = None;
                self.settle_load(true);
                if let Some(snap) = &mut self.playback.snapshot {
                    snap.context_uri = self.playback.context_uri.clone();
                }
                self.playback.timed_out_desired = None;
                self.playback.seek_preview = None;
                self.playback.clear_pending();
                self.playback.stopped = false;
                self.status = Some(message);
                self.playback.mark_paused();
            }
            PlayerEvt::BuildFailed(message) => {
                // The local player thread has exited; clear its handle so the
                // next play attempt rebuilds it. Don't disturb remote playback.
                self.player_tx = None;
                self.playback.restore_controls = None;
                self.playback.player_built = false;
                self.playback.local_inactive = false;
                self.playback.local_loaded = false;
                if self.is_local_target() {
                    self.playback.clear_pending();
                    self.playback.timed_out_desired = None;
                    self.playback.seek_preview = None;
                    self.playback.stopped = false;
                    self.settle_load(true);
                    self.status = Some(message);
                    self.playback.mark_paused();
                }
            }
            PlayerEvt::QueueChanged(uris) => {
                self.queue_uris = uris;
                // Labels must match jump targets: invalidate any in-flight or
                // displayed queue metadata and re-resolve if the popover is open.
                self.queue_seq += 1;
                self.queue_tracks.clear();
                if self.popover == Some(crate::state::Pop::Queue) {
                    self.refresh_queue();
                } else {
                    self.queue_loading = false;
                }
            }
            PlayerEvt::SessionActive => {
                self.playback.local_inactive = false;
                if self
                    .status
                    .as_deref()
                    .is_some_and(|st| st.starts_with("Playback moved"))
                {
                    self.status = None;
                }
            }
            PlayerEvt::SessionInactive => {
                // Another device took over: the local spirc's pending load or
                // optimistic play/pause will not land, and a stale is_playing
                // snapshot would make the Play button a no-op instead of
                // retaking playback. Settle everything back to inactive/paused.
                self.playback.local_inactive = true;
                self.playback.clear_pending();
                self.playback.seek_preview = None;
                self.playback.restore_controls = None;
                self.settle_load(true);
                self.clear_timed_out();
                self.playback.stopped = false;
                self.playback.mark_paused();
                self.status = Some(
                    "Playback moved to another device \u{2014} press play or skip to take back over on this computer."
                        .to_string(),
                );
            }
            PlayerEvt::Ready => {
                self.playback.player_built = true;
                self.playback.local_loaded = false;
                // Give a still-pending play command its full deadline from now
                // (the build/oauth wait was outside the command timeout).
                if self.playback.play_pending.is_some() {
                    self.playback.play_pending_since = Some(Instant::now());
                }
                self.playback.timed_out_desired = None;
                if self.status.as_deref() == Some(crate::playback::PENDING_TIMEOUT_MSG) {
                    self.status = None;
                }
            }
        }
        self.persist_local_session(force_session_save);
        #[cfg(target_os = "linux")]
        self.publish_mpris();
    }

    fn set_position_anchor(&mut self, position_ms: u32) {
        self.playback.anchor_ms = position_ms as u64;
        self.playback.anchor_at = Some(Instant::now());
        self.playback.display_ms = position_ms as u64;
    }

    fn fetch_track_metadata(&mut self, track_id: String) {
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        let _ = rune::task::spawn("ferrite-track-meta", move || {
            let fetched = api.track(&track_id).or_else(|_| {
                std::thread::sleep(Duration::from_millis(600));
                api.track(&track_id)
            });
            if let Ok(track) = fetched {
                handle.update(move |s, _| {
                    let still_current = s
                        .playback
                        .track()
                        .map(|t| t.id == track.id)
                        .unwrap_or(false);
                    if still_current && let Some(snap) = &mut s.playback.snapshot {
                        let duration_ms = track.duration_ms;
                        let art_url = track.art(300);
                        let like_uri = track.uri.clone();
                        snap.track = Some(track);
                        snap.duration_ms = duration_ms;
                        if let Some(url) = art_url
                            && let Some(handle) = s.handle()
                        {
                            s.art.request(&url, 48.0, &handle);
                        }
                        s.request_like_states(vec![like_uri]);
                        #[cfg(target_os = "linux")]
                        s.publish_mpris();
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{forces_session_save, is_local_only_event};
    use crate::player::PlayerEvt;

    fn track_started() -> PlayerEvt {
        PlayerEvt::TrackStarted("spotify:track:a".to_string(), 1)
    }

    #[test]
    fn local_only_events_are_blocked_while_remote_but_build_and_ready_pass() {
        let local_only = [
            track_started(),
            PlayerEvt::Paused(0, None, 1),
            PlayerEvt::Stopped(None, 1),
            PlayerEvt::Position(100),
            PlayerEvt::Seeked(100),
            PlayerEvt::Volume(1000),
            PlayerEvt::QueueChanged(vec!["spotify:track:a".to_string()]),
            PlayerEvt::Failed("failed".to_string(), 1),
            PlayerEvt::SessionActive,
            PlayerEvt::SessionInactive,
        ];
        for evt in &local_only {
            assert!(is_local_only_event(evt), "expected local-only event");
        }
        for evt in [
            PlayerEvt::BuildFailed("build failed".to_string()),
            PlayerEvt::Ready,
        ] {
            assert!(!is_local_only_event(&evt));
        }
    }

    #[test]
    fn only_outcome_events_force_a_session_save() {
        for evt in [
            track_started(),
            PlayerEvt::Paused(0, None, 1),
            PlayerEvt::Stopped(None, 1),
            PlayerEvt::Seeked(100),
            PlayerEvt::Failed("failed".to_string(), 1),
        ] {
            assert!(forces_session_save(&evt));
        }
        for evt in [
            PlayerEvt::Position(100),
            PlayerEvt::Volume(1000),
            PlayerEvt::QueueChanged(Vec::new()),
            PlayerEvt::BuildFailed("build failed".to_string()),
            PlayerEvt::Ready,
            PlayerEvt::SessionActive,
            PlayerEvt::SessionInactive,
        ] {
            assert!(!forces_session_save(&evt));
        }
    }
}
