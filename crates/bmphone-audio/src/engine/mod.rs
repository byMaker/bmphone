//! MODULE_CONTRACT: On-demand `48 000 Hz` `cpal` audio I/O runtime (`AudioRuntime`), shared lock-free telemetry state (`SharedAudioState`), and submodule facade (`devices`, `streams`, `worker`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; hardware `cpal` streams open strictly on demand; real-time callback code is isolated in `streams.rs`.
//! SAFETY_AND_RT: Non-blocking `mpsc` control commands and `Relaxed`/`AcqRel` atomic status reads; clean worker join on `shutdown`/`Drop`.

mod devices;
mod streams;
mod worker;

pub use devices::{is_system_default_alias, is_usable_audio_endpoint, is_usable_linux_device_name};

use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::aec3::Aec3Metrics;
use crate::aec_backends::AecEngineKind;
use crate::aec_dump::{resolve_default_aec_dump_dir, AecDumpStatus, SharedAecDumpState};
use crate::router::SingleFocusAudioHub;
use crate::tones::RINGTONE_PRESETS;
use crate::voice_dsp::DspLevel;
use crate::CANONICAL_SAMPLE_RATE_HZ;

use worker::run_dsp_worker;

pub(super) const DSP_TICK: Duration = Duration::from_millis(10);
pub(super) const HW_IN_RING_CAPACITY: usize = 16_384;
pub(super) const VOICE_OUT_RING_CAPACITY: usize = 9_600; // 200 ms @ 48 kHz lock-free SPSC capacity
pub(super) const CAPTURE_STAGE_MAX_SAMPLES: usize = 3_840; // 80 ms cap before trimming latency
pub(super) const CAPTURE_STAGE_TRIM_TO: usize = 960; // 20 ms
pub(super) const PREFERRED_HW_BUFFER_MS: u32 = 40; // 1 920 frames @ 48 kHz (4 x 480-frame 10 ms periods)
pub(super) const VOICE_POST_CALLBACK_CUSHION_SAMPLES: usize = 1_920; // 40 ms (2 x 20 ms RTP frames) Lindley cushion
pub(super) const VOICE_ONSET_FADE_SAMPLES: usize = 64; // 1.33 ms smooth ramp on first non-zero RTP sample
pub(super) const OUTPUT_STREAM_WARMUP_SAMPLES: u32 = 960; // 20 ms cold-open settle before advancing tones
pub(super) const TONE_CMD_RING_CAPACITY: usize = 32;
pub(super) const TONE_HOLD_GUARD_TICKS: u16 = 25; // 250 ms until RT callback sets `tone_playing`
pub(super) const IDLE_CLOSE_HYSTERESIS_TICKS: u16 = 60; // 600 ms
pub(super) const REOPEN_BACKOFF_TICKS: u16 = 50; // 500 ms on broken/unplugged device
pub(super) const STREAM_BUILD_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MIC_TEST_DURATION_SAMPLES: usize = CANONICAL_SAMPLE_RATE_HZ as usize * 3; // 3.0s @ 48 kHz

/// Selectable audio capture or playback endpoint with a stable backend identifier and human-readable UI label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceItem {
    /// Backend identifier persisted in `AudioPreferences` (e.g. PipeWire/PulseAudio node name or ALSA PCM ID).
    pub id: String,
    /// Human-readable device description displayed in `Settings -> Audio`.
    pub label: String,
}

/// Available Linux audio capture and playback endpoints (virtual ALSA noise plugins and `.monitor` loopbacks filtered).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioDeviceList {
    pub inputs: Vec<AudioDeviceItem>,
    pub outputs: Vec<AudioDeviceItem>,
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
    pub custom_ringtone_pcm: Option<Arc<[i16]>>,
    pub aec3_enabled: bool,
    pub aec_engine: AecEngineKind,
    pub mic_gain_db: f32,
    pub speaker_gain_db: f32,
    pub mic_agc: DspLevel,
    pub mic_noise_suppression: DspLevel,
    pub speaker_agc: DspLevel,
}

impl Default for AudioEngineSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            ringtone_id: RINGTONE_PRESETS[0].id.to_string(),
            custom_ringtone_pcm: None,
            aec3_enabled: true,
            aec_engine: AecEngineKind::Sonora,
            mic_gain_db: 0.0,
            speaker_gain_db: 0.0,
            mic_agc: DspLevel::Off,
            mic_noise_suppression: DspLevel::Medium,
            speaker_agc: DspLevel::Off,
        }
    }
}

/// Call-audio state pushed every tick from `PhoneController`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioCallState {
    pub voice_active: bool,
    pub alert_tone: AlertToneMode,
}

