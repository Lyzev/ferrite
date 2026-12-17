use crate::model::*;
use crate::state::{Detail, ListKind, Page, State};
use std::ops::Range;
use std::time::{Duration, Instant};

/// Rows must stay on screen this long before their detail is prefetched:
/// fast scrolling sweeps issue no requests.
const PREFETCH_DWELL: Duration = Duration::from_millis(350);
/// Concurrent detail prefetches (each is 1-2 GETs).
const PREFETCH_MAX: usize = 2;

fn prefetch_tag(kind: u8) -> &'static str {
    match kind {
        0 => "playlist",
        1 => "album",
        _ => "artist",
    }
}

fn detail_cache_name(kind: &str, id: &str) -> String {
    // IDs come from server data; hash them so filenames are always safe on
    // every filesystem and can't traverse directories.
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(id.as_bytes());
    let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    format!("detail-{kind}-{hex}")
}

fn load_detail_cache(kind: &str, id: &str) -> Option<crate::state::DetailCacheEntry> {
    crate::store::load_json_cache(&detail_cache_name(kind, id))
}

fn detail_cache_exists(kind: &str, id: &str) -> bool {
    crate::store::cache_dir()
        .join(format!("{}.json", detail_cache_name(kind, id)))
        .exists()
}

/// Next raw offset after a pagination page, or `None` when the server returned
/// an empty page (no progress -> stop auto-pagination instead of looping).
fn next_detail_offset(current: u32, raw_count: u32) -> Option<u32> {
    (raw_count > 0).then(|| current.saturating_add(raw_count))
}

/// Slice of filtered-index rows intersecting a virtualized visible range.
/// Out-of-bounds or reversed ranges clamp to an empty slice.
fn visible_filtered_indices(indices: &[u32], range: Range<usize>) -> &[u32] {
    let end = range.end.min(indices.len());
    let start = range.start.min(end);
    &indices[start..end]
}

/// Candidate ids for detail prefetch, skipping already-attempted/in-flight rows.
fn eligible_prefetch_ids(
    ids: impl IntoIterator<Item = String>,
    done: &std::collections::HashSet<String>,
    in_flight: &std::collections::HashSet<String>,
) -> Vec<String> {
    ids.into_iter()
        .filter(|id| !done.contains(id) && !in_flight.contains(id))
        .collect()
}

/// Append freshly fetched artist albums, dropping ids already loaded.
fn append_unique_albums(cur: &mut Vec<AlbumSummary>, mut fresh: Vec<AlbumSummary>) {
    let seen: std::collections::HashSet<&str> = cur.iter().map(|x| x.id.as_str()).collect();
    fresh.retain(|x| !seen.contains(x.id.as_str()));
    cur.extend(fresh);
}

/// Serialize a borrowed wrapper (no Detail clone on the landing path).
fn save_detail_cache(kind: &str, id: &str, detail: &Detail, next_offset: u32) {
    #[derive(serde::Serialize)]
    struct Entry<'a> {
        saved_at: u64,
        detail: &'a Detail,
        next_offset: u32,
    }
    crate::store::save_json_cache_async(
        &detail_cache_name(kind, id),
        &Entry {
            saved_at: crate::store::now_unix(),
            detail,
            next_offset,
        },
    );
}

impl State {
    fn detail_identity(detail: &Detail) -> (u8, String) {
        match detail {
            Detail::Playlist { id, .. } => (0, id.clone()),
            Detail::Album { album, .. } => (1, album.id.clone()),
            Detail::Artist { artist, .. } => (2, artist.id.clone()),
        }
    }

    fn note_detail_origin(&mut self, kind: u8, id: &str) {
        if self.page == Page::Detail {
            match &self.detail {
                // Refreshing the very page being viewed (add/remove track):
                // pushing a duplicate would make the first Back press a no-op.
                Some(cur) if Self::detail_identity(cur) == (kind, id.to_string()) => {}
                Some(cur) => {
                    let cur = cur.clone();
                    let offset = self.detail_next_offset;
                    self.nav_history.push((Page::Detail, Some(cur), offset));
                }
                // Previous detail still loading: its fetch is superseded by this
                // open, so there is nothing restorable -- push nothing (Back
                // falls through to the origin page instead of a dead placeholder).
                None => {}
            }
        } else {
            self.origin_page = Some(self.page);
        }
    }

    fn begin_detail(&mut self, is_artist: bool) {
        self.reset_prefetch_view();
        self.detail_next_offset = 0;
        self.detail_gen += 1;
        self.popover = None;
        self.context_menu = None;
        self.account_confirm_sign_out = false;
        self.confirm_sign_out = false;
        self.status = None;
        self.detail_error = None;
        self.detail_is_artist = is_artist;
        self.detail_more_loading = false;
        self.detail_filter_input = rune::TextEdit::new("");
        self.detail_filter_snap.borrow_mut().take();
        self.selected_id = None;
        self.hovered_id = None;
        self.focused_row = None;
    }

