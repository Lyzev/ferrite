//! Main-area pages: Liked Songs, Playlists, Albums, Artists, Search, Detail, Settings.
//! Track lists go through tracklist.rs; summary lists (playlists/albums/artists) are
//! virtualized here with the same visible-rows pagination/art warming.

use crate::model::pick_image;
use crate::state::{ListKind, State};
use crate::theme::{Theme, ty};
use crate::tracklist;
use crate::widgets;
use rune::{El, GrowthSpec, ScrollSpec, col, el, icon, row, text};
use rune_kit::ScrollBar as _;

pub(crate) fn header(title: &str, meta: String, t: &Theme) -> El {
    let mut out = col()
        .gap(4.0)
        .child(text(title).font(ty::PAGE_TITLE).color(t.text));
    if !meta.is_empty() {
        out = out.child(text(meta).font(ty::BODY).color(t.text_secondary));
    }
    out
}

fn loading_or_empty(s_loading: bool, title: &str, body: &str, t: &Theme) -> El {
    if s_loading {
        text("Loading…").font(ty::BODY).color(t.text_secondary)
    } else {
        widgets::empty_state(title, body, t)
    }
}

pub(crate) fn summary_row(
    s: &State,
    key: &str,
    art_url: Option<String>,
    name: &str,
    sub: &str,
    radius: f32,
    t: &Theme,
) -> El {
    row()
        .key(key.to_string())
        .role("button")
        .label(name.to_string())
        .focusable(true)
        .w_full()
        .h(56.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .radius(6.0)
        .hover(t.hover)
        .child(widgets::art_el(s, art_url.as_deref(), 44.0, radius, t))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name.to_string())
                        .font(ty::ROW_TITLE)
                        .color(t.text)
                        .single_line()
                        .truncate(),
                )
                .child(
                    text(sub.to_string())
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary)
                        .single_line()
                        .truncate(),
                ),
        )
}

