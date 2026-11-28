//! MODULE_CONTRACT: Procedural & embedded 8-bit `48 000 Hz` Opus ringtone catalog (`RINGTONE_PRESETS`), ETSI `425 Hz` ringback generator, and speaker test chime synthesizer (`TonePlayer`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero heap allocations, mutexes, or file I/O during real-time `cpal` frame synthesis (embedded `.opus` tracks are pre-decoded once into `'static` `OnceLock` `48 kHz` PCM slices on worker startup); amplitudes strictly bounded within `[-32767, 32767]` with smooth fade envelopes to prevent speaker clicks.
//! SAFETY_AND_RT: Pure oscillator/envelope math and `'static` slice indexing executing on fixed stack buffers inside the real-time audio mixer.

use std::f32::consts::{PI, TAU};
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use opus_pure::{OggOpusReader, Trim, MAX_PACKET_SAMPLES};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::{AEC3_SUBBLOCK_SAMPLES_10MS, CANONICAL_SAMPLE_RATE_HZ};

const RAW_OPUS_HIGH_SCORE_CALL: &[u8] = include_bytes!("../../../ringtones/High_Score_Call.opus");
const RAW_OPUS_PRESS_START_AGAIN: &[u8] =
    include_bytes!("../../../ringtones/Press_Start_Again.opus");
const RAW_OPUS_REST_BEFORE_QUEST: &[u8] =
    include_bytes!("../../../ringtones/Rest_Before_the_Quest.opus");
const RAW_OPUS_SUNNY_SIDE_QUEST: &[u8] = include_bytes!("../../../ringtones/Sunny_Side_Quest.opus");

/// Reserved ringtone preset identifier selecting the user-imported custom ringtone buffer.
pub const CUSTOM_RINGTONE_ID: &str = "custom";
/// Audio file extensions supported for user-imported custom ringtones (`Settings -> Audio`).
pub const SUPPORTED_RINGTONE_EXTENSIONS: [&str; 6] = ["mp3", "wav", "ogg", "opus", "flac", "m4a"];

const MAX_CUSTOM_RINGTONE_FILE_BYTES: usize = 25 * 1024 * 1024; // 25 MiB safety bound
const MAX_CUSTOM_RINGTONE_SECONDS: usize = 60;
const RINGTONE_PREVIEW_MAX_SAMPLES_48K: u64 = (CANONICAL_SAMPLE_RATE_HZ as u64) * 20; // 20.0 s preview phrase
const EMBEDDED_PREVIEW_FADEOUT_SAMPLES_48K: u64 = (CANONICAL_SAMPLE_RATE_HZ as u64 * 35) / 100; // 350 ms smooth release

static EMBEDDED_8BIT_PCM_48K: OnceLock<[Box<[i16]>; 4]> = OnceLock::new();

/// Pre-decodes all embedded `./ringtones/*.opus` tracks into `'static` `48 kHz` mono PCM on a background thread
/// so real-time `cpal` callbacks never allocate or decode on the audio thread.
pub fn warm_embedded_ringtones() {
    let _ = embedded_8bit_tracks();
}

fn embedded_8bit_tracks() -> &'static [Box<[i16]>; 4] {
    EMBEDDED_8BIT_PCM_48K.get_or_init(|| {
        [
            decode_and_condition_opus_to_48k(RAW_OPUS_HIGH_SCORE_CALL),
            decode_and_condition_opus_to_48k(RAW_OPUS_PRESS_START_AGAIN),
            decode_and_condition_opus_to_48k(RAW_OPUS_SUNNY_SIDE_QUEST),
            decode_and_condition_opus_to_48k(RAW_OPUS_REST_BEFORE_QUEST),
        ]
    })
}

fn decode_and_condition_opus_to_48k(opus_bytes: &[u8]) -> Box<[i16]> {
    let Ok(mono_48k) = decode_opus_to_mono_48k(opus_bytes) else {
        return Vec::new().into_boxed_slice();
    };
    condition_mono_48k_to_i16(mono_48k, true).unwrap_or_default()
}

fn decode_opus_to_mono_48k(opus_bytes: &[u8]) -> Result<Vec<f32>, String> {
    let mut reader = OggOpusReader::new(Cursor::new(opus_bytes))
        .map_err(|_| "Invalid or corrupted Ogg Opus container".to_string())?;
    let head = reader.head().clone();
    let channels = (head.channel_count as usize).max(1);
    let mut decoder = head
        .decoder(CANONICAL_SAMPLE_RATE_HZ as i32)
        .map_err(|_| "Failed to initialize Opus decoder".to_string())?;
    let Ok(mut trim) = Trim::new(&head, CANONICAL_SAMPLE_RATE_HZ as i32, channels) else {
        return Err("Invalid Opus pre-skip metadata".to_string());
    };

    let max_samples = (CANONICAL_SAMPLE_RATE_HZ as usize) * MAX_CUSTOM_RINGTONE_SECONDS;
    let mut block = vec![0.0_f32; MAX_PACKET_SAMPLES * channels];
    let mut mono_48k: Vec<f32> = Vec::with_capacity((CANONICAL_SAMPLE_RATE_HZ as usize) * 32);

    for pkt_res in reader.packets() {
        let Ok(pkt) = pkt_res else {
            break;
        };
        let Ok(n_frames) = decoder.decode(&pkt.data, MAX_PACKET_SAMPLES, &mut block) else {
            continue;
        };
        let kept = trim.keep(&pkt, &block[..n_frames * channels]);
        if channels == 1 {
            for &s in kept {
                mono_48k.push(if s.is_finite() {
                    s.clamp(-1.0, 1.0)
                } else {
                    0.0
                });
            }
        } else {
            let inv_ch = 1.0 / (channels as f32);
            for frame in kept.chunks_exact(channels) {
                let sum: f32 = frame.iter().copied().sum();
                let m = sum * inv_ch;
                mono_48k.push(if m.is_finite() {
                    m.clamp(-1.0, 1.0)
                } else {
                    0.0
                });
            }
        }
        if mono_48k.len() >= max_samples + CANONICAL_SAMPLE_RATE_HZ as usize {
            break;
        }
    }

    Ok(mono_48k)
}

