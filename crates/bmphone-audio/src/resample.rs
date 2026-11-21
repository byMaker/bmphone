//! MODULE_CONTRACT: Allocation-free sample rate conversion (`LinearResampler`) and clock-drift compensation (`DriftCompensator`) for `48 000 Hz` real-time audio edges.
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero heap allocations, mutexes, or panics inside real-time callback paths; preserves sample continuity across chunk boundaries.
//! SAFETY_AND_RT: Pure stack/register arithmetic suitable for hard real-time `cpal` audio callbacks and `10 ms` DSP loops.

/// Streaming linear resampler maintaining single-sample cross-chunk continuity with zero allocations.
#[derive(Debug, Clone)]
pub struct LinearResampler {
    src_rate_hz: u32,
    dst_rate_hz: u32,
    phase: f64,
    prev_sample: i16,
}

impl LinearResampler {
    pub fn new(src_rate_hz: u32, dst_rate_hz: u32) -> Self {
        Self {
            src_rate_hz: src_rate_hz.max(8_000),
            dst_rate_hz: dst_rate_hz.max(8_000),
            phase: 1.0,
            prev_sample: 0,
        }
    }

    pub fn set_rates(&mut self, src_rate_hz: u32, dst_rate_hz: u32) {
        let s = src_rate_hz.max(8_000);
        let d = dst_rate_hz.max(8_000);
        if self.src_rate_hz != s || self.dst_rate_hz != d {
            self.src_rate_hz = s;
            self.dst_rate_hz = d;
            self.phase = 1.0;
            self.prev_sample = 0;
        }
    }

    /// Resamples `input` into `output`, returning `(consumed_in_samples, produced_out_samples)`.
    pub fn process(&mut self, input: &[i16], output: &mut [i16]) -> (usize, usize) {
        if input.is_empty() || output.is_empty() {
            return (0, 0);
        }

        if self.src_rate_hz == self.dst_rate_hz {
            let n = input.len().min(output.len());
            output[..n].copy_from_slice(&input[..n]);
            self.prev_sample = input[n - 1];
            return (n, n);
        }

        let step = (self.src_rate_hz as f64) / (self.dst_rate_hz as f64);
        let mut out_idx = 0usize;

        while out_idx < output.len() {
            let idx0 = if self.phase <= 0.0 {
                0
            } else {
                self.phase.floor() as usize
            };
            if idx0 >= input.len() {
                break;
            }
            let s0 = if idx0 == 0 {
                self.prev_sample as f64
            } else {
                input[idx0 - 1] as f64
            };
            let s1 = input[idx0] as f64;
            let frac = (self.phase - (idx0 as f64)).clamp(0.0, 1.0);
            let sample = s0 + (s1 - s0) * frac;
            output[out_idx] = sample.round().clamp(-32768.0, 32767.0) as i16;
            out_idx += 1;
            self.phase += step;
        }

        let consumed = (self.phase.floor() as usize).min(input.len());
        if consumed > 0 {
            self.prev_sample = input[consumed - 1];
            self.phase -= consumed as f64;
        }
        (consumed, out_idx)
    }
}

/// Compensates asynchronous capture vs render clock drift (e.g. USB mic paired with onboard output) at the ring-buffer boundary.
#[derive(Debug, Clone)]
pub struct DriftCompensator {
    target_fill: usize,
    high_water: usize,
    low_water: usize,
    cooldown_blocks: u16,
    adjustments: u32,
}

impl DriftCompensator {
    pub fn new(ring_capacity: usize) -> Self {
        let target = ring_capacity / 2;
        let band = (ring_capacity / 5).max(480);
        Self {
            target_fill: target,
            high_water: (target + band).min(ring_capacity.saturating_sub(480)),
            low_water: target.saturating_sub(band),
            cooldown_blocks: 0,
            adjustments: 0,
        }
    }

