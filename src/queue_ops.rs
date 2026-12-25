//! Queue + playlist membership operations: queue jumps, lazy queue metadata,
//! add/remove playlist tracks, device refresh.

use crate::model::{PlaylistSummary, TrackRow};
use crate::player::PlayerCmd;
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

/// Remove every occurrence of `uri` from a loaded playlist detail, preserving
/// original indices so a rollback restores the exact order.
fn remove_playlist_rows(tracks: &mut Vec<TrackRow>, uri: &str) -> Vec<(usize, TrackRow)> {
    let mut removed = Vec::new();
    for i in (0..tracks.len()).rev() {
        if tracks[i].uri == uri {
            removed.push((i, tracks.remove(i)));
        }
    }
    removed.reverse();
    removed
}

fn restore_playlist_rows(tracks: &mut Vec<TrackRow>, removed: Vec<(usize, TrackRow)>) {
    for (pos, row) in removed {
        let at = pos.min(tracks.len());
        tracks.insert(at, row);
    }
}

fn adjust_playlist_summary(
    playlists: &mut [PlaylistSummary],
    playlist_id: &str,
    add: bool,
    count: u32,
) {
    let Some(playlist) = playlists.iter_mut().find(|p| p.id == playlist_id) else {
        return;
    };
    for total in [&mut playlist.items.total, &mut playlist.tracks.total] {
        if *total > 0 {
            *total = if add {
                total.saturating_add(count)
            } else {
                total.saturating_sub(count)
            };
        }
    }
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
            let Some(seq) = self.begin_local_load(None) else {
                return;
            };
            self.playback.session_origin = Some(crate::playback::SessionOrigin {
                ui_context: None,
                tracks: Some(uris.clone()),
            });
            self.local_cmd(PlayerCmd::Load {
                context: None,
                tracks: Some(uris),
                offset_uri: None,
                seq,
            });
        } else {
            let uris = local_queue_jump_uris(&self.queue_tracks, &[], index);
            if uris.is_empty() {
                return;
            }
            self.begin_remote_load(None);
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
        let cfg = self.player_cfg();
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
        // Opening/refreshing the picker must also resync which device is
        // actually active, not just the static device list.
        self.refresh_player();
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
        let row = self.track_row_for_uri(&uri);
        let mut added_to_detail = false;
        let mut count_changed = false;
        let mut detail_changed = false;
        if let Some(crate::state::Detail::Playlist {
            id, tracks, total, ..
        }) = &mut self.detail
            && id == &playlist_id
        {
            count_changed = true;
            detail_changed = true;
            let fully_loaded = tracks.len() as u32 >= *total;
            *total = total.saturating_add(1);
            if fully_loaded && let Some(row) = row {
                tracks.push(row);
                added_to_detail = true;
            }
        }
        adjust_playlist_summary(&mut self.playlists, &playlist_id, true, 1);
        if detail_changed {
            if added_to_detail {
                self.detail_gen += 1;
            }
            self.version += 1;
            self.persist_current_detail_cache();
        }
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
                    }
                    Err(e) => {
                        if added_to_detail {
                            if let Some(crate::state::Detail::Playlist {
                                id, tracks, total, ..
                            }) = &mut s.detail
                                && id == &playlist_id
                            {
                                if let Some(pos) = tracks.iter().rposition(|t| t.uri == uri) {
                                    tracks.remove(pos);
                                }
                                *total = total.saturating_sub(1);
                                s.detail_gen += 1;
                                s.persist_current_detail_cache();
                            }
                        } else if count_changed
                            && let Some(crate::state::Detail::Playlist { id, total, .. }) =
                                &mut s.detail
                            && id == &playlist_id
                        {
                            *total = total.saturating_sub(1);
                            s.persist_current_detail_cache();
                        }
                        adjust_playlist_summary(&mut s.playlists, &playlist_id, false, 1);
                        s.version += 1;
                        s.status = Some(e);
                    }
                }
            });
        });
    }

    pub fn remove_from_playlist(&mut self, playlist_id: String, uri: String) {
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        let mut removed = Vec::new();
        let mut offset_shift = 0u32;
        let mut count_changed = false;
        let viewing = matches!(
            &self.detail,
            Some(crate::state::Detail::Playlist { id, .. }) if id == &playlist_id
        );
        if viewing && let Some(crate::state::Detail::Playlist { tracks, .. }) = &mut self.detail {
            removed = remove_playlist_rows(tracks, &uri);
        }
        if !removed.is_empty()
            && let Some(crate::state::Detail::Playlist { total, .. }) = &mut self.detail
        {
            count_changed = true;
            *total = total.saturating_sub(removed.len() as u32);
            offset_shift = removed
                .iter()
                .filter(|(pos, _)| (*pos as u32) < self.detail_next_offset)
                .count() as u32;
            self.detail_next_offset = self.detail_next_offset.saturating_sub(offset_shift);
            self.detail_gen += 1;
            self.focused_row = None;
            self.persist_current_detail_cache();
            self.version += 1;
        }
        if count_changed {
            adjust_playlist_summary(
                &mut self.playlists,
                &playlist_id,
                false,
                removed.len() as u32,
            );
        }
        let removed_count = removed.len() as u32;
        let session = self.session;
        let _ = rune::task::spawn("ferrite-remove-from-playlist", move || {
            let result = api.remove_from_playlist(&playlist_id, std::slice::from_ref(&uri));
            handle.update(move |s, _| {
                if s.session != session {
                    return;
                }
                match result {
                    Ok(()) => {}
                    Err(e) => {
                        if count_changed {
                            if let Some(crate::state::Detail::Playlist {
                                id, tracks, total, ..
                            }) = &mut s.detail
                                && id == &playlist_id
                            {
                                *total = total.saturating_add(removed_count);
                                restore_playlist_rows(tracks, removed);
                                s.detail_next_offset =
                                    s.detail_next_offset.saturating_add(offset_shift);
                                s.detail_gen += 1;
                                s.persist_current_detail_cache();
                            }
                            adjust_playlist_summary(
                                &mut s.playlists,
                                &playlist_id,
                                true,
                                removed_count,
                            );
                            s.version += 1;
                        }
                        s.status = Some(e);
                    }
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
                        api.track(id)
                            .unwrap_or_else(|_| TrackRow::unavailable(id.to_string(), u.clone(), 0))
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
    use super::{
        adjust_playlist_summary, local_queue_jump_uris, remove_playlist_rows, restore_playlist_rows,
    };
    use crate::model::{PlaylistSummary, RawUser, TrackCount, TrackRow};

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
    fn playlist_row_removal_restores_original_order_and_summary_counts() {
        let mut tracks = vec![
            row("spotify:track:a"),
            row("spotify:track:b"),
            row("spotify:track:a"),
        ];
        let removed = remove_playlist_rows(&mut tracks, "spotify:track:a");
        assert_eq!(removed.len(), 2);
        assert_eq!(removed[0].0, 0);
        assert_eq!(removed[1].0, 2);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].uri, "spotify:track:b");
        restore_playlist_rows(&mut tracks, removed);
        assert_eq!(
            tracks.iter().map(|t| t.uri.as_str()).collect::<Vec<_>>(),
            vec!["spotify:track:a", "spotify:track:b", "spotify:track:a"]
        );

        let mut playlists = vec![PlaylistSummary {
            id: "p1".to_string(),
            name: "Mix".to_string(),
            owner: RawUser::default(),
            images: Vec::new(),
            tracks: TrackCount { total: 3 },
            items: TrackCount { total: 3 },
        }];
        adjust_playlist_summary(&mut playlists, "p1", false, 2);
        assert_eq!(playlists[0].track_total(), 1);
        adjust_playlist_summary(&mut playlists, "p1", true, 2);
        assert_eq!(playlists[0].track_total(), 3);
        adjust_playlist_summary(&mut playlists, "missing", false, 2);
        assert_eq!(playlists[0].track_total(), 3);
        adjust_playlist_summary(&mut playlists, "p1", false, 99);
        assert_eq!(playlists[0].track_total(), 0);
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
