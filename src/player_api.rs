use crate::api::Client;
use crate::model::*;
use serde::Deserialize;

fn repeat_state(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::Off => "off",
        RepeatMode::Context => "context",
        RepeatMode::Track => "track",
    }
}

fn play_context_body(context_uri: &str, offset_uri: Option<&str>) -> serde_json::Value {
    let mut body = serde_json::json!({ "context_uri": context_uri });
    if let Some(uri) = offset_uri {
        body["offset"] = serde_json::json!({ "uri": uri });
    }
    body
}

fn play_uris_from_body(uris: &[String], offset_uri: &str) -> serde_json::Value {
    serde_json::json!({ "uris": uris, "offset": { "uri": offset_uri } })
}

fn transfer_body(device_id: &str) -> serde_json::Value {
    serde_json::json!({ "device_ids": [device_id], "play": true })
}

impl Client {
    // -- remote device transport (Web API) ---------------------------------------

    pub fn player(&self) -> Result<Option<PlayerSnapshot>, String> {
        match self.request("GET", "/me/player", None) {
            Ok(resp) => {
                if resp.status() == 204 {
                    return Ok(None);
                }
                let raw: RawPlayer = resp.into_json().map_err(|_| {
                    "Couldn't read the player state. Try again in a moment.".to_string()
                })?;
                Ok(Some(raw.into_snapshot()))
            }
            Err(e) if e == "NO_DEVICE" => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn devices(&self) -> Result<Vec<Device>, String> {
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            devices: Vec<RawDevice>,
        }
        let wrap: Wrap = self.get("/me/player/devices")?;
        Ok(wrap.devices.iter().map(Device::from).collect())
    }

    pub fn pause(&self, device: Option<&str>) -> Result<(), String> {
        self.send("PUT", &Self::with_device("/me/player/pause", device), None)
    }

    pub fn resume(&self, device: Option<&str>) -> Result<(), String> {
        self.send(
            "PUT",
            &Self::with_device("/me/player/play", device),
            Some("{}".to_string()),
        )
    }

    pub fn next(&self, device: Option<&str>) -> Result<(), String> {
        self.send("POST", &Self::with_device("/me/player/next", device), None)
    }

    pub fn previous(&self, device: Option<&str>) -> Result<(), String> {
        self.send(
            "POST",
            &Self::with_device("/me/player/previous", device),
            None,
        )
    }

    pub fn seek(&self, device: Option<&str>, position_ms: u64) -> Result<(), String> {
        let dev = device
            .map(|d| format!("device_id={}&", crate::auth::form_encode(d)))
            .unwrap_or_default();
        self.send(
            "PUT",
            &format!("/me/player/seek?{dev}position_ms={position_ms}"),
            None,
        )
    }

    pub fn set_volume(&self, device: Option<&str>, percent: u32) -> Result<(), String> {
        let dev = device
            .map(|d| format!("&device_id={}", crate::auth::form_encode(d)))
            .unwrap_or_default();
        self.send(
            "PUT",
            &format!("/me/player/volume?volume_percent={percent}{dev}"),
            None,
        )
    }

    pub fn set_shuffle(&self, device: Option<&str>, on: bool) -> Result<(), String> {
        let dev = device
            .map(|d| format!("&device_id={}", crate::auth::form_encode(d)))
            .unwrap_or_default();
        self.send("PUT", &format!("/me/player/shuffle?state={on}{dev}"), None)
    }

    pub fn set_repeat(&self, device: Option<&str>, mode: RepeatMode) -> Result<(), String> {
        let state = repeat_state(mode);
        let dev = device
            .map(|d| format!("&device_id={}", crate::auth::form_encode(d)))
            .unwrap_or_default();
        self.send(
            "PUT",
            &format!("/me/player/repeat?state={state}{dev}"),
            None,
        )
    }

    pub fn transfer(&self, device_id: &str) -> Result<(), String> {
        let body = transfer_body(device_id).to_string();
        self.send("PUT", "/me/player", Some(body))
    }

    pub fn queue(&self) -> Result<(Option<TrackRow>, Vec<TrackRow>), String> {
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            queue: Vec<RawTrack>,
            #[serde(default)]
            currently_playing: Option<RawTrack>,
        }
        let wrap: Wrap = self.get("/me/player/queue")?;
        // Keep 1:1 alignment with the API's queue order: rows we cannot identify
        // become placeholders instead of being dropped (dropping would shift every
        // later row's index and make queue jumps land on the wrong track).
        let placeholder = |raw: &RawTrack| TrackRow {
            id: raw.id.clone(),
            uri: raw.uri.clone(),
            title: "Unavailable track".to_string(),
            artist: String::new(),
            album_title: String::new(),
            album_id: String::new(),
            artist_id: String::new(),
            duration_ms: raw.duration_ms,
            images: Vec::new(),
            played_at_label: String::new(),
        };
        let current = wrap
            .currently_playing
            .as_ref()
            .and_then(|t| row_from(t, None).or_else(|| Some(placeholder(t))));
        let tracks = wrap
            .queue
            .iter()
            .map(|t| row_from(t, None).unwrap_or_else(|| placeholder(t)))
            .collect();
        Ok((current, tracks))
    }
}

