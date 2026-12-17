//! App-level key capture: hardware media keys always; transport shortcuts unless
//! typing in a text field or a concrete control owns focus (see gate inline).

use crate::state::{Page, State};
use rune::{Key, KeyEvent, MediaKey, TextEdit, Tx};

/// App-level key capture (runs before element handlers, after IME): hardware media
/// keys always; transport shortcuts unless typing in a text field.
pub fn handle_key_capture(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Media(MediaKey::PlayPause) => {
            s.toggle_play();
            return true;
        }
        Key::Media(MediaKey::Play) => {
            s.play();
            return true;
        }
        Key::Media(MediaKey::Pause | MediaKey::Stop) => {
            s.pause();
            return true;
        }
        Key::Media(MediaKey::Next | MediaKey::FastForward) => {
            s.next_track();
            return true;
        }
        Key::Media(MediaKey::Previous | MediaKey::Rewind) => {
            s.prev_track();
            return true;
        }
        _ => {}
    }
    if ev.key == Key::Function(11) && !tx.key_repeat() {
        s.toggle_window_fullscreen(tx);
        return true;
    }
    if s.display_name.is_none() {
        return false;
    }
    if ev.key == Key::Escape && s.lyrics.open && s.lyrics.full {
        s.leave_lyrics_full();
        return true;
    }
    if ev.is_command('f') && !tx.key_repeat() {
        if s.page == Page::Detail
            && matches!(
                s.detail,
                Some(crate::state::Detail::Playlist { .. } | crate::state::Detail::Album { .. })
            )
        {
            tx.focus("detail-filter", true);
        } else if s.page == Page::Liked {
            tx.focus("liked-filter", true);
        } else {
            s.open_page(Page::Search);
            tx.focus("search", true);
        }
        return true;
    }
    if ev.key == Key::Escape
        && s.page == Page::Liked
        && !s.liked_filter_input.text.is_empty()
        && s.popover.is_none()
        && s.context_menu.is_none()
    {
        s.liked_filter_input = TextEdit::new("");
        s.liked_load_all = false;
        s.version += 1;
        tx.focus("liked-filter", true);
        return true;
    }
    if ev.key == Key::Escape
        && s.page == Page::Detail
        && !s.detail_filter_input.text.is_empty()
        && s.popover.is_none()
        && s.context_menu.is_none()
    {
        s.detail_filter_input = TextEdit::new("");
        s.version += 1;
        tx.focus("detail-filter", true);
        return true;
    }
    if tx.text_focused() {
        return false;
    }
    if ev.key == Key::Left
        && ev.mods.alt
        && !tx.key_repeat()
        && matches!(s.page, Page::Detail | Page::Eq)
    {
        s.back();
        return true;
    }
    // Focus ownership: when a concrete control (button, tab, slider, heart) has
    // focus, Space/Enter/letters belong to it -- the app shortcuts only run when
    // nothing is focused, except Enter/Space on the focused track row itself
    // (the row's own press only selects, so playing is this capture's job).
    let focused_key = tx.focused().map(|k| k.to_string());
    let focused_path = tx.focused_path().map(|p| p.to_string());
    let focused_row = s.focused_row.clone();
    // Exact gate: the focused element's path must contain BOTH the row's scope
    // and id segments. A stale mirror (row unmounted) or an unrelated key that
    // merely embeds the id must never claim the keypress.
    let row_active = focused_row.as_ref().is_some_and(|f| {
        focused_path.as_deref().is_some_and(|p| {
            p.contains(&f.scope)
                && p.contains(&f.id)
                // Leaf must be the row itself, not its play cell or heart:
                // those own Enter/Space via element activation.
                && !p.contains("/play-")
                && !p.ends_with("/like")
                && !p.ends_with("/artist-link")
                && !p.ends_with("/album-link")
                && !p.rsplit('/').any(|segment| segment.starts_with("more-"))
        })
    });
    if row_active
        && !tx.key_repeat()
        && let Some(focused) = &focused_row
        && (ev.key == Key::Enter || matches!(&ev.key, Key::Text(t) if t == " "))
    {
        if s.playback
            .track()
            .is_some_and(|track| track.id == focused.id)
        {
            s.toggle_play();
        } else {
            s.selected_id = Some((focused.scope.clone(), focused.id.clone()));
            s.play_track_in_context(&focused.context_uri.clone(), &focused.uri.clone());
        }
        return true;
    }
    // Space belongs to a focused button/tab/slider; letter shortcuts and `/`
    // stay global (only text fields suppress them, above).
    let control_focused = focused_key.is_some() && !row_active;
    match &ev.key {
        Key::Text(t) if t == " " && !tx.key_repeat() => {
            if control_focused {
                return false;
            }
            s.toggle_play();
            true
        }
        Key::Text(t) if t == "/" && !tx.key_repeat() => {
            s.open_page(Page::Search);
            tx.focus("search", true);
            true
        }
        Key::Text(t) if t.eq_ignore_ascii_case("n") && !tx.key_repeat() => {
            s.next_track();
            true
        }
        Key::Text(t) if t.eq_ignore_ascii_case("p") && !tx.key_repeat() => {
            s.prev_track();
            true
        }
        Key::Text(t) if t.eq_ignore_ascii_case("s") && !tx.key_repeat() => {
            s.toggle_shuffle();
            true
        }
        Key::Text(t) if t.eq_ignore_ascii_case("r") && !tx.key_repeat() => {
            s.cycle_repeat();
            true
        }
        Key::Text(t) if t.eq_ignore_ascii_case("l") && !tx.key_repeat() => match if row_active {
            s.focused_row.as_ref().map(|f| f.uri.clone())
        } else {
            s.playback.track().map(|track| track.uri.clone())
        } {
            Some(uri) => {
                s.toggle_like(uri);
                true
            }
            None => false,
        },
        _ => false,
    }
}
