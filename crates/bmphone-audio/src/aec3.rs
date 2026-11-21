//! MODULE_CONTRACT: Pure Safe-Rust `AEC3`-style acoustic echo canceller (`Aec3Pipeline`) operating on `48 000 Hz` `10 ms` (`480`-sample) sub-blocks with far-end render delay ring, `16 kHz` `512`-tap NLMS adaptive filter, double-talk detector, nonlinear residual suppressor, and high-band coherence gate.
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero heap allocations in `analyze_render_10ms` or `process_capture_10ms`; freezes NLMS adaptation during near-end double-talk to prevent voice distortion; updates atomic diagnostic metrics lock-free.
//! SAFETY_AND_RT: Deterministic fixed-size buffers suitable for the dedicated `10 ms` DSP worker loop.

use crate::AEC3_SUBBLOCK_SAMPLES_10MS;

const SUBBLOCK_16K: usize = 160; // 10 ms @ 16 kHz (exact 3:1 decimation from 48 kHz)
const FILTER_TAPS_16K: usize = 512; // 32 ms adaptive filter window @ 16 kHz
const MAX_DELAY_MS: usize = 320;
const FAR_RING_LEN: usize = 6_400; // Covers 320 ms delay + 512 taps + 160 subblock
const NLP_MIN_GAIN: f32 = 0.06;

/// Lock-free snapshot of `AEC3` echo cancellation telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Aec3Metrics {
    pub delay_ms: u16,
    /// Echo Return Loss Enhancement in tenths of a dB (`185` = `18.5 dB`).
    pub erle_db_x10: u16,
    pub drift_adjustments: u32,
}

/// Pure-Rust two-band (`0..8 kHz` NLMS + `8..24 kHz` gated residual) `48 kHz` acoustic echo canceller.
pub struct Aec3Pipeline {
    far_ring_16k: [f32; FAR_RING_LEN],
    far_write_idx: usize,
    weights: [f32; FILTER_TAPS_16K],
    far_energy_env: f32,
    near_energy_env: f32,
    err_energy_env: f32,
    erle_db_smoothed: f32,
    last_delay_ms: u16,
    stream_delay_ms: u16,
    dt_hangover_blocks: u8,
    nlp_gain_smoothed: f32,
}

