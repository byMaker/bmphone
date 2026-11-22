//! MODULE_CONTRACT: On-demand `48 000 Hz` `cpal` audio I/O runtime (`AudioRuntime`), filtered Linux PipeWire/ALSA device discovery (`AudioDeviceList`), isolated ringtone/test mixing, pure-Rust `AEC3` wiring, clock-drift compensation, and 3-second microphone self-test loop.
//! INVARIANTS: `#![forbid(unsafe_code)]`; hardware `cpal` streams open strictly on demand (`voice_active`, `monitor_active`, `mic_test`, or `alert_tone`); `cpal` RT callbacks touch ONLY stack slices, wait-free `rtrb` endpoints, and atomics (zero mutexes, zero heap allocations, zero logging, zero panics).
//! SAFETY_AND_RT: Ringtones and ringback tones travel through a dedicated alert queue isolated from `Aec3Pipeline` and outbound RTP capture; device unplugs trigger atomic recovery backoff on the `10 ms` DSP thread.

use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bmsip_media::condition_mic_frame;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Device, Host, SampleFormat, Stream, StreamConfig, SupportedBufferSize,
    SupportedStreamConfig, SupportedStreamConfigRange,
};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::aec3::{Aec3Metrics, Aec3Pipeline};
use crate::resample::{DriftCompensator, LinearResampler};
use crate::router::{RealtimeAudioEndpoints, SingleFocusAudioHub, SPSC_RING_CAPACITY_SAMPLES};
use crate::tones::{RingtonePresetId, ToneCommand, TonePlayer, RINGTONE_PRESETS};
use crate::{AEC3_SUBBLOCK_SAMPLES_10MS, CANONICAL_SAMPLE_RATE_HZ};

const DSP_TICK: Duration = Duration::from_millis(10);
const HW_IN_RING_CAPACITY: usize = 16_384;
const VOICE_OUT_RING_CAPACITY: usize = 9_600; // 200 ms @ 48 kHz lock-free SPSC capacity
const CAPTURE_STAGE_MAX_SAMPLES: usize = 3_840; // 80 ms cap before trimming latency
const CAPTURE_STAGE_TRIM_TO: usize = 960; // 20 ms
const PREFERRED_HW_BUFFER_MS: u32 = 40; // 1 920 frames @ 48 kHz (4 x 480-frame 10 ms periods)
const VOICE_POST_CALLBACK_CUSHION_SAMPLES: usize = 1_920; // 40 ms (2 x 20 ms RTP frames) Lindley cushion
const VOICE_ONSET_FADE_SAMPLES: usize = 64; // 1.33 ms smooth ramp on first non-zero RTP sample
const OUTPUT_STREAM_WARMUP_SAMPLES: u32 = 960; // 20 ms cold-open settle before advancing tones
const TONE_CMD_RING_CAPACITY: usize = 32;
const TONE_HOLD_GUARD_TICKS: u16 = 25; // 250 ms until RT callback sets `tone_playing`
const IDLE_CLOSE_HYSTERESIS_TICKS: u16 = 60; // 600 ms
const REOPEN_BACKOFF_TICKS: u16 = 50; // 500 ms on broken/unplugged device
const MIC_TEST_DURATION_SAMPLES: usize = CANONICAL_SAMPLE_RATE_HZ as usize * 3; // 3.0s @ 48 kHz

/// Available Linux audio capture and playback device names (virtual ALSA noise plugins filtered).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioDeviceList {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

/// Interactive 3-second microphone record/playback test state shown in `Settings -> Audio`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MicTestPhase {
    #[default]
    Idle,
    Recording {
        remaining_ms: u16,
    },
    PlayingBack {
        remaining_ms: u16,
    },
}

/// Call alert tone requested by `PhoneController` (synthesized independently of `AEC3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlertToneMode {
    #[default]
    None,
    IncomingRingtone,
    OutboundRingback,
}

/// Runtime settings synchronized from `AudioPreferences` in `bmphone-storage`.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioEngineSettings {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub ringtone_id: String,
    pub aec3_enabled: bool,
    pub mic_gain_db: f32,
    pub speaker_gain_db: f32,
}

impl Default for AudioEngineSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            ringtone_id: RINGTONE_PRESETS[0].id.to_string(),
            aec3_enabled: false,
            mic_gain_db: 6.0,
            speaker_gain_db: 0.0,
        }
    }
}

/// Call-audio state pushed every tick from `PhoneController`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioCallState {
    pub voice_active: bool,
    pub alert_tone: AlertToneMode,
}

enum RuntimeCommand {
    ApplySettings(AudioEngineSettings),
    SetCallState(AudioCallState),
    SetMonitorActive(bool),
    RefreshDevices,
    StartMicEchoTest,
    PlaySpeakerTest,
    PreviewRingtone(String),
    PlayDtmfTone(char),
    Shutdown,
}

#[derive(Default)]
struct SharedAudioState {
    mic_vu_q10000: AtomicU16,
    mic_test_phase_tag: AtomicU8,
    mic_test_remaining_ms: AtomicU16,
    aec_delay_ms: AtomicU16,
    aec_erle_db_x10: AtomicU16,
    aec_drift_adjustments: AtomicU32,
    devices: Mutex<AudioDeviceList>,
}

impl SharedAudioState {
    fn set_mic_vu(&self, level: f32) {
        let clamped = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.mic_vu_q10000
            .store((clamped * 10_000.0).round() as u16, Ordering::Relaxed);
    }

    fn mic_vu(&self) -> f32 {
        (self.mic_vu_q10000.load(Ordering::Relaxed).min(10_000) as f32) / 10_000.0
    }

    fn set_mic_test_phase(&self, phase: MicTestPhase) {
        match phase {
            MicTestPhase::Idle => {
                self.mic_test_phase_tag.store(0, Ordering::Relaxed);
                self.mic_test_remaining_ms.store(0, Ordering::Relaxed);
            }
            MicTestPhase::Recording { remaining_ms } => {
                self.mic_test_phase_tag.store(1, Ordering::Relaxed);
                self.mic_test_remaining_ms
                    .store(remaining_ms, Ordering::Relaxed);
            }
            MicTestPhase::PlayingBack { remaining_ms } => {
                self.mic_test_phase_tag.store(2, Ordering::Relaxed);
                self.mic_test_remaining_ms
                    .store(remaining_ms, Ordering::Relaxed);
            }
        }
    }

    fn mic_test_phase(&self) -> MicTestPhase {
        let rem = self.mic_test_remaining_ms.load(Ordering::Relaxed);
        match self.mic_test_phase_tag.load(Ordering::Relaxed) {
            1 => MicTestPhase::Recording { remaining_ms: rem },
            2 => MicTestPhase::PlayingBack { remaining_ms: rem },
            _ => MicTestPhase::Idle,
        }
    }

    fn set_aec_metrics(&self, metrics: Aec3Metrics) {
        self.aec_delay_ms.store(metrics.delay_ms, Ordering::Relaxed);
        self.aec_erle_db_x10
            .store(metrics.erle_db_x10, Ordering::Relaxed);
        self.aec_drift_adjustments
            .store(metrics.drift_adjustments, Ordering::Relaxed);
    }

    fn aec_metrics(&self) -> Aec3Metrics {
        Aec3Metrics {
            delay_ms: self.aec_delay_ms.load(Ordering::Relaxed),
            erle_db_x10: self.aec_erle_db_x10.load(Ordering::Relaxed),
            drift_adjustments: self.aec_drift_adjustments.load(Ordering::Relaxed),
        }
    }
}

/// Real-time `cpal` + `AEC3` desktop audio engine attached to [`SingleFocusAudioHub`].
pub struct AudioRuntime {
    cmd_tx: Sender<RuntimeCommand>,
    shared: Arc<SharedAudioState>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for AudioRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioRuntime")
            .field("mic_vu_level", &self.mic_vu_level())
            .field("mic_test_phase", &self.mic_test_phase())
            .field("aec_metrics", &self.aec_metrics())
            .finish()
    }
}

impl AudioRuntime {
    /// Spawns the `10 ms` DSP & on-demand `cpal` worker consuming endpoints from `hub`.
    pub fn spawn(
        hub: Arc<SingleFocusAudioHub>,
        initial_settings: AudioEngineSettings,
    ) -> Arc<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let shared = Arc::new(SharedAudioState::default());
        let shared_worker = Arc::clone(&shared);
        let endpoints = hub.take_realtime_endpoints();
        let hub_worker = Arc::clone(&hub);