fn resample_f32_linear(src: &[f32], from_hz: u32, to_hz: u32) -> Vec<f32> {
    if src.is_empty() || from_hz == 0 || to_hz == 0 {
        return Vec::new();
    }
    if from_hz == to_hz {
        return src.to_vec();
    }
    let out_len = (((src.len() as f64) * (to_hz as f64)) / (from_hz as f64))
        .round()
        .max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    let step = (from_hz as f64) / (to_hz as f64);
    let last_idx = src.len() - 1;
    for i in 0..out_len {
        let pos = (i as f64) * step;
        let idx = (pos.floor() as usize).min(last_idx);
        let next = (idx + 1).min(last_idx);
        let frac = (pos - (idx as f64)) as f32;
        out.push(src[idx] + (src[next] - src[idx]) * frac);
    }
    out
}

fn condition_mono_48k_to_i16(
    mut mono_48k: Vec<f32>,
    apply_chiptune_lpf: bool,
) -> Result<Box<[i16]>, String> {
    // Trim leading silence so incoming calls and previews start right on the first note.
    if let Some(first_active) = mono_48k.iter().position(|&v| v.abs() > 0.003) {
        let keep_from = first_active.saturating_sub(240);
        if keep_from > 0 {
            mono_48k.drain(0..keep_from);
        }
    }
    let max_samples = (CANONICAL_SAMPLE_RATE_HZ as usize) * MAX_CUSTOM_RINGTONE_SECONDS;
    if mono_48k.len() > max_samples {
        mono_48k.truncate(max_samples);
    }
    if mono_48k.len() < 1_024 {
        return Err("Audio file contains too little audible audio (< 25 ms)".to_string());
    }

    if apply_chiptune_lpf {
        // Gentle 1-pole low-pass at ~11 kHz (`alpha = 0.58` @ 48 kHz) tames harsh square-wave edges
        // while keeping crisp 8-bit chiptune character.
        let mut lp = 0.0_f32;
        for s in &mut mono_48k {
            lp += 0.58 * (*s - lp);
            *s = lp;
        }
    }

    // Normalize loudness to match built-in softphone ringtones comfortably on headsets (`peak <= 0.18`).
    let sum_sq: f64 = mono_48k.iter().map(|&v| (v as f64) * (v as f64)).sum();
    let rms = (sum_sq / (mono_48k.len() as f64)).sqrt() as f32;
    let peak = mono_48k.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
    let target_rms_gain = if rms > 1e-4 { 0.062 / rms } else { 1.0 };
    let peak_cap_gain = if peak > 1e-4 { 0.180 / peak } else { 1.0 };
    let scale = target_rms_gain.min(peak_cap_gain).clamp(0.02, 2.5);

    let total = mono_48k.len() as u64;
    let fade_in = 1_440u64.min(total / 8); // 30 ms smooth attack
    let fade_out = 7_200u64.min(total / 6); // 150 ms smooth loop tail
    let mut pcm = Vec::with_capacity(mono_48k.len());
    for (idx, &v) in mono_48k.iter().enumerate() {
        let env = raised_cosine_edge(idx as u64, total, fade_in, fade_out);
        let scaled = (v * scale * env).clamp(-0.20, 0.20);
        pcm.push((scaled * 32_767.0).round() as i16);
    }
    Ok(pcm.into_boxed_slice())
}

fn is_ogg_opus_bytes(bytes: &[u8], ext_hint: Option<&str>) -> bool {
    if ext_hint.is_some_and(|e| e.eq_ignore_ascii_case("opus")) {
        return true;
    }
    bytes.starts_with(b"OggS")
        && bytes[..bytes.len().min(128)]
            .windows(8)
            .any(|w| w == b"OpusHead")
}

/// Decodes user-supplied audio (`MP3`, `WAV`, `OGG`, `OPUS`, `FLAC`, `M4A`) into normalized `48 kHz` mono PCM.
pub fn decode_custom_ringtone_bytes(
    bytes: &[u8],
    ext_hint: Option<&str>,
) -> Result<Arc<[i16]>, String> {
    if bytes.is_empty() {
        return Err("Selected audio file is empty".to_string());
    }
    if bytes.len() > MAX_CUSTOM_RINGTONE_FILE_BYTES {
        return Err("Audio file exceeds 25 MiB size limit".to_string());
    }

    if is_ogg_opus_bytes(bytes, ext_hint) {
        let mono_48k = decode_opus_to_mono_48k(bytes)?;
        let pcm = condition_mono_48k_to_i16(mono_48k, false)?;
        return Ok(Arc::from(pcm));
    }

    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = ext_hint {
        let clean = ext.trim().trim_start_matches('.');
        if !clean.is_empty() {
            hint.with_extension(clean);
        }
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|_| {
            "Unsupported or corrupted audio file (supported: MP3, WAV, OGG, Opus, FLAC, M4A)"
                .to_string()
        })?;

    let mut format = probed.format;
    let (track_id, codec_params) = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .map(|t| (t.id, t.codec_params.clone()))
        .ok_or_else(|| "No playable audio track found in file".to_string())?;

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|_| "Audio codec inside file is not supported".to_string())?;

    let mut source_rate_hz = codec_params.sample_rate.unwrap_or(CANONICAL_SAMPLE_RATE_HZ);
    let mut mono_src: Vec<f32> = Vec::with_capacity((source_rate_hz as usize) * 10);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let pkt = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => break,
            Err(_) => break,
        };
        if pkt.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&pkt) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };

        let spec = *decoded.spec();
        if spec.rate > 0 {
            source_rate_hz = spec.rate;
        }
        let channels = spec.channels.count().max(1);
        let frames = decoded.frames();
        let cap = (frames * channels) as u64;
        if sample_buf
            .as_ref()
            .is_none_or(|b| b.capacity() < cap as usize)
        {
            sample_buf = Some(SampleBuffer::<f32>::new(cap, spec));
        }
        if let Some(buf) = sample_buf.as_mut() {
            buf.copy_interleaved_ref(decoded);
            let samples = buf.samples();
            if channels == 1 {
                for &s in samples {
                    mono_src.push(if s.is_finite() {
                        s.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    });
                }
            } else {
                let inv_ch = 1.0 / (channels as f32);
                for frame in samples.chunks_exact(channels) {
                    let sum: f32 = frame.iter().copied().sum();
                    let m = sum * inv_ch;
                    mono_src.push(if m.is_finite() {
                        m.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    });
                }
            }
        }
        let cap_src = (source_rate_hz as usize).saturating_mul(MAX_CUSTOM_RINGTONE_SECONDS + 2);
        if mono_src.len() >= cap_src {
            break;
        }
    }

    let mono_48k = resample_f32_linear(&mono_src, source_rate_hz, CANONICAL_SAMPLE_RATE_HZ);
    let pcm = condition_mono_48k_to_i16(mono_48k, false)?;
    Ok(Arc::from(pcm))
}

