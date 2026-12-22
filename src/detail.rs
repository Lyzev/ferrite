use crate::model::{AlbumSummary, TrackRow, fmt_count, fmt_streams, pick_image};
use crate::pages::summary_row;
use crate::state::{Detail, ListKind, State};
use crate::theme::{Theme, ty};
use crate::tracklist;
use crate::widgets;
use rune::{El, GrowthSpec, col, el, icon, row, text};
use rune_kit::ScrollBar as _;

/// Request/bundle covers at least this wide so the 168pt header is sharp at 2x.
pub(crate) const DETAIL_ART_MIN_WIDTH: u32 = 400;

fn plural<'a>(n: u32, one: &'a str, many: &'a str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {many}")
    }
}

fn meta_line(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|p| !p.trim().is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" • ")
}

/// Header play button with honest state: pause while this context plays, resume in
/// place while it's paused, spinner while a command awaits confirmation, plain play
/// (fresh load) otherwise. Shared by detail headers and Liked Songs.
pub(crate) fn context_play_button(
    s: &State,
    t: &Theme,
    ctx: String,
    disabled: bool,
    label: &str,
) -> El {
    let base = el()
        .key("context-play")
        .role("button")
        .focusable(true)
        .press_on_return()
        .help(label.to_string())
        .focus_ring(2.0, 2.0, t.accent)
        .size(56.0, 56.0)
        .radius(28.0)
        .center();
    if disabled {
        return base
            .label(label)
            .checked(false)
            .fill(t.hover)
            .disabled(true)
            .child(icon(&crate::icons::PLAY, 26.0).color(t.text_faint.alpha(0.55)));
    }
    let base = base
        .fill(t.accent)
        .cursor(rune::Cursor::Pointer)
        .hover(t.accent_hover);
    let is_this = s
        .playback
        .context_uri
        .as_deref()
        .is_some_and(|c| crate::playback::same_context(c, ctx.as_str()));
    let suffix = label.strip_prefix("Play").unwrap_or("");
    let playing = s.playback.is_playing();
    let has_track = s.playback.track().is_some();
    let pending = s.playback.play_pending;
    let k = crate::theme::kit(t);
    if is_this && pending.is_some() {
        let want = pending == Some(true);
        return base
            .label(format!(
                "{}{suffix}",
                if want { "Loading" } else { "Pausing" }
            ))
            .checked(false)
            .child(
                rune_kit::Loader::new()
                    .size(26.0)
                    .essential(true)
                    .color(t.accent_ink)
                    .build(&k),
            )
            .on_press(|s: &mut State| s.toggle_play());
    }
    if is_this && playing {
        return base
            .label(format!("Pause{suffix}"))
            .checked(true)
            .child(icon(&crate::icons::PAUSE, 26.0).color(t.accent_ink))
            .on_press(|s: &mut State| s.pause());
    }
    if is_this && has_track {
        return base
            .label(format!("Resume{suffix}"))
            .checked(false)
            .child(icon(&crate::icons::PLAY, 26.0).color(t.accent_ink))
            .on_press(|s: &mut State| s.play());
    }
    base.label(label)
        .checked(false)
        .child(icon(&crate::icons::PLAY, 26.0).color(t.accent_ink))
        .on_press(move |s: &mut State| s.play_context(ctx.clone(), None))
}

fn detail_retry_button(t: &Theme) -> El {
    widgets::outline_button("detail-retry", "Retry", "Retry", 36.0, 14.0, true, t, |s| {
        s.retry_detail()
    })
}

fn detail_more_retry_button(t: &Theme) -> El {
    widgets::outline_button(
        "detail-more-retry",
        "Retry loading rest",
        "Retry",
        34.0,
        12.0,
        false,
        t,
        |s| s.retry_detail_more(),
    )
}

fn detail_more_failed_state(has_error: bool, next_offset: u32, total: u32) -> bool {
    has_error && next_offset < total
}