        let handle = thread::Builder::new()
            .name("bmphone-audio-dsp".to_string())
            .spawn(move || {
                run_dsp_worker(
                    hub_worker,
                    endpoints,
                    initial_settings,
                    cmd_rx,
                    shared_worker,
                );
            })
            .ok();

        Arc::new(Self {
            cmd_tx,
            shared,
            worker: Mutex::new(handle),
        })
    }

    pub fn apply_settings(&self, settings: AudioEngineSettings) {
        let _ = self.cmd_tx.send(RuntimeCommand::ApplySettings(settings));
    }

    pub fn set_call_state(&self, state: AudioCallState) {
        let _ = self.cmd_tx.send(RuntimeCommand::SetCallState(state));
    }

    pub fn set_monitor_active(&self, active: bool) {
        let _ = self.cmd_tx.send(RuntimeCommand::SetMonitorActive(active));
    }

    pub fn refresh_devices(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::RefreshDevices);
    }

    pub fn start_mic_echo_test(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::StartMicEchoTest);
    }

    pub fn play_speaker_test(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::PlaySpeakerTest);
    }

    pub fn preview_ringtone(&self, ringtone_id: impl Into<String>) {
        let _ = self
            .cmd_tx
            .send(RuntimeCommand::PreviewRingtone(ringtone_id.into()));
    }

    pub fn play_dtmf_tone(&self, digit: char) {
        let _ = self.cmd_tx.send(RuntimeCommand::PlayDtmfTone(digit));
    }

    pub fn devices(&self) -> AudioDeviceList {
        self.shared
            .devices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn mic_vu_level(&self) -> f32 {
        self.shared.mic_vu()
    }

    pub fn mic_test_phase(&self) -> MicTestPhase {
        self.shared.mic_test_phase()
    }

    pub fn aec_metrics(&self) -> Aec3Metrics {
        self.shared.aec_metrics()
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::Shutdown);
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AudioRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Filters noisy ALSA virtual plugins (`null`, `lavrate`, `dmix`, `surround51`, etc.) while keeping real hardware & PipeWire/Pulse endpoints.
pub fn is_usable_linux_device_name(raw_name: &str) -> bool {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let first_line = trimmed.lines().next().unwrap_or(trimmed).trim();
    let plugin_token = first_line
        .split([':', ',', ' '])
        .next()
        .unwrap_or(first_line)
        .to_ascii_lowercase();

    !matches!(
        plugin_token.as_str(),
        "null"
            | "lavrate"
            | "samplerate"
            | "speexrate"
            | "speex"
            | "upmix"
            | "vdownmix"
            | "oss"
            | "jack"
            | "dmix"
            | "dsnoop"
            | "surround21"
            | "surround40"
            | "surround41"
            | "surround50"
            | "surround51"
            | "surround71"
    )
}

fn enumerate_devices(host: &Host) -> AudioDeviceList {
    let mut inputs = collect_filtered_names(host.input_devices().ok());
    let mut outputs = collect_filtered_names(host.output_devices().ok());
    sort_device_names(&mut inputs);
    sort_device_names(&mut outputs);
    AudioDeviceList { inputs, outputs }
}

fn collect_filtered_names<I>(iter_opt: Option<I>) -> Vec<String>
where
    I: Iterator<Item = Device>,
{
    let mut names = Vec::new();
    let Some(iter) = iter_opt else {
        return names;
    };
    for dev in iter {
        if let Ok(name) = dev.name() {
            if is_usable_linux_device_name(&name) && !names.iter().any(|n| n == &name) {
                names.push(name);
            }
        }
    }
    names
}

fn sort_device_names(names: &mut [String]) {
    names.sort_by_key(|name| {
        let lower = name.to_ascii_lowercase();
        let rank = if lower == "pipewire" || lower.starts_with("pipewire") {
            0
        } else if lower == "pulse" || lower.starts_with("pulse") {
            1
        } else if lower == "default" {
            2
        } else {
            3
        };
        (rank, lower)
    });
}

struct ActiveInputStream {
    _stream: Stream,
    sample_rate_hz: u32,
    broken: Arc<AtomicBool>,
    hw_in_rx: Consumer<i16>,
}

struct ActiveOutputStream {
    _stream: Stream,
    broken: Arc<AtomicBool>,
    voice_tx: Producer<i16>,
    voice_active: Arc<AtomicBool>,
    voice_epoch: Arc<AtomicU32>,
    observed_period_48k: Arc<AtomicU32>,
    tone_cmd_tx: Producer<ToneCommand>,
    tone_playing: Arc<AtomicBool>,
    alert_gain_q1000: Arc<AtomicU16>,
}

struct OutputMixerState {
    out_rate_hz: u32,
    voice_rx: Consumer<i16>,
    voice_active: Arc<AtomicBool>,
    voice_epoch: Arc<AtomicU32>,
    observed_period_48k: Arc<AtomicU32>,
    local_voice_epoch: u32,
    voice_primed: bool,
    cb_index: u32,
    tone_cmd_rx: Consumer<ToneCommand>,
    tone_player: TonePlayer,
    tone_playing: Arc<AtomicBool>,
    alert_gain_q1000: Arc<AtomicU16>,
    resampler: LinearResampler,
    stage_48k: [i16; 1_024],
    stage_len: usize,
    last_voice_sample: i16,
}

impl OutputMixerState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        out_rate_hz: u32,
        voice_rx: Consumer<i16>,
        voice_active: Arc<AtomicBool>,
        voice_epoch: Arc<AtomicU32>,
        observed_period_48k: Arc<AtomicU32>,
        tone_cmd_rx: Consumer<ToneCommand>,
        tone_playing: Arc<AtomicBool>,
        alert_gain_q1000: Arc<AtomicU16>,
        warmup_samples: u32,
    ) -> Self {
        Self {
            out_rate_hz: out_rate_hz.max(8_000),
            voice_rx,
            voice_active,
            voice_epoch,
            observed_period_48k,
            local_voice_epoch: 0,
            voice_primed: false,
            cb_index: 0,
            tone_cmd_rx,
            tone_player: TonePlayer::with_stream_warmup(warmup_samples),
            tone_playing,
            alert_gain_q1000,
            resampler: LinearResampler::new(CANONICAL_SAMPLE_RATE_HZ, out_rate_hz),
            stage_48k: [0i16; 1_024],
            stage_len: 0,
            last_voice_sample: 0,
        }
    }

    /// Evaluates consumer-side Lindley queue gating once per hardware callback before pulling samples.
    ///
    /// Guarantees `cb[00]`'s initial ring-buffer prefill always emits silence while the DAC/PipeWire node
    /// settles, and arms continuous voice consumption on `cb[01+]` only when `avail >= Q_48 + 1_920` (`40 ms`).
    fn begin_callback(&mut self, total_frames: usize) {
        let q_48 = (((total_frames as u64) * (CANONICAL_SAMPLE_RATE_HZ as u64))
            .div_ceil(self.out_rate_hz as u64)) as usize;
        if self.cb_index >= 1 && q_48 > 0 {
            self.observed_period_48k
                .store((q_48 as u32).clamp(240, 4_800), Ordering::Relaxed);
        }

        let active = self.voice_active.load(Ordering::Acquire);
        let epoch = self.voice_epoch.load(Ordering::Acquire);
        if !active {
            drain_consumer(&mut self.voice_rx);
            self.voice_primed = false;
            self.local_voice_epoch = epoch;
        } else {
            if epoch != self.local_voice_epoch {
                self.local_voice_epoch = epoch;
                self.voice_primed = false;
            }
            if !self.voice_primed && self.cb_index >= 1 {
                let arm_threshold = (q_48 + VOICE_POST_CALLBACK_CUSHION_SAMPLES)
                    .min(VOICE_OUT_RING_CAPACITY.saturating_sub(960));
                if self.voice_rx.slots() >= arm_threshold {
                    self.voice_primed = true;
                }
            }
        }
        self.cb_index = self.cb_index.saturating_add(1);
    }

    fn pull_mixed_48k_chunk(&mut self, dst: &mut [i16], alert_gain: f32) {
        let n = dst.len();
        let v_got = if self.voice_primed {
            pop_consumer(&mut self.voice_rx, dst)
        } else {
            0
        };
        if v_got > 0 {
            self.last_voice_sample = dst[v_got - 1];
        }
        for sample in dst.iter_mut().skip(v_got) {
            self.last_voice_sample = ((i32::from(self.last_voice_sample) * 244) >> 8) as i16;
            *sample = self.last_voice_sample;
        }

        let mut a_buf = [0i16; 256];
        if self
            .tone_player
            .fill_samples_48k(&mut a_buf[..n], alert_gain)
        {
            for (v, &a) in dst.iter_mut().zip(a_buf[..n].iter()) {
                *v = soft_mix_i16(*v, a);
            }
        }
    }

    fn render_mono_frames(&mut self, out_frames: &mut [i16]) {
        while let Ok(cmd) = self.tone_cmd_rx.pop() {
            self.tone_player.apply_command(cmd);
        }
        let alert_gain = (self.alert_gain_q1000.load(Ordering::Relaxed) as f32) * 0.001;

        if self.out_rate_hz == CANONICAL_SAMPLE_RATE_HZ {
            let mut offset = 0usize;
            while offset < out_frames.len() {
                let chunk = (out_frames.len() - offset).min(256);
                self.pull_mixed_48k_chunk(&mut out_frames[offset..offset + chunk], alert_gain);
                offset += chunk;
            }
            self.tone_playing
                .store(self.tone_player.is_active(), Ordering::Relaxed);
            return;
        }

        let mut written = 0usize;
        while written < out_frames.len() {
            if self.stage_len <= 512 {
                let free = self.stage_48k.len().saturating_sub(self.stage_len);
                let pull_n = free.min(256);
                if pull_n > 0 {
                    let start = self.stage_len;
                    let mut tmp = [0i16; 256];
                    self.pull_mixed_48k_chunk(&mut tmp[..pull_n], alert_gain);
                    self.stage_48k[start..start + pull_n].copy_from_slice(&tmp[..pull_n]);
                    self.stage_len += pull_n;
                }
            }
            if self.stage_len == 0 {
                out_frames[written..].fill(0);
                break;
            }
            let (consumed, produced) = self.resampler.process(
                &self.stage_48k[..self.stage_len],
                &mut out_frames[written..],
            );
            if consumed > 0 && consumed <= self.stage_len {
                self.stage_48k.copy_within(consumed..self.stage_len, 0);
                self.stage_len -= consumed;
            }
            written += produced;
            if consumed == 0 && produced == 0 {
                out_frames[written..].fill(0);
                break;
            }
        }
        self.tone_playing
            .store(self.tone_player.is_active(), Ordering::Relaxed);
    }
}

