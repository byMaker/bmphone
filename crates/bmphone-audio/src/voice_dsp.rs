//! MODULE_CONTRACT: Fullband `48 000 Hz` WebRTC voice conditioning stages (`DspLevel`, `TxVoiceProcessor` for post-AEC microphone `NoiseSuppression` + residual-echo-guarded `GainController2` auto-gain/limiter, and `RxVoiceNormalizer` for incoming speaker `GainController2` voice leveling/limiter).
//! INVARIANTS: `#![forbid(unsafe_code)]`; `MaxProcessingRate::Rate48kHz` preserves fullband `20 Hz..20 kHz` Opus fidelity; `TxVoiceProcessor` runs strictly AFTER `MultiBackendAec` (disabling duplicate HPF when AEC is active and clamping upward gain during far-end single-talk so residual echo is never boosted); `RxVoiceNormalizer` runs strictly BEFORE speaker gain and `AEC` render reference injection so `AEC` observes the exact speaker waveform.
//! SAFETY_AND_RT: Invoked exclusively on the dedicated `10 ms` DSP worker thread outside `cpal` real-time callbacks; mid-call level transitions update existing `AudioProcessing` instances in place via `apply_config` without dropping learned submodule state; `Off` is a zero-cost bit-exact bypass (`None`).

use sonora::config::{
    AdaptiveDigital, FixedDigital, GainController2, HighPassFilter, MaxProcessingRate,
    NoiseSuppression, NoiseSuppressionLevel, Pipeline,
};
use sonora::{AudioProcessing, Config as SonoraConfig, StreamConfig};

use crate::{AEC3_SUBBLOCK_SAMPLES_10MS, CANONICAL_SAMPLE_RATE_HZ};

/// Four-state processing intensity (`Off` + three calibrated strength presets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DspLevel {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

impl DspLevel {
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    #[inline]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    #[inline]
    pub const fn code(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
        }
    }

    pub const fn id_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

fn fullband_48k_pipeline() -> Pipeline {
    Pipeline {
        maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
        multi_channel_render: false,
        multi_channel_capture: false,
        ..Pipeline::default()
    }
}

fn tx_agc_params(level: DspLevel) -> Option<(AdaptiveDigital, f32)> {
    match level {
        DspLevel::Off => None,
        // Gentle / speakerphone-safe: mild +10 dB max lift, ultra-quiet -55 dBFS noise ceiling.
        DspLevel::Low => Some((
            AdaptiveDigital {
                headroom_db: 6.0,
                max_gain_db: 10.0,
                initial_gain_db: 3.0,
                max_gain_change_db_per_second: 5.0,
                max_output_noise_level_dbfs: -55.0,
            },
            10.0,
        )),
        // Balanced: standard headset / desktop USB microphone (+16 dB max lift, -52 dBFS noise ceiling).
        DspLevel::Medium => Some((
            AdaptiveDigital {
                headroom_db: 5.0,
                max_gain_db: 16.0,
                initial_gain_db: 5.0,
                max_gain_change_db_per_second: 6.0,
                max_output_noise_level_dbfs: -52.0,
            },
            16.0,
        )),
        // Boost: very quiet Linux ALSA/PipeWire laptop or distant mic (+24 dB max lift, -50 dBFS ceiling).
        DspLevel::High => Some((
            AdaptiveDigital {
                headroom_db: 4.5,
                max_gain_db: 24.0,
                initial_gain_db: 8.0,
                max_gain_change_db_per_second: 6.0,
                max_output_noise_level_dbfs: -50.0,
            },
            24.0,
        )),
    }
}

fn tx_ns_params(level: DspLevel) -> Option<NoiseSuppression> {
    let ns_lvl = match level {
        DspLevel::Off => return None,
        DspLevel::Low => NoiseSuppressionLevel::Low,
        DspLevel::Medium => NoiseSuppressionLevel::Moderate,
        DspLevel::High => NoiseSuppressionLevel::VeryHigh,
    };
    Some(NoiseSuppression {
        level: ns_lvl,
        analyze_linear_aec_output_when_available: false,
    })
}

