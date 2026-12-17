//! Local playback thread: owns a Tokio runtime running librespot's Session + Player +
//! Spirc (Spotify Connect). UI sends `PlayerCmd`s over a channel; player events come
//! back through `AppHandle::update_if` into `State::apply_player_event`.
//!
//! Local playback signs in once through librespot-oauth with Spotify's official client
//! ID; the blob credentials are cached in `<cache_dir>/ferrite/librespot` and reused
//! on later launches.

use crate::eq::{EqSink, SharedEq};
use crate::model::RepeatMode;
use crate::state::State;
use librespot::connect::{
    ConnectConfig, LoadContextOptions, LoadRequest, LoadRequestOptions, Options, PlayingTrack,
    Spirc,
};
use librespot::core::SpotifyUri;
use librespot::core::authentication::Credentials;
use librespot::core::cache::Cache;
use librespot::core::config::SessionConfig;
use librespot::core::session::Session;
use librespot::playback::audio_backend::{self, Sink};
use librespot::playback::config::{AudioFormat, Bitrate, NormalisationType, PlayerConfig};
use librespot::playback::mixer;
use librespot::playback::player::{Player, PlayerEvent, PlayerEventChannel};
use rune::AppHandle;
use std::time::Duration;
use tokio::sync::mpsc::error::TrySendError;

#[derive(Clone)]
pub struct PlayerCfg {
    pub device_id: String,
    pub device_name: String,
    pub volume: f32,
    pub bitrate: u32,
    pub gapless: bool,
    pub normalisation: bool,
    pub normalisation_type: String,
    pub normalisation_pregain_db: f64,
}

#[derive(Clone)]
pub enum PlayerCmd {
    Load {
        context: Option<String>,
        tracks: Option<Vec<String>>,
        offset_uri: Option<String>,
        seq: u64,
    },
    Restore {
        context: Option<String>,
        tracks: Option<Vec<String>>,
        offset_uri: Option<String>,
        position_ms: u64,
        shuffle: bool,
        repeat_context: bool,
        repeat_track: bool,
        seq: u64,
    },
    Play,
    Pause,
    Stop,
    Next,
    Prev,
    Seek(u64),
    Volume(f32),
    AddToQueue(String),
    Shuffle(bool),
    Repeat(RepeatMode),
    TransferHere(u64),
    Restart(PlayerCfg),
    /// Apply loudness-normalisation changes to the running player in place
    /// (no Spirc teardown, no gap in audio).
    SetNormalisation {
        normalisation: bool,
        normalisation_type: String,
        normalisation_pregain_db: f64,
    },
    Shutdown,
}

#[derive(Clone)]
pub enum PlayerEvt {
    TrackStarted(String, u64),
    Paused(u32, Option<String>, u64),
    Position(u32),
    Seeked(u32),
    Stopped(Option<String>, u64),
    Volume(u16),
    QueueChanged(Vec<String>),
    Failed(String, u64),
    /// The local player could not be built (login/audio/session failure); its
    /// thread has exited and the UI clears `player_tx` so a later play retries.
    BuildFailed(String),
    Ready,
    /// Our Connect device was made inactive because another device took over.
    SessionInactive,
}

pub type CmdSender = tokio::sync::mpsc::Sender<PlayerCmd>;

pub fn channel() -> (CmdSender, tokio::sync::mpsc::Receiver<PlayerCmd>) {
    tokio::sync::mpsc::channel(64)
}

pub fn send(tx: &CmdSender, cmd: PlayerCmd) {
    match tx.try_send(cmd) {
        Ok(()) | Err(TrySendError::Closed(_)) => {}
        Err(TrySendError::Full(_)) => {}
    }
}

fn volume_u16(v: f32) -> u16 {
    // librespot's SoftMixer (VolumeCtrl::Log, 60 dB) applies the perceptual
    // loudness curve itself, so feed it linear 0..1. Squaring here as well
    // double-curved the slider (50% became ~-45 dB, almost silent).
    (v.clamp(0.0, 1.0) * u16::MAX as f32).round() as u16
}

struct Built {
    spirc: Spirc,
    task: tokio::task::JoinHandle<()>,
    events: PlayerEventChannel,
    player: std::sync::Arc<Player>,
}

pub fn spawn(
    cmd_rx: tokio::sync::mpsc::Receiver<PlayerCmd>,
    handle: AppHandle<State>,
    eq: SharedEq,
    cfg: PlayerCfg,
    session: u64,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("player thread tokio runtime");
        runtime.block_on(run(cmd_rx, handle, eq, cfg, session));
    })
}

fn emit(handle: &AppHandle<State>, session: u64, evt: PlayerEvt) {
    handle.update_if(move |s, _| {
        if s.session != session {
            return false;
        }
        s.apply_player_event(evt);
        true
    });
}

fn emit_status(handle: &AppHandle<State>, session: u64, message: String) {
    handle.update_if(move |s, _| {
        if s.session != session || !s.is_local_target() {
            return false;
        }
        s.status = Some(message);
        true
    });
}

const TAKEOVER_FAILED_MSG: &str = "Couldn't transfer playback to this computer.";

fn command_seq(cmd: &PlayerCmd) -> Option<u64> {
    match cmd {
        PlayerCmd::Load { seq, .. }
        | PlayerCmd::Restore { seq, .. }
        | PlayerCmd::TransferHere(seq) => Some(*seq),
        _ => None,
    }
}

/// Commands that act on Spirc playback and therefore need an inactive local
/// spirc to retake the active Connect session first (or be queued until then).
fn is_takeover_transport(cmd: &PlayerCmd) -> bool {
    matches!(
        cmd,
        PlayerCmd::Play
            | PlayerCmd::Pause
            | PlayerCmd::Stop
            | PlayerCmd::Next
            | PlayerCmd::Prev
            | PlayerCmd::Seek(_)
            | PlayerCmd::Load { .. }
            | PlayerCmd::Restore { .. }
            | PlayerCmd::Shuffle(_)
            | PlayerCmd::Repeat(_)
    )
}

fn fail_pending_takeover(
    handle: &AppHandle<State>,
    session: u64,
    pending: &mut Vec<PlayerCmd>,
    pending_seq: &mut Option<u64>,
    thread_load_seq: u64,
) {
    if pending.is_empty() && pending_seq.is_none() {
        return;
    }
    let seq = pending_seq.take().unwrap_or(thread_load_seq);
    pending.clear();
    emit(
        handle,
        session,
        PlayerEvt::Failed(TAKEOVER_FAILED_MSG.to_string(), seq),
    );
}

fn apply_queue_adds(spirc: &Spirc, adds: &[String]) -> (Vec<String>, Vec<String>) {
    let mut promoted: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for uri in adds {
        let ok = SpotifyUri::from_uri(uri)
            .map(|parsed| spirc.add_to_queue(parsed).is_ok())
            .unwrap_or(false);
        if ok {
            promoted.push(uri.clone());
        } else {
            failed.push(uri.clone());
        }
    }
    (promoted, failed)
}