fn detail_more_failed(s: &State, total: u32) -> bool {
    detail_more_failed_state(s.detail_error.is_some(), s.detail_next_offset, total)
}

fn detail_more_loading_state(
    more_loading: bool,
    has_error: bool,
    next_offset: u32,
    total: u32,
) -> bool {
    more_loading && !has_error && next_offset < total
}

fn detail_more_loading(s: &State, total: u32) -> bool {
    detail_more_loading_state(
        s.detail_more_loading,
        s.detail_error.is_some(),
        s.detail_next_offset,
        total,
    )
}

fn detail_more_retryable_state(
    next_offset: u32,
    total: u32,
    has_error: bool,
    query_active: bool,
    more_loading: bool,
    detail_loading: bool,
) -> bool {
    next_offset < total
        && (has_error || (query_active && !more_loading && !detail_loading && next_offset > 0))
}

fn detail_more_retryable(s: &State, total: u32, query_active: bool) -> bool {
    detail_more_retryable_state(
        s.detail_next_offset,
        total,
        s.detail_error.is_some(),
        query_active,
        s.detail_more_loading,
        s.detail_loading,
    )
}

/// Empty-but-total>0 means the fetch lost rows: offer a retry instead of a
/// dead-end "empty" message that contradicts the meta line.
fn loaded_empty(s: &State, t: &Theme, total: u32, loaded: usize, title: &str, body: &str) -> El {
    if s.detail_loading || (s.detail_more_loading && s.detail_error.is_none()) {
        text("Loading\u{2026}")
            .font(ty::BODY)
            .color(t.text_secondary)
    } else if total > 0
        && loaded == 0
        && s.detail_next_offset >= total
        && s.detail_next_offset > 0
        && s.detail_error.is_none()
    {
        widgets::empty_block(
            title,
            &format!(
                "Spotify lists {total} here, but none could be loaded \u{2014} those tracks may be unavailable."
            ),
            t,
        )
    } else if total > 0 && loaded == 0 {
        col()
            .gap(10.0)
            .child(widgets::empty_block(
                title,
                &format!("Spotify lists {total} here, but none loaded. Try again."),
                t,
            ))
            .child(detail_retry_button(t))
    } else {
        widgets::empty_block(title, body, t)
    }
}

struct DetailFilterView {
    raw_query: String,
    query: String,
    snapshot: std::sync::Arc<[crate::model::TrackRow]>,
    filtered: Option<std::sync::Arc<[u32]>>,
    shown: usize,
    more_retryable: bool,
    filter_summary: Option<String>,
}

fn detail_filter_view(
    s: &State,
    tracks: &[crate::model::TrackRow],
    total: u32,
) -> DetailFilterView {
    let raw_query = s.detail_filter_input.text.trim().to_string();
    let query = raw_query.to_lowercase();
    let snapshot = s.track_snapshot(tracks);
    let filtered = if query.is_empty() {
        None
    } else {
        Some(s.detail_filtered_indices(tracks, &query))
    };
    let shown = filtered.as_ref().map_or(tracks.len(), |v| v.len());
    let more_retryable = detail_more_retryable(s, total, !query.is_empty());
    let loading_rest = !query.is_empty() && detail_more_loading(s, total);
    let more_failed = detail_more_failed(s, total);
    let filter_summary = if query.is_empty() {
        None
    } else if loading_rest {
        Some(format!(
            "{shown} matches in {} loaded of {} \u{00b7} loading rest\u{2026}",
            tracks.len(),
            total
        ))
    } else if more_failed {
        Some(format!(
            "{shown} matches in {} loaded of {} \u{00b7} couldn't load rest",
            tracks.len(),
            total
        ))
    } else if tracks.len() < total as usize {
        Some(format!(
            "{shown} matches in {} loaded of {}",
            tracks.len(),
            total
        ))
    } else {
        Some(format!("{shown} of {total} tracks"))
    };
    DetailFilterView {
        raw_query,
        query,
        snapshot,
        filtered,
        shown,
        more_retryable,
        filter_summary,
    }
}

