//! Linux MPRIS player (`org.mpris.MediaPlayer2.ferrite`): hardware media keys,
//! shell media widgets, and `playerctl` control Ferrite unfocused. Methods land in
//! `State` via `AppHandle`; property getters read the snapshot `State` publishes on
//! every playback change (Position interpolates from the anchor, clients poll it).

use crate::state::State;
use rune::AppHandle;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{Connection, interface};

#[derive(Clone, Default)]
pub struct MprisSnapshot {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: String,
    pub track_id: String,
    pub duration_ms: u64,
    pub playing: bool,
    pub stopped: bool,
    pub shuffle: bool,
    pub repeat: String, // "None" | "Playlist" | "Track"
    pub volume: f64,
    pub anchor_ms: u64,
    pub anchor_at: Option<Instant>,
}

impl MprisSnapshot {
    pub fn position_ms(&self) -> u64 {
        let pos = match self.anchor_at {
            Some(at) if self.playing => self.anchor_ms + at.elapsed().as_millis() as u64,
            _ => self.anchor_ms,
        };
        pos.min(if self.duration_ms == 0 {
            pos
        } else {
            self.duration_ms
        })
    }

    pub fn playback_status(&self) -> &'static str {
        if self.track_id.is_empty() || self.stopped {
            "Stopped"
        } else if self.playing {
            "Playing"
        } else {
            "Paused"
        }
    }

    fn fingerprint(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{:.3}|{}|{}|{}|{}",
            self.track_id,
            self.playing,
            self.stopped,
            self.shuffle,
            self.repeat,
            self.duration_ms,
            self.volume,
            self.title,
            self.artist,
            self.album,
            self.art_url
        )
    }
}

fn track_path(track_id: &str) -> String {
    format!("/com/ferrite/track/{track_id}")
}

/// MPRIS SetPosition requires the exact object path of the current track;
/// suffix matches would accept unrelated/prefix-extended track ids.
fn track_path_matches(current_track_id: &str, path: &str) -> bool {
    !current_track_id.is_empty() && track_path(current_track_id) == path
}

fn seek_target_ms(current_ms: u64, offset_us: i64) -> u64 {
    (current_ms as i64).saturating_add(offset_us / 1000).max(0) as u64
}

fn position_ms_from_micros(position_us: i64) -> u64 {
    (position_us / 1000).max(0) as u64
}

fn volume_percent_from_unit(value: f64) -> u32 {
    (value.clamp(0.0, 1.0) * 100.0) as u32
}

fn put_property(map: &mut HashMap<String, OwnedValue>, key: &str, value: Value<'_>) {
    if let Ok(owned) = OwnedValue::try_from(value) {
        map.insert(key.to_string(), owned);
    }
}

fn metadata_map(snap: &MprisSnapshot) -> HashMap<String, OwnedValue> {
    let mut m: HashMap<String, OwnedValue> = HashMap::new();
    if !snap.track_id.is_empty() {
        if let Ok(path) = ObjectPath::try_from(track_path(&snap.track_id).as_str()) {
            put_property(&mut m, "mpris:trackid", Value::ObjectPath(path));
        }
        put_property(
            &mut m,
            "mpris:length",
            Value::I64(snap.duration_ms as i64 * 1000),
        );
        put_property(&mut m, "xesam:title", Value::from(snap.title.clone()));
        put_property(
            &mut m,
            "xesam:artist",
            Value::from(vec![snap.artist.clone()]),
        );
        put_property(&mut m, "xesam:album", Value::from(snap.album.clone()));
        put_property(
            &mut m,
            "xesam:url",
            Value::from(format!("spotify:track:{}", snap.track_id)),
        );
        if !snap.art_url.is_empty() {
            put_property(&mut m, "mpris:artUrl", Value::from(snap.art_url.clone()));
        }
    }
    m
}

pub type SharedSnapshot = Arc<Mutex<MprisSnapshot>>;

impl State {
    pub fn start_mpris(&mut self) {
        if self.mpris_started {
            return;
        }
        self.mpris_started = true;
        let Some(handle) = self.handle() else { return };
        spawn(handle, self.mpris.clone());
    }

