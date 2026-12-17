//! Root view: logged-out login card, or the app shell (sidebar + page + now-playing
//! bar) wrapped in kit's overlay root so popovers mount above everything.

use crate::icons;
use crate::pages;
use crate::player_bar;
use crate::state::{Detail, Page, State};
use crate::theme::{self, Theme, ty};
use crate::widgets;
use rune::{Cx, El, ResizeEdge, Tx, col, el, icon, row, text, text_input};
use rune_kit::ScrollBar as _;

pub fn root(s: &State, cx: &mut Cx<State>) -> El {
    s.reduce_motion.set(cx.system_reduced_motion());
    // A popover opened from the keyboard takes focus into its first row
    // (layer popovers are otherwise last in Tab order); mouse opens keep
    // focus where it was. Applies to Account/Devices/Queue alike.
    cx.focus_into_popovers();
    cx.press_on_return();
    let t = theme::theme(s.dark(cx.system_dark()));
    let mut layer: Vec<El> = Vec::new();
    let fullscreen = cx.is_full_screen();
    let window_size = cx.window_size();
    let body = if s.display_name.is_none() {
        login_screen(s, &t)
    } else {
        shell(s, &t, &mut layer, fullscreen, window_size)
    };
    let body = match &s.context_menu {
        Some(cm) => crate::menus::track_context_menu(s, body, cm, &t, &mut layer),
        None => body,
    };
    rune_kit::root(body, layer)
}

fn app_icon_el(s: &State, size: f32, t: &Theme) -> El {
    let radius = size * 0.21875;
    let mut e = el().size(size, size).radius(radius).clip_rounded(radius);
    if let Some(img) = &s.app_icon {
        e = e.pixels_fit(img.pixels(), rune::SurfaceFit::Fill);
    } else {
        e = e
            .fill(t.accent)
            .center()
            .child(icon(&icons::MUSIC, size * 0.55).color(t.accent_ink));
    }
    e
}

fn login_screen(s: &State, t: &Theme) -> El {
    let k = theme::kit(t);
    let mut field = text_input(&s.client_id_input, ty::BODY)
        .key("client-id")
        .label("Spotify Client ID")
        .single_line()
        .autofocus()
        .placeholder("Paste your app's Client ID", t.text_faint)
        .color(t.text)
        .w_full()
        .h(44.0)
        .padding(12.0)
        .radius(8.0)
        .fill(t.raised)
        .border(
            1.0,
            if s.status.is_some() {
                t.danger
            } else {
                t.border
            },
        )
        .on_edit(|s: &mut State| &mut s.client_id_input)
        .on_submit(|s: &mut State, tx: &mut Tx| s.start_login(tx));
    if s.busy {
        field = field.disabled(true);
    }
    let connect = if s.busy {
        el().key("connect")
            .role("button")
            .label("Waiting for browser")
            .checked(false)
            .w_full()
            .h(44.0)
            .radius(8.0)
            .fill(t.hover)
            .center()
            .disabled(true)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        rune_kit::Loader::new()
                            .size(16.0)
                            .essential(true)
                            .color(t.text_secondary)
                            .build(&k),
                    )
                    .child(
                        text(if s.login_cancelling {
                            "Cancelling…"
                        } else {
                            "Waiting for browser… (up to 5 min)"
                        })
                        .font(ty::ROW_TITLE)
                        .color(t.text_secondary),
                    ),
            )
    } else {
        el().key("connect")
            .role("button")
            .label("Connect Spotify")
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, t.accent)
            .w_full()
            .h(44.0)
            .radius(8.0)
            .fill(t.accent)
            .center()
            .cursor(rune::Cursor::Pointer)
            .child(
                text("Connect Spotify")
                    .font(ty::ROW_TITLE)
                    .color(t.accent_ink),
            )
            .on_press(|s: &mut State, tx: &mut Tx| s.start_login(tx))
    };
    let mut card = col()
        .key("login-card")
        .w(400.0)
        .gap(14.0)
        .padding(28.0)
        .radius(12.0)
        .fill(t.bar)
        .border(1.0, t.border)
        .child(app_icon_el(s, 56.0, t))
        .child(text("Ferrite").font(ty::PAGE_TITLE).color(t.text))
        .child(text("Your Spotify library and playback, natively.").font(ty::BODY).color(t.text_secondary))
        .child(widgets::section_title("Spotify Client ID", t))
        .child(field)
        .child(
            text("From your app at developer.spotify.com/dashboard → your app → Client ID. A Client ID is a public identifier (not a secret) — paste it here to sign in.")
                .font(ty::ROW_SECONDARY)
                .color(t.text_faint)
                .wrap(),
        )
        .child(
            el()
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(t.raised)
                .child(
                    text("Redirect URI to register: http://127.0.0.1:8888/callback")
                        .font(ty::TIME)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        )
        .child(text("Stored only on this device. Premium required.").font(ty::ROW_SECONDARY).color(t.text_faint))
        .child(connect);
    if s.busy {
        let mut cancel_btn = el()
            .key("cancel-login")
            .role("button")
            .label("Cancel sign-in")
            .w_full()
            .h(40.0)
            .radius(8.0)
            .fill(t.raised)
            .border(1.0, t.border)
            .center()
            .child(
                text(if s.login_cancelling {
                    "Cancelling…"
                } else {
                    "Cancel sign-in"
                })
                .font(ty::ROW_TITLE)
                .color(t.text),
            );
        if s.login_cancelling {
            cancel_btn = cancel_btn.disabled(true);
        } else {
            cancel_btn = cancel_btn
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .on_press(|s: &mut State| {
                    s.login_cancel
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    s.login_cancelling = true;
                    s.login_url = None;
                });
        }
        card = card.child(cancel_btn);
    }
    if let Some(status) = &s.status {
        card = card.child(
            col()
                .w_full()
                .padding(10.0)
                .radius(8.0)
                .fill(t.bar)
                .border(1.0, t.danger)
                .child(text(status.clone()).font(ty::BODY).color(t.danger).wrap()),
        );
    }
    if let Some(url) = &s.login_url {
        card = card.child(
            col()
                .w_full()
                .gap(6.0)
                .padding(10.0)
                .radius(8.0)
                .fill(t.raised)
                .child(
                    text("Sign-in link \u{2014} paste into a browser:")
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary),
                )
                .child(
                    text(url.clone())
                        .font(ty::TIME)
                        .color(t.text_secondary)
                        .wrap()
                        .selectable(true),
                ),
        );
    }
    col()
        .key("login")
        .w_full()
        .h_full()
        .fill(t.bg)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .padding(24.0)
                .gap(10.0)
                .center()
                .child(card)
                .child(
                    text(format!("Ferrite {}", env!("CARGO_PKG_VERSION")))
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_faint),
                ),
        )
        .scroll_bar_styled(theme::scroll_style(t))
}

