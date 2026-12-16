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
                    .on_press(|s: &mut State| s.on_search_edit()),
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
                        .on_press(|s: &mut State| {
                            s.search_error = None;
                            if s.search_failed_append {
                                s.search_failed_append = false;
                                s.show_more_search();
                            } else {
                                s.on_search_edit();
                            }
                        }),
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

    let filter_empty = match filter {
        1 => r.tracks.is_empty(),
        2 => r.albums.is_empty(),
        3 => r.artists.is_empty(),
        4 => r.playlists.is_empty(),
        _ => false,
    };
    if filter_empty {
        let (title, label) = match filter {
            1 => ("No tracks found", "tracks"),
            2 => ("No albums found", "albums"),
            3 => ("No artists found", "artists"),
            _ => ("No playlists found", "playlists"),
        };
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
    let cap = |total_len: usize, preview: usize| {
        if filter == 0 {
            total_len.min(preview)
        } else {
            total_len
        }
    };
    // The Top result item is excluded from its own section below (no duplicates).
    let top_is_artist = filter == 0 && !r.artists.is_empty();
    let top_is_track = filter == 0 && !top_is_artist && !r.tracks.is_empty();
    // Server-consumed basis: loaded.len() loses null-dropped rows, so comparing
    // totals to it loops forever at the tail. Consumed = offset + page limit (10).
    let consumed = s.search_offset + 10;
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
        let shown = cap(remaining, 5);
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
        if filter == 0 && (total_remaining > shown as u32 || consumed < r.tracks_total) {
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
        let shown = cap(remaining, 3);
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
        if filter == 0 && (total_remaining > shown as u32 || consumed < r.artists_total) {
            sections = sections.child(see_all_button(
                "search-seeall-artists",
                "See all artists".to_string(),
                3,
                t,
            ));
        }
    }
    if (filter == 0 || filter == 2) && !r.albums.is_empty() {
        let shown = cap(r.albums.len(), 3);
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
        if filter == 0 && (r.albums_total > shown as u32 || consumed < r.albums_total) {
            sections = sections.child(see_all_button(
                "search-seeall-albums",
                "See all albums".to_string(),
                2,
                t,
            ));
        }
    }
    if (filter == 0 || filter == 4) && !r.playlists.is_empty() {
        let shown = cap(r.playlists.len(), 3);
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
        if filter == 0 && (r.playlists_total > shown as u32 || consumed < r.playlists_total) {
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

    let has_more = s.search_results_query == s.search_query
        && s.search_error.is_none()
        && match filter {
            1 => consumed < r.tracks_total,
            2 => consumed < r.albums_total,
            3 => consumed < r.artists_total,
            4 => consumed < r.playlists_total,
            _ => false,
        };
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