    pub fn retry_detail_more(&mut self) {
        let Some(detail) = &self.detail else {
            return;
        };
        let total = match detail {
            Detail::Playlist { total, .. }
            | Detail::Album { total, .. }
            | Detail::Artist { total, .. } => *total,
        };
        if self.detail_more_loading || self.detail_loading {
            return;
        }
        self.detail_error = None;
        self.version += 1;
        if self.detail_next_offset < total {
            self.load_more_detail();
        }
    }

    pub fn retry_detail(&mut self) {
        if self.detail.is_some() && self.detail_error.is_some() {
            self.retry_detail_more();
            return;
        }
        // Identity from the VISIBLE detail when present (pending may be cleared
        // or stale after back/restore); fall back to the pending load identity.
        let loaded_zero = matches!(&self.detail, Some(Detail::Playlist { tracks, .. }) | Some(Detail::Album { tracks, .. }) if tracks.is_empty())
            || matches!(&self.detail, Some(Detail::Artist { albums, .. }) if albums.is_empty());
        if self.detail.is_some() && loaded_zero && self.detail_next_offset > 0 {
            // First page landed all-filtered: advance the offset, don't reload page 1.
            self.detail_error = None;
            self.load_more_detail();
            return;
        }
        let (kind, id) = match &self.detail {
            Some(d) => Self::detail_identity(d),
            None => match &self.detail_pending {
                Some(p) => p.clone(),
                None => return,
            },
        };
        match kind {
            0 => self.open_playlist(id),
            1 => self.open_album(id),
            _ => self.open_artist(id),
        }
    }

    /// Detail search filter edits: filter loaded tracks immediately, and pull
    /// the remaining pages so a query covers the whole playlist/album.
    pub fn on_detail_filter_change(&mut self) {
        self.version += 1;
        if self.detail_filter_input.text.trim().is_empty() {
            return;
        }
        let needs_more = matches!(
            &self.detail,
            Some(Detail::Playlist { tracks, total, .. })
                | Some(Detail::Album { tracks, total, .. })
                if self.detail_next_offset < *total && (tracks.len() as u32) < *total
        );
        if needs_more
            && self.detail_error.is_none()
            && !self.detail_more_loading
            && !self.detail_loading
        {
            self.load_more_detail();
        }
    }

    pub fn back(&mut self) {
        self.detail_gen += 1;
        // Any Back cancels what the detail page was fetching; otherwise a
        // late response could overwrite the page restored from history.
        self.detail_seq += 1;
        // Restoring a still-loading detail (pushed by the EQ entry): cancel
        // the old in-flight fetch and resume/restart cleanly.
        if let Some((Page::Detail, None, offset)) = self.nav_history.last().cloned() {
            self.nav_history.pop();
            self.context_menu = None;
            self.popover = None;
            self.account_confirm_sign_out = false;
            self.status = None;
            self.confirm_sign_out = false;
            self.selected_id = None;
            self.hovered_id = None;
            self.focused_row = None;
            self.page = Page::Detail;
            let pending = self.detail_pending.clone();
            self.detail_loading = false;
            self.detail_more_loading = false;
            if self.detail.is_some() {
                // Fetch landed while on EQ: keep the live detail + its offset.
                self.detail_pending = None;
                return;
            }
            if self.detail_error.is_some() {
                // Fetch failed while on EQ: keep error + pending identity for Retry.
                self.detail_pending = pending;
                return;
            }
            self.detail = None;
            self.detail_next_offset = offset;
            self.detail_pending = None;
            // Start a fresh request with a new sequence so any queued old
            // response is dropped while the restored page still loads.
            if let Some((kind, id)) = pending {
                match kind {
                    0 => self.open_playlist(id),
                    1 => self.open_album(id),
                    _ => self.open_artist(id),
                }
            }
            return;
        }
        self.detail_error = None;
        self.detail_loading = false;
        self.detail_more_loading = false;
        self.detail_pending = None;
        self.context_menu = None;
        self.popover = None;
        self.account_confirm_sign_out = false;
        self.status = None;
        self.confirm_sign_out = false;
        self.selected_id = None;
        self.hovered_id = None;
        self.focused_row = None;
        if let Some((page, detail, offset)) = self.nav_history.pop() {
            self.page = page;
            self.detail = detail;
            self.detail_next_offset = offset;
            return;
        }
        let target = match self.origin_page {
            Some(Page::Detail) | None => match &self.detail {
                Some(Detail::Playlist { .. }) => Page::Playlists,
                Some(Detail::Album { .. }) => Page::Albums,
                Some(Detail::Artist { .. }) => Page::Artists,
                None => Page::Liked,
            },
            Some(page) => page,
        };
        self.open_page(target);
    }