fn apply_speaker_gain_and_onset_fade(samples: &mut [i16], spk_gain_q8: u16, fade_pos: &mut usize) {
    let apply_gain = (i32::from(spk_gain_q8) - 256).abs() > 2;
    let gain = i64::from(spk_gain_q8);
    for sample in samples.iter_mut() {
        let mut v = i64::from(*sample);
        if apply_gain {
            v = (v * gain) >> 8;
        }
        if *fade_pos < VOICE_ONSET_FADE_SAMPLES {
            // Smooth first non-zero onset over 64 samples (1.33 ms) to eliminate step clicks
            // when a remote tone generator (e.g. Milliwatt) begins mid-cycle.
            if v != 0 || *fade_pos > 0 {
                *fade_pos += 1;
                v = (v * (*fade_pos as i64)) / (VOICE_ONSET_FADE_SAMPLES as i64);
            }
        }
        *sample = v.clamp(-32_767, 32_767) as i16;
    }
}

fn soft_mix_i16(a: i16, b: i16) -> i16 {
    let sum = i32::from(a) + i32::from(b);
    let abs = sum.abs();
    if abs <= 26_000 {
        return sum as i16;
    }
    let excess = abs - 26_000;
    let compressed = 26_000 + (excess * 6_767) / (excess + 6_767);
    (compressed * sum.signum()).clamp(-32_767, 32_767) as i16
}

enum MicTestWorkerState {
    Idle,
    Recording { cursor: usize },
    PlayingBack { cursor: usize },
}