fn bitrate_cfg(kbps: u32) -> Bitrate {
    match kbps {
        96 => Bitrate::Bitrate96,
        160 => Bitrate::Bitrate160,
        _ => Bitrate::Bitrate320,
    }
}

fn parse_normalisation_type(kind: &str) -> NormalisationType {
    match kind {
        "track" => NormalisationType::Track,
        "album" => NormalisationType::Album,
        _ => NormalisationType::Auto,
    }
}

async fn build(
    cfg: &PlayerCfg,
    eq: &SharedEq,
    handle: &AppHandle<State>,
    session: u64,
) -> Result<Built, String> {
    let dir = crate::store::cache_dir().join("librespot");
    crate::store::ensure_private_dir(&dir);
    let make_cache = || {
        Cache::new(
            Some(dir.clone()),
            Some(dir.clone()),
            Some(dir.join("files")),
            Some(256 * 1024 * 1024),
        )
        .map_err(|e| {
            eprintln!("cache init failed: {e}");
            "Local playback storage unavailable.".to_string()
        })
    };

    let session_config = SessionConfig {
        device_id: cfg.device_id.clone(),
        ..Default::default()
    };

    let cache = make_cache()?;
    let (session, credentials) = match cache.credentials() {
        Some(blob) => (Session::new(session_config.clone(), Some(cache)), blob),
        None => {
            handle.update(move |s, _| {
                if s.session == session {
                    s.status = Some(
                        "Connecting local playback — approve Spotify in your browser…".to_string(),
                    );
                }
            });
            let token = librespot_oauth::OAuthClientBuilder::new(
                &session_config.client_id,
                "http://127.0.0.1:8898/login",
                vec!["streaming"],
            )
            .open_in_browser()
            .build()
            .map_err(|e| {
                eprintln!("playback login setup failed: {e}");
                "Local playback sign-in could not start.".to_string()
            })?
            .get_access_token_async()
            .await
            .map_err(|e| {
                eprintln!("playback login failed: {e}");
                "Local playback sign-in failed \u{2014} try playing a track again.".to_string()
            })?;
            let token_creds = Credentials::with_access_token(token.access_token);
            // Exchange the one-shot token for reusable blob credentials (spotifyd pattern).
            let boot_cache = make_cache()?;
            let boot = Session::new(session_config.clone(), Some(boot_cache));
            match boot.connect(token_creds.clone(), true).await {
                Ok(()) => {
                    let cache2 = make_cache()?;
                    match cache2.credentials() {
                        Some(blob) => (Session::new(session_config.clone(), Some(cache2)), blob),
                        None => (
                            Session::new(session_config.clone(), Some(cache)),
                            token_creds,
                        ),
                    }
                }
                Err(_) => (
                    Session::new(session_config.clone(), Some(cache)),
                    token_creds,
                ),
            }
        }
    };

    let mixer_config = mixer::MixerConfig::default();
    let mixer = mixer::find(None).ok_or("No audio output device available.")?(mixer_config)
        .map_err(|e| {
            eprintln!("mixer init failed: {e}");
            "No audio output device available.".to_string()
        })?;
    mixer.set_volume(volume_u16(cfg.volume));

    let rodio_builder = audio_backend::find(Some("rodio".to_string()))
        .ok_or("No audio playback backend available.")?;
    let eq_sink = eq.clone();
    let player_config = PlayerConfig {
        bitrate: bitrate_cfg(cfg.bitrate),
        gapless: cfg.gapless,
        normalisation: cfg.normalisation,
        normalisation_type: parse_normalisation_type(&cfg.normalisation_type),
        normalisation_pregain_db: cfg.normalisation_pregain_db.clamp(-12.0, 12.0),
        position_update_interval: Some(Duration::from_millis(250)),
        ..Default::default()
    };
    let player: std::sync::Arc<Player> = Player::new(
        player_config,
        session.clone(),
        mixer.get_soft_volume(),
        move || {
            let inner = rodio_builder(None, AudioFormat::S16);
            Box::new(EqSink::new(inner, eq_sink.clone())) as Box<dyn Sink>
        },
    );

    let connect_config = ConnectConfig {
        name: cfg.device_name.clone(),
        emit_set_queue_events: true,
        initial_volume: volume_u16(cfg.volume),
        ..Default::default()
    };
    let (spirc, spirc_task) =
        Spirc::new(connect_config, session, credentials, player.clone(), mixer)
            .await
            .map_err(|e| {
                eprintln!("local playback init failed: {e}");
                "Local playback could not start.".to_string()
            })?;
    let events = player.get_player_event_channel();
    Ok(Built {
        spirc,
        task: tokio::spawn(spirc_task),
        events,
        player,
    })
}

enum Flow {
    Continue,
    Restart,
    Shutdown,
}