    /// Cancel queued/pending prefetches for the list being left (in-flight
    /// requests may still finish and warm the disk cache).
    pub(crate) fn reset_prefetch_view(&self) {
        let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
        pre.queue.clear();
        pre.pending = None;
    }

    /// Record the visible window and arm the coalesced dwell timer; the
    /// window is enqueued only if it stays put. Queued rows from a previous
    /// window are dropped -- the queue never becomes a scroll-away backlog.
    fn note_prefetch_window(&self, kind: u8, start: usize, end: usize) {
        let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
        pre.queue.clear();
        pre.pending = Some((kind, start, end, Instant::now() + PREFETCH_DWELL));
        if pre.timer_scheduled {
            return;
        }
        pre.timer_scheduled = true;
        let epoch = pre.epoch;
        drop(pre);
        self.arm_prefetch_timer(PREFETCH_DWELL, epoch);
    }

    /// One coalesced timer task per pending window (never one per scroll
    /// report): lands via `update_if`, re-arms itself if a newer window
    /// arrived while it slept.
    fn arm_prefetch_timer(&self, delay: Duration, epoch: u64) {
        let Some(handle) = self.handle() else {
            let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
            pre.timer_scheduled = false;
            pre.pending = None;
            return;
        };
        let spawned = rune::task::spawn_after("ferrite-prefetch-timer", delay, move || {
            handle.update_if(move |s, _| s.prefetch_timer_land(epoch));
        });
        if spawned.is_err() {
            let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
            if pre.epoch == epoch {
                pre.timer_scheduled = false;
                pre.pending = None;
            }
        }
    }

    fn prefetch_timer_land(&mut self, epoch: u64) -> bool {
        let due = {
            let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
            if pre.epoch != epoch {
                return false;
            }
            match pre.pending {
                Some((kind, start, end, at)) => {
                    let now = Instant::now();
                    if now < at {
                        drop(pre);
                        self.arm_prefetch_timer(at - now, epoch);
                        return false;
                    }
                    pre.pending = None;
                    pre.timer_scheduled = false;
                    Some((kind, start, end))
                }
                None => {
                    pre.timer_scheduled = false;
                    return false;
                }
            }
        };
        if let Some((kind, start, end)) = due {
            self.enqueue_prefetch_window(kind, start, end);
        }
        false
    }

    fn mark_detail_done(&self, kind: u8, id: &str) {
        self.prefetch.lock().unwrap_or_else(|e| e.into_inner()).done[kind as usize]
            .insert(id.to_string());
    }

    /// Enqueue the still-visible, never-seen cold rows (first page only),
    /// then drain through the concurrency cap.
    fn enqueue_prefetch_window(&mut self, kind: u8, start: usize, end: usize) {
        let ids: Vec<String> = match (self.page, kind) {
            (Page::Playlists, 0) => {
                let order = self.ordered_playlist_indices();
                let lo = start.min(order.len());
                let hi = end.min(order.len());
                order[lo..hi]
                    .iter()
                    .map(|&i| self.playlists[i].id.clone())
                    .collect()
            }
            (Page::Albums, 1) => {
                let lo = start.min(self.albums.len());
                let hi = end.min(self.albums.len());
                self.albums[lo..hi].iter().map(|a| a.id.clone()).collect()
            }
            (Page::Artists, 2) => {
                let lo = start.min(self.artists.len());
                let hi = end.min(self.artists.len());
                self.artists[lo..hi].iter().map(|a| a.id.clone()).collect()
            }
            _ => return,
        };
        let tag = prefetch_tag(kind);
        let to_queue = {
            let pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
            let k = kind as usize;
            eligible_prefetch_ids(ids, &pre.done[k], &pre.in_flight[k])
        };
        // Filesystem stats outside the lock, only for never-seen visible rows.
        let mut warm = Vec::new();
        let mut cold = Vec::new();
        for id in to_queue {
            if detail_cache_exists(tag, &id) {
                warm.push(id);
            } else {
                cold.push(id);
            }
        }
        {
            let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
            let k = kind as usize;
            for id in warm {
                pre.done[k].insert(id);
            }
            for id in cold {
                if !pre.done[k].contains(&id) && !pre.in_flight[k].contains(&id) {
                    pre.queue.push_back((kind, id));
                }
            }
        }
        self.drain_prefetch_queue();
    }

    /// Landing for a prefetch task: drop stale-session results, mark attempted
    /// (success or failure) so re-reports never refetch in a loop, persist the
    /// first page, then free the slot for the next queued row.
    fn prefetch_landing(
        &mut self,
        epoch: u64,
        kind: u8,
        id: &str,
        result: Option<(Detail, u32)>,
    ) -> bool {
        {
            let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
            if pre.epoch != epoch {
                return false;
            }
            let k = (kind as usize).min(2);
            pre.in_flight[k].remove(id);
            pre.done[k].insert(id.to_string());
        }
        if let Some((detail, next_offset)) = result {
            save_detail_cache(prefetch_tag(kind), id, &detail, next_offset);
        }
        self.drain_prefetch_queue();
        false
    }