pub(crate) fn virtual_list(
    s: &State,
    kind: ListKind,
    keys: Vec<String>,
    t: &Theme,
    scroll_key: &'static str,
    build: impl Fn(&State, usize) -> El + 'static,
) -> El {
    let rows = col()
        .key("rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            keys.len(),
            56.0,
            move |_s: &State, i| std::borrow::Cow::Owned(keys[i].clone()),
            build,
        )
        .virtual_rows_version(s.version)
        .virtual_row_heights_version(s.version)
        .virtual_overscan(0.5, 0.25)
        .on_visible_rows(move |s: &mut State, range| s.on_visible_list(kind, range));
    col()
        .key(scroll_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(rows)
        .scroll_bar_styled(crate::theme::scroll_style(t))
}

pub fn liked_page(s: &State, t: &Theme) -> El {
    let query = s.liked_filter_input.text.trim().to_lowercase();
    let (filtered_base, filtered_indices, filtered_count) = if query.is_empty() {
        let snap = s.liked_snapshot();
        let n = snap.len();
        (snap, None, n)
    } else {
        let idx = s.liked_filtered_indices(&query);
        let n = idx.len();
        (s.liked_snapshot(), Some(idx), n)
    };
    let meta = if query.is_empty() {
        if s.liked_total == 1 {
            "1 song".to_string()
        } else {
            format!("{} songs", s.liked_total)
        }
    } else if s.liked_server_offset < s.liked_raw_total && (s.liked_load_all || s.liked_loading) {
        format!(
            "{} matches in {} loaded of {} \u{00b7} loading rest\u{2026}",
            filtered_count,
            s.liked.len(),
            s.liked_total
        )
    } else if s.liked_server_offset < s.liked_raw_total {
        format!(
            "{} matches in {} loaded of {}",
            filtered_count,
            s.liked.len(),
            s.liked_total
        )
    } else {
        format!("{} of {} songs", filtered_count, s.liked_total)
    };
    let query_display = s.liked_filter_input.text.trim().to_string();
    let filter_field = if query.is_empty() {
        el().size(32.0, 32.0)
    } else {
        widgets::icon_btn(&crate::icons::X, "Clear filter", 32.0, t, false)
            .key("liked-filter-clear")
            .on_press(|s: &mut State| {
                s.liked_filter_input = rune::TextEdit::new("");
                s.liked_load_all = false;
                s.version += 1;
            })
    };
    let play_btn = crate::detail::context_play_button(
        s,
        t,
        s.liked_context_uri(),
        s.liked.is_empty(),
        "Play Liked Songs",
    );
    let header = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(20.0)
        .center_y()
        .child(
            el().size(88.0, 88.0)
                .radius(8.0)
                .fill(t.accent)
                .center()
                .child(icon(&crate::icons::HEART, 44.0).color(t.accent_ink)),
        )
        .child(
            col()
                .gap(4.0)
                .child(text("Liked Songs").font(ty::PAGE_TITLE).color(t.text))
                .child(text(meta).font(ty::BODY).color(t.text_secondary))
                .child(el().h(8.0))
                .child(play_btn),
        )
        .child(el().grow(1.0));
    let mut header = header;
    if !s.liked.is_empty() {
        header = header.child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    rune::text_input(&s.liked_filter_input, ty::BODY)
                        .key("liked-filter")
                        .label("Filter liked songs")
                        .single_line()
                        .placeholder("Filter by title, artist, or album", t.text_faint)
                        .color(t.text)
                        .w(260.0)
                        .h(38.0)
                        .padding(10.0)
                        .radius(8.0)
                        .fill(t.raised)
                        .border(1.0, t.border)
                        .on_edit(|s: &mut State| &mut s.liked_filter_input)
                        .on_input_change(|s: &mut State, _tx| s.on_liked_filter_change()),
                )
                .child(filter_field),
        );
    }
    let mut body = col()
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(16.0)
        .child(row().child(header).child(el().w(8.0)));
    if !query.is_empty()
        && filtered_count != 0
        && s.liked_server_offset < s.liked_raw_total
        && !s.liked_loading
        && !s.liked_load_all
        && !s.liked.is_empty()
    {
        body = body.child(
            el().key("liked-load-rest-nonempty")
                .role("button")
                .label("Load remaining liked songs")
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
                .child(text("Load rest").font(ty::ROW_TITLE).color(t.text))
                .on_press(|s: &mut State| {
                    s.liked_load_all = true;
                    if !s.liked_loading {
                        s.fetch_liked(s.liked_server_offset);
                    }
                }),
        );
    }
    if s.liked.is_empty() {
        body = body.child(loading_or_empty(
            s.liked_loading,
            "No liked songs yet",
            "Tap the heart on any track to save it here.",
            t,
        ));
    } else if !query.is_empty() && filtered_count == 0 && s.liked_server_offset < s.liked_raw_total
    {
        if s.liked_load_all || s.liked_loading {
            body = body.child(
                text("No matches in loaded songs \u{00b7} loading rest\u{2026}")
                    .font(ty::BODY)
                    .color(t.text_secondary),
            );
        } else {
            body = body
                .child(tracklist::column_header(t, true))
                .child(widgets::empty_block(
                    "No matches in loaded songs",
                    &format!(
                        "Nothing matched in {} loaded of {} \u{2014} the rest may still match.",
                        s.liked.len(),
                        s.liked_total
                    ),
                    t,
                ))
                .child(
                    el().key("liked-load-rest")
                        .role("button")
                        .label("Load remaining liked songs")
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
                        .child(text("Load rest").font(ty::ROW_TITLE).color(t.text))
                        .on_press(|s: &mut State| {
                            s.liked_load_all = true;
                            if !s.liked_loading {
                                s.fetch_liked(s.liked_server_offset);
                            }
                        }),
                );
        }
    } else if !query.is_empty() && filtered_count == 0 {
        body = body
            .child(tracklist::column_header(t, true))
            .child(widgets::empty_block(
                "No matches",
                &format!("Nothing in your liked songs matches \u{201c}{query_display}\u{201d}."),
                t,
            ))
            .child(
                el().key("liked-filter-reset")
                    .role("button")
                    .label("Clear filter")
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
                    .child(text("Clear filter").font(ty::ROW_TITLE).color(t.text))
                    .on_press(|s: &mut State| {
                        s.liked_filter_input = rune::TextEdit::new("");
                        s.liked_load_all = false;
                        s.version += 1;
                    }),
            );
    } else {
        let ctx = s.liked_context_uri();
        body = body
            .child(tracklist::column_header(t, true))
            .child(tracklist::tracklist(
                s,
                ListKind::Liked,
                &filtered_base,
                filtered_indices.as_ref(),
                &ctx,
                t,
                true,
            ));
    }
    body
}