    /// Copy current playback state into the snapshot MPRIS getters read.
    pub fn publish_mpris(&self) {
        let snap = &self.playback.snapshot;
        let (title, artist, album, art_url, track_id, duration_ms) =
            match snap.as_ref().and_then(|sn| sn.track.as_ref()) {
                Some(tr) => (
                    tr.title.clone(),
                    tr.artist.clone(),
                    tr.album_title.clone(),
                    tr.art(300).unwrap_or_default(),
                    tr.id.clone(),
                    tr.duration_ms,
                ),
                None => (
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    0,
                ),
            };
        let mut out = self.mpris.lock().unwrap_or_else(|e| e.into_inner());
        out.title = title;
        out.artist = artist;
        out.album = album;
        out.art_url = art_url;
        out.track_id = track_id;
        out.duration_ms = duration_ms;
        out.playing = self.playback.is_playing();
        out.stopped = self.playback.stopped;
        out.shuffle = snap.as_ref().map(|sn| sn.shuffle).unwrap_or(false);
        out.repeat = match snap.as_ref().map(|sn| sn.repeat) {
            Some(crate::model::RepeatMode::Context) => "Playlist".to_string(),
            Some(crate::model::RepeatMode::Track) => "Track".to_string(),
            _ => "None".to_string(),
        };
        out.volume = self.playback.volume as f64;
        out.anchor_ms = self.playback.anchor_ms;
        out.anchor_at = self.playback.anchor_at;
    }
}

struct PlayerIface {
    handle: AppHandle<State>,
    snap: SharedSnapshot,
}

