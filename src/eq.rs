//! 10-band graphic EQ inserted into librespot's audio path: a `Sink` wrapper that runs
//! every f64 sample through persistent peaking biquads before delegating. Parameters are
//! shared with the UI through a RwLock read once per packet (packets are ~10-20ms of
//! audio, so contention is nil and band drags take effect click-free).

use librespot::playback::audio_backend::{Sink, SinkResult};
use librespot::playback::convert::Converter;
use librespot::playback::decoder::AudioPacket;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};

/// librespot's playback pipeline is fixed 44.1kHz stereo (its own constants).
pub const SAMPLE_RATE: f64 = 44_100.0;
pub const NUM_CHANNELS: usize = 2;
pub const BAND_FREQS: [f64; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
];
const BAND_Q: f64 = 1.41; // ~octave-spaced graphic EQ standard

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqSettings {
    #[serde(default, deserialize_with = "de_tolerant_f32")]
    pub preamp_db: f32,
    #[serde(default, deserialize_with = "de_tolerant_gains")]
    pub gains: [f32; 10],
    #[serde(default)]
    pub bypass: bool,
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            preamp_db: 0.0,
            gains: [0.0; 10],
            bypass: false,
        }
    }
}

fn clamp_db(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-12.0, 12.0)
    } else {
        0.0
    }
}

fn de_tolerant_f32<'de, D>(deserializer: D) -> Result<f32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let v = match value {
        Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0) as f32,
        Some(serde_json::Value::String(s)) => s.trim().parse::<f32>().unwrap_or(0.0),
        _ => 0.0,
    };
    Ok(clamp_db(v))
}

fn de_tolerant_gains<'de, D>(deserializer: D) -> Result<[f32; 10], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let mut gains = [0.0f32; 10];
    if let Some(serde_json::Value::Array(items)) = value {
        for (slot, item) in gains.iter_mut().zip(items) {
            let v = match item {
                serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0) as f32,
                serde_json::Value::String(s) => s.trim().parse::<f32>().unwrap_or(0.0),
                _ => 0.0,
            };
            *slot = clamp_db(v);
        }
    }
    Ok(gains)
}

fn de_tolerant_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    })
}

/// Tolerantly deserialize saved custom presets: one bad field or entry must not
/// discard all of settings.json. Serialized format is unchanged.
pub(crate) fn de_custom_presets<'de, D>(deserializer: D) -> Result<Vec<CustomPreset>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let Some(serde_json::Value::Array(items)) = value else {
        return Ok(Vec::new());
    };
    let mut presets = Vec::new();
    for item in items {
        match serde_json::from_value::<CustomPreset>(item) {
            Ok(preset) => {
                let preset = preset.sanitized();
                if !preset.name.trim().is_empty() {
                    presets.push(preset);
                }
            }
            Err(e) => eprintln!("ferrite: ignoring malformed EQ preset: {e}"),
        }
    }
    Ok(presets)
}

impl EqSettings {
    /// Keep hand-edited/legacy settings finite and in the UI's dB range.
    pub fn sanitized(mut self) -> Self {
        self.preamp_db = clamp_db(self.preamp_db);
        for g in &mut self.gains {
            *g = clamp_db(*g);
        }
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomPreset {
    #[serde(default, deserialize_with = "de_tolerant_string")]
    pub name: String,
    #[serde(default, deserialize_with = "de_tolerant_gains")]
    pub gains: [f32; 10],
    #[serde(default, deserialize_with = "de_tolerant_f32")]
    pub preamp_db: f32,
}

impl CustomPreset {
    pub fn sanitized(mut self) -> Self {
        self.preamp_db = clamp_db(self.preamp_db);
        for g in &mut self.gains {
            *g = clamp_db(*g);
        }
        self
    }
}

/// (name, gains dB, preamp dB). Boost-heavy presets carry negative preamp because
/// cascaded peaking bands stack above their nominal gain in overlap regions.
pub const BUILTIN_PRESETS: [(&str, [f32; 10], f32); 5] = [
    ("Flat", [0.0; 10], 0.0),
    (
        "Bass Boost",
        [9.0, 7.0, 4.0, 1.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0],
        -3.0,
    ),
    (
        "Treble Boost",
        [-4.0, -3.0, -1.0, 0.0, 1.0, 3.0, 5.0, 7.0, 8.0, 9.0],
        -3.0,
    ),
    (
        "Vocal",
        [-3.0, -2.0, 0.0, 2.0, 4.0, 5.0, 4.0, 2.0, 0.0, -2.0],
        -1.0,
    ),
    (
        "Rock",
        [6.0, 4.0, 2.0, 0.0, 1.0, 0.0, -1.0, 2.0, 4.0, 6.0],
        -2.0,
    ),
];

pub type SharedEq = Arc<RwLock<EqSettings>>;

pub fn shared(settings: &EqSettings) -> SharedEq {
    Arc::new(RwLock::new(*settings))
}

#[derive(Clone, Copy)]
struct Biquad {
    // Normalized peaking coefficients, shared by both channels. RBJ peaking
    // has b1 == a1 exactly (both -2cos/a0), so b1 is not stored: the DF2T
    // state update uses a1*(x-y) instead of b1*x - a1*y (one less multiply).
    b0: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    // DF2T state per channel: (s1, s2).
    state: [(f64, f64); NUM_CHANNELS],
}

impl Biquad {
    /// RBJ peaking filter coefficients, normalized for DF2T.
    fn peaking(freq: f64, gain_db: f64) -> Self {
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * std::f64::consts::PI * freq / SAMPLE_RATE;
        let alpha = w.sin() / (2.0 * BAND_Q);
        let cos = w.cos();
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha / a) / a0,
            state: [(0.0, 0.0); NUM_CHANNELS],
        }
    }