fn build_tx_config(agc_level: DspLevel, ns_level: DspLevel, enable_hpf: bool) -> SonoraConfig {
    SonoraConfig {
        pipeline: fullband_48k_pipeline(),
        high_pass_filter: enable_hpf.then_some(HighPassFilter {
            apply_in_full_band: true,
        }),
        noise_suppression: tx_ns_params(ns_level),
        gain_controller2: tx_agc_params(agc_level).map(|(adaptive, _)| GainController2 {
            input_volume_controller: false,
            adaptive_digital: Some(adaptive),
            fixed_digital: FixedDigital { gain_db: 0.0 },
        }),
        ..SonoraConfig::default()
    }
}

fn rx_agc_params(level: DspLevel) -> Option<AdaptiveDigital> {
    match level {
        DspLevel::Off => None,
        // Peak limiter + soft lift (+10 dB max, -56 dBFS noise cap so G.711/PSTN line hiss stays silent).
        DspLevel::Low => Some(AdaptiveDigital {
            headroom_db: 6.0,
            max_gain_db: 10.0,
            initial_gain_db: 2.0,
            max_gain_change_db_per_second: 4.5,
            max_output_noise_level_dbfs: -56.0,
        }),
        // Balanced caller normalizer (+16 dB max, -53 dBFS noise cap).
        DspLevel::Medium => Some(AdaptiveDigital {
            headroom_db: 5.5,
            max_gain_db: 16.0,
            initial_gain_db: 4.0,
            max_gain_change_db_per_second: 5.5,
            max_output_noise_level_dbfs: -53.0,
        }),
        // Strong boost for very quiet remote mics (+22 dB max, -50 dBFS noise cap).
        DspLevel::High => Some(AdaptiveDigital {
            headroom_db: 4.5,
            max_gain_db: 22.0,
            initial_gain_db: 6.0,
            max_gain_change_db_per_second: 6.0,
            max_output_noise_level_dbfs: -50.0,
        }),
    }
}

fn build_rx_config(level: DspLevel) -> SonoraConfig {
    SonoraConfig {
        pipeline: fullband_48k_pipeline(),
        high_pass_filter: Some(HighPassFilter {
            apply_in_full_band: true,
        }),
        gain_controller2: rx_agc_params(level).map(|adaptive| GainController2 {
            input_volume_controller: false,
            adaptive_digital: Some(adaptive),
            fixed_digital: FixedDigital { gain_db: 0.0 },
        }),
        ..SonoraConfig::default()
    }
}

#[inline]
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db * 0.05)
}

#[inline]
fn block_rms(samples: &[i16; AEC3_SUBBLOCK_SAMPLES_10MS]) -> f32 {
    let mut sum_sq = 0.0_f64;
    for &s in samples {
        let f = f64::from(s);
        sum_sq += f * f;
    }
    ((sum_sq / (AEC3_SUBBLOCK_SAMPLES_10MS as f64)).sqrt()) as f32
}

#[inline]
fn compute_gain_delta_db_x10(in_rms: f32, out_rms: f32) -> i16 {
    // Below ~ -84 dBFS (~ 2 LSB), treat ratio as 0.0 dB rather than quantizing LSB noise.
    if in_rms < 2.0 || out_rms < 0.5 {
        return 0;
    }
    let db = 20.0 * (out_rms / in_rms).log10();
    (db.clamp(-60.0, 60.0) * 10.0).round() as i16
}

/// Post-AEC `48 kHz` microphone voice conditioner (`NoiseSuppression` + residual-echo-guarded `GainController2` + limiter).
pub struct TxVoiceProcessor {
    agc_level: DspLevel,
    ns_level: DspLevel,
    enable_hpf: bool,
    max_gain_cap_db: f32,
    echo_guard_cap_db: f32,
    near_release_hold: u8,
    apm: Option<AudioProcessing>,
}

impl Default for TxVoiceProcessor {
    fn default() -> Self {
        Self::new(DspLevel::Off, DspLevel::Off, true)
    }
}

impl TxVoiceProcessor {
    pub fn new(agc_level: DspLevel, ns_level: DspLevel, enable_hpf: bool) -> Self {
        let max_gain_cap_db = tx_agc_params(agc_level).map_or(0.0, |(_, m)| m + 2.0);
        let apm = if agc_level.is_active() || ns_level.is_active() {
            let stream_cfg = StreamConfig::new(CANONICAL_SAMPLE_RATE_HZ, 1);
            let cfg = build_tx_config(agc_level, ns_level, enable_hpf);
            Some(
                AudioProcessing::builder()
                    .config(cfg)
                    .capture_config(stream_cfg)
                    .render_config(stream_cfg)
                    .build(),
            )
        } else {
            None
        };
        Self {
            agc_level,
            ns_level,
            enable_hpf,
            max_gain_cap_db,
            echo_guard_cap_db: max_gain_cap_db,
            near_release_hold: 0,
            apm,
        }
    }