fn playlist_row(
    s: &State,
    id: &str,
    art_url: Option<String>,
    name: &str,
    sub: &str,
    pinned: bool,
    t: &Theme,
) -> El {
    let open_id = id.to_string();
    let pin_id = id.to_string();
    let open = row()
        .key(format!("playlist-open-{id}"))
        .role("button")
        .label(name.to_string())
        .focusable(true)
        .focus_ring(2.0, 2.0, t.accent)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .pl(4.0)
        .gap(12.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .child(widgets::art_el(s, art_url.as_deref(), 44.0, 4.0, t))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name.to_string())
                        .font(ty::ROW_TITLE)
                        .color(t.text)
                        .single_line()
                        .truncate(),
                )
                .child(
                    text(sub.to_string())
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary)
                        .single_line()
                        .truncate(),
                ),
        )
        .on_press(move |s: &mut State| s.open_playlist(open_id.clone()));
    let pin = widgets::icon_btn_state(
        if pinned {
            &crate::icons::PIN_FILLED
        } else {
            &crate::icons::PIN
        },
        if pinned {
            "Unpin playlist"
        } else {
            "Pin playlist"
        },
        32.0,
        t,
        pinned,
        false,
    )
    .key(format!("playlist-pin-{id}"))
    .on_press(move |s: &mut State| s.toggle_playlist_pin(&pin_id));
    row()
        .key(id.to_string())
        .w_full()
        .h(56.0)
        .px(8.0)
        .radius(6.0)
        .hover(t.hover)
        .center_y()
        .child(open)
        .child(pin)
}

pub fn playlists_page(s: &State, t: &Theme) -> El {
    let body = col().w_full().h_full().padding(24.0).gap(16.0).child(
        row()
            .child(header(
                "Playlists",
                format!("{} playlists", s.playlists_total),
                t,
            ))
            .child(el().grow(1.0))
            .child(
                el().key("new-playlist")
                    .role("button")
                    .label("New playlist")
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .size(36.0, 36.0)
                    .radius(18.0)
                    .fill(t.accent)
                    .center()
                    .child(icon(&crate::icons::PLUS, 20.0).color(t.accent_ink))
                    .on_press(|s: &mut State, tx: &mut rune::Tx| {
                        // Instant mount: skip the dialog's presence fade.
                        tx.instant();
                        s.pending_add_uri = None;
                        s.new_playlist_name = rune::TextEdit::new("");
                        s.create_playlist_error = None;
                        s.show_create_playlist = true;
                    }),
            ),
    );
    if s.playlists.is_empty() {
        body.child(loading_or_empty(
            s.playlists_loading,
            "No playlists",
            "Playlists you create or follow will show up here.",
            t,
        ))
    } else {
        let order = s.ordered_playlist_indices();
        let keys: Vec<String> = order.iter().map(|&i| s.playlists[i].id.clone()).collect();
        let theme = *t;
        body.child(virtual_list(
            s,
            ListKind::Playlists,
            keys,
            t,
            "playlists-scroll",
            move |s: &State, i| {
                let p = &s.playlists[order[i]];
                let sub = format!("{} • {} tracks", p.owner.display_name, p.track_total());
                playlist_row(
                    s,
                    &p.id,
                    pick_image(&p.images, 96),
                    &p.name,
                    &sub,
                    s.is_playlist_pinned(&p.id),
                    &theme,
                )
            },
        ))
    }
}

pub fn albums_page(s: &State, t: &Theme) -> El {
    let body = col()
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(16.0)
        .child(header("Albums", format!("{} albums", s.albums_total), t));
    if s.albums.is_empty() {
        body.child(loading_or_empty(
            s.albums_loading,
            "No saved albums",
            "Albums you save will show up here.",
            t,
        ))
    } else {
        let keys: Vec<String> = s.albums.iter().map(|a| a.id.clone()).collect();
        let theme = *t;
        body.child(virtual_list(
            s,
            ListKind::Albums,
            keys,
            t,
            "albums-scroll",
            move |s: &State, i| {
                let a = &s.albums[i];
                let id = a.id.clone();
                let sub = format!("{} • {} • {} tracks", a.year(), a.artist(), a.total_tracks);
                summary_row(
                    s,
                    &a.id,
                    pick_image(&a.images, 96),
                    &a.name,
                    &sub,
                    4.0,
                    &theme,
                )
                .on_press(move |s: &mut State| s.open_album(id.clone()))
            },
        ))
    }
}

