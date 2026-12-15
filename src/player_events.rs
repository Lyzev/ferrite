//! Local player thread events applied to app state (TrackStarted/Paused/... and
//! the metadata fetch that fills in a fresh snapshot's track).

use crate::model::{Device, PlayerSnapshot, TrackRow};
use crate::player::PlayerEvt;
use crate::playback::Target;
use crate::state::State;
use std::time::{Duration, Instant};

impl State {
    pub fn apply_player_event(&mut self, evt: PlayerEvt) {
        // Local-thread events must never mutate the bar while a remote device
        // is targeted (late local Playing/Paused would overwrite remote state;
        // transfer-away also makes our spirc disconnect, whose Failed would
        // otherwise stick an error status over healthy remote playback).
        if !self.is_local_target()
            && matches!(
                evt,
                PlayerEvt::TrackStarted(..)
                    | PlayerEvt::Paused(..)
                    | PlayerEvt::Stopped(_)
                    | PlayerEvt::Position(_)
                    | PlayerEvt::Seeked(_)
                    | PlayerEvt::Failed(..)
            )
        {
            return;
        }
        match evt {
            PlayerEvt::TrackStarted(uri, seq) => {
                if seq != self.playback.load_seq {
                    // Superseded load's event: while the newest load is still
                    // in flight, don't overwrite the snapshot at all -- its
                    // track/context would poison the newest load's identity.
                    if self.playback.load_in_flight {
                        // fall through to publish only
                    } else {
                    // Superseded load's event: update track identity only --
                    // never settle, stamp, or clear the newest load's state.
                    let id = uri.trim_start_matches("spotify:track:").to_string();
                    let current_id = self.playback.track().map(|t| t.id.clone());
                    if current_id.as_deref() != Some(id.as_str()) {
                        self.playback.snapshot = Some(PlayerSnapshot {
                            track: Some(TrackRow {
                                id: id.clone(),
                                uri: uri.clone(),
                                title: String::new(),
                                artist: String::new(),
                                album_title: String::new(),
                                album_id: String::new(),
                                artist_id: String::new(),
                                duration_ms: 0,
                                images: Vec::new(),
                                played_at_label: String::new(),
                            }),
                            context_uri: self.playback.context_uri.clone(),
                            is_playing: true,
                            progress_ms: 0,
                            duration_ms: 0,
                            shuffle: self.playback.snapshot.as_ref().map(|s| s.shuffle).unwrap_or(false),
                            repeat: self.playback.snapshot.as_ref().map(|s| s.repeat).unwrap_or_default(),
                            device: self.playback.snapshot.as_ref().and_then(|s| s.device.clone()),
                        });
                        self.playback.anchor_ms = 0;
                        self.playback.anchor_at = Some(Instant::now());
                        self.playback.display_ms = 0;
                        self.fetch_track_metadata(id);
                    } else if let Some(snap) = &mut self.playback.snapshot {
                        snap.is_playing = true;
                    }
                    if self.playback.play_pending == Some(true) && self.is_local_target() {
                        self.playback.play_pending = None;
                        self.playback.play_pending_since = None;
                        if self.playback.timed_out_desired == Some(true) {
                            self.playback.timed_out_desired = None;
                            if self.status.as_deref()
                                == Some(crate::playback::PENDING_TIMEOUT_MSG)
                            {
                                self.status = None;
                            }
                        }
                    }
                    }
                } else {
                let wanted_opt = self.playback.pending_wanted_context.clone();
                let wanted_context = wanted_opt.clone().flatten();
                if self.playback.timed_out_desired == Some(true) {
                    self.playback.timed_out_desired = None;
                    if self.status.as_deref() == Some(crate::playback::PENDING_TIMEOUT_MSG) {
                        self.status = None;
                    }
                }
                self.playback.seek_preview = None;
                if self.playback.play_pending != Some(false) {
                    self.playback.play_pending = None;
                    self.playback.play_pending_since = None;
                }
                if wanted_opt.is_some() {
                    self.playback.context_uri = wanted_context.clone();
                }
                self.settle_load(false);
                self.target = Target::Local;
                let id = uri.trim_start_matches("spotify:track:").to_string();
                let current_id = self.playback.track().map(|t| t.id.clone());
                if current_id.as_deref() != Some(id.as_str()) {
                    self.playback.snapshot = Some(PlayerSnapshot {
                        track: Some(TrackRow {
                            id: id.clone(),
                            uri: uri.clone(),
                            title: String::new(),
                            artist: String::new(),
                            album_title: String::new(),
                            album_id: String::new(),
                            artist_id: String::new(),
                            duration_ms: 0,
                            images: Vec::new(),
                            played_at_label: String::new(),
                        }),
                        context_uri: wanted_context.clone().or_else(|| self.playback.context_uri.clone()),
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
                            id: self.our_device_id().unwrap_or_default(),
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
                    if wanted_opt.is_some() {
                        snap.context_uri = wanted_context.clone();
                    }
                }
                }
            }
            PlayerEvt::Paused(position_ms, track_uri) => {
                let load_pending = self.playback.load_in_flight;
                let current_uri = self.playback.track().map(|t| t.uri.clone());
                let is_new_track = track_uri
                    .as_ref()
                    .is_some_and(|u| Some(u) != current_uri.as_ref());
                if load_pending && is_new_track {
                    // Load landed paused on a new track: build its snapshot via
                    // the TrackStarted path (stamps wanted context, settles the
                    // load), then apply the paused position/state below.
                    let uri = track_uri.clone().unwrap();
                    let seq = self.playback.load_seq;
                    self.apply_player_event(PlayerEvt::TrackStarted(uri, seq));
                    if self.playback.timed_out_desired == Some(false) {
                        self.playback.timed_out_desired = None;
                        if self.status.as_deref() == Some(crate::playback::PENDING_TIMEOUT_MSG) {
                            self.status = None;
                        }
                    }
                    if self.playback.play_pending == Some(false) {
                        self.playback.play_pending = None;
                        self.playback.play_pending_since = None;
                    }
                    self.playback.anchor_ms = position_ms as u64;
                    self.playback.anchor_at = Some(Instant::now());
                    self.playback.display_ms = position_ms as u64;
                    if let Some(snap) = &mut self.playback.snapshot {
                        snap.is_playing = false;
                    }
                } else if load_pending {
                    // Old-track pause while a load is in flight: update the
                    // anchor only -- discarding prev/wanted/deadline here would
                    // orphan the load's rollback. A pending PAUSE is however
                    // fulfilled by any Paused event, so clear just the flag.
                    if self.playback.timed_out_desired == Some(false) {
                        self.playback.timed_out_desired = None;
                        if self.status.as_deref() == Some(crate::playback::PENDING_TIMEOUT_MSG) {
                            self.status = None;
                        }
                    }
                    if self.playback.play_pending == Some(false) {
                        self.playback.play_pending = None;
                        self.playback.play_pending_since = None;
                    }
                    self.playback.seek_preview = None;
                    self.playback.anchor_ms = position_ms as u64;
                    self.playback.anchor_at = Some(Instant::now());
                    self.playback.display_ms = position_ms as u64;
                    if let Some(snap) = &mut self.playback.snapshot {
                        snap.is_playing = false;
                    }
                } else {
                    self.settle_load(false);
                    self.playback.seek_preview = None;
                    if self.playback.timed_out_desired == Some(false) {
                        self.playback.timed_out_desired = None;
                        if self.status.as_deref() == Some(crate::playback::PENDING_TIMEOUT_MSG) {
                            self.status = None;
                        }
                    }
                    if self.playback.play_pending == Some(false) {
                        self.playback.play_pending = None;
                        self.playback.play_pending_since = None;
                    }
                    self.playback.anchor_ms = position_ms as u64;
                    self.playback.anchor_at = Some(Instant::now());
                    self.playback.display_ms = position_ms as u64;
                    if let Some(snap) = &mut self.playback.snapshot {
                        snap.is_playing = false;
                    }
                }
            }
            PlayerEvt::Position(position_ms) => {
                if !(self.playback.load_in_flight && self.playback.play_pending == Some(true)) {
                    // Old-track ticks must not move the seekbar mid-load.
                    self.playback.anchor_ms = position_ms as u64;
                    self.playback.anchor_at = Some(Instant::now());
                    self.playback.display_ms = position_ms as u64;
                }
            }
            PlayerEvt::Seeked(position_ms) => {
                if !(self.playback.load_in_flight && self.playback.play_pending == Some(true)) {
                    self.playback.anchor_ms = position_ms as u64;
                    self.playback.anchor_at = Some(Instant::now());
                    self.playback.display_ms = position_ms as u64;
                }
            }
            PlayerEvt::Stopped(_track_uri) => {
                if self.playback.load_in_flight && self.playback.play_pending == Some(true) {
                    // Load still in flight: preserve rollback pair, wanted
                    // stamp, and deadline; only the snapshot pauses.
                    if let Some(snap) = &mut self.playback.snapshot {
                        snap.is_playing = false;
                    }
                } else {
                    self.settle_load(true);
                    self.playback.seek_preview = None;
                    self.playback.timed_out_desired = None;
                    if self.status.as_deref() == Some(crate::playback::PENDING_TIMEOUT_MSG) {
                        self.status = None;
                    }
                    if self.playback.play_pending != Some(true) {
                        self.playback.play_pending = None;
                        self.playback.play_pending_since = None;
                    }
                    if let Some(snap) = &mut self.playback.snapshot {
                        snap.is_playing = false;
                    }
                }
            }
            PlayerEvt::Volume(volume) => {
                self.playback.volume = (volume as f32 / u16::MAX as f32).sqrt();
            }
            PlayerEvt::Failed(message, seq) => {
                if self.playback.load_in_flight && seq != self.playback.load_seq {
                    // Stale failure from a superseded load: publish only, never
                    // settle/roll back the newest load or show its error.
                } else {
                self.settle_load(true);
                if let Some(snap) = &mut self.playback.snapshot {
                    snap.context_uri = self.playback.context_uri.clone();
                }
                self.playback.timed_out_desired = None;
                self.playback.seek_preview = None;
                self.playback.play_pending = None;
                self.playback.play_pending_since = None;
                self.status = Some(message);
                if let Some(snap) = &mut self.playback.snapshot {
                    snap.is_playing = false;
                }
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
            PlayerEvt::Ready => {
                self.playback.timed_out_desired = None;
                if self.status.as_deref() == Some(crate::playback::PENDING_TIMEOUT_MSG) {
                    self.status = None;
                }
            }
        }
        #[cfg(target_os = "linux")]
        self.publish_mpris();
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
                        let was_playing = snap.is_playing;
                        let shuffle = snap.shuffle;
                        let repeat = snap.repeat;
                        *snap = PlayerSnapshot {
                            track: Some(track.clone()),
                            duration_ms: track.duration_ms,
                            is_playing: was_playing,
                            shuffle,
                            repeat,
                            ..snap.clone()
                        };
                        if let Some(url) = track.art(300)
                            && let Some(handle) = s.handle()
                        {
                            s.art.request(&url, 48.0, &handle);
                        }
                        s.request_like_states(vec![track.uri.clone()]);
                    }
                });
            }
        });
    }
}