fn spawn_async_device_enum(shared: &Arc<SharedAudioState>, enum_in_flight: &Arc<AtomicBool>) {
    if enum_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let shared_bg = Arc::clone(shared);
    let flag_bg = Arc::clone(enum_in_flight);
    let spawned = thread::Builder::new()
        .name("bmphone-audio-enum".to_string())
        .spawn(move || {
            let host = cpal::default_host();
            let list = enumerate_devices(&host);
            *shared_bg.devices.lock().unwrap_or_else(|e| e.into_inner()) = list;
            flag_bg.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        enum_in_flight.store(false, Ordering::Release);
    }
}

fn run_dsp_worker(
    hub: Arc<SingleFocusAudioHub>,
    mut endpoints: Option<RealtimeAudioEndpoints>,
    mut settings: AudioEngineSettings,
    cmd_rx: Receiver<RuntimeCommand>,
    shared: Arc<SharedAudioState>,
) {
    let host = cpal::default_host();
    let enum_in_flight = Arc::new(AtomicBool::new(false));
    spawn_async_device_enum(&shared, &enum_in_flight);

    let mut call_state = AudioCallState::default();
    let mut prev_voice_active = false;
    let mut prev_want_voice_out = false;
    let mut voice_epoch_counter: u32 = 1;
    let mut voice_fade_pos: usize = 0;
    let mut monitor_active = false;
    let mut aec3 = Aec3Pipeline::new();
    let mut in_resampler = LinearResampler::new(CANONICAL_SAMPLE_RATE_HZ, CANONICAL_SAMPLE_RATE_HZ);
    let mut in_drift = DriftCompensator::with_bounds(480, 5_760);
    let mut out_drift = DriftCompensator::with_bounds(1_440, 3_840);
    let mut active_call_alert = AlertToneMode::None;
    let mut pending_tone_cmd: Option<ToneCommand> = None;
    let mut tone_hold_ticks = 0u16;

    // Pre-allocated worker buffers (zero allocation inside steady-state 10 ms ticks).
    let mut capture_stage = vec![0i16; CAPTURE_STAGE_MAX_SAMPLES + 2_048];
    let mut capture_stage_len = 0usize;
    let mut hw_raw_scratch = [0i16; 2_048];
    let mut resampled_scratch = [0i16; 2_048];
    let mut mic_test_buf = vec![0i16; MIC_TEST_DURATION_SAMPLES];
    let mut mic_test_state = MicTestWorkerState::Idle;

    let mut active_input: Option<ActiveInputStream> = None;
    let mut active_output: Option<ActiveOutputStream> = None;
    let mut input_idle_ticks = 0u16;
    let mut output_idle_ticks = 0u16;
    let mut input_retry_backoff = 0u16;
    let mut output_retry_backoff = 0u16;
    let mut aec_publish_ticks = 0u8;

    let mut next_tick = Instant::now();

    loop {
        let mut shutdown = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                RuntimeCommand::ApplySettings(next) => {
                    if next.input_device != settings.input_device {
                        active_input = None;
                        capture_stage_len = 0;
                        input_retry_backoff = 0;
                    }
                    if next.output_device != settings.output_device {
                        active_output = None;
                        output_retry_backoff = 0;
                    }
                    if let Some(out) = active_output.as_ref() {
                        out.alert_gain_q1000.store(
                            alert_gain_q1000_from_db(next.speaker_gain_db),
                            Ordering::Relaxed,
                        );
                    }
                    if next.aec3_enabled != settings.aec3_enabled {
                        aec3.reset();
                    }
                    if next.ringtone_id != settings.ringtone_id
                        && active_call_alert == AlertToneMode::IncomingRingtone
                    {
                        dispatch_tone_cmd(
                            ToneCommand::StartIncoming(RingtonePresetId::from_str_id(
                                &next.ringtone_id,
                            )),
                            &mut active_output,
                            &mut pending_tone_cmd,
                            &mut tone_hold_ticks,
                        );
                    }
                    settings = next;
                }
                RuntimeCommand::SetCallState(next_call) => {
                    call_state = next_call;
                    if call_state.alert_tone != active_call_alert {
                        active_call_alert = call_state.alert_tone;
                        match call_state.alert_tone {
                            AlertToneMode::IncomingRingtone => {
                                dispatch_tone_cmd(
                                    ToneCommand::StartIncoming(RingtonePresetId::from_str_id(
                                        &settings.ringtone_id,
                                    )),
                                    &mut active_output,
                                    &mut pending_tone_cmd,
                                    &mut tone_hold_ticks,
                                );
                            }
                            AlertToneMode::OutboundRingback => {
                                dispatch_tone_cmd(
                                    ToneCommand::StartOutboundRingback,
                                    &mut active_output,
                                    &mut pending_tone_cmd,
                                    &mut tone_hold_ticks,
                                );
                            }
                            AlertToneMode::None => {
                                dispatch_tone_cmd(
                                    ToneCommand::StopCallAlert,
                                    &mut active_output,
                                    &mut pending_tone_cmd,
                                    &mut tone_hold_ticks,
                                );
                            }
                        }
                    }
                }
                RuntimeCommand::SetMonitorActive(active) => {
                    monitor_active = active;
                    if !active && !call_state.voice_active {
                        hub.clear_monitor_telemetry();
                    }
                }
                RuntimeCommand::RefreshDevices => {
                    spawn_async_device_enum(&shared, &enum_in_flight);
                }
                RuntimeCommand::StartMicEchoTest => {
                    mic_test_buf.fill(0);
                    mic_test_state = MicTestWorkerState::Recording { cursor: 0 };
                    shared.set_mic_test_phase(MicTestPhase::Recording {
                        remaining_ms: 3_000,
                    });
                }
                RuntimeCommand::PlaySpeakerTest => {
                    dispatch_tone_cmd(
                        ToneCommand::StartSpeakerTest,
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                }
                RuntimeCommand::PreviewRingtone(id) => {
                    dispatch_tone_cmd(
                        ToneCommand::StartPreview(RingtonePresetId::from_str_id(&id)),
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                }
                RuntimeCommand::PlayDtmfTone(digit) => {
                    dispatch_tone_cmd(
                        ToneCommand::StartDtmf(digit),
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                }
                RuntimeCommand::Shutdown => {
                    shutdown = true;
                }
            }
        }

        if shutdown {
            break;
        }

        // Transition edge handling for active call voice session.
        if call_state.voice_active && !prev_voice_active {
            aec3.reset();
            in_drift.reset();
            out_drift.reset();
            voice_fade_pos = 0;
            capture_stage_len = 0;
            if let Some(ep) = endpoints.as_mut() {
                drain_consumer(&mut ep.speaker_rx);
            }
        } else if !call_state.voice_active && prev_voice_active {
            aec3.reset();
            in_drift.reset();
            out_drift.reset();
            voice_fade_pos = 0;
            shared.set_aec_metrics(Aec3Metrics::default());
        }
        prev_voice_active = call_state.voice_active;

        let is_mic_recording = matches!(mic_test_state, MicTestWorkerState::Recording { .. });
        let is_mic_playing = matches!(mic_test_state, MicTestWorkerState::PlayingBack { .. });
        let want_voice_out = call_state.voice_active || is_mic_playing;

        let tone_wanted = pending_tone_cmd.is_some()
            || tone_hold_ticks > 0
            || active_output
                .as_ref()
                .is_some_and(|o| o.tone_playing.load(Ordering::Relaxed));
        tone_hold_ticks = tone_hold_ticks.saturating_sub(1);

        let want_input = call_state.voice_active || monitor_active || is_mic_recording;
        let want_output = want_voice_out || tone_wanted;

        // Check stream error flags (USB/Bluetooth unplug recovery).
        if active_input
            .as_ref()
            .is_some_and(|s| s.broken.load(Ordering::Acquire))
        {
            active_input = None;
            capture_stage_len = 0;
            input_retry_backoff = REOPEN_BACKOFF_TICKS;
        }
        if active_output
            .as_ref()
            .is_some_and(|s| s.broken.load(Ordering::Acquire))
        {
            active_output = None;
            voice_fade_pos = 0;
            output_retry_backoff = REOPEN_BACKOFF_TICKS;
        }

        // On-demand cpal input stream lifecycle.
        if want_input {
            input_idle_ticks = 0;
            if active_input.is_none() {
                if input_retry_backoff > 0 {
                    input_retry_backoff -= 1;
                } else if let Some(stream) =
                    open_input_stream(&host, settings.input_device.as_deref())
                {
                    in_resampler.set_rates(stream.sample_rate_hz, CANONICAL_SAMPLE_RATE_HZ);
                    capture_stage_len = 0;
                    active_input = Some(stream);
                } else {
                    input_retry_backoff = REOPEN_BACKOFF_TICKS;
                }
            }
        } else if active_input.is_some() {
            input_idle_ticks = input_idle_ticks.saturating_add(1);
            if input_idle_ticks >= IDLE_CLOSE_HYSTERESIS_TICKS {
                active_input = None;
                capture_stage_len = 0;
                shared.set_mic_vu(0.0);
            }
        } else {
            shared.set_mic_vu(0.0);
        }

        // On-demand cpal output stream lifecycle.
        let mut newly_opened_output = false;
        if want_output {
            output_idle_ticks = 0;
            if active_output.is_none() {
                if output_retry_backoff > 0 {
                    output_retry_backoff -= 1;
                } else {
                    let initial_alert_gain = alert_gain_q1000_from_db(settings.speaker_gain_db);
                    if let Some(mut stream) = open_output_stream(
                        &host,
                        settings.output_device.as_deref(),
                        initial_alert_gain,
                    ) {
                        if let Some(cmd) = pending_tone_cmd.take() {
                            let _ = stream.tone_cmd_tx.push(cmd);
                        } else if active_call_alert == AlertToneMode::IncomingRingtone {
                            let _ = stream.tone_cmd_tx.push(ToneCommand::StartIncoming(
                                RingtonePresetId::from_str_id(&settings.ringtone_id),
                            ));
                        } else if active_call_alert == AlertToneMode::OutboundRingback {
                            let _ = stream.tone_cmd_tx.push(ToneCommand::StartOutboundRingback);
                        }
                        active_output = Some(stream);
                        newly_opened_output = true;
                    } else {
                        output_retry_backoff = REOPEN_BACKOFF_TICKS;
                    }
                }
            }
        } else if active_output.is_some() {
            output_idle_ticks = output_idle_ticks.saturating_add(1);
            if output_idle_ticks >= IDLE_CLOSE_HYSTERESIS_TICKS {
                active_output = None;
            }
        }

        // Synchronize consumer-side Lindley playout gate (`voice_active` + `voice_epoch`) and trim any
        // pre-open backlog accumulated while ALSA/PipeWire was waking up so Call #1 and Call #2 start identically.
        if want_voice_out && (!prev_want_voice_out || newly_opened_output) {
            voice_epoch_counter = voice_epoch_counter.wrapping_add(1);
            voice_fade_pos = 0;
            out_drift.reset();
            if call_state.voice_active {
                if let Some(ep) = endpoints.as_mut() {
                    trim_consumer_to_latest(&mut ep.speaker_rx, AEC3_SUBBLOCK_SAMPLES_10MS * 2);
                }
            }
        }
        prev_want_voice_out = want_voice_out;

        if let Some(out) = active_output.as_ref() {
            out.voice_epoch
                .store(voice_epoch_counter, Ordering::Release);
            out.voice_active.store(want_voice_out, Ordering::Release);
            let q_obs = out.observed_period_48k.load(Ordering::Relaxed) as usize;
            out_drift.set_bounds(q_obs + 960, q_obs + 3_360);
        }

        // 1. Pull far-end voice playback (`speaker_rx` -> `Speaker Gain` -> `AEC3 render ref` -> `cpal voice_tx`).
        // `OutputMixerState` gates consumption inside the RT callback until `voice_rx >= Q_48 + 1_920` after `cb[00]`.
        if let Some(ep) = endpoints.as_mut() {
            if call_state.voice_active {
                if active_output.is_some() {
                    let spk_gain_q8 = db_to_gain_q8(settings.speaker_gain_db, 18.0);
                    let mut pulled_blocks = 0u8;
                    while ep.speaker_rx.slots() >= AEC3_SUBBLOCK_SAMPLES_10MS && pulled_blocks < 4 {
                        let mut far_block = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
                        let got = ep.pop_speaker_samples_rt(&mut far_block);
                        if got == 0 {
                            break;
                        }
                        pulled_blocks += 1;
                        apply_speaker_gain_and_onset_fade(
                            &mut far_block,
                            spk_gain_q8,
                            &mut voice_fade_pos,
                        );
                        let out_fill_samples = active_output
                            .as_ref()
                            .map(|o| VOICE_OUT_RING_CAPACITY.saturating_sub(o.voice_tx.slots()))
                            .unwrap_or(VOICE_POST_CALLBACK_CUSHION_SAMPLES);
                        let delay_ms = (((out_fill_samples as u32) * 1_000)
                            / CANONICAL_SAMPLE_RATE_HZ)
                            .saturating_add(20)
                            .clamp(10, 280) as u16;
                        if settings.aec3_enabled {
                            aec3.analyze_render_10ms(&far_block, delay_ms);
                        }
                        if let Some(out) = active_output.as_mut() {
                            let mut adapted = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS + 1];
                            let n = out_drift.adapt_block_10ms(
                                &far_block,
                                out_fill_samples,
                                &mut adapted,
                            );
                            push_producer(&mut out.voice_tx, &adapted[..n]);
                        }
                    }
                } else if ep.speaker_rx.slots() > AEC3_SUBBLOCK_SAMPLES_10MS * 4 {
                    trim_consumer_to_latest(&mut ep.speaker_rx, AEC3_SUBBLOCK_SAMPLES_10MS * 2);
                }
            } else if ep.speaker_rx.slots() > 0 {
                drain_consumer(&mut ep.speaker_rx);
            }
        }

        // 2. Drive 3s mic-test playback when recording phase finished.
        if let MicTestWorkerState::PlayingBack { ref mut cursor } = mic_test_state {
            let mut pb_block = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
            let end = (*cursor + AEC3_SUBBLOCK_SAMPLES_10MS).min(mic_test_buf.len());
            let slice = &mic_test_buf[*cursor..end];
            pb_block[..slice.len()].copy_from_slice(slice);
            *cursor = end;
            if let Some(out) = active_output.as_mut() {
                push_producer(&mut out.voice_tx, &pb_block);
            }
            if *cursor >= mic_test_buf.len() {
                mic_test_state = MicTestWorkerState::Idle;
                shared.set_mic_test_phase(MicTestPhase::Idle);
            } else {
                let rem_ms = ((mic_test_buf.len() - *cursor) / 48) as u16;
                shared.set_mic_test_phase(MicTestPhase::PlayingBack {
                    remaining_ms: rem_ms,
                });
            }
        }

        // 3. Drain `cpal` raw input, resample to 48 kHz, run `AEC3`, apply Mic Gain, compute VU & feed `mic_tx` / Mic Test.
        if let Some(inp) = active_input.as_mut() {
            let raw_read = pop_consumer(&mut inp.hw_in_rx, &mut hw_raw_scratch);
            if raw_read > 0 {
                let mut offset = 0usize;
                while offset < raw_read {
                    let (consumed, produced) = in_resampler
                        .process(&hw_raw_scratch[offset..raw_read], &mut resampled_scratch);
                    if produced > 0 {
                        let space = capture_stage.len().saturating_sub(capture_stage_len);
                        let copy_n = produced.min(space);
                        capture_stage[capture_stage_len..capture_stage_len + copy_n]
                            .copy_from_slice(&resampled_scratch[..copy_n]);
                        capture_stage_len += copy_n;
                    }
                    if consumed == 0 {
                        break;
                    }
                    offset += consumed;
                }
            }

            if capture_stage_len > CAPTURE_STAGE_MAX_SAMPLES {
                let drop_n = capture_stage_len - CAPTURE_STAGE_TRIM_TO;
                capture_stage.copy_within(drop_n..capture_stage_len, 0);
                capture_stage_len = CAPTURE_STAGE_TRIM_TO;
            }

            let mic_gain_q8 = db_to_gain_q8(settings.mic_gain_db, 24.0);
            let mut processed_blocks = 0u8;
            while capture_stage_len >= AEC3_SUBBLOCK_SAMPLES_10MS && processed_blocks < 4 {
                let mut block = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
                block.copy_from_slice(&capture_stage[..AEC3_SUBBLOCK_SAMPLES_10MS]);
                capture_stage.copy_within(AEC3_SUBBLOCK_SAMPLES_10MS..capture_stage_len, 0);
                capture_stage_len -= AEC3_SUBBLOCK_SAMPLES_10MS;
                processed_blocks += 1;

                if call_state.voice_active && settings.aec3_enabled {
                    aec3.process_capture_10ms(&mut block);
                }

                if (mic_gain_q8 as i32 - 256).abs() > 2 {
                    condition_mic_frame(&mut block, 0, mic_gain_q8);
                }

                let block_vu = compute_vu_rms(&block);
                let prev_vu = shared.mic_vu();
                shared.set_mic_vu(prev_vu * 0.65 + block_vu * 0.35);

                if monitor_active && !call_state.voice_active {
                    let (rms, bands) = crate::telemetry::compute_frame_vis_metrics(&block);
                    hub.update_monitor_tx(rms, bands);
                }

                if let MicTestWorkerState::Recording { ref mut cursor } = mic_test_state {
                    let rem = mic_test_buf.len().saturating_sub(*cursor);
                    let take = rem.min(AEC3_SUBBLOCK_SAMPLES_10MS);
                    mic_test_buf[*cursor..*cursor + take].copy_from_slice(&block[..take]);
                    *cursor += take;
                    if *cursor >= mic_test_buf.len() {
                        mic_test_state = MicTestWorkerState::PlayingBack { cursor: 0 };
                        shared.set_mic_test_phase(MicTestPhase::PlayingBack {
                            remaining_ms: 3_000,
                        });
                    } else {
                        let rem_ms = ((mic_test_buf.len() - *cursor) / 48) as u16;
                        shared.set_mic_test_phase(MicTestPhase::Recording {
                            remaining_ms: rem_ms,
                        });
                    }
                }

                if call_state.voice_active {
                    if let Some(ep) = endpoints.as_mut() {
                        let fill = SPSC_RING_CAPACITY_SAMPLES.saturating_sub(ep.mic_tx.slots());
                        let mut adapted = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS + 1];
                        let n = in_drift.adapt_block_10ms(&block, fill, &mut adapted);
                        let _ = ep.push_captured_samples_rt(&adapted[..n]);
                    }
                }
            }
        }

        aec_publish_ticks = aec_publish_ticks.wrapping_add(1);
        if call_state.voice_active && aec_publish_ticks.is_multiple_of(5) {
            let total_drifts = in_drift.adjustments_count() + out_drift.adjustments_count();
            shared.set_aec_metrics(aec3.metrics(total_drifts));
        }

        next_tick += DSP_TICK;
        let now = Instant::now();
        if next_tick > now {
            thread::sleep(next_tick - now);
        } else if now.duration_since(next_tick) > Duration::from_millis(80) {
            next_tick = now;
        }
    }
}

