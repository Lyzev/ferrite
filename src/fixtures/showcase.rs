//! Taylor Swift playlist showcase fixtures shared by the debug scenes used for
//! README screenshots. Account and playlist names are placeholders.

use super::*;
use crate::eq::EqSettings;
use crate::lyrics::{LyricLine, LyricsState, LyricsStatus};
use crate::store::Settings;

pub(super) const PLAYLIST_ID: &str = "taylor-swift";
pub(super) const PLAYLIST_NAME: &str = "Taylor Swift";
const OWNER: &str = "Listener";
pub(super) const STYLE_ID: &str = "0ug5NqcwcFR2xrfTkc7k8e";
pub(super) const SHOWCASE_PROGRESS_MS: u64 = 65_500;

const PLAYLIST_MOSAIC: &str = "ab67616d00001e0252b2a3824413eefe9e33817aab67616d00001e0260cb9332e8c8c7d8e50854b3ab67616d00001e0295f754318336a07e85ec59bcab67616d00001e02e1bc852a04501952c765d5cd";

fn img(url: String, width: u32) -> Img {
    Img { url, width }
}

fn playlist_art() -> Vec<Img> {
    vec![
        img(format!("https://mosaic.scdn.co/640/{PLAYLIST_MOSAIC}"), 640),
        img(format!("https://mosaic.scdn.co/300/{PLAYLIST_MOSAIC}"), 300),
        img(format!("https://mosaic.scdn.co/60/{PLAYLIST_MOSAIC}"), 60),
    ]
}

fn track_art(hash: &str) -> Vec<Img> {
    vec![
        img(
            format!("https://i.scdn.co/image/ab67616d0000b273{hash}"),
            640,
        ),
        img(
            format!("https://i.scdn.co/image/ab67616d00001e02{hash}"),
            300,
        ),
        img(
            format!("https://i.scdn.co/image/ab67616d00004851{hash}"),
            64,
        ),
    ]
}

#[allow(clippy::too_many_arguments)]
fn track(
    id: &str,
    title: &str,
    artist: &str,
    album: &str,
    album_id: &str,
    artist_id: &str,
    duration_ms: u64,
    hash: &str,
) -> TrackRow {
    TrackRow {
        id: id.to_string(),
        uri: format!("spotify:track:{id}"),
        title: title.to_string(),
        artist: artist.to_string(),
        album_title: album.to_string(),
        album_id: album_id.to_string(),
        artist_id: artist_id.to_string(),
        artists: vec![crate::model::RawArtist {
            id: artist_id.to_string(),
            name: artist.to_string(),
        }],
        duration_ms,
        images: track_art(hash),
        played_at_label: String::new(),
        streams: None,
    }
}