async fn run(
    mut cmd_rx: tokio::sync::mpsc::Receiver<PlayerCmd>,
    handle: AppHandle<State>,
    eq: SharedEq,
    mut cfg: PlayerCfg,
    session: u64,
) {
    let mut last_load: Option<PlayerCmd> = None;
    let mut was_playing = false;
    // Current-track resume point for Restart rebuilds: replaying the original
    // Load would restart its FIRST track from 0 (and start playing even when
    // paused, since LoadRequest always start_playing:true).
    let mut last_track_uri: Option<String> = None;
    let mut last_position_ms: u32 = 0;
    let mut last_shuffle = false;
    let mut last_repeat_ctx = false;
    let mut last_repeat_track = false;
    let mut last_queue_adds: Vec<String> = Vec::new();
    let mut pending_queue_adds: Vec<String> = Vec::new();
    let mut thread_load_seq: u64 = 0;
    let mut thread_load_in_flight = false;
    'outer: loop {
        let mut built = match build(&cfg, &eq, &handle, session).await {
            Ok(built) => built,
            Err(message) => {
                // Exit so State clears player_tx; the next play rebuilds (and
                // can re-prompt login) instead of parking this thread forever.
                emit(&handle, session, PlayerEvt::BuildFailed(message));
                return;
            }
        };
        emit(&handle, session, PlayerEvt::Ready);

        let mut activated = false;
        let mut stopped = true;
        let mut local_inactive = false;
        let mut pending_takeover: Vec<PlayerCmd> = Vec::new();
        let mut pending_takeover_seq: Option<u64> = None;
        let mut takeover_deadline: Option<tokio::time::Instant> = None;
        let mut awaiting_playing = false;
        let mut load_retries = 0u8;
        if last_track_uri.is_none() && !thread_load_in_flight {
            // Nothing was playing and no load is in flight (stopped/fresh).
            last_load = None;
        }
        if let Some(orig) = last_load.clone() {
            // Staged adds not yet confirmed by a SetQueue are still owed to the
            // queue: replay consumes confirmed ++ staged, then promotes them.
            let mut effective_adds = last_queue_adds.clone();
            effective_adds.extend(pending_queue_adds.iter().cloned());
            let (load, queue_incorporated) =
                build_replay_load(&orig, &last_track_uri, &effective_adds);
            // A fresh spirc drops commands while Not Active: activate (with its
            // settle) BEFORE replaying, and keep last_load so a later rebuild
            // can replay again instead of consuming it here.
            activate(&built.spirc, &mut activated).await;
            match handle_load(
                &built.spirc,
                &load,
                was_playing,
                last_position_ms,
                last_shuffle,
                last_repeat_ctx,
                last_repeat_track,
            )
            .await
            {
                Ok(()) => {
                    if queue_incorporated {
                        last_queue_adds = effective_adds;
                        pending_queue_adds.clear();
                    } else {
                        let (promoted, failed) = apply_queue_adds(&built.spirc, &effective_adds);
                        last_queue_adds = promoted;
                        pending_queue_adds = failed;
                    }
                    // last_load keeps the ORIGINAL load (offset override is replay-local).
                    stopped = false;
                    awaiting_playing = true;
                    thread_load_in_flight = true;
                }
                Err(e) => {
                    awaiting_playing = false;
                    thread_load_in_flight = false;
                    load_retries = 0;
                    let seq = command_seq(&orig).unwrap_or(thread_load_seq);
                    emit(&handle, session, PlayerEvt::Failed(e, seq));
                }
            }
        }
        let mut retry_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut prev_awaiting = false;
        loop {
            if !local_inactive && !pending_takeover.is_empty() {
                let pending = std::mem::take(&mut pending_takeover);
                pending_takeover_seq = None;
                takeover_deadline = None;
                for pending_cmd in pending {
                    match handle_cmd(
                        &built.spirc,
                        &built.player,
                        &handle,
                        session,
                        pending_cmd,
                        &mut activated,
                        &mut stopped,
                        false,
                        &mut last_load,
                        &mut awaiting_playing,
                        &mut load_retries,
                        &mut last_track_uri,
                        &mut last_position_ms,
                        &mut was_playing,
                        &mut last_shuffle,
                        &mut last_repeat_ctx,
                        &mut last_repeat_track,
                        &mut last_queue_adds,
                        &mut pending_queue_adds,
                        &mut thread_load_seq,
                        &mut thread_load_in_flight,
                        &mut retry_deadline,
                    )
                    .await
                    {
                        Flow::Continue => {}
                        Flow::Restart => {
                            built.task.abort();
                            let _ = built.spirc.shutdown();
                            continue 'outer;
                        }
                        Flow::Shutdown => {
                            built.task.abort();
                            let _ = built.spirc.shutdown();
                            return;
                        }
                    }
                }
            }
            if awaiting_playing && !prev_awaiting {
                retry_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            }
            prev_awaiting = awaiting_playing;
            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else { return };
                    let cmd = match cmd {
                        PlayerCmd::Restart(new_cfg) => {
                            cfg = new_cfg;
                            built.task.abort();
                            let _ = built.spirc.shutdown();
                            continue 'outer;
                        }
                        PlayerCmd::SetNormalisation {
                            normalisation,
                            normalisation_type,
                            normalisation_pregain_db,
                        } => {
                            cfg.normalisation = normalisation;
                            cfg.normalisation_type = normalisation_type;
                            cfg.normalisation_pregain_db = normalisation_pregain_db;
                            built.player.set_normalisation(
                                cfg.normalisation,
                                parse_normalisation_type(&cfg.normalisation_type),
                                cfg.normalisation_pregain_db.clamp(-12.0, 12.0),
                            );
                            continue;
                        }
                        cmd => cmd,
                    };
                    let takes_over = local_inactive && is_takeover_transport(&cmd);
                    let flow = if takes_over {
                        let initiate = pending_takeover.is_empty();
                        if let Some(seq) = command_seq(&cmd) {
                            pending_takeover_seq = Some(seq);
                        }
                        pending_takeover.push(cmd);
                        if initiate {
                            takeover_deadline =
                                Some(tokio::time::Instant::now() + Duration::from_secs(8));
                            if let Err(e) = built.spirc.transfer(None) {
                                eprintln!("takeover transfer failed: {e}");
                                takeover_deadline = None;
                                fail_pending_takeover(
                                    &handle,
                                    session,
                                    &mut pending_takeover,
                                    &mut pending_takeover_seq,
                                    thread_load_seq,
                                );
                            }
                        }
                        Flow::Continue
                    } else {
                        handle_cmd(
                            &built.spirc,
                            &built.player,
                            &handle,
                            session,
                            cmd,
                            &mut activated,
                            &mut stopped,
                            local_inactive,
                            &mut last_load,
                            &mut awaiting_playing,
                            &mut load_retries,
                            &mut last_track_uri,
                            &mut last_position_ms,
                            &mut was_playing,
                            &mut last_shuffle,
                            &mut last_repeat_ctx,
                            &mut last_repeat_track,
                            &mut last_queue_adds,
                            &mut pending_queue_adds,
                            &mut thread_load_seq,
                            &mut thread_load_in_flight,
                            &mut retry_deadline,
                        )
                        .await
                    };
                    match flow {
                        Flow::Continue => {}
                        Flow::Restart => {
                            built.task.abort();
                            let _ = built.spirc.shutdown();
                            continue 'outer;
                        }
                        Flow::Shutdown => {
                            built.task.abort();
                            let _ = built.spirc.shutdown();
                            return;
                        }
                    }
                }
                evt = built.events.recv() => {
                    match evt {
                        Some(event) => {
                            // Capture identity+position from the RAW event before
                            // forwarding strips track_id (paused track changes
                            // emit TrackChanged + Paused{new track}).
                            match &event {
                                PlayerEvent::Playing { track_id, position_ms, .. }
                                | PlayerEvent::Paused { track_id, position_ms, .. } => {
                                    stopped = false;
                                    last_track_uri = Some(track_id.to_string());
                                    last_position_ms = *position_ms;
                                    thread_load_in_flight = false;
                                    if last_load.is_none() {
                                        let uri = track_id.to_string();
                                        last_load = Some(PlayerCmd::Load {
                                            context: None,
                                            tracks: Some(vec![uri.clone()]),
                                            offset_uri: Some(uri),
                                            seq: thread_load_seq,
                                        });
                                    }
                                }
                                PlayerEvent::Seeked { track_id, position_ms, .. }
                                | PlayerEvent::PositionChanged { track_id, position_ms, .. } => {
                                    if last_track_uri.as_deref() == Some(track_id.to_string().as_str()) {
                                        last_position_ms = *position_ms;
                                    }
                                }
                                PlayerEvent::TrackChanged { audio_item } => {
                                    stopped = false;
                                    last_track_uri = Some(audio_item.uri.clone());
                                    last_position_ms = 0;
                                    if last_load.is_none() {
                                        last_load = Some(PlayerCmd::Load {
                                            context: None,
                                            tracks: Some(vec![audio_item.uri.clone()]),
                                            offset_uri: Some(audio_item.uri.clone()),
                                            seq: thread_load_seq,
                                        });
                                    }
                                }
                                PlayerEvent::Stopped { track_id, .. } => {
                                    // Preserve the stopped track's identity and last
                                    // known position so a later Play replays that
                                    // actual track (and its queued adds), not the
                                    // original load's first track/offset.
                                    stopped = true;
                                    let uri = track_id.to_string();
                                    if last_track_uri.as_deref() != Some(uri.as_str()) {
                                        last_track_uri = Some(uri);
                                        last_position_ms = 0;
                                    }
                                    thread_load_in_flight = false;
                                }
                                PlayerEvent::SetQueue { next_tracks, .. } => {
                                    // Count-aware presence anywhere in next_tracks:
                                    // prune confirmed adds no longer queued, and
                                    // promote staged adds the queue now contains.
                                    let mut counts: std::collections::HashMap<&str, usize> =
                                        std::collections::HashMap::new();
                                    for t in next_tracks.iter() {
                                        *counts.entry(t.uri.as_str()).or_insert(0) += 1;
                                    }
                                    let mut kept: Vec<String> = Vec::new();
                                    for uri in last_queue_adds.drain(..) {
                                        if let Some(c) = counts.get_mut(uri.as_str())
                                            && *c > 0
                                        {
                                            *c -= 1;
                                            kept.push(uri);
                                        }
                                    }
                                    let mut still_pending: Vec<String> = Vec::new();
                                    for uri in pending_queue_adds.drain(..) {
                                        if let Some(c) = counts.get_mut(uri.as_str())
                                            && *c > 0
                                        {
                                            *c -= 1;
                                            kept.push(uri);
                                        } else {
                                            still_pending.push(uri);
                                        }
                                    }
                                    last_queue_adds = kept;
                                    pending_queue_adds = still_pending;
                                }
                                PlayerEvent::SessionDisconnected { .. } => {
                                    local_inactive = true;
                                    stopped = true;
                                    takeover_deadline = None;
                                    fail_pending_takeover(
                                        &handle,
                                        session,
                                        &mut pending_takeover,
                                        &mut pending_takeover_seq,
                                        thread_load_seq,
                                    );
                                }
                                PlayerEvent::SessionConnected { .. } => {
                                    local_inactive = false;
                                    takeover_deadline = None;
                                }
                                _ => {}
                            }
                            if let Some(player_evt) = forward_event(event, thread_load_seq) {
                                match &player_evt {
                                    PlayerEvt::TrackStarted(uri, _) => {
                                        awaiting_playing = false;
                                        load_retries = 0;
                                        was_playing = true;
                                        if last_load.is_none() {
                                            last_load = Some(PlayerCmd::Load {
                                                context: None,
                                                tracks: Some(vec![uri.clone()]),
                                                offset_uri: Some(uri.clone()),
                                                seq: thread_load_seq,
                                            });
                                        }
                                        last_track_uri = Some(uri.clone());
                                    }
                                    PlayerEvt::Paused(pos, ..) => {
                                        was_playing = false;
                                        awaiting_playing = false;
                                        load_retries = 0;
                                        last_position_ms = *pos;
                                    }
                                    PlayerEvt::Stopped(..) => {
                                        was_playing = false;
                                        awaiting_playing = false;
                                        load_retries = 0;
                                    }
                                    PlayerEvt::Position(_) | PlayerEvt::Seeked(_) => {}
                                    _ => {}
                                }
                                emit(&handle, session, player_evt);
                            }
                        }
                        None => {
                            // Preserve was_playing/capture: the task-end arm
                            // resumes paused/playing from the same state.
                            fail_pending_takeover(
                                &handle,
                                session,
                                &mut pending_takeover,
                                &mut pending_takeover_seq,
                                thread_load_seq,
                            );
                            continue 'outer;
                        }
                    }
                }
                _ = &mut built.task => {
                    // Spirc task ended (disconnect): rebuild after a short backoff.
                    fail_pending_takeover(
                        &handle,
                        session,
                        &mut pending_takeover,
                        &mut pending_takeover_seq,
                        thread_load_seq,
                    );
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue 'outer;
                }
                _ = async {
                    if let Some(deadline) = takeover_deadline {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if takeover_deadline.is_some() => {
                    takeover_deadline = None;
                    fail_pending_takeover(
                        &handle,
                        session,
                        &mut pending_takeover,
                        &mut pending_takeover_seq,
                        thread_load_seq,
                    );
                }
                _ = tokio::time::sleep_until(retry_deadline), if awaiting_playing => {
                    awaiting_playing = false;
                    if load_retries < 2 {
                        load_retries += 1;
                        if let Some(orig) = &last_load {
                            let mut effective_adds = last_queue_adds.clone();
                            effective_adds.extend(pending_queue_adds.iter().cloned());
                            let (load, queue_incorporated) =
                                build_replay_load(orig, &last_track_uri, &effective_adds);
                            match handle_load(
                                &built.spirc,
                                &load,
                                was_playing,
                                last_position_ms,
                                last_shuffle,
                                last_repeat_ctx,
                                last_repeat_track,
                            )
                            .await
                            {
                                Ok(()) => {
                                    if queue_incorporated {
                                        last_queue_adds = effective_adds;
                                        pending_queue_adds.clear();
                                    } else {
                                        let (promoted, failed) =
                                            apply_queue_adds(&built.spirc, &effective_adds);
                                        last_queue_adds = promoted;
                                        pending_queue_adds = failed;
                                    }
                                    awaiting_playing = true;
                                    thread_load_in_flight = true;
                                    retry_deadline = tokio::time::Instant::now()
                                        + Duration::from_secs(5);
                                }
                                Err(e) => {
                                    thread_load_in_flight = false;
                                    load_retries = 0;
                                    emit(
                                        &handle,
                                        session,
                                        PlayerEvt::Failed(e, thread_load_seq),
                                    );
                                }
                            }
                        } else {
                            thread_load_in_flight = false;
                        }
                    } else {
                        thread_load_in_flight = false;
                        emit(&handle, session, PlayerEvt::Failed("Local playback did not start — try picking the track again.".to_string(), thread_load_seq));
                    }
                }
            }
        }
    }
}

