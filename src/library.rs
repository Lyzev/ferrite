use crate::model::{AlbumSummary, ArtistSummary, PlaylistSummary, TrackRow};
use crate::state::State;
use crate::store;

const CACHE_TTL_SECS: u64 = 3600;

/// Load a disk-cached list into `slot` if present; returns true when fresh enough
/// that no network fetch is needed this launch.
fn load_cache<T: serde::de::DeserializeOwned>(
    name: &str,
    slot: &mut Vec<T>,
    total: &mut u32,
) -> bool {
    let Some(cached) = store::load_json_cache::<store::CachedList<T>>(name) else {
        return false;
    };
    let fresh = store::now_unix().saturating_sub(cached.saved_at) < CACHE_TTL_SECS;
    *total = cached.total;
    *slot = cached.items;
    fresh
}

/// One Liked cache save handed to the FIFO writer thread.
pub struct LikedSaveMsg {
    pub total: u32,
    pub offset: u32,
    pub unlisted: Vec<String>,
    pub snapshot: std::sync::Arc<[TrackRow]>,
    pub clear_gen: u64,
}

/// Single FIFO writer: serialize+write off the UI thread, in enqueue order
/// (concurrent writers could regress server_offset/unlisted or race the
/// shared tmp file). The snapshot rides along by Arc refcount; the writer
/// serializes the borrowed slice.
fn spawn_liked_writer() -> std::sync::mpsc::Sender<LikedSaveMsg> {
    let (tx, rx) = std::sync::mpsc::channel::<LikedSaveMsg>();
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            crate::store::save_cached_slice_if_current(
                "liked",
                msg.total,
                &msg.snapshot,
                msg.offset,
                &msg.unlisted,
                msg.clear_gen,
            );
        }
    });
    tx
}

/// Display total from raw server total: minus in-flight unlikes, or the exact
/// loaded length (+ acked-but-unlisted likes) once fully fetched.
fn recompute_liked_total_value(
    loaded_len: usize,
    unlisted_likes: usize,
    server_offset: u32,
    raw_total: u32,
    removals: usize,
) -> u32 {
    if server_offset >= raw_total {
        loaded_len as u32 + unlisted_likes as u32
    } else {
        raw_total.saturating_sub(removals as u32)
    }
}

fn recompute_liked_total(s: &mut State) {
    s.liked_total = recompute_liked_total_value(
        s.liked.len(),
        s.liked_unlisted_likes.len(),
        s.liked_server_offset,
        s.liked_raw_total,
        s.liked_removals.len(),
    );
}

/// Determine the state a like toggle starts from, or `None` when the current
/// state is unknown or a toggle for the row is already in flight.
fn toggle_start_state(current: Option<bool>, pending: bool) -> Option<bool> {
    if pending {
        return None;
    }
    current
}

/// Offset shift after removing the liked row at `pos`: rows before the server
/// offset move up by one, so the next fetch offset must follow.
fn offset_after_removal_at(offset: u32, pos: usize) -> (u32, bool) {
    if pos < offset as usize {
        (offset.saturating_sub(1), true)
    } else {
        (offset, false)
    }
}

/// Re-insert a rolled-back unliked row at its original position unless a newer
/// copy is already present. Returns whether the row was inserted.
fn restore_liked_row(liked: &mut Vec<TrackRow>, pos: usize, row: TrackRow) -> bool {
    if liked.iter().any(|t| t.uri == row.uri) {
        return false;
    }
    let at = pos.min(liked.len());
    liked.insert(at, row);
    true
}

/// Insert a newly liked row at the top of Liked Songs (Spotify lists newest first).
/// Returns false when the URI is already present (no duplicate row or count bump).
fn insert_liked_row(liked: &mut Vec<TrackRow>, row: TrackRow) -> bool {
    if liked.iter().any(|t| t.uri == row.uri) {
        return false;
    }
    liked.insert(0, row);
    true
}

/// Remove a locally inserted liked row after a failed save.
fn remove_liked_row(liked: &mut Vec<TrackRow>, uri: &str) -> bool {
    if let Some(pos) = liked.iter().position(|t| t.uri == uri) {
        liked.remove(pos);
        true
    } else {
        false
    }
}

/// Undo the offset shift from an optimistic unlike if nothing else moved it.
fn restore_offset_on_rollback(offset: u32, offset_before: u32, shifted: bool) -> u32 {
    if shifted && offset_before > 0 && offset == offset_before - 1 {
        offset.saturating_add(1)
    } else {
        offset
    }
}