    /// DF2T step for one stereo frame through this band, both channels with
    /// shared coefficients (band-major: coeffs stay in registers across the
    /// pair). Mathematically equivalent to DF1; ~2x the throughput.
    #[inline]
    fn run2(&mut self, frame: &mut [f64; NUM_CHANNELS]) {
        for ch in 0..NUM_CHANNELS {
            let x = frame[ch];
            let y = self.b0 * x + self.state[ch].0;
            self.state[ch].0 = self.a1 * (x - y) + self.state[ch].1;
            self.state[ch].1 = self.b2 * x - self.a2 * y;
            frame[ch] = y;
        }
    }
}

pub struct EqSink {
    inner: Box<dyn Sink>,
    eq: SharedEq,
    /// Compact active-band storage: only nonzero-gain bands are present, in
    /// band order (`band_pos` maps band index -> compact slot).
    bands: [Biquad; 10],
    band_pos: [Option<usize>; 10],
    active_len: usize,
    last: EqSettings,
}

impl EqSink {
    /// Rebuild the compact active-band array for new gains. Zero-gain bands
    /// are omitted: a 0dB peaking band is the identity with all-zero DF2T
    /// state, so omitting it is exact, and a reactivated band starts clean.
    /// Still-active bands carry their state across the rebuild.
    fn rebuild_active(&mut self, gains: [f32; 10]) {
        let mut compact = [Biquad::peaking(BAND_FREQS[0], 0.0); 10];
        let mut pos = [None; 10];
        let mut n = 0;
        for i in 0..10 {
            if gains[i] != 0.0 {
                let mut b = Biquad::peaking(BAND_FREQS[i], gains[i] as f64);
                if let Some(old) = self.band_pos[i] {
                    b.state = self.bands[old].state;
                }
                compact[n] = b;
                pos[i] = Some(n);
                n += 1;
            }
        }
        self.bands = compact;
        self.band_pos = pos;
        self.active_len = n;
    }

    /// One packet through preamp + active cascade + clamp. `N` is the active
    /// band count, dispatched at compile time so the cascade unrolls.
    fn process<const N: usize>(&mut self, samples: &mut [f64], preamp: f64) {
        for frame in samples.as_chunks_mut::<NUM_CHANNELS>().0 {
            for v in frame.iter_mut() {
                *v *= preamp;
            }
            for band in &mut self.bands[..N] {
                band.run2(frame);
            }
            for v in frame.iter_mut() {
                *v = v.clamp(-1.0, 1.0);
            }
        }
    }

    pub fn new(inner: Box<dyn Sink>, eq: SharedEq) -> Self {
        let bands = BAND_FREQS.map(|f| Biquad::peaking(f, 0.0));
        // `last` starts at the all-zero default (matching the empty active
        // set above) so the first write() rebuilds to the loaded settings
        // instead of assuming they're live.
        Self {
            inner,
            eq,
            bands,
            band_pos: [None; 10],
            active_len: 0,
            last: EqSettings::default(),
        }
    }
}

impl Sink for EqSink {
    fn start(&mut self) -> SinkResult<()> {
        self.inner.start()
    }