fn tracks() -> Vec<TrackRow> {
    vec![
        track(
            "2PBghI9zJkQEWBzMSMo2Ki",
            "Speak Now",
            "Taylor Swift",
            "Speak Now (Deluxe Package)",
            "6S6JQWzUrJVcJLK4fi74Fw",
            "06HL4z0CvFAxyc27GXpf02",
            240773,
            "e1bc852a04501952c765d5cd",
        ),
        track(
            "6aQrB8kaWyaCj9RYB7Rh5L",
            "Fifteen",
            "Taylor Swift",
            "Fearless (Big Machine Radio Release Special)",
            "3EzFY9Rg0PpbADMth746zi",
            "06HL4z0CvFAxyc27GXpf02",
            295333,
            "60cb9332e8c8c7d8e50854b3",
        ),
        track(
            "6RvRzl1YJTDnUvdOtV21IK",
            "Wonderland",
            "Taylor Swift",
            "1989 (Deluxe)",
            "1yGbNOtRIgdIiGHOEBaZWf",
            "06HL4z0CvFAxyc27GXpf02",
            245560,
            "52b2a3824413eefe9e33817a",
        ),
        track(
            "6VsvKPJ4xjVNKpI8VVZ3SV",
            "invisible string",
            "Taylor Swift",
            "folklore",
            "2fenSS68JI1h4Fo296JfGr",
            "06HL4z0CvFAxyc27GXpf02",
            252880,
            "95f754318336a07e85ec59bc",
        ),
        track(
            "2j7wI9QWrP8cjKDdOLVQTU",
            "Babylon",
            "Taylor Swift",
            "The Life of a Showgirl: The Encore",
            "4hF2gTGuPYlykYuphDxi8J",
            "06HL4z0CvFAxyc27GXpf02",
            219365,
            "cf3de6b538d8b1ed73a4d5d1",
        ),
        track(
            "11hcBLPtbMp4aQI6zGQLub",
            "Patient Zero",
            "Taylor Swift",
            "The Life of a Showgirl: The Encore",
            "4hF2gTGuPYlykYuphDxi8J",
            "06HL4z0CvFAxyc27GXpf02",
            225868,
            "cf3de6b538d8b1ed73a4d5d1",
        ),
        track(
            "2CYVETnhM9aytqrazYYwrK",
            "Mr. Perfectly Fine (Taylor’s Version) (From The Vault)",
            "Taylor Swift",
            "Fearless (Taylor's Version)",
            "4hDok0OAJd57SGIT8xuWJH",
            "06HL4z0CvFAxyc27GXpf02",
            277591,
            "a48964b5d9a3d6968ae3e0de",
        ),
        track(
            "64FzgoLZ3oXu2SriZblHic",
            "Bad Blood (Taylor's Version)",
            "Taylor Swift",
            "1989 (Taylor's Version)",
            "64LU4c1nfjz1t4VnGhagcg",
            "06HL4z0CvFAxyc27GXpf02",
            211103,
            "4110bfab1185fdfc9dfc2cf0",
        ),
        track(
            "0VwNdo84DaVYLIkbVO86ND",
            "We Are Never Ever Getting Back Together",
            "Taylor Swift",
            "Red (Big Machine Radio Release Special)",
            "4jTYApZPMapg56gRycOn0D",
            "06HL4z0CvFAxyc27GXpf02",
            193146,
            "1c248e90c3e569f90aef9dec",
        ),
        track(
            "0V3wPSX9ygBnCm8psDIegu",
            "Anti-Hero",
            "Taylor Swift",
            "Midnights",
            "151w1FgRZfnKZA9FEcg9Z3",
            "06HL4z0CvFAxyc27GXpf02",
            200690,
            "bb54dde68cd23e2a268ae0f5",
        ),
        track(
            "09cM9BjyNFizKUOXh6j9rT",
            "Sparks Fly",
            "Taylor Swift",
            "Speak Now (Deluxe Package)",
            "6S6JQWzUrJVcJLK4fi74Fw",
            "06HL4z0CvFAxyc27GXpf02",
            260946,
            "e1bc852a04501952c765d5cd",
        ),
        track(
            "10nqz67NQWWa7XPq7ycihi",
            "Welcome To New York",
            "Taylor Swift",
            "1989",
            "5fy0X0JmZRZnVa2UEicIOl",
            "06HL4z0CvFAxyc27GXpf02",
            212600,
            "b7e976d2b35c767f9012cb72",
        ),
        track(
            "55mh9j2aB7xZ1Oh463gK8k",
            "Better Than Revenge",
            "Taylor Swift",
            "Speak Now (Deluxe Package)",
            "6S6JQWzUrJVcJLK4fi74Fw",
            "06HL4z0CvFAxyc27GXpf02",
            217173,
            "e1bc852a04501952c765d5cd",
        ),
        track(
            "1D4PL9B8gOg78jiHg3FvBb",
            "Love Story",
            "Taylor Swift",
            "Fearless (Big Machine Radio Release Special)",
            "3EzFY9Rg0PpbADMth746zi",
            "06HL4z0CvFAxyc27GXpf02",
            236266,
            "60cb9332e8c8c7d8e50854b3",
        ),
        track(
            "1n8rB9AhxiAvVP1E2c3yOd",
            "Come Back...Be Here",
            "Taylor Swift",
            "Red (Deluxe Edition)",
            "1KVKqWeRuXsJDLTW0VuD29",
            "06HL4z0CvFAxyc27GXpf02",
            223920,
            "254c8a09649551438b20f4c0",
        ),
        track(
            "53iuhJlwXhSER5J2IYYv1W",
            "The Fate of Ophelia",
            "Taylor Swift",
            "The Life of a Showgirl",
            "4a6NzYL1YHRUgx9e3YZI6I",
            "06HL4z0CvFAxyc27GXpf02",
            226073,
            "d7812467811a7da6e6a44902",
        ),
        track(
            "3sqrvkNC6IPTIXvvbx9Arw",
            "Enchanted",
            "Taylor Swift",
            "Speak Now (Deluxe Package)",
            "6S6JQWzUrJVcJLK4fi74Fw",
            "06HL4z0CvFAxyc27GXpf02",
            352200,
            "e1bc852a04501952c765d5cd",
        ),
        track(
            "0ug5NqcwcFR2xrfTkc7k8e",
            "Style",
            "Taylor Swift",
            "1989 (Deluxe)",
            "1yGbNOtRIgdIiGHOEBaZWf",
            "06HL4z0CvFAxyc27GXpf02",
            231000,
            "52b2a3824413eefe9e33817a",
        ),
        track(
            "1GEBsLDvJGw7kviySRI6GX",
            "You Belong With Me",
            "Taylor Swift",
            "Fearless (Big Machine Radio Release Special)",
            "3EzFY9Rg0PpbADMth746zi",
            "06HL4z0CvFAxyc27GXpf02",
            232120,
            "60cb9332e8c8c7d8e50854b3",
        ),
        track(
            "1kHVme7OVyPqhtdiLj2SI4",
            "Cruel Summer",
            "Taylor Swift",
            "The Cruelest Summer",
            "12A1Byk8EpqzaHSw12nKyW",
            "06HL4z0CvFAxyc27GXpf02",
            178425,
            "905c0872bdf4e1787a6bb5da",
        ),
        track(
            "3WC5CVAahvn98hiseoIvbw",
            "22",
            "Taylor Swift",
            "Red (Deluxe Edition)",
            "1KVKqWeRuXsJDLTW0VuD29",
            "06HL4z0CvFAxyc27GXpf02",
            232120,
            "254c8a09649551438b20f4c0",
        ),
        track(
            "0cqRj7pUJDkTCEsJkx8snD",
            "Shake It Off",
            "Taylor Swift",
            "1989 (Deluxe)",
            "1yGbNOtRIgdIiGHOEBaZWf",
            "06HL4z0CvFAxyc27GXpf02",
            219200,
            "52b2a3824413eefe9e33817a",
        ),
        track(
            "3fVnlF4pGqWI9flVENcT28",
            "Wildest Dreams",
            "Taylor Swift",
            "1989",
            "5fy0X0JmZRZnVa2UEicIOl",
            "06HL4z0CvFAxyc27GXpf02",
            220440,
            "b7e976d2b35c767f9012cb72",
        ),
        track(
            "1u8c2t2Cy7UBoG4ArRcF5g",
            "Blank Space",
            "Taylor Swift",
            "1989 (Deluxe)",
            "1yGbNOtRIgdIiGHOEBaZWf",
            "06HL4z0CvFAxyc27GXpf02",
            231826,
            "52b2a3824413eefe9e33817a",
        ),
        track(
            "55n9yjI6qqXh5F2mYvUc2y",
            "I Don’t Wanna Live Forever (Fifty Shades Darker)",
            "ZAYN, Taylor Swift",
            "reputation Stadium Tour Surprise Song Playlist",
            "1MPAXuTVL2Ej5x0JHiSPq8",
            "5ZsFI1h6hIdQRw2ti0hz81",
            247160,
            "63d77f99117b28af9f656918",
        ),
        track(
            "3lKZf71jeNi14udIFPJ29V",
            "I Knew You Were Trouble.",
            "Taylor Swift",
            "Red (Deluxe Edition)",
            "1KVKqWeRuXsJDLTW0VuD29",
            "06HL4z0CvFAxyc27GXpf02",
            219720,
            "254c8a09649551438b20f4c0",
        ),
        track(
            "0cITLOYn1Sv4q27zZPqlNK",
            "Red",
            "Taylor Swift",
            "Red",
            "1EoDsNmgTLtmwe1BDAVxV5",
            "06HL4z0CvFAxyc27GXpf02",
            220826,
            "96384c98ac4f3e7c2440f5b5",
        ),
        track(
            "0fM9dEhUFV4MHDuJgrcfOv",
            "How You Get The Girl",
            "Taylor Swift",
            "1989 (Deluxe)",
            "1yGbNOtRIgdIiGHOEBaZWf",
            "06HL4z0CvFAxyc27GXpf02",
            247533,
            "52b2a3824413eefe9e33817a",
        ),
        track(
            "47HtKpfzpAt8rQjjXWotFj",
            "Forever & Always",
            "Taylor Swift",
            "Fearless",
            "2dqn5yOQWdyGwOpOIi9O4x",
            "06HL4z0CvFAxyc27GXpf02",
            225320,
            "7b25c072237f29ee50025fdc",
        ),
        track(
            "2okho7vU7Nsq1UZD0kgIMi",
            "Fearless",
            "Taylor Swift",
            "Fearless (Platinum Edition)",
            "2gP2LMVcIFgVczSJqn340t",
            "06HL4z0CvFAxyc27GXpf02",
            242000,
            "73b565ab9d713e8d5586aac2",
        ),
        track(
            "6dTA6y0C2ReQklntzZl8l3",
            "The Story Of Us (Taylor's Version)",
            "Taylor Swift",
            "Speak Now (Taylor's Version)",
            "5AEDGbliTTfjOB8TSm1sxt",
            "06HL4z0CvFAxyc27GXpf02",
            267653,
            "0b04da4f224b51ff86e0a481",
        ),
        track(
            "1NmVZsG18CzCAtw7rnV3yA",
            "Clean",
            "Taylor Swift",
            "1989 (Deluxe)",
            "1yGbNOtRIgdIiGHOEBaZWf",
            "06HL4z0CvFAxyc27GXpf02",
            271000,
            "52b2a3824413eefe9e33817a",
        ),
        track(
            "3z6XUommYDWPHeFhmhhT6j",
            "Message In A Bottle (Taylor's Version) (From The Vault)",
            "Taylor Swift",
            "Red (Taylor's Version)",
            "6kZ42qRrzov54LcAk4onW9",
            "06HL4z0CvFAxyc27GXpf02",
            225960,
            "318443aab3531a0558e79a4d",
        ),
        track(
            "6GNRkaWUB0Lwc19SdkTgx8",
            "All Too Well",
            "Taylor Swift",
            "Red (Deluxe Edition)",
            "1KVKqWeRuXsJDLTW0VuD29",
            "06HL4z0CvFAxyc27GXpf02",
            329160,
            "254c8a09649551438b20f4c0",
        ),
        track(
            "4R2kfaDFhslZEMJqAFNpdd",
            "cardigan",
            "Taylor Swift",
            "folklore",
            "2fenSS68JI1h4Fo296JfGr",
            "06HL4z0CvFAxyc27GXpf02",
            239560,
            "95f754318336a07e85ec59bc",
        ),
        track(
            "1SymEzIT3H8UZfibCs3TYi",
            "Afterglow",
            "Taylor Swift",
            "Lover",
            "1NAmidJlEaVgA3MpcPFYGq",
            "06HL4z0CvFAxyc27GXpf02",
            223293,
            "e787cffec20aa2a396a61647",
        ),
        track(
            "4pEZUytwBzha5Un6m3SCFf",
            "The Way I Loved You",
            "Taylor Swift",
            "Fearless (Platinum Edition)",
            "2gP2LMVcIFgVczSJqn340t",
            "06HL4z0CvFAxyc27GXpf02",
            244240,
            "73b565ab9d713e8d5586aac2",
        ),
        track(
            "5l6GqSxplqnZbLg0LTPQeG",
            "Back To December",
            "Taylor Swift",
            "Speak Now",
            "6Ar2o9KCqcyYF9J0aQP3au",
            "06HL4z0CvFAxyc27GXpf02",
            293040,
            "d0eae3c1661a96570f0ca7bd",
        ),
        track(
            "0L4YCNRfXAoTvdpWeH2RGj",
            "Begin Again",
            "Taylor Swift",
            "Red",
            "1EoDsNmgTLtmwe1BDAVxV5",
            "06HL4z0CvFAxyc27GXpf02",
            237613,
            "96384c98ac4f3e7c2440f5b5",
        ),
        track(
            "4x7Gxk2GfwZJcqpoVT1PbR",
            "Tell Me Why",
            "Taylor Swift",
            "Fearless (Platinum Edition)",
            "2gP2LMVcIFgVczSJqn340t",
            "06HL4z0CvFAxyc27GXpf02",
            200560,
            "73b565ab9d713e8d5586aac2",
        ),
        track(
            "3JhvYnOfKLJuWC7jEU0GmJ",
            "You're Not Sorry",
            "Taylor Swift",
            "Fearless (Platinum Edition)",
            "2gP2LMVcIFgVczSJqn340t",
            "06HL4z0CvFAxyc27GXpf02",
            261800,
            "73b565ab9d713e8d5586aac2",
        ),
    ]
}