    pub fn is_active(&self) -> bool {
        self.apm.is_some()
    }

    pub fn agc_level(&self) -> DspLevel {
        self.agc_level
    }

    pub fn ns_level(&self) -> DspLevel {
        self.ns_level
    }

    /// Updates active levels and HPF flag in place via `AudioProcessing::apply_config` so unchanged submodules preserve state.
    pub fn set_mode(&mut self, agc_level: DspLevel, ns_level: DspLevel, enable_hpf: bool) {
        if self.agc_level == agc_level && self.ns_level == ns_level && self.enable_hpf == enable_hpf
        {
            return;
        }
        self.agc_level = agc_level;
        self.ns_level = ns_level;
        self.enable_hpf = enable_hpf;
        self.max_gain_cap_db = tx_agc_params(agc_level).map_or(0.0, |(_, m)| m + 2.0);
        self.echo_guard_cap_db = self.echo_guard_cap_db.clamp(0.0, self.max_gain_cap_db);

        if !agc_level.is_active() && !ns_level.is_active() {
            self.apm = None;
            return;
        }

        let cfg = build_tx_config(agc_level, ns_level, enable_hpf);
        if let Some(ref mut apm) = self.apm {
            apm.apply_config(cfg);
        } else {
            let stream_cfg = StreamConfig::new(CANONICAL_SAMPLE_RATE_HZ, 1);
            self.echo_guard_cap_db = self.max_gain_cap_db;
            self.near_release_hold = 0;
            self.apm = Some(
                AudioProcessing::builder()
                    .config(cfg)
                    .capture_config(stream_cfg)
                    .render_config(stream_cfg)
                    .build(),
            );
        }
    }

    /// Resets internal VAD, noise estimator, and adaptive digital gain history between calls.
    pub fn reset(&mut self) {
        if self.apm.is_some() {
            *self = Self::new(self.agc_level, self.ns_level, self.enable_hpf);
        }
    }

    /// Processes one `10 ms` (`480`-sample @ `48 kHz`) post-AEC microphone sub-block in place,
    /// returning the measured effective frame gain delta in `0.1 dB` units (`tx_gain_db_x10`).
    ///
    /// When `far_echo_guard` is `true` (AEC active + far-end speaker active + near-end silent),
    /// smooths an upward gain ceiling down to `+2.0 dB` (`1.26x`) so residual echo after AEC
    /// is never amplified into audible echo, releasing smoothly on double-talk/near-end speech.
    pub fn process_10ms(
        &mut self,
        block_48k: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS],
        far_echo_guard: bool,
    ) -> i16 {
        let Some(ref mut apm) = self.apm else {
            return 0;
        };
        let src = *block_48k;
        let in_rms = block_rms(&src);
        let _ = apm.process_capture_i16(&src, block_48k);

        if self.agc_level.is_active() {
            // dB-domain residual-echo guard:
            // - On far-end echo frames (`far_echo_guard = true`), clamp upward boost down to +1.0 dB at -4.5 dB / 10 ms.
            // - Require 4 consecutive near-end frames (40 ms) before releasing upward at +0.35 dB / 10 ms (+35 dB/s).
            const ECHO_GUARD_CEILING_DB: f32 = 1.0;
            if far_echo_guard {
                self.near_release_hold = 0;
                self.echo_guard_cap_db = (self.echo_guard_cap_db - 4.5).max(ECHO_GUARD_CEILING_DB);
            } else if self.near_release_hold < 4 {
                self.near_release_hold += 1;
            } else {
                self.echo_guard_cap_db = (self.echo_guard_cap_db + 0.35).min(self.max_gain_cap_db);
            }

            let linear_cap = db_to_linear(self.echo_guard_cap_db);
            let out_rms = block_rms(block_48k);
            let allowed_rms = in_rms.max(4.0) * linear_cap;
            if out_rms > allowed_rms && out_rms > 1.0 {
                let scale = allowed_rms / out_rms;
                for s in block_48k.iter_mut() {
                    *s = ((*s as f32) * scale).round().clamp(-32_768.0, 32_767.0) as i16;
                }
                return compute_gain_delta_db_x10(in_rms, allowed_rms);
            }
            return compute_gain_delta_db_x10(in_rms, out_rms);
        }

        let out_rms = block_rms(block_48k);
        compute_gain_delta_db_x10(in_rms, out_rms)
    }
}