#[allow(clippy::too_many_arguments)]
fn append_detail_tracks(
    s: &State,
    t: &Theme,
    mut body: El,
    view: &DetailFilterView,
    total: u32,
    tracks_len: usize,
    ctx: &str,
    placeholder: &'static str,
    noun: &'static str,
    show_album: bool,
    show_streams: bool,
    empty_title: &'static str,
    empty_body: &'static str,
) -> El {
    if tracks_len == 0 {
        return body.child(el().h(16.0)).child(loaded_empty(
            s,
            t,
            total,
            tracks_len,
            empty_title,
            empty_body,
        ));
    }
    body = body
        .child(el().h(20.0))
        .child(detail_filter_bar(
            s,
            t,
            placeholder,
            view.filter_summary.clone(),
            view.more_retryable,
        ))
        .child(el().h(8.0))
        .child(tracklist::column_header(t, show_album, show_streams))
        .child(el().h(1.0).fill(t.border).mx(12.0))
        .child(el().h(6.0));
    if !view.query.is_empty() && view.shown == 0 {
        body.child(el().h(6.0))
            .child(detail_filter_empty(s, t, &view.raw_query, noun, total))
    } else {
        body.child(tracklist::tracklist(
            s,
            ListKind::DetailTracks,
            &view.snapshot,
            view.filtered.as_ref(),
            ctx,
            t,
            show_album,
            show_streams,
        ))
    }
}

fn detail_filter_bar(
    s: &State,
    t: &Theme,
    placeholder: &'static str,
    summary: Option<String>,
    retry_more: bool,
) -> El {
    let mut k = crate::theme::kit(t);
    k.c.bg_base = t.raised;
    k.c.border_base = t.border;
    k.c.border_focus = t.accent;
    k.c.text_base = t.text;
    k.c.text_faint = t.text_faint;
    k.c.icon_muted = t.text_faint;
    k.c.hover = t.hover;
    let mut field = rune_kit::TextInput::new(&s.detail_filter_input)
        .placeholder(placeholder)
        .label(placeholder)
        .leading_icon(&crate::icons::SEARCH)
        .leading_icon_size(15.0);
    if !s.detail_filter_input.text.is_empty() {
        field = field.clear_button().clear_button_label("Clear search");
    }
    let input = field
        .height(36.0)
        .width(Some(300.0))
        .on_edit(|s: &mut State| &mut s.detail_filter_input)
        .on_change(|s: &mut State, _tx: &mut rune::Tx| s.on_detail_filter_change())
        .build(&k)
        .key("detail-filter");
    let mut bar = row()
        .key("detail-toolbar")
        .w_full()
        .pr(12.0)
        .center_y()
        .gap(10.0)
        .child(el().grow(1.0));
    if let Some(summary) = summary {
        bar = bar.child(
            text(summary)
                .font(ty::ROW_SECONDARY)
                .color(t.text_secondary)
                .single_line()
                .truncate(),
        );
    }
    if retry_more {
        bar = bar.child(detail_more_retry_button(t));
    }
    bar.child(input)
}

fn filter_clear_button(t: &Theme) -> El {
    el().key("detail-filter-clear-empty")
        .role("button")
        .label("Clear search")
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .h(34.0)
        .px(14.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(t.hover)
        .child(text("Clear search").font(ty::ROW_TITLE).color(t.text))
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            s.detail_filter_input = rune::TextEdit::new("");
            s.version += 1;
            tx.focus("detail-filter", true);
        })
}

