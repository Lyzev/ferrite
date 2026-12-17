use crate::model::pick_image;
use crate::pages::{summary_row, virtual_list};
use crate::state::{Detail, ListKind, State};
use crate::theme::{Theme, ty};
use crate::tracklist;
use crate::widgets;
use rune::{El, col, el, icon, row, text};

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
        .cloned()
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
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, t.accent)
        .size(48.0, 48.0)
        .radius(24.0)
        .center();
    if disabled {
        return base
            .role("button")
            .label(label)
            .checked(false)
            .fill(t.hover)
            .disabled(true)
            .child(icon(&crate::icons::PLAY, 24.0).color(t.text_faint));
    }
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
            .role("button")
            .label(format!(
                "{}{suffix}",
                if want { "Loading" } else { "Pausing" }
            ))
            .checked(false)
            .focusable(true)
            .fill(t.accent)
            .cursor(rune::Cursor::Pointer)
            .hover(t.accent)
            .child(
                rune_kit::Loader::new()
                    .size(24.0)
                    .essential(true)
                    .color(t.accent_ink)
                    .build(&k),
            )
            .on_press(|s: &mut State| s.toggle_play());
    }
    if is_this && playing {
        return base
            .role("button")
            .label(format!("Pause{suffix}"))
            .checked(true)
            .focusable(true)
            .fill(t.accent)
            .cursor(rune::Cursor::Pointer)
            .hover(t.accent)
            .child(icon(&crate::icons::PAUSE, 24.0).color(t.accent_ink))
            .on_press(|s: &mut State| s.pause());
    }
    if is_this && has_track {
        return base
            .role("button")
            .label(format!("Resume{suffix}"))
            .checked(false)
            .focusable(true)
            .fill(t.accent)
            .cursor(rune::Cursor::Pointer)
            .hover(t.accent)
            .child(icon(&crate::icons::PLAY, 24.0).color(t.accent_ink))
            .on_press(|s: &mut State| s.play());
    }
    base.role("button")
        .label(label)
        .checked(false)
        .focusable(true)
        .fill(t.accent)
        .cursor(rune::Cursor::Pointer)
        .hover(t.accent)
        .child(icon(&crate::icons::PLAY, 24.0).color(t.accent_ink))
        .on_press(move |s: &mut State| s.play_context(ctx.clone(), None))
}

fn detail_retry_button(t: &Theme) -> El {
    el().key("detail-retry")
        .role("button")
        .label("Retry")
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
        .on_press(|s: &mut State| s.retry_detail())
}