/// Raw file bytes, normalized lowercase extension, and decoded `48 kHz` mono PCM.
pub type DecodedCustomRingtone = (Vec<u8>, String, Arc<[i16]>);

/// Reads and decodes a custom ringtone file from disk into normalized `48 kHz` mono PCM.
pub fn decode_custom_ringtone_file(path: &Path) -> Result<DecodedCustomRingtone, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    if meta.len() > MAX_CUSTOM_RINGTONE_FILE_BYTES as u64 {
        return Err("Audio file exceeds 25 MiB size limit".to_string());
    }
    let bytes =
        std::fs::read(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| SUPPORTED_RINGTONE_EXTENSIONS.contains(&s.as_str()))
        .unwrap_or_else(|| {
            if bytes.starts_with(b"OggS") {
                if bytes[..bytes.len().min(128)]
                    .windows(8)
                    .any(|w| w == b"OpusHead")
                {
                    "opus".to_string()
                } else {
                    "ogg".to_string()
                }
            } else if bytes.starts_with(b"RIFF") {
                "wav".to_string()
            } else if bytes.starts_with(b"fLaC") {
                "flac".to_string()
            } else if bytes.starts_with(b"ID3")
                || (bytes.len() > 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
            {
                "mp3".to_string()
            } else {
                "m4a".to_string()
            }
        });
    let pcm = decode_custom_ringtone_bytes(&bytes, Some(&ext))?;
    Ok((bytes, ext, pcm))
}

/// Copyable preset identifier safe to pass through lock-free real-time command queues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RingtonePresetId {
    #[default]
    YaruSoftPulse,
    NordicMarimba,
    ClassicDesk,
    MinimalDroplet,
    EightBitArcadeBoss,
    EightBitCoinContinue,
    EightBitSunnyQuest,
    EightBitCampfireSave,
    Custom,
}

impl RingtonePresetId {
    pub fn from_str_id(id: &str) -> Self {
        match id {
            "nordic_marimba" => Self::NordicMarimba,
            "classic_desk" => Self::ClassicDesk,
            "minimal_droplet" => Self::MinimalDroplet,
            "8bit_high_score" => Self::EightBitArcadeBoss,
            "8bit_press_start" => Self::EightBitCoinContinue,
            "8bit_sunny_quest" => Self::EightBitSunnyQuest,
            "8bit_campfire_rest" => Self::EightBitCampfireSave,
            CUSTOM_RINGTONE_ID => Self::Custom,
            _ => Self::YaruSoftPulse,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::YaruSoftPulse => "yaru_soft_pulse",
            Self::NordicMarimba => "nordic_marimba",
            Self::ClassicDesk => "classic_desk",
            Self::MinimalDroplet => "minimal_droplet",
            Self::EightBitArcadeBoss => "8bit_high_score",
            Self::EightBitCoinContinue => "8bit_press_start",
            Self::EightBitSunnyQuest => "8bit_sunny_quest",
            Self::EightBitCampfireSave => "8bit_campfire_rest",
            Self::Custom => CUSTOM_RINGTONE_ID,
        }
    }

    fn embedded_track_index(self) -> Option<usize> {
        match self {
            Self::EightBitArcadeBoss => Some(0),
            Self::EightBitCoinContinue => Some(1),
            Self::EightBitSunnyQuest => Some(2),
            Self::EightBitCampfireSave => Some(3),
            Self::YaruSoftPulse
            | Self::NordicMarimba
            | Self::ClassicDesk
            | Self::MinimalDroplet
            | Self::Custom => None,
        }
    }
}

/// Real-time command delivered to callback-resident [`TonePlayer`] via wait-free SPSC queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneCommand {
    StartIncoming(RingtonePresetId),
    StartPreview(RingtonePresetId),
    StartOutboundRingback,
    StartSpeakerTest,
    StartDtmf(char),
    StopCallAlert,
    StopAll,
}

/// Metadata for a built-in procedural or embedded 8-bit ringtone preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RingtonePreset {
    pub id: &'static str,
    pub label: &'static str,
}

/// Built-in ringtone catalog selectable in `Settings -> General`.
pub const RINGTONE_PRESETS: [RingtonePreset; 8] = [
    RingtonePreset {
        id: "yaru_soft_pulse",
        label: "Yaru Soft Pulse",
    },
    RingtonePreset {
        id: "nordic_marimba",
        label: "Nordic Marimba",
    },
    RingtonePreset {
        id: "classic_desk",
        label: "Classic Studio Bell",
    },
    RingtonePreset {
        id: "minimal_droplet",
        label: "Minimal Droplet",
    },
    RingtonePreset {
        id: "8bit_high_score",
        label: "8bit · Arcade High Score",
    },
    RingtonePreset {
        id: "8bit_press_start",
        label: "8bit · Turbo Coin-Op",
    },
    RingtonePreset {
        id: "8bit_sunny_quest",
        label: "8bit · Sunny Overworld",
    },
    RingtonePreset {
        id: "8bit_campfire_rest",
        label: "8bit · Campfire Lullaby",
    },
];

