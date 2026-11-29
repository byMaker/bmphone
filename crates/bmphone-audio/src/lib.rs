//! MODULE_CONTRACT: Canonical `48 000 Hz` single-focus audio router (`SingleFocusAudioHub`), `bmsip_engine::AudioPort` per-account bridge (`EngineAudioBridge`), and lock-free `VoiceVisSnapshot` telemetry for the 4 dot-array voice visualizers.
//! INVARIANTS: `#![forbid(unsafe_code)]`; internal framing operates at `48 000 Hz` mono (`960` samples per `20 ms` `AudioPort` frame = `2 x 480`-sample `10 ms` `AEC3` sub-blocks); at most one `(account_id, call_id)` owns hardware capture/playback focus at any instant.
//! SAFETY_AND_RT: Lock-free atomic focus/mute/telemetry primitives; real-time callback paths strictly forbid heap allocations, mutexes, syscalls, panics, and logging.

#![forbid(unsafe_code)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/byMaker/bmphone/master/assets/logo.svg",
    html_favicon_url = "https://raw.githubusercontent.com/byMaker/bmphone/master/assets/logo.svg"
)]

pub mod aec3;
pub mod aec_backends;
pub mod aec_dump;
pub mod engine;
pub mod resample;
pub mod ringtone_decoder;
pub mod router;
pub mod telemetry;
pub mod tones;
pub mod voice_dsp;

pub use aec3::{Aec3Metrics, Aec3Pipeline, Aec3Tuning};
pub use aec_backends::{AecEngineKind, MultiBackendAec};
pub use aec_dump::{resolve_default_aec_dump_dir, AecDumpStatus, MAX_AEC_DUMP_SECONDS};
pub use engine::{
    is_system_default_alias, is_usable_audio_endpoint, is_usable_linux_device_name, AlertToneMode,
    AudioCallState, AudioDeviceItem, AudioDeviceList, AudioEngineSettings, AudioRuntime,
    MicTestPhase,
};
pub use resample::{DriftCompensator, LinearResampler};
pub use ringtone_decoder::{
    decode_custom_ringtone_bytes, decode_custom_ringtone_file, DecodedCustomRingtone,
    CUSTOM_RINGTONE_ID, SUPPORTED_RINGTONE_EXTENSIONS,
};
pub use router::{
    AudioFocusTarget, EngineAudioBridge, RealtimeAudioEndpoints, SingleFocusAudioHub,
    SPSC_RING_CAPACITY_SAMPLES,
};
pub use telemetry::{
    compute_frame_vis_metrics, SharedVoiceTelemetry, VoiceVisSnapshot, VIS_SPECTRUM_BANDS,
};
pub use tones::{dtmf_frequencies_hz, find_ringtone_preset, RingtonePreset, RINGTONE_PRESETS};
pub use voice_dsp::{DspLevel, RxVoiceNormalizer, TxVoiceProcessor};

/// Canonical internal voice processing sample rate (`48 000 Hz`).
pub const CANONICAL_SAMPLE_RATE_HZ: u32 = 48_000;

/// Samples per `20 ms` mono frame handed to `bmsip_engine::AudioPort` (`960` samples @ `48 kHz`).
pub const FRAME_SAMPLES_48KHZ_20MS: usize = 960;

/// Samples per `10 ms` mono `AEC3` sub-block (`480` samples @ `48 kHz`, two per `20 ms` frame).
pub const AEC3_SUBBLOCK_SAMPLES_10MS: usize = 480;