/// Empty-but-total>0 means the fetch lost rows: offer a retry instead of a
/// dead-end "empty" message that contradicts the meta line.
fn loaded_empty(s: &State, t: &Theme, total: u32, loaded: usize, title: &str, body: &str) -> El {
    if s.detail_loading || s.detail_more_loading {
        text("Loading\u{2026}")
            .font(ty::BODY)
            .color(t.text_secondary)
    } else if total > 0 && loaded == 0 && s.detail_next_offset >= total && s.detail_next_offset > 0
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

fn detail_filter_bar(s: &State, t: &Theme, placeholder: &'static str) -> El {
    let has_query = !s.detail_filter_input.text.is_empty();
    let input = rune::text_input(&s.detail_filter_input, ty::BODY)
        .key("detail-filter")
        .label(placeholder)
        .single_line()
        .placeholder(placeholder, t.text_faint)
        .color(t.text)
        .w(300.0)
        .h(38.0)
        .padding(10.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .on_edit(|s: &mut State| &mut s.detail_filter_input)
        .on_input_change(|s: &mut State, _tx| s.on_detail_filter_change());
    let mut bar = row().w_full().center_y().gap(6.0).child(input);
    if has_query {
        bar = bar.child(
            widgets::icon_btn(&crate::icons::X, "Clear search", 32.0, t, false)
                .key("detail-filter-clear")
                .on_press(|s: &mut State| {
                    s.detail_filter_input = rune::TextEdit::new("");
                    s.version += 1;
                }),
        );
    }
    bar
}

fn detail_filter_empty(s: &State, t: &Theme, raw_query: &str, noun: &str, total: u32) -> El {
    if s.detail_more_loading || s.detail_next_offset < total {
        return text(format!(
            "No matches in loaded {}s \u{00b7} loading rest\u{2026}",
            noun
        ))
        .font(ty::BODY)
        .color(t.text_secondary);
    }
    widgets::empty_block(
        "No matches",
        &format!(
            "Nothing in this {} matches \u{201c}{raw_query}\u{201d}.",
            noun
        ),
        t,
    )
}

pub fn detail_page(s: &State, t: &Theme) -> El {
    let Some(detail) = &s.detail else {
        if s.detail_loading {
            return col().w_full().h_full().padding(24.0).child(
                row()
                    .gap(20.0)
                    .child(
                        el().size(168.0, 168.0)
                            .radius(if s.detail_is_artist { 84.0 } else { 8.0 })
                            .fill(t.art_placeholder)
                            .center()
                            .child(icon(&crate::icons::MUSIC, 48.0).color(t.text_faint)),
                    )
                    .child(
                        col()
                            .h(168.0)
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
            let raw_query = s.detail_filter_input.text.trim().to_string();
            let query = raw_query.to_lowercase();
            let snapshot = s.track_snapshot(tracks);
            let filtered = if query.is_empty() {
                None
            } else {
                Some(s.detail_filtered_indices(&snapshot, &query))
            };
            let shown = filtered.as_ref().map_or(tracks.len(), |v| v.len());
            let loading_rest = !query.is_empty() && s.detail_next_offset < *total;
            let count_meta = if query.is_empty() {
                plural(*total, "track", "tracks")
            } else if loading_rest {
                format!(
                    "{shown} matches in {} loaded of {} \u{00b7} loading rest\u{2026}",
                    tracks.len(),
                    *total
                )
            } else {
                format!("{shown} of {} tracks", *total)
            };
            let meta = meta_line(&[owner.clone(), count_meta]);
            let mut body = col()
                .w_full()
                .h_full()
                .padding(24.0)
                .gap(16.0)
                .child(detail_header(
                    s,
                    t,
                    "PLAYLIST",
                    name,
                    pick_image(images, DETAIL_ART_MIN_WIDTH),
                    &meta,
                    Some(ctx.clone()),
                    8.0,
                    Some(description.clone()),
                    tracks.is_empty(),
                ));
            if tracks.is_empty() {
                body = body.child(loaded_empty(
                    s,
                    t,
                    *total,
                    tracks.len(),
                    "No tracks yet",
                    "This playlist is empty.",
                ));
            } else {
                body = body.child(detail_filter_bar(s, t, "Search in playlist"));
                if !query.is_empty() && shown == 0 {
                    body = body
                        .child(tracklist::column_header(t, true))
                        .child(detail_filter_empty(s, t, &raw_query, "playlist", *total));
                } else {
                    body =
                        body.child(tracklist::column_header(t, true))
                            .child(tracklist::tracklist(
                                s,
                                ListKind::DetailTracks,
                                &snapshot,
                                filtered.as_ref(),
                                &ctx,
                                t,
                                true,
                            ));
                }
            }
            body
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
            let raw_query = s.detail_filter_input.text.trim().to_string();
            let query = raw_query.to_lowercase();
            let snapshot = s.track_snapshot(tracks);
            let filtered = if query.is_empty() {
                None
            } else {
                Some(s.detail_filtered_indices(&snapshot, &query))
            };
            let shown = filtered.as_ref().map_or(tracks.len(), |v| v.len());
            let loading_rest = !query.is_empty() && s.detail_next_offset < *total;
            let count_meta = if query.is_empty() {
                plural(*total, "track", "tracks")
            } else if loading_rest {
                format!(
                    "{shown} matches in {} loaded of {} \u{00b7} loading rest\u{2026}",
                    tracks.len(),
                    *total
                )
            } else {
                format!("{shown} of {} tracks", *total)
            };
            let meta = meta_line(&[album.artist(), album.year().to_string(), count_meta]);
            let mut body = col()
                .w_full()
                .h_full()
                .padding(24.0)
                .gap(16.0)
                .child(detail_header(
                    s,
                    t,
                    "ALBUM",
                    &album.name,
                    pick_image(&album.images, DETAIL_ART_MIN_WIDTH),
                    &meta,
                    Some(ctx.clone()),
                    8.0,
                    None,
                    tracks.is_empty(),
                ));
            if tracks.is_empty() {
                body = body.child(loaded_empty(
                    s,
                    t,
                    *total,
                    tracks.len(),
                    "No tracks yet",
                    "This album has no tracks listed.",
                ));
            } else {
                body = body.child(detail_filter_bar(s, t, "Search in album"));
                if !query.is_empty() && shown == 0 {
                    body = body
                        .child(tracklist::column_header(t, false))
                        .child(detail_filter_empty(s, t, &raw_query, "album", *total));
                } else {
                    body =
                        body.child(tracklist::column_header(t, false))
                            .child(tracklist::tracklist(
                                s,
                                ListKind::DetailTracks,
                                &snapshot,
                                filtered.as_ref(),
                                &ctx,
                                t,
                                false,
                            ));
                }
            }
            body
        }
        Detail::Artist {
            artist,
            albums,
            total,
        } => {
            let ctx = format!("spotify:artist:{}", artist.id);
            let mut body = col()
                .w_full()
                .h_full()
                .padding(24.0)
                .gap(16.0)
                .child(detail_header(
                    s,
                    t,
                    "ARTIST",
                    &artist.name,
                    pick_image(&artist.images, DETAIL_ART_MIN_WIDTH),
                    &plural(*total, "release", "releases"),
                    Some(ctx),
                    84.0,
                    None,
                    albums.is_empty(),
                ));
            if albums.is_empty() {
                body = body.child(loaded_empty(
                    s,
                    t,
                    *total,
                    albums.len(),
                    "No releases yet",
                    "Nothing to show for this artist.",
                ));
            } else {
                let keys: Vec<String> = albums.iter().map(|a| a.id.clone()).collect();
                let theme = *t;
                body = body
                    .child(widgets::section_title("Releases", t))
                    .child(virtual_list(
                        s,
                        ListKind::ArtistAlbums,
                        keys,
                        t,
                        "artist-albums-scroll",
                        move |s: &State, i| {
                            let a = match &s.detail {
                                Some(Detail::Artist { albums, .. }) => &albums[i],
                                _ => unreachable!(),
                            };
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
                                &theme,
                            )
                            .on_press(move |s: &mut State| s.open_album(id.clone()))
                        },
                    ));
            }
            body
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
) -> El {
    // Pinned to the art height and bottom-justified so a wrapping title can never
    // shove the meta line / play button around.
    let mut texts = col()
        .gap(6.0)
        .min_h(168.0)
        .justify_end()
        .grow(1.0)
        .min_w(0.0)
        .child(text(overline).font(ty::LABEL_CAPS).color(t.accent))
        .child(
            text(title.to_string())
                .font(ty::PAGE_TITLE)
                .color(t.text)
                .single_line()
                .truncate(),
        )
        .child(
            text(meta.to_string())
                .font(ty::BODY)
                .color(t.text_secondary)
                .single_line()
                .truncate(),
        );
    if let Some(desc) = description {
        // Playlist descriptions arrive with arbitrary spacing; collapse it so the
        // text reads as one left-aligned block under the title, not scattered columns.
        let collapsed = desc.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            texts = texts.child(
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
        texts = texts.child(el().h(8.0)).child(context_play_button(
            s,
            t,
            ctx,
            disabled,
            &format!("Play {title}"),
        ));
    }
    row()
        .key("detail-header")
        .gap(20.0)
        .child(widgets::art_el(s, art_url.as_deref(), 168.0, art_radius, t))
        .child(texts)
}