/// Raw server total adjustment after a successful like/unlike request.
fn raw_total_after_toggle_success(
    raw_total: u32,
    was_liked: bool,
    counted_new_unlisted: bool,
) -> u32 {
    if was_liked {
        raw_total.saturating_sub(1)
    } else if counted_new_unlisted {
        raw_total.saturating_add(1)
    } else {
        raw_total
    }
}

/// Resume offset for a fetch that was deferred by an in-flight toggle: offset 0
/// restarts from the top, other offsets use the reconciled current position.
fn resolve_pending_offset(recorded: u32, server_offset: u32) -> u32 {
    if recorded == 0 { 0 } else { server_offset }
}

impl State {
    /// Warm small art for pinned playlist shortcuts shown in the sidebar.
    pub(crate) fn warm_pinned_playlist_art(&mut self) {
        let Some(handle) = self.handle() else {
            return;
        };
        for id in &self.settings.pinned_playlists {
            if let Some(p) = self.playlists.iter().find(|p| &p.id == id)
                && let Some(url) = crate::model::pick_image(&p.images, 96)
            {
                self.art.request(&url, 24.0, &handle);
            }
        }
    }

    pub(crate) fn ensure_liked(&mut self) {
        if self.liked_cache_done || self.liked_cache_loading || self.liked_loading {
            return;
        }
        if !self.liked.is_empty() {
            // Already populated in memory (fixture seeding, or an optimistic
            // like that cancelled the cold cache parse). Keep the rows visible
            // and hydrate the rest from the server in the background.
            if self.api().is_none() {
                self.liked_cache_done = true;
                return;
            }
            self.fetch_liked(0);
            return;
        }
        let Some(handle) = self.handle() else {
            return;
        };
        // Parse the disk cache off the UI thread (~1ms at 1097 rows, more on
        // a cold page cache); the landing applies the restore/fetch semantics
        // under the liked_seq guard, like every other landing.
        self.liked_cache_loading = true;
        self.liked_loading = true;
        self.liked_cache_seq += 1;
        let seq = self.liked_cache_seq;
        let _ = rune::task::spawn("ferrite-liked-cache", move || {
            let loaded = store::load_json_cache::<store::CachedList<TrackRow>>("liked");
            handle.update_if(move |s, _| {
                if s.liked_cache_seq != seq {
                    s.liked_cache_loading = false;
                    return false;
                }
                s.liked_cache_loading = false;
                s.liked_loading = false;
                match loaded {
                    Some(cached) => {
                        let fresh =
                            store::now_unix().saturating_sub(cached.saved_at) < CACHE_TTL_SECS;
                        s.liked_total = cached.total;
                        s.liked_server_offset =
                            if cached.server_offset == 0 && !cached.items.is_empty() {
                                // Pre-offset caches: items were fetched contiguously from 0.
                                cached.items.len() as u32
                            } else {
                                cached.server_offset
                            };
                        s.liked_raw_total = s.liked_total;
                        s.liked_gen += 1;
                        s.liked_unlisted_likes = cached.unlisted.into_iter().collect();
                        for uri in &s.liked_unlisted_likes {
                            s.like_state.entry(uri.clone()).or_insert(true);
                        }
                        s.liked = cached.items;
                        s.liked_cache_done = true;
                        if !s.liked.is_empty() {
                            for t in &s.liked {
                                s.like_state.insert(t.uri.clone(), true);
                            }
                        }
                        if fresh && (!s.liked.is_empty() || s.liked_total == 0) {
                            s.version += 1;
                            return true;
                        }
                        if !s.liked.is_empty() {
                            s.version += 1;
                        }
                        s.fetch_liked(0);
                    }
                    None => {
                        s.fetch_liked(0);
                    }
                }
                true
            });
        });
    }