fn dispatch_tone_cmd(
    cmd: ToneCommand,
    active_output: &mut Option<ActiveOutputStream>,
    pending_tone_cmd: &mut Option<ToneCommand>,
    tone_hold_ticks: &mut u16,
) {
    let holds_playback = !matches!(cmd, ToneCommand::StopCallAlert | ToneCommand::StopAll);
    if holds_playback {
        *tone_hold_ticks = (*tone_hold_ticks).max(TONE_HOLD_GUARD_TICKS);
    }
    if let Some(out) = active_output.as_mut() {
        if out.tone_cmd_tx.push(cmd).is_err() && holds_playback {
            *pending_tone_cmd = Some(cmd);
        }
    } else if holds_playback {
        *pending_tone_cmd = Some(cmd);
    } else {
        *pending_tone_cmd = None;
    }
}

fn find_input_device(host: &Host, preferred: Option<&str>) -> Option<Device> {
    if let Some(target_name) = preferred {
        if let Ok(mut devs) = host.input_devices() {
            if let Some(found) = devs.find(|d| d.name().ok().as_deref() == Some(target_name)) {
                return Some(found);
            }
        }
    }
    host.default_input_device()
}

fn find_output_device(host: &Host, preferred: Option<&str>) -> Option<Device> {
    if let Some(target_name) = preferred {
        if let Ok(mut devs) = host.output_devices() {
            if let Some(found) = devs.find(|d| d.name().ok().as_deref() == Some(target_name)) {
                return Some(found);
            }
        }
    }
    host.default_output_device()
}

fn apply_preferred_buffer_size(cfg: &mut StreamConfig, supported_buf: &SupportedBufferSize) {
    let target_frames = ((cfg.sample_rate.0 as u64) * (PREFERRED_HW_BUFFER_MS as u64) / 1_000)
        .clamp(240, 8_192) as u32;
    if let SupportedBufferSize::Range { min, max } = supported_buf {
        let clamped = target_frames.clamp(*min, (*max).max(*min));
        cfg.buffer_size = BufferSize::Fixed(clamped);
    }
}