    /// Spawn queued prefetches up to the concurrency cap. Called after
    /// enqueue and from each landing (no view change -> returns false).
    fn drain_prefetch_queue(&self) {
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        loop {
            let next = {
                let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
                if pre.in_flight.iter().map(|s| s.len()).sum::<usize>() >= PREFETCH_MAX {
                    break;
                }
                let mut picked = None;
                while let Some((kind, id)) = pre.queue.pop_front() {
                    let k = (kind as usize).min(2);
                    if pre.done[k].contains(&id) || pre.in_flight[k].contains(&id) {
                        continue;
                    }
                    pre.in_flight[k].insert(id.clone());
                    picked = Some((kind, id, pre.epoch));
                    break;
                }
                picked
            };
            let Some((kind, id, epoch)) = next else {
                break;
            };
            let key = (kind, id.clone());
            let api = api.clone();
            let handle = handle.clone();
            let spawned = rune::task::spawn("ferrite-prefetch", move || {
                let result: Option<(Detail, u32)> = match kind {
                    0 => api.playlist(&id, 0).ok().map(|page| {
                        let next = page.raw_count;
                        (
                            Detail::Playlist {
                                id: id.clone(),
                                name: page.name,
                                description: page.description,
                                owner: page.owner,
                                images: page.images,
                                total: page.total,
                                tracks: page.tracks,
                            },
                            next,
                        )
                    }),
                    1 => api.album(&id, 0).ok().map(|page| {
                        let next = page.raw_count;
                        let total = page.album.total_tracks;
                        (
                            Detail::Album {
                                album: page.album,
                                total,
                                tracks: page.tracks,
                            },
                            next,
                        )
                    }),
                    _ => api
                        .artist(&id)
                        .and_then(|artist| {
                            api.artist_albums(&id, 0).map(|page| {
                                let next = page.raw_count;
                                (
                                    Detail::Artist {
                                        artist,
                                        albums: page.items,
                                        total: page.total,
                                    },
                                    next,
                                )
                            })
                        })
                        .ok(),
                };
                handle.update_if(move |s, _| s.prefetch_landing(epoch, kind, &id, result));
            });
            if spawned.is_err() {
                // Out of threads: mark this row attempted, drop the batch and
                // stop (never leak an in-flight slot / spin on spawn errors).
                let mut pre = self.prefetch.lock().unwrap_or_else(|e| e.into_inner());
                let k = (key.0 as usize).min(2);
                pre.in_flight[k].remove(&key.1);
                pre.done[k].insert(key.1);
                pre.queue.clear();
                break;
            }
        }
    }