pub fn artists_page(s: &State, t: &Theme) -> El {
    let body = col()
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(16.0)
        .child(header("Artists", format!("{} artists", s.artists_total), t));
    if s.artists.is_empty() {
        body.child(loading_or_empty(
            s.artists_loading,
            "No followed artists",
            "Artists you follow will show up here.",
            t,
        ))
    } else {
        let keys: Vec<String> = s.artists.iter().map(|a| a.id.clone()).collect();
        let theme = *t;
        body.child(virtual_list(
            s,
            ListKind::Artists,
            keys,
            t,
            "artists-scroll",
            move |s: &State, i| {
                let a = &s.artists[i];
                let id = a.id.clone();
                summary_row(
                    s,
                    &a.id,
                    pick_image(&a.images, 96),
                    &a.name,
                    "Artist",
                    22.0,
                    &theme,
                )
                .on_press(move |s: &mut State| s.open_artist(id.clone()))
            },
        ))
    }
}

fn show_more_button(
    label: &str,
    key: &'static str,
    t: &Theme,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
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
        .on_press(on_press)
}

fn reconnect_button(t: &Theme) -> El {
    el().key("home-reconnect")
        .role("button")
        .label("Reconnect Spotify")
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .h(34.0)
        .px(12.0)
        .radius(8.0)
        .fill(t.accent)
        .self_start()
        .center()
        .cursor(rune::Cursor::Pointer)
        .hover(t.accent)
        .child(
            text("Reconnect Spotify")
                .font(ty::ROW_TITLE)
                .color(t.accent_ink),
        )
        .on_press(|s: &mut State, tx: &mut rune::Tx| s.reconnect_spotify(tx))
}