fn select_preferred_input_config(
    default_cfg: Option<SupportedStreamConfig>,
    supported: &[SupportedStreamConfigRange],
) -> Option<(StreamConfig, SampleFormat)> {
    if let Some(def) = &default_cfg {
        let fmt = def.sample_format();
        if def.channels() == 1
            && def.sample_rate().0 == CANONICAL_SAMPLE_RATE_HZ
            && matches!(
                fmt,
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
        {
            let mut cfg: StreamConfig = def.clone().into();
            apply_preferred_buffer_size(&mut cfg, def.buffer_size());
            return Some((cfg, fmt));
        }
    }

    for target_ch in [1u16, 2u16] {
        for range in supported {
            let fmt = range.sample_format();
            if !matches!(
                fmt,
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            ) {
                continue;
            }
            if range.channels() == target_ch
                && range.min_sample_rate().0 <= CANONICAL_SAMPLE_RATE_HZ
                && range.max_sample_rate().0 >= CANONICAL_SAMPLE_RATE_HZ
            {
                let chosen = range.with_sample_rate(cpal::SampleRate(CANONICAL_SAMPLE_RATE_HZ));
                let mut cfg: StreamConfig = chosen.clone().into();
                apply_preferred_buffer_size(&mut cfg, chosen.buffer_size());
                return Some((cfg, fmt));
            }
        }
    }

    select_preferred_output_config(default_cfg, supported)
}

fn select_preferred_output_config(
    default_cfg: Option<SupportedStreamConfig>,
    supported: &[SupportedStreamConfigRange],
) -> Option<(StreamConfig, SampleFormat)> {
    if let Some(def) = &default_cfg {
        let fmt = def.sample_format();
        if def.sample_rate().0 == CANONICAL_SAMPLE_RATE_HZ
            && matches!(
                fmt,
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
        {
            let mut cfg: StreamConfig = def.clone().into();
            apply_preferred_buffer_size(&mut cfg, def.buffer_size());
            return Some((cfg, fmt));
        }
    }

    for range in supported {
        let fmt = range.sample_format();
        if !matches!(
            fmt,
            SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
        ) {
            continue;
        }
        if range.channels() <= 2
            && range.min_sample_rate().0 <= CANONICAL_SAMPLE_RATE_HZ
            && range.max_sample_rate().0 >= CANONICAL_SAMPLE_RATE_HZ
        {
            let chosen = range.with_sample_rate(cpal::SampleRate(CANONICAL_SAMPLE_RATE_HZ));
            let mut cfg: StreamConfig = chosen.clone().into();
            apply_preferred_buffer_size(&mut cfg, chosen.buffer_size());
            return Some((cfg, fmt));
        }
    }

    default_cfg.map(|d| {
        let fmt = d.sample_format();
        let buf_range = *d.buffer_size();
        let mut cfg: StreamConfig = d.into();
        apply_preferred_buffer_size(&mut cfg, &buf_range);
        (cfg, fmt)
    })
}

fn open_input_stream(host: &Host, preferred: Option<&str>) -> Option<ActiveInputStream> {
    let device = find_input_device(host, preferred)?;
    let default_cfg = device.default_input_config().ok();
    let fast_match = default_cfg.as_ref().is_some_and(|def| {
        def.channels() == 1
            && def.sample_rate().0 == CANONICAL_SAMPLE_RATE_HZ
            && matches!(
                def.sample_format(),
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
    });
    let supported: Vec<SupportedStreamConfigRange> = if fast_match {
        Vec::new()
    } else {
        device
            .supported_input_configs()
            .ok()
            .map(|ranges| ranges.collect())
            .unwrap_or_default()
    };
    let (mut stream_cfg, sample_format) = select_preferred_input_config(default_cfg, &supported)?;

    for attempt in 0..2 {
        if attempt == 1 {
            if stream_cfg.buffer_size == BufferSize::Default {
                return None;
            }
            stream_cfg.buffer_size = BufferSize::Default;
        }
        let channels = (stream_cfg.channels as usize).max(1);
        let sample_rate_hz = stream_cfg.sample_rate.0;
        let (mut hw_in_tx, hw_in_rx) = RingBuffer::new(HW_IN_RING_CAPACITY);
        let broken = Arc::new(AtomicBool::new(false));
        let broken_err = Arc::clone(&broken);
        let err_fn = move |_err| {
            broken_err.store(true, Ordering::Release);
        };

        let built = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                &stream_cfg,
                move |data: &[f32], _| {
                    push_mono_f32(&mut hw_in_tx, data, channels);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                &stream_cfg,
                move |data: &[i16], _| {
                    push_mono_i16(&mut hw_in_tx, data, channels);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                &stream_cfg,
                move |data: &[u16], _| {
                    push_mono_u16(&mut hw_in_tx, data, channels);
                },
                err_fn,
                None,
            ),
            _ => return None,
        };

        if let Ok(stream) = built {
            if stream.play().is_ok() {
                return Some(ActiveInputStream {
                    _stream: stream,
                    sample_rate_hz,
                    broken,
                    hw_in_rx,
                });
            }
        }
    }
    None
}

fn open_output_stream(
    host: &Host,
    preferred: Option<&str>,
    initial_alert_gain_q1000: u16,
) -> Option<ActiveOutputStream> {
    let device = find_output_device(host, preferred)?;
    let default_cfg = device.default_output_config().ok();
    let fast_match = default_cfg.as_ref().is_some_and(|def| {
        def.sample_rate().0 == CANONICAL_SAMPLE_RATE_HZ
            && matches!(
                def.sample_format(),
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
    });
    let supported: Vec<SupportedStreamConfigRange> = if fast_match {
        Vec::new()
    } else {
        device
            .supported_output_configs()
            .ok()
            .map(|ranges| ranges.collect())
            .unwrap_or_default()
    };
    let (mut stream_cfg, sample_format) = select_preferred_output_config(default_cfg, &supported)?;

    for attempt in 0..2 {
        if attempt == 1 {
            if stream_cfg.buffer_size == BufferSize::Default {
                return None;
            }
            stream_cfg.buffer_size = BufferSize::Default;
        }
        let channels = (stream_cfg.channels as usize).max(1);
        let out_rate_hz = stream_cfg.sample_rate.0;

        let (voice_tx, voice_rx) = RingBuffer::new(VOICE_OUT_RING_CAPACITY);
        let voice_active = Arc::new(AtomicBool::new(false));
        let voice_epoch = Arc::new(AtomicU32::new(0));
        let observed_period_48k = Arc::new(AtomicU32::new(AEC3_SUBBLOCK_SAMPLES_10MS as u32));

        let (tone_cmd_tx, tone_cmd_rx) = RingBuffer::new(TONE_CMD_RING_CAPACITY);
        let tone_playing = Arc::new(AtomicBool::new(false));
        let alert_gain_q1000 = Arc::new(AtomicU16::new(initial_alert_gain_q1000));

        let broken = Arc::new(AtomicBool::new(false));
        let broken_err = Arc::clone(&broken);
        let err_fn = move |_err| {
            broken_err.store(true, Ordering::Release);
        };

        let mut mixer = OutputMixerState::new(
            out_rate_hz,
            voice_rx,
            Arc::clone(&voice_active),
            Arc::clone(&voice_epoch),
            Arc::clone(&observed_period_48k),
            tone_cmd_rx,
            Arc::clone(&tone_playing),
            Arc::clone(&alert_gain_q1000),
            OUTPUT_STREAM_WARMUP_SAMPLES,
        );

        let built = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &stream_cfg,
                move |out: &mut [f32], _| {
                    fill_output_slice_f32(out, channels, &mut mixer);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &stream_cfg,
                move |out: &mut [i16], _| {
                    fill_output_slice_i16(out, channels, &mut mixer);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                &stream_cfg,
                move |out: &mut [u16], _| {
                    fill_output_slice_u16(out, channels, &mut mixer);
                },
                err_fn,
                None,
            ),
            _ => return None,
        };

        if let Ok(stream) = built {
            if stream.play().is_ok() {
                return Some(ActiveOutputStream {
                    _stream: stream,
                    broken,
                    voice_tx,
                    voice_active,
                    voice_epoch,
                    observed_period_48k,
                    tone_cmd_tx,
                    tone_playing,
                    alert_gain_q1000,
                });
            }
        }
    }
    None
}

fn push_mono_f32(tx: &mut Producer<i16>, data: &[f32], channels: usize) {
    let mut buf = [0i16; 256];
    let mut count = 0usize;
    let ch_f = channels as f32;
    for frame in data.chunks_exact(channels) {
        let mono_f = if channels == 1 {
            frame[0]
        } else if channels == 2 {
            let a = frame[0];
            let b = frame[1];
            let aa = a.abs();
            let bb = b.abs();
            if aa.min(bb) < aa.max(bb) * 0.15 {
                if aa >= bb {
                    a
                } else {
                    b
                }
            } else {
                0.5 * (a + b)
            }
        } else {
            let mut sum = 0.0_f32;
            for &s in frame {
                sum += s;
            }
            sum / ch_f
        };
        let mono = (mono_f.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        buf[count] = mono;
        count += 1;
        if count == buf.len() {
            push_producer(tx, &buf[..count]);
            count = 0;
        }
    }
    if count > 0 {
        push_producer(tx, &buf[..count]);
    }
}

fn push_mono_i16(tx: &mut Producer<i16>, data: &[i16], channels: usize) {
    let mut buf = [0i16; 256];
    let mut count = 0usize;
    let ch_i = channels as i32;
    for frame in data.chunks_exact(channels) {
        let mono_i = if channels == 1 {
            frame[0] as i32
        } else if channels == 2 {
            let a = frame[0] as i32;
            let b = frame[1] as i32;
            let aa = a.abs();
            let bb = b.abs();
            if (aa.min(bb) as f32) < (aa.max(bb) as f32) * 0.15 {
                if aa >= bb {
                    a
                } else {
                    b
                }
            } else {
                (a + b) / 2
            }
        } else {
            let mut sum = 0i32;
            for &s in frame {
                sum += s as i32;
            }
            sum / ch_i
        };
        buf[count] = mono_i.clamp(-32768, 32767) as i16;
        count += 1;
        if count == buf.len() {
            push_producer(tx, &buf[..count]);
            count = 0;
        }
    }
    if count > 0 {
        push_producer(tx, &buf[..count]);
    }
}

fn push_mono_u16(tx: &mut Producer<i16>, data: &[u16], channels: usize) {
    let mut buf = [0i16; 256];
    let mut count = 0usize;
    let ch_i = channels as i32;
    for frame in data.chunks_exact(channels) {
        let mono_i = if channels == 1 {
            (frame[0] as i32) - 32_768
        } else if channels == 2 {
            let a = (frame[0] as i32) - 32_768;
            let b = (frame[1] as i32) - 32_768;
            let aa = a.abs();
            let bb = b.abs();
            if (aa.min(bb) as f32) < (aa.max(bb) as f32) * 0.15 {
                if aa >= bb {
                    a
                } else {
                    b
                }
            } else {
                (a + b) / 2
            }
        } else {
            let mut sum = 0i32;
            for &s in frame {
                sum += (s as i32) - 32_768;
            }
            sum / ch_i
        };
        buf[count] = mono_i.clamp(-32768, 32767) as i16;
        count += 1;
        if count == buf.len() {
            push_producer(tx, &buf[..count]);
            count = 0;
        }
    }
    if count > 0 {
        push_producer(tx, &buf[..count]);
    }
}

fn fill_output_slice_f32(out: &mut [f32], channels: usize, mixer: &mut OutputMixerState) {
    let mut mono = [0i16; 256];
    let mut frame_off = 0usize;
    let total_frames = out.len() / channels;
    mixer.begin_callback(total_frames);
    while frame_off < total_frames {
        let n = (total_frames - frame_off).min(mono.len());
        mixer.render_mono_frames(&mut mono[..n]);
        for (i, &sample) in mono.iter().enumerate().take(n) {
            let sample_f = (sample as f32) / 32768.0;
            let base = (frame_off + i) * channels;
            out[base..base + channels].fill(sample_f);
        }
        frame_off += n;
    }
}

fn fill_output_slice_i16(out: &mut [i16], channels: usize, mixer: &mut OutputMixerState) {
    let mut mono = [0i16; 256];
    let mut frame_off = 0usize;
    let total_frames = out.len() / channels;
    mixer.begin_callback(total_frames);
    while frame_off < total_frames {
        let n = (total_frames - frame_off).min(mono.len());
        mixer.render_mono_frames(&mut mono[..n]);
        for (i, &s) in mono.iter().enumerate().take(n) {
            let base = (frame_off + i) * channels;
            out[base..base + channels].fill(s);
        }
        frame_off += n;
    }
}

fn fill_output_slice_u16(out: &mut [u16], channels: usize, mixer: &mut OutputMixerState) {
    let mut mono = [0i16; 256];
    let mut frame_off = 0usize;
    let total_frames = out.len() / channels;
    mixer.begin_callback(total_frames);
    while frame_off < total_frames {
        let n = (total_frames - frame_off).min(mono.len());
        mixer.render_mono_frames(&mut mono[..n]);
        for (i, &sample) in mono.iter().enumerate().take(n) {
            let u = ((sample as i32) + 32_768).clamp(0, 65_535) as u16;
            let base = (frame_off + i) * channels;
            out[base..base + channels].fill(u);
        }
        frame_off += n;
    }
}

fn trim_consumer_to_latest(rx: &mut Consumer<i16>, keep_max: usize) {
    let avail = rx.slots();
    if avail > keep_max {
        if let Ok(chunk) = rx.read_chunk(avail - keep_max) {
            chunk.commit_all();
        }
    }
}

fn push_producer(tx: &mut Producer<i16>, samples: &[i16]) {
    let avail = tx.slots().min(samples.len());
    if avail == 0 {
        return;
    }
    if let Ok(chunk) = tx.write_chunk_uninit(avail) {
        chunk.fill_from_iter(samples[..avail].iter().copied());
    }
}

fn pop_consumer(rx: &mut Consumer<i16>, out: &mut [i16]) -> usize {
    let avail = rx.slots().min(out.len());
    if avail == 0 {
        return 0;
    }
    if let Ok(chunk) = rx.read_chunk(avail) {
        let (first, second) = chunk.as_slices();
        out[..first.len()].copy_from_slice(first);
        out[first.len()..avail].copy_from_slice(second);
        chunk.commit_all();
        return avail;
    }
    0
}

fn drain_consumer(rx: &mut Consumer<i16>) {
    let avail = rx.slots();
    if avail > 0 {
        if let Ok(chunk) = rx.read_chunk(avail) {
            chunk.commit_all();
        }
    }
}

fn alert_gain_q1000_from_db(db: f32) -> u16 {
    let clamped = if db.is_finite() {
        db.clamp(-12.0, 6.0)
    } else {
        0.0
    };
    let linear = 10.0_f32.powf(clamped / 20.0);
    (linear * 1_000.0).round().clamp(200.0, 2_000.0) as u16
}

fn db_to_gain_q8(db: f32, max_db: f32) -> u16 {
    let clamped = if db.is_finite() {
        db.clamp(-12.0, max_db)
    } else {
        0.0
    };
    let linear = 10.0_f32.powf(clamped / 20.0);
    (linear * 256.0).round().clamp(1.0, 4096.0) as u16
}

fn compute_vu_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum_sq = 0.0_f64;
    for &s in samples {
        let n = (s as f64) / 32768.0;
        sum_sq += n * n;
    }
    let rms = (sum_sq / (samples.len() as f64)).sqrt() as f32;
    (rms * 3.4).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_virtual_alsa_noise_plugins_and_preserves_hardware_endpoints() {
        assert!(!is_usable_linux_device_name("null"));
        assert!(!is_usable_linux_device_name("lavrate"));
        assert!(!is_usable_linux_device_name("samplerate"));
        assert!(!is_usable_linux_device_name("speexrate"));
        assert!(!is_usable_linux_device_name("speex"));
        assert!(!is_usable_linux_device_name("upmix"));
        assert!(!is_usable_linux_device_name("vdownmix"));
        assert!(!is_usable_linux_device_name("oss"));
        assert!(!is_usable_linux_device_name("jack"));
        assert!(!is_usable_linux_device_name("dmix:CARD=PCH,DEV=0"));
        assert!(!is_usable_linux_device_name("dsnoop:CARD=PCH,DEV=0"));
        assert!(!is_usable_linux_device_name("surround51:CARD=PCH,DEV=0"));

        assert!(is_usable_linux_device_name("pipewire"));
        assert!(is_usable_linux_device_name("pulse"));
        assert!(is_usable_linux_device_name("default"));
        assert!(is_usable_linux_device_name("sysdefault:CARD=PCH"));
        assert!(is_usable_linux_device_name("hw:CARD=USB,DEV=0"));
        assert!(is_usable_linux_device_name("plughw:CARD=Headset,DEV=0"));
        assert!(is_usable_linux_device_name("Jabra EVOLVE 20 Analog Mono"));
    }

    #[test]
    fn sort_prioritizes_pipewire_pulse_default_before_hw_cards() {
        let mut devs = vec![
            "hw:CARD=USB,DEV=0".to_string(),
            "default".to_string(),
            "pulse".to_string(),
            "pipewire".to_string(),
        ];
        sort_device_names(&mut devs);
        assert_eq!(devs[0], "pipewire");
        assert_eq!(devs[1], "pulse");
        assert_eq!(devs[2], "default");
        assert_eq!(devs[3], "hw:CARD=USB,DEV=0");
    }

    #[test]
    fn pipewire_1024_quantum_callbacks_play_tones_with_zero_dropouts_or_clicks() {
        for out_rate_hz in [48_000_u32, 44_100_u32] {
            let (mut voice_tx, voice_rx) = RingBuffer::new(VOICE_OUT_RING_CAPACITY);
            let voice_active = Arc::new(AtomicBool::new(false));
            let voice_epoch = Arc::new(AtomicU32::new(1));
            let observed_period_48k = Arc::new(AtomicU32::new(480));

            let (mut tone_cmd_tx, tone_cmd_rx) = RingBuffer::new(TONE_CMD_RING_CAPACITY);
            let tone_playing = Arc::new(AtomicBool::new(false));
            let alert_gain_q1000 = Arc::new(AtomicU16::new(1_000));

            let mut mixer = OutputMixerState::new(
                out_rate_hz,
                voice_rx,
                Arc::clone(&voice_active),
                Arc::clone(&voice_epoch),
                Arc::clone(&observed_period_48k),
                tone_cmd_rx,
                Arc::clone(&tone_playing),
                Arc::clone(&alert_gain_q1000),
                OUTPUT_STREAM_WARMUP_SAMPLES,
            );

            // 1. MinimalDroplet cold start under PipeWire 2 x 1024 startup burst + steady 1024 callbacks.
            tone_cmd_tx
                .push(ToneCommand::StartPreview(RingtonePresetId::MinimalDroplet))
                .expect("queue preview");
            let mut mono_stream = Vec::new();
            let mut stereo_buf = vec![0.0_f32; 1024 * 2];
            for cb in 0..45 {
                fill_output_slice_f32(&mut stereo_buf, 2, &mut mixer);
                if cb == 0 {
                    // Simulate immediate second callback in PipeWire startup burst.
                    fill_output_slice_f32(&mut stereo_buf, 2, &mut mixer);
                    mono_stream.extend(stereo_buf.iter().step_by(2).copied());
                    continue;
                }
                mono_stream.extend(stereo_buf.iter().step_by(2).copied());
            }

            // Check continuity and bounds across full stream (including stereo f32 callback output).
            let mut prev = 0.0_f32;
            let mut max_abs = 0.0_f32;
            for (idx, &y) in mono_stream.iter().enumerate() {
                assert!(y.is_finite() && y.abs() <= 1.0, "clipped at {idx}: {y}");
                max_abs = max_abs.max(y.abs());
                let step = (y - prev).abs();
                assert!(
                    step < 0.045,
                    "click/discontinuity at rate={out_rate_hz} idx={idx}: step={step}"
                );
                prev = y;
            }
            assert!(max_abs > 0.04 && max_abs < 0.25);

            // Verify zero mid-note dropouts during MinimalDroplet's first chime body (after warmup).
            let first_nonzero = mono_stream
                .iter()
                .position(|&s| s.abs() > 0.003)
                .expect("expected active chime samples");
            let body_len = ((10_000_u64 * (out_rate_hz as u64)) / 48_000) as usize;
            let active_body = &mono_stream[first_nonzero..first_nonzero + body_len];
            for (w_idx, win) in active_body.as_chunks::<64>().0.iter().enumerate() {
                let win_peak = win.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
                assert!(
                    win_peak > 0.002,
                    "detected zero-hole dropout in MinimalDroplet body at rate={out_rate_hz} win={w_idx}"
                );
            }

            // 2. Active voice + simultaneous SpeakerTest + DTMF '5' on warm stream.
            voice_active.store(true, Ordering::Release);
            let voice_phase_step = 2.0 * std::f32::consts::PI * 220.0 / 48_000.0;
            let mut voice_phase = 0.0_f32;
            let mut fade_pos = 0usize;
            let mut push_voice_960 = |tx: &mut Producer<i16>| {
                let mut chunk = [0i16; 960];
                for s in &mut chunk {
                    *s = (voice_phase.sin() * 14_000.0) as i16;
                    voice_phase += voice_phase_step;
                }
                apply_speaker_gain_and_onset_fade(&mut chunk, 256, &mut fade_pos);
                push_producer(tx, &chunk);
            };
            for _ in 0..4 {
                push_voice_960(&mut voice_tx);
            }
            tone_cmd_tx.push(ToneCommand::StartSpeakerTest).unwrap();
            let mut mixed_mono = Vec::new();
            for cb in 0..35 {
                while VOICE_OUT_RING_CAPACITY.saturating_sub(voice_tx.slots()) < 4_800 {
                    push_voice_960(&mut voice_tx);
                }
                if cb == 6 {
                    tone_cmd_tx.push(ToneCommand::StartDtmf('5')).unwrap();
                }
                fill_output_slice_f32(&mut stereo_buf, 2, &mut mixer);
                mixed_mono.extend(stereo_buf.iter().step_by(2).copied());
            }
            let mut prev_m = 0.0_f32;
            for (idx, &y) in mixed_mono.iter().enumerate() {
                assert!(y.is_finite() && y.abs() <= 1.0);
                let step = (y - prev_m).abs();
                assert!(
                    step < 0.06,
                    "voice+tone discontinuity at rate={out_rate_hz} idx={idx}: step={step}"
                );
                prev_m = y;
            }
        }
    }

    #[test]
    fn consumer_lindley_gate_prevents_cold_start_underruns_across_burst_sizes() {
        for (cb0_frames, period_frames) in [(1_920usize, 512usize), (4_800usize, 2_048usize)] {
            let (mut voice_tx, voice_rx) = RingBuffer::new(VOICE_OUT_RING_CAPACITY);
            let voice_active = Arc::new(AtomicBool::new(true));
            let voice_epoch = Arc::new(AtomicU32::new(1));
            let observed_period_48k = Arc::new(AtomicU32::new(480));
            let (_tone_tx, tone_rx) = RingBuffer::new(TONE_CMD_RING_CAPACITY);
            let tone_playing = Arc::new(AtomicBool::new(false));
            let alert_gain_q1000 = Arc::new(AtomicU16::new(1_000));

            let mut mixer = OutputMixerState::new(
                48_000,
                voice_rx,
                Arc::clone(&voice_active),
                Arc::clone(&voice_epoch),
                Arc::clone(&observed_period_48k),
                tone_rx,
                tone_playing,
                alert_gain_q1000,
                OUTPUT_STREAM_WARMUP_SAMPLES,
            );

            let omega = 2.0 * std::f64::consts::PI * 1004.0 / 48_000.0;
            let mut sample_idx = 0usize;
            let mut fade_pos = 0usize;
            let mut push_rtp_20ms = |tx: &mut Producer<i16>| {
                let mut pkt = [0i16; 960];
                for s in &mut pkt {
                    // Start at non-zero phase (pi/3) just like remote Asterisk Milliwatt!
                    *s = (((omega * (sample_idx as f64) + std::f64::consts::FRAC_PI_3).sin())
                        * 14_000.0) as i16;
                    sample_idx += 1;
                }
                apply_speaker_gain_and_onset_fade(&mut pkt, 256, &mut fade_pos);
                push_producer(tx, &pkt);
            };

            // Simulate Call #1 cold-open where 1 RTP packet (960 samples) arrived BEFORE cb[00]!
            // cb[00] requests the full ALSA buffer (`cb0_frames` = 1920 or 4800), which MUST NOT
            // prematurely swallow those 960 samples.
            push_rtp_20ms(&mut voice_tx);
            let mut cb0_buf = vec![0i16; cb0_frames];
            fill_output_slice_i16(&mut cb0_buf, 1, &mut mixer);
            assert!(cb0_buf.iter().all(|&s| s == 0));

            let mut rendered = Vec::new();
            let mut rtp_accum_frames = 0usize;
            let mut period_buf = vec![0i16; period_frames];
            for _ in 0..80 {
                // Simulate slight PipeWire cold-start DLL fast-drain (960 RTP samples per 964 consumed)
                // plus discrete 20 ms RTP arrival boundaries.
                rtp_accum_frames += period_frames;
                while rtp_accum_frames >= 964 {
                    rtp_accum_frames -= 964;
                    push_rtp_20ms(&mut voice_tx);
                }
                fill_output_slice_i16(&mut period_buf, 1, &mut mixer);
                rendered.extend_from_slice(&period_buf);
            }

            assert_eq!(
                observed_period_48k.load(Ordering::Relaxed) as usize,
                period_frames
            );
            let onset = rendered
                .iter()
                .position(|&s| s != 0)
                .expect("expected tone onset");
            // Zero clicks or mid-tone underruns from the very first sample through the end!
            let mut prev = 0i32;
            for (i, &s) in rendered[onset..].iter().enumerate() {
                let step = (i32::from(s) - prev).abs();
                assert!(
                    step <= 2_200,
                    "discontinuity at burst=({cb0_frames},{period_frames}) idx={i}: prev={prev} cur={s} step={step}"
                );
                prev = i32::from(s);
            }
        }
    }
}