    pub fn open_playlist(&mut self, id: String) {
        self.note_detail_origin(0, &id);
        self.begin_detail(false);
        self.detail_pending = Some((0, id.clone()));
        self.page = Page::Detail;
        // Cache-first: render the disk-cached detail instantly, then
        // revalidate over the network below (landing replaces it). On a
        // refresh failure the cached copy stays on screen.
        if let Some(entry) = load_detail_cache("playlist", &id) {
            let cached = entry.detail;
            let uris: Vec<String> = match &cached {
                Detail::Playlist { tracks, .. } => tracks.iter().map(|t| t.uri.clone()).collect(),
                _ => Vec::new(),
            };
            let header_url = match &cached {
                Detail::Playlist { images, .. } => {
                    pick_image(images, crate::detail::DETAIL_ART_MIN_WIDTH)
                }
                _ => None,
            };
            self.detail_gen += 1;
            self.detail_next_offset = entry.next_offset;
            self.mark_detail_done(0, &id);
            self.detail = Some(cached);
            self.detail_loading = false;
            self.version += 1;
            if let (Some(url), Some(handle)) = (header_url, self.handle()) {
                self.art.request(&url, 168.0, &handle);
            }
            self.request_like_states(uris);
        } else {
            self.detail = None;
            self.detail_loading = true;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.detail_seq += 1;
        let seq = self.detail_seq;
        let _ = rune::task::spawn("ferrite-playlist", move || {
            let result = api.playlist(&id, 0);
            handle.update_if(move |s, _| {
                if s.detail_seq != seq {
                    return false;
                }
                s.detail_loading = false;
                match result {
                    Ok(page) => {
                        s.detail_pending = None;
                        s.detail_next_offset = page.raw_count;
                        let uris: Vec<String> = page.tracks.iter().map(|t| t.uri.clone()).collect();
                        let header_url =
                            pick_image(&page.images, crate::detail::DETAIL_ART_MIN_WIDTH);
                        let detail = Detail::Playlist {
                            id: id.clone(),
                            name: page.name,
                            description: page.description,
                            owner: page.owner,
                            images: page.images,
                            total: page.total,
                            tracks: page.tracks,
                        };
                        s.detail_gen += 1;
                        save_detail_cache("playlist", &id, &detail, s.detail_next_offset);
                        s.mark_detail_done(0, &id);
                        s.detail = Some(detail);
                        s.version += 1;
                        if let (Some(url), Some(handle)) = (header_url, s.handle()) {
                            s.art.request(&url, 168.0, &handle);
                        }
                        s.request_like_states(uris);
                    }
                    Err(e) => {
                        if s.detail.is_none() {
                            s.detail_error = Some(e);
                        } else {
                            s.status = Some(format!("Couldn't refresh: {e}"));
                        }
                    }
                }
                true
            });
        });
    }

    pub fn open_album(&mut self, id: String) {
        self.note_detail_origin(1, &id);
        self.begin_detail(false);
        self.detail_pending = Some((1, id.clone()));
        self.page = Page::Detail;
        // Cache-first (see open_playlist): instant render, async revalidate.
        if let Some(entry) = load_detail_cache("album", &id) {
            let cached = entry.detail;
            let uris: Vec<String> = match &cached {
                Detail::Album { tracks, .. } => tracks.iter().map(|t| t.uri.clone()).collect(),
                _ => Vec::new(),
            };
            let header_url = match &cached {
                Detail::Album { album, .. } => {
                    pick_image(&album.images, crate::detail::DETAIL_ART_MIN_WIDTH)
                }
                _ => None,
            };
            self.detail_gen += 1;
            self.detail_next_offset = entry.next_offset;
            self.mark_detail_done(1, &id);
            self.detail = Some(cached);
            self.detail_loading = false;
            self.version += 1;
            if let (Some(url), Some(handle)) = (header_url, self.handle()) {
                self.art.request(&url, 168.0, &handle);
            }
            self.request_like_states(uris);
        } else {
            self.detail = None;
            self.detail_loading = true;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.detail_seq += 1;
        let seq = self.detail_seq;
        let _ = rune::task::spawn("ferrite-album", move || {
            let result = api.album(&id, 0);
            handle.update_if(move |s, _| {
                if s.detail_seq != seq {
                    return false;
                }
                s.detail_loading = false;
                match result {
                    Ok(page) => {
                        s.detail_pending = None;
                        s.detail_next_offset = page.raw_count;
                        let total = page.album.total_tracks;
                        let header_url =
                            pick_image(&page.album.images, crate::detail::DETAIL_ART_MIN_WIDTH);
                        let detail = Detail::Album {
                            album: page.album,
                            total,
                            tracks: page.tracks,
                        };
                        s.detail_gen += 1;
                        save_detail_cache("album", &id, &detail, s.detail_next_offset);
                        s.mark_detail_done(1, &id);
                        s.detail = Some(detail);
                        s.version += 1;
                        if let (Some(url), Some(handle)) = (header_url, s.handle()) {
                            s.art.request(&url, 168.0, &handle);
                        }
                        let uris: Vec<String> = match &s.detail {
                            Some(Detail::Album { tracks, .. }) => {
                                tracks.iter().map(|t| t.uri.clone()).collect()
                            }
                            _ => Vec::new(),
                        };
                        s.request_like_states(uris);
                    }
                    Err(e) => {
                        if s.detail.is_none() {
                            s.detail_error = Some(e);
                        } else {
                            s.status = Some(format!("Couldn't refresh: {e}"));
                        }
                    }
                }
                true
            });
        });
    }

    pub fn open_artist(&mut self, id: String) {
        self.note_detail_origin(2, &id);
        self.begin_detail(true);
        self.detail_pending = Some((2, id.clone()));
        self.page = Page::Detail;
        // Cache-first (see open_playlist): instant render, async revalidate.
        if let Some(entry) = load_detail_cache("artist", &id) {
            let header_url = match &entry.detail {
                Detail::Artist { artist, .. } => {
                    pick_image(&artist.images, crate::detail::DETAIL_ART_MIN_WIDTH)
                }
                _ => None,
            };
            self.detail_gen += 1;
            self.detail_next_offset = entry.next_offset;
            self.mark_detail_done(2, &id);
            self.detail = Some(entry.detail);
            self.detail_loading = false;
            self.version += 1;
            if let (Some(url), Some(handle)) = (header_url, self.handle()) {
                self.art.request(&url, 168.0, &handle);
            }
        } else {
            self.detail = None;
            self.detail_loading = true;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        self.detail_seq += 1;
        let seq = self.detail_seq;
        let _ = rune::task::spawn("ferrite-artist", move || {
            let result = api.artist(&id).and_then(|artist| {
                api.artist_albums(&id, 0).map(|page| {
                    let raw = page.raw_count;
                    (artist, page.items, page.total, raw)
                })
            });
            handle.update_if(move |s, _| {
                if s.detail_seq != seq {
                    return false;
                }
                s.detail_loading = false;
                match result {
                    Ok((artist, albums, total, raw)) => {
                        s.detail_pending = None;
                        s.detail_next_offset = raw;
                        let header_url =
                            pick_image(&artist.images, crate::detail::DETAIL_ART_MIN_WIDTH);
                        let detail = Detail::Artist {
                            artist,
                            albums,
                            total,
                        };
                        s.detail_gen += 1;
                        save_detail_cache("artist", &id, &detail, s.detail_next_offset);
                        s.mark_detail_done(2, &id);
                        s.detail = Some(detail);
                        s.version += 1;
                        if let (Some(url), Some(handle)) = (header_url, s.handle()) {
                            s.art.request(&url, 168.0, &handle);
                        }
                    }
                    Err(e) => {
                        if s.detail.is_none() {
                            s.detail_error = Some(e);
                        } else {
                            s.status = Some(format!("Couldn't refresh: {e}"));
                        }
                    }
                }
                true
            });
        });
    }

    fn load_more_detail(&mut self) {
        if self.detail_more_loading || self.detail_loading || self.detail_error.is_some() {
            return;
        }
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        let (id, offset) = match &self.detail {
            Some(Detail::Playlist { id, .. }) => (id.clone(), self.detail_next_offset),
            Some(Detail::Album { album, .. }) => (album.id.clone(), self.detail_next_offset),
            Some(Detail::Artist { artist, .. }) => (artist.id.clone(), self.detail_next_offset),
            None => return,
        };
        let kind = match &self.detail {
            Some(Detail::Playlist { .. }) => 0,
            Some(Detail::Album { .. }) => 1,
            _ => 2,
        };
        let total = match &self.detail {
            Some(Detail::Playlist { total, .. })
            | Some(Detail::Album { total, .. })
            | Some(Detail::Artist { total, .. }) => *total,
            None => return,
        };
        if self.detail_next_offset >= total {
            return;
        }
        self.detail_more_loading = true;
        self.detail_seq += 1;
        let seq = self.detail_seq;
        let _ = rune::task::spawn("ferrite-detail-more", move || {
            let result = match kind {
                0 => api
                    .playlist(&id, offset)
                    .map(|p| (p.tracks, Vec::new(), p.total, p.raw_count)),
                1 => api
                    .album(&id, offset)
                    .map(|p| (p.tracks, Vec::new(), p.album.total_tracks, p.raw_count)),
                _ => api.artist_albums(&id, offset).map(|p| {
                    let raw = p.raw_count;
                    (Vec::new(), p.items, p.total, raw)
                }),
            };
            handle.update_if(move |s, _| {
                // Stale landing: touch nothing -- navigation/begin_detail owns
                // the flag now, and clearing here would clobber a successor's.
                if s.detail_seq != seq {
                    return false;
                }
                s.detail_more_loading = false;
                match result {
                    Ok((tracks, albums, total, raw)) => {
                        let next_offset = next_detail_offset(s.detail_next_offset, raw);
                        let stopped_empty = next_offset.is_none();
                        if let Some(next) = next_offset {
                            s.detail_next_offset = next;
                        }
                        let fresh_tracks = tracks;
                        let fresh_albums = albums;
                        // Belt-and-braces dedupe (raw offsets should prevent
                        // overlap, but a shifted server page must not duplicate).
                        match &mut s.detail {
                            Some(Detail::Playlist {
                                tracks: cur,
                                total: t,
                                ..
                            })
                            | Some(Detail::Album {
                                tracks: cur,
                                total: t,
                                ..
                            }) => {
                                // No URI dedupe: playlists may legitimately repeat a track.
                                cur.extend(fresh_tracks);
                                *t = total;
                            }
                            Some(Detail::Artist {
                                albums: cur,
                                total: t,
                                ..
                            }) => {
                                append_unique_albums(cur, fresh_albums);
                                *t = total;
                            }
                            None => {}
                        }
                        if stopped_empty {
                            // No raw progress: stop auto-pagination and surface
                            // an explicit Retry instead of looping forever.
                            s.detail_error = Some(
                                "Spotify returned an empty page for the rest of this list."
                                    .to_string(),
                            );
                        } else {
                            s.detail_error = None;
                        }
                        let uris: Vec<String> = match &s.detail {
                            Some(Detail::Playlist { tracks, .. })
                            | Some(Detail::Album { tracks, .. }) => {
                                tracks.iter().map(|t| t.uri.clone()).collect()
                            }
                            _ => Vec::new(),
                        };
                        s.version += 1;
                        s.request_like_states(uris);
                        if !stopped_empty
                            && !s.detail_filter_input.text.trim().is_empty()
                            && s.detail_error.is_none()
                        {
                            s.load_more_detail();
                        }
                    }
                    Err(e) => {
                        s.detail_error = Some(e.clone());
                        s.status = Some(e);
                        s.version += 1;
                    }
                }
                true
            });
        });
    }

    /// Called from `on_visible_rows`: warm art for the visible window and fetch the
    /// next page when the scroll position approaches the loaded end. Bookkeeping only.
    pub fn on_visible_list(&mut self, kind: ListKind, range: Range<usize>) -> bool {
        let Some(handle) = self.handle() else {
            return false;
        };
        // While filtering Liked Songs the visible indices address the filtered
        // vector, not `self.liked`: warm art for the filtered range, but skip
        // pagination bookkeeping (load-all, driven by the filter edit, fetches).
        if kind == ListKind::Liked && !self.liked_filter_input.text.trim().is_empty() {
            let query = self.liked_filter_input.text.trim().to_lowercase();
            let indices = self.liked_filtered_indices(&query);
            for &idx in visible_filtered_indices(&indices, range) {
                if let Some(url) = self.liked[idx as usize].art(64) {
                    self.art.request(&url, 40.0, &handle);
                }
            }
            return false;
        }
        if kind == ListKind::DetailTracks && !self.detail_filter_input.text.trim().is_empty() {
            let query = self.detail_filter_input.text.trim().to_lowercase();
            let indices = match &self.detail {
                Some(Detail::Playlist { tracks, .. }) | Some(Detail::Album { tracks, .. }) => {
                    self.detail_filtered_indices(tracks, &query)
                }
                _ => return false,
            };
            let urls: Vec<String> = match &self.detail {
                Some(Detail::Playlist { tracks, .. }) | Some(Detail::Album { tracks, .. }) => {
                    visible_filtered_indices(&indices, range)
                        .iter()
                        .filter_map(|&i| tracks[i as usize].art(64))
                        .collect()
                }
                _ => Vec::new(),
            };
            for url in urls {
                self.art.request(&url, 40.0, &handle);
            }
            return false;
        }
        // Warm detail caches for rows that dwell in the viewport: clicking
        // one then renders from disk instead of waiting on the network.
        // Debounced in poll (PREFETCH_DWELL) so scroll sweeps stay request-free.
        match kind {
            ListKind::Playlists => self.note_prefetch_window(0, range.start, range.end),
            ListKind::Albums => self.note_prefetch_window(1, range.start, range.end),
            ListKind::Artists => self.note_prefetch_window(2, range.start, range.end),
            _ => {}
        }
        let art_requests: Vec<(String, f32)> = match kind {
            ListKind::Liked => self.liked[range.clone()]
                .iter()
                .filter_map(|t| t.art(64).map(|u| (u, 40.0)))
                .collect(),
            ListKind::DetailTracks => match &self.detail {
                Some(Detail::Playlist { tracks, .. }) | Some(Detail::Album { tracks, .. }) => {
                    tracks[range.clone()]
                        .iter()
                        .filter_map(|t| t.art(64).map(|u| (u, 40.0)))
                        .collect()
                }
                _ => Vec::new(),
            },
            ListKind::Playlists => {
                let order = self.ordered_playlist_indices();
                let lo = range.start.min(order.len());
                let hi = range.end.min(order.len());
                order[lo..hi]
                    .iter()
                    .filter_map(|&i| pick_image(&self.playlists[i].images, 96).map(|u| (u, 44.0)))
                    .collect()
            }
            ListKind::Albums => self.albums[range.clone()]
                .iter()
                .filter_map(|a| pick_image(&a.images, 96).map(|u| (u, 48.0)))
                .collect(),
            ListKind::Artists => self.artists[range.clone()]
                .iter()
                .filter_map(|a| pick_image(&a.images, 96).map(|u| (u, 48.0)))
                .collect(),
            ListKind::ArtistAlbums => match &self.detail {
                Some(Detail::Artist { albums, .. }) => albums[range.clone()]
                    .iter()
                    .filter_map(|a| pick_image(&a.images, 96).map(|u| (u, 48.0)))
                    .collect(),
                _ => Vec::new(),
            },
        };
        for (url, size) in art_requests {
            self.art.request(&url, size, &handle);
        }
        let near_end =
            |loaded: usize, total: u32| range.end + 15 >= loaded && (loaded as u32) < total;
        match kind {
            ListKind::Liked
                if !self.liked_loading
                    && self.liked_server_offset < self.liked_raw_total
                    && near_end(self.liked.len(), self.liked_total) =>
            {
                self.fetch_liked(self.liked_server_offset)
            }
            ListKind::Playlists if near_end(self.playlists.len(), self.playlists_total) => {
                self.fetch_playlists(self.playlists.len() as u32)
            }
            ListKind::Albums if near_end(self.albums.len(), self.albums_total) => {
                self.fetch_albums(self.albums.len() as u32)
            }
            ListKind::Artists if near_end(self.artists.len(), self.artists_total) => {
                self.fetch_artists(self.artists.len() as u32)
            }
            ListKind::DetailTracks | ListKind::ArtistAlbums => {
                // Proximity is by FILTERED rows (range indexes them); the raw
                // offset guard inside load_more_detail stops past-the-end fetches.
                let (loaded, total) = match &self.detail {
                    Some(Detail::Playlist { tracks, total, .. })
                    | Some(Detail::Album { tracks, total, .. }) => (tracks.len(), *total),
                    Some(Detail::Artist { albums, total, .. }) => (albums.len(), *total),
                    None => (0, 0),
                };
                if near_end(loaded, total) {
                    self.load_more_detail();
                }
            }
            _ => {}
        }
        false
    }

    // -- likes -------------------------------------------------------------------
}

#[cfg(test)]
mod tests {
    use super::{
        append_unique_albums, detail_cache_name, eligible_prefetch_ids, next_detail_offset,
        prefetch_tag, visible_filtered_indices,
    };
    use crate::model::AlbumSummary;
    use std::collections::HashSet;

    fn album(id: &str) -> AlbumSummary {
        serde_json::from_value(serde_json::json!({ "id": id, "name": id })).unwrap()
    }

    #[test]
    fn empty_raw_pages_stop_pagination_progress() {
        assert_eq!(next_detail_offset(0, 50), Some(50));
        assert_eq!(next_detail_offset(50, 25), Some(75));
        assert_eq!(next_detail_offset(75, 0), None);
        assert_eq!(next_detail_offset(0, 0), None);
        assert_eq!(
            next_detail_offset(u32::MAX - 2, 5),
            Some(u32::MAX),
            "offset addition saturates instead of wrapping"
        );
        assert_eq!(next_detail_offset(u32::MAX, 1), Some(u32::MAX));
    }

    #[test]
    fn detail_cache_names_are_deterministic_safe_and_kind_scoped() {
        let name = detail_cache_name("playlist", "../a/b:c");
        assert!(name.starts_with("detail-playlist-"));
        assert_eq!(name.len(), "detail-playlist-".len() + 24);
        assert!(
            name.rsplit('-')
                .next()
                .unwrap()
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(name, detail_cache_name("playlist", "../a/b:c"));
        assert_ne!(name, detail_cache_name("playlist", "../a/b:d"));
        assert_ne!(name, detail_cache_name("album", "../a/b:c"));
        assert!(!name.contains('/') && !name.contains('\\') && !name.contains(".."));
    }

    #[test]
    fn prefetch_tags_cover_all_known_kinds() {
        assert_eq!(prefetch_tag(0), "playlist");
        assert_eq!(prefetch_tag(1), "album");
        assert_eq!(prefetch_tag(2), "artist");
        assert_eq!(prefetch_tag(9), "artist");
    }

    #[test]
    fn visible_filtered_indices_clamp_and_handle_reversed_ranges() {
        let indices = [2u32, 5, 7, 9];
        assert_eq!(visible_filtered_indices(&indices, 0..4), &indices);
        assert_eq!(visible_filtered_indices(&indices, 1..3), &[5, 7]);
        assert_eq!(visible_filtered_indices(&indices, 2..99), &[7, 9]);
        assert_eq!(visible_filtered_indices(&indices, 99..100), &[] as &[u32]);
        let (reversed_start, reversed_end) = (3usize, 1usize);
        assert_eq!(
            visible_filtered_indices(&indices, reversed_start..reversed_end),
            &[] as &[u32]
        );
        assert_eq!(visible_filtered_indices(&[], 0..5), &[] as &[u32]);
    }

    #[test]
    fn prefetch_candidates_skip_done_and_in_flight_in_order() {
        let done: HashSet<String> = ["done".to_string()].into_iter().collect();
        let in_flight: HashSet<String> = ["busy".to_string()].into_iter().collect();
        let ids = ["a", "done", "busy", "b", "a"]
            .into_iter()
            .map(String::from);
        assert_eq!(
            eligible_prefetch_ids(ids, &done, &in_flight),
            vec!["a".to_string(), "b".to_string(), "a".to_string()]
        );
        assert!(eligible_prefetch_ids(Vec::new(), &done, &in_flight).is_empty());
    }

    #[test]
    fn append_unique_albums_dedupes_against_existing_and_preserves_order() {
        let mut cur = vec![album("a"), album("b")];
        append_unique_albums(
            &mut cur,
            vec![album("b"), album("c"), album("a"), album("d"), album("c")],
        );
        let ids: Vec<&str> = cur.iter().map(|a| a.id.as_str()).collect();
        // The fresh page itself is assumed server-deduped; existing ids are filtered.
        assert_eq!(ids, ["a", "b", "c", "d", "c"]);
    }
}