/// Pre-render `48 kHz` incoming caller voice normalizer (`GainController2` + fullband HPF + brickwall peak limiter).
pub struct RxVoiceNormalizer {
    level: DspLevel,
    apm: Option<AudioProcessing>,
}

impl Default for RxVoiceNormalizer {
    fn default() -> Self {
        Self::new(DspLevel::Off)
    }
}

impl RxVoiceNormalizer {
    pub fn new(level: DspLevel) -> Self {
        let apm = if level.is_active() {
            let stream_cfg = StreamConfig::new(CANONICAL_SAMPLE_RATE_HZ, 1);
            let mut instance = AudioProcessing::builder()
                .config(build_rx_config(level))
                .capture_config(stream_cfg)
                .render_config(stream_cfg)
                .build();
            prime_dtx_noise_floor(&mut instance);
            Some(instance)
        } else {
            None
        };
        Self { level, apm }
    }

    pub fn level(&self) -> DspLevel {
        self.level
    }

    pub fn is_active(&self) -> bool {
        self.apm.is_some()
    }

    /// Updates incoming voice normalization intensity in place via `apply_config` when already active.
    pub fn set_level(&mut self, level: DspLevel) {
        if self.level == level {
            return;
        }
        self.level = level;
        if !level.is_active() {
            self.apm = None;
            return;
        }
        let cfg = build_rx_config(level);
        if let Some(ref mut apm) = self.apm {
            apm.apply_config(cfg);
            prime_dtx_noise_floor(apm);
        } else {
            let stream_cfg = StreamConfig::new(CANONICAL_SAMPLE_RATE_HZ, 1);
            let mut instance = AudioProcessing::builder()
                .config(cfg)
                .capture_config(stream_cfg)
                .render_config(stream_cfg)
                .build();
            prime_dtx_noise_floor(&mut instance);
            self.apm = Some(instance);
        }
    }

    /// Resets adaptive digital gain and limiter state between calls.
    pub fn reset(&mut self) {
        if self.apm.is_some() {
            *self = Self::new(self.level);
        }
    }

    /// Normalizes one `10 ms` (`480`-sample @ `48 kHz`) incoming speaker sub-block prior to speaker gain and `AEC` render feed,
    /// returning the effective frame gain delta in `0.1 dB` units (`rx_gain_db_x10`).
    pub fn process_10ms(&mut self, block_48k: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS]) -> i16 {
        let Some(ref mut apm) = self.apm else {
            return 0;
        };
        let src = *block_48k;
        let in_rms = block_rms(&src);
        let _ = apm.process_capture_i16(&src, block_48k);
        let out_rms = block_rms(block_48k);
        compute_gain_delta_db_x10(in_rms, out_rms)
    }
}