    pub fn with_bounds(low_water: usize, high_water: usize) -> Self {
        let low = low_water.max(1);
        let high = high_water.max(low + 480);
        Self {
            target_fill: (low + high) / 2,
            high_water: high,
            low_water: low,
            cooldown_blocks: 0,
            adjustments: 0,
        }
    }

    pub fn adjustments_count(&self) -> u32 {
        self.adjustments
    }

    /// Adjusts a `480`-sample `10 ms` frame to `479`, `480`, or `481` samples inside `out` when fill drifts past watermarks.
    pub fn adapt_block_10ms(
        &mut self,
        input_480: &[i16; 480],
        current_ring_fill: usize,
        out: &mut [i16; 481],
    ) -> usize {
        if self.cooldown_blocks > 0 {
            self.cooldown_blocks -= 1;
            out[..480].copy_from_slice(input_480);
            return 480;
        }

        if current_ring_fill > self.high_water {
            // Downstream buffer is filling too fast -> gently drop 1 low-slope sample (emit 479).
            let pos = find_calmest_index(input_480);
            out[..pos].copy_from_slice(&input_480[..pos]);
            if pos + 1 < 480 {
                out[pos..479].copy_from_slice(&input_480[pos + 1..480]);
            }
            self.cooldown_blocks = 8;
            self.adjustments = self.adjustments.saturating_add(1);
            return 479;
        }

        if current_ring_fill < self.low_water && self.target_fill > 0 {
            // Downstream buffer is draining too fast -> smoothly insert 1 midpoint sample (emit 481).
            let pos = find_calmest_index(input_480).clamp(1, 478);
            out[..=pos].copy_from_slice(&input_480[..=pos]);
            let mid = ((input_480[pos] as i32 + input_480[pos + 1] as i32) / 2) as i16;
            out[pos + 1] = mid;
            out[pos + 2..481].copy_from_slice(&input_480[pos + 1..480]);
            self.cooldown_blocks = 8;
            self.adjustments = self.adjustments.saturating_add(1);
            return 481;
        }

        out[..480].copy_from_slice(input_480);
        480
    }
}

fn find_calmest_index(samples: &[i16; 480]) -> usize {
    let mut best_idx = 240usize;
    let mut best_diff = i32::MAX;
    for i in 16..464 {
        let diff = (samples[i + 1] as i32 - samples[i] as i32).abs();
        if diff < best_diff {
            best_diff = diff;
            best_idx = i;
        }
    }
    best_idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_44100_to_48000_and_back_preserving_tone() {
        let mut up = LinearResampler::new(44_100, 48_000);
        let mut down = LinearResampler::new(48_000, 44_100);

        let mut src = [0i16; 441];
        for (i, s) in src.iter_mut().enumerate() {
            let t = (i as f32) / 44_100.0;
            *s = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 14_000.0) as i16;
        }

        let mut mid = [0i16; 512];
        let (consumed, prod_48k) = up.process(&src, &mut mid);
        assert_eq!(consumed, 441);
        assert!((478..=482).contains(&prod_48k));

        let mut back = [0i16; 512];
        let (_, prod_44k) = down.process(&mid[..prod_48k], &mut back);
        assert!((438..=444).contains(&prod_44k));

        let energy: f64 = back[10..prod_44k]
            .iter()
            .map(|&v| (v as f64) * (v as f64))
            .sum::<f64>()
            / ((prod_44k - 10) as f64);
        assert!(energy.sqrt() > 7_000.0);
    }

    #[test]
    fn drift_compensator_adapts_only_outside_watermarks() {
        let mut dc = DriftCompensator::new(7_680);
        let frame = [1_000i16; 480];
        let mut out = [0i16; 481];

        assert_eq!(dc.adapt_block_10ms(&frame, 3_840, &mut out), 480);
        assert_eq!(dc.adjustments_count(), 0);

        assert_eq!(dc.adapt_block_10ms(&frame, 7_000, &mut out), 479);
        assert_eq!(dc.adjustments_count(), 1);
    }
}
