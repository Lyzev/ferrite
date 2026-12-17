//! Queue + playlist membership operations: queue jumps, lazy queue metadata,
//! add/remove playlist tracks, device refresh.

use crate::model::TrackRow;
use crate::player::{PlayerCfg, PlayerCmd};
use crate::state::State;
use crate::store;
use std::time::Duration;
use std::time::Instant;

/// Rebuild the local queue from the clicked labelled row onward without
/// truncating the tail past the 30-row display/hydration cap.
fn local_queue_jump_uris(labelled: &[TrackRow], all_uris: &[String], index: usize) -> Vec<String> {
    let mut uris: Vec<String> = labelled
        .iter()
        .skip(index)
        .map(|t| t.uri.clone())
        .filter(|u| !u.is_empty())
        .collect();
    if labelled.len() < all_uris.len() {
        uris.extend(
            all_uris
                .iter()
                .skip(labelled.len())
                .filter(|u| !u.is_empty())
                .cloned(),
        );
    }
    uris
}

impl State {
    /// Jump within the current queue: loads the queue from the clicked row onward on
    /// the current target instead of replacing playback with a one-track list.
    pub fn play_queue_from(&mut self, index: usize) {
        // Validate BEFORE capturing rollback state or mutating identity: an
        // empty selection must be a pure no-op.
        if self.is_local_target() {
            // Jump by the LABELLED rows (queue_tracks), not live queue_uris, so
            // a queue shift while the popover is open can't retarget the click.
            let uris = local_queue_jump_uris(&self.queue_tracks, &self.queue_uris, index);
            if uris.is_empty() {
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
            self.playback.context_uri = None;
            self.start_local_player();
            if !self.local_ready() {
                self.playback.load_seq = prev_load_seq;
                return;
            }
            self.playback.restore_controls = None;
            self.playback.session_origin = Some(crate::playback::SessionOrigin {
                ui_context: None,
                tracks: Some(uris.clone()),
            });
            self.local_cmd(PlayerCmd::Load {
                context: None,
                tracks: Some(uris),
                offset_uri: None,
                seq: self.playback.load_seq,
            });
        } else {
            let uris: Vec<String> = self
                .queue_tracks
                .iter()
                .skip(index)
                .map(|t| t.uri.clone())
                .filter(|u| !u.is_empty())
                .collect();
            if uris.is_empty() {
                return;
            }
            if self.playback.pending_prev_context.is_none() {
                self.playback.pending_prev_context = Some(self.playback.context_uri.clone());
                self.playback.pending_prev_target = Some(self.target.clone());
            }
            self.supersede_pending(true);
            self.playback.pending_wanted_context = Some(None);
            self.playback.load_in_flight = true;
            self.playback.context_uri = None;
            let device = self.remote_device().map(str::to_string);
            let fallback_uris = uris.clone();
            self.remote_cmd_or_local(
                "ferrite-queue-play",
                move |api| api.play_uris(device.as_deref(), &uris),
                move |s| s.play_uris(fallback_uris),
            );
        }
        self.popover = None;
    }

    /// Batch audio-setting changes into one player rebuild (toggling two switches
    /// back-to-back shouldn't restart twice).
    pub fn schedule_player_restart(&mut self) {
        self.schedule_player_restart_after(Duration::from_millis(900));
    }

    pub fn schedule_player_restart_after(&mut self, delay: Duration) {
        // Dirty = persisted audio settings not yet in the running player cfg.
        self.audio_dirty = true;
        if !self.is_local_target() {
            // Defer: applied on transfer back (see transfer/play_here).
            return;
        }
        let at = Instant::now() + delay;
        self.restart_at = Some(self.restart_at.map_or(at, |old| old.max(at)));
    }

    /// Apply loudness-normalisation changes to the live local player without
    /// rebuilding it, so toggling the setting never interrupts playback.
    pub fn apply_normalisation(&mut self) {
        if self.player_tx.is_none() {
            return;
        }
        self.local_cmd(PlayerCmd::SetNormalisation {
            normalisation: self.settings.normalisation,
            normalisation_type: self.settings.normalisation_type.clone(),
            normalisation_pregain_db: self.settings.normalisation_pregain_db,
        });
    }

    pub fn restart_player_with_settings(&mut self) {
        // While playing on a remote device the local thread is paused/idle:
        // rebuilding it now could resurrect local playback. Settings persist
        // immediately and apply on transfer back (transfer schedules a restart).
        if !self.is_local_target() {
            self.audio_dirty = true;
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
        if self.player_tx.is_none() {
            return;
        }
        self.audio_dirty = false;
        self.local_cmd(PlayerCmd::Restart(cfg));
    }

    pub fn refresh_devices(&mut self) {
        self.devices_seq += 1;
        let devices_seq = self.devices_seq;
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.devices_loading = true;
        let _ = rune::task::spawn("ferrite-devices", move || {
            let result = api.devices();
            handle.update_if(move |s, _| {
                if s.devices_seq != devices_seq {
                    return false;
                }
                s.devices_loading = false;
                match result {
                    Ok(mut devices) => {
                        let ours = store::ensure_device_id(&mut s.settings);
                        devices.retain(|d| d.id != ours);
                        s.devices = devices;
                    }
                    Err(e) => s.status = Some(e),
                }
                true
            });
        });
    }

    pub fn add_to_queue(&mut self, uri: String) {
        if self.is_local_target() {
            if self.player_tx.is_none() {
                self.status = Some(
                    "Local player unavailable \u{2014} play something before adding to the queue."
                        .to_string(),
                );
                return;
            }
            self.local_cmd(PlayerCmd::AddToQueue(uri));
            return;
        }
        let device = self.remote_device().map(str::to_string);
        self.remote_cmd("ferrite-queue-add", false, move |api| {
            api.queue_add(device.as_deref(), &uri)
        });
    }

    pub fn add_to_playlist(&mut self, playlist_id: String, playlist_name: String, uri: String) {
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        let session = self.session;
        let _ = rune::task::spawn("ferrite-add-to-playlist", move || {
            let result = api.add_to_playlist(&playlist_id, std::slice::from_ref(&uri));
            handle.update(move |s, _| {
                if s.session != session {
                    return;
                }
                match result {
                Ok(()) => {
                    s.status = Some(format!("Added to {playlist_name}"));
                    s.status_set_at = Some(Instant::now());
                    let viewing = s.page == crate::state::Page::Detail
                        && matches!(
                            &s.detail,
                            Some(crate::state::Detail::Playlist { id, .. }) if *id == playlist_id
                        );
                    if viewing {
                        s.open_playlist(playlist_id.clone());
                    }
                }
                Err(e) => s.status = Some(e),
                }
            });
        });
    }

    pub fn remove_from_playlist(&mut self, playlist_id: String, uri: String) {
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        let session = self.session;
        let _ = rune::task::spawn("ferrite-remove-from-playlist", move || {
            let result = api.remove_from_playlist(&playlist_id, std::slice::from_ref(&uri));
            handle.update(move |s, _| {
                if s.session != session {
                    return;
                }
                match result {
                Ok(()) => {
                    let viewing = s.page == crate::state::Page::Detail
                        && matches!(
                            &s.detail,
                            Some(crate::state::Detail::Playlist { id, .. }) if *id == playlist_id
                        );
                    if viewing {
                        s.open_playlist(playlist_id.clone());
                    }
                }
                Err(e) => s.status = Some(e),
                }
            });
        });
    }

    pub fn refresh_queue(&mut self) {
        // Bump FIRST: every early return below must invalidate prior landings.
        self.queue_seq += 1;
        let queue_seq = self.queue_seq;
        if self.is_local_target() {
            // Local queue URIs arrive via Spirc SetQueue events; resolve metadata
            // lazily here (popover open only), capped to keep API calls bounded.
            let uris: Vec<String> = self.queue_uris.iter().take(30).cloned().collect();
            if uris.is_empty() {
                self.queue_tracks.clear();
                self.queue_loading = false;
                return;
            }
            self.queue_loading = true;
            let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
                self.queue_loading = false;
                return;
            };
            let _ = rune::task::spawn("ferrite-queue-meta", move || {
                // 1:1 with queue_uris: unresolvable URIs become placeholder rows so
                // row indices still match the URIs a queue jump loads.
                let tracks: Vec<TrackRow> = uris
                    .iter()
                    .map(|u| {
                        let id = u.trim_start_matches("spotify:track:");
                        api.track(id).unwrap_or_else(|_| TrackRow {
                            id: id.to_string(),
                            uri: u.clone(),
                            title: "Unavailable track".to_string(),
                            artist: String::new(),
                            album_title: String::new(),
                            album_id: String::new(),
                            artist_id: String::new(),
                            duration_ms: 0,
                            images: Vec::new(),
                            played_at_label: String::new(),
                        })
                    })
                    .collect();
                handle.update_if(move |s, _| {
                    if s.queue_seq != queue_seq {
                        return false;
                    }
                    s.queue_loading = false;
                    s.queue_tracks = tracks;
                    true
                });
            });
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            self.queue_loading = false;
            return;
        };
        self.queue_loading = true;
        let _ = rune::task::spawn("ferrite-queue", move || {
            let result = api.queue();
            handle.update_if(move |s, _| {
                if s.queue_seq != queue_seq {
                    return false;
                }
                s.queue_loading = false;
                match result {
                    Ok((current, tracks)) => {
                        s.queue_current = current;
                        s.queue_tracks = tracks;
                    }
                    Err(e) => {
                        // Don't present last open's queue as current on failure.
                        s.queue_current = None;
                        s.queue_tracks.clear();
                        s.status = Some(e);
                    }
                }
                true
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::local_queue_jump_uris;
    use crate::model::TrackRow;

    fn row(uri: &str) -> TrackRow {
        TrackRow {
            id: uri.trim_start_matches("spotify:track:").to_string(),
            uri: uri.to_string(),
            title: String::new(),
            artist: String::new(),
            album_title: String::new(),
            album_id: String::new(),
            artist_id: String::new(),
            duration_ms: 0,
            images: Vec::new(),
            played_at_label: String::new(),
        }
    }

    #[test]
    fn queue_jump_keeps_uris_past_the_labelled_cap() {
        let all: Vec<String> = (0..45).map(|i| format!("spotify:track:{i}")).collect();
        let labelled: Vec<TrackRow> = all.iter().take(30).map(|u| row(u)).collect();
        let out = local_queue_jump_uris(&labelled, &all, 28);
        assert_eq!(out.len(), 17);
        assert_eq!(out[0], "spotify:track:28");
        assert_eq!(out[1], "spotify:track:29");
        assert_eq!(out[2], "spotify:track:30");
        assert_eq!(out[16], "spotify:track:44");
    }

    #[test]
    fn queue_jump_filters_empty_uris_without_reordering() {
        let all: Vec<String> = [
            "",
            "spotify:track:a",
            "spotify:track:b",
            "spotify:track:c",
            "",
            "spotify:track:d",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let labelled: Vec<TrackRow> = all.iter().take(4).map(|u| row(u)).collect();

        let out = local_queue_jump_uris(&labelled, &all, 1);
        assert_eq!(
            out,
            vec![
                "spotify:track:a".to_string(),
                "spotify:track:b".to_string(),
                "spotify:track:c".to_string(),
                "spotify:track:d".to_string()
            ]
        );

        let from_start = local_queue_jump_uris(&labelled, &all, 0);
        assert_eq!(from_start, out);

        let from_cap = local_queue_jump_uris(&labelled, &all, 4);
        assert_eq!(from_cap, vec!["spotify:track:d".to_string()]);
    }

    #[test]
    fn queue_jump_last_and_out_of_range_indices() {
        let all: Vec<String> = vec![
            "spotify:track:a".to_string(),
            "spotify:track:b".to_string(),
            "spotify:track:c".to_string(),
        ];
        let labelled: Vec<TrackRow> = all.iter().map(|u| row(u)).collect();
        assert_eq!(
            local_queue_jump_uris(&labelled, &all, 2),
            vec!["spotify:track:c".to_string()]
        );
        assert!(local_queue_jump_uris(&labelled, &all, 3).is_empty());
        assert!(local_queue_jump_uris(&[], &[], 0).is_empty());
    }

    #[test]
    fn queue_jump_preserves_duplicate_uris_and_tail_order() {
        let all: Vec<String> = vec![
            "spotify:track:a".to_string(),
            "spotify:track:b".to_string(),
            "spotify:track:a".to_string(),
            "spotify:track:c".to_string(),
        ];
        let labelled: Vec<TrackRow> = all.iter().take(2).map(|u| row(u)).collect();
        let out = local_queue_jump_uris(&labelled, &all, 1);
        assert_eq!(
            out,
            vec![
                "spotify:track:b".to_string(),
                "spotify:track:a".to_string(),
                "spotify:track:c".to_string()
            ]
        );
    }
}