fn style_lyrics() -> Vec<LyricLine> {
    [
        (20320, "Midnight"),
        (23420, "You come and pick me up, no headlights"),
        (30440, "Long drive"),
        (33350, "Could end in burning flames or paradise"),
        (40210, "Fade into view, oh"),
        (42950, "It's been a while since I have even heard from you"),
        (48180, "(Heard from you)"),
        (51430, "I should just tell you to leave 'cause I"),
        (54060, "Know exactly where it leads, but I"),
        (56350, "Watch us go 'round and 'round each time"),
        (59990, "You got that James Dean daydream look in your eye"),
        (64820, "And I got that red lip classic thing that you like"),
        (
            69960,
            "And when we go crashing down, we come back every time",
        ),
        (74870, "'Cause we never go out of style"),
        (77460, "We never go out of style"),
        (80060, "You got that long hair, slicked back, white t-shirt"),
        (
            84900,
            "And I got that good girl faith and a tight little skirt",
        ),
        (
            90170,
            "And when we go crashing down, we come back every time",
        ),
        (95030, "'Cause we never go out of style"),
        (97800, "We never go out of style"),
        (101270, "So it goes"),
        (104350, "He can't keep his wild eyes on the road, mm, mm"),
        (111120, "Takes me home"),
        (114400, "Lights are off, he's taking off his coat, mm yeah"),
        (120950, "I say, \"I heard, oh"),
        (
            123510,
            "That you've been out and about with some other girl",
        ),
        (128770, "Some other girl\""),
        (132320, "He says, \"What you've heard is true, but I"),
        (134660, "Can't stop thinking about you and I"),
        (137280, "I said, \"I've been there too a few times\""),
        (
            140690,
            "'Cause you got that James Dean daydream look in your eye",
        ),
        (145870, "And I got that red lip classic thing that you like"),
        (
            150700,
            "And when we go crashing down, we come back every time",
        ),
        (155630, "'Cause we never go out of style"),
        (158510, "We never go out of style"),
        (
            160810,
            "You got that long hair, slicked back, white t-shirt",
        ),
        (
            165780,
            "And I got that good girl faith and a tight little skirt",
        ),
        (
            170900,
            "And when we go crashing down, we come back every time",
        ),
        (
            175950,
            "'Cause we never go out of style (we never go, we never go)",
        ),
        (178450, "We never go out of style"),
        (181450, "Take me home"),
        (186150, "Just take me home"),
        (190580, "Yeah, just take me home"),
        (194440, "♪"),
        (199620, "(Out of style)"),
        (
            200820,
            "Oh, you got that James Dean daydream look in your eye",
        ),
        (206330, "And I got that red lip classic thing that you like"),
        (
            211380,
            "And when we go crashing down, we come back every time",
        ),
        (216230, "'Cause we never go out of style"),
        (218800, "We never go out of style"),
    ]
    .into_iter()
    .map(|(t_ms, text)| LyricLine {
        t_ms,
        text: text.to_string(),
    })
    .collect()
}