fn detail_filter_empty(s: &State, t: &Theme, raw_query: &str, noun: &str, total: u32) -> El {
    if detail_more_loading(s, total) {
        return text(format!(
            "No matches in loaded {}s \u{00b7} loading rest\u{2026}",
            noun
        ))
        .font(ty::BODY)
        .color(t.text_secondary);
    }
    if detail_more_failed(s, total) {
        return col()
            .w_full()
            .gap(10.0)
            .child(widgets::empty_block(
                "Couldn't load rest",
                &format!(
                    "No matches in loaded {}s, and loading the rest failed. Use Retry to try again.",
                    noun
                ),
                t,
            ))
            .child(filter_clear_button(t));
    }
    if detail_more_retryable(s, total, true) {
        return col()
            .w_full()
            .gap(10.0)
            .child(widgets::empty_block(
                "No matches in loaded results",
                &format!(
                    "Nothing in the loaded {}s matches \u{201c}{raw_query}\u{201d}. Use Retry to load the rest.",
                    noun
                ),
                t,
            ))
            .child(filter_clear_button(t));
    }
    col()
        .w_full()
        .gap(10.0)
        .child(widgets::empty_block(
            "No matches",
            &format!(
                "Nothing in this {} matches \u{201c}{raw_query}\u{201d}.",
                noun
            ),
            t,
        ))
        .child(filter_clear_button(t))
}

fn playlist_pin_button(s: &State, t: &Theme, id: &str) -> El {
    let pinned = s.is_playlist_pinned(id);
    let pin_id = id.to_string();
    let label = if pinned {
        "Unpin playlist"
    } else {
        "Pin playlist"
    };
    el().key("detail-pin")
        .role("button")
        .label(label)
        .help(label)
        .checked(pinned)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .size(48.0, 48.0)
        .radius(24.0)
        .center()
        .fill(if pinned { t.selected } else { t.raised })
        .border(1.0, t.border)
        .cursor(rune::Cursor::Pointer)
        .hover(if pinned { t.selected_hover } else { t.hover })
        .child(
            icon(
                if pinned {
                    &crate::icons::PIN_FILLED
                } else {
                    &crate::icons::PIN
                },
                20.0,
            )
            .color(if pinned { t.accent } else { t.text_secondary }),
        )
        .on_press(move |s: &mut State| s.toggle_playlist_pin(&pin_id))
}

/// Sum of the loaded track stream counts, only once the whole album is loaded
/// and every track carries a public count. A track below 1,000 streams reports
/// 0, so the displayed total stays a lower bound ("+").
fn album_stream_summary(tracks: &[TrackRow], total: u32) -> Option<String> {
    if tracks.is_empty() || tracks.len() as u32 != total {
        return None;
    }
    let mut sum = 0u64;
    let mut lower_bound = false;
    for track in tracks {
        let count = track.streams?;
        sum = sum.saturating_add(count);
        lower_bound |= count == 0;
    }
    if lower_bound {
        if sum == 0 {
            Some("<1,000 streams".to_string())
        } else {
            Some(format!("{}+ streams", fmt_count(sum)))
        }
    } else {
        Some(format!("{} streams", fmt_streams(sum)))
    }
}

#[derive(Clone, Copy)]
enum ArtistEntry {
    TopHeader,
    TopTrack(usize),
    ReleasesHeader,
    Album(usize),
    EmptyReleases,
}