    /// Queue a Liked cache save on the FIFO writer thread instead of
    /// serializing + writing on the UI thread inside the update closure.
    fn enqueue_liked_save(&self) {
        // Never overwrite a complete cache with a partial/optimistic-only list:
        // hydration lands first and saves the reconciled snapshot.
        if !self.liked_cache_done {
            return;
        }
        let msg = LikedSaveMsg {
            total: self.liked_total,
            offset: self.liked_server_offset,
            unlisted: self.liked_unlisted_likes.iter().cloned().collect(),
            snapshot: self.liked_snapshot(),
            clear_gen: store::clear_generation(),
        };
        let tx = {
            let mut guard = self.liked_writer.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(spawn_liked_writer());
            }
            guard.as_ref().unwrap().clone()
        };
        let _ = tx.send(msg);
    }

    pub(crate) fn fetch_liked(&mut self, offset: u32) {
        if self.liked_loading {
            return;
        }
        if !self.liked_removals.is_empty() || !self.liked_pending_toggles.is_empty() {
            // A toggle is in flight: fetching now would race its offset/raw
            // bookkeeping. Record the intent; toggle completion drains it.
            self.liked_pending_offset = Some(offset);
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.liked_loading = true;
        self.liked_seq += 1;
        let seq = self.liked_seq;
        let session = self.session;
        let _ = rune::task::spawn("ferrite-liked", move || {
            let result = api.liked(offset);
            handle.update_if(move |s, _| {
                if s.session != session || s.liked_seq != seq {
                    return false;
                }
                s.liked_loading = false;
                match result {
                    Ok((tracks, total)) => {
                        s.liked_cache_done = true;
                        s.liked_gen += 1;
                        s.liked_server_offset = offset + 50;
                        if offset == 0 {
                            s.liked.clear();
                            s.liked_unlisted_likes.clear();
                        }
                        // Tombstones: tracks unliked optimistically while this
                        // fetch was in flight must not be resurrected by it.
                        s.liked_raw_total = total;
                        // Dedupe against borrowed URIs from `liked` itself
                        // (disjoint-field borrows: the set holds &str into the
                        // rows' heap buffers while like_state/unlisted mutate;
                        // accepted rows collect locally, then extend once the
                        // set is dropped -- no snapshot clone per landing).
                        // Within-page duplicates are caught by the accepted
                        // scan (pages are <=50 rows).
                        let seen: std::collections::HashSet<&str> =
                            s.liked.iter().map(|x| x.uri.as_str()).collect();
                        let mut accepted: Vec<TrackRow> = Vec::new();
                        for t in tracks {
                            // Post-completion window: a successful unlike leaves
                            // like_state=false -- a stale fetch landing after the
                            // tombstone cleared must still not resurrect the row.
                            if s.liked_removals.contains(&t.uri)
                                || s.like_state.get(&t.uri) == Some(&false)
                                || seen.contains(t.uri.as_str())
                                || accepted.iter().any(|x| x.uri == t.uri)
                            {
                                continue;
                            }
                            s.like_state.insert(t.uri.clone(), true);
                            s.liked_unlisted_likes.remove(&t.uri);
                            accepted.push(t);
                        }
                        drop(seen);
                        s.liked.extend(accepted);
                        recompute_liked_total(s);
                        s.version += 1;
                        // Load-all intermediate pages skip the save; the final
                        // landing persists everything (crash window <=1 page).
                        if !(s.liked_load_all && s.liked_server_offset < total) {
                            s.enqueue_liked_save();
                        }
                        if s.liked_load_all && s.liked_server_offset < total {
                            let next = s.liked_server_offset;
                            s.fetch_liked(next);
                        } else {
                            s.liked_load_all = false;
                        }
                    }
                    Err(e) => {
                        s.liked_load_all = false;
                        s.status = Some(e);
                    }
                }
                true
            });
        });
    }

    pub(crate) fn ensure_playlists(&mut self) {
        if self.playlists.is_empty() && !self.playlists_loading {
            if load_cache::<PlaylistSummary>(
                "playlists",
                &mut self.playlists,
                &mut self.playlists_total,
            ) {
                self.warm_pinned_playlist_art();
                self.version += 1;
                return;
            }
            if !self.playlists.is_empty() {
                self.warm_pinned_playlist_art();
                self.version += 1;
            }
            self.fetch_playlists(0);
        }
    }

    pub(crate) fn fetch_playlists(&mut self, offset: u32) {
        if self.playlists_loading {
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.playlists_loading = true;
        self.playlists_seq += 1;
        let seq = self.playlists_seq;
        let session = self.session;
        let spawned = rune::task::spawn("ferrite-playlists", move || {
            let result = api.my_playlists(offset);
            handle.update_if(move |s, _| {
                if s.session != session || s.playlists_seq != seq {
                    return false;
                }
                s.playlists_loading = false;
                match result {
                    Ok(page) => {
                        s.playlists_total = page.total;
                        if offset == 0 {
                            s.playlists.clear();
                        }
                        s.playlists.extend(page.items);
                        s.warm_pinned_playlist_art();
                        s.version += 1;
                        store::save_cached_slice("playlists", page.total, &s.playlists, 0, &[]);
                    }
                    Err(e) => s.status = Some(e),
                }
                true
            });
        });
        if spawned.is_err() {
            self.playlists_loading = false;
        }
    }

    pub(crate) fn ensure_albums(&mut self) {
        if self.albums.is_empty() && !self.albums_loading {
            if load_cache::<AlbumSummary>("albums", &mut self.albums, &mut self.albums_total) {
                self.version += 1;
                return;
            }
            if !self.albums.is_empty() {
                self.version += 1;
            }
            self.fetch_albums(0);
        }
    }

    pub(crate) fn fetch_albums(&mut self, offset: u32) {
        if self.albums_loading {
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.albums_loading = true;
        self.albums_seq += 1;
        let seq = self.albums_seq;
        let session = self.session;
        let spawned = rune::task::spawn("ferrite-albums", move || {
            let result = api.my_albums(offset);
            handle.update_if(move |s, _| {
                if s.session != session || s.albums_seq != seq {
                    return false;
                }
                s.albums_loading = false;
                match result {
                    Ok((albums, total)) => {
                        s.albums_total = total;
                        if offset == 0 {
                            s.albums.clear();
                        }
                        s.albums.extend(albums);
                        s.version += 1;
                        store::save_cached_slice("albums", total, &s.albums, 0, &[]);
                    }
                    Err(e) => s.status = Some(e),
                }
                true
            });
        });
        if spawned.is_err() {
            self.albums_loading = false;
        }
    }

    pub(crate) fn ensure_artists(&mut self) {
        if self.artists.is_empty() && !self.artists_loading {
            if load_cache::<ArtistSummary>("artists", &mut self.artists, &mut self.artists_total) {
                self.version += 1;
                return;
            }
            if !self.artists.is_empty() {
                self.version += 1;
            }
            self.fetch_artists(0);
        }
    }

    pub(crate) fn fetch_artists(&mut self, offset: u32) {
        if self.artists_loading {
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.artists_loading = true;
        self.artists_seq += 1;
        let seq = self.artists_seq;
        let session = self.session;
        let spawned = rune::task::spawn("ferrite-artists", move || {
            let result = api.following_artists(offset);
            handle.update_if(move |s, _| {
                if s.session != session || s.artists_seq != seq {
                    return false;
                }
                s.artists_loading = false;
                match result {
                    Ok((artists, total)) => {
                        s.artists_total = total;
                        if offset == 0 {
                            s.artists.clear();
                        }
                        s.artists.extend(artists);
                        s.version += 1;
                        store::save_cached_slice("artists", total, &s.artists, 0, &[]);
                    }
                    Err(e) => s.status = Some(e),
                }
                true
            });
        });
        if spawned.is_err() {
            self.artists_loading = false;
        }
    }

    pub(crate) fn request_like_states(&mut self, uris: Vec<String>) {
        // Skip URIs we already know: the now-playing refresh calls this on every poll,
        // and re-asking about the same track every few seconds burned the endpoint's
        // quota. (Phone-side like changes appear on next app launch.)
        let uris: Vec<String> = uris
            .into_iter()
            .filter(|u| !self.like_state.contains_key(u))
            .collect();
        if uris.is_empty() {
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        // No seq guard: results merge by URI (stable), and overlapping requests for
        // different URI sets (page + now-playing) must not invalidate each other.
        // The endpoint caps at 20 URIs per call (400 above that), so chunk sequentially.
        let gens: Vec<u64> = uris
            .iter()
            .map(|u| self.like_gen.get(u).copied().unwrap_or(0))
            .collect();
        let session = self.session;
        let _ = rune::task::spawn("ferrite-likes", move || {
            for (chunk, chunk_gens) in uris.chunks(20).zip(gens.chunks(20)) {
                if let Ok(flags) = api.library_contains(chunk) {
                    let pairs: Vec<(String, bool, u64)> = chunk
                        .iter()
                        .cloned()
                        .zip(flags)
                        .zip(chunk_gens.iter().copied())
                        .map(|((uri, liked), generation)| (uri, liked, generation))
                        .collect();
                    handle.update(move |s, _| {
                        if s.session != session {
                            return;
                        }
                        for (uri, liked, generation) in pairs {
                            // A toggle during the flight supersedes this snapshot.
                            if s.like_gen.get(&uri).copied().unwrap_or(0) == generation {
                                s.like_state.insert(uri, liked);
                            }
                        }
                        s.version += 1;
                    });
                }
            }
        });
    }

    /// Best available metadata for the track being liked, searched across every
    /// surface that can initiate a like (player bar, detail rows, lists).
    pub(crate) fn track_row_for_uri(&self, uri: &str) -> Option<TrackRow> {
        let pick = |rows: &[TrackRow]| rows.iter().find(|t| t.uri == uri).cloned();
        if let Some(row) = self.playback.track().filter(|t| t.uri == uri) {
            return Some(row.clone());
        }
        if let Some(detail) = &self.detail {
            let rows = match detail {
                crate::state::Detail::Playlist { tracks, .. }
                | crate::state::Detail::Album { tracks, .. } => Some(tracks.as_slice()),
                crate::state::Detail::Artist { top_tracks, .. } => Some(top_tracks.as_slice()),
            };
            if let Some(row) = rows.and_then(pick) {
                return Some(row);
            }
        }
        for rows in [
            self.liked.as_slice(),
            self.home_recent.as_slice(),
            self.home_top_tracks.as_slice(),
            self.queue_tracks.as_slice(),
            self.search_results.tracks.as_slice(),
        ] {
            if let Some(row) = pick(rows) {
                return Some(row);
            }
        }
        if let Some(row) = &self.queue_current
            && row.uri == uri
        {
            return Some(row.clone());
        }
        None
    }

    pub fn toggle_like(&mut self, uri: String) {
        // Unknown state renders as "loading" — toggling it would guess wrong.
        let Some(was) = toggle_start_state(
            self.like_state.get(&uri).copied(),
            self.liked_pending_toggles.contains(&uri),
        ) else {
            return;
        };
        let row_to_like = if !was {
            self.track_row_for_uri(&uri).map(|mut row| {
                // Liked Songs is not a recently-played surface.
                row.played_at_label.clear();
                row
            })
        } else {
            None
        };
        *self.like_gen.entry(uri.clone()).or_insert(0) += 1;
        // Every unlike invalidates in-flight Liked fetches, even when the row
        // isn't locally loaded yet (a pre-removal landing would resurrect it).
        self.liked_seq += 1;
        self.liked_cache_seq += 1;
        self.liked_cache_loading = false;
        self.liked_loading = false;
        // Unliking from Liked Songs removes the row immediately; liking inserts
        // it at the top right away so navigating to Liked Songs shows it without
        // waiting on the network. Both roll back on request failure.
        let mut removed: Option<(usize, TrackRow)> = None;
        let mut shifted = false;
        let mut inserted = false;
        let offset_before = self.liked_server_offset;
        if was && let Some(pos) = self.liked.iter().position(|t| t.uri == uri) {
            let row = self.liked.remove(pos);
            self.liked_total = self.liked_total.saturating_sub(1);
            // The server list shifts up: keep the next-fetch offset aligned or
            // the boundary track gets skipped forever.
            let (new_offset, did_shift) = offset_after_removal_at(self.liked_server_offset, pos);
            self.liked_server_offset = new_offset;
            shifted = did_shift;
            removed = Some((pos, row));
            self.liked_gen += 1;
            if self
                .focused_row
                .as_ref()
                .is_some_and(|f| f.scope == "liked-scroll" && f.uri == uri)
            {
                self.focused_row = None;
            }
            self.enqueue_liked_save();
        }
        if was && removed.is_none() {
            // Unloaded liked track: reflect the removal in the optimistic count.
            self.liked_total = self.liked_total.saturating_sub(1);
        }
        if !was
            && let Some(row) = row_to_like
            && insert_liked_row(&mut self.liked, row)
        {
            inserted = true;
            self.liked_total = self.liked_total.saturating_add(1);
            self.liked_raw_total = self.liked_raw_total.saturating_add(1);
            // Prepending shifts every server row down by one: also advance the
            // consumed offset so the next page starts at the right boundary.
            self.liked_server_offset = self.liked_server_offset.saturating_add(1);
            self.liked_gen += 1;
            self.enqueue_liked_save();
        }
        self.like_state.insert(uri.clone(), !was);
        self.version += 1;
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        if was {
            self.liked_removals.insert(uri.clone());
        }
        self.liked_pending_toggles.insert(uri.clone());
        let session = self.session;
        let _ = rune::task::spawn("ferrite-like", move || {
            let result = if was {
                api.library_remove(std::slice::from_ref(&uri))
            } else {
                api.library_save(std::slice::from_ref(&uri))
            };
            handle.update(move |s, _| {
                if s.session != session {
                    return;
                }
                s.liked_pending_toggles.remove(&uri);
                s.liked_removals.remove(&uri);
                if result.is_ok() {
                    let counted_new_unlisted = if was {
                        s.liked_unlisted_likes.remove(&uri);
                        false
                    } else if !s.liked.iter().any(|t| t.uri == uri)
                        && s.liked_unlisted_likes.insert(uri.clone())
                    {
                        // Absent locally AND newly counted in the set: no
                        // landing/cache state has counted it in raw yet.
                        true
                    } else {
                        false
                    };
                    s.liked_raw_total = raw_total_after_toggle_success(
                        s.liked_raw_total,
                        was,
                        counted_new_unlisted,
                    );
                } else if let Err(e) = &result {
                    s.like_state.insert(uri.clone(), was);
                    if was {
                        if let Some((pos, row)) = removed
                            && restore_liked_row(&mut s.liked, pos, row)
                        {
                            s.liked_server_offset = restore_offset_on_rollback(
                                s.liked_server_offset,
                                offset_before,
                                shifted,
                            );
                        }
                    } else if inserted && remove_liked_row(&mut s.liked, &uri) {
                        // Undo the optimistic prepend and its offset/count bump.
                        s.liked_raw_total = s.liked_raw_total.saturating_sub(1);
                        s.liked_server_offset = s.liked_server_offset.saturating_sub(1);
                    }
                    s.liked_gen += 1;
                    s.version += 1;
                    s.status = Some(e.clone());
                }
                recompute_liked_total(s);
                s.enqueue_liked_save();
                // Resume LAST (after rollback): drain a blocked fetch intent,
                // else continue load-all at the reconciled offset, else hydrate
                // an unloaded cache after an optimistic toggle.
                if let Some(recorded) = s.liked_pending_offset.take() {
                    let off = resolve_pending_offset(recorded, s.liked_server_offset);
                    s.fetch_liked(off);
                } else if s.liked_load_all && !s.liked_loading {
                    let off = s.liked_server_offset;
                    s.fetch_liked(off);
                } else if !s.liked_cache_done && !s.liked_loading {
                    s.fetch_liked(0);
                }
            });
        });
    }

    pub fn is_liked(&self, uri: &str) -> Option<bool> {
        self.like_state.get(uri).copied()
    }

    // -- search --------------------------------------------------------------------
}

impl State {
    pub fn create_playlist(&mut self) {
        if self.creating_playlist {
            return;
        }
        let name = self.new_playlist_name.text.trim().to_string();
        if name.is_empty() {
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.creating_playlist = true;
        self.create_playlist_error = None;
        let session = self.session;
        let _ = rune::task::spawn("ferrite-create-playlist", move || {
            let result = api.create_playlist(&name);
            handle.update(move |s, _| {
                if s.session != session {
                    return;
                }
                s.creating_playlist = false;
                match result {
                    Ok(created) => {
                        let pending_uri = s.pending_add_uri.take();
                        let created_id = created.id.clone();
                        s.close_create_playlist();
                        s.fetch_playlists(0);
                        if let Some(uri) = pending_uri {
                            s.add_to_playlist(created_id.clone(), created.name.clone(), uri);
                        }
                        s.open_playlist(created_id);
                    }
                    // Keep the dialog (and the typed name) open; show the failure inline.
                    Err(e) => s.create_playlist_error = Some(e),
                }
            });
        });
    }
}

impl State {
    pub(crate) fn ensure_home(&mut self) {
        if self.home_loading {
            return;
        }
        // Fetch only sections never tried or last time failed -- a section that
        // legitimately came back empty is not refetched on every visit.
        let fetch_recent = !self.home_recent_tried || self.home_recent_failed;
        let fetch_top = !self.home_top_tried || self.home_top_failed;
        let fetch_artists = !self.home_artists_tried || self.home_artists_failed;
        if !fetch_recent && !fetch_top && !fetch_artists {
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.home_loading = true;
        self.home_error = None;
        self.home_seq += 1;
        let home_seq = self.home_seq;
        let _ = rune::task::spawn("ferrite-home", move || {
            let recent = fetch_recent.then(|| api.recently_played());
            let top_tracks = fetch_top.then(|| api.top_tracks());
            let top_artists = fetch_artists.then(|| api.top_artists());
            handle.update_if(move |s, _| {
                if s.home_seq != home_seq {
                    return false;
                }
                s.home_loading = false;
                let mut uris: Vec<String> = Vec::new();
                let mut first_err: Option<String> = None;
                // Art to warm: collected only from sections fetched THIS load
                // (retained sections were warmed when they landed).
                let mut warm: Vec<(String, f32)> = Vec::new();
                match recent {
                    Some(Ok(v)) => {
                        uris.extend(v.iter().map(|t| t.uri.clone()));
                        s.home_recent = v;
                        s.home_recent_tried = true;
                        s.home_recent_failed = false;
                        for t in &s.home_recent {
                            if let Some(url) = t.art(64) {
                                warm.push((url, 40.0));
                            }
                        }
                    }
                    Some(Err(e)) => {
                        s.home_recent_tried = true;
                        s.home_recent_failed = true;
                        first_err = Some(e);
                    }
                    None => {}
                }
                match top_tracks {
                    Some(Ok(v)) => {
                        uris.extend(v.iter().map(|t| t.uri.clone()));
                        s.home_top_tracks = v;
                        s.home_top_tried = true;
                        s.home_top_failed = false;
                        for t in &s.home_top_tracks {
                            if let Some(url) = t.art(64) {
                                warm.push((url, 40.0));
                            }
                        }
                    }
                    Some(Err(e)) => {
                        s.home_top_tried = true;
                        s.home_top_failed = true;
                        first_err.get_or_insert(e);
                    }
                    None => {}
                }
                match top_artists {
                    Some(Ok(v)) => {
                        s.home_top_artists = v;
                        s.home_artists_tried = true;
                        s.home_artists_failed = false;
                        for a in &s.home_top_artists {
                            if let Some(url) = crate::model::pick_image(&a.images, 96) {
                                warm.push((url, 44.0));
                            }
                        }
                    }
                    Some(Err(e)) => {
                        s.home_artists_tried = true;
                        s.home_artists_failed = true;
                        first_err.get_or_insert(e);
                    }
                    None => {}
                }
                // Warm art for the sections fetched this load at display sizes
                // (Home rows are non-virtual, so placeholders would otherwise
                // linger until a later interaction).
                if let Some(handle) = s.handle() {
                    for (url, size) in warm {
                        s.art.request(&url, size, &handle);
                    }
                }
                // Banner only when Home would otherwise be completely empty.
                if s.home_recent.is_empty()
                    && s.home_top_tracks.is_empty()
                    && s.home_top_artists.is_empty()
                    && let Some(e) = first_err
                {
                    s.home_error = Some(e.clone());
                    s.status = Some(e);
                }
                s.version += 1;
                s.request_like_states(uris);
                true
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        insert_liked_row, offset_after_removal_at, raw_total_after_toggle_success,
        recompute_liked_total_value, remove_liked_row, resolve_pending_offset, restore_liked_row,
        restore_offset_on_rollback, toggle_start_state,
    };
    use crate::model::TrackRow;

    fn row(uri: &str) -> TrackRow {
        TrackRow {
            id: uri.to_string(),
            uri: uri.to_string(),
            title: uri.to_string(),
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
    fn optimistic_liked_insert_prepends_without_duplicating_and_removes_on_rollback() {
        let mut liked = vec![row("spotify:track:a"), row("spotify:track:b")];
        assert!(insert_liked_row(&mut liked, row("spotify:track:new")));
        assert_eq!(
            liked.iter().map(|t| t.uri.as_str()).collect::<Vec<_>>(),
            vec!["spotify:track:new", "spotify:track:a", "spotify:track:b"]
        );
        assert!(!insert_liked_row(&mut liked, row("spotify:track:a")));
        assert_eq!(liked.len(), 3);
        assert!(remove_liked_row(&mut liked, "spotify:track:new"));
        assert!(!remove_liked_row(&mut liked, "spotify:track:missing"));
        assert_eq!(
            liked.iter().map(|t| t.uri.as_str()).collect::<Vec<_>>(),
            vec!["spotify:track:a", "spotify:track:b"]
        );
    }

    #[test]
    fn liked_total_includes_optimistic_prepend_in_partial_and_full_views() {
        // Partial view: raw server total and consumed offset both advance with
        // the prepended row, keeping the display total +1.
        assert_eq!(recompute_liked_total_value(50, 0, 51, 101, 0), 101);
        // Fully loaded view: the inserted row is in loaded_len.
        assert_eq!(recompute_liked_total_value(11, 0, 11, 11, 0), 11);
        // Rollback returns to the original counts.
        assert_eq!(recompute_liked_total_value(50, 0, 50, 100, 0), 100);
    }

    #[test]
    fn liked_total_recomputes_partial_and_fully_fetched_views() {
        // Partial fetch: raw total minus in-flight unlikes.
        assert_eq!(recompute_liked_total_value(50, 0, 50, 120, 0), 120);
        assert_eq!(recompute_liked_total_value(50, 0, 50, 120, 3), 117);
        assert_eq!(recompute_liked_total_value(50, 0, 50, 52, 99), 0);
        // Fully fetched: exact loaded length plus acked-but-unlisted likes.
        assert_eq!(recompute_liked_total_value(118, 2, 120, 120, 5), 120);
        assert_eq!(recompute_liked_total_value(118, 5, 120, 120, 5), 123);
        // Offset overshoot still counts as complete; empty library is zero.
        assert_eq!(recompute_liked_total_value(10, 1, 200, 50, 9), 11);
        assert_eq!(recompute_liked_total_value(0, 0, 0, 0, 0), 0);
    }

    #[test]
    fn toggle_start_requires_known_non_pending_state() {
        assert_eq!(toggle_start_state(Some(true), false), Some(true));
        assert_eq!(toggle_start_state(Some(false), false), Some(false));
        assert_eq!(toggle_start_state(None, false), None);
        assert_eq!(toggle_start_state(Some(true), true), None);
        assert_eq!(toggle_start_state(Some(false), true), None);
        assert_eq!(toggle_start_state(None, true), None);
    }

    #[test]
    fn unlike_offset_shifts_only_for_rows_before_server_offset() {
        assert_eq!(offset_after_removal_at(50, 0), (49, true));
        assert_eq!(offset_after_removal_at(50, 49), (49, true));
        assert_eq!(offset_after_removal_at(50, 50), (50, false));
        assert_eq!(offset_after_removal_at(50, 51), (50, false));
        assert_eq!(offset_after_removal_at(0, 0), (0, false));
        assert_eq!(offset_after_removal_at(1, 0), (0, true));
    }

    #[test]
    fn rollback_restores_row_at_original_position_without_duplicates() {
        let mut liked = vec![row("a"), row("b"), row("c")];
        assert!(restore_liked_row(&mut liked, 1, row("b2")));
        let uris: Vec<&str> = liked.iter().map(|t| t.uri.as_str()).collect();
        assert_eq!(uris, ["a", "b2", "b", "c"]);

        // Duplicate URI is not inserted.
        assert!(!restore_liked_row(&mut liked, 0, row("a")));
        let uris: Vec<&str> = liked.iter().map(|t| t.uri.as_str()).collect();
        assert_eq!(uris, ["a", "b2", "b", "c"]);

        // Position beyond current length clamps to the end.
        let mut short = vec![row("x")];
        assert!(restore_liked_row(&mut short, 99, row("y")));
        let uris: Vec<&str> = short.iter().map(|t| t.uri.as_str()).collect();
        assert_eq!(uris, ["x", "y"]);
        assert!(restore_liked_row(&mut Vec::new(), 5, row("z")));
    }

    #[test]
    fn rollback_offset_restoration_requires_unchanged_shifted_offset() {
        assert_eq!(restore_offset_on_rollback(49, 50, true), 50);
        assert_eq!(restore_offset_on_rollback(48, 50, true), 48);
        assert_eq!(restore_offset_on_rollback(49, 50, false), 49);
        assert_eq!(restore_offset_on_rollback(0, 0, true), 0);
        assert_eq!(
            restore_offset_on_rollback(u32::MAX - 1, u32::MAX, true),
            u32::MAX
        );
    }

    #[test]
    fn liked_request_success_adjusts_raw_total_once() {
        assert_eq!(raw_total_after_toggle_success(10, true, false), 9);
        assert_eq!(raw_total_after_toggle_success(0, true, false), 0);
        assert_eq!(raw_total_after_toggle_success(10, false, true), 11);
        assert_eq!(raw_total_after_toggle_success(10, false, false), 10);
        assert_eq!(
            raw_total_after_toggle_success(u32::MAX, false, true),
            u32::MAX
        );
    }

    #[test]
    fn deferred_fetch_offset_uses_zero_sentinel_or_reconciled_offset() {
        assert_eq!(resolve_pending_offset(0, 50), 0);
        assert_eq!(resolve_pending_offset(50, 49), 49);
        assert_eq!(resolve_pending_offset(50, 0), 0);
    }

    #[test]
    fn unlike_then_rollback_preserves_order_and_offset_invariant() {
        let mut liked = vec![row("a"), row("b"), row("c")];
        let offset_before = 2;
        let (pos, removed_row) = {
            let pos = liked.iter().position(|t| t.uri == "b").unwrap();
            (pos, liked.remove(pos))
        };
        let (offset, shifted) = offset_after_removal_at(offset_before, pos);
        assert_eq!(offset, 1);
        assert!(shifted);

        // Simulate API failure: restore the row and then the offset.
        assert!(restore_liked_row(&mut liked, pos, removed_row));
        let restored = restore_offset_on_rollback(offset, offset_before, shifted);
        assert_eq!(restored, offset_before);
        let uris: Vec<&str> = liked.iter().map(|t| t.uri.as_str()).collect();
        assert_eq!(uris, ["a", "b", "c"]);
    }
}