/// Looks up a [`RingtonePreset`] by ID, defaulting cleanly to `Yaru Soft Pulse`.
pub fn find_ringtone_preset(id: &str) -> RingtonePreset {
    RINGTONE_PRESETS
        .iter()
        .copied()
        .find(|p| p.id == id)
        .unwrap_or(RINGTONE_PRESETS[0])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveToneKind {
    None,
    IncomingRingtone,
    RingtonePreview,
    OutboundRingback,
    SpeakerTestChime,
    DtmfSidetone,
}

/// Stateful allocation-free `48 kHz` procedural tone generator synthesizing directly into output buffers.
#[derive(Debug)]
pub struct TonePlayer {
    kind: ActiveToneKind,
    preset: RingtonePresetId,
    custom_pcm: Option<Arc<[i16]>>,
    sample_cursor: u64,
    phase_a: f32,
    phase_b: f32,
    dtmf_low_hz: f32,
    dtmf_high_hz: f32,
    warmup_silence_samples: u32,
    last_sample_f: f32,
    declick_offset_f: f32,
}

impl Default for TonePlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl TonePlayer {
    pub fn new() -> Self {
        Self::with_stream_warmup(0)
    }

    /// Creates a generator that outputs `warmup_samples` of silence before starting its first note
    /// so freshly opened PipeWire/ALSA streams settle without swallowing tone attacks.
    pub fn with_stream_warmup(warmup_samples: u32) -> Self {
        Self::with_stream_warmup_and_custom(warmup_samples, None)
    }

    /// Creates a generator preloaded with an optional decoded custom ringtone PCM buffer.
    pub fn with_stream_warmup_and_custom(
        warmup_samples: u32,
        custom_pcm: Option<Arc<[i16]>>,
    ) -> Self {
        Self {
            kind: ActiveToneKind::None,
            preset: RingtonePresetId::YaruSoftPulse,
            custom_pcm,
            sample_cursor: 0,
            phase_a: 0.0,
            phase_b: 0.0,
            dtmf_low_hz: 0.0,
            dtmf_high_hz: 0.0,
            warmup_silence_samples: warmup_samples,
            last_sample_f: 0.0,
            declick_offset_f: 0.0,
        }
    }

    /// Replaces the custom ringtone PCM buffer without deallocating inside the caller,
    /// returning the previous `Arc` so non-RT threads can safely drop it.
    pub fn replace_custom_pcm(&mut self, custom_pcm: Option<Arc<[i16]>>) -> Option<Arc<[i16]>> {
        std::mem::replace(&mut self.custom_pcm, custom_pcm)
    }

    pub fn is_active(&self) -> bool {
        self.kind != ActiveToneKind::None || self.declick_offset_f.abs() > 1e-5
    }

    pub fn active_kind(&self) -> ActiveToneKind {
        self.kind
    }

    pub fn apply_command(&mut self, cmd: ToneCommand) {
        match cmd {
            ToneCommand::StartIncoming(preset) => {
                if self.kind == ActiveToneKind::IncomingRingtone && self.preset == preset {
                    return;
                }
                self.begin_tone(ActiveToneKind::IncomingRingtone, Some(preset));
            }
            ToneCommand::StartPreview(preset) => {
                self.begin_tone(ActiveToneKind::RingtonePreview, Some(preset));
            }
            ToneCommand::StartOutboundRingback => {
                if self.kind == ActiveToneKind::OutboundRingback {
                    return;
                }
                self.begin_tone(ActiveToneKind::OutboundRingback, None);
            }
            ToneCommand::StartSpeakerTest => {
                self.begin_tone(ActiveToneKind::SpeakerTestChime, None);
            }
            ToneCommand::StartDtmf(digit) => {
                self.start_dtmf_tone(digit);
            }
            ToneCommand::StopCallAlert => {
                if matches!(
                    self.kind,
                    ActiveToneKind::IncomingRingtone | ActiveToneKind::OutboundRingback
                ) {
                    self.stop();
                }
            }
            ToneCommand::StopAll => {
                self.stop();
            }
        }
    }

    pub fn start_incoming_ringtone(&mut self, preset_id: &str) {
        self.apply_command(ToneCommand::StartIncoming(RingtonePresetId::from_str_id(
            preset_id,
        )));
    }

    pub fn start_ringtone_preview(&mut self, preset_id: &str) {
        self.apply_command(ToneCommand::StartPreview(RingtonePresetId::from_str_id(
            preset_id,
        )));
    }

    pub fn start_outbound_ringback(&mut self) {
        self.apply_command(ToneCommand::StartOutboundRingback);
    }

    pub fn start_speaker_test(&mut self) {
        self.apply_command(ToneCommand::StartSpeakerTest);
    }

    /// Triggers a `110 ms` ITU-T Q.23 dual-tone local sidetone for keypad feedback.
    pub fn start_dtmf_tone(&mut self, digit: char) {
        if let Some((low_hz, high_hz)) = dtmf_frequencies_hz(digit) {
            self.dtmf_low_hz = low_hz;
            self.dtmf_high_hz = high_hz;
            self.begin_tone(ActiveToneKind::DtmfSidetone, None);
        }
    }

    pub fn stop(&mut self) {
        if self.kind != ActiveToneKind::None {
            if self.last_sample_f.abs() > 1e-5 {
                self.declick_offset_f =
                    (self.declick_offset_f + self.last_sample_f).clamp(-0.5, 0.5);
                self.last_sample_f = 0.0;
            }
            self.kind = ActiveToneKind::None;
            self.sample_cursor = 0;
            self.phase_a = 0.0;
            self.phase_b = 0.0;
        }
    }

    fn begin_tone(&mut self, kind: ActiveToneKind, preset: Option<RingtonePresetId>) {
        if let Some(p) = preset {
            if p.embedded_track_index().is_some() {
                // Ensure `'static` PCM cache is initialized if `TonePlayer` was constructed directly in tests.
                warm_embedded_ringtones();
            }
            self.preset = p;
        }
        if self.last_sample_f.abs() > 1e-5 {
            self.declick_offset_f = (self.declick_offset_f + self.last_sample_f).clamp(-0.5, 0.5);
            self.last_sample_f = 0.0;
        }
        self.kind = kind;
        self.sample_cursor = 0;
        self.phase_a = 0.0;
        self.phase_b = 0.0;
    }

    /// Generates arbitrary-length `48 kHz` mono samples scaled by `gain_linear` with $C^0$ de-click stitching.
    /// Returns `true` if either a tone or a de-click release tail emitted audio during this call.
    pub fn fill_samples_48k(&mut self, out: &mut [i16], gain_linear: f32) -> bool {
        if out.is_empty() {
            return self.is_active();
        }
        if !self.is_active() {
            out.fill(0);
            return false;
        }

        let gain = if gain_linear.is_finite() {
            gain_linear.clamp(0.0, 2.0)
        } else {
            1.0
        };
        let sr = CANONICAL_SAMPLE_RATE_HZ as f32;
        let mut emitted_any = false;

        for s in out.iter_mut() {
            let active_f = if self.kind != ActiveToneKind::None && self.warmup_silence_samples > 0 {
                self.warmup_silence_samples -= 1;
                0.0
            } else {
                let raw = match self.kind {
                    ActiveToneKind::None => 0.0,
                    ActiveToneKind::OutboundRingback => {
                        // ETSI 425 Hz ringback: 1.0s ON / 4.0s OFF repeating
                        let cycle_len = (CANONICAL_SAMPLE_RATE_HZ as u64) * 5;
                        let on_len = CANONICAL_SAMPLE_RATE_HZ as u64;
                        let pos = self.sample_cursor % cycle_len;
                        let v = if pos < on_len {
                            let env = raised_cosine_edge(pos, on_len, 720, 720);
                            self.phase_a = (self.phase_a + TAU * 425.0 / sr) % TAU;
                            self.phase_a.sin() * 0.105 * env
                        } else {
                            self.phase_a = 0.0;
                            0.0
                        };
                        self.sample_cursor += 1;
                        v
                    }
                    ActiveToneKind::SpeakerTestChime => {
                        // Clean 0.9s three-note chime: C5 (523.25 Hz) -> E5 (659.25 Hz) -> G5 (783.99 Hz)
                        let total_samples = (CANONICAL_SAMPLE_RATE_HZ as u64 * 9) / 10;
                        if self.sample_cursor >= total_samples {
                            self.stop();
                            0.0
                        } else {
                            let pos = self.sample_cursor;
                            let (freq, local_pos, seg_len) = if pos < 12_000 {
                                (523.25, pos, 12_000)
                            } else if pos < 24_000 {
                                (659.25, pos - 12_000, 12_000)
                            } else {
                                (783.99, pos - 24_000, total_samples - 24_000)
                            };
                            if local_pos == 0 {
                                self.phase_a = 0.0;
                                self.phase_b = 0.0;
                            }
                            let env = smooth_note_env(local_pos, seg_len);
                            self.phase_a = (self.phase_a + TAU * freq / sr) % TAU;
                            self.phase_b = (self.phase_b + TAU * (freq * 2.0) / sr) % TAU;
                            self.sample_cursor += 1;
                            if self.sample_cursor >= total_samples {
                                self.stop();
                            }
                            (self.phase_a.sin() * 0.80 + self.phase_b.sin() * 0.20) * 0.135 * env
                        }
                    }
                    ActiveToneKind::DtmfSidetone => {
                        // ITU-T Q.23 dual-tone local sidetone (110 ms = 5_280 samples @ 48 kHz).
                        let total_samples = 5_280u64;
                        if self.sample_cursor >= total_samples {
                            self.stop();
                            0.0
                        } else {
                            let pos = self.sample_cursor;
                            let env = raised_cosine_edge(pos, total_samples, 384, 480);
                            self.phase_a = (self.phase_a + TAU * self.dtmf_low_hz / sr) % TAU;
                            self.phase_b = (self.phase_b + TAU * self.dtmf_high_hz / sr) % TAU;
                            self.sample_cursor += 1;
                            if self.sample_cursor >= total_samples {
                                self.stop();
                            }
                            (self.phase_a.sin() + self.phase_b.sin()) * 0.045 * env
                        }
                    }
                    ActiveToneKind::IncomingRingtone | ActiveToneKind::RingtonePreview => {
                        let one_shot = self.kind == ActiveToneKind::RingtonePreview;
                        let preview_cap = RINGTONE_PREVIEW_MAX_SAMPLES_48K;
                        let pcm_track: Option<&[i16]> = if self.preset == RingtonePresetId::Custom {
                            self.custom_pcm.as_deref().filter(|s| !s.is_empty())
                        } else if let Some(track_idx) = self.preset.embedded_track_index() {
                            Some(
                                EMBEDDED_8BIT_PCM_48K
                                    .get()
                                    .map(|all| all[track_idx].as_ref())
                                    .unwrap_or(&[]),
                            )
                        } else {
                            None
                        };

                        if let Some(track) = pcm_track {
                            if track.is_empty() {
                                self.stop();
                                0.0
                            } else {
                                let track_len = track.len() as u64;
                                if one_shot && self.sample_cursor >= preview_cap {
                                    self.stop();
                                    0.0
                                } else {
                                    let pos = (self.sample_cursor % track_len) as usize;
                                    let mut v = (track[pos] as f32) / 32_768.0;
                                    if one_shot {
                                        let fade = raised_cosine_edge(
                                            self.sample_cursor,
                                            preview_cap,
                                            0,
                                            EMBEDDED_PREVIEW_FADEOUT_SAMPLES_48K,
                                        );
                                        v *= fade;
                                    }
                                    self.sample_cursor += 1;
                                    if one_shot && self.sample_cursor >= preview_cap {
                                        self.stop();
                                    }
                                    v
                                }
                            }
                        } else {
                            let effective_preset = if self.preset == RingtonePresetId::Custom {
                                RingtonePresetId::YaruSoftPulse
                            } else {
                                self.preset
                            };
                            let cycle_samples = (CANONICAL_SAMPLE_RATE_HZ as u64) * 3; // 3.0 s motif
                            if one_shot && self.sample_cursor >= preview_cap {
                                self.stop();
                                0.0
                            } else {
                                let pos = self.sample_cursor % cycle_samples;
                                let mut v = synthesize_preset_sample(
                                    effective_preset,
                                    pos,
                                    sr,
                                    &mut self.phase_a,
                                    &mut self.phase_b,
                                );
                                if one_shot {
                                    let fade = raised_cosine_edge(
                                        self.sample_cursor,
                                        preview_cap,
                                        0,
                                        EMBEDDED_PREVIEW_FADEOUT_SAMPLES_48K,
                                    );
                                    v *= fade;
                                }
                                self.sample_cursor += 1;
                                if one_shot && self.sample_cursor >= preview_cap {
                                    self.stop();
                                }
                                v
                            }
                        }
                    }
                };
                (raw * gain).clamp(-0.95, 0.95)
            };

            if self.declick_offset_f.abs() > 1e-5 {
                self.declick_offset_f *= 0.985;
            } else {
                self.declick_offset_f = 0.0;
            }

            let combined = soft_clip_unit(active_f + self.declick_offset_f);
            self.last_sample_f = combined;
            if combined.abs() > 1e-5 || self.kind != ActiveToneKind::None {
                emitted_any = true;
            }
            *s = (combined * 32767.0).round().clamp(-32767.0, 32767.0) as i16;
        }

        emitted_any
    }

    /// Generates the next `10 ms` (`480`-sample) `48 kHz` alert block; returns `true` if audio samples were emitted.
    pub fn next_block_10ms(&mut self, out: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS]) -> bool {
        self.fill_samples_48k(out, 1.0)
    }
}

