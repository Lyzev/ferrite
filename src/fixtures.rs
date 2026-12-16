//! Headless development scenes for `--snap` / `--scene` (debug builds only).

use crate::model::{
    AlbumSummary, ArtistSummary, Device, PlayerSnapshot, PlaylistSummary, RepeatMode, TrackCount,
    TrackRow,
};
use crate::state::{Detail, Page, Pop, State, TrackMenu};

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
    s.playlists = vec![PlaylistSummary {
        id: "p1".to_string(),
        name: "Focus Beats".to_string(),
        owner: crate::model::RawUser {
            display_name: "Fixture Listener".to_string(),
        },
        images: Vec::new(),
        tracks: TrackCount { total: 42 },
        items: TrackCount { total: 42 },
    }];
    s.playlists_total = 1;
    s.version += 1;
}

fn snapshot(
    s: &mut State,
    track: TrackRow,
    playing: bool,
    shuffle: bool,
    repeat: RepeatMode,
    volume: u32,
) {
    let ctx = s.liked_context_uri();
    s.playback.show(PlayerSnapshot {
        context_uri: Some(ctx),
        track: Some(track),
        is_playing: playing,
        progress_ms: 64_000,
        duration_ms: 227_000,
        shuffle,
        repeat,
        device: Some(Device {
            id: "fixture-device".to_string(),
            name: "Fixture Speaker".to_string(),
            kind: "Speaker".to_string(),
            volume_percent: Some(volume),
        }),
    });
}

type Scene = (&'static str, fn(&mut State));

pub fn scenes() -> &'static [Scene] {
    &[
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
            snapshot(s, track, true, false, RepeatMode::Off, 65);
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
                    name: "Fixture Phone".to_string(),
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
            s.popover = Some(Pop::Devices);
        }),
        ("account-menu", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.page = Page::Liked;
            s.popover = Some(Pop::Account);
        }),
        ("home", |s: &mut State| {
            sign_in_fixture(s);
            seed_library_fixture(s);
            s.home_recent = s.liked.clone();
            s.home_top_tracks = s.liked.iter().rev().cloned().collect();
            s.home_top_artists = vec![
                ArtistSummary {
                    id: "artist-1".to_string(),
                    name: "First Artist".to_string(),
                    images: Vec::new(),
                },
                ArtistSummary {
                    id: "artist-2".to_string(),
                    name: "Second Artist".to_string(),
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
            s.popover = Some(Pop::Queue);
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
            let track = fixture_track(
                "t1",
                "Midnight Run",
                "The Example Band",
                "Night Drive",
                227_000,
            );
            snapshot(s, track, false, true, RepeatMode::Track, 45);
        }),
        ("pending", |s: &mut State| {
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
            snapshot(s, track, false, false, RepeatMode::Off, 45);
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
            s.detail = Some(Detail::Playlist {
                id: "p1".to_string(),
                name: "Focus Beats".to_string(),
                description: "Sample playlist for headless layout checks.".to_string(),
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
            s.detail = Some(Detail::Artist {
                artist: ArtistSummary {
                    id: "artist-1".to_string(),
                    name: "First Artist".to_string(),
                    images: Vec::new(),
                },
                albums: vec![AlbumSummary {
                    id: "alb-1".to_string(),
                    name: "Fixture Album".to_string(),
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
    ]
}