fn artist_detail_list(
    s: &State,
    t: &Theme,
    top_tracks: &[TrackRow],
    albums: &[AlbumSummary],
    ctx: &str,
) -> El {
    let mut entries = Vec::with_capacity(
        usize::from(!top_tracks.is_empty()) + top_tracks.len() + 1 + albums.len().max(1),
    );
    if !top_tracks.is_empty() {
        entries.push(ArtistEntry::TopHeader);
        entries.extend((0..top_tracks.len()).map(ArtistEntry::TopTrack));
    }
    entries.push(ArtistEntry::ReleasesHeader);
    if albums.is_empty() {
        entries.push(ArtistEntry::EmptyReleases);
    } else {
        entries.extend((0..albums.len()).map(ArtistEntry::Album));
    }
    let keys: Vec<String> = entries
        .iter()
        .map(|entry| match entry {
            ArtistEntry::TopHeader => "section-top".to_string(),
            ArtistEntry::TopTrack(idx) => format!("top-{}", top_tracks[*idx].id),
            ArtistEntry::ReleasesHeader => "section-releases".to_string(),
            ArtistEntry::Album(idx) => format!("album-{}", albums[*idx].id),
            ArtistEntry::EmptyReleases => "empty-releases".to_string(),
        })
        .collect();
    let row_count = entries.len();
    let height_entries = entries.clone();
    let entries_for_rows = entries;
    let show_streams = top_tracks.iter().any(|track| track.streams.is_some());
    let ctx_owned = ctx.to_string();
    let theme = *t;
    let rows = col()
        .key("artist-detail-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            row_count,
            56.0,
            move |_s: &State, i| std::borrow::Cow::Owned(keys[i].clone()),
            move |s: &State, i| {
                build_artist_entry(s, &theme, &ctx_owned, show_streams, entries_for_rows[i])
            },
        )
        .virtual_rows_version(s.version)
        .virtual_row_heights(move |_s: &State, i| match height_entries[i] {
            ArtistEntry::EmptyReleases => Some(160.0),
            _ => Some(56.0),
        })
        .virtual_row_heights_version(s.version)
        .virtual_overscan(0.5, 0.25)
        .on_visible_rows(move |s: &mut State, range| {
            s.on_visible_list(ListKind::ArtistDetail, range)
        });
    col()
        .key("artist-detail-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(rows)
        .scroll_bar_styled(crate::theme::scroll_style(t))
}

fn build_artist_entry(
    s: &State,
    t: &Theme,
    ctx: &str,
    show_streams: bool,
    entry: ArtistEntry,
) -> El {
    match entry {
        ArtistEntry::TopHeader => {
            let row = row()
                .w_full()
                .h(56.0)
                .px(12.0)
                .gap(12.0)
                .center_y()
                .child(widgets::section_title("Top songs", t))
                .child(el().grow(1.0));
            if show_streams {
                row.child(
                    text("Streams")
                        .font(ty::LABEL_CAPS)
                        .color(t.text_faint)
                        .single_line(),
                )
            } else {
                row
            }
        }
        ArtistEntry::TopTrack(idx) => match &s.detail {
            Some(Detail::Artist { top_tracks, .. }) if idx < top_tracks.len() => {
                tracklist::top_song_row(
                    s,
                    &top_tracks[idx],
                    idx,
                    ctx,
                    t,
                    show_streams,
                    "artist-top",
                )
            }
            _ => el(),
        },
        ArtistEntry::ReleasesHeader => row()
            .w_full()
            .h(56.0)
            .px(12.0)
            .center_y()
            .child(widgets::section_title("Releases", t)),
        ArtistEntry::Album(idx) => match &s.detail {
            Some(Detail::Artist { albums, .. }) if idx < albums.len() => {
                let a = &albums[idx];
                let id = a.id.clone();
                let group = album_group_label(&a.album_group);
                summary_row(
                    s,
                    &id,
                    pick_image(&a.images, 96),
                    &a.name,
                    &format!(
                        "{group} • {} • {}",
                        a.year(),
                        plural(a.total_tracks, "track", "tracks")
                    ),
                    4.0,
                    t,
                )
                .on_press(move |s: &mut State| s.open_album(id.clone()))
            }
            _ => el(),
        },
        ArtistEntry::EmptyReleases => {
            let total = match &s.detail {
                Some(Detail::Artist { total, .. }) => *total,
                _ => 0,
            };
            el().w_full().px(12.0).child(loaded_empty(
                s,
                t,
                total,
                0,
                "No releases yet",
                "Nothing to show for this artist.",
            ))
        }
    }
}

pub fn detail_page(s: &State, t: &Theme) -> El {
    let Some(detail) = &s.detail else {
        if s.detail_loading {
            return col().w_full().h_full().padding(24.0).child(
                row()
                    .gap(20.0)
                    .child(
                        el().size(184.0, 184.0)
                            .radius(if s.detail_is_artist { 92.0 } else { 10.0 })
                            .fill(t.art_placeholder)
                            .center()
                            .child(icon(&crate::icons::MUSIC, 48.0).color(t.text_faint)),
                    )
                    .child(
                        col()
                            .h(184.0)
                            .justify_end()
                            .gap(6.0)
                            .child(text("Loading…").font(ty::BODY).color(t.text_secondary)),
                    ),
            );
        }
        let (title, body) = match &s.detail_error {
            Some(status) => ("Couldn't load this", status.as_str()),
            None => ("Nothing here yet", "Go back and try something else."),
        };
        let mut page = col()
            .w_full()
            .h_full()
            .padding(24.0)
            .child(widgets::empty_block(title, body, t));
        if s.detail_pending.is_some() {
            page = page.child(detail_retry_button(t));
        }
        return page;
    };
    match detail {
        Detail::Playlist {
            id,
            name,
            description,
            owner,
            images,
            total,
            tracks,
        } => {
            let ctx = format!("spotify:playlist:{id}");
            let view = detail_filter_view(s, tracks, *total);
            let owner_meta = if owner.trim().is_empty() {
                String::new()
            } else {
                format!("By {}", owner.trim())
            };
            let meta = meta_line(&[owner_meta, plural(*total, "track", "tracks")]);
            let pin = playlist_pin_button(s, t, id);
            let body = col().w_full().h_full().padding(24.0).child(detail_header(
                s,
                t,
                "PLAYLIST",
                name,
                pick_image(images, DETAIL_ART_MIN_WIDTH),
                &meta,
                Some(ctx.clone()),
                10.0,
                Some(description.clone()),
                tracks.is_empty(),
                Some(pin),
            ));
            append_detail_tracks(
                s,
                t,
                body,
                &view,
                *total,
                tracks.len(),
                &ctx,
                "Search in playlist",
                "playlist",
                true,
                false,
                "No tracks yet",
                "This playlist is empty.",
            )
        }
        Detail::Album {
            album,
            total,
            tracks,
        } => {
            let ctx = if album.uri.is_empty() {
                format!("spotify:album:{}", album.id)
            } else {
                album.uri.clone()
            };
            let view = detail_filter_view(s, tracks, *total);
            let show_streams = tracks.iter().any(|track| track.streams.is_some());
            let streams_summary = album_stream_summary(tracks, *total);
            let mut meta_parts = vec![
                album.artist(),
                album.year().to_string(),
                plural(*total, "track", "tracks"),
            ];
            if let Some(streams) = streams_summary {
                meta_parts.push(streams);
            }
            let meta = meta_line(&meta_parts);
            let body = col().w_full().h_full().padding(24.0).child(detail_header(
                s,
                t,
                "ALBUM",
                &album.name,
                pick_image(&album.images, DETAIL_ART_MIN_WIDTH),
                &meta,
                Some(ctx.clone()),
                10.0,
                None,
                tracks.is_empty(),
                None,
            ));
            append_detail_tracks(
                s,
                t,
                body,
                &view,
                *total,
                tracks.len(),
                &ctx,
                "Search in album",
                "album",
                false,
                show_streams,
                "No tracks yet",
                "This album has no tracks listed.",
            )
        }
        Detail::Artist {
            artist,
            top_tracks,
            monthly_listeners,
            albums,
            total,
        } => {
            let ctx = format!("spotify:artist:{}", artist.id);
            let mut meta_parts = Vec::new();
            if let Some(listeners) = *monthly_listeners {
                meta_parts.push(format!("{} monthly listeners", fmt_count(listeners)));
            }
            meta_parts.push(plural(*total, "release", "releases"));
            let meta = meta_line(&meta_parts);
            let body = col().w_full().h_full().padding(24.0).child(detail_header(
                s,
                t,
                "ARTIST",
                &artist.name,
                pick_image(&artist.images, DETAIL_ART_MIN_WIDTH),
                &meta,
                Some(ctx.clone()),
                84.0,
                None,
                albums.is_empty() && top_tracks.is_empty(),
                None,
            ));
            body.child(el().h(12.0))
                .child(artist_detail_list(s, t, top_tracks, albums, &ctx))
        }
    }
}

fn album_group_label(group: &str) -> &'static str {
    match group {
        "single" => "Single",
        "ep" => "EP",
        "compilation" => "Compilation",
        _ => "Album",
    }
}