fn preload_art(s: &mut State, tracks: &[TrackRow], active: &TrackRow) {
    if let Some(url) =
        crate::model::pick_image(&playlist_art(), crate::detail::DETAIL_ART_MIN_WIDTH)
    {
        s.art.preload_cached(&url, 184.0);
    }
    if let Some(url) = crate::model::pick_image(&playlist_art(), 96) {
        s.art.preload_cached(&url, 24.0);
    }
    for row in tracks {
        if let Some(url) = row.art(64) {
            s.art.preload_cached(&url, 40.0);
        }
    }
    if let Some(url) = active.art(96) {
        s.art.preload_cached(&url, 48.0);
    }
    if let Some(url) = active.art(640) {
        s.art.preload_cached(&url, 640.0);
    }
}

/// Seed a dark, signed-in showcase with the playlist pinned and Style loaded.
pub(super) fn seed(s: &mut State) -> Vec<TrackRow> {
    s.display_name = Some(OWNER.to_string());
    s.product = "premium".to_string();
    s.user_id = "listener".to_string();
    s.status = None;
    s.busy = false;
    s.popover = None;
    s.context_menu = None;
    s.pending_restore = None;

    s.settings = Settings {
        force_dark: true,
        device_id: Some("ferrite-local".to_string()),
        volume: 0.72,
        pinned_playlists: vec![PLAYLIST_ID.to_string()],
        lyrics_width: 396.0,
        lyrics_center_active: true,
        lyrics_blur_backdrop: true,
        lyrics_show_cover: true,
        lyrics_glow_active: true,
        lyrics_animate_active: true,
        eq: EqSettings {
            preamp_db: -3.0,
            gains: [9.0, 7.0, 4.0, 1.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0],
            bypass: false,
        },
        ..Settings::default()
    };
    s.lyrics_width_live.set(s.settings.lyrics_width);

    let tracks = tracks();
    for title in [
        "Style",
        "Cruel Summer",
        "Anti-Hero",
        "Enchanted",
        "Love Story",
    ] {
        if let Some(row) = tracks.iter().find(|t| t.title == title) {
            s.like_state.insert(row.uri.clone(), true);
        }
    }
    s.playlists = vec![PlaylistSummary {
        id: PLAYLIST_ID.to_string(),
        name: PLAYLIST_NAME.to_string(),
        owner: crate::model::RawUser {
            display_name: OWNER.to_string(),
        },
        images: playlist_art(),
        tracks: TrackCount {
            total: tracks.len() as u32,
        },
        items: TrackCount {
            total: tracks.len() as u32,
        },
    }];
    s.playlists_total = 1;
    s.liked = tracks.clone();
    s.liked_total = tracks.len() as u32;
    s.version += 1;

    let style = tracks
        .iter()
        .find(|t| t.id == STYLE_ID)
        .expect("showcase playlist has Style");
    preload_art(s, &tracks, style);
    tracks
}