fn soft_clip_unit(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.85 {
        x
    } else {
        let excess = a - 0.85;
        let shaped = 0.85 + excess / (1.0 + excess * 4.0);
        shaped.min(0.98) * x.signum()
    }
}

fn synthesize_preset_sample(
    preset: RingtonePresetId,
    pos: u64,
    sr: f32,
    phase_a: &mut f32,
    phase_b: &mut f32,
) -> f32 {
    match preset {
        RingtonePresetId::NordicMarimba => {
            // Warm marimba arpeggio (0.0..1.4s active, 1.4..3.0s rest)
            let notes = [440.0_f32, 554.37, 659.25, 880.0];
            let step_len = 14_400u64; // 300 ms
            let idx = (pos / step_len) as usize;
            if idx < notes.len() {
                let local = pos % step_len;
                if local == 0 {
                    *phase_a = 0.0;
                    *phase_b = 0.0;
                }
                let freq = notes[idx];
                let env = exp_pluck_env(local, step_len, 420.0);
                *phase_a = (*phase_a + TAU * freq / sr) % TAU;
                *phase_b = (*phase_b + TAU * (freq * 2.0) / sr) % TAU;
                (phase_a.sin() * 0.82 + phase_b.sin() * 0.18) * 0.150 * env
            } else {
                0.0
            }
        }
        RingtonePresetId::ClassicDesk => {
            // Dual-tone 440 + 480 Hz classic studio bell cadence (0.0..0.4s, 0.6..1.0s)
            let active_a = pos < 19_200;
            let active_b = (28_800..48_000).contains(&pos);
            if active_a || active_b {
                let (local, len) = if active_a {
                    (pos, 19_200)
                } else {
                    (pos - 28_800, 19_200)
                };
                if local == 0 {
                    *phase_a = 0.0;
                    *phase_b = 0.0;
                }
                let env = raised_cosine_edge(local, len, 640, 640);
                let mod_lfo = 0.72 + 0.28 * ((pos as f32) * TAU * 18.0 / sr).sin();
                *phase_a = (*phase_a + TAU * 440.0 / sr) % TAU;
                *phase_b = (*phase_b + TAU * 480.0 / sr) % TAU;
                (phase_a.sin() + phase_b.sin()) * 0.072 * env * mod_lfo
            } else {
                0.0
            }
        }
        RingtonePresetId::MinimalDroplet => {
            // Two soft pure water-drop chimes at 0.0s and 0.45s
            let active_a = pos < 18_000;
            let active_b = (21_600..42_000).contains(&pos);
            if active_a || active_b {
                let (freq, local, len) = if active_a {
                    (783.99, pos, 18_000)
                } else {
                    (1046.50, pos - 21_600, 20_400)
                };
                if local == 0 {
                    *phase_a = 0.0;
                }
                let env = exp_pluck_env(local, len, 300.0);
                *phase_a = (*phase_a + TAU * freq / sr) % TAU;
                phase_a.sin() * 0.150 * env
            } else {
                0.0
            }
        }
        RingtonePresetId::YaruSoftPulse
        | RingtonePresetId::EightBitArcadeBoss
        | RingtonePresetId::EightBitCoinContinue
        | RingtonePresetId::EightBitSunnyQuest
        | RingtonePresetId::EightBitCampfireSave
        | RingtonePresetId::Custom => {
            // Two soft warm harmonic pulses (E4+B4 -> G#4+E5)
            let active_a = pos < 26_000;
            let active_b = (31_000..66_000).contains(&pos);
            if active_a || active_b {
                let (f1, f2, local, len) = if active_a {
                    (329.63, 493.88, pos, 26_000)
                } else {
                    (415.30, 659.25, pos - 31_000, 35_000)
                };
                if local == 0 {
                    *phase_a = 0.0;
                    *phase_b = 0.0;
                }
                let env = smooth_note_env(local, len);
                *phase_a = (*phase_a + TAU * f1 / sr) % TAU;
                *phase_b = (*phase_b + TAU * f2 / sr) % TAU;
                (phase_a.sin() * 0.68 + phase_b.sin() * 0.32) * 0.145 * env
            } else {
                0.0
            }
        }
    }
}