fn page_label(page: Page) -> &'static str {
    match page {
        Page::Home => "Home",
        Page::Liked => "Liked Songs",
        Page::Playlists => "Playlists",
        Page::Albums => "Albums",
        Page::Artists => "Artists",
        Page::Search => "Search",
        Page::Settings => "Settings",
        Page::Eq => "Equalizer",
        Page::Detail => "Detail",
    }
}

fn detail_title(detail: &Detail) -> &str {
    match detail {
        Detail::Playlist { name, .. } => name,
        Detail::Album { album, .. } => &album.name,
        Detail::Artist { artist, .. } => &artist.name,
    }
}

fn detail_parent_page(detail: &Detail) -> Page {
    match detail {
        Detail::Playlist { .. } => Page::Playlists,
        Detail::Album { .. } => Page::Albums,
        Detail::Artist { .. } => Page::Artists,
    }
}

/// Which nav tab reads active. Detail highlights its parent section (the section
/// indicator only -- where Back goes is `back_label`/`State::back`'s business);
/// EQ highlights wherever it was entered from.
fn active_nav_page(s: &State) -> Page {
    match s.page {
        Page::Detail => match &s.detail {
            Some(d) => detail_parent_page(d),
            None => s.origin_page.unwrap_or(Page::Liked),
        },
        Page::Eq => {
            // EQ pushed a detail snapshot on entry: highlight its parent section.
            if let Some((_, Some(d), _)) = s.nav_history.last() {
                return detail_parent_page(d);
            }
            if let Some((_, None, _)) = s.nav_history.last()
                && let Some(live) = &s.detail
            {
                return detail_parent_page(live);
            }
            match s.origin_page {
                Some(Page::Detail) => match &s.detail {
                    Some(d) => detail_parent_page(d),
                    None => Page::Settings,
                },
                Some(page) => page,
                None => Page::Settings,
            }
        }
        other => other,
    }
}

