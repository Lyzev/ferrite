//! Virtualized track rows: only visible rows build, art/pagination are driven by
//! `on_visible_rows`, and double-click plays the row's context at that track.

use crate::icons;
use crate::model::{TrackRow, fmt_duration, fmt_streams};
use crate::state::{Detail, ListKind, Page, State, TrackMenu};
use crate::theme::{Theme, ty};
use rune::{El, GrowthSpec, ScrollSpec, col, el, icon, row, text};
use rune_kit::ScrollBar as _;

pub fn column_header(t: &Theme, show_album: bool, show_streams: bool) -> El {
    row()
        .key("column-header")
        .w_full()
        .h(30.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .child(
            el().w(36.0)
                .center()
                .child(text("#").font(ty::LABEL_CAPS).color(t.text_faint)),
        )
        .child(el().w(40.0))
        .child(
            text("Title")
                .font(ty::LABEL_CAPS)
                .color(t.text_faint)
                .grow(2.0)
                .min_w(0.0)
                .single_line()
                .truncate(),
        )
        .child(if show_album {
            text("Album")
                .font(ty::LABEL_CAPS)
                .color(t.text_faint)
                .grow(1.0)
                .min_w(120.0)
                .single_line()
                .truncate()
        } else {
            el()
        })
        .child(if show_streams {
            row().w(110.0).justify_end().child(
                text("Streams")
                    .font(ty::LABEL_CAPS)
                    .color(t.text_faint)
                    .single_line(),
            )
        } else {
            el()
        })
        .child(el().w(32.0))
        .child(el().w(32.0))
        .child(
            row()
                .w(44.0)
                .h(30.0)
                .justify_end()
                .pr(5.0)
                .center_y()
                .help("Duration")
                .child(icon(&icons::CLOCK, 14.0).color(t.text_faint)),
        )
}

#[allow(clippy::too_many_arguments)]
pub fn tracklist(
    s: &State,
    kind: ListKind,
    tracks: &std::sync::Arc<[TrackRow]>,
    indices: Option<&std::sync::Arc<[u32]>>,
    context_uri: &str,
    t: &Theme,
    show_album: bool,
    show_streams: bool,
) -> El {
    let key = match kind {
        ListKind::Liked => "liked-scroll",
        ListKind::DetailTracks => "detail-scroll",
        _ => "list-scroll",
    };
    let context = context_uri.to_string();
    let playing_id = s.playback.track().map(|t| t.id.clone());
    let theme = *t;
    // Rows come from the caller's slice (e.g. filtered Liked Songs), not from State,
    // so filtering/pagination views control exactly what is shown.
    // Caller-owned snapshot (State-cached): cloning the Arc is refcount-only,
    // so per-frame rebuilds don't re-clone every row's strings. When indices
    // are given (filtered Liked), rows resolve through them into the base.
    let owned = tracks.clone();
    let idx_owned = indices.cloned();
    let rows = col()
        .key("rows")
        .w_full()
        .growth(GrowthSpec::default())
        .role("listbox")
        .focus_group()
        .focus_follows()
        .virtual_rows(
            idx_owned
                .as_ref()
                .map_or_else(|| owned.len(), |idx| idx.len()),
            56.0,
            {
                let owned = owned.clone();
                let idx_owned = idx_owned.clone();
                move |_s: &State, i| {
                    let tr = match &idx_owned {
                        Some(idx) => &owned[idx[i] as usize],
                        None => &owned[i],
                    };
                    std::borrow::Cow::Owned(format!("{}#{i}", tr.id))
                }
            },
            {
                let owned = owned.clone();
                let idx_owned = idx_owned.clone();
                let scope = key.to_string();
                move |s: &State, i| {
                    let tr = match &idx_owned {
                        Some(idx) => &owned[idx[i] as usize],
                        None => &owned[i],
                    };
                    track_row(
                        s,
                        tr,
                        i,
                        &context,
                        playing_id.as_deref(),
                        &theme,
                        show_album,
                        show_streams,
                        true,
                        &scope,
                    )
                }
            },
        )
        .virtual_rows_version(s.version)
        .virtual_row_heights_version(s.version)
        .virtual_overscan(0.5, 0.25)
        .on_visible_rows(move |s: &mut State, range| s.on_visible_list(kind, range));
    col()
        .key(key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(rows)
        .scroll_bar_styled(crate::theme::scroll_style(t))
}

/// Non-virtual column of rows (search results are capped at 10 — virtualization never
/// pays for itself there, and nested scroll regions fight flex layout).
#[allow(clippy::too_many_arguments)]
pub fn simple_rows(
    s: &State,
    tracks: &[TrackRow],
    context_uri: &str,
    t: &Theme,
    show_album: bool,
    show_streams: bool,
    show_number: bool,
    scope: &str,
) -> El {
    let playing_id = s.playback.track().map(|track| track.id.clone());
    let mut out = col()
        .key(scope)
        .w_full()
        .role("listbox")
        .focus_group()
        .focus_follows();
    for (i, tr) in tracks.iter().enumerate() {
        out = out.child(track_row(
            s,
            tr,
            i,
            context_uri,
            playing_id.as_deref(),
            t,
            show_album,
            show_streams,
            show_number,
            scope,
        ));
    }
    out
}

/// Compact rows for an artist's public top songs: rank, art, title/artist, and
/// lifetime stream count. Ten rows at most, so no virtualization is needed.
pub fn top_song_rows(
    s: &State,
    tracks: &[TrackRow],
    context_uri: &str,
    t: &Theme,
    scope: &str,
) -> El {
    let playing_id = s.playback.track().map(|track| track.id.clone());
    let show_streams = tracks.iter().any(|track| track.streams.is_some());
    let mut out = col()
        .key(scope.to_string())
        .w_full()
        .role("listbox")
        .focus_group()
        .focus_follows();
    for (i, tr) in tracks.iter().enumerate() {
        out = out.child(top_song_row(
            s,
            tr,
            i,
            context_uri,
            playing_id.as_deref(),
            t,
            show_streams,
            scope,
        ));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn top_song_row(
    s: &State,
    tr: &TrackRow,
    index: usize,
    context_uri: &str,
    playing_id: Option<&str>,
    t: &Theme,
    show_streams: bool,
    scope: &str,
) -> El {
    let is_current = playing_id == Some(tr.id.as_str());
    let actually_playing = s.playback.is_playing();
    let is_selected = s
        .selected_id
        .as_ref()
        .is_some_and(|(sc, id)| sc == scope && id == &tr.id);
    let is_hovered = s
        .hovered_id
        .as_ref()
        .is_some_and(|(sc, id)| sc == scope && id == &tr.id);
    let is_focused = s
        .focused_row
        .as_ref()
        .is_some_and(|f| f.scope == scope && f.id == tr.id);
    let id = tr.id.clone();
    let uri = tr.uri.clone();
    let title = tr.title.clone();
    let artist = tr.artist.clone();
    let ctx = context_uri.to_string();
    let scope_owned = scope.to_string();
    let streams_text = if show_streams {
        tr.streams
            .map(fmt_streams)
            .unwrap_or_else(|| "\u{2014}".to_string())
    } else {
        String::new()
    };
    let streams_some = tr.streams.is_some();
    let art_url = tr.art(64);
    let art = art_url.as_deref().and_then(|u| s.art.image(u).cloned());
    let row_fill = if is_current {
        t.selected
    } else if is_selected {
        t.row_selected
    } else if is_focused {
        t.hover
    } else {
        rune::Color::TRANSPARENT
    };
    let row_hover = if is_current {
        t.selected_hover
    } else if is_selected {
        t.row_selected
    } else {
        t.hover
    };
    let active = is_hovered || is_selected || is_focused || is_current;
    let rank: El = if is_current && actually_playing {
        icon(&icons::PAUSE, 14.0).color(t.accent)
    } else if is_current {
        icon(&icons::PLAY, 14.0).color(t.accent)
    } else if active {
        icon(&icons::PLAY, 14.0).color(t.text)
    } else {
        text((index + 1).to_string())
            .font(ty::TIME.features(crate::theme::TIME_FEATURES))
            .color(t.text_faint)
    };
    let mut art_el = el()
        .size(40.0, 40.0)
        .radius(4.0)
        .clip_rounded(4.0)
        .fill(t.art_placeholder)
        .center();
    art_el = match &art {
        Some(img) => art_el.pixels_fit(img.pixels(), rune::SurfaceFit::Fill),
        None => art_el.child(icon(&icons::MUSIC, 18.0).color(t.text_faint)),
    };
    let streams_el: El = if show_streams {
        row()
            .w(110.0)
            .justify_end()
            .help(format!("{streams_text} streams on Spotify"))
            .child(
                text(streams_text.clone())
                    .font(ty::ROW_SECONDARY.features(crate::theme::TIME_FEATURES))
                    .color(if streams_some {
                        t.text_secondary
                    } else {
                        t.text_faint
                    })
                    .single_line(),
            )
    } else {
        el()
    };
    let menu_track = tr.clone();
    let menu_ctx = ctx.clone();
    let row_label = if streams_some {
        format!("{title} — {artist} — {streams_text} streams")
    } else {
        format!("{title} — {artist}")
    };
    row()
        .key(format!("top-song-{}", tr.id))
        .role("option")
        .label(row_label)
        .checked(is_current)
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .h(56.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .fill(row_fill)
        .hover(row_hover)
        .focus_ring(2.0, 2.0, t.accent)
        .on_press({
            let id = id.clone();
            let ctx = ctx.clone();
            let uri = uri.clone();
            let scope = scope_owned.clone();
            move |s: &mut State, tx: &mut rune::Tx| {
                if tx.press_clicks() > 1 || tx.key_repeat() {
                    return;
                }
                if is_current {
                    s.toggle_play();
                } else {
                    s.selected_id = Some((scope.clone(), id.clone()));
                    s.play_track_in_context(&ctx, &uri);
                }
            }
        })
        .on_double_press(|_s: &mut State| {})
        .on_secondary_press({
            let menu_track = menu_track.clone();
            let menu_ctx = menu_ctx.clone();
            move |s: &mut State, press: rune::PointerPress, _tx| {
                open_track_menu(s, &menu_track, press, &menu_ctx, None);
            }
        })
        .on_hover_change({
            let id = id.clone();
            let scope = scope_owned.clone();
            move |s: &mut State, inside, _tx| {
                if inside {
                    s.hovered_id = Some((scope.clone(), id.clone()));
                } else if s
                    .hovered_id
                    .as_ref()
                    .is_some_and(|(sc, hid)| sc == &scope && hid == &id)
                {
                    s.hovered_id = None;
                }
            }
        })
        .on_focus_within_change({
            let id = id.clone();
            let uri = uri.clone();
            let ctx = ctx.clone();
            let scope = scope_owned.clone();
            move |s: &mut State, focused, _tx| {
                if focused {
                    s.focused_row = Some(crate::state::FocusedRow {
                        id: id.clone(),
                        uri: uri.clone(),
                        context_uri: ctx.clone(),
                        scope: scope.clone(),
                    });
                } else if s
                    .focused_row
                    .as_ref()
                    .is_some_and(|f| f.scope == scope && f.id == id)
                {
                    s.focused_row = None;
                }
            }
        })
        .child(el().w(26.0).center().child(rank))
        .child(art_el)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(title)
                        .font(ty::TRACK_TITLE)
                        .color(if is_current { t.accent } else { t.text })
                        .single_line()
                        .truncate(),
                )
                .child(
                    text(artist)
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary)
                        .single_line()
                        .truncate(),
                ),
        )
        .child(streams_el)
}

fn open_track_menu(
    s: &mut State,
    track: &TrackRow,
    press: rune::PointerPress,
    context_uri: &str,
    playlist_id: Option<&str>,
) {
    s.ensure_playlists();
    s.context_menu = Some(TrackMenu {
        track: track.clone(),
        press,
        context_uri: context_uri.to_string(),
        playlist_id: playlist_id.map(str::to_string),
        add_playlist_open: false,
    });
}

#[allow(clippy::too_many_arguments)]
fn track_row(
    s: &State,
    tr: &TrackRow,
    index: usize,
    context_uri: &str,
    playing_id: Option<&str>,
    t: &Theme,
    show_album: bool,
    show_streams: bool,
    show_number: bool,
    scope: &str,
) -> El {
    let is_current = playing_id == Some(tr.id.as_str());
    let actually_playing = s.playback.is_playing();
    let is_selected = s
        .selected_id
        .as_ref()
        .is_some_and(|(sc, id)| sc == scope && id == &tr.id);
    let is_hovered = s
        .hovered_id
        .as_ref()
        .is_some_and(|(sc, id)| sc == scope && id == &tr.id);
    let artist_hover_key = format!("{scope}|{}#{index}|artist", tr.id);
    let album_hover_key = format!("{scope}|{}#{index}|album", tr.id);
    let artist_hovered = s.hovered_link.as_deref() == Some(artist_hover_key.as_str());
    let album_hovered = s.hovered_link.as_deref() == Some(album_hover_key.as_str());
    let is_focused = s
        .focused_row
        .as_ref()
        .is_some_and(|f| f.scope == scope && f.id == tr.id);
    let liked: Option<bool> = s.is_liked(&tr.uri);
    // Owned captures only: memo closures must not borrow State.
    let id = tr.id.clone();
    let uri = tr.uri.clone();
    let title = tr.title.clone();
    let artist = tr.artist.clone();
    let played_label = tr.played_at_label.clone();
    let artist_id = tr.artist_id.clone();
    let album_title = tr.album_title.clone();
    let album_id = tr.album_id.clone();
    let duration = fmt_duration(tr.duration_ms);
    let streams_text = if show_streams {
        tr.streams
            .map(fmt_streams)
            .unwrap_or_else(|| "\u{2014}".to_string())
    } else {
        String::new()
    };
    let art_url = tr.art(64);
    let art = art_url.as_deref().and_then(|u| s.art.image(u).cloned());
    let art_ready = art.is_some();
    let ctx = context_uri.to_string();
    let like_uri = tr.uri.clone();
    let theme = *t;
    let menu_track = tr.clone();
    let menu_ctx = context_uri.to_string();
    // A cached Detail from a previous page must not leak its playlist
    // identity into row menus when the row is rendered in another context.
    let menu_playlist = if s.page == Page::Detail {
        match &s.detail {
            Some(Detail::Playlist { id, .. }) => Some(id.clone()),
            _ => None,
        }
    } else {
        None
    };
    let show_heart = liked == Some(true) || is_hovered || is_selected || is_focused || is_current;
    let heart_active = is_hovered || is_selected || is_focused || is_current;
    let scope_owned = scope.to_string();
    let art_url = art_url.unwrap_or_default();
    // The version must cover EVERYTHING the closure captures -- index, strings,
    // context/scope, theme -- or rows silently go stale (renumbering after a
    // filter, old context closures after a detail hop, old palette on theme switch).
    // (std tuples cap Hash at 12 elements, hence the nested pair.)
    rune::memo(
        format!("{scope}|{}#{index}", tr.id),
        (
            (
                liked,
                is_current,
                actually_playing,
                is_selected,
                is_hovered,
                is_focused,
                art_ready,
                index,
                show_number,
                show_album,
                ctx.clone(),
                menu_playlist.clone(),
            ),
            (
                t.dark,
                title.clone(),
                artist.clone(),
                played_label.clone(),
                artist_id.clone(),
                album_title.clone(),
                album_id.clone(),
                artist_hovered,
                album_hovered,
                duration.clone(),
                art_url,
            ),
            (show_streams, streams_text.clone()),
        ),
        move || {
            let t = &theme;
            // Index slot is the play button: transport icon when this is the
            // playing track (even if playback came from another context), play
            // glyph on hover/select/focus, plain number otherwise.
            let cell_label = if is_current && actually_playing {
                format!("Pause {title}")
            } else {
                format!("Play {title}")
            };
            let cell_content: El = if is_current && actually_playing {
                icon(&icons::PAUSE, 16.0).color(t.accent)
            } else if is_current {
                icon(&icons::PLAY, 16.0).color(t.accent)
            } else if is_hovered || is_selected || is_focused {
                icon(&icons::PLAY, 16.0).color(t.text)
            } else if show_number {
                text((index + 1).to_string())
                    .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                    .color(t.text_faint)
            } else {
                // Unnumbered surfaces (search/recent): a faint play glyph at rest
                // so the row's primary action is visible without hunting.
                icon(&icons::PLAY, 15.0).color(t.text_faint)
            };
            let play_cell = el()
                .key(format!("play-{id}"))
                .role("button")
                .label(cell_label.clone())
                .help(cell_label)
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .size(32.0, 32.0)
                .radius(16.0)
                .center()
                .cursor(rune::Cursor::Pointer)
                .on_press({
                    let id = id.clone();
                    let ctx = ctx.clone();
                    let uri = uri.clone();
                    let scope = scope_owned.clone();
                    move |s: &mut State, tx: &mut rune::Tx| {
                        if tx.press_clicks() > 1 || tx.key_repeat() {
                            return;
                        }
                        if is_current {
                            s.toggle_play();
                        } else {
                            s.selected_id = Some((scope.clone(), id.clone()));
                            s.play_track_in_context(&ctx, &uri);
                        }
                    }
                })
                .on_double_press(|_s: &mut State| {})
                .child(cell_content);
            let mut art_el = el()
                .size(40.0, 40.0)
                .radius(4.0)
                .clip_rounded(4.0)
                .fill(t.art_placeholder)
                .center();
            art_el = match &art {
                Some(img) => art_el.pixels_fit(img.pixels(), rune::SurfaceFit::Fill),
                None => art_el.child(icon(&icons::MUSIC, 18.0).color(t.text_faint)),
            };
            let suffix = if is_current && actually_playing {
                " (playing)"
            } else if is_current {
                " (paused)"
            } else if is_selected {
                " (selected)"
            } else {
                ""
            };
            let heart: El = if show_heart {
                let (heart_icon, heart_label, heart_color) = match liked {
                    Some(true) => (
                        &icons::HEART_FILLED,
                        format!("Unlike {title}"),
                        if heart_active { t.accent } else { t.heart_idle },
                    ),
                    Some(false) => (
                        &icons::HEART,
                        format!("Like {title}"),
                        if heart_active {
                            t.text
                        } else {
                            t.text_secondary
                        },
                    ),
                    None => (
                        &icons::HEART,
                        "Like status loading".to_string(),
                        t.text_faint,
                    ),
                };
                let mut btn = el()
                    .key("like")
                    .role("button")
                    .label(heart_label.clone())
                    .help(heart_label)
                    .checked(liked == Some(true))
                    .size(32.0, 32.0)
                    .radius(16.0)
                    .center()
                    .child(icon(heart_icon, 16.0).color(heart_color));
                if liked.is_some() {
                    btn = btn
                        .focusable(true)
                        .press_on_return()
                        .focus_ring(2.0, 2.0, t.accent)
                        .cursor(rune::Cursor::Pointer)
                        .on_press({
                            let like_uri = like_uri.clone();
                            move |s: &mut State, tx: &mut rune::Tx| {
                                crate::widgets::guarded_toggle_like(s, tx, &like_uri);
                            }
                        });
                } else {
                    // Unknown state must read as inert, not as a dead button.
                    btn = btn.disabled(true);
                }
                btn
            } else {
                el().size(32.0, 32.0)
            };
            let show_more = is_hovered || is_selected || is_focused || is_current;
            let more_btn: El = if show_more {
                let more_key = format!("more-{id}");
                let more_label = format!("More options for {title}");
                el().key(more_key.clone())
                    .role("button")
                    .label(more_label.clone())
                    .help(more_label)
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .size(32.0, 32.0)
                    .radius(16.0)
                    .center()
                    .cursor(rune::Cursor::Pointer)
                    .child(icon(&icons::MORE, 16.0).color(t.text_secondary))
                    .on_press({
                        let menu_track = menu_track.clone();
                        let menu_ctx = menu_ctx.clone();
                        let menu_playlist = menu_playlist.clone();
                        move |s: &mut State, tx: &mut rune::Tx| {
                            if tx.press_clicks() > 1 || tx.key_repeat() {
                                return;
                            }
                            if let Some(p) = tx.press_point() {
                                open_track_menu(
                                    s,
                                    &menu_track,
                                    rune::PointerPress {
                                        x: p.window_x,
                                        y: p.window_y,
                                    },
                                    &menu_ctx,
                                    menu_playlist.as_deref(),
                                );
                            } else {
                                let menu_track = menu_track.clone();
                                let menu_ctx = menu_ctx.clone();
                                let menu_playlist = menu_playlist.clone();
                                tx.read_layout(
                                    more_key.clone(),
                                    move |s: &mut State, rect, _tx| {
                                        let press = rect
                                            .map(|r| rune::PointerPress {
                                                x: r[0] + r[2],
                                                y: r[1] + r[3],
                                            })
                                            .unwrap_or(rune::PointerPress { x: 0.0, y: 0.0 });
                                        open_track_menu(
                                            s,
                                            &menu_track,
                                            press,
                                            &menu_ctx,
                                            menu_playlist.as_deref(),
                                        );
                                    },
                                );
                            }
                        }
                    })
            } else {
                el().size(32.0, 32.0)
            };
            let artist_link: El = if artist_id.is_empty() {
                text(artist.clone())
                    .font(ty::ROW_SECONDARY)
                    .color(t.text_secondary)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line()
                    .truncate()
            } else {
                let aid = artist_id.clone();
                let mut label_el = text(artist.clone())
                    .font(ty::ROW_SECONDARY)
                    .color(t.text_secondary)
                    .single_line()
                    .truncate();
                if artist_hovered {
                    label_el =
                        label_el.text_decoration(rune::TextDecoration::underline(0..artist.len()));
                }
                let hover_key = artist_hover_key.clone();
                el().key("artist-link")
                    .role("button")
                    .label(format!("View artist {artist}"))
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .cursor(rune::Cursor::Pointer)
                    .w_fit()
                    .max_w_full()
                    .min_w(0.0)
                    .child(label_el)
                    .on_hover_change(move |s: &mut State, inside, _tx| {
                        if inside {
                            s.hovered_link = Some(hover_key.clone());
                        } else if s.hovered_link.as_deref() == Some(hover_key.as_str()) {
                            s.hovered_link = None;
                        }
                    })
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        if tx.press_clicks() > 1 || tx.key_repeat() {
                            return;
                        }
                        s.open_artist(aid.clone());
                    })
            };
            let mut artist_row = row()
                .w_full()
                .min_w(0.0)
                .center_y()
                .gap(4.0)
                .child(artist_link);
            if !played_label.is_empty() {
                artist_row = artist_row.child(
                    text(format!("\u{00b7} {played_label}"))
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_faint)
                        .single_line(),
                );
            }
            let album_el: El = if !show_album {
                el()
            } else if album_id.is_empty() {
                text(album_title.clone())
                    .font(ty::ROW_SECONDARY)
                    .color(if is_current {
                        t.text_secondary
                    } else {
                        t.text_faint
                    })
                    .grow(1.0)
                    .min_w(120.0)
                    .single_line()
                    .truncate()
            } else {
                let aid = album_id.clone();
                let mut label_el = text(album_title.clone())
                    .font(ty::ROW_SECONDARY)
                    .color(if is_current {
                        t.text_secondary
                    } else {
                        t.text_faint
                    })
                    .single_line()
                    .truncate();
                if album_hovered {
                    label_el = label_el
                        .text_decoration(rune::TextDecoration::underline(0..album_title.len()));
                }
                let hover_key = album_hover_key.clone();
                el().key("album-link")
                    .role("button")
                    .label(format!("View album {album_title}"))
                    .focusable(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, t.accent)
                    .cursor(rune::Cursor::Pointer)
                    .grow(1.0)
                    .min_w(120.0)
                    .child(label_el)
                    .on_hover_change(move |s: &mut State, inside, _tx| {
                        if inside {
                            s.hovered_link = Some(hover_key.clone());
                        } else if s.hovered_link.as_deref() == Some(hover_key.as_str()) {
                            s.hovered_link = None;
                        }
                    })
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        if tx.press_clicks() > 1 || tx.key_repeat() {
                            return;
                        }
                        s.open_album(aid.clone());
                    })
            };
            let row_artist_label = if played_label.is_empty() {
                artist.clone()
            } else {
                format!("{artist} \u{00b7} {played_label}")
            };
            let row_fill = if is_current {
                t.selected
            } else if is_selected {
                t.row_selected
            } else if is_focused {
                t.hover
            } else {
                rune::Color::TRANSPARENT
            };
            let row_hover = if is_current {
                t.selected_hover
            } else if is_selected {
                t.row_selected
            } else {
                t.hover
            };
            let row_streams_label = if show_streams && !streams_text.is_empty() {
                format!(" — {streams_text} streams")
            } else {
                String::new()
            };
            let streams_el: El = if show_streams {
                row().w(110.0).justify_end().child(
                    text(streams_text.clone())
                        .font(ty::ROW_SECONDARY.features(crate::theme::TIME_FEATURES))
                        .color(t.text_secondary)
                        .single_line(),
                )
            } else {
                el()
            };
            row()
                .role("option")
                .label(format!(
                    "{title} — {row_artist_label}{suffix}{row_streams_label}"
                ))
                .checked(is_current)
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .w_full()
                .h(56.0)
                .px(12.0)
                .gap(12.0)
                .center_y()
                .radius(8.0)
                .fill(row_fill)
                .hover(row_hover)
                .focus_ring(2.0, 2.0, t.accent)
                .on_press({
                    let id = id.clone();
                    let ctx = ctx.clone();
                    let uri = uri.clone();
                    let scope = scope_owned.clone();
                    move |s: &mut State, tx: &mut rune::Tx| {
                        if tx.press_clicks() > 1 || tx.key_repeat() {
                            return;
                        }
                        if is_current {
                            s.toggle_play();
                        } else {
                            s.selected_id = Some((scope.clone(), id.clone()));
                            s.play_track_in_context(&ctx, &uri);
                        }
                    }
                })
                .on_double_press(|_s: &mut State| {})
                .on_secondary_press({
                    let menu_track = menu_track.clone();
                    let menu_ctx = menu_ctx.clone();
                    let menu_playlist = menu_playlist.clone();
                    move |s: &mut State, press: rune::PointerPress, _tx| {
                        open_track_menu(s, &menu_track, press, &menu_ctx, menu_playlist.as_deref());
                    }
                })
                .on_hover_change({
                    let id = id.clone();
                    let scope = scope_owned.clone();
                    move |s: &mut State, inside, _tx| {
                        if inside {
                            s.hovered_id = Some((scope.clone(), id.clone()));
                        } else if s
                            .hovered_id
                            .as_ref()
                            .is_some_and(|(sc, hid)| sc == &scope && hid == &id)
                        {
                            s.hovered_id = None;
                        }
                    }
                })
                .on_focus_within_change({
                    let id = id.clone();
                    let uri = uri.clone();
                    let ctx = ctx.clone();
                    let scope = scope_owned.clone();
                    move |s: &mut State, focused, _tx| {
                        if focused {
                            s.focused_row = Some(crate::state::FocusedRow {
                                id: id.clone(),
                                uri: uri.clone(),
                                context_uri: ctx.clone(),
                                scope: scope.clone(),
                            });
                        } else if s
                            .focused_row
                            .as_ref()
                            .is_some_and(|f| f.scope == scope && f.id == id)
                        {
                            s.focused_row = None;
                        }
                    }
                })
                .child(el().w(36.0).center().child(play_cell))
                .child(art_el)
                .child(
                    col()
                        .grow(2.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(title.clone())
                                .font(ty::TRACK_TITLE)
                                .color(if is_current { t.accent } else { t.text })
                                .single_line()
                                .truncate(),
                        )
                        .child(artist_row),
                )
                .child(album_el)
                .child(streams_el)
                .child(heart)
                .child(more_btn)
                .child(
                    row().w(44.0).justify_end().child(
                        text(duration.clone())
                            .font(ty::TIME.features(crate::theme::TIME_FEATURES))
                            .color(if is_current {
                                t.text_secondary
                            } else {
                                t.text_faint
                            }),
                    ),
                )
        },
    )
}