/// Standard ITU-T Q.23 DTMF dual-tone frequencies `(row_low_hz, col_high_hz)`.
pub fn dtmf_frequencies_hz(digit: char) -> Option<(f32, f32)> {
    match digit {
        '1' => Some((697.0, 1209.0)),
        '2' => Some((697.0, 1336.0)),
        '3' => Some((697.0, 1477.0)),
        '4' => Some((770.0, 1209.0)),
        '5' => Some((770.0, 1336.0)),
        '6' => Some((770.0, 1477.0)),
        '7' => Some((852.0, 1209.0)),
        '8' => Some((852.0, 1336.0)),
        '9' => Some((852.0, 1477.0)),
        '*' => Some((941.0, 1209.0)),
        '0' => Some((941.0, 1336.0)),
        '#' => Some((941.0, 1477.0)),
        'A' | 'a' => Some((697.0, 1633.0)),
        'B' | 'b' => Some((770.0, 1633.0)),
        'C' | 'c' => Some((852.0, 1633.0)),
        'D' | 'd' => Some((941.0, 1633.0)),
        _ => None,
    }
}

fn raised_cosine_edge(pos: u64, len: u64, attack: u64, release: u64) -> f32 {
    if len == 0 {
        return 0.0;
    }
    let att = attack.min(len / 2);
    let rel = release.min(len / 2);
    if att > 0 && pos < att {
        let ratio = (pos as f32) / (att as f32);
        0.5 * (1.0 - (PI * ratio).cos())
    } else if rel > 0 && pos + rel > len {
        let rem = len.saturating_sub(1 + pos);
        let ratio = (rem as f32) / (rel as f32);
        0.5 * (1.0 - (PI * ratio).cos())
    } else {
        1.0
    }
}