async fn activate(spirc: &Spirc, activated: &mut bool) {
    if !*activated {
        let _ = spirc.activate();
        // Activation is asynchronous in the cluster; give it a beat before loading
        // (immediate loads can be silently ignored while Not Active).
        tokio::time::sleep(Duration::from_millis(900)).await;
        *activated = true;
    }
}

#[allow(clippy::too_many_arguments)]
/// Shared replay construction for rebuilds and retries: always override the
/// offset with the captured current track; when it isn't in an explicit tracks
/// list, rebuild the list around it (incorporating queued adds).
fn build_replay_load(
    orig: &PlayerCmd,
    uri: &Option<String>,
    queue_adds: &[String],
) -> (PlayerCmd, bool) {
    let mut load = orig.clone();
    let mut incorporated = false;
    if let PlayerCmd::Load {
        context,
        tracks,
        offset_uri,
        ..
    } = &mut load
        && let Some(uri) = uri
    {
        *offset_uri = Some(uri.clone());
        if context.is_none()
            && let Some(list) = tracks
            && !list.contains(uri)
        {
            let mut rebuilt = vec![uri.clone()];
            rebuilt.extend(queue_adds.iter().cloned());
            *list = rebuilt;
            incorporated = true;
        }
    }
    (load, incorporated)
}

