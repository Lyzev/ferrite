//! Ferrite's icon set: static 24-unit stroke icons (`currentColor`, round caps).
//! Transport glyphs are filled so they read at small sizes; no emoji/unicode glyphs.

use rune::Icon;

const fn line(name: &'static str, body: &'static str) -> Icon {
    Icon {
        name,
        view: 24.0,
        body,
    }
}

pub const HOME: Icon = line(
    "home",
    r#"<path d="m3 10.5 9-7.5 9 7.5V20a1 1 0 0 1-1 1h-5v-6h-6v6H4a1 1 0 0 1-1-1Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
);
pub const MUSIC: Icon = line(
    "music",
    r#"<path d="M9 18V5l12-2v13" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><circle cx="6" cy="18" r="3" stroke="currentColor" stroke-width="1.8"/><circle cx="18" cy="16" r="3" stroke="currentColor" stroke-width="1.8"/>"#,
);
pub const HEART_FILLED: Icon = line(
    "heart-filled",
    r#"<path fill="currentColor" stroke="none" d="M19 14c1.49-1.46 3-3.21 3-5.5A5.5 5.5 0 0 0 16.5 3c-1.76 0-3 .5-4.5 2-1.5-1.5-2.74-2-4.5-2A5.5 5.5 0 0 0 2 8.5c0 2.3 1.5 4.05 3 5.5l7 7Z"/>"#,
);
pub const HEART: Icon = line(
    "heart",
    r#"<path d="M19 14c1.49-1.46 3-3.21 3-5.5A5.5 5.5 0 0 0 16.5 3c-1.76 0-3 .5-4.5 2-1.5-1.5-2.74-2-4.5-2A5.5 5.5 0 0 0 2 8.5c0 2.3 1.5 4.05 3 5.5l7 7Z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const DISC: Icon = line(
    "disc",
    r#"<circle cx="12" cy="12" r="10" stroke="currentColor" stroke-width="1.8"/><circle cx="12" cy="12" r="2.5" fill="currentColor" stroke="none"/>"#,
);
pub const GEAR: Icon = line(
    "gear",
    r#"<path d="M12 15.5a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7Z" stroke="currentColor" stroke-width="1.8"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const PLAYLIST: Icon = line(
    "playlist",
    r#"<path fill="currentColor" stroke="none" d="M4 4v16l10-8Z"/><path d="M17 6h4M17 12h4M17 18h3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const CHEVRON_LEFT: Icon = line(
    "chevron-left",
    r#"<path d="m15 18-6-6 6-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const CHEVRON_RIGHT: Icon = line(
    "chevron-right",
    r#"<path d="m9 18 6-6-6-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const CHEVRON_UP: Icon = line(
    "chevron-up",
    r#"<path d="m18 15-6-6-6 6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const CHEVRON_DOWN: Icon = line(
    "chevron-down",
    r#"<path d="m6 9 6 6 6-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const MIC: Icon = line(
    "mic",
    r#"<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M19 10v2a7 7 0 0 1-14 0v-2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M12 19v3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const SEARCH: Icon = line(
    "search",
    r#"<circle cx="11" cy="11" r="8" stroke="currentColor" stroke-width="1.8"/><path d="m21 21-4.35-4.35" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const SLIDERS: Icon = line(
    "sliders",
    r#"<path d="M21 4h-7M10 4H3M21 12h-9M8 12H3M21 20h-5M12 20H3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M14 2v4M8 10v4M16 18v4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const LOGOUT: Icon = line(
    "logout",
    r#"<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="m16 17 5-5-5-5M21 12H9" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const PLAY: Icon = line(
    "play",
    r#"<path fill="currentColor" stroke="none" d="M7 4.5v15l13-7.5Z"/>"#,
);
pub const PAUSE: Icon = line(
    "pause",
    r#"<path fill="currentColor" stroke="none" d="M6 4h4v16H6Z"/><path fill="currentColor" stroke="none" d="M14 4h4v16h-4Z"/>"#,
);
pub const NEXT: Icon = line(
    "next",
    r#"<path fill="currentColor" stroke="none" d="M5 4.5v15l10-7.5Z"/><path fill="currentColor" stroke="none" d="M17 4h3v16h-3Z"/>"#,
);
pub const PREV: Icon = line(
    "prev",
    r#"<path fill="currentColor" stroke="none" d="M19 4.5v15L9 12Z"/><path fill="currentColor" stroke="none" d="M4 4h3v16H4Z"/>"#,
);
pub const VOLUME: Icon = line(
    "volume",
    r#"<path d="M11 5 6 9H2v6h4l5 4Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M15.5 8.5a5 5 0 0 1 0 7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M18.6 5.4a9 9 0 0 1 0 13.2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const VOLUME_OFF: Icon = line(
    "volume-off",
    r#"<path d="M11 5 6 9H2v6h4l5 4Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="m16 9.5 5 5M21 9.5l-5 5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const VOLUME_LOW: Icon = line(
    "volume-low",
    r#"<path d="M11 5 6 9H2v6h4l5 4Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M15.5 8.5a5 5 0 0 1 0 7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const PHONE: Icon = line(
    "phone",
    r#"<rect x="7" y="2" width="10" height="20" rx="2" stroke="currentColor" stroke-width="1.8"/><path d="M11 18.5h2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const REFRESH: Icon = line(
    "refresh",
    r#"<path d="M21 12a9 9 0 1 1-2.64-6.36M21 3v6h-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const SHUFFLE: Icon = line(
    "shuffle",
    r#"<path d="M2 18h1.4c1.3 0 2.5-.6 3.3-1.7l6.1-8.6c.7-1.1 2-1.7 3.3-1.7H22" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="m18 2 4 4-4 4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M2 6h1.9c1.5 0 2.9.9 3.6 2.2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M22 18h-5.9c-1.3 0-2.6-.7-3.3-1.8l-.5-.8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="m18 14 4 4-4 4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const REPEAT: Icon = line(
    "repeat",
    r#"<path d="m17 2 4 4-4 4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M3 11v-1a4 4 0 0 1 4-4h14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="m7 22-4-4 4-4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M21 13v1a4 4 0 0 1-4 4H3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const DEVICES: Icon = line(
    "devices",
    r#"<rect x="2" y="4" width="13" height="12" rx="2" stroke="currentColor" stroke-width="1.8"/><path d="M8.5 20h8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M12.5 16v4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><rect x="17" y="10" width="5" height="10" rx="1.5" stroke="currentColor" stroke-width="1.8"/>"#,
);
pub const QUEUE: Icon = line(
    "queue",
    r#"<path d="M10 6h11M10 12h11M10 18h11" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M3 6h.01M3 12h.01M3 18h.01" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"/>"#,
);
pub const PLUS: Icon = line(
    "plus",
    r#"<path d="M12 5v14M5 12h14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const X: Icon = line(
    "x",
    r#"<path d="M18 6 6 18M6 6l12 12" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const EXPAND: Icon = line(
    "expand",
    r#"<path d="M9 3H3v6M15 3h6v6M9 21H3v-6M15 21h6v-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const COLLAPSE: Icon = line(
    "collapse",
    r#"<path d="M3 9h6V3M21 9h-6V3M3 15h6v6M21 15h-6v6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
pub const LYRICS: Icon = line(
    "lyrics",
    r#"<path d="M4 5h16v11H9l-5 4V5Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M8 9h8M8 12h5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const PIN: Icon = line(
    "pin",
    r#"<path d="M9 3h6l-1 5 3 3v2H7v-2l3-3-1-5Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M12 13v8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const PIN_FILLED: Icon = line(
    "pin-filled",
    r#"<path fill="currentColor" stroke="none" d="M9 3h6l-1 5 3 3v2H7v-2l3-3-1-5Z"/><path d="M12 13v8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const CLOCK: Icon = line(
    "clock",
    r#"<circle cx="12" cy="12" r="10" stroke="currentColor" stroke-width="1.8"/><path d="M12 6v6l4 2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
pub const MORE: Icon = line(
    "more",
    r#"<circle cx="5" cy="12" r="1.8" fill="currentColor"/><circle cx="12" cy="12" r="1.8" fill="currentColor"/><circle cx="19" cy="12" r="1.8" fill="currentColor"/>"#,
);
