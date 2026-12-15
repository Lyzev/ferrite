//! Ferrite — a native Spotify client on Rune (Windows and Linux).
//! `cargo run` opens the window; `-- --snap out.png --scene library` renders headlessly.

#![forbid(unsafe_code)]

mod api;
mod auth;
mod collection;
mod detail;
mod eq;
mod eq_page;
// Icon catalog defined up front; transport/context glyphs are used from M2.1 on.
#[allow(dead_code)]
mod icons;
mod img;
mod keys;
mod library;
mod login;
mod menus;
mod model;
#[cfg(target_os = "linux")]
mod mpris;
mod pages;
mod playback;
mod popovers;
mod queue_ops;
mod player;
mod player_events;
mod player_api;
mod player_bar;
mod search;
mod settings;
mod state;
mod store;
mod theme;
mod tracklist;
mod view;
mod widgets;

use model::{Device, PlayerSnapshot, RepeatMode, TrackRow};
use rune::{App, AppSpec, Cx, El};
use state::{Page, State, TrackMenu};

fn view(s: &State, cx: &mut Cx<State>) -> El {
    view::root(s, cx)
}

fn sign_in_fixture(s: &mut State) {
    s.display_name = Some("Fixture Listener".to_string());
    s.product = "premium".to_string();
    s.user_id = "fixture-user".to_string();
}

fn fixture_track(id: &str, title: &str, artist: &str, album: &str, duration_ms: u64) -> TrackRow {
    TrackRow {
        id: id.to_string(),
        uri: format!("spotify:track:{id}"),
        title: title.to_string(),
        artist: artist.to_string(),
        album_title: album.to_string(),
        album_id: format!("album-{id}"),
        artist_id: String::new(),
        duration_ms,
        images: Vec::new(),
        played_at_label: String::new(),
    }
}

fn seed_library_fixture(s: &mut State) {
    s.liked = vec![
        fixture_track(
            "t1",
            "Midnight Run",
            "The Example Band",
            "Night Drive",
            227_000,
        ),
        fixture_track("t2", "Paper Planes", "Ana Silva", "Origami", 184_000),
        fixture_track("t3", "Low Sun", "Kveld", "North", 243_000),
        fixture_track("t4", "Static Bloom", "Mira Chen", "Signals", 199_000),
        fixture_track(
            "t5",
            "Harbor Lights",
            "The Example Band",
            "Night Drive",
            212_000,
        ),
    ];
    s.liked_total = 1284;
    for track in &s.liked {
        s.like_state.insert(track.uri.clone(), true);
    }
    s.playlists = vec![model::PlaylistSummary {
        id: "p1".to_string(),
        name: "Focus Beats".to_string(),
        owner: model::RawUser {
            display_name: "Fixture Listener".to_string(),
        },
        images: Vec::new(),
        tracks: model::TrackCount { total: 42 },
        items: model::TrackCount { total: 42 },
    }];
    s.playlists_total = 1;
    s.version += 1;
}

