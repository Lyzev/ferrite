use crate::model::pick_image;
use crate::pages::{header, summary_row};
use crate::state::State;
use crate::theme::{Theme, ty};
use crate::tracklist;
use crate::widgets;
use rune::{El, ScrollSpec, col, el, row, text, text_input};
use rune_kit::ScrollBar as _;

fn chip(s_filter: u8, n: u8, label: &'static str, t: &Theme) -> El {
    let active = s_filter == n;
    el().key(format!("search-filter-{n}"))
        .role("button")
        .label(label)
        .checked(active)
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .h(32.0)
        .px(12.0)
        .radius(16.0)
        .fill(if active { t.accent } else { t.raised })
        .border(1.0, if active { t.accent } else { t.border })
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(if active { t.accent } else { t.hover })
        .child(
            text(label)
                .font(ty::ROW_TITLE)
                .color(if active { t.accent_ink } else { t.text }),
        )
        .on_press(move |s: &mut State| {
            s.search_filter = n;
            s.version += 1;
        })
}

fn see_all_button(key: &'static str, label: String, filter: u8, t: &Theme) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .h(34.0)
        .px(12.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .self_start()
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(t.hover)
        .child(text(label).font(ty::ROW_TITLE).color(t.text))
        .on_press(move |s: &mut State| {
            s.search_filter = filter;
            s.version += 1;
        })
}

fn section_head(title: &str, shown: usize, total: u32, t: &Theme) -> El {
    let mut head = row()
        .w_full()
        .center_y()
        .child(text(title).font(ty::SECTION).color(t.text))
        .child(el().grow(1.0));
    if total > shown as u32 {
        head = head.child(
            text(format!("Showing {shown} of {total}"))
                .font(ty::ROW_SECONDARY)
                .color(t.text_faint),
        );
    }
    head
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopResult {
    None,
    Artist,
    Track,
}

/// In the All view, the top result is the first artist, else the first track.
fn top_result_kind(filter: u8, results: &crate::model::SearchResults) -> TopResult {
    if filter != 0 {
        TopResult::None
    } else if !results.artists.is_empty() {
        TopResult::Artist
    } else if !results.tracks.is_empty() {
        TopResult::Track
    } else {
        TopResult::None
    }
}

/// In All view each section shows a preview; a single-type filter shows all loaded rows.
fn preview_cap(filter: u8, total_len: usize, preview: usize) -> usize {
    if filter == 0 {
        total_len.min(preview)
    } else {
        total_len
    }
}

/// Show an All-view "See all" button when rows remain either in loaded results or
/// un-fetched pages (server-consumed count below total).
fn see_all_visible(
    filter: u8,
    total_remaining: u32,
    shown: usize,
    consumed: u32,
    total: u32,
) -> bool {
    filter == 0 && (total_remaining > shown as u32 || consumed < total)
}

/// Whether a single-type filter should offer "Show more results".
fn search_has_more(
    query_matches: bool,
    has_error: bool,
    filter: u8,
    consumed: u32,
    results: &crate::model::SearchResults,
) -> bool {
    query_matches
        && !has_error
        && match filter {
            1 => consumed < results.tracks_total,
            2 => consumed < results.albums_total,
            3 => consumed < results.artists_total,
            4 => consumed < results.playlists_total,
            _ => false,
        }
}

/// Empty-state title/plural label when the active type has no results.
fn search_filter_empty(
    filter: u8,
    results: &crate::model::SearchResults,
) -> Option<(&'static str, &'static str)> {
    match filter {
        1 if results.tracks.is_empty() => Some(("No tracks found", "tracks")),
        2 if results.albums.is_empty() => Some(("No albums found", "albums")),
        3 if results.artists.is_empty() => Some(("No artists found", "artists")),
        4 if results.playlists.is_empty() => Some(("No playlists found", "playlists")),
        _ => None,
    }
}

pub fn search_page(s: &State, t: &Theme) -> El {
    let query = s.search_input.text.trim().to_string();
    let mut field_row = row().w_full().gap(8.0).center_y().child(
        text_input(&s.search_input, ty::BODY)
            .key("search")
            .label("Search")
            .single_line()
            .placeholder("Search artists, albums, playlists, tracks", t.text_faint)
            .color(t.text)
            .grow(1.0)
            .min_w(0.0)
            .h(46.0)
            .padding(12.0)
            .radius(8.0)
            .fill(t.raised)
            .border(1.0, t.border)
            .on_edit(|s: &mut State| &mut s.search_input)
            .on_input_change(|s: &mut State, _tx| s.on_search_edit())
            .on_submit(|s: &mut State, _tx| s.on_search_edit()),
    );
    if !query.is_empty() {
        field_row = field_row.child(
            widgets::icon_btn(&crate::icons::X, "Clear search", 36.0, t, false)
                .key("search-clear")
                .on_press(|s: &mut State| {
                    s.search_input = rune::TextEdit::new("");
                    s.on_search_edit();
                }),
        );
    }
    let mut body = col()
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(16.0)
        .child(header("Search", String::new(), t))
        .child(field_row);

    if query.chars().count() == 1 {
        return body.child(widgets::empty_state(
            "Keep typing",
            "Type at least 2 characters to search.",
            t,
        ));
    }
    if s.search_pending && !s.search_ran {
        return body.child(
            text(format!("Searching for \u{201c}{query}\u{201d}\u{2026}"))
                .font(ty::BODY)
                .color(t.text_secondary),
        );
    }
    if let Some(err) = &s.search_error
        && !s.search_ran
    {
        return body
            .child(widgets::empty_block("Couldn't search Spotify", err, t))
            .child(
                el().key("search-retry")
                    .role("button")
                    .label("Retry search")
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .h(36.0)
                    .px(14.0)
                    .radius(8.0)
                    .fill(t.raised)
                    .border(1.0, t.border)
                    .self_start()
                    .center()
                    .cursor(rune::Cursor::Pointer)
                    .hover(t.hover)
                    .child(text("Retry").font(ty::ROW_TITLE).color(t.text))
                    .on_press(|s: &mut State| s.retry_search_error()),
            );
    }
    if !s.search_ran {
        return body.child(widgets::empty_state(
            "Search Spotify",
            "Start typing \u{2014} results arrive as you type.",
            t,
        ));
    }

    if s.search_pending {
        body = body.child(
            text(format!("Searching for \u{201c}{query}\u{201d}\u{2026}"))
                .font(ty::BODY)
                .color(t.text_secondary),
        );
    }
    if !s.search_results_query.is_empty() && s.search_results_query != query {
        body = body.child(
            text(format!(
                "Results for \u{201c}{}\u{201d}",
                s.search_results_query
            ))
            .font(ty::ROW_SECONDARY)
            .color(t.text_faint),
        );
    }
    if let Some(err) = &s.search_error {
        body = body.child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    text(err.clone())
                        .font(ty::BODY)
                        .color(t.danger)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(
                    el().key("search-error-retry")
                        .role("button")
                        .label("Retry search")
                        .focusable(true)
                        .press_on_return()
                        .focus_ring(2.0, 2.0, t.accent)
                        .h(34.0)
                        .px(12.0)
                        .radius(8.0)
                        .fill(t.raised)
                        .border(1.0, t.border)
                        .center()
                        .cursor(rune::Cursor::Pointer)
                        .hover(t.hover)
                        .child(text("Retry").font(ty::ROW_TITLE).color(t.text))
                        .on_press(|s: &mut State| s.retry_search_error()),
                ),
        );
    }

    let chips = row()
        .gap(8.0)
        .child(chip(s.search_filter, 0, "All", t))
        .child(chip(s.search_filter, 1, "Tracks", t))
        .child(chip(s.search_filter, 2, "Albums", t))
        .child(chip(s.search_filter, 3, "Artists", t))
        .child(chip(s.search_filter, 4, "Playlists", t));
    body = body.child(chips);

    let r = &s.search_results;
    let filter = s.search_filter;
    let all_empty = r.tracks.is_empty()
        && r.albums.is_empty()
        && r.artists.is_empty()
        && r.playlists.is_empty();
    if all_empty {
        return body.child(widgets::empty_state(
            "No results",
            &format!("Nothing found for \u{201c}{query}\u{201d}. Try fewer words or a different spelling."),
            t,
        ));
    }

    let filter_empty = search_filter_empty(filter, r);
    if let Some((title, label)) = filter_empty {
        return body.child(widgets::empty_block(
            title,
            &format!("No {label} matched \u{201c}{query}\u{201d}."),
            t,
        ));
    }

    let mut sections = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(20.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    // The Top result item is excluded from its own section below (no duplicates).
    let top_kind = top_result_kind(filter, r);
    let top_is_artist = top_kind == TopResult::Artist;
    let top_is_track = top_kind == TopResult::Track;
    // Server-consumed basis: loaded.len() loses null-dropped rows, so comparing
    // totals to it loops forever at the tail. Each result type tracks its own
    // page-start offset, so consumed = offset + page limit (10) per type.
    let track_start = if top_is_track { 1 } else { 0 };
    let artist_start = if top_is_artist { 1 } else { 0 };

    // Top result (All view): the first artist if any, else the first track,
    // so "taylor swift" answers with the artist instead of burying her.
    if filter == 0 {
        if let Some(a) = r.artists.first() {
            let id = a.id.clone();
            sections = sections
                .child(text("Top result").font(ty::SECTION).color(t.text))
                .child(
                    summary_row(
                        s,
                        &format!("top-{}", a.id),
                        pick_image(&a.images, 96),
                        &a.name,
                        "Artist",
                        28.0,
                        t,
                    )
                    .on_press(move |s: &mut State| s.open_artist(id.clone())),
                );
        } else if let Some(tr) = r.tracks.first() {
            sections = sections
                .child(text("Top result").font(ty::SECTION).color(t.text))
                .child(tracklist::simple_rows(
                    s,
                    &[tr],
                    crate::playback::CONTEXT_SEARCH_TRACKS,
                    t,
                    true,
                    false,
                    "search-top",
                ));
        }
    }

    if (filter == 0 || filter == 1) && r.tracks.len() > track_start {
        let remaining = r.tracks.len() - track_start;
        let shown = preview_cap(filter, remaining, 5);
        let total_remaining = r.tracks_total.saturating_sub(track_start as u32);
        sections = sections
            .child(section_head("Tracks", shown, total_remaining, t))
            .child(tracklist::simple_rows(
                s,
                &r.tracks[track_start..track_start + shown]
                    .iter()
                    .collect::<Vec<_>>(),
                crate::playback::CONTEXT_SEARCH_TRACKS,
                t,
                true,
                false,
                "search-tracks",
            ));
        if see_all_visible(
            filter,
            total_remaining,
            shown,
            s.search_consumed(1),
            r.tracks_total,
        ) {
            sections = sections.child(see_all_button(
                "search-seeall-tracks",
                "See all tracks".to_string(),
                1,
                t,
            ));
        }
    }
    if (filter == 0 || filter == 3) && r.artists.len() > artist_start {
        let remaining = r.artists.len() - artist_start;
        let shown = preview_cap(filter, remaining, 3);
        let total_remaining = r.artists_total.saturating_sub(artist_start as u32);
        let mut col_artists =
            col()
                .w_full()
                .gap(2.0)
                .child(section_head("Artists", shown, total_remaining, t));
        for a in &r.artists[artist_start..artist_start + shown] {
            let id = a.id.clone();
            col_artists = col_artists.child(
                summary_row(s, &id, pick_image(&a.images, 96), &a.name, "", 22.0, t)
                    .on_press(move |s: &mut State| s.open_artist(id.clone())),
            );
        }
        sections = sections.child(col_artists);
        if see_all_visible(
            filter,
            total_remaining,
            shown,
            s.search_consumed(3),
            r.artists_total,
        ) {
            sections = sections.child(see_all_button(
                "search-seeall-artists",
                "See all artists".to_string(),
                3,
                t,
            ));
        }
    }
    if (filter == 0 || filter == 2) && !r.albums.is_empty() {
        let shown = preview_cap(filter, r.albums.len(), 3);
        let mut col_albums =
            col()
                .w_full()
                .gap(2.0)
                .child(section_head("Albums", shown, r.albums_total, t));
        for a in &r.albums[..shown] {
            let id = a.id.clone();
            col_albums = col_albums.child(
                summary_row(
                    s,
                    &id,
                    pick_image(&a.images, 96),
                    &a.name,
                    &format!("{} \u{00b7} {}", a.year(), a.artist()),
                    4.0,
                    t,
                )
                .on_press(move |s: &mut State| s.open_album(id.clone())),
            );
        }
        sections = sections.child(col_albums);
        if see_all_visible(
            filter,
            r.albums_total,
            shown,
            s.search_consumed(2),
            r.albums_total,
        ) {
            sections = sections.child(see_all_button(
                "search-seeall-albums",
                "See all albums".to_string(),
                2,
                t,
            ));
        }
    }
    if (filter == 0 || filter == 4) && !r.playlists.is_empty() {
        let shown = preview_cap(filter, r.playlists.len(), 3);
        let mut col_playlists =
            col()
                .w_full()
                .gap(2.0)
                .child(section_head("Playlists", shown, r.playlists_total, t));
        for p in &r.playlists[..shown] {
            let id = p.id.clone();
            col_playlists = col_playlists.child(
                summary_row(
                    s,
                    &id,
                    pick_image(&p.images, 96),
                    &p.name,
                    &format!("{} tracks", p.track_total()),
                    4.0,
                    t,
                )
                .on_press(move |s: &mut State| s.open_playlist(id.clone())),
            );
        }
        sections = sections.child(col_playlists);
        if see_all_visible(
            filter,
            r.playlists_total,
            shown,
            s.search_consumed(4),
            r.playlists_total,
        ) {
            sections = sections.child(see_all_button(
                "search-seeall-playlists",
                "See all playlists".to_string(),
                4,
                t,
            ));
        }
    }

    // Paging (Show more) only inside a single-type filter; in All view the
    // per-section "See all" buttons above are the way deeper.

    let consumed = s.search_consumed(filter);
    let has_more = search_has_more(
        s.search_results_query == s.search_query,
        s.search_error.is_some(),
        filter,
        consumed,
        r,
    );
    if has_more {
        let mut more = el()
            .key("search-more")
            .role("button")
            .label("Show more results")
            .h(36.0)
            .px(14.0)
            .radius(8.0)
            .fill(t.raised)
            .border(1.0, t.border)
            .self_start()
            .center();
        if s.search_pending {
            more = more.disabled(true).child(
                text("Loading\u{2026}")
                    .font(ty::ROW_TITLE)
                    .color(t.text_secondary),
            );
        } else {
            more = more
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .child(text("Show more results").font(ty::ROW_TITLE).color(t.text))
                .on_press(|s: &mut State| s.show_more_search());
        }
        sections = sections.child(more);
    }

    body.child(sections.scroll_bar_styled(crate::theme::scroll_style(t)))
}

#[cfg(test)]
mod tests {
    use super::{
        TopResult, preview_cap, search_filter_empty, search_has_more, see_all_visible,
        top_result_kind,
    };
    use crate::model::{ArtistSummary, SearchResults, TrackRow};

    fn track(id: &str) -> TrackRow {
        TrackRow {
            id: id.to_string(),
            uri: format!("spotify:track:{id}"),
            title: id.to_string(),
            artist: String::new(),
            album_title: String::new(),
            album_id: String::new(),
            artist_id: String::new(),
            duration_ms: 0,
            images: Vec::new(),
            played_at_label: String::new(),
        }
    }

    fn artist(id: &str) -> ArtistSummary {
        ArtistSummary {
            id: id.to_string(),
            name: id.to_string(),
            images: Vec::new(),
        }
    }

    #[test]
    fn preview_cap_limits_only_all_view() {
        assert_eq!(preview_cap(0, 10, 5), 5);
        assert_eq!(preview_cap(0, 2, 5), 2);
        assert_eq!(preview_cap(0, 0, 5), 0);
        assert_eq!(preview_cap(1, 10, 5), 10);
        assert_eq!(preview_cap(2, 10, 3), 10);
        assert_eq!(preview_cap(4, 0, 3), 0);
    }

    #[test]
    fn top_result_prefers_artist_and_only_applies_to_all_view() {
        let mut results = SearchResults::default();
        assert_eq!(top_result_kind(0, &results), TopResult::None);
        results.tracks.push(track("t1"));
        assert_eq!(top_result_kind(0, &results), TopResult::Track);
        assert_eq!(top_result_kind(1, &results), TopResult::None);
        results.artists.push(artist("a1"));
        assert_eq!(top_result_kind(0, &results), TopResult::Artist);
        assert_eq!(top_result_kind(3, &results), TopResult::None);
    }

    #[test]
    fn see_all_button_visibility_tracks_loaded_and_consumed_edges() {
        // Only All view shows the per-section button.
        assert!(!see_all_visible(1, 10, 1, 0, 10));
        assert!(!see_all_visible(0, 10, 10, 10, 5));
        // More loaded rows than previewed.
        assert!(see_all_visible(0, 10, 5, 10, 10));
        // Loaded rows fit preview but server has more un-fetched pages.
        assert!(see_all_visible(0, 3, 3, 10, 20));
        // Fully consumed and previewed -> hidden.
        assert!(!see_all_visible(0, 3, 3, 20, 20));
        assert!(!see_all_visible(0, 3, 3, 21, 20));
        // Tail edge: total_remaining can be less than shown when top row excluded.
        assert!(see_all_visible(0, 0, 1, 0, 1));
        assert!(see_all_visible(0, u32::MAX, 0, 10, u32::MAX));
    }

    #[test]
    fn search_has_more_enforces_filter_query_and_consumed_edges() {
        let mut results = SearchResults::default();
        assert!(!search_has_more(true, false, 1, 0, &results));
        results.tracks_total = 10;
        results.albums_total = 20;
        results.artists_total = 30;
        results.playlists_total = 40;
        assert!(search_has_more(true, false, 1, 0, &results));
        assert!(search_has_more(true, false, 1, 9, &results));
        assert!(!search_has_more(true, false, 1, 10, &results));
        assert!(!search_has_more(true, false, 1, 11, &results));
        assert!(search_has_more(true, false, 2, 19, &results));
        assert!(search_has_more(true, false, 3, 29, &results));
        assert!(search_has_more(true, false, 4, 39, &results));
        // All/filter-none has no single-type pager.
        assert!(!search_has_more(true, false, 0, 0, &results));
        assert!(!search_has_more(true, false, 5, 0, &results));
        // Stale query or surfaced error suppresses Show more.
        assert!(!search_has_more(false, false, 1, 0, &results));
        assert!(!search_has_more(true, true, 1, 0, &results));
        // Saturated consumed cannot wrap around to "more".
        assert!(search_has_more(
            true,
            false,
            1,
            u32::MAX - 1,
            &SearchResults {
                tracks_total: u32::MAX,
                ..SearchResults::default()
            }
        ));
    }

    #[test]
    fn filter_empty_state_matches_active_type_only() {
        let empty = SearchResults::default();
        assert_eq!(search_filter_empty(0, &empty), None);
        assert_eq!(
            search_filter_empty(1, &empty),
            Some(("No tracks found", "tracks"))
        );
        assert_eq!(
            search_filter_empty(2, &empty),
            Some(("No albums found", "albums"))
        );
        assert_eq!(
            search_filter_empty(3, &empty),
            Some(("No artists found", "artists"))
        );
        assert_eq!(
            search_filter_empty(4, &empty),
            Some(("No playlists found", "playlists"))
        );
        assert_eq!(search_filter_empty(9, &empty), None);

        let with_track = SearchResults {
            tracks: vec![track("t1")],
            ..SearchResults::default()
        };
        assert_eq!(search_filter_empty(1, &with_track), None);
        // Other empty types still report their own empty state.
        assert_eq!(
            search_filter_empty(2, &with_track),
            Some(("No albums found", "albums"))
        );
    }
}
