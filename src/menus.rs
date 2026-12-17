//! Track right-click context menu (kit context_menu + native playlist submenu).

use crate::icons;
use crate::state::{Detail, Page, State, TrackMenu};
use crate::theme::Theme;
use rune::El;

pub(crate) fn track_context_menu(
    s: &State,
    trigger: El,
    cm: &TrackMenu,
    t: &Theme,
    layer: &mut Vec<El>,
) -> El {
    let k = crate::theme::kit(t);
    let mut menu = rune_kit::context_menu("track-menu", trigger, Some(cm.press))
        .on_close(|s: &mut State| s.context_menu = None);
    // Playlist membership actions are only valid while the playlist detail
    // that opened this menu is still the visible page.
    let detail_playlist = match (&s.detail, s.page) {
        (Some(Detail::Playlist { id, .. }), Page::Detail) => Some(id.as_str()),
        _ => None,
    };
    let ctx = cm.context_uri.clone();
    let uri = cm.track.uri.clone();
    menu = menu.item(
        rune_kit::MenuItem::new(format!("{} — {}", cm.track.title, cm.track.artist))
            .key("ctx-title")
            .disabled(true),
    );
    menu = menu.item(
        rune_kit::MenuItem::new("Play")
            .key("ctx-play")
            .icon(&icons::PLAY)
            .access_key('P')
            .on_select(move |s: &mut State| {
                s.play_track_in_context(&ctx, &uri);
                s.context_menu = None;
            }),
    );
    let uri = cm.track.uri.clone();
    menu = menu.item(
        rune_kit::MenuItem::new("Add to queue")
            .key("ctx-queue")
            .icon(&icons::QUEUE)
            .access_key('Q')
            .on_select(move |s: &mut State| {
                s.add_to_queue(uri.clone());
                s.context_menu = None;
            }),
    );
    menu = menu.separator();
    let album_id = cm.track.album_id.clone();
    menu = menu.item(
        rune_kit::MenuItem::new("Go to album")
            .key("ctx-album")
            .icon(&icons::DISC)
            .access_key('B')
            .disabled(album_id.is_empty())
            .on_select(move |s: &mut State| {
                s.open_album(album_id.clone());
                s.context_menu = None;
            }),
    );
    let artist_id = cm.track.artist_id.clone();
    menu = menu.item(
        rune_kit::MenuItem::new("Go to artist")
            .key("ctx-artist")
            .icon(&icons::MIC)
            .access_key('T')
            .disabled(artist_id.is_empty())
            .on_select(move |s: &mut State| {
                s.open_artist(artist_id.clone());
                s.context_menu = None;
            }),
    );
    menu = menu.separator();
    // Native submenu for the playlist picker (kit manages open/close + keyboard).
    let mut entries: Vec<rune_kit::MenuEntry> = Vec::new();
    if s.playlists_loading && !s.playlists.is_empty() {
        entries.push(rune_kit::MenuEntry::item(
            rune_kit::MenuItem::new("Updating playlists\u{2026}")
                .key("ctx-playlists-updating")
                .disabled(true),
        ));
    }
    if s.playlists.is_empty() && s.playlists_loading {
        entries.push(rune_kit::MenuEntry::item(
            rune_kit::MenuItem::new("Loading playlists\u{2026}")
                .key("ctx-playlists-loading")
                .disabled(true),
        ));
    } else if s.playlists.is_empty() {
        entries.push(rune_kit::MenuEntry::item(
            rune_kit::MenuItem::new("No playlists yet")
                .key("ctx-no-playlists")
                .disabled(true),
        ));
    }
    for playlist in &s.playlists {
        let playlist_id = playlist.id.clone();
        let playlist_name = playlist.name.clone();
        let in_this = detail_playlist == Some(playlist.id.as_str())
            && cm.playlist_id.as_deref() == Some(playlist.id.as_str());
        let item_uri = cm.track.uri.clone();
        let mut entry = rune_kit::MenuItem::new(if in_this {
            format!("{} (in this playlist)", playlist.name)
        } else {
            playlist.name.clone()
        })
        .key(format!("ctx-pl-{playlist_id}"))
        .checked(in_this)
        .disabled(in_this);
        if !in_this {
            entry = entry.on_select(move |s: &mut State| {
                s.add_to_playlist(playlist_id.clone(), playlist_name.clone(), item_uri.clone());
                s.context_menu = None;
            });
        }
        entries.push(rune_kit::MenuEntry::item(entry));
    }
    let item_uri = cm.track.uri.clone();
    entries.push(rune_kit::MenuEntry::item(
        rune_kit::MenuItem::new("New playlist…")
            .key("ctx-new-playlist")
            .icon(&icons::PLUS)
            .on_select_tx(move |s: &mut State, tx: &mut rune::Tx| {
                tx.instant();
                s.pending_add_uri = Some(item_uri.clone());
                s.context_menu = None;
                s.show_create_playlist = true;
                s.new_playlist_name = rune::TextEdit::new("");
                s.create_playlist_error = None;
            }),
    ));
    menu = menu.item(
        rune_kit::MenuItem::new("Add to playlist…")
            .key("ctx-add-playlist")
            .icon(&icons::PLAYLIST)
            .access_key('D')
            .submenu(entries, cm.add_playlist_open)
            .on_submenu(|s: &mut State, open| {
                if let Some(cm) = &mut s.context_menu {
                    cm.add_playlist_open = open;
                }
            }),
    );
    menu = menu.separator();
    let liked = s.is_liked(&cm.track.uri);
    let like_uri = cm.track.uri.clone();
    let mut like_item = rune_kit::MenuItem::new(match liked {
        Some(true) => "Unlike",
        Some(false) => "Like",
        None => "Like status loading…",
    })
    .key("ctx-like")
    .access_key('L')
    .disabled(liked.is_none());
    if liked == Some(true) {
        like_item = like_item
            .danger(true)
            .checked(true)
            .icon(&icons::HEART_FILLED);
    } else {
        like_item = like_item.icon(&icons::HEART);
    }
    menu = menu.item(like_item.on_select(move |s: &mut State| {
        s.toggle_like(like_uri.clone());
        s.context_menu = None;
    }));
    if let Some(playlist_id) = cm.playlist_id.as_deref()
        && detail_playlist == Some(playlist_id)
    {
        let playlist_id = playlist_id.to_string();
        let uri = cm.track.uri.clone();
        menu = menu.item(
            rune_kit::MenuItem::new("Remove from playlist")
                .key("ctx-remove")
                .danger(true)
                .access_key('R')
                .on_select(move |s: &mut State| {
                    s.remove_from_playlist(playlist_id.clone(), uri.clone());
                    s.context_menu = None;
                }),
        );
    }
    menu.build(&k, layer)
}