fn main() {
    rune::set_app_id("dev.ferrite.Ferrite");
    if !rune::single_instance("dev.ferrite.Ferrite") {
        return;
    }
    let mut spec = AppSpec::new(
        "Ferrite",
        (1280.0, 800.0),
        || unreachable!("state comes from App::init"),
        view,
    );
    spec.min_size = Some((1024.0, 600.0));
    spec.setup = Some(|s: &mut State, waker| s.attach_setup(waker));
    spec.poll = Some(state::poll);
    spec.scenes = &[
        ("logged-out", |s: &mut State| {
            s.display_name = None;
            s.page = Page::Liked;
        }),
        ("library", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
        }),
        ("playing", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
            let track = fixture_track(
                "t1",
                "Midnight Run",
                "The Example Band",
                "Night Drive",
                227_000,
            );
            let ctx = s.liked_context_uri();
            s.playback.show(PlayerSnapshot {
                context_uri: Some(ctx),
                track: Some(track),
                is_playing: true,
                progress_ms: 64_000,
                duration_ms: 227_000,
                shuffle: false,
                repeat: RepeatMode::Off,
                device: Some(Device {
                    id: "fixture-device".to_string(),
                    name: "Fixture Speaker".to_string(),
                    kind: "Speaker".to_string(),
                    volume_percent: Some(65),
                }),
            });
        }),
        ("search", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.search_results.tracks = s.liked.clone();
            s.search_ran = true;
            s.page = Page::Search;
        }),
        ("devices", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
            s.devices = vec![
                Device {
                    id: "fixture-phone".to_string(),
                    name: "Alex's Phone".to_string(),
                    kind: "Smartphone".to_string(),
                    volume_percent: Some(80),
                },
                Device {
                    id: "fixture-speaker".to_string(),
                    name: "Living Room Speaker".to_string(),
                    kind: "Speaker".to_string(),
                    volume_percent: Some(45),
                },
            ];
            s.popover = Some(state::Pop::Devices);
        }),
        ("account-menu", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
            s.popover = Some(state::Pop::Account);
        }),
        ("home", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.home_recent = s.liked.clone();
            s.home_top_tracks = s.liked.iter().rev().cloned().collect();
            s.home_top_artists = vec![
                model::ArtistSummary {
                    id: "artist-1".to_string(),
                    name: "Taylor Swift".to_string(),
                    images: Vec::new(),
                },
                model::ArtistSummary {
                    id: "artist-2".to_string(),
                    name: "Marshmello".to_string(),
                    images: Vec::new(),
                },
            ];
            s.home_recent[0].played_at_label = "26m ago".to_string();
            s.home_recent[1].played_at_label = "2h ago".to_string();
            s.home_recent[2].played_at_label = "yesterday".to_string();
            s.page = Page::Home;
        }),
        ("context-menu", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
            s.context_menu = Some(TrackMenu {
                track: s.liked[0].clone(),
                press: rune::PointerPress { x: 900.0, y: 330.0 },
                context_uri: s.liked_context_uri(),
                playlist_id: None,
                add_playlist_open: false,
            });
        }),
        ("queue-popover", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
            s.queue_tracks = s.liked.iter().skip(1).take(3).cloned().collect();
            s.popover = Some(state::Pop::Queue);
        }),
        ("settings", |s: &mut State| {
            sign_in_fixture(s);
            s.page = Page::Settings;
        }),
        ("create-playlist", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Playlists;
            s.show_create_playlist = true;
        }),
        ("paused", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
            let track = fixture_track("t1", "Midnight Run", "The Example Band", "Night Drive", 227_000);
            let ctx = s.liked_context_uri();
            s.playback.show(PlayerSnapshot {
                context_uri: Some(ctx),
                track: Some(track),
                is_playing: false,
                progress_ms: 64_000,
                duration_ms: 227_000,
                shuffle: true,
                repeat: RepeatMode::Track,
                device: Some(Device {
                    id: "fixture-device".to_string(),
                    name: "Fixture Speaker".to_string(),
                    kind: "Speaker".to_string(),
                    volume_percent: Some(45),
                }),
            });
        }),
        ("pending", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
            let track = fixture_track("t1", "Midnight Run", "The Example Band", "Night Drive", 227_000);
            let ctx = s.liked_context_uri();
            s.playback.show(PlayerSnapshot {
                context_uri: Some(ctx),
                track: Some(track),
                is_playing: false,
                progress_ms: 64_000,
                duration_ms: 227_000,
                shuffle: false,
                repeat: RepeatMode::Off,
                device: Some(Device {
                    id: "fixture-device".to_string(),
                    name: "Fixture Speaker".to_string(),
                    kind: "Speaker".to_string(),
                    volume_percent: Some(45),
                }),
            });
            s.playback.play_pending = Some(true);
        }),
        ("eq", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Eq;
            s.origin_page = Some(Page::Liked);
        }),
        ("detail", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Detail;
            s.origin_page = Some(Page::Playlists);
            s.detail = Some(state::Detail::Playlist {
                id: "p1".to_string(),
                name: "Focus Beats".to_string(),
                description: "ESN CODE: ASCHER    GYMSHARK CODE: ASCHER10   deep focus, no lyrics".to_string(),
                owner: "Fixture Listener".to_string(),
                images: Vec::new(),
                total: 42,
                tracks: s.liked.clone(),
            });
        }),
        ("detail-artist", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Detail;
            s.origin_page = Some(Page::Artists);
            s.detail = Some(state::Detail::Artist {
                artist: model::ArtistSummary {
                    id: "artist-1".to_string(),
                    name: "Taylor Swift".to_string(),
                    images: Vec::new(),
                },
                albums: vec![model::AlbumSummary {
                    id: "alb-1".to_string(),
                    name: "Folklore".to_string(),
                    uri: "spotify:album:alb-1".to_string(),
                    images: Vec::new(),
                    artists: Vec::new(),
                    release_date: "2020-07-24".to_string(),
                    total_tracks: 16,
                    album_group: "album".to_string(),
                }],
                total: 1,
            });
        }),
        // Live-account scenes (need a stored token): login kicks in on_ready, then the
        // page's first fetch lands before the snap settles.
        ("live-playlists", |s: &mut State| s.page = Page::Playlists),
        ("live-albums", |s: &mut State| s.page = Page::Albums),
        ("live-artists", |s: &mut State| s.page = Page::Artists),
    ];
    let app = App::new(spec)
        .color_scheme(rune::ColorScheme::System)
        .media_keys()
        .on_key_capture(keys::handle_key_capture);
    let handle = app.handle();
    let init_handle = handle.clone();
    app.init(move || State::new(init_handle))
        .on_ready(move |_| {
            handle.update(|s, tx| {
                tx.instant();
                s.kick_saved_login();
                if s.display_name.is_none() {
                    tx.focus("client-id", true);
                }
            })
        })
        .run();
}