pub(super) fn open_playlist_detail(s: &mut State, tracks: &[TrackRow]) {
    s.page = Page::Detail;
    s.origin_page = Some(Page::Playlists);
    s.detail = Some(Detail::Playlist {
        id: PLAYLIST_ID.to_string(),
        name: PLAYLIST_NAME.to_string(),
        description: String::new(),
        owner: OWNER.to_string(),
        images: playlist_art(),
        total: tracks.len() as u32,
        tracks: tracks.to_vec(),
    });
    s.detail_loading = false;
    s.detail_error = None;
    s.detail_pending = None;
    s.version += 1;
}

pub(super) fn play_style(s: &mut State, tracks: &[TrackRow], playing: bool, progress_ms: u64) {
    let style = tracks
        .iter()
        .find(|t| t.id == STYLE_ID)
        .cloned()
        .expect("showcase playlist has Style");
    let duration_ms = style.duration_ms;
    let volume = 72;
    s.playback.show(PlayerSnapshot {
        context_uri: Some(format!("spotify:playlist:{PLAYLIST_ID}")),
        track: Some(style),
        is_playing: playing,
        progress_ms,
        duration_ms,
        shuffle: false,
        repeat: RepeatMode::Off,
        device: Some(Device {
            id: "ferrite-local".to_string(),
            name: "Ferrite".to_string(),
            kind: "Computer".to_string(),
            volume_percent: Some(volume),
        }),
    });
    s.version += 1;
}

pub(super) fn lyrics_state(full: bool, progress_ms: u64) -> LyricsState {
    let lines = style_lyrics();
    let active = lines.iter().rposition(|l| u64::from(l.t_ms) <= progress_ms);
    LyricsState {
        open: true,
        full,
        track_id: Some(STYLE_ID.to_string()),
        status: LyricsStatus::Ready,
        synced: true,
        instrumental: false,
        source: "LRCLIB".to_string(),
        lines,
        active,
        clock_ms: progress_ms,
        recenter_requested: true,
        ..LyricsState::default()
    }
}