impl PlayerIface {
    fn with_snapshot<R>(&self, f: impl FnOnce(&MprisSnapshot) -> R) -> R {
        let snap = self.snap.lock().unwrap_or_else(|e| e.into_inner());
        f(&snap)
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerIface {
    fn play(&self) {
        self.handle.update(|s, _| s.play());
    }
    fn pause(&self) {
        self.handle.update(|s, _| s.pause());
    }
    fn play_pause(&self) {
        self.handle.update(|s, _| s.toggle_play());
    }
    fn stop(&self) {
        self.handle.update(|s, _| s.stop());
    }
    fn next(&self) {
        self.handle.update(|s, _| s.next_track());
    }
    fn previous(&self) {
        self.handle.update(|s, _| s.prev_track());
    }
    fn seek(&self, offset: i64) {
        let pos = self.with_snapshot(|snap| seek_target_ms(snap.position_ms(), offset));
        self.handle.update(move |s, _| s.seek_ms(pos));
    }
    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) -> zbus::fdo::Result<()> {
        let path = track_id.as_str();
        let matches = self.with_snapshot(|snap| track_path_matches(&snap.track_id, path));
        if !matches {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "{path} is not the current track"
            )));
        }
        let pos = position_ms_from_micros(position);
        self.handle.update(move |s, _| s.seek_ms(pos));
        Ok(())
    }
    fn open_uri(&self, uri: String) {
        self.handle.update(move |s, _| {
            if uri.starts_with("spotify:track:") {
                s.play_uris(vec![uri]);
            } else if uri.starts_with("spotify:playlist:") || uri.starts_with("spotify:album:") {
                s.play_context(uri, None);
            } else if let Some(id) = uri.strip_prefix("spotify:artist:") {
                s.open_artist(id.to_string());
            }
        });
    }

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.with_snapshot(|snap| snap.playback_status().to_string())
    }

    #[zbus(property)]
    fn loop_status(&self) -> String {
        self.with_snapshot(|snap| snap.repeat.clone())
    }
    #[zbus(property)]
    fn set_loop_status(&self, value: String) {
        let mode = match value.as_str() {
            "Playlist" => crate::model::RepeatMode::Context,
            "Track" => crate::model::RepeatMode::Track,
            _ => crate::model::RepeatMode::Off,
        };
        self.handle.update(move |s, _| s.set_repeat_mode(mode));
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.with_snapshot(|snap| snap.shuffle)
    }
    #[zbus(property)]
    fn set_shuffle(&self, value: bool) {
        self.handle.update(move |s, _| s.set_shuffle_direct(value));
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        self.with_snapshot(metadata_map)
    }

    #[zbus(property)]
    fn position(&self) -> i64 {
        self.with_snapshot(|snap| snap.position_ms() as i64 * 1000)
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.with_snapshot(|snap| snap.volume)
    }
    #[zbus(property)]
    fn set_volume(&self, value: f64) {
        let pct = volume_percent_from_unit(value);
        self.handle.update(move |s, _| s.set_volume_percent(pct));
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.with_snapshot(|snap| !snap.track_id.is_empty())
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.with_snapshot(|snap| !snap.track_id.is_empty())
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.with_snapshot(|snap| !snap.track_id.is_empty())
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.with_snapshot(|snap| !snap.track_id.is_empty())
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.with_snapshot(|snap| !snap.track_id.is_empty())
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

struct RootIface {
    handle: AppHandle<State>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl RootIface {
    fn raise(&self) {}
    fn quit(&self) {
        self.handle.update(|_s, tx| tx.quit());
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_set_fullscreen(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> String {
        "Ferrite".to_string()
    }
    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        "dev.ferrite.Ferrite".to_string()
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec!["spotify".to_string()]
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

pub fn spawn(handle: AppHandle<State>, snap: SharedSnapshot) {
    std::thread::spawn(move || {
        async_io::block_on(async move {
            if let Err(e) = serve(handle, snap).await {
                eprintln!("ferrite: MPRIS unavailable: {e}");
            }
        });
    });
}

async fn serve(handle: AppHandle<State>, snap: SharedSnapshot) -> zbus::Result<()> {
    let conn = Connection::session().await?;
    let server = conn.object_server();
    server
        .at(
            "/org/mpris/MediaPlayer2",
            PlayerIface {
                handle: handle.clone(),
                snap: snap.clone(),
            },
        )
        .await?;
    server
        .at("/org/mpris/MediaPlayer2", RootIface { handle })
        .await?;
    conn.request_name("org.mpris.MediaPlayer2.ferrite").await?;
    let emitter = SignalEmitter::new(&conn, "/org/mpris/MediaPlayer2")?;
    let mut last = String::new();
    loop {
        async_io::Timer::after(std::time::Duration::from_millis(250)).await;
        let (fp, current) = {
            let guard = snap.lock().unwrap_or_else(|e| e.into_inner());
            let fp = guard.fingerprint();
            let current = (fp != last).then(|| guard.clone());
            (fp, current)
        };
        if let Some(cur) = current {
            last = fp;
            let mut changed: HashMap<String, OwnedValue> = HashMap::new();
            put_property(
                &mut changed,
                "PlaybackStatus",
                Value::from(cur.playback_status().to_string()),
            );
            put_property(&mut changed, "LoopStatus", Value::from(cur.repeat.clone()));
            put_property(&mut changed, "Shuffle", Value::Bool(cur.shuffle));
            put_property(&mut changed, "Volume", Value::from(cur.volume));
            let can_control = !cur.track_id.is_empty();
            for key in [
                "CanPlay",
                "CanPause",
                "CanGoNext",
                "CanGoPrevious",
                "CanSeek",
            ] {
                put_property(&mut changed, key, Value::Bool(can_control));
            }
            let meta = metadata_map(&cur);
            if let Ok(owned) = OwnedValue::try_from(Value::from(meta)) {
                changed.insert("Metadata".to_string(), owned);
            }
            emitter
                .emit(
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                    &(
                        "org.mpris.MediaPlayer2.Player",
                        changed,
                        Vec::<String>::new(),
                    ),
                )
                .await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn metadata_uses_standard_mpris_art_key() {
        let snap = MprisSnapshot {
            title: "Track".to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            art_url: "https://i.scdn.co/image/abc".to_string(),
            track_id: "trackid123".to_string(),
            duration_ms: 200_000,
            ..Default::default()
        };
        let meta = metadata_map(&snap);
        assert!(meta.contains_key("mpris:artUrl"));
        assert!(!meta.contains_key("xesam:artUrl"));
        assert!(meta.contains_key("mpris:trackid"));
        assert!(meta.contains_key("mpris:length"));
    }

    #[test]
    fn set_position_path_requires_exact_current_track_path() {
        assert!(track_path_matches("abc", "/com/ferrite/track/abc"));
        assert!(!track_path_matches("abc", "/com/ferrite/track/xabc"));
        assert!(!track_path_matches("abc", "/com/ferrite/track/abc/extra"));
        assert!(!track_path_matches("", "/com/ferrite/track/"));
    }

    #[test]
    fn stopped_snapshot_reports_stopped_not_paused() {
        let mut snap = MprisSnapshot {
            track_id: "abc".to_string(),
            playing: false,
            ..Default::default()
        };
        assert_eq!(snap.playback_status(), "Paused");
        snap.stopped = true;
        assert_eq!(snap.playback_status(), "Stopped");
        snap.playing = true;
        assert_eq!(snap.playback_status(), "Stopped");
    }

    #[test]
    fn playback_status_edges_for_empty_track_and_playing() {
        assert_eq!(MprisSnapshot::default().playback_status(), "Stopped");
        let empty_playing = MprisSnapshot {
            track_id: String::new(),
            playing: true,
            ..Default::default()
        };
        assert_eq!(empty_playing.playback_status(), "Stopped");
        let playing = MprisSnapshot {
            track_id: "abc".to_string(),
            playing: true,
            ..Default::default()
        };
        assert_eq!(playing.playback_status(), "Playing");
        let stopped = MprisSnapshot {
            playing: false,
            stopped: true,
            ..Default::default()
        };
        assert_eq!(stopped.playback_status(), "Stopped");
    }

    #[test]
    fn track_path_edges_and_metadata_omit_empty_track_or_art() {
        assert_eq!(track_path(""), "/com/ferrite/track/");
        assert_eq!(track_path("abc"), "/com/ferrite/track/abc");
        assert!(!track_path_matches("abc", "/com/ferrite/track/"));
        assert!(!track_path_matches("abc", "com/ferrite/track/abc"));

        assert!(metadata_map(&MprisSnapshot::default()).is_empty());
        let title_only = MprisSnapshot {
            title: "Only title".to_string(),
            ..Default::default()
        };
        assert!(metadata_map(&title_only).is_empty());

        let no_art = MprisSnapshot {
            title: "Track".to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            track_id: "abc".to_string(),
            duration_ms: 0,
            art_url: String::new(),
            ..Default::default()
        };
        let meta = metadata_map(&no_art);
        assert!(!meta.contains_key("mpris:artUrl"));
        for key in [
            "mpris:trackid",
            "mpris:length",
            "xesam:title",
            "xesam:artist",
            "xesam:album",
            "xesam:url",
        ] {
            assert!(meta.contains_key(key), "missing {key}");
        }
    }

    #[test]
    fn position_interpolation_and_clamping_edges() {
        let mut snap = MprisSnapshot {
            anchor_ms: 500,
            duration_ms: 1000,
            playing: false,
            anchor_at: Some(Instant::now() - Duration::from_secs(5)),
            ..Default::default()
        };
        assert_eq!(snap.position_ms(), 500);

        snap.playing = true;
        snap.anchor_ms = 500;
        snap.anchor_at = Some(Instant::now() - Duration::from_secs(5));
        assert_eq!(snap.position_ms(), 1000);

        snap.duration_ms = 0;
        snap.anchor_ms = 500;
        snap.anchor_at = Some(Instant::now() - Duration::from_secs(5));
        assert!(snap.position_ms() >= 5500);

        snap.playing = false;
        assert_eq!(snap.position_ms(), 500);

        let paused_over = MprisSnapshot {
            anchor_ms: 2000,
            duration_ms: 1500,
            playing: false,
            ..Default::default()
        };
        assert_eq!(paused_over.position_ms(), 1500);

        let fresh = MprisSnapshot {
            anchor_ms: 700,
            duration_ms: 1000,
            playing: true,
            anchor_at: Some(Instant::now()),
            ..Default::default()
        };
        let pos = fresh.position_ms();
        assert!((700..1000).contains(&pos));
    }

    #[test]
    fn seek_and_volume_unit_conversions_clamp_edges() {
        assert_eq!(seek_target_ms(1000, 500_000), 1500);
        assert_eq!(seek_target_ms(1000, -500_000), 500);
        assert_eq!(seek_target_ms(1000, -2_000_000), 0);
        assert_eq!(seek_target_ms(1000, 1500), 1001);
        assert_eq!(seek_target_ms(0, -999), 0);
        assert_eq!(seek_target_ms(i64::MAX as u64, i64::MAX), i64::MAX as u64);

        assert_eq!(position_ms_from_micros(-1), 0);
        assert_eq!(position_ms_from_micros(-999), 0);
        assert_eq!(position_ms_from_micros(999), 0);
        assert_eq!(position_ms_from_micros(1000), 1);
        assert_eq!(position_ms_from_micros(1_999_999), 1999);

        assert_eq!(volume_percent_from_unit(-0.5), 0);
        assert_eq!(volume_percent_from_unit(0.0), 0);
        assert_eq!(volume_percent_from_unit(0.999), 99);
        assert_eq!(volume_percent_from_unit(1.0), 100);
        assert_eq!(volume_percent_from_unit(2.0), 100);
        assert_eq!(volume_percent_from_unit(f64::NAN), 0);
    }

    #[test]
    fn fingerprint_tracks_metadata_and_state_changes() {
        let base = MprisSnapshot {
            track_id: "t".to_string(),
            title: "Title".to_string(),
            volume: 0.5,
            ..Default::default()
        };
        let fp = base.fingerprint();
        assert!(fp.contains("0.500"));
        let mut paused = base.clone();
        paused.playing = true;
        assert_ne!(paused.fingerprint(), fp);
        let mut retitled = base.clone();
        retitled.title = "Other".to_string();
        assert_ne!(retitled.fingerprint(), fp);
        let mut sub_milli = base.clone();
        sub_milli.volume = 0.5004;
        assert_eq!(sub_milli.fingerprint(), fp);
    }
}