fn smooth_note_env(pos: u64, len: u64) -> f32 {
    let attack = 720u64.min(len / 3).max(1);
    if pos < attack {
        let ratio = (pos as f32) / (attack as f32);
        0.5 * (1.0 - (PI * ratio).cos())
    } else {
        let decay = ((len.saturating_sub(1 + pos)) as f32) / ((len - attack).max(1) as f32);
        decay.powf(1.35)
    }
}

fn exp_pluck_env(pos: u64, len: u64, tau_ms: f32) -> f32 {
    let attack = 480u64.min(len / 4).max(1);
    let att = if pos < attack {
        let ratio = (pos as f32) / (attack as f32);
        0.5 * (1.0 - (PI * ratio).cos())
    } else {
        1.0
    };
    let tail_samples = 640u64.min(len / 3);
    let tail_fade = if tail_samples > 0 && pos + tail_samples > len {
        let rem = len.saturating_sub(1 + pos);
        let ratio = (rem as f32) / (tail_samples as f32);
        0.5 * (1.0 - (PI * ratio).cos())
    } else {
        1.0
    };
    let t_ms = (pos as f32) / 48.0;
    att * tail_fade * (-t_ms / tau_ms).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ringtones_and_test_chimes_emit_bounded_audio() {
        let mut buf = [0i16; 480];
        for preset in RINGTONE_PRESETS {
            let mut player = TonePlayer::new();
            player.start_ringtone_preview(preset.id);
            let mut max_abs = 0i32;
            for _ in 0..2_050 {
                if player.next_block_10ms(&mut buf) {
                    for &s in &buf {
                        max_abs = max_abs.max((s as i32).abs());
                    }
                }
            }
            assert!(
                max_abs > 1_000 && max_abs < 32_767,
                "preset {} max_abs={max_abs}",
                preset.id
            );
            assert!(
                !player.is_active(),
                "preset {} remained active after preview window",
                preset.id
            );
        }

        let mut player = TonePlayer::new();
        player.start_speaker_test();
        let mut active_blocks = 0usize;
        for _ in 0..120 {
            if player.next_block_10ms(&mut buf) {
                active_blocks += 1;
            }
        }
        assert!(active_blocks >= 80);
        assert!(!player.is_active());
    }

    #[test]
    fn dtmf_sidetone_synthesizes_110ms_dual_tone_and_stops() {
        let mut buf = [0i16; 480];
        for digit in ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '*', '#'] {
            let mut player = TonePlayer::new();
            player.start_dtmf_tone(digit);
            assert!(player.is_active());

            let mut active_blocks = 0usize;
            let mut max_abs = 0i32;
            for _ in 0..20 {
                if player.next_block_10ms(&mut buf) {
                    active_blocks += 1;
                    for &s in &buf {
                        max_abs = max_abs.max((s as i32).abs());
                    }
                }
            }
            assert_eq!(
                active_blocks, 11,
                "digit {digit} should emit 11 x 10ms blocks"
            );
            assert!(max_abs > 1_000 && max_abs < 32_767);
            assert!(!player.is_active());
        }
    }

    #[test]
    fn all_tones_are_click_free_and_within_headset_loudness_budget() {
        fn scan_continuity(samples: &[i16], max_peak_allowed: i32, max_step_allowed: i32) -> i32 {
            let mut peak = 0i32;
            let mut prev = 0i32;
            for (idx, &s) in samples.iter().enumerate() {
                let v = s as i32;
                peak = peak.max(v.abs());
                let step = (v - prev).abs();
                assert!(
                    step <= max_step_allowed,
                    "sample step discontinuity {step} > {max_step_allowed} at idx {idx} (prev={prev}, cur={v})"
                );
                prev = v;
            }
            assert!(
                peak > 1_000 && peak < max_peak_allowed,
                "peak {peak} outside (1000..{max_peak_allowed})"
            );
            peak
        }

        let mut buf = vec![0i16; 980_000]; // 20.41 s @ 48 kHz
        for preset in RINGTONE_PRESETS {
            buf.fill(0);
            let mut player = TonePlayer::new();
            player.start_ringtone_preview(preset.id);
            assert!(player.fill_samples_48k(&mut buf, 1.0));
            let step_limit = if preset.id.starts_with("8bit_") {
                3_600
            } else {
                900
            };
            scan_continuity(&buf, 7_000, step_limit);
            assert!(!player.is_active());
        }

        let mut chime_buf = [0i16; 48_000];
        let mut player = TonePlayer::new();
        player.start_speaker_test();
        assert!(player.fill_samples_48k(&mut chime_buf, 1.0));
        scan_continuity(&chime_buf, 6_500, 900);

        let mut rb_buf = [0i16; 52_800];
        player.start_outbound_ringback();
        assert!(player.fill_samples_48k(&mut rb_buf, 1.0));
        scan_continuity(&rb_buf, 6_500, 900);

        let mut dtmf_buf = [0i16; 6_000];
        for digit in ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '*', '#'] {
            let mut dp = TonePlayer::new();
            dp.start_dtmf_tone(digit);
            assert!(dp.fill_samples_48k(&mut dtmf_buf, 1.0));
            scan_continuity(&dtmf_buf, 4_000, 900);
        }

        // Mid-wave rapid retriggering: DTMF '1' -> '2' -> '3' every 45 ms, and ringtone preview retrigger.
        let mut retrigger_dtmf = [0i16; 2_160 * 3 + 6_000];
        let mut rp = TonePlayer::new();
        rp.apply_command(ToneCommand::StartDtmf('1'));
        rp.fill_samples_48k(&mut retrigger_dtmf[..2_160], 1.0);
        rp.apply_command(ToneCommand::StartDtmf('2'));
        rp.fill_samples_48k(&mut retrigger_dtmf[2_160..4_320], 1.0);
        rp.apply_command(ToneCommand::StartDtmf('3'));
        rp.fill_samples_48k(&mut retrigger_dtmf[4_320..6_480], 1.0);
        rp.fill_samples_48k(&mut retrigger_dtmf[6_480..], 1.0);
        scan_continuity(&retrigger_dtmf, 4_000, 900);

        let mut retrigger_preview = [0i16; 12_000 + 148_800];
        rp.apply_command(ToneCommand::StartPreview(RingtonePresetId::MinimalDroplet));
        rp.fill_samples_48k(&mut retrigger_preview[..12_000], 1.0);
        rp.apply_command(ToneCommand::StartPreview(RingtonePresetId::MinimalDroplet));
        rp.fill_samples_48k(&mut retrigger_preview[12_000..], 1.0);
        scan_continuity(&retrigger_preview, 6_500, 900);
    }

    #[test]
    fn embedded_8bit_opus_ringtones_decode_full_length_and_report_character() {
        let tracks = embedded_8bit_tracks();
        let names = [
            "High_Score_Call.opus",
            "Press_Start_Again.opus",
            "Sunny_Side_Quest.opus",
            "Rest_Before_the_Quest.opus",
        ];
        for (idx, pcm) in tracks.iter().enumerate() {
            let dur_s = (pcm.len() as f64) / (CANONICAL_SAMPLE_RATE_HZ as f64);
            assert!(
                dur_s > 40.0 && dur_s < 75.0,
                "unexpected decoded duration for {}: {dur_s:.2}s",
                names[idx]
            );
            let mut zc = 0usize;
            for w in pcm.windows(2) {
                if (w[0] >= 0) != (w[1] >= 0) {
                    zc += 1;
                }
            }
            let zcr_hz = (zc as f64 / dur_s) * 0.5;
            let hop = 2_400; // 50 ms @ 48 kHz
            let envs: Vec<f32> = pcm
                .chunks(hop)
                .map(|c| {
                    let sq: f64 = c.iter().map(|&s| (s as f64) * (s as f64)).sum();
                    ((sq / c.len() as f64).sqrt() / 32768.0) as f32
                })
                .collect();
            let onsets = envs
                .windows(2)
                .filter(|w| w[1] > w[0] * 1.28 && w[1] > 0.015)
                .count();
            println!(
                "8BIT_ANALYSIS {}: dur={dur_s:.1}s centroid_proxy={zcr_hz:.0}Hz onsets_per_min={:.0}",
                names[idx],
                (onsets as f64 / dur_s) * 60.0
            );
        }
    }

    #[test]
    fn custom_ringtone_decodes_wav_and_opus_safely_and_rejects_invalid_bytes() {
        // Synthesize a 16 kHz stereo 16-bit PCM WAV file in memory (~150 ms tone).
        let sample_rate = 16_000_u32;
        let channels = 2_u16;
        let frames = 2_400_u32;
        let data_bytes = frames * (channels as u32) * 2;
        let mut wav = Vec::with_capacity((44 + data_bytes) as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * (channels as u32) * 2).to_le_bytes());
        wav.extend_from_slice(&(channels * 2).to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let s = (((i as f32) * TAU * 660.0 / (sample_rate as f32)).sin() * 14_000.0) as i16;
            wav.extend_from_slice(&s.to_le_bytes());
            wav.extend_from_slice(&s.to_le_bytes());
        }

        let decoded_wav = decode_custom_ringtone_bytes(&wav, Some("wav")).expect("decode wav");
        assert!(decoded_wav.len() >= 6_000); // Resampled 16 kHz -> 48 kHz (~7200 samples)
        assert!(decoded_wav.iter().all(|&s| s.abs() < 7_000));

        let mut player =
            TonePlayer::with_stream_warmup_and_custom(0, Some(Arc::clone(&decoded_wav)));
        player.start_ringtone_preview(CUSTOM_RINGTONE_ID);
        let mut out = [0i16; 960];
        assert!(player.fill_samples_48k(&mut out, 1.0));
        assert!(out.iter().any(|&s| s.abs() > 200));

        // Ogg Opus user import also decodes cleanly.
        let decoded_opus = decode_custom_ringtone_bytes(RAW_OPUS_HIGH_SCORE_CALL, Some("opus"))
            .expect("decode opus");
        assert!(decoded_opus.len() > 48_000 * 30);

        assert!(decode_custom_ringtone_bytes(b"", Some("mp3")).is_err());
        assert!(decode_custom_ringtone_bytes(b"not valid audio", Some("mp3")).is_err());
    }
}