    fn stop(&mut self) -> SinkResult<()> {
        self.inner.stop()
    }

    fn write(&mut self, mut packet: AudioPacket, converter: &mut Converter) -> SinkResult<()> {
        let settings = self
            .eq
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .sanitized();
        if settings != self.last {
            self.rebuild_active(settings.gains);
            self.last = settings;
        }
        // Flat identity (no active bands, unity preamp) skips processing
        // entirely — semantically identical to the bypass path.
        if !settings.bypass && (self.active_len > 0 || settings.preamp_db != 0.0) {
            let preamp = 10f64.powf(settings.preamp_db as f64 / 20.0);
            if let AudioPacket::Samples(samples) = &mut packet {
                match self.active_len {
                    0 => self.process::<0>(samples, preamp),
                    1 => self.process::<1>(samples, preamp),
                    2 => self.process::<2>(samples, preamp),
                    3 => self.process::<3>(samples, preamp),
                    4 => self.process::<4>(samples, preamp),
                    5 => self.process::<5>(samples, preamp),
                    6 => self.process::<6>(samples, preamp),
                    7 => self.process::<7>(samples, preamp),
                    8 => self.process::<8>(samples, preamp),
                    9 => self.process::<9>(samples, preamp),
                    _ => self.process::<10>(samples, preamp),
                }
            }
        }
        self.inner.write(packet, converter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct CaptureSink {
        out: Arc<Mutex<Vec<f64>>>,
    }

    impl Sink for CaptureSink {
        fn write(&mut self, packet: AudioPacket, _converter: &mut Converter) -> SinkResult<()> {
            if let AudioPacket::Samples(samples) = packet {
                self.out.lock().unwrap().extend(samples);
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct NullSink {
        samples: Arc<std::sync::atomic::AtomicU64>,
    }

    impl Sink for NullSink {
        fn write(&mut self, packet: AudioPacket, _converter: &mut Converter) -> SinkResult<()> {
            if let AudioPacket::Samples(samples) = packet {
                self.samples
                    .fetch_add(samples.len() as u64, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(())
        }
    }

    fn run_through(settings: EqSettings, input: &[f64]) -> Vec<f64> {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let inner = Box::new(CaptureSink {
            out: captured.clone(),
        });
        let mut sink = EqSink::new(inner, shared(&settings));
        let mut converter = Converter::new(None);
        // Interleave mono test tone into stereo frames.
        let stereo: Vec<f64> = input.iter().flat_map(|s| [*s, *s]).collect();
        sink.write(AudioPacket::Samples(stereo), &mut converter)
            .unwrap();
        captured.lock().unwrap().clone()
    }

    fn sine(freq: f64, secs: f64) -> Vec<f64> {
        let n = (SAMPLE_RATE * secs) as usize;
        (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / SAMPLE_RATE).sin() * 0.5)
            .collect()
    }

    fn rms(v: &[f64]) -> f64 {
        let tail = &v[v.len() / 2..];
        (tail.iter().map(|s| s * s).sum::<f64>() / tail.len() as f64).sqrt()
    }

    #[test]
    fn center_band_gain_is_nominal() {
        let input = sine(1_000.0, 1.0);
        let mut gains = [0.0f32; 10];
        gains[5] = 6.0; // 1kHz band
        let out = run_through(
            EqSettings {
                gains,
                ..Default::default()
            },
            &input,
        );
        let ratio = rms(&out) / rms(&input);
        let expected = 10f64.powf(6.0 / 20.0);
        assert!(
            (ratio / expected - 1.0).abs() < 0.15,
            "ratio {ratio} vs expected {expected}"
        );
    }

    #[test]
    fn bypass_is_bit_exact() {
        let input = sine(440.0, 0.1);
        let mut gains = [0.0f32; 10];
        gains[2] = 12.0;
        let out = run_through(
            EqSettings {
                gains,
                bypass: true,
                ..Default::default()
            },
            &input,
        );
        let expected: Vec<f64> = input.iter().flat_map(|s| [*s, *s]).collect();
        assert_eq!(out, expected);
    }

    #[test]
    fn extreme_settings_stay_finite_and_clamped() {
        let input = sine(100.0, 0.5);
        let out = run_through(
            EqSettings {
                preamp_db: 12.0,
                gains: [12.0; 10],
                ..Default::default()
            },
            &input,
        );
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }

    #[test]
    fn settings_sanitizer_clamps_and_rejects_non_finite() {
        let s = EqSettings {
            preamp_db: f32::NAN,
            gains: [
                f32::INFINITY,
                -99.0,
                99.0,
                f32::NAN,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ],
            bypass: false,
        }
        .sanitized();
        assert_eq!(s.preamp_db, 0.0);
        assert_eq!(s.gains[0], 0.0);
        assert_eq!(s.gains[1], -12.0);
        assert_eq!(s.gains[2], 12.0);
        assert_eq!(s.gains[3], 0.0);
        let p = CustomPreset {
            name: "x".to_string(),
            gains: [f32::NAN; 10],
            preamp_db: 99.0,
        }
        .sanitized();
        assert_eq!(p.preamp_db, 12.0);
        assert!(p.gains.iter().all(|g| *g == 0.0));
    }

    #[test]
    fn malformed_custom_preset_fields_use_tolerant_defaults() {
        let preset: CustomPreset = serde_json::from_str(
            r#"{"name":"Partial","gains":[3.0,"bad",99.0],"preamp_db":"oops"}"#,
        )
        .unwrap();
        assert_eq!(preset.name, "Partial");
        assert_eq!(preset.gains[0], 3.0);
        assert_eq!(preset.gains[1], 0.0);
        assert_eq!(preset.gains[2], 12.0);
        assert_eq!(preset.preamp_db, 0.0);

        let missing: CustomPreset = serde_json::from_str(r#"{"name":"Sparse"}"#).unwrap();
        assert_eq!(missing.gains, [0.0; 10]);
        assert_eq!(missing.preamp_db, 0.0);
    }

    /// Throughput benchmark (not run in CI): feeds ~120s of stereo audio through
    /// the Rock preset in 1024-frame packets and reports the realtime multiple.
    /// Run: cargo test --release bench_eq_throughput -- --ignored --nocapture
    #[test]
    #[ignore = "benchmark"]
    fn bench_eq_throughput() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Instant;
        let (_, gains, preamp_db) = BUILTIN_PRESETS[4]; // Rock
        let settings = EqSettings {
            preamp_db,
            gains,
            bypass: false,
        };
        let counted = Arc::new(AtomicU64::new(0));
        let inner = Box::new(NullSink {
            samples: counted.clone(),
        });
        let mut sink = EqSink::new(inner, shared(&settings));
        let mut converter = Converter::new(None);
        let frames = 1_024usize;
        let packet: Vec<f64> = (0..frames * NUM_CHANNELS)
            .map(|i| ((i as f64) * 0.371).sin() * 0.5)
            .collect();
        // Warmup pass (first-write retune + caches) outside the timed region.
        for _ in 0..43 {
            sink.write(AudioPacket::Samples(packet.clone()), &mut converter)
                .unwrap();
        }
        counted.store(0, Ordering::Relaxed);
        let packets: usize = 120 * 43;
        let start = Instant::now();
        for _ in 0..packets {
            sink.write(AudioPacket::Samples(packet.clone()), &mut converter)
                .unwrap();
        }
        let elapsed = start.elapsed();
        let expected = (packets * frames * NUM_CHANNELS) as u64;
        assert_eq!(counted.load(Ordering::Relaxed), expected);
        let secs = expected as f64 / NUM_CHANNELS as f64 / SAMPLE_RATE;
        let realtime = secs / elapsed.as_secs_f64();
        println!(
            "EQ throughput: {secs:.1}s stereo audio in {:.1}ms ({realtime:.0}x realtime, {:.1} Msamples/s)",
            elapsed.as_secs_f64() * 1000.0,
            expected as f64 / elapsed.as_secs_f64() / 1e6,
        );
        // Flat preset: every band zero-gain (all skipped) — the skip ceiling.
        let mut flat = EqSink::new(
            Box::new(NullSink {
                samples: counted.clone(),
            }),
            shared(&EqSettings::default()),
        );
        counted.store(0, Ordering::Relaxed);
        let start = Instant::now();
        for _ in 0..packets {
            flat.write(AudioPacket::Samples(packet.clone()), &mut converter)
                .unwrap();
        }
        let elapsed = start.elapsed();
        assert_eq!(counted.load(Ordering::Relaxed), expected);
        println!(
            "EQ throughput (flat/skipped): {:.1}ms ({:.0}x realtime)",
            elapsed.as_secs_f64() * 1000.0,
            secs / elapsed.as_secs_f64()
        );
    }
}