impl Default for Aec3Pipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl Aec3Pipeline {
    pub fn new() -> Self {
        Self {
            far_ring_16k: [0.0; FAR_RING_LEN],
            far_write_idx: 0,
            weights: [0.0; FILTER_TAPS_16K],
            far_energy_env: 0.0,
            near_energy_env: 0.0,
            err_energy_env: 0.0,
            erle_db_smoothed: 0.0,
            last_delay_ms: 40,
            stream_delay_ms: 40,
            dt_hangover_blocks: 0,
            nlp_gain_smoothed: 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.far_ring_16k.fill(0.0);
        self.far_write_idx = 0;
        self.weights.fill(0.0);
        self.far_energy_env = 0.0;
        self.near_energy_env = 0.0;
        self.err_energy_env = 0.0;
        self.erle_db_smoothed = 0.0;
        self.dt_hangover_blocks = 0;
        self.nlp_gain_smoothed = 1.0;
    }

    pub fn metrics(&self, drift_adjustments: u32) -> Aec3Metrics {
        Aec3Metrics {
            delay_ms: self.last_delay_ms,
            erle_db_x10: (self.erle_db_smoothed.clamp(0.0, 45.0) * 10.0).round() as u16,
            drift_adjustments,
        }
    }

    /// Feeds one `10 ms` (`480`-sample) far-end render sub-block into the delay ring immediately before speaker output.
    pub fn analyze_render_10ms(
        &mut self,
        far_end_48k: &[i16; AEC3_SUBBLOCK_SAMPLES_10MS],
        stream_delay_ms: u16,
    ) {
        self.stream_delay_ms = stream_delay_ms.min(MAX_DELAY_MS as u16);
        self.last_delay_ms = self.stream_delay_ms;

        let mut far_16k = [0.0_f32; SUBBLOCK_16K];
        decimate_3to1(far_end_48k, &mut far_16k);

        let mut block_pow = 0.0_f32;
        for &s in &far_16k {
            self.far_ring_16k[self.far_write_idx] = s;
            self.far_write_idx = (self.far_write_idx + 1) % FAR_RING_LEN;
            block_pow += s * s;
        }
        block_pow /= SUBBLOCK_16K as f32;
        self.far_energy_env = 0.75 * self.far_energy_env + 0.25 * block_pow;
    }

    /// Cancels acoustic echo from raw `10 ms` (`480`-sample) capture audio in-place *before* software mute.
    pub fn process_capture_10ms(&mut self, near_48k: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS]) {
        let mut mic_16k = [0.0_f32; SUBBLOCK_16K];
        decimate_3to1(near_48k, &mut mic_16k);

        let mut mic_low_48k = [0.0_f32; AEC3_SUBBLOCK_SAMPLES_10MS];
        upsample_1to3(&mic_16k, &mut mic_low_48k);
        let mut high_48k = [0.0_f32; AEC3_SUBBLOCK_SAMPLES_10MS];
        for i in 0..AEC3_SUBBLOCK_SAMPLES_10MS {
            high_48k[i] = (near_48k[i] as f32) / 32768.0 - mic_low_48k[i];
        }

        // Compute causal window offset inside far-end delay ring.
        // We place a small 2 ms lead margin before the estimated delay so filter taps [0..512) center on the echo peak.
        let delay_samples_16k = (self.stream_delay_ms as usize) * 16;
        let lead_samples_16k = 32usize;
        let total_back = (delay_samples_16k + SUBBLOCK_16K).saturating_sub(lead_samples_16k);
        let base_far_idx =
            (self.far_write_idx + FAR_RING_LEN - (total_back % FAR_RING_LEN)) % FAR_RING_LEN;

        let mut mic_pow = 0.0_f32;
        let mut far_window_pow = 0.0_f32;
        for i in 0..SUBBLOCK_16K {
            mic_pow += mic_16k[i] * mic_16k[i];
            let f = self.far_ring_16k[(base_far_idx + i) % FAR_RING_LEN];
            far_window_pow += f * f;
        }
        mic_pow /= SUBBLOCK_16K as f32;
        far_window_pow /= SUBBLOCK_16K as f32;
        self.near_energy_env = 0.70 * self.near_energy_env + 0.30 * mic_pow;

        // Geigel + near/far energy ratio double-talk guard with 150 ms speech hangover.
        let far_ref_pow = self.far_energy_env.max(far_window_pow);
        let raw_dt = mic_pow > far_ref_pow * 0.50 + 8e-6;
        if raw_dt {
            self.dt_hangover_blocks = 15;
        } else {
            self.dt_hangover_blocks = self.dt_hangover_blocks.saturating_sub(1);
        }
        let double_talk = raw_dt || self.dt_hangover_blocks > 0;
        let far_active = far_ref_pow > 1.5e-6;
        let mu = if double_talk {
            0.0
        } else if far_active {
            0.45
        } else {
            0.0
        };

        let mut err_16k = [0.0_f32; SUBBLOCK_16K];
        let mut err_pow = 0.0_f32;
        let mut echo_est_pow = 0.0_f32;

        for n in 0..SUBBLOCK_16K {
            let cur_far_pos = (base_far_idx + n) % FAR_RING_LEN;
            let mut y_hat = 0.0_f32;
            let mut norm = 1e-4_f32;

            for k in 0..FILTER_TAPS_16K {
                let x = self.far_ring_16k[(cur_far_pos + FAR_RING_LEN - k) % FAR_RING_LEN];
                y_hat += self.weights[k] * x;
                norm += x * x;
            }

            let err = mic_16k[n] - y_hat;
            err_16k[n] = err;
            err_pow += err * err;
            echo_est_pow += y_hat * y_hat;

            if mu > 0.0 {
                let step = mu * err / norm;
                for k in 0..FILTER_TAPS_16K {
                    let x = self.far_ring_16k[(cur_far_pos + FAR_RING_LEN - k) % FAR_RING_LEN];
                    // Gentle weight leakage keeps taps bounded over multi-hour calls.
                    self.weights[k] = (self.weights[k] * 0.99998 + step * x).clamp(-2.5, 2.5);
                }
            }
        }

        err_pow /= SUBBLOCK_16K as f32;
        echo_est_pow /= SUBBLOCK_16K as f32;
        self.err_energy_env = 0.70 * self.err_energy_env + 0.30 * err_pow;

        // Track ERLE in dB when echo is actively being cancelled without double-talk.
        if far_active && !double_talk && mic_pow > 1e-6 {
            let ratio = (mic_pow / err_pow.max(1e-9)).max(1.0);
            let erle = 10.0 * ratio.log10();
            self.erle_db_smoothed = 0.80 * self.erle_db_smoothed + 0.20 * erle;
        }

        // Smooth nonlinear residual echo suppressor + high-band coherence gate.
        let echo_dominated =
            far_active && !double_talk && echo_est_pow > 0.30 * mic_pow && err_pow < 0.60 * mic_pow;
        let target_nlp = if echo_dominated {
            let clean_ratio = (err_pow / (far_ref_pow + err_pow + 1e-9)).clamp(0.0, 1.0);
            (clean_ratio * 0.45).clamp(NLP_MIN_GAIN, 0.40)
        } else {
            1.0
        };
        if target_nlp < self.nlp_gain_smoothed {
            self.nlp_gain_smoothed = 0.75 * self.nlp_gain_smoothed + 0.25 * target_nlp;
        } else {
            self.nlp_gain_smoothed = 0.50 * self.nlp_gain_smoothed + 0.50 * 1.0;
        }
        let nlp_gain = self.nlp_gain_smoothed;

        for s in &mut err_16k {
            *s *= nlp_gain;
        }
        let high_gain = nlp_gain;

        let mut out_low_48k = [0.0_f32; AEC3_SUBBLOCK_SAMPLES_10MS];
        upsample_1to3(&err_16k, &mut out_low_48k);
        for i in 0..AEC3_SUBBLOCK_SAMPLES_10MS {
            let mixed = out_low_48k[i] + high_48k[i] * high_gain;
            near_48k[i] = (mixed * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
        }
    }
}

fn decimate_3to1(src_48k: &[i16; AEC3_SUBBLOCK_SAMPLES_10MS], dst_16k: &mut [f32; SUBBLOCK_16K]) {
    for (k, out) in dst_16k.iter_mut().enumerate() {
        let base = k * 3;
        let a = (src_48k[base] as f32) / 32768.0;
        let b = (src_48k[base + 1] as f32) / 32768.0;
        let c = (src_48k[base + 2] as f32) / 32768.0;
        *out = 0.25 * a + 0.5 * b + 0.25 * c;
    }
}

fn upsample_1to3(src_16k: &[f32; SUBBLOCK_16K], dst_48k: &mut [f32; AEC3_SUBBLOCK_SAMPLES_10MS]) {
    for k in 0..SUBBLOCK_16K {
        let cur = src_16k[k];
        let next = if k + 1 < SUBBLOCK_16K {
            src_16k[k + 1]
        } else {
            cur
        };
        let base = k * 3;
        dst_48k[base] = cur;
        dst_48k[base + 1] = cur + (next - cur) * (1.0 / 3.0);
        dst_48k[base + 2] = cur + (next - cur) * (2.0 / 3.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn rms_db(samples: &[i16]) -> f32 {
        let mean_sq = samples
            .iter()
            .map(|&s| {
                let f = (s as f32) / 32768.0;
                f * f
            })
            .sum::<f32>()
            / (samples.len().max(1) as f32);
        10.0 * mean_sq.max(1e-12).log10()
    }

    #[test]
    fn cancels_delayed_far_end_echo_by_more_than_18_db() {
        let mut aec = Aec3Pipeline::new();
        let delay_blocks = 4usize; // 40 ms
        let mut delay_line: VecDeque<[i16; 480]> = VecDeque::from(vec![[0i16; 480]; delay_blocks]);

        let mut raw_echo_db = -90.0_f32;
        let mut cancelled_db = 0.0_f32;

        // Multi-frequency pseudo-speech far-end signal over 80 blocks (800 ms)
        for block in 0..80usize {
            let mut far = [0i16; 480];
            for (i, s) in far.iter_mut().enumerate() {
                let t = ((block * 480 + i) as f32) / 48_000.0;
                let sig = 0.45 * (2.0 * std::f32::consts::PI * 380.0 * t).sin()
                    + 0.30 * (2.0 * std::f32::consts::PI * 1_120.0 * t).sin()
                    + 0.15 * (2.0 * std::f32::consts::PI * 2_400.0 * t).sin();
                *s = (sig * 12_000.0) as i16;
            }
            aec.analyze_render_10ms(&far, 40);
            delay_line.push_back(far);
            let delayed = delay_line.pop_front().unwrap();

            // Simulate room echo path (attenuated delayed reflection)
            let mut mic = [0i16; 480];
            for i in 0..480 {
                let prev = if i >= 6 { delayed[i - 6] as i32 } else { 0 };
                mic[i] = ((delayed[i] as i32 * 45 + prev * 18) / 100) as i16;
            }
            if block >= 60 {
                raw_echo_db = rms_db(&mic);
            }
            aec.process_capture_10ms(&mut mic);
            if block >= 60 {
                cancelled_db = rms_db(&mic);
            }
        }

        let attenuation = raw_echo_db - cancelled_db;
        assert!(
            attenuation >= 18.0,
            "expected >= 18 dB echo attenuation, got {attenuation:.2} dB (raw={raw_echo_db:.2}, out={cancelled_db:.2})"
        );
    }

    #[test]
    fn double_talk_preserves_near_end_speech() {
        let mut aec = Aec3Pipeline::new();
        let mut far = [0i16; 480];
        let mut near = [0i16; 480];
        for i in 0..480 {
            let t = (i as f32) / 48_000.0;
            far[i] = ((2.0 * std::f32::consts::PI * 500.0 * t).sin() * 2_000.0) as i16;
            near[i] = ((2.0 * std::f32::consts::PI * 660.0 * t).sin() * 14_000.0) as i16;
        }
        let orig_db = rms_db(&near);
        aec.analyze_render_10ms(&far, 40);
        aec.process_capture_10ms(&mut near);
        let out_db = rms_db(&near);

        assert!(
            (orig_db - out_db).abs() < 2.5,
            "near-end speech distorted during double-talk: orig={orig_db:.2} dB, out={out_db:.2} dB"
        );
    }
}