async fn handle_load(
    spirc: &Spirc,
    cmd: &PlayerCmd,
    start_playing: bool,
    seek_to: u32,
    shuffle: bool,
    repeat_ctx: bool,
    repeat_track: bool,
) -> Result<(), String> {
    let PlayerCmd::Load {
        context,
        tracks,
        offset_uri,
        ..
    } = cmd
    else {
        return Ok(());
    };
    // start_playing/seek_to come from the caller: fresh loads play from 0,
    // Restart replays resume silently at the captured position/state.
    // Shuffle/repeat ride via context_options (librespot resets them on load).
    let options = LoadRequestOptions {
        start_playing,
        seek_to,
        context_options: if shuffle || repeat_ctx || repeat_track {
            Some(LoadContextOptions::Options(Options {
                shuffle,
                repeat: repeat_ctx,
                repeat_track,
            }))
        } else {
            None
        },
        playing_track: offset_uri.as_ref().map(|u| PlayingTrack::Uri(u.clone())),
    };
    let request = match (context, tracks) {
        (_, Some(tracks)) => LoadRequest::from_tracks(tracks.clone(), options),
        (Some(context), _) => LoadRequest::from_context_uri(context.clone(), options),
        _ => LoadRequest::from_tracks(Vec::new(), options),
    };
    spirc.load(request).map_err(|e| {
        eprintln!("load failed: {e}");
        "Local playback could not load that track.".to_string()
    })
}

#[allow(clippy::too_many_arguments)]
async fn handle_cmd(
    spirc: &Spirc,
    player: &std::sync::Arc<Player>,
    handle: &AppHandle<State>,
    session: u64,
    cmd: PlayerCmd,
    activated: &mut bool,
    stopped: &mut bool,
    local_inactive: bool,
    last_load: &mut Option<PlayerCmd>,
    awaiting_playing: &mut bool,
    load_retries: &mut u8,
    last_track_uri: &mut Option<String>,
    last_position_ms: &mut u32,
    was_playing: &mut bool,
    last_shuffle: &mut bool,
    last_repeat_ctx: &mut bool,
    last_repeat_track: &mut bool,
    last_queue_adds: &mut Vec<String>,
    pending_queue_adds: &mut Vec<String>,
    thread_load_seq: &mut u64,
    thread_load_in_flight: &mut bool,
    retry_deadline: &mut tokio::time::Instant,
) -> Flow {
    match cmd {
        PlayerCmd::Restart(_) => Flow::Restart,
        PlayerCmd::SetNormalisation { .. } => Flow::Continue,
        PlayerCmd::Shutdown => Flow::Shutdown,
        PlayerCmd::Restore {
            context,
            tracks,
            offset_uri,
            position_ms,
            shuffle,
            repeat_context,
            repeat_track,
            seq,
        } => {
            *thread_load_seq = seq;
            *last_shuffle = shuffle;
            *last_repeat_ctx = repeat_context;
            *last_repeat_track = repeat_track;
            activate(spirc, activated).await;
            let position_ms = position_ms.min(u32::MAX as u64) as u32;
            let load_cmd = PlayerCmd::Load {
                context: context.clone(),
                tracks: tracks.clone(),
                offset_uri: offset_uri.clone(),
                seq,
            };
            match handle_load(
                spirc,
                &load_cmd,
                false,
                position_ms,
                shuffle,
                repeat_context,
                repeat_track,
            )
            .await
            {
                Ok(()) => {
                    *last_track_uri =
                        offset_uri.or_else(|| tracks.as_ref().and_then(|t| t.first().cloned()));
                    *last_position_ms = position_ms;
                    *was_playing = false;
                    *stopped = false;
                    *awaiting_playing = true;
                    *load_retries = 0;
                    *last_load = Some(load_cmd);
                    last_queue_adds.clear();
                    pending_queue_adds.clear();
                    *thread_load_in_flight = true;
                    *retry_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                }
                Err(e) => {
                    *awaiting_playing = false;
                    *load_retries = 0;
                    *thread_load_in_flight = false;
                    emit(handle, session, PlayerEvt::Failed(e, seq));
                }
            }
            Flow::Continue
        }
        PlayerCmd::Load { seq, .. } => {
            *thread_load_seq = seq;
            activate(spirc, activated).await;
            match handle_load(
                spirc,
                &cmd,
                true,
                0,
                *last_shuffle,
                *last_repeat_ctx,
                *last_repeat_track,
            )
            .await
            {
                Ok(()) => {
                    if let PlayerCmd::Load {
                        tracks, offset_uri, ..
                    } = &cmd
                    {
                        *last_track_uri = offset_uri
                            .clone()
                            .or_else(|| tracks.as_ref().and_then(|t| t.first().cloned()));
                        *last_position_ms = 0;
                        *was_playing = true;
                    }
                    *stopped = false;
                    *last_load = Some(cmd);
                    last_queue_adds.clear();
                    pending_queue_adds.clear();
                    *thread_load_in_flight = true;
                    *load_retries = 0;
                    *awaiting_playing = true;
                    *retry_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                }
                Err(e) => {
                    *awaiting_playing = false;
                    *load_retries = 0;
                    *thread_load_in_flight = false;
                    emit(handle, session, PlayerEvt::Failed(e, seq));
                }
            }
            Flow::Continue
        }
        PlayerCmd::TransferHere(seq) => {
            *thread_load_seq = seq;
            // A fresh/inactive spirc must transfer (which activates on success);
            // calling activate() first made librespot ignore the transfer state.
            if let Err(e) = spirc.transfer(None) {
                eprintln!("transfer failed: {e}");
                emit(
                    handle,
                    session,
                    PlayerEvt::Failed(TAKEOVER_FAILED_MSG.to_string(), seq),
                );
            }
            Flow::Continue
        }
        PlayerCmd::Play => {
            *was_playing = true;
            if *stopped && let Some(orig) = last_load.clone() {
                let mut effective_adds = last_queue_adds.clone();
                effective_adds.extend(pending_queue_adds.iter().cloned());
                let (load, queue_incorporated) =
                    build_replay_load(&orig, last_track_uri, &effective_adds);
                let seq = command_seq(&orig).unwrap_or(*thread_load_seq);
                *thread_load_seq = seq;
                match handle_load(
                    spirc,
                    &load,
                    true,
                    *last_position_ms,
                    *last_shuffle,
                    *last_repeat_ctx,
                    *last_repeat_track,
                )
                .await
                {
                    Ok(()) => {
                        *stopped = false;
                        if queue_incorporated {
                            *last_queue_adds = effective_adds;
                            pending_queue_adds.clear();
                        } else {
                            let (promoted, failed) = apply_queue_adds(spirc, &effective_adds);
                            *last_queue_adds = promoted;
                            *pending_queue_adds = failed;
                        }
                        *last_load = Some(orig);
                        *awaiting_playing = true;
                        *thread_load_in_flight = true;
                        *load_retries = 0;
                        *retry_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                    }
                    Err(e) => {
                        *awaiting_playing = false;
                        *load_retries = 0;
                        *thread_load_in_flight = false;
                        emit(handle, session, PlayerEvt::Failed(e, seq));
                    }
                }
            } else {
                let _ = spirc.play();
            }
            Flow::Continue
        }
        PlayerCmd::Pause => {
            *was_playing = false;
            *awaiting_playing = false;
            *load_retries = 0;
            let _ = spirc.pause();
            Flow::Continue
        }
        PlayerCmd::Stop => {
            *was_playing = false;
            *awaiting_playing = false;
            *load_retries = 0;
            *stopped = true;
            player.stop();
            Flow::Continue
        }
        PlayerCmd::Next => {
            *awaiting_playing = false;
            let _ = spirc.next();
            Flow::Continue
        }
        PlayerCmd::Prev => {
            *awaiting_playing = false;
            let _ = spirc.prev();
            Flow::Continue
        }
        PlayerCmd::Seek(position_ms) => {
            *last_position_ms = position_ms as u32;
            let _ = spirc.set_position_ms(position_ms as u32);
            Flow::Continue
        }
        PlayerCmd::Volume(v) => {
            let _ = spirc.set_volume(volume_u16(v));
            Flow::Continue
        }
        PlayerCmd::AddToQueue(uri) => {
            if local_inactive {
                emit_status(
                    handle,
                    session,
                    "Couldn't add that track while another device is playing \u{2014} press play to take over on this computer."
                        .to_string(),
                );
                return Flow::Continue;
            }
            let added = SpotifyUri::from_uri(&uri).ok().and_then(|parsed| {
                match spirc.add_to_queue(parsed) {
                    Ok(()) => Some(()),
                    Err(e) => {
                        eprintln!("add to queue failed: {e}");
                        None
                    }
                }
            });
            if added.is_some() {
                pending_queue_adds.push(uri);
            } else {
                emit_status(
                    handle,
                    session,
                    "Couldn't add that track to the queue.".to_string(),
                );
            }
            Flow::Continue
        }
        PlayerCmd::Shuffle(on) => {
            *last_shuffle = on;
            let _ = spirc.shuffle(on);
            Flow::Continue
        }
        PlayerCmd::Repeat(mode) => {
            *last_repeat_ctx = mode == RepeatMode::Context;
            *last_repeat_track = mode == RepeatMode::Track;
            let _ = spirc.repeat(mode == RepeatMode::Context);
            let _ = spirc.repeat_track(mode == RepeatMode::Track);
            Flow::Continue
        }
    }
}