pub(super) enum RuntimeCommand {
    ApplySettings(AudioEngineSettings),
    SetCallState(AudioCallState),
    SetMonitorActive(bool),
    RefreshDevices,
    StartMicEchoTest,
    PlaySpeakerTest,
    PreviewRingtone(String),
    StopPreviewTone,
    PlayDtmfTone(char),
    PlayCallConnectTone,
    PlayCallEndTone,
    SetAecDumpAuto(bool),
    StartAecDump,
    StopAndSaveAecDump,
    Shutdown,
}

pub(super) struct SharedAudioState {
    pub(super) mic_vu_q10000: AtomicU16,
    pub(super) mic_test_phase_tag: AtomicU8,
    pub(super) mic_test_remaining_ms: AtomicU16,
    pub(super) tone_playing: AtomicBool,
    pub(super) ringtone_preview_playing: AtomicBool,
    pub(super) aec_delay_ms: AtomicU16,
    pub(super) aec_erle_db_x10: AtomicU16,
    pub(super) aec_drift_adjustments: AtomicU32,
    pub(super) devices: Mutex<Arc<AudioDeviceList>>,
    pub(super) aec_dump: Arc<SharedAecDumpState>,
}

impl Default for SharedAudioState {
    fn default() -> Self {
        let fallback = std::env::temp_dir().join("bmphone-aec-dump");
        let dump_dir = resolve_default_aec_dump_dir(&fallback);
        Self {
            mic_vu_q10000: AtomicU16::new(0),
            mic_test_phase_tag: AtomicU8::new(0),
            mic_test_remaining_ms: AtomicU16::new(0),
            tone_playing: AtomicBool::new(false),
            ringtone_preview_playing: AtomicBool::new(false),
            aec_delay_ms: AtomicU16::new(0),
            aec_erle_db_x10: AtomicU16::new(0),
            aec_drift_adjustments: AtomicU32::new(0),
            devices: Mutex::new(Arc::new(AudioDeviceList::default())),
            aec_dump: Arc::new(SharedAecDumpState::new(dump_dir)),
        }
    }
}

impl SharedAudioState {
    pub(super) fn set_mic_vu(&self, level: f32) {
        let clamped = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.mic_vu_q10000
            .store((clamped * 10_000.0).round() as u16, Ordering::Relaxed);
    }

    pub(super) fn mic_vu(&self) -> f32 {
        (self.mic_vu_q10000.load(Ordering::Relaxed).min(10_000) as f32) / 10_000.0
    }

    pub(super) fn set_mic_test_phase(&self, phase: MicTestPhase) {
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

    pub(super) fn mic_test_phase(&self) -> MicTestPhase {
        let rem = self.mic_test_remaining_ms.load(Ordering::Relaxed);
        match self.mic_test_phase_tag.load(Ordering::Relaxed) {
            1 => MicTestPhase::Recording { remaining_ms: rem },
            2 => MicTestPhase::PlayingBack { remaining_ms: rem },
            _ => MicTestPhase::Idle,
        }
    }

    pub(super) fn set_aec_metrics(&self, metrics: Aec3Metrics) {
        self.aec_delay_ms.store(metrics.delay_ms, Ordering::Relaxed);
        self.aec_erle_db_x10
            .store(metrics.erle_db_x10, Ordering::Relaxed);
        self.aec_drift_adjustments
            .store(metrics.drift_adjustments, Ordering::Relaxed);
    }

    pub(super) fn aec_metrics(&self) -> Aec3Metrics {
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

    pub fn stop_tone_preview(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::StopPreviewTone);
    }

    pub fn is_tone_playing(&self) -> bool {
        self.shared.tone_playing.load(Ordering::Relaxed)
    }

    pub fn is_ringtone_preview_playing(&self) -> bool {
        self.shared.ringtone_preview_playing.load(Ordering::Relaxed)
    }

    pub fn play_dtmf_tone(&self, digit: char) {
        let _ = self.cmd_tx.send(RuntimeCommand::PlayDtmfTone(digit));
    }

    pub fn play_call_connect_tone(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::PlayCallConnectTone);
    }

    pub fn play_call_end_tone(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::PlayCallEndTone);
    }

    pub fn set_aec_dump_auto(&self, enabled: bool) {
        self.shared.aec_dump.set_auto_record(enabled);
        let _ = self.cmd_tx.send(RuntimeCommand::SetAecDumpAuto(enabled));
    }

    pub fn start_aec_dump(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::StartAecDump);
    }

    pub fn stop_and_save_aec_dump(&self) {
        let _ = self.cmd_tx.send(RuntimeCommand::StopAndSaveAecDump);
    }

    pub fn aec_dump_status(&self) -> AecDumpStatus {
        self.shared.aec_dump.snapshot()
    }

    pub fn devices_arc(&self) -> Arc<AudioDeviceList> {
        Arc::clone(
            &self
                .shared
                .devices
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    pub fn devices(&self) -> AudioDeviceList {
        (*self.devices_arc()).clone()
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