pub fn home_page(s: &State, t: &Theme) -> El {
    let all_empty =
        s.home_recent.is_empty() && s.home_top_tracks.is_empty() && s.home_top_artists.is_empty();
    if all_empty {
        let mut body = col()
            .w_full()
            .h_full()
            .padding(24.0)
            .gap(16.0)
            .child(header("Home", String::new(), t));
        if s.home_loading {
            body = body.child(
                text("Loading\u{2026}")
                    .font(ty::BODY)
                    .color(t.text_secondary),
            );
        } else if s.home_recent_failed || s.home_top_failed || s.home_artists_failed {
            let detail = s.home_error.clone().unwrap_or_else(|| {
                "Spotify didn't answer. Check your connection and try again.".to_string()
            });
            body = body
                .child(widgets::empty_block("Couldn't load Home", &detail, t))
                .child(
                    row()
                        .gap(8.0)
                        .child(show_more_button(
                            "Retry",
                            "home-retry",
                            t,
                            |s: &mut State| {
                                s.home_recent_tried = false;
                                s.home_top_tried = false;
                                s.home_artists_tried = false;
                                s.ensure_home();
                            },
                        ))
                        .child(reconnect_button(t)),
                );
        } else {
            body = body.child(widgets::empty_state(
                "Nothing here yet",
                "Play something and it will show up here.",
                t,
            ));
        }
        return body;
    }
    let mut sections = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(24.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    // Recently played (times on the rows), capped at 5 until expanded.
    if s.home_recent.is_empty() {
        sections = sections.child(text("Recently played").font(ty::SECTION).color(t.text));
        if s.home_recent_failed {
            sections = sections
                .child(
                    text("Couldn't load your recent plays.")
                        .font(ty::BODY)
                        .color(t.danger),
                )
                .child(show_more_button(
                    "Retry",
                    "home-recent-retry",
                    t,
                    |s: &mut State| {
                        s.home_recent_tried = false;
                        s.ensure_home();
                    },
                ));
        } else {
            sections = sections.child(
                text("No recent plays yet \u{2014} play something and it lands here.")
                    .font(ty::ROW_SECONDARY)
                    .color(t.text_secondary),
            );
        }
    } else {
        let shown = if s.home_recent_expanded {
            s.home_recent.len()
        } else {
            s.home_recent.len().min(5)
        };
        sections = sections
            .child(text("Recently played").font(ty::SECTION).color(t.text))
            .child(tracklist::simple_rows(
                s,
                &s.home_recent[..shown].iter().collect::<Vec<_>>(),
                crate::playback::CONTEXT_HOME_RECENT,
                t,
                true,
                false,
                "home-recent",
            ));
        if s.home_recent.len() > 5 {
            sections = sections.child(show_more_button(
                if s.home_recent_expanded {
                    "Show less"
                } else {
                    "Show all"
                },
                "home-recent-toggle",
                t,
                |s: &mut State| s.home_recent_expanded = !s.home_recent_expanded,
            ));
        }
    }
    // Top artists next (compact, first 6) — they're the section users act on.
    if s.home_top_artists.is_empty() {
        sections = sections.child(text("Your top artists").font(ty::SECTION).color(t.text));
        if s.home_artists_failed {
            sections = sections
                .child(
                    text("Couldn't load your top artists.")
                        .font(ty::BODY)
                        .color(t.danger),
                )
                .child(show_more_button(
                    "Retry",
                    "home-artists-retry",
                    t,
                    |s: &mut State| {
                        s.home_artists_tried = false;
                        s.ensure_home();
                    },
                ));
        } else {
            sections = sections.child(
                text("No top artists yet.")
                    .font(ty::ROW_SECONDARY)
                    .color(t.text_secondary),
            );
        }
    } else {
        let shown = if s.home_artists_expanded {
            s.home_top_artists.len()
        } else {
            s.home_top_artists.len().min(6)
        };
        let mut artists = col()
            .w_full()
            .gap(2.0)
            .child(text("Your top artists").font(ty::SECTION).color(t.text));
        for a in &s.home_top_artists[..shown] {
            let id = a.id.clone();
            artists = artists.child(
                summary_row(s, &a.id, pick_image(&a.images, 96), &a.name, "", 22.0, t)
                    .on_press(move |s: &mut State| s.open_artist(id.clone())),
            );
        }
        sections = sections.child(artists);
        if s.home_top_artists.len() > 6 {
            sections = sections.child(show_more_button(
                if s.home_artists_expanded {
                    "Show less"
                } else {
                    "Show all"
                },
                "home-artists-toggle",
                t,
                |s: &mut State| s.home_artists_expanded = !s.home_artists_expanded,
            ));
        }
    }
    // Top tracks last, labelled with their range.
    if s.home_top_tracks.is_empty() {
        sections = sections.child(text("Your top tracks").font(ty::SECTION).color(t.text));
        if s.home_top_failed {
            sections = sections
                .child(
                    text("Couldn't load your top tracks.")
                        .font(ty::BODY)
                        .color(t.danger),
                )
                .child(show_more_button(
                    "Retry",
                    "home-top-retry",
                    t,
                    |s: &mut State| {
                        s.home_top_tried = false;
                        s.ensure_home();
                    },
                ));
        } else {
            sections = sections.child(
                text("No top tracks yet.")
                    .font(ty::ROW_SECONDARY)
                    .color(t.text_secondary),
            );
        }
    } else {
        let shown = if s.home_top_expanded {
            s.home_top_tracks.len()
        } else {
            s.home_top_tracks.len().min(5)
        };
        sections = sections
            .child(
                col()
                    .gap(2.0)
                    .child(text("Your top tracks").font(ty::SECTION).color(t.text))
                    .child(
                        text("Most played \u{00b7} last 6 months")
                            .font(ty::ROW_SECONDARY)
                            .color(t.text_secondary),
                    ),
            )
            .child(tracklist::simple_rows(
                s,
                &s.home_top_tracks[..shown].iter().collect::<Vec<_>>(),
                crate::playback::CONTEXT_HOME_TOP_TRACKS,
                t,
                true,
                true,
                "home-top",
            ));
        if s.home_top_tracks.len() > 5 {
            sections = sections.child(show_more_button(
                if s.home_top_expanded {
                    "Show less"
                } else {
                    "Show all"
                },
                "home-top-toggle",
                t,
                |s: &mut State| s.home_top_expanded = !s.home_top_expanded,
            ));
        }
    }
    col()
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(16.0)
        .child(header("Home", String::new(), t))
        .child(sections.scroll_bar_styled(crate::theme::scroll_style(t)))
}