fn forward_event(event: PlayerEvent, load_seq: u64) -> Option<PlayerEvt> {
    match event {
        PlayerEvent::Playing { track_id, .. } => {
            Some(PlayerEvt::TrackStarted(track_id.to_string(), load_seq))
        }
        PlayerEvent::Paused {
            track_id,
            position_ms,
            ..
        } => Some(PlayerEvt::Paused(
            position_ms,
            Some(track_id.to_string()),
            load_seq,
        )),
        PlayerEvent::Stopped { track_id, .. } => {
            Some(PlayerEvt::Stopped(Some(track_id.to_string()), load_seq))
        }
        PlayerEvent::PositionChanged { position_ms, .. } => Some(PlayerEvt::Position(position_ms)),
        PlayerEvent::Seeked { position_ms, .. } => Some(PlayerEvt::Seeked(position_ms)),
        PlayerEvent::VolumeChanged { volume, .. } => Some(PlayerEvt::Volume(volume)),
        PlayerEvent::SetQueue { next_tracks, .. } => {
            // Upcoming-only: prev/current are history, not jump targets (the
            // current track is shown as the popover's header row instead).
            let uris: Vec<String> = next_tracks.iter().map(|t| t.uri.clone()).collect();
            Some(PlayerEvt::QueueChanged(uris))
        }
        PlayerEvent::Unavailable { .. } => Some(PlayerEvt::Failed(
            "That track is unavailable for local playback.".to_string(),
            load_seq,
        )),
        PlayerEvent::SessionDisconnected { .. } => Some(PlayerEvt::SessionInactive),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PlayerCmd, PlayerEvt, bitrate_cfg, build_replay_load, command_seq, forward_event,
        is_takeover_transport, parse_normalisation_type, volume_u16,
    };
    use librespot::core::SpotifyUri;
    use librespot::playback::config::{Bitrate, NormalisationType};
    use librespot::playback::player::{PlayerEvent, QueueTrack};

    #[test]
    fn volume_percent_maps_linearly_to_mixer_u16() {
        assert_eq!(volume_u16(0.0), 0);
        assert_eq!(volume_u16(0.5), 32768);
        assert_eq!(volume_u16(1.0), u16::MAX);
    }

    #[test]
    fn replay_load_overrides_offset_and_keeps_queue_adds() {
        let orig = PlayerCmd::Load {
            context: None,
            tracks: Some(vec!["spotify:track:first".to_string()]),
            offset_uri: Some("spotify:track:first".to_string()),
            seq: 7,
        };
        let adds = vec!["spotify:track:queued".to_string()];
        let (load, incorporated) =
            build_replay_load(&orig, &Some("spotify:track:stopped".to_string()), &adds);
        assert!(incorporated);
        match load {
            PlayerCmd::Load {
                tracks, offset_uri, ..
            } => {
                assert_eq!(offset_uri.as_deref(), Some("spotify:track:stopped"));
                assert_eq!(
                    tracks,
                    Some(vec![
                        "spotify:track:stopped".to_string(),
                        "spotify:track:queued".to_string()
                    ])
                );
            }
            _ => panic!("expected Load replay"),
        }
    }

    #[test]
    fn transport_takeover_and_command_seq() {
        assert!(is_takeover_transport(&PlayerCmd::Play));
        assert!(is_takeover_transport(&PlayerCmd::Pause));
        assert!(is_takeover_transport(&PlayerCmd::Stop));
        assert!(is_takeover_transport(&PlayerCmd::Seek(1000)));
        assert!(!is_takeover_transport(&PlayerCmd::Volume(0.5)));
        assert!(!is_takeover_transport(&PlayerCmd::AddToQueue(
            "spotify:track:x".to_string()
        )));
        let load = PlayerCmd::Load {
            context: None,
            tracks: Some(vec!["spotify:track:x".to_string()]),
            offset_uri: None,
            seq: 42,
        };
        assert_eq!(command_seq(&load), Some(42));
        assert_eq!(command_seq(&PlayerCmd::Pause), None);
    }

    #[test]
    fn volume_u16_clamps_and_rounds_boundaries() {
        assert_eq!(volume_u16(-0.5), 0);
        assert_eq!(volume_u16(0.0), 0);
        assert_eq!(volume_u16(0.25), 16384);
        assert_eq!(volume_u16(1.0), u16::MAX);
        assert_eq!(volume_u16(1.5), u16::MAX);
    }

    #[test]
    fn bitrate_and_normalisation_type_mappings() {
        assert_eq!(bitrate_cfg(96), Bitrate::Bitrate96);
        assert_eq!(bitrate_cfg(160), Bitrate::Bitrate160);
        assert_eq!(bitrate_cfg(320), Bitrate::Bitrate320);
        assert_eq!(bitrate_cfg(0), Bitrate::Bitrate320);
        assert_eq!(bitrate_cfg(999), Bitrate::Bitrate320);

        assert_eq!(parse_normalisation_type("track"), NormalisationType::Track);
        assert_eq!(parse_normalisation_type("album"), NormalisationType::Album);
        assert_eq!(parse_normalisation_type("auto"), NormalisationType::Auto);
        assert_eq!(parse_normalisation_type("unknown"), NormalisationType::Auto);
        assert_eq!(parse_normalisation_type(""), NormalisationType::Auto);
    }

    #[test]
    fn replay_load_edges_preserve_context_offsets_and_non_load_commands() {
        let orig = PlayerCmd::Load {
            context: None,
            tracks: Some(vec!["spotify:track:first".to_string()]),
            offset_uri: Some("spotify:track:first".to_string()),
            seq: 7,
        };
        // Existing track in the explicit list: only the offset moves.
        let (load, incorporated) = build_replay_load(
            &orig,
            &Some("spotify:track:first".to_string()),
            &["spotify:track:queued".to_string()],
        );
        assert!(!incorporated);
        match load {
            PlayerCmd::Load {
                tracks, offset_uri, ..
            } => {
                assert_eq!(offset_uri.as_deref(), Some("spotify:track:first"));
                assert_eq!(tracks, Some(vec!["spotify:track:first".to_string()]));
            }
            _ => panic!("expected Load"),
        }

        // Context loads never rewrite the track list, only override the offset.
        let context_load = PlayerCmd::Load {
            context: Some("spotify:album:a".to_string()),
            tracks: None,
            offset_uri: Some("spotify:track:first".to_string()),
            seq: 8,
        };
        let (load, incorporated) = build_replay_load(
            &context_load,
            &Some("spotify:track:stopped".to_string()),
            &["spotify:track:queued".to_string()],
        );
        assert!(!incorporated);
        match load {
            PlayerCmd::Load {
                context,
                tracks,
                offset_uri,
                seq,
            } => {
                assert_eq!(context.as_deref(), Some("spotify:album:a"));
                assert_eq!(tracks, None);
                assert_eq!(offset_uri.as_deref(), Some("spotify:track:stopped"));
                assert_eq!(seq, 8);
            }
            _ => panic!("expected Load"),
        }

        // A missing captured URI leaves the original offset untouched.
        let (load, incorporated) = build_replay_load(&orig, &None, &[]);
        assert!(!incorporated);
        match load {
            PlayerCmd::Load {
                offset_uri, tracks, ..
            } => {
                assert_eq!(offset_uri.as_deref(), Some("spotify:track:first"));
                assert_eq!(tracks, Some(vec!["spotify:track:first".to_string()]));
            }
            _ => panic!("expected Load"),
        }

        // No explicit track list to rebuild: offset updates, nothing incorporated.
        let empty_list = PlayerCmd::Load {
            context: None,
            tracks: None,
            offset_uri: None,
            seq: 9,
        };
        let (load, incorporated) = build_replay_load(
            &empty_list,
            &Some("spotify:track:stopped".to_string()),
            &["spotify:track:queued".to_string()],
        );
        assert!(!incorporated);
        match load {
            PlayerCmd::Load {
                tracks, offset_uri, ..
            } => {
                assert_eq!(tracks, None);
                assert_eq!(offset_uri.as_deref(), Some("spotify:track:stopped"));
            }
            _ => panic!("expected Load"),
        }

        // Non-Load commands are cloned unchanged.
        let restore = PlayerCmd::Restore {
            context: Some("spotify:playlist:p".to_string()),
            tracks: Some(vec!["spotify:track:a".to_string()]),
            offset_uri: Some("spotify:track:a".to_string()),
            position_ms: 42,
            shuffle: true,
            repeat_context: true,
            repeat_track: false,
            seq: 11,
        };
        let (replayed, incorporated) = build_replay_load(
            &restore,
            &Some("spotify:track:b".to_string()),
            &["spotify:track:q".to_string()],
        );
        assert!(!incorporated);
        match replayed {
            PlayerCmd::Restore {
                offset_uri,
                position_ms,
                shuffle,
                seq,
                ..
            } => {
                assert_eq!(offset_uri.as_deref(), Some("spotify:track:a"));
                assert_eq!(position_ms, 42);
                assert!(shuffle);
                assert_eq!(seq, 11);
            }
            _ => panic!("expected Restore"),
        }
    }

    #[test]
    fn command_seq_and_takeover_classification_cover_all_variants() {
        let load = PlayerCmd::Load {
            context: None,
            tracks: None,
            offset_uri: None,
            seq: 1,
        };
        let restore = PlayerCmd::Restore {
            context: None,
            tracks: None,
            offset_uri: None,
            position_ms: 0,
            shuffle: false,
            repeat_context: false,
            repeat_track: false,
            seq: 2,
        };
        assert_eq!(command_seq(&load), Some(1));
        assert_eq!(command_seq(&restore), Some(2));
        assert_eq!(command_seq(&PlayerCmd::TransferHere(3)), Some(3));
        for cmd in [
            PlayerCmd::Play,
            PlayerCmd::Pause,
            PlayerCmd::Stop,
            PlayerCmd::Next,
            PlayerCmd::Prev,
            PlayerCmd::Seek(10),
            PlayerCmd::Volume(0.5),
            PlayerCmd::AddToQueue("spotify:track:x".to_string()),
            PlayerCmd::Shuffle(true),
            PlayerCmd::Repeat(crate::model::RepeatMode::Track),
            PlayerCmd::Shutdown,
            PlayerCmd::SetNormalisation {
                normalisation: true,
                normalisation_type: "auto".to_string(),
                normalisation_pregain_db: 0.0,
            },
        ] {
            assert_eq!(command_seq(&cmd), None);
        }

        assert!(is_takeover_transport(&PlayerCmd::Play));
        assert!(is_takeover_transport(&PlayerCmd::Pause));
        assert!(is_takeover_transport(&PlayerCmd::Stop));
        assert!(is_takeover_transport(&PlayerCmd::Next));
        assert!(is_takeover_transport(&PlayerCmd::Prev));
        assert!(is_takeover_transport(&PlayerCmd::Seek(500)));
        assert!(is_takeover_transport(&PlayerCmd::Shuffle(true)));
        assert!(is_takeover_transport(&PlayerCmd::Repeat(
            crate::model::RepeatMode::Context
        )));
        assert!(is_takeover_transport(&load));
        assert!(is_takeover_transport(&restore));
        assert!(!is_takeover_transport(&PlayerCmd::TransferHere(1)));
        assert!(!is_takeover_transport(&PlayerCmd::Volume(0.2)));
        assert!(!is_takeover_transport(&PlayerCmd::AddToQueue(
            "spotify:track:x".to_string()
        )));
        assert!(!is_takeover_transport(&PlayerCmd::SetNormalisation {
            normalisation: false,
            normalisation_type: "track".to_string(),
            normalisation_pregain_db: 1.0,
        }));
        assert!(!is_takeover_transport(&PlayerCmd::Shutdown));
    }

    fn spotify_track() -> SpotifyUri {
        SpotifyUri::from_uri("spotify:track:4cOdK2wGLETKBW3PvgPWqT").unwrap()
    }

    #[test]
    fn forward_event_translates_transport_and_progress_events() {
        const URI: &str = "spotify:track:4cOdK2wGLETKBW3PvgPWqT";
        let uri = spotify_track();

        match forward_event(
            PlayerEvent::Playing {
                play_request_id: 1,
                track_id: uri.clone(),
                position_ms: 0,
            },
            17,
        ) {
            Some(PlayerEvt::TrackStarted(translated, seq)) => {
                assert_eq!(translated, URI);
                assert_eq!(seq, 17);
            }
            _ => panic!("expected TrackStarted"),
        }
        match forward_event(
            PlayerEvent::Paused {
                play_request_id: 2,
                track_id: uri.clone(),
                position_ms: 1234,
            },
            18,
        ) {
            Some(PlayerEvt::Paused(pos, track, seq)) => {
                assert_eq!(pos, 1234);
                assert_eq!(track.as_deref(), Some(URI));
                assert_eq!(seq, 18);
            }
            _ => panic!("expected Paused"),
        }
        match forward_event(
            PlayerEvent::Stopped {
                play_request_id: 3,
                track_id: uri.clone(),
            },
            19,
        ) {
            Some(PlayerEvt::Stopped(track, seq)) => {
                assert_eq!(track.as_deref(), Some(URI));
                assert_eq!(seq, 19);
            }
            _ => panic!("expected Stopped"),
        }
        match forward_event(
            PlayerEvent::PositionChanged {
                play_request_id: 4,
                track_id: uri.clone(),
                position_ms: 4321,
            },
            20,
        ) {
            Some(PlayerEvt::Position(4321)) => {}
            _ => panic!("expected Position"),
        }
        match forward_event(
            PlayerEvent::Seeked {
                play_request_id: 5,
                track_id: uri.clone(),
                position_ms: 999,
            },
            21,
        ) {
            Some(PlayerEvt::Seeked(999)) => {}
            _ => panic!("expected Seeked"),
        }
        match forward_event(PlayerEvent::VolumeChanged { volume: 34567 }, 22) {
            Some(PlayerEvt::Volume(34567)) => {}
            _ => panic!("expected Volume"),
        }
    }

    #[test]
    fn forward_event_maps_queue_unavailable_session_and_ignored_events() {
        let uri = spotify_track();
        let next_tracks = vec![
            QueueTrack {
                uri: "spotify:track:next1".to_string(),
                provider: "context".to_string(),
            },
            QueueTrack {
                uri: "spotify:track:next2".to_string(),
                provider: "context".to_string(),
            },
        ];
        let current = QueueTrack {
            uri: "spotify:track:current".to_string(),
            provider: "context".to_string(),
        };
        let prev = vec![QueueTrack {
            uri: "spotify:track:prev".to_string(),
            provider: "context".to_string(),
        }];
        match forward_event(
            PlayerEvent::SetQueue {
                context_uri: "spotify:album:a".to_string(),
                current_track: Some(current),
                next_tracks,
                prev_tracks: prev,
            },
            30,
        ) {
            Some(PlayerEvt::QueueChanged(uris)) => {
                assert_eq!(
                    uris,
                    vec![
                        "spotify:track:next1".to_string(),
                        "spotify:track:next2".to_string()
                    ]
                );
            }
            _ => panic!("expected QueueChanged"),
        }
        match forward_event(
            PlayerEvent::Unavailable {
                play_request_id: 6,
                track_id: uri.clone(),
            },
            31,
        ) {
            Some(PlayerEvt::Failed(msg, seq)) => {
                assert_eq!(msg, "That track is unavailable for local playback.");
                assert_eq!(seq, 31);
            }
            _ => panic!("expected Failed"),
        }
        match forward_event(
            PlayerEvent::SessionDisconnected {
                connection_id: "c".to_string(),
                user_name: "u".to_string(),
            },
            32,
        ) {
            Some(PlayerEvt::SessionInactive) => {}
            _ => panic!("expected SessionInactive"),
        }
        assert!(
            forward_event(
                PlayerEvent::Loading {
                    play_request_id: 7,
                    track_id: uri,
                    position_ms: 0,
                },
                33,
            )
            .is_none()
        );
        assert!(
            forward_event(PlayerEvent::PlayRequestIdChanged { play_request_id: 8 }, 34).is_none()
        );
        assert!(
            forward_event(
                PlayerEvent::SessionConnected {
                    connection_id: "c".to_string(),
                    user_name: "u".to_string(),
                },
                35,
            )
            .is_none()
        );
    }
}