impl Client {
    fn start_playback(&self, device: Option<&str>, body: serde_json::Value) -> Result<(), String> {
        self.send(
            "PUT",
            &Self::with_device("/me/player/play", device),
            Some(body.to_string()),
        )
    }

    pub fn play_context(
        &self,
        device: Option<&str>,
        context_uri: &str,
        offset_uri: Option<&str>,
    ) -> Result<(), String> {
        self.start_playback(device, play_context_body(context_uri, offset_uri))
    }

    pub fn play_uris(&self, device: Option<&str>, uris: &[String]) -> Result<(), String> {
        self.start_playback(device, serde_json::json!({ "uris": uris }))
    }

    pub fn play_uris_from(
        &self,
        device: Option<&str>,
        uris: &[String],
        offset_uri: &str,
    ) -> Result<(), String> {
        self.start_playback(device, play_uris_from_body(uris, offset_uri))
    }

    pub fn queue_add(&self, device: Option<&str>, uri: &str) -> Result<(), String> {
        let dev = device
            .map(|d| format!("&device_id={}", crate::auth::form_encode(d)))
            .unwrap_or_default();
        self.send(
            "POST",
            &format!(
                "/me/player/queue?uri={}{dev}",
                crate::auth::form_encode(uri)
            ),
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{play_context_body, play_uris_from_body, repeat_state, transfer_body};
    use crate::model::RepeatMode;

    #[test]
    fn repeat_state_maps_every_mode() {
        assert_eq!(repeat_state(RepeatMode::Off), "off");
        assert_eq!(repeat_state(RepeatMode::Context), "context");
        assert_eq!(repeat_state(RepeatMode::Track), "track");
    }

    #[test]
    fn playback_bodies_include_offset_only_when_present() {
        assert_eq!(
            play_context_body("spotify:album:a", None),
            serde_json::json!({ "context_uri": "spotify:album:a" })
        );
        assert_eq!(
            play_context_body("spotify:album:a", Some("spotify:track:b")),
            serde_json::json!({
                "context_uri": "spotify:album:a",
                "offset": { "uri": "spotify:track:b" }
            })
        );

        let uris = vec!["spotify:track:a".to_string(), "spotify:track:b".to_string()];
        assert_eq!(
            play_uris_from_body(&uris, "spotify:track:b"),
            serde_json::json!({
                "uris": ["spotify:track:a", "spotify:track:b"],
                "offset": { "uri": "spotify:track:b" }
            })
        );
        assert_eq!(
            play_uris_from_body(&[], "spotify:track:a"),
            serde_json::json!({
                "uris": [],
                "offset": { "uri": "spotify:track:a" }
            })
        );
    }

    #[test]
    fn transfer_body_targets_single_device_and_plays() {
        assert_eq!(
            transfer_body("device-123"),
            serde_json::json!({ "device_ids": ["device-123"], "play": true })
        );
    }
}
