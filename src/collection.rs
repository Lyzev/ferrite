use crate::model::*;
use crate::state::{Detail, ListKind, Page, State};
use std::ops::Range;

fn detail_cache_name(kind: &str, id: &str) -> String {
    format!("detail-{kind}-{id}")
}

fn load_detail_cache(kind: &str, id: &str) -> Option<crate::state::DetailCacheEntry> {
    crate::store::load_json_cache(&detail_cache_name(kind, id))
}

fn detail_cache_exists(kind: &str, id: &str) -> bool {
    crate::store::cache_dir()
        .join(format!("{}.json", detail_cache_name(kind, id)))
        .exists()
}

/// Serialize a borrowed wrapper (no Detail clone on the landing path).
fn save_detail_cache(kind: &str, id: &str, detail: &Detail, next_offset: u32) {
    #[derive(serde::Serialize)]
    struct Entry<'a> {
        saved_at: u64,
        detail: &'a Detail,
        next_offset: u32,
    }
    crate::store::save_json_cache(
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
        self.selected_id = None;
        self.hovered_id = None;
        self.focused_row = None;
    }

    pub fn retry_detail(&mut self) {
        // Identity from the VISIBLE detail when present (pending may be cleared
        // or stale after back/restore); fall back to the pending load identity.
        let loaded_zero = matches!(&self.detail, Some(Detail::Playlist { tracks, .. }) | Some(Detail::Album { tracks, .. }) if tracks.is_empty())
            || matches!(&self.detail, Some(Detail::Artist { albums, .. }) if albums.is_empty());
        if self.detail.is_some() && loaded_zero && self.detail_next_offset > 0 {
            // First page landed all-filtered: advance the offset, don't reload page 1.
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

    pub fn back(&mut self) {
        self.detail_gen += 1;
        // Restoring a still-loading detail (pushed by the EQ entry): keep the
        // in-flight fetch alive (no seq bump), resume its loading state.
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
            if self.detail.is_some() {
                // Fetch landed while on EQ: keep the live detail + its offset.
                self.detail_loading = false;
                self.detail_more_loading = false;
                return;
            }
            if self.detail_error.is_some() {
                // Fetch failed while on EQ: keep error + pending identity for Retry.
                self.detail_loading = false;
                self.detail_more_loading = false;
                return;
            }
            self.detail = None;
            self.detail_next_offset = offset;
            self.detail_more_loading = false;
            self.detail_loading = self.detail_pending.is_some();
            return;
        }
        self.detail_error = None;
        self.detail_seq += 1;
        self.detail_loading = false;
        self.detail_more_loading = false;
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
            self.detail_pending = None;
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

    /// Warm the disk detail cache for a likely click (visible list rows):
    /// deduped, at most 2 concurrent, first page only. Landing persists to
    /// disk only -- it never touches the visible detail.
    pub(crate) fn prefetch_detail(&self, kind: u8, id: String) {
        let tag = match kind {
            0 => "playlist",
            1 => "album",
            _ => "artist",
        };
        if self
            .detail_prefetch_done
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(kind, id.clone()))
        {
            return;
        }
        if self
            .detail_prefetching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(kind, id.clone()))
        {
            return;
        }
        {
            let mut queue = self
                .detail_prefetch_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if queue.contains(&(kind, id.clone())) {
                return;
            }
            if detail_cache_exists(tag, &id) {
                drop(queue);
                self.mark_detail_done(kind, &id);
                return;
            }
            queue.push_back((kind, id));
        }
        self.drain_prefetch_queue();
    }

    fn mark_detail_done(&self, kind: u8, id: &str) {
        self.detail_prefetch_done
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((kind, id.to_string()));
    }

    /// Spawn queued prefetches up to the concurrency cap. Called on enqueue
    /// and from each landing (which frees a slot without any view change,
    /// hence `false` — no redraw needed for bookkeeping + disk writes).
    fn drain_prefetch_queue(&self) {
        let (Some(api), Some(handle)) = (self.api(), self.handle()) else {
            return;
        };
        loop {
            let next = {
                let done = self
                    .detail_prefetch_done
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let mut flight = self
                    .detail_prefetching
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if flight.len() >= 2 {
                    break;
                }
                let mut queue = self
                    .detail_prefetch_queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let mut picked = None;
                while let Some(candidate) = queue.pop_front() {
                    if !done.contains(&candidate) && !flight.contains(&candidate) {
                        flight.insert(candidate.clone());
                        picked = Some(candidate);
                        break;
                    }
                }
                picked
            };
            let Some((kind, id)) = next else {
                break;
            };
            let tag = match kind {
                0 => "playlist",
                1 => "album",
                _ => "artist",
            };
            let api = api.clone();
            let handle = handle.clone();
            let _ = rune::task::spawn("ferrite-prefetch", move || {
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
                                let next = page.items.len() as u32;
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
                handle.update_if(move |s, _| {
                    s.detail_prefetching
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&(kind, id.clone()));
                    if let Some((detail, next_offset)) = result {
                        save_detail_cache(tag, &id, &detail, next_offset);
                        s.mark_detail_done(kind, &id);
                    }
                    s.drain_prefetch_queue();
                    false
                });
            });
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
                Detail::Playlist { tracks, .. } => {
                    tracks.iter().map(|t| t.uri.clone()).collect()
                }
                _ => Vec::new(),
            };
            self.detail_gen += 1;
            self.detail_next_offset = entry.next_offset;
            self.mark_detail_done(0, &id);
            self.detail = Some(cached);
            self.detail_loading = false;
            self.version += 1;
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
                        let header_url = pick_image(&page.images, 300);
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
                Detail::Album { tracks, .. } => {
                    tracks.iter().map(|t| t.uri.clone()).collect()
                }
                _ => Vec::new(),
            };
            self.detail_gen += 1;
            self.detail_next_offset = entry.next_offset;
            self.mark_detail_done(1, &id);
            self.detail = Some(cached);
            self.detail_loading = false;
            self.version += 1;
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
                        let header_url = pick_image(&page.album.images, 300);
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
                        let uris: Vec<String> =
                            match &s.detail {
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
            self.detail_gen += 1;
            self.detail_next_offset = entry.next_offset;
            self.mark_detail_done(2, &id);
            self.detail = Some(entry.detail);
            self.detail_loading = false;
            self.version += 1;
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
                    let raw = page.items.len() as u32;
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
                        let header_url = pick_image(&artist.images, 300);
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
        if self.detail_more_loading || self.detail_loading {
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
                    let raw = p.items.len() as u32;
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
                        s.detail_next_offset = s.detail_next_offset.saturating_add(raw);
                        let fresh_tracks = tracks;
                        let mut fresh_albums = albums;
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
                                let seen: std::collections::HashSet<&str> =
                                    cur.iter().map(|x| x.id.as_str()).collect();
                                fresh_albums.retain(|x| !seen.contains(x.id.as_str()));
                                cur.extend(fresh_albums);
                                *t = total;
                            }
                            None => {}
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
                    }
                    Err(e) => s.status = Some(e),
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
            let end = range.end.min(indices.len());
            let start = range.start.min(end);
            for &idx in &indices[start..end] {
                if let Some(url) = self.liked[idx as usize].art(64) {
                    self.art.request(&url, 40.0, &handle);
                }
            }
            return false;
        }
        // Warm detail caches for rows entering the viewport (deduped, max 2
        // concurrent inside prefetch_detail): clicking one then renders from
        // disk/memory instead of waiting on the network.
        match kind {
            ListKind::Playlists => {
                for p in &self.playlists[range.clone()] {
                    self.prefetch_detail(0, p.id.clone());
                }
            }
            ListKind::Albums => {
                for a in &self.albums[range.clone()] {
                    self.prefetch_detail(1, a.id.clone());
                }
            }
            ListKind::Artists => {
                for a in &self.artists[range.clone()] {
                    self.prefetch_detail(2, a.id.clone());
                }
            }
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
            ListKind::Playlists => self.playlists[range.clone()]
                .iter()
                .filter_map(|p| pick_image(&p.images, 96).map(|u| (u, 44.0)))
                .collect(),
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