fn collapse_description(desc: &str) -> String {
    desc.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[allow(clippy::too_many_arguments)]
fn detail_header(
    s: &State,
    t: &Theme,
    overline: &str,
    title: &str,
    art_url: Option<String>,
    meta: &str,
    play_ctx: Option<String>,
    art_radius: f32,
    description: Option<String>,
    play_empty: bool,
    secondary_action: Option<El>,
) -> El {
    let art = widgets::art_el(s, art_url.as_deref(), 184.0, art_radius, t)
        .border(1.0, t.border.alpha(if t.dark { 0.8 } else { 1.0 }))
        .shadow(
            if t.dark { 10.0 } else { 6.0 },
            24.0,
            rune::Color::BLACK.alpha(if t.dark { 0.30 } else { 0.12 }),
        );
    let mut texts = col()
        .min_h(184.0)
        .grow(1.0)
        .min_w(0.0)
        .child(text(overline).font(ty::OVERLINE).color(t.accent))
        .child(el().h(4.0))
        .child(
            text(title)
                .font(ty::HERO_TITLE)
                .color(t.text)
                .single_line()
                .truncate(),
        )
        .child(el().h(8.0))
        .child(
            text(meta)
                .font(ty::BODY)
                .color(t.text_secondary)
                .single_line()
                .truncate(),
        );
    if let Some(desc) = description {
        // Playlist descriptions arrive with arbitrary spacing; collapse it so the
        // text reads as one left-aligned block under the title, not scattered columns.
        let collapsed = collapse_description(&desc);
        if !collapsed.is_empty() {
            texts = texts.child(el().h(8.0)).child(
                text(collapsed)
                    .font(ty::BODY)
                    .color(t.text_secondary)
                    .wrap()
                    .max_lines(3),
            );
        }
    }
    if let Some(ctx) = play_ctx {
        let disabled = s.detail_loading || title.is_empty() || play_empty;
        let mut actions = row().gap(12.0).center_y().child(context_play_button(
            s,
            t,
            ctx,
            disabled,
            &format!("Play {title}"),
        ));
        if let Some(extra) = secondary_action {
            actions = actions.child(extra);
        }
        texts = texts
            .child(el().grow(1.0))
            .child(el().h(16.0))
            .child(actions);
    }
    row().key("detail-header").gap(20.0).child(art).child(texts)
}

#[cfg(test)]
mod tests {
    use super::{
        album_group_label, album_stream_summary, collapse_description, detail_more_failed_state,
        detail_more_loading_state, detail_more_retryable_state, meta_line, plural,
    };
    use crate::model::TrackRow;

    fn album_track(id: &str, streams: Option<u64>) -> TrackRow {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "uri": format!("spotify:track:{id}"),
            "title": id,
            "artist": "Artist",
            "album_title": "Album",
            "album_id": "al",
            "artist_id": "ar",
            "duration_ms": 1000,
            "images": [],
            "streams": streams,
        }))
        .unwrap()
    }

    #[test]
    fn album_stream_summary_sums_only_complete_loaded_albums() {
        assert_eq!(album_stream_summary(&[], 0), None);
        assert_eq!(
            album_stream_summary(&[album_track("a", Some(1_200))], 2),
            None
        );
        assert_eq!(
            album_stream_summary(&[album_track("a", Some(1_200)), album_track("b", None)], 2),
            None
        );
        assert_eq!(
            album_stream_summary(
                &[album_track("a", Some(1_200)), album_track("b", Some(3_400))],
                2
            ),
            Some("4,600 streams".to_string())
        );
        assert_eq!(
            album_stream_summary(&[album_track("a", Some(0))], 1),
            Some("<1,000 streams".to_string())
        );
        assert_eq!(
            album_stream_summary(
                &[album_track("a", Some(0)), album_track("b", Some(1_000))],
                2
            ),
            Some("1,000+ streams".to_string())
        );
    }

    #[test]
    fn plural_uses_singular_only_for_one() {
        assert_eq!(plural(0, "track", "tracks"), "0 tracks");
        assert_eq!(plural(1, "track", "tracks"), "1 track");
        assert_eq!(plural(2, "track", "tracks"), "2 tracks");
        assert_eq!(plural(1, "release", "releases"), "1 release");
        assert_eq!(plural(u32::MAX, "track", "tracks"), "4294967295 tracks");
    }

    #[test]
    fn meta_line_drops_blank_parts_and_keeps_order() {
        assert_eq!(meta_line(&[]), "");
        assert_eq!(
            meta_line(&[
                String::new(),
                "  ".to_string(),
                "By Owner".to_string(),
                "10 tracks".to_string(),
            ]),
            "By Owner \u{2022} 10 tracks"
        );
        assert_eq!(
            meta_line(&["Artist".to_string(), "  ".to_string(), "2024".to_string()]),
            "Artist \u{2022} 2024"
        );
    }

    #[test]
    fn album_group_labels_map_known_groups_and_fall_back() {
        assert_eq!(album_group_label("single"), "Single");
        assert_eq!(album_group_label("ep"), "EP");
        assert_eq!(album_group_label("compilation"), "Compilation");
        assert_eq!(album_group_label("album"), "Album");
        assert_eq!(album_group_label(""), "Album");
        assert_eq!(album_group_label("Single"), "Album");
        assert_eq!(album_group_label("appears_on"), "Album");
    }

    #[test]
    fn description_whitespace_is_collapsed() {
        assert_eq!(collapse_description("  hello \n\t world  "), "hello world");
        assert_eq!(collapse_description(""), "");
        assert_eq!(collapse_description(" \n\t "), "");
        assert_eq!(collapse_description("one"), "one");
    }

    #[test]
    fn detail_more_failed_and_loading_respect_totals_and_errors() {
        assert!(detail_more_failed_state(true, 0, 50));
        assert!(detail_more_failed_state(true, 49, 50));
        assert!(!detail_more_failed_state(true, 50, 50));
        assert!(!detail_more_failed_state(true, 51, 50));
        assert!(!detail_more_failed_state(false, 0, 50));

        assert!(detail_more_loading_state(true, false, 0, 50));
        assert!(!detail_more_loading_state(true, true, 0, 50));
        assert!(!detail_more_loading_state(false, false, 0, 50));
        assert!(!detail_more_loading_state(true, false, 50, 50));
        assert!(!detail_more_loading_state(true, false, 60, 50));
    }

    #[test]
    fn detail_more_retryable_covers_error_query_and_offset_edges() {
        // Error retry is available whenever more rows remain.
        assert!(detail_more_retryable_state(
            0, 50, true, false, false, false
        ));
        assert!(detail_more_retryable_state(25, 50, true, true, true, true));
        assert!(!detail_more_retryable_state(
            50, 50, true, true, false, false
        ));
        assert!(!detail_more_retryable_state(
            60, 50, true, true, false, false
        ));

        // Active query without error requires a positive offset and idle state.
        assert!(detail_more_retryable_state(
            10, 50, false, true, false, false
        ));
        assert!(!detail_more_retryable_state(
            0, 50, false, true, false, false
        ));
        assert!(!detail_more_retryable_state(
            10, 50, false, false, false, false
        ));
        assert!(!detail_more_retryable_state(
            10, 50, false, true, true, false
        ));
        assert!(!detail_more_retryable_state(
            10, 50, false, true, false, true
        ));
        assert!(!detail_more_retryable_state(
            50, 50, false, true, false, false
        ));
    }
}