/// Seeds `NoiseLevelEstimator` with one `-78 dBFS` (`+/- 4 LSB`) quiet baseline frame so digital-zero
/// PBX IVR / DTX streams (whose `0`-energy pauses fall below WebRTC's `-84 dBFS` mute threshold) do not
/// latch `noise_energy` onto the caller's first spoken syllable.
fn prime_dtx_noise_floor(apm: &mut AudioProcessing) {
    let mut dither = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
    let mut sink = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
    for (i, s) in dither.iter_mut().enumerate() {
        *s = if i & 1 == 0 { 4 } else { -4 };
    }
    let _ = apm.process_capture_i16(&dither, &mut sink);
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    fn rms_dbfs(samples: &[i16]) -> f32 {
        if samples.is_empty() {
            return -100.0;
        }
        let sum_sq: f64 = samples
            .iter()
            .map(|&s| {
                let v = f64::from(s) / 32_768.0;
                v * v
            })
            .sum();
        let rms = (sum_sq / (samples.len() as f64)).sqrt();
        if rms <= 1e-7 {
            -100.0
        } else {
            (20.0 * rms.log10()) as f32
        }
    }

    fn synth_cadenced_speech_block(
        block_idx: usize,
        peak_amp: f32,
    ) -> ([i16; AEC3_SUBBLOCK_SAMPLES_10MS], bool) {
        let in_word = (block_idx % 80) < 65;
        let mut out = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
        if !in_word {
            for (k, dst) in out.iter_mut().enumerate() {
                let n = (((block_idx * 480 + k) * 1_103_515_245 + 12_345) >> 16) & 0xFF;
                *dst = ((n as i16) - 128) / 14; // ~ -73 dBFS realistic thermal mic floor (> 2 LSB mute gate)
            }
            return (out, false);
        }
        let base_sample = block_idx * AEC3_SUBBLOCK_SAMPLES_10MS;
        let sr = CANONICAL_SAMPLE_RATE_HZ as f32;
        for (k, dst) in out.iter_mut().enumerate() {
            let t = ((base_sample + k) as f32) / sr;
            let env = 0.65 + 0.35 * (TAU * 4.0 * t).sin();
            let raw = 0.45 * (TAU * 180.0 * t).sin()
                + 0.30 * (TAU * 360.0 * t).sin()
                + 0.15 * (TAU * 540.0 * t).sin()
                + 0.10 * (TAU * 900.0 * t).sin();
            *dst = (env * raw * peak_amp).round().clamp(-32_768.0, 32_767.0) as i16;
        }
        (out, true)
    }

    #[test]
    fn bypass_when_off_is_bit_exact() {
        let mut tx = TxVoiceProcessor::new(DspLevel::Off, DspLevel::Off, true);
        let mut rx = RxVoiceNormalizer::new(DspLevel::Off);
        assert!(!tx.is_active());
        assert!(!rx.is_active());

        let (orig, _) = synth_cadenced_speech_block(3, 4_000.0);
        let mut blk_tx = orig;
        let mut blk_rx = orig;
        assert_eq!(tx.process_10ms(&mut blk_tx, false), 0);
        assert_eq!(rx.process_10ms(&mut blk_rx), 0);
        assert_eq!(blk_tx, orig);
        assert_eq!(blk_rx, orig);
    }

    #[test]
    fn tx_agc_three_levels_order_gain_monotonically_without_pumping_silence() {
        let mut gains_db = Vec::new();
        for level in [DspLevel::Low, DspLevel::Medium, DspLevel::High] {
            let mut tx = TxVoiceProcessor::new(level, DspLevel::Off, true);
            let mut in_speech = Vec::new();
            let mut out_speech = Vec::new();
            let mut out_silence = Vec::new();
            for b in 0..360usize {
                let (orig, is_word) = synth_cadenced_speech_block(b, 420.0); // ~ -49 dBFS quiet mic
                let mut blk = orig;
                let _ = tx.process_10ms(&mut blk, false);
                if b >= 240 {
                    if is_word {
                        in_speech.extend_from_slice(&orig);
                        out_speech.extend_from_slice(&blk);
                    } else {
                        out_silence.extend_from_slice(&blk);
                    }
                }
            }
            let silence_db = rms_dbfs(&out_silence);
            assert!(
                silence_db < -50.0,
                "{level:?}: silence floor pumped to {silence_db:.1} dBFS"
            );
            gains_db.push(rms_dbfs(&out_speech) - rms_dbfs(&in_speech));
        }

        assert!(
            gains_db[0] >= 6.0
                && gains_db[1] > gains_db[0] + 2.0
                && gains_db[2] > gains_db[1] + 2.0,
            "expected Low < Medium < High monotonic TX AGC boost on quiet mic, got {gains_db:?}"
        );
    }

    #[test]
    fn tx_echo_guard_prevents_residual_echo_amplification_during_far_single_talk() {
        let mut tx = TxVoiceProcessor::new(DspLevel::High, DspLevel::Off, false);

        // 1. Far-end single-talk: -46 dBFS speech-like residual echo leaking past AEC with `far_echo_guard = true`.
        let mut leak_in = Vec::new();
        let mut leak_out = Vec::new();
        for b in 0..240usize {
            let (orig, is_word) = synth_cadenced_speech_block(b, 550.0);
            let mut blk = orig;
            let _ = tx.process_10ms(&mut blk, true);
            if b >= 80 && is_word {
                leak_in.extend_from_slice(&orig);
                leak_out.extend_from_slice(&blk);
            }
        }
        let echo_boost_db = rms_dbfs(&leak_out) - rms_dbfs(&leak_in);
        assert!(
            echo_boost_db <= 2.5,
            "echo guard must cap residual echo boost <= +2.5 dB during far-end single-talk, got +{echo_boost_db:.2} dB"
        );

        // 2. Near-end starts talking (`far_echo_guard = false`): gain smoothly releases to boost quiet speech.
        let mut near_in = Vec::new();
        let mut near_out = Vec::new();
        for b in 240..480usize {
            let (orig, is_word) = synth_cadenced_speech_block(b, 550.0);
            let mut blk = orig;
            let _ = tx.process_10ms(&mut blk, false);
            if b >= 360 && is_word {
                near_in.extend_from_slice(&orig);
                near_out.extend_from_slice(&blk);
            }
        }
        let near_boost_db = rms_dbfs(&near_out) - rms_dbfs(&near_in);
        assert!(
            near_boost_db >= 12.0,
            "expected near-end speech boost >= +12 dB once echo guard releases, got +{near_boost_db:.2} dB"
        );
    }

    #[test]
    fn tx_ns_levels_and_apply_config_switch_cleanly_on_whine() {
        let mut tx = TxVoiceProcessor::new(DspLevel::Off, DspLevel::Low, true);
        let sr = CANONICAL_SAMPLE_RATE_HZ as f32;
        let mut attenuations = Vec::new();

        for level in [DspLevel::Low, DspLevel::Medium, DspLevel::High] {
            tx.set_mode(DspLevel::Off, level, true);
            let mut raw_tail = Vec::new();
            let mut ns_tail = Vec::new();
            for b in 0..180usize {
                let mut blk = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
                let base = b * AEC3_SUBBLOCK_SAMPLES_10MS;
                for (k, dst) in blk.iter_mut().enumerate() {
                    let t = ((base + k) as f32) / sr;
                    let whine = 520.0 * (TAU * 8_000.0 * t).sin();
                    let hiss =
                        ((((base + k) * 1_664_525 + 1_013_904_223) >> 16) as i16 % 90) as f32;
                    *dst = (whine + hiss).round() as i16;
                }
                let orig = blk;
                let _ = tx.process_10ms(&mut blk, false);
                if b >= 110 {
                    raw_tail.extend_from_slice(&orig);
                    ns_tail.extend_from_slice(&blk);
                }
            }
            attenuations.push(rms_dbfs(&raw_tail) - rms_dbfs(&ns_tail));
        }

        assert!(
            attenuations[0] >= 6.0
                && attenuations[1] > attenuations[0] + 0.8
                && attenuations[2] > attenuations[1] + 0.8,
            "expected Low < Medium < High stationary whine/hiss attenuation, got {attenuations:?}"
        );
    }

    #[test]
    fn rx_normalizer_levels_quiet_caller_with_low_hiss_floor_and_limits_slams() {
        let mut rx = RxVoiceNormalizer::new(DspLevel::Medium);
        let mut quiet_in = Vec::new();
        let mut quiet_out = Vec::new();
        let mut pause_out = Vec::new();
        for b in 0..320usize {
            let (orig, is_word) = synth_cadenced_speech_block(b, 650.0);
            let mut blk = orig;
            let _ = rx.process_10ms(&mut blk);
            if b >= 180 {
                if is_word {
                    quiet_in.extend_from_slice(&orig);
                    quiet_out.extend_from_slice(&blk);
                } else if (b % 80) >= 68 {
                    pause_out.extend_from_slice(&blk);
                }
            }
        }
        assert!(
            rms_dbfs(&quiet_out) - rms_dbfs(&quiet_in) >= 8.0,
            "expected RX Medium normalizer to lift quiet caller by >= 8 dB"
        );
        assert!(
            rms_dbfs(&pause_out) < -52.0,
            "expected RX pause hiss floor below -52 dBFS"
        );

        rx.set_level(DspLevel::Low);
        let mut loud_out = Vec::new();
        for b in 0..40usize {
            let (mut loud, _) = synth_cadenced_speech_block(b, 30_500.0);
            let _ = rx.process_10ms(&mut loud);
            if b >= 10 {
                loud_out.extend_from_slice(&loud);
            }
        }
        assert!(
            rms_dbfs(&loud_out) < -3.0,
            "expected RX limiter to clamp loud transients below -3 dBFS RMS"
        );
    }
}
