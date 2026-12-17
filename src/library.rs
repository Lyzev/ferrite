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
    server_offset: &mut u32,
    unlisted: &mut Vec<String>,
) -> bool {
    let Some(cached) = store::load_cached::<T>(name) else {
        return false;
    };
    let fresh = store::now_unix().saturating_sub(cached.saved_at) < CACHE_TTL_SECS;
    *total = cached.total;
    *server_offset = cached.server_offset;
    *unlisted = cached.unlisted;
    *slot = cached.items;
    fresh
}

fn save_cache<T: serde::Serialize>(
    name: &str,
    total: u32,
    items: &[T],
    server_offset: u32,
    unlisted: &[String],
) {
    store::save_cached_slice(name, total, items, server_offset, unlisted);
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
fn recompute_liked_total(s: &mut State) {
    s.liked_total = if s.liked_server_offset >= s.liked_raw_total {
        s.liked.len() as u32 + s.liked_unlisted_likes.len() as u32
    } else {
        s.liked_raw_total
            .saturating_sub(s.liked_removals.len() as u32)
    };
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
            // Already populated in memory (fixture seeding / completed fetch).
            self.liked_cache_done = true;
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
            let loaded = store::load_cached::<TrackRow>("liked");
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
                        if fresh && (!s.liked.is_empty() || s.liked_total == 0) {
                            for t in &s.liked {
                                s.like_state.insert(t.uri.clone(), true);
                            }
                            s.version += 1;
                            return true;
                        }
                        if !s.liked.is_empty() {
                            for t in &s.liked {
                                s.like_state.insert(t.uri.clone(), true);
                            }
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
                        s.liked_gen += 1;
                        s.liked_server_offset = offset + 50;
                        if offset == 0 {
                            s.liked.clear();
                        }
                        // Tombstones: tracks unliked optimistically while this
                        // fetch was in flight must not be resurrected by it.
                        s.liked_raw_total = total;
                        if offset == 0 {
                            s.liked_unlisted_likes.clear();
                        }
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
                            if s.like_state.get(&t.uri) != Some(&false) {
                                s.like_state.insert(t.uri.clone(), true);
                            }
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
                &mut 0,
                &mut Vec::new(),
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
                        save_cache("playlists", page.total, &s.playlists, 0, &[]);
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
            if load_cache::<AlbumSummary>(
                "albums",
                &mut self.albums,
                &mut self.albums_total,
                &mut 0,
                &mut Vec::new(),
            ) {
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
                        save_cache("albums", total, &s.albums, 0, &[]);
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
            if load_cache::<ArtistSummary>(
                "artists",
                &mut self.artists,
                &mut self.artists_total,
                &mut 0,
                &mut Vec::new(),
            ) {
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
                        save_cache("artists", total, &s.artists, 0, &[]);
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
        let gens: Vec<(String, u64)> = uris
            .iter()
            .map(|u| (u.clone(), self.like_gen.get(u).copied().unwrap_or(0)))
            .collect();
        let session = self.session;
        let _ = rune::task::spawn("ferrite-likes", move || {
            for chunk in uris.chunks(20) {
                let chunk: Vec<String> = chunk.to_vec();
                let result = api.library_contains(&chunk);
                if let Ok(flags) = result {
                    let pairs: Vec<(String, bool, u64)> = chunk
                        .into_iter()
                        .zip(flags)
                        .map(|(uri, liked)| {
                            let generation = gens
                                .iter()
                                .find(|(u, _)| *u == uri)
                                .map(|(_, g)| *g)
                                .unwrap_or(0);
                            (uri, liked, generation)
                        })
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

    pub fn toggle_like(&mut self, uri: String) {
        // Unknown state renders as "loading" — toggling it would guess wrong.
        let Some(was) = self.like_state.get(&uri).copied() else {
            return;
        };
        if self.liked_pending_toggles.contains(&uri) {
            return;
        }
        *self.like_gen.entry(uri.clone()).or_insert(0) += 1;
        // Every unlike invalidates in-flight Liked fetches, even when the row
        // isn't locally loaded yet (a pre-removal landing would resurrect it).
        self.liked_seq += 1;
        self.liked_cache_seq += 1;
        self.liked_cache_loading = false;
        self.liked_loading = false;
        // Unliking from Liked Songs must also remove the row (and its cache entry),
        // or it reappears next launch as if still liked.
        let mut removed: Option<(usize, TrackRow)> = None;
        let mut shifted = false;
        let offset_before = self.liked_server_offset;
        if was && let Some(pos) = self.liked.iter().position(|t| t.uri == uri) {
            let row = self.liked.remove(pos);
            self.liked_total = self.liked_total.saturating_sub(1);
            // The server list shifts up: keep the next-fetch offset aligned or
            // the boundary track gets skipped forever.
            if pos < self.liked_server_offset as usize {
                self.liked_server_offset = self.liked_server_offset.saturating_sub(1);
                shifted = true;
            }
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
                    if was {
                        s.liked_raw_total = s.liked_raw_total.saturating_sub(1);
                        s.liked_unlisted_likes.remove(&uri);
                    } else if !s.liked.iter().any(|t| t.uri == uri)
                        && s.liked_unlisted_likes.insert(uri.clone())
                    {
                        // Absent locally AND newly counted in the set: no
                        // landing/cache state has counted it in raw yet.
                        s.liked_raw_total += 1;
                    }
                }
                let mut rolled_back = false;
                if let Err(e) = &result {
                    s.liked_gen += 1;
                    rolled_back = true;
                    s.like_state.insert(uri.clone(), was);
                    if !was && let Some(pos) = s.liked.iter().position(|t| t.uri == uri) {
                        s.liked.remove(pos);
                        if pos < s.liked_server_offset as usize {
                            s.liked_server_offset = s.liked_server_offset.saturating_sub(1);
                        }
                    }
                    if let Some((pos, row)) = removed
                        && !s.liked.iter().any(|t| t.uri == uri)
                    {
                        let at = pos.min(s.liked.len());
                        s.liked.insert(at, row);
                        if shifted && s.liked_server_offset == offset_before - 1 {
                            s.liked_server_offset += 1;
                        }
                    }
                    s.version += 1;
                    s.status = Some(e.clone());
                }
                recompute_liked_total(s);
                if rolled_back || result.is_ok() {
                    s.enqueue_liked_save();
                }
                // Resume LAST (after rollback): drain a blocked fetch intent,
                // else continue load-all at the reconciled offset.
                if let Some(recorded) = s.liked_pending_offset.take() {
                    let off = if recorded == 0 {
                        0
                    } else {
                        s.liked_server_offset
                    };
                    s.fetch_liked(off);
                } else if s.liked_load_all && !s.liked_loading {
                    let off = s.liked_server_offset;
                    s.fetch_liked(off);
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
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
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
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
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