/// The ONE back-label truth, mirroring `State::back`: history top (named by its
/// detail title) if a stack entry exists, else the origin page (never "Detail").
fn back_label(s: &State) -> String {
    if let Some((_, detail, _)) = s.nav_history.last() {
        return match detail {
            Some(d) => format!("Back to {}", detail_title(d)),
            None => match &s.detail {
                // Landed while away: name the live detail, not the stale kind.
                Some(live) => format!("Back to {}", detail_title(live)),
                None => match s.detail_pending {
                    Some((0, _)) => "Back to playlist".to_string(),
                    Some((1, _)) => "Back to album".to_string(),
                    Some((2, _)) => "Back to artist".to_string(),
                    _ => "Back".to_string(),
                },
            },
        };
    }
    match s.origin_page {
        Some(Page::Detail) => match &s.detail {
            Some(d) => format!("Back to {}", page_label(detail_parent_page(d))),
            None => "Back to Liked Songs".to_string(),
        },
        Some(page) => format!("Back to {}", page_label(page)),
        None => match &s.detail {
            Some(d) => format!("Back to {}", page_label(detail_parent_page(d))),
            None => "Back to Liked Songs".to_string(),
        },
    }
}

fn shell(
    s: &State,
    t: &Theme,
    layer: &mut Vec<El>,
    fullscreen: bool,
    window_size: (f32, f32),
) -> El {
    let active = active_nav_page(s);
    let pinned_active: Option<&str> = match (s.page, &s.detail) {
        (Page::Detail, Some(Detail::Playlist { id, .. })) => Some(id.as_str()),
        _ => None,
    };
    let pinned_contextual = pinned_active.is_some_and(|id| {
        s.playlists.iter().any(|p| p.id == id)
            && s.settings.pinned_playlists.iter().any(|p| p == id)
    });
    let nav = |page: Page, ic, label: &'static str, hint: Option<&'static str>| {
        let page_active = active == page && !(pinned_contextual && page == Page::Playlists);
        widgets::nav_row(ic, label, page_active, t, hint).on_press(
            move |s: &mut State, tx: &mut Tx| {
                s.open_page(page);
                if page == Page::Search {
                    tx.focus("search", true);
                }
            },
        )
    };
    let name = s.display_name.clone().unwrap_or_default();
    let initial: String = name
        .trim()
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_string());
    // Manual-activation tablist: arrows move focus only (no_focus_follows --
    // Rune would otherwise auto-press tabs), Enter/Space activate, and
    // focus_selected lands Tab-entry on the active tab. Settings lives BELOW
    // the separator as its own stop, not inside this roving group.
    let nav_list = col()
        .key("nav-list")
        .role("tablist")
        .focus_group()
        .no_focus_follows()
        .gap(2.0)
        .child(nav(Page::Home, &icons::HOME, "Home", None))
        .child(nav(Page::Liked, &icons::HEART, "Liked Songs", None))
        .child(nav(Page::Playlists, &icons::PLAYLIST, "Playlists", None))
        .child(nav(Page::Albums, &icons::DISC, "Albums", None))
        .child(nav(Page::Artists, &icons::MIC, "Artists", None))
        .child(nav(Page::Search, &icons::SEARCH, "Search", Some("/")));
    // Account row opens an account menu (Settings / Sign out) -- it does not
    // duplicate the gear row's direct jump to the Settings page.
    let account_open = s.popover == Some(crate::state::Pop::Account);
    let account_row = row()
        .key("user-row")
        .w_full()
        .role("button")
        .label("Account")
        .checked(account_open)
        .fill(if account_open {
            t.selected
        } else {
            rune::Color::TRANSPARENT
        })
        .focusable(true)
        .press_on_return()
        .h(48.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .cursor(rune::Cursor::Pointer)
        .hover(if account_open {
            t.selected_hover
        } else {
            t.hover
        })
        .focus_ring(2.0, 2.0, t.accent)
        .child(
            el().size(32.0, 32.0)
                .radius(16.0)
                .fill(t.raised)
                .center()
                .child(text(initial.clone()).font(ty::SECTION).color(t.text)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(0.0)
                .child(
                    text(name.clone())
                        .font(ty::ROW_TITLE)
                        .color(t.text)
                        .single_line()
                        .truncate(),
                )
                .child(
                    text(product_label(&s.product))
                        .font(ty::ROW_SECONDARY)
                        .color(t.text_secondary)
                        .single_line()
                        .truncate(),
                ),
        )
        .child(
            icon(
                if account_open {
                    &icons::CHEVRON_UP
                } else {
                    &icons::CHEVRON_DOWN
                },
                16.0,
            )
            .color(t.text_faint),
        )
        // Toggle on the trigger itself (kit-canonical): a press handler on
        // build()'s result never receives the trigger's presses.
        .on_press(|s: &mut State, tx: &mut Tx| {
            // Instant mount: skip the popover's ~300ms fade-in.
            tx.instant();
            s.account_confirm_sign_out = false;
            s.toggle_popover(crate::state::Pop::Account);
        });
    let k = theme::kit(t);
    let account_pop = rune_kit::Popover::new("account")
        .trigger(account_row)
        .label("Account")
        .child(crate::popovers::account_content(s, t))
        .open(account_open)
        .placement(rune_kit::Placement::Top)
        .arrow(true)
        .on_close(|s: &mut State| {
            s.popover = None;
            s.account_confirm_sign_out = false;
        })
        .build(&k, layer);
    let mut sidebar = col()
        .key("sidebar")
        .w(240.0)
        .h_full()
        .fill(t.sidebar)
        .px(12.0)
        .pt(16.0)
        .pb(12.0)
        .gap(2.0)
        .child(
            row()
                .key("logo")
                .w_full()
                .role("button")
                .label("Ferrite — Home")
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .h(36.0)
                .px(10.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .child(app_icon_el(s, 28.0, t))
                .child(text("Ferrite").font(ty::WORDMARK).color(t.text))
                .on_press(|s: &mut State| s.open_page(Page::Home)),
        )
        .child(el().h(14.0))
        .child(nav_list);
    let mut pinned_rows = col().key("pinned-list").gap(2.0);
    let mut has_pinned = false;
    for pinned_id in &s.settings.pinned_playlists {
        let Some(p) = s.playlists.iter().find(|p| &p.id == pinned_id) else {
            continue;
        };
        has_pinned = true;
        let active = pinned_active == Some(p.id.as_str());
        let open_id = p.id.clone();
        let art = crate::model::pick_image(&p.images, 96);
        let rail = el().w(3.0).h(16.0).radius(1.5).fill(if active {
            t.accent
        } else {
            rune::Color::TRANSPARENT
        });
        pinned_rows = pinned_rows.child(
            row()
                .key(format!("pinned-{}", p.id))
                .role("button")
                .label(p.name.clone())
                .help(p.name.clone())
                .checked(active)
                .focusable(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, t.accent)
                .w_full()
                .h(36.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .fill(if active {
                    t.selected
                } else {
                    rune::Color::TRANSPARENT
                })
                .cursor(rune::Cursor::Pointer)
                .hover(if active { t.selected_hover } else { t.hover })
                .child(row().gap(5.0).center_y().child(rail).child(widgets::art_el(
                    s,
                    art.as_deref(),
                    24.0,
                    4.0,
                    t,
                )))
                .child(
                    text(p.name.clone())
                        .font(if active {
                            ty::SIDEBAR_ACTIVE
                        } else {
                            ty::SIDEBAR
                        })
                        .color(if active { t.text } else { t.text_secondary })
                        .single_line()
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .on_press(move |s: &mut State| s.open_playlist(open_id.clone())),
        );
    }
    if has_pinned {
        sidebar = sidebar.child(
            col()
                .key("pinned-section")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(4.0)
                .pt(6.0)
                .child(el().h(1.0).fill(t.border).mx(8.0))
                .child(
                    row()
                        .pl(16.0)
                        .pr(8.0)
                        .pt(6.0)
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::PIN, 12.0).color(t.text_faint))
                        .child(text("PINNED").font(ty::LABEL_CAPS).color(t.text_faint)),
                )
                .child(
                    col()
                        .key("pinned-scroll")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(rune::ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(pinned_rows)
                        .scroll_bar_styled(theme::scroll_style(t)),
                ),
        );
    } else {
        sidebar = sidebar.child(el().grow(1.0));
    }
    let sidebar = sidebar
        .child(el().h(1.0).fill(t.border).mx(8.0).my(4.0))
        .child(
            widgets::nav_button_row(&icons::GEAR, "Settings", active == Page::Settings, t)
                .on_press(|s: &mut State| s.open_page(Page::Settings)),
        )
        .child(account_pop);
    let mut main = col().key("main").grow(1.0).min_w(0.0).h_full().fill(t.bg);
    if let Some(status) = &s.status {
        let good = status.starts_with("Added to ");
        let short: String = if status.chars().count() > 240 {
            let mut s240: String = status.chars().take(239).collect();
            s240.push('\u{2026}');
            s240
        } else {
            status.clone()
        };
        main = main.child(
            row()
                .key("status-row")
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(10.0)
                .center_y()
                .fill(t.bar)
                .border(1.0, t.border)
                .child(
                    el().w(3.0)
                        .h(28.0)
                        .radius(1.5)
                        .fill(if good { t.accent } else { t.danger }),
                )
                .child(
                    text(short)
                        .font(ty::BODY)
                        .color(if good { t.accent } else { t.danger })
                        .single_line()
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    widgets::icon_btn(&icons::X, "Dismiss", 32.0, t, false)
                        .key("status-dismiss")
                        .on_press(|s: &mut State| {
                            // Only poll-sourced errors get a remembered identity;
                            // dismissing a success must not suppress future errors.
                            if let Some(st) = &s.status
                                && !st.starts_with("Added to ")
                            {
                                s.status_dismissed = Some(st.clone());
                            }
                            s.status = None;
                            s.status_set_at = None;
                        }),
                ),
        );
    }
    if matches!(s.page, Page::Detail | Page::Eq) {
        main = main.child(
            row()
                .key("back-row")
                .role("button")
                .label(back_label(s))
                .focusable(true)
                .press_on_return()
                .self_start()
                .w_fit()
                .max_w_full()
                .mt(6.0)
                .ml(12.0)
                .h(36.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(8.0)
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .focus_ring(2.0, 2.0, t.accent)
                .child(icon(&icons::CHEVRON_LEFT, 16.0).color(t.text_secondary))
                .child(widgets::nav_row_text(back_label(s), t))
                .on_press(|s: &mut State| s.back()),
        );
    }
    main = main.child(
        col()
            .key("page")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(page_content(s, t, fullscreen)),
    );
    if s.show_create_playlist {
        let k = theme::kit(t);
        let mut name_field = text_input(&s.new_playlist_name, ty::BODY)
            .key("new-playlist-name")
            .label("Playlist name")
            .single_line()
            .autofocus()
            .placeholder("My new playlist", t.text_faint)
            .color(t.text)
            .w_full()
            .h(42.0)
            .padding(11.0)
            .radius(8.0)
            .fill(t.raised)
            .border(
                1.0,
                if s.create_playlist_error.is_some() {
                    t.danger
                } else {
                    t.border
                },
            )
            .on_edit(|s: &mut State| &mut s.new_playlist_name)
            .on_submit(|s: &mut State, _tx| s.create_playlist());
        if s.creating_playlist {
            name_field = name_field.disabled(true);
        }
        let mut dialog_body = col().gap(10.0).child(name_field);
        if let Some(err) = &s.create_playlist_error {
            dialog_body =
                dialog_body.child(text(err.clone()).font(ty::BODY).color(t.danger).wrap());
        }
        let name_empty = s.new_playlist_name.text.trim().is_empty();
        let mut cancel = el()
            .key("cancel-playlist")
            .role("button")
            .label("Cancel")
            .h(38.0)
            .px(16.0)
            .radius(8.0)
            .fill(t.raised)
            .border(1.0, t.border)
            .center()
            .child(text("Cancel").font(ty::ROW_TITLE).color(t.text));
        if s.creating_playlist {
            cancel = cancel.disabled(true);
        } else {
            cancel = cancel
                .focusable(true)
                .press_on_return()
                .cursor(rune::Cursor::Pointer)
                .hover(t.hover)
                .on_press(|s: &mut State| s.close_create_playlist());
        }
        let mut create = el()
            .key("confirm-playlist")
            .role("button")
            .label("Create playlist")
            .h(38.0)
            .px(16.0)
            .radius(8.0)
            .center();
        create = if s.creating_playlist {
            create.disabled(true).fill(t.raised).child(
                text("Creating…")
                    .font(ty::ROW_TITLE)
                    .color(t.text_secondary),
            )
        } else if name_empty {
            create
                .disabled(true)
                .fill(t.raised)
                .child(text("Create").font(ty::ROW_TITLE).color(t.text_faint))
        } else {
            create
                .focusable(true)
                .press_on_return()
                .fill(t.accent)
                .cursor(rune::Cursor::Pointer)
                .child(text("Create").font(ty::ROW_TITLE).color(t.accent_ink))
                .on_press(|s: &mut State| s.create_playlist())
        };
        let actions = row().gap(8.0).justify_end().child(cancel).child(create);
        rune_kit::Dialog::new("create-playlist", "New playlist")
            .description("A private playlist, added to your library.")
            .width(400.0)
            .fit()
            .body_padded(true)
            .close_disabled(s.creating_playlist)
            .open(true)
            .on_close(|s: &mut State| {
                if !s.creating_playlist {
                    s.close_create_playlist();
                }
            })
            .child(dialog_body)
            .footer(actions)
            .build(&k, layer);
    }
    if s.lyrics_timing_open {
        crate::lyrics::timing_dialog(s, t, layer);
    }
    let full_lyrics = s.lyrics.open && s.lyrics.full;
    let body = if full_lyrics {
        crate::lyrics::panel(s, t, layer, window_size)
    } else {
        let mut body = row()
            .key("body")
            .grow(1.0)
            .min_h(0.0)
            .child(sidebar)
            .child(main);
        if s.lyrics.open {
            body = body
                .child(crate::lyrics::resize_handle(s, t))
                .child(crate::lyrics::panel(s, t, layer, window_size));
        }
        body
    };
    let mut shell_el = col().key("shell").w_full().h_full().fill(t.bg).child(body);
    if !full_lyrics {
        shell_el = shell_el.child(player_bar::bar(s, t, layer));
    }
    if s.settings.borderless && !fullscreen {
        // Frameless window: supply our own top drag strip and 8-way edge resize
        // grips since there is no native title bar or resize border.
        const EDGE: f32 = 6.0;
        const CORNER: f32 = 12.0;
        shell_el = shell_el
            .child({
                let mut drag = el()
                    .key("window-drag")
                    .pin(Some(CORNER), Some(EDGE), Some(CORNER), None)
                    .h(10.0)
                    .window_drag()
                    .center()
                    .child(
                        el().w(40.0)
                            .h(3.0)
                            .radius(1.5)
                            .fill(t.text_faint.alpha(0.45)),
                    );
                if full_lyrics {
                    drag = drag
                        .live_opacity(s.lyrics_chrome_live.smooth(rune::Spring::new(0.24, 0.0)));
                }
                drag
            })
            .child(
                el().key("resize-n")
                    .pin(Some(CORNER), Some(0.0), Some(CORNER), None)
                    .h(EDGE)
                    .window_resize(ResizeEdge::North),
            )
            .child(
                el().key("resize-s")
                    .pin(Some(CORNER), None, Some(CORNER), Some(0.0))
                    .h(EDGE)
                    .window_resize(ResizeEdge::South),
            )
            .child(
                el().key("resize-w")
                    .pin(Some(0.0), Some(CORNER), None, Some(CORNER))
                    .w(EDGE)
                    .window_resize(ResizeEdge::West),
            )
            .child(
                el().key("resize-e")
                    .pin(None, Some(CORNER), Some(0.0), Some(CORNER))
                    .w(EDGE)
                    .window_resize(ResizeEdge::East),
            )
            .child(
                el().key("resize-nw")
                    .pin(Some(0.0), Some(0.0), None, None)
                    .size(CORNER, CORNER)
                    .window_resize(ResizeEdge::NorthWest),
            )
            .child(
                el().key("resize-ne")
                    .pin(None, Some(0.0), Some(0.0), None)
                    .size(CORNER, CORNER)
                    .window_resize(ResizeEdge::NorthEast),
            )
            .child(
                el().key("resize-sw")
                    .pin(Some(0.0), None, None, Some(0.0))
                    .size(CORNER, CORNER)
                    .window_resize(ResizeEdge::SouthWest),
            )
            .child(
                el().key("resize-se")
                    .pin(None, None, Some(0.0), Some(0.0))
                    .size(CORNER, CORNER)
                    .window_resize(ResizeEdge::SouthEast),
            );
    }
    shell_el
}

fn page_content(s: &State, t: &Theme, fullscreen: bool) -> El {
    match s.page {
        Page::Home => pages::home_page(s, t),
        Page::Liked => pages::liked_page(s, t),
        Page::Playlists => pages::playlists_page(s, t),
        Page::Albums => pages::albums_page(s, t),
        Page::Artists => pages::artists_page(s, t),
        Page::Search => crate::search::search_page(s, t),
        Page::Settings => crate::settings::settings_page(s, t, fullscreen),
        Page::Eq => crate::eq_page::eq_page(s, t),
        Page::Detail => crate::detail::detail_page(s, t),
    }
}

pub(crate) fn product_label(product: &str) -> String {
    match product {
        "" => "Spotify account".to_string(),
        "premium" => "Premium account".to_string(),
        "free" => "Free account".to_string(),
        _ => "Spotify account".to_string(),
    }
}
