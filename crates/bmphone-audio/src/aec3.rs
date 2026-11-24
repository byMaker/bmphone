//! MODULE_CONTRACT: Fullband `48 000 Hz` Dual-Filter Proportionate Multidelay Block Frequency-Domain Acoustic Echo Canceller (`Aec3Pipeline`) with unified `960`-tap (`0..480 ms`) `2 kHz` NLMS delay estimator, `38 Hz` DC-blocking high-pass filters, Foreground/Shadow `512`-FFT Overlap-Save P-MDF (`140 ms` RIR), ambient-noise-compensated convergence & double-talk detection, phantom-echo path-change detector, nonlinear speaker harmonic model, and `480`-sample Princen-Bradley Sine-WOLA spectral residual echo suppressor.
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero heap allocations inside `analyze_render_10ms`, `push_render_samples`, or `process_capture_10ms` (all buffers pre-allocated in `Aec3Pipeline::new`); sample-locked render/capture hop cursor immune to `20 ms` RTP bursts and `1024`-frame PipeWire quanta; Foreground weights freeze during near-end double-talk and reset immediately on verified acoustic path jumps.
//! SAFETY_AND_RT: Deterministic bounded-time execution (`< 0.12 ms` per `10 ms` frame in release) suitable for the real-time `10 ms` DSP worker thread.

use std::f32::consts::PI;

use crate::AEC3_SUBBLOCK_SAMPLES_10MS;

/// Processing hop size at `48 kHz`: `240` samples = `5.0 ms` (`2` hops per `10 ms` sub-block).
const HOP_48K: usize = 240;
/// Overlap-Save & WOLA FFT length (`272` overlap + `240` hop = `512`).
const FFT_LEN: usize = 512;
/// Unique conjugate-symmetric real-FFT bins (`0..=256`).
const FREQ_BINS: usize = (FFT_LEN / 2) + 1;
/// Overlap length for Overlap-Save (`512 - 240 = 272`).
const OS_OVERLAP: usize = FFT_LEN - HOP_48K;
/// WOLA analysis/synthesis Sine window length (`2 * 240 = 480` samples = `10 ms`, `50%` overlap).
const WOLA_WIN_LEN: usize = HOP_48K * 2;
/// Number of `5 ms` linear PBFDAF partitions (`28 * 5 ms = 140 ms` continuous `48 kHz` RIR).
const NUM_PARTITIONS: usize = 28;
/// Direct + early reflection partitions updated & constrained every single `5 ms` hop (`8 * 5 ms = 40 ms`).
const FAST_PARTITIONS: usize = 8;
/// Circular render spectrum history (`128 * 5 ms = 640 ms`, covers `480 ms` delay + `160 ms` filter).
const RENDER_HIST_HOPS: usize = 128;
/// Maximum coarse acoustic delay searched (`92 * 5 ms = 460 ms`).
const MAX_DELAY_HOPS: usize = 92;
/// Causal lead margin placed before estimated direct-path peak (`2 * 5 ms = 10 ms`).
const PRE_DELAY_HOPS: usize = 2;

/// Decimated `2 kHz` (`24:1` from `48 kHz`) samples per `5 ms` hop (`240 / 24 = 10`, `0.5 ms` tap resolution).
const DECIM_FACTOR_2K: usize = 24;
const HOP_2K: usize = HOP_48K / DECIM_FACTOR_2K;
/// `8` independent `120`-tap (`60 ms`) NLMS matched sub-filters = `960` taps (`480 ms`) fast delay search.
const MF_SUBFILTERS: usize = 8;
const MF_SUB_LEN: usize = 120;
const MF_TAPS_2K: usize = MF_SUBFILTERS * MF_SUB_LEN;
/// Contiguous mirrored `2 kHz` render ring (`2_048` base + `MF_TAPS_2K` mirror for branchless inner loops).
const DELAY_RING_2K: usize = 2_048;

/// Tunable DSP hyperparameters exposed for deterministic offline acoustic sweeps.
#[derive(Debug, Clone, Copy)]
pub struct Aec3Tuning {
    /// Maximum Foreground fine-tracking step size (`0.10 .. 0.45`).
    pub fg_mu_max: f32,
    /// Maximum Shadow fast-discovery step size (`0.35 .. 0.85`).
    pub shadow_mu_max: f32,
    /// Single-talk spectral over-subtraction factor (`1.5 .. 5.0`).
    pub res_over_sub_single: f32,
    /// Minimum spectral gain floor during pure far-end single-talk (`0.002 .. 0.05`).
    pub res_floor_single: f32,
    /// Minimum spectral gain floor during active near-end double-talk (`0.25 .. 0.75`).
    pub res_floor_double_talk: f32,
    /// Near-end speech ratio threshold above predicted residual echo (`1.6 .. 4.5`).
    pub dt_ratio_threshold: f32,
    /// Nonlinear speaker harmonic suppression weight (`0.05 .. 0.60`).
    pub nl_harmonic_weight: f32,
}

impl Default for Aec3Tuning {
    fn default() -> Self {
        Self {
            fg_mu_max: 0.44,
            shadow_mu_max: 0.76,
            res_over_sub_single: 5.0,
            res_floor_single: 0.0018,
            res_floor_double_talk: 0.44,
            dt_ratio_threshold: 2.4,
            nl_harmonic_weight: 0.45,
        }
    }
}

/// Lock-free snapshot of `AEC3` echo cancellation telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Aec3Metrics {
    pub delay_ms: u16,
    /// Echo Return Loss Enhancement in tenths of a dB (`385` = `38.5 dB`).
    pub erle_db_x10: u16,
    pub drift_adjustments: u32,
}

#[derive(Clone, Copy, Default)]
struct DcBlocker {
    x_prev: f32,
    y_prev: f32,
}

impl DcBlocker {
    #[inline]
    fn reset(&mut self) {
        self.x_prev = 0.0;
        self.y_prev = 0.0;
    }

    /// 1st-order `38 Hz` high-pass filter (`R = 0.995` @ `48 kHz`) removing ADC/codec DC offsets.
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = x - self.x_prev + 0.995 * self.y_prev;
        self.x_prev = x;
        self.y_prev = y;
        y
    }
}

#[derive(Clone, Copy, Default)]
struct Complex32 {
    re: f32,
    im: f32,
}

impl Complex32 {
    #[inline]
    fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }

    #[inline]
    fn norm_sq(self) -> f32 {
        self.re * self.re + self.im * self.im
    }

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }

    #[inline]
    fn mul_conj(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re + self.im * rhs.im,
            im: self.im * rhs.re - self.re * rhs.im,
        }
    }
}

/// Zero-allocation iterative Radix-2 `512`-point FFT with precomputed twiddles & bit-reversal indices.
struct Fft512 {
    bit_rev: [u16; FFT_LEN],
    twiddles: [Complex32; FFT_LEN / 2],
}

impl Fft512 {
    fn new() -> Self {
        let mut bit_rev = [0u16; FFT_LEN];
        let bits = FFT_LEN.trailing_zeros();
        for (i, slot) in bit_rev.iter_mut().enumerate() {
            *slot = (i.reverse_bits() >> (usize::BITS - bits)) as u16;
        }
        let mut twiddles = [Complex32::default(); FFT_LEN / 2];
        for (k, tw) in twiddles.iter_mut().enumerate() {
            let angle = -2.0 * PI * (k as f32) / (FFT_LEN as f32);
            *tw = Complex32::new(angle.cos(), angle.sin());
        }
        Self { bit_rev, twiddles }
    }

    fn fft_in_place(&self, buf: &mut [Complex32; FFT_LEN], inverse: bool) {
        for (i, &rev) in self.bit_rev.iter().enumerate() {
            let j = rev as usize;
            if i < j {
                buf.swap(i, j);
            }
        }

        let mut len = 2usize;
        while len <= FFT_LEN {
            let half = len / 2;
            let step = FFT_LEN / len;
            let mut base = 0usize;
            while base < FFT_LEN {
                for k in 0..half {
                    let mut w = self.twiddles[k * step];
                    if inverse {
                        w.im = -w.im;
                    }
                    let u = buf[base + k];
                    let v = buf[base + k + half].mul(w);
                    buf[base + k] = Complex32::new(u.re + v.re, u.im + v.im);
                    buf[base + k + half] = Complex32::new(u.re - v.re, u.im - v.im);
                }
                base += len;
            }
            len <<= 1;
        }

        if inverse {
            let inv_n = 1.0 / (FFT_LEN as f32);
            for c in buf.iter_mut() {
                c.re *= inv_n;
                c.im *= inv_n;
            }
        }
    }

    fn forward_real(&self, time_in: &[f32; FFT_LEN], spec_out: &mut [Complex32; FREQ_BINS]) {
        let mut work = [Complex32::default(); FFT_LEN];
        for i in 0..FFT_LEN {
            work[i] = Complex32::new(time_in[i], 0.0);
        }
        self.fft_in_place(&mut work, false);
        spec_out.copy_from_slice(&work[..FREQ_BINS]);
    }

    fn inverse_real(&self, spec_in: &[Complex32; FREQ_BINS], time_out: &mut [f32; FFT_LEN]) {
        let mut work = [Complex32::default(); FFT_LEN];
        work[..FREQ_BINS].copy_from_slice(spec_in);
        work[0].im = 0.0;
        work[FFT_LEN / 2].im = 0.0;
        for k in 1..(FFT_LEN / 2) {
            work[FFT_LEN - k] = Complex32::new(spec_in[k].re, -spec_in[k].im);
        }
        self.fft_in_place(&mut work, true);
        for i in 0..FFT_LEN {
            time_out[i] = work[i].re;
        }
    }
}

/// Fullband `48 kHz` acoustic echo canceller (`PBFDAF` Foreground/Shadow + `2 kHz` Partitioned Delay Estimator + Sine-WOLA RES).
pub struct Aec3Pipeline {
    fft: Fft512,
    tuning: Aec3Tuning,
    wola_window: [f32; WOLA_WIN_LEN],
    render_dc: DcBlocker,
    capture_dc: DcBlocker,

    // Render staging & spectral history (zero allocation in steady state)
    render_stage: Vec<f32>,
    render_stage_len: usize,
    render_overlap: [f32; OS_OVERLAP],
    render_spec_hist: Vec<[Complex32; FREQ_BINS]>,
    render_nl_spec_hist: Vec<[f32; FREQ_BINS]>,
    render_hop_power: [f32; RENDER_HIST_HOPS],
    render_noise_floor: f32,
    far_speech_hangover_hops: u8,
    render_hop_write_count: u64,
    virtual_render_hop: u64,
    clock_aligned: bool,
    render_clock_seeded: bool,

    // 8 x 60 ms (`480 ms`) 2 kHz partitioned NLMS matched-filter acoustic delay estimator
    far_2k_ring: Vec<f32>,
    mf_weights_2k: Vec<f32>,
    far_2k_lp: f32,
    far_2k_prev: f32,
    mic_2k_lp: f32,
    mic_2k_prev: f32,
    lag_hops: usize,
    estimated_delay_ms: u16,
    hint_delay_ms: u16,
    delay_candidate_hops: usize,
    delay_candidate_streak: u8,
    phantom_echo_streak: u8,
    hops_since_path_shift: u32,

    // Dual-filter PBFDAF weights: `[partition][bin]` (strictly zero-padded in `[HOP_48K..FFT_LEN]` at all times!)
    weights_fg: Vec<[Complex32; FREQ_BINS]>,
    weights_sh: Vec<[Complex32; FREQ_BINS]>,
    sh_tail_grad_acc: Vec<[Complex32; FREQ_BINS]>,
    fg_tail_grad_acc: Vec<[Complex32; FREQ_BINS]>,
    norm_psd: [f32; FREQ_BINS],
    constrain_cursor: usize,
    fg_err_smooth: f32,
    sh_err_smooth: f32,
    mic_pow_smooth: f32,
    ambient_mic_pow: f32,
    yhat_pow_smooth: f32,
    fg_sub_gain: f32,
    fg_converged: bool,
    sh_better_streak: u8,
    sh_worse_streak: u8,

    // WOLA Residual Echo Suppressor + Comfort Noise state
    wola_err_prev: [f32; HOP_48K],
    wola_yhat_prev: [f32; HOP_48K],
    wola_mic_prev: [f32; HOP_48K],
    wola_synth_overlap: [f32; HOP_48K],
    erle_bin: [f32; FREQ_BINS],
    reverb_tail_psd: [f32; FREQ_BINS],
    noise_floor_psd: [f32; FREQ_BINS],
    prev_gain: [f32; FREQ_BINS],
    coh_xe_re: [f32; FREQ_BINS],
    coh_xe_im: [f32; FREQ_BINS],
    coh_xx: [f32; FREQ_BINS],
    coh_ee: [f32; FREQ_BINS],
    coupling_gain: f32,
    nl_coupling: f32,
    far_echo_hold_pow: f32,
    dt_hangover_hops: u8,
    dt_prob_smooth: f32,
    erle_db_smoothed: f32,
    cng_rng: u64,
}

impl Default for Aec3Pipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl Aec3Pipeline {
    pub fn new() -> Self {
        Self::with_tuning(Aec3Tuning::default())
    }

    pub fn with_tuning(tuning: Aec3Tuning) -> Self {
        let mut wola_window = [0.0_f32; WOLA_WIN_LEN];
        for (n, w) in wola_window.iter_mut().enumerate() {
            *w = (PI * ((n as f32) + 0.5) / (WOLA_WIN_LEN as f32)).sin();
        }

        Self {
            fft: Fft512::new(),
            tuning,
            wola_window,
            render_dc: DcBlocker::default(),
            capture_dc: DcBlocker::default(),
            render_stage: vec![0.0; 2_048],
            render_stage_len: 0,
            render_overlap: [0.0; OS_OVERLAP],
            render_spec_hist: vec![[Complex32::default(); FREQ_BINS]; RENDER_HIST_HOPS],
            render_nl_spec_hist: vec![[0.0; FREQ_BINS]; RENDER_HIST_HOPS],
            render_hop_power: [0.0; RENDER_HIST_HOPS],
            render_noise_floor: 8e-7,
            far_speech_hangover_hops: 0,
            render_hop_write_count: 0,
            virtual_render_hop: 0,
            clock_aligned: false,
            render_clock_seeded: false,

            far_2k_ring: vec![0.0; DELAY_RING_2K + MF_TAPS_2K],
            mf_weights_2k: vec![0.0; MF_TAPS_2K],
            far_2k_lp: 0.0,
            far_2k_prev: 0.0,
            mic_2k_lp: 0.0,
            mic_2k_prev: 0.0,
            lag_hops: 6,
            estimated_delay_ms: 40,
            hint_delay_ms: 40,
            delay_candidate_hops: 6,
            delay_candidate_streak: 0,
            phantom_echo_streak: 0,
            hops_since_path_shift: 0,

            weights_fg: vec![[Complex32::default(); FREQ_BINS]; NUM_PARTITIONS],
            weights_sh: vec![[Complex32::default(); FREQ_BINS]; NUM_PARTITIONS],
            sh_tail_grad_acc: vec![[Complex32::default(); FREQ_BINS]; NUM_PARTITIONS],
            fg_tail_grad_acc: vec![[Complex32::default(); FREQ_BINS]; NUM_PARTITIONS],
            norm_psd: [1e-4; FREQ_BINS],
            constrain_cursor: FAST_PARTITIONS,
            fg_err_smooth: 1e-6,
            sh_err_smooth: 1e-6,
            mic_pow_smooth: 1e-6,
            ambient_mic_pow: 1e-6,
            yhat_pow_smooth: 0.0,
            fg_sub_gain: 0.0,
            fg_converged: false,
            sh_better_streak: 0,
            sh_worse_streak: 0,

            wola_err_prev: [0.0; HOP_48K],
            wola_yhat_prev: [0.0; HOP_48K],
            wola_mic_prev: [0.0; HOP_48K],
            wola_synth_overlap: [0.0; HOP_48K],
            erle_bin: [1.6; FREQ_BINS],
            reverb_tail_psd: [0.0; FREQ_BINS],
            noise_floor_psd: [1e-7; FREQ_BINS],
            prev_gain: [1.0; FREQ_BINS],
            coh_xe_re: [0.0; FREQ_BINS],
            coh_xe_im: [0.0; FREQ_BINS],
            coh_xx: [1e-7; FREQ_BINS],
            coh_ee: [1e-7; FREQ_BINS],
            coupling_gain: 0.25,
            nl_coupling: 0.04,
            far_echo_hold_pow: 0.0,
            dt_hangover_hops: 0,
            dt_prob_smooth: 0.0,
            erle_db_smoothed: 0.0,
            cng_rng: 0x5EED_CAFE_BAAD_F00D,
        }
    }

    pub fn reset(&mut self) {
        self.render_dc.reset();
        self.capture_dc.reset();
        self.render_stage_len = 0;
        self.render_overlap.fill(0.0);
        for slot in &mut self.render_spec_hist {
            slot.fill(Complex32::default());
        }
        for slot in &mut self.render_nl_spec_hist {
            slot.fill(0.0);
        }
        self.render_hop_power.fill(0.0);
        self.render_noise_floor = 8e-7;
        self.far_speech_hangover_hops = 0;
        self.render_hop_write_count = 0;
        self.virtual_render_hop = 0;
        self.clock_aligned = false;
        self.render_clock_seeded = false;

        self.far_2k_ring.fill(0.0);
        self.mf_weights_2k.fill(0.0);
        self.far_2k_lp = 0.0;
        self.far_2k_prev = 0.0;
        self.mic_2k_lp = 0.0;
        self.mic_2k_prev = 0.0;
        self.lag_hops = ((self.hint_delay_ms as usize) / 5)
            .saturating_sub(PRE_DELAY_HOPS)
            .min(MAX_DELAY_HOPS);
        self.estimated_delay_ms = self.hint_delay_ms;
        self.delay_candidate_hops = self.lag_hops;
        self.delay_candidate_streak = 0;
        self.phantom_echo_streak = 0;
        self.hops_since_path_shift = 0;

        for p in &mut self.weights_fg {
            p.fill(Complex32::default());
        }
        for p in &mut self.weights_sh {
            p.fill(Complex32::default());
        }
        for p in &mut self.sh_tail_grad_acc {
            p.fill(Complex32::default());
        }
        for p in &mut self.fg_tail_grad_acc {
            p.fill(Complex32::default());
        }
        self.norm_psd.fill(1e-4);
        self.constrain_cursor = FAST_PARTITIONS;
        self.fg_err_smooth = 1e-6;
        self.sh_err_smooth = 1e-6;
        self.mic_pow_smooth = 1e-6;
        self.ambient_mic_pow = 1e-6;
        self.yhat_pow_smooth = 0.0;
        self.fg_sub_gain = 0.0;
        self.fg_converged = false;
        self.sh_better_streak = 0;
        self.sh_worse_streak = 0;

        self.wola_err_prev.fill(0.0);
        self.wola_yhat_prev.fill(0.0);
        self.wola_mic_prev.fill(0.0);
        self.wola_synth_overlap.fill(0.0);
        self.erle_bin.fill(1.6);
        self.reverb_tail_psd.fill(0.0);
        self.noise_floor_psd.fill(1e-7);
        self.prev_gain.fill(1.0);
        self.coh_xe_re.fill(0.0);
        self.coh_xe_im.fill(0.0);
        self.coh_xx.fill(1e-7);
        self.coh_ee.fill(1e-7);
        self.coupling_gain = 0.25;
        self.nl_coupling = 0.04;
        self.far_echo_hold_pow = 0.0;
        self.dt_hangover_hops = 0;
        self.dt_prob_smooth = 0.0;
        self.erle_db_smoothed = 0.0;
    }

    pub fn metrics(&self, drift_adjustments: u32) -> Aec3Metrics {
        Aec3Metrics {
            delay_ms: self.estimated_delay_ms,
            erle_db_x10: (self.erle_db_smoothed.clamp(0.0, 60.0) * 10.0).round() as u16,
            drift_adjustments,
        }
    }

    /// Internal diagnostic snapshot `(lag_hops, fg_converged, lin_erle_db, total_erle_db, dt_prob)` for offline benchmark analysis.
    pub fn debug_state(&self) -> (usize, bool, f32, f32, f32) {
        let lin_erle = 10.0
            * (self.mic_pow_smooth.max(1e-12) / self.fg_err_smooth.max(1e-12))
                .max(0.1)
                .log10();
        (
            self.lag_hops,
            self.fg_converged,
            lin_erle,
            self.erle_db_smoothed,
            self.dt_prob_smooth,
        )
    }

    /// Feeds one `10 ms` (`480`-sample) far-end render sub-block into the delay ring.
    pub fn analyze_render_10ms(
        &mut self,
        far_end_48k: &[i16; AEC3_SUBBLOCK_SAMPLES_10MS],
        stream_delay_ms: u16,
    ) {
        self.push_render_samples(far_end_48k, stream_delay_ms);
    }

    /// Feeds arbitrary-length (`479`/`480`/`481` drift-adapted) `48 kHz` speaker samples into the render history.
    ///
    /// `stream_delay_ms` is used strictly as an initial cold-start seed; once running, acoustic delay
    /// is locked sample-accurately by the internal `2 kHz` partitioned NLMS matched filter without jittering on RTP bursts.
    pub fn push_render_samples(&mut self, far_samples_48k: &[i16], stream_delay_ms: u16) {
        let clamped_hint = stream_delay_ms.clamp(5, 450);
        self.hint_delay_ms = clamped_hint;
        if !self.render_clock_seeded {
            self.render_clock_seeded = true;
            self.lag_hops = ((clamped_hint as usize) / 5)
                .saturating_sub(PRE_DELAY_HOPS)
                .min(MAX_DELAY_HOPS);
            self.delay_candidate_hops = self.lag_hops;
            self.estimated_delay_ms = clamped_hint;
        }

        for &s in far_samples_48k {
            if self.render_stage_len >= self.render_stage.len() {
                let drop_n = HOP_48K;
                self.render_stage
                    .copy_within(drop_n..self.render_stage_len, 0);
                self.render_stage_len -= drop_n;
            }
            let clean = self.render_dc.tick((s as f32) / 32_768.0);
            self.render_stage[self.render_stage_len] = clean;
            self.render_stage_len += 1;

            if self.render_stage_len >= HOP_48K {
                let mut hop = [0.0_f32; HOP_48K];
                hop.copy_from_slice(&self.render_stage[..HOP_48K]);
                if self.render_stage_len > HOP_48K {
                    self.render_stage
                        .copy_within(HOP_48K..self.render_stage_len, 0);
                }
                self.render_stage_len -= HOP_48K;
                self.ingest_render_hop_240(&hop);
            }
        }
    }

    fn ingest_render_hop_240(&mut self, hop_48k: &[f32; HOP_48K]) {
        let hop_idx = self.render_hop_write_count as usize;
        let slot = hop_idx % RENDER_HIST_HOPS;

        // 1. Overlap-Save 512-sample time block -> linear spectrum X[k]
        let mut td_block = [0.0_f32; FFT_LEN];
        td_block[..OS_OVERLAP].copy_from_slice(&self.render_overlap);
        td_block[OS_OVERLAP..].copy_from_slice(hop_48k);
        self.render_overlap
            .copy_from_slice(&td_block[HOP_48K..FFT_LEN]);

        let mut spec = [Complex32::default(); FREQ_BINS];
        self.fft.forward_real(&td_block, &mut spec);
        self.render_spec_hist[slot] = spec;

        // 2. AC-coupled nonlinear micro-speaker harmonic basis (`x|x| + x^3 + zero-mean x^2`)
        let mut hop_pow = 0.0_f32;
        for &x in hop_48k {
            hop_pow += x * x;
        }
        let mean_sq = hop_pow / (HOP_48K as f32);
        self.render_hop_power[slot] = mean_sq;
        // Track idle codec floor (e.g. -61 dBFS Yealink G.722/PCMU idle hiss ~ 8e-7) so silence never triggers AEC!
        if mean_sq > 1e-10 {
            if mean_sq < self.render_noise_floor {
                self.render_noise_floor = 0.80 * self.render_noise_floor + 0.20 * mean_sq;
            } else if mean_sq < self.render_noise_floor * 3.0 {
                self.render_noise_floor = 0.992 * self.render_noise_floor + 0.008 * mean_sq;
            }
            self.render_noise_floor = self.render_noise_floor.clamp(1e-7, 2.5e-5);
        }

        let mut nl_td = [0.0_f32; FFT_LEN];
        for i in 0..WOLA_WIN_LEN {
            let x = td_block[(FFT_LEN - WOLA_WIN_LEN) + i];
            let nl = 0.70 * x * x.abs() + 0.65 * (x * x - mean_sq) + 0.85 * x * x * x;
            nl_td[i] = nl * self.wola_window[i];
        }
        let mut nl_spec = [Complex32::default(); FREQ_BINS];
        self.fft.forward_real(&nl_td, &mut nl_spec);
        for (dst, c) in self.render_nl_spec_hist[slot]
            .iter_mut()
            .zip(nl_spec.iter())
        {
            *dst = c.norm_sq();
        }

        // 3. Decimate 24:1 (`48 kHz -> 2 kHz`) with anti-aliasing LP + pre-emphasis whitening for NLMS delay matched filter
        let mut far_2k = [0.0_f32; HOP_2K];
        decimate_48k_to_2k_whitened(
            hop_48k,
            &mut self.far_2k_lp,
            &mut self.far_2k_prev,
            &mut far_2k,
        );
        let base_2k = (hop_idx * HOP_2K) % DELAY_RING_2K;
        for (i, &v) in far_2k.iter().enumerate() {
            let idx = (base_2k + i) % DELAY_RING_2K;
            self.far_2k_ring[idx] = v;
            if idx < MF_TAPS_2K {
                self.far_2k_ring[DELAY_RING_2K + idx] = v;
            }
        }

        self.render_hop_write_count = self.render_hop_write_count.wrapping_add(1);
    }

    /// Cancels acoustic echo from raw `10 ms` (`480`-sample) capture audio in-place *before* software mute.
    pub fn process_capture_10ms(&mut self, near_48k: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS]) {
        if !self.clock_aligned && self.render_hop_write_count >= 2 {
            self.virtual_render_hop = self.render_hop_write_count - 2;
            self.clock_aligned = true;
        }

        let mut hop0 = [0.0_f32; HOP_48K];
        let mut hop1 = [0.0_f32; HOP_48K];
        for (dst, &src) in hop0.iter_mut().zip(&near_48k[..HOP_48K]) {
            *dst = self.capture_dc.tick((src as f32) / 32_768.0);
        }
        for (dst, &src) in hop1.iter_mut().zip(&near_48k[HOP_48K..]) {
            *dst = self.capture_dc.tick((src as f32) / 32_768.0);
        }

        let mut out0 = [0.0_f32; HOP_48K];
        let mut out1 = [0.0_f32; HOP_48K];
        self.process_capture_hop_240(&hop0, &mut out0);
        self.process_capture_hop_240(&hop1, &mut out1);

        for i in 0..HOP_48K {
            near_48k[i] = (out0[i] * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
            near_48k[HOP_48K + i] = (out1[i] * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
        }
    }

    fn process_capture_hop_240(&mut self, mic_hop: &[f32; HOP_48K], out_hop: &mut [f32; HOP_48K]) {
        if !self.clock_aligned || self.render_hop_write_count == 0 {
            self.render_wola_passthrough(mic_hop, out_hop);
            return;
        }
        let write_cnt = self.render_hop_write_count;
        self.virtual_render_hop = self.virtual_render_hop.wrapping_add(1);
        // Tolerate large 40 ms (8-hop) USB webcam capture bursts (e.g. Logitech C270 via PipeWire) + 20 ms RTP bursts
        // completely untouched; re-anchor only if stream paused/resumed beyond 120 ms (24 hops).
        let diff = (write_cnt as i64) - (self.virtual_render_hop as i64);
        if diff.abs() > 24 {
            self.virtual_render_hop = write_cnt;
        }
        let cur_render_hop = self.virtual_render_hop;
        self.hops_since_path_shift = self.hops_since_path_shift.saturating_add(1);

        // 1. Gather aligned PBFDAF render partition indices `h_0 - p` (`p = 0..NUM_PARTITIONS`).
        let head_hop_i64 = (cur_render_hop as i64) - 1 - (self.lag_hops as i64);
        let mut part_slots = [None; NUM_PARTITIONS];
        let mut far_active_pow = 0.0_f32;
        let mut far_window_max_pow = 0.0_f32;
        for (p, slot_out) in part_slots.iter_mut().enumerate() {
            let h = head_hop_i64 - (p as i64);
            if h >= 0
                && (h as u64) < write_cnt
                && write_cnt.saturating_sub(h as u64) < (RENDER_HIST_HOPS as u64)
            {
                let s = (h as usize) % RENDER_HIST_HOPS;
                *slot_out = Some(s);
                let hp = self.render_hop_power[s];
                far_window_max_pow = far_window_max_pow.max(hp);
                if p < 12 {
                    far_active_pow = far_active_pow.max(hp);
                }
            }
        }

        // Distinguish real far-end speech (> -48 dBFS & > 8x codec idle noise) from -61 dBFS idle handset noise!
        let far_speech_thresh = (self.render_noise_floor * 8.0).max(1.4e-5);
        let far_speech_now = far_window_max_pow > far_speech_thresh;
        if far_speech_now {
            self.far_speech_hangover_hops = 36; // 180 ms room reverberation tail hangover
        } else {
            self.far_speech_hangover_hops = self.far_speech_hangover_hops.saturating_sub(1);
        }
        let far_echo_plausible = far_speech_now || self.far_speech_hangover_hops > 0;

        if let Some(s0) = part_slots[0] {
            let x0 = &self.render_spec_hist[s0];
            for k in 0..FREQ_BINS {
                self.norm_psd[k] = 0.88 * self.norm_psd[k] + 0.12 * x0[k].norm_sq();
            }
        }

        // 2. Dual-Filter Frequency-Domain Convolution (`W_fg` & `W_sh`)
        let mut y_fg_spec = [Complex32::default(); FREQ_BINS];
        let mut y_sh_spec = [Complex32::default(); FREQ_BINS];
        for (p, slot_opt) in part_slots.iter().enumerate() {
            if let Some(s) = *slot_opt {
                let x = &self.render_spec_hist[s];
                let w_fg = &self.weights_fg[p];
                let w_sh = &self.weights_sh[p];
                for k in 0..FREQ_BINS {
                    y_fg_spec[k] = Complex32::new(
                        y_fg_spec[k].re + w_fg[k].re * x[k].re - w_fg[k].im * x[k].im,
                        y_fg_spec[k].im + w_fg[k].re * x[k].im + w_fg[k].im * x[k].re,
                    );
                    y_sh_spec[k] = Complex32::new(
                        y_sh_spec[k].re + w_sh[k].re * x[k].re - w_sh[k].im * x[k].im,
                        y_sh_spec[k].im + w_sh[k].re * x[k].im + w_sh[k].im * x[k].re,
                    );
                }
            }
        }

        let mut y_fg_td = [0.0_f32; FFT_LEN];
        let mut y_sh_td = [0.0_f32; FFT_LEN];
        self.fft.inverse_real(&y_fg_spec, &mut y_fg_td);
        self.fft.inverse_real(&y_sh_spec, &mut y_sh_td);

        let mut err_fg_hop = [0.0_f32; HOP_48K];
        let mut yhat_fg_hop = [0.0_f32; HOP_48K];
        let mut err_fg_pad = [0.0_f32; FFT_LEN];
        let mut err_sh_pad = [0.0_f32; FFT_LEN];
        let mut mic_pow = 0.0_f32;
        let mut yhat_pow = 0.0_f32;
        let mut fg_err_pow = 0.0_f32;
        let mut sh_err_pow = 0.0_f32;

        let mut raw_fg_err_pow = 0.0_f32;
        for i in 0..HOP_48K {
            let m = mic_hop[i];
            let y_fg_raw = if far_echo_plausible {
                y_fg_td[OS_OVERLAP + i]
            } else {
                0.0
            };
            let y_sh = if far_echo_plausible {
                y_sh_td[OS_OVERLAP + i]
            } else {
                0.0
            };
            let e_fg_raw = (m - y_fg_raw).clamp(-1.5, 1.5);
            let e_sh = (m - y_sh).clamp(-1.5, 1.5);
            err_sh_pad[OS_OVERLAP + i] = e_sh;
            mic_pow += m * m;
            raw_fg_err_pow += e_fg_raw * e_fg_raw;
            sh_err_pow += e_sh * e_sh;
        }
        mic_pow /= HOP_48K as f32;
        raw_fg_err_pow /= HOP_48K as f32;
        sh_err_pow /= HOP_48K as f32;

        // Smooth C0-continuous sample-by-sample subtraction gain ramp (`prev_sub -> target_sub`):
        // backs off smoothly if `W_fg` constructively adds energy while guaranteeing zero 240-sample boundary clicks!
        let target_sub = if !far_echo_plausible {
            0.0_f32
        } else if raw_fg_err_pow <= mic_pow * 1.04 + 2e-6 {
            1.0_f32
        } else {
            0.0_f32
        };
        let prev_sub = self.fg_sub_gain;
        let next_sub = 0.30 * prev_sub + 0.70 * target_sub;
        self.fg_sub_gain = if next_sub < 0.02 {
            0.0
        } else if next_sub > 0.98 {
            1.0
        } else {
            next_sub
        };

        let step_sub = (self.fg_sub_gain - prev_sub) / (HOP_48K as f32);
        for i in 0..HOP_48K {
            let g = prev_sub + step_sub * ((i + 1) as f32);
            let m = mic_hop[i];
            let y_fg = y_fg_td[OS_OVERLAP + i] * g;
            let e_fg = (m - y_fg).clamp(-1.5, 1.5);
            err_fg_hop[i] = e_fg;
            yhat_fg_hop[i] = y_fg;
            err_fg_pad[OS_OVERLAP + i] = e_fg;
            yhat_pow += y_fg * y_fg;
            fg_err_pow += e_fg * e_fg;
        }
        yhat_pow /= HOP_48K as f32;
        fg_err_pow /= HOP_48K as f32;

        // Track stationary webcam/room ambient noise floor (`ambient_mic_pow`, e.g. -40 dBFS on Logitech C270)
        // using downward-fast / upward-slow minimum statistics during far-end silence!
        if !far_echo_plausible && mic_pow > 1e-10 {
            if mic_pow < self.ambient_mic_pow {
                self.ambient_mic_pow = 0.80 * self.ambient_mic_pow + 0.20 * mic_pow;
            } else if mic_pow < self.ambient_mic_pow * 3.2 {
                self.ambient_mic_pow = 0.992 * self.ambient_mic_pow + 0.008 * mic_pow;
            } else if self.ambient_mic_pow <= 2e-6 {
                // Fast initial seed on first silent frames of a noisy webcam
                self.ambient_mic_pow = 0.70 * self.ambient_mic_pow + 0.30 * mic_pow.min(5e-4);
            }
        } else if mic_pow < self.ambient_mic_pow {
            self.ambient_mic_pow = 0.90 * self.ambient_mic_pow + 0.10 * mic_pow;
        }
        self.ambient_mic_pow = self.ambient_mic_pow.clamp(1e-7, 1.5e-3);

        self.mic_pow_smooth = 0.82 * self.mic_pow_smooth + 0.18 * mic_pow;
        self.yhat_pow_smooth = 0.82 * self.yhat_pow_smooth + 0.18 * yhat_pow;
        self.fg_err_smooth = 0.82 * self.fg_err_smooth + 0.18 * raw_fg_err_pow;
        self.sh_err_smooth = 0.82 * self.sh_err_smooth + 0.18 * sh_err_pow;

        // Ambient-noise-compensated powers so a -40 dBFS webcam room floor never masks echo cancellation or fakes double-talk!
        let amb_floor = self.ambient_mic_pow * 1.25;
        let mic_excess = (mic_pow - amb_floor).max(0.0);
        let fg_err_excess = (fg_err_pow - amb_floor).max(0.0);
        let sh_err_excess = (sh_err_pow - amb_floor).max(0.0);
        let mic_excess_smooth = (self.mic_pow_smooth - amb_floor).max(0.0);
        let fg_err_excess_smooth = (self.fg_err_smooth - amb_floor).max(0.0);

        // Instantaneous near-end double-talk detector BEFORE Foreground adaptation!
        let instant_dt = self.fg_converged
            && mic_excess > 2e-5
            && fg_err_excess > 0.36 * mic_excess
            && fg_err_pow <= 1.12 * mic_pow + 2e-5;

        // Phantom-echo acoustic path jump detector:
        if self.fg_converged
            && far_speech_now
            && self.yhat_pow_smooth > (amb_floor * 0.5).max(1.5e-5)
            && self.fg_err_smooth > 1.18 * self.mic_pow_smooth + 1e-5
        {
            self.phantom_echo_streak = self.phantom_echo_streak.saturating_add(1);
            if self.phantom_echo_streak >= 4 {
                // Acoustic path jumped! Clear stale Foreground/Shadow weights & reset delay matched filter to re-lock fast.
                for p in &mut self.weights_fg {
                    p.fill(Complex32::default());
                }
                for p in &mut self.weights_sh {
                    p.fill(Complex32::default());
                }
                for p in &mut self.sh_tail_grad_acc {
                    p.fill(Complex32::default());
                }
                for p in &mut self.fg_tail_grad_acc {
                    p.fill(Complex32::default());
                }
                self.mf_weights_2k.fill(0.0);
                self.fg_converged = false;
                self.phantom_echo_streak = 0;
                err_fg_hop.copy_from_slice(mic_hop);
                yhat_fg_hop.fill(0.0);
                fg_err_pow = mic_pow;
            }
        } else {
            self.phantom_echo_streak = self.phantom_echo_streak.saturating_sub(1);
        }

        // 3. Update `2 kHz` NLMS delay estimator strictly when real far-end speech is active!
        let cur_slot_pow =
            self.render_hop_power[(cur_render_hop.saturating_sub(1) as usize) % RENDER_HIST_HOPS];
        let delay_render_active = cur_slot_pow > far_speech_thresh || far_speech_now;
        self.update_delay_estimator_2k(
            mic_hop,
            cur_render_hop,
            write_cnt,
            instant_dt,
            delay_render_active,
        );

        // 4. Adapt Shadow (`W_sh`) & Foreground (`W_fg`) ONLY when genuine far-end speech energy is present in partitions
        // (never adapt on -61 dBFS idle codec hiss, preventing noise-driven weight blow-up)!
        if far_active_pow > far_speech_thresh {
            let mut err_sh_spec = [Complex32::default(); FREQ_BINS];
            self.fft.forward_real(&err_sh_pad, &mut err_sh_spec);

            let adapt_fg = self.fg_converged && !instant_dt && self.dt_prob_smooth < 0.25;
            let mut err_fg_spec = [Complex32::default(); FREQ_BINS];
            if adapt_fg {
                self.fft.forward_real(&err_fg_pad, &mut err_fg_spec);
            }

            // Concentrate P-MDF step gain onto `p = 0..5` (`0..25 ms` direct/early reflections) so continuous
            // USB clock drift (+/- 50 ppm) tracks with minimal phase lag while keeping sum_p < mu_0 < 1.0!
            let mut prop_weights = [0.0_f32; NUM_PARTITIONS];
            for (p, pw) in prop_weights.iter_mut().enumerate() {
                *pw = match p {
                    0..=3 => 1.00,
                    4 | 5 => 0.72,
                    6..=9 => 0.42,
                    _ => 0.24 * 0.85_f32.powi((p - 10) as i32),
                };
            }

            let mut denom = [0.04_f32; FREQ_BINS];
            for (p, slot_opt) in part_slots.iter().enumerate() {
                if let Some(s) = *slot_opt {
                    let ap = prop_weights[p];
                    let x = &self.render_spec_hist[s];
                    for k in 0..FREQ_BINS {
                        denom[k] += ap * x[k].norm_sq();
                    }
                }
            }
            let mut max_denom = 0.04_f32;
            for k in 0..FREQ_BINS {
                denom[k] += 1.6 * self.norm_psd[k];
                max_denom = max_denom.max(denom[k]);
            }
            // Broadband stopband regularization (`1.2%` of active band peak) prevents G.711/G.722 >4kHz/>7.5kHz
            // upsampler stopband bins from blowing up on 48 kHz USB webcam high-frequency ADC hiss!
            let stopband_floor = 0.006 * max_denom;
            for d in &mut denom {
                *d = d.max(stopband_floor);
            }

            let sh_guard = if instant_dt {
                (0.18 * mic_pow / (fg_err_pow + 1e-8)).clamp(0.04, 0.35)
            } else {
                1.0
            };
            let mu_sh = (self.tuning.shadow_mu_max * sh_guard).clamp(0.0, 0.85);
            let mu_fg = (self.tuning.fg_mu_max * (1.0 - self.dt_prob_smooth)).clamp(0.0, 0.45);
            // Tail partitions flush once every 4 hops (`20 tail / 5 flushed per hop = 4`), so scale by 0.25.
            let tail_batch_scale = 0.25_f32;

            for (p, slot_opt) in part_slots.iter().enumerate() {
                if let Some(s) = *slot_opt {
                    let ap = prop_weights[p];
                    let x = &self.render_spec_hist[s];

                    if p < FAST_PARTITIONS {
                        let w_sh = &mut self.weights_sh[p];
                        for k in 0..FREQ_BINS {
                            let inv_d = ap / denom[k];
                            let grad_sh = err_sh_spec[k].mul_conj(x[k]);
                            let sc_sh = mu_sh * inv_d;
                            w_sh[k].re = (w_sh[k].re + grad_sh.re * sc_sh) * 0.99996;
                            w_sh[k].im = (w_sh[k].im + grad_sh.im * sc_sh) * 0.99996;
                        }
                        if adapt_fg {
                            let w_fg = &mut self.weights_fg[p];
                            for k in 0..FREQ_BINS {
                                let inv_d = ap / denom[k];
                                let grad_fg = err_fg_spec[k].mul_conj(x[k]);
                                let sc_fg = mu_fg * inv_d;
                                w_fg[k].re = (w_fg[k].re + grad_fg.re * sc_fg) * 0.99998;
                                w_fg[k].im = (w_fg[k].im + grad_fg.im * sc_fg) * 0.99998;
                            }
                        }
                    } else {
                        let acc_sh = &mut self.sh_tail_grad_acc[p];
                        for k in 0..FREQ_BINS {
                            let inv_d = (ap * tail_batch_scale) / denom[k];
                            let grad_sh = err_sh_spec[k].mul_conj(x[k]);
                            let sc_sh = mu_sh * inv_d;
                            acc_sh[k].re += grad_sh.re * sc_sh;
                            acc_sh[k].im += grad_sh.im * sc_sh;
                        }
                        if adapt_fg {
                            let acc_fg = &mut self.fg_tail_grad_acc[p];
                            for k in 0..FREQ_BINS {
                                let inv_d = (ap * tail_batch_scale) / denom[k];
                                let grad_fg = err_fg_spec[k].mul_conj(x[k]);
                                let sc_fg = mu_fg * inv_d;
                                acc_fg[k].re += grad_fg.re * sc_fg;
                                acc_fg[k].im += grad_fg.im * sc_fg;
                            }
                        }
                    }
                }
            }

            // Constrain all fast partitions `0..FAST_PARTITIONS` every hop + flush & constrain `5` tail partitions per hop
            for p in 0..FAST_PARTITIONS {
                self.constrain_partition_pair(p, adapt_fg);
            }
            for _ in 0..5 {
                let p = self.constrain_cursor;
                for k in 0..FREQ_BINS {
                    self.weights_sh[p][k].re =
                        (self.weights_sh[p][k].re + self.sh_tail_grad_acc[p][k].re) * 0.9999;
                    self.weights_sh[p][k].im =
                        (self.weights_sh[p][k].im + self.sh_tail_grad_acc[p][k].im) * 0.9999;
                    self.sh_tail_grad_acc[p][k] = Complex32::default();
                }
                let flush_fg = adapt_fg
                    && self.fg_tail_grad_acc[p]
                        .iter()
                        .any(|c| c.re != 0.0 || c.im != 0.0);
                if flush_fg {
                    for k in 0..FREQ_BINS {
                        self.weights_fg[p][k].re =
                            (self.weights_fg[p][k].re + self.fg_tail_grad_acc[p][k].re) * 0.99995;
                        self.weights_fg[p][k].im =
                            (self.weights_fg[p][k].im + self.fg_tail_grad_acc[p][k].im) * 0.99995;
                        self.fg_tail_grad_acc[p][k] = Complex32::default();
                    }
                } else if !adapt_fg {
                    self.fg_tail_grad_acc[p].fill(Complex32::default());
                }
                self.constrain_partition_pair(p, flush_fg);
                self.constrain_cursor += 1;
                if self.constrain_cursor >= NUM_PARTITIONS {
                    self.constrain_cursor = FAST_PARTITIONS;
                }
            }
        }

        // 5. Dual-Filter Foreground <-> Shadow Comparison & Noise-Floor-Aware Convergence Lock
        if far_active_pow > far_speech_thresh && mic_excess > 8e-6 {
            let drift_rescue = sh_err_excess < 0.35 * mic_excess && sh_err_pow < 0.85 * fg_err_pow;
            let steady_upgrade =
                !instant_dt && sh_err_pow < 0.94 * fg_err_pow && sh_err_excess < 0.65 * mic_excess;
            if drift_rescue || steady_upgrade {
                self.sh_better_streak = self.sh_better_streak.saturating_add(1);
                self.sh_worse_streak = 0;
                if self.sh_better_streak >= 2 {
                    self.weights_fg.clone_from_slice(&self.weights_sh);
                    self.sh_better_streak = 0;
                }
            } else if self.fg_converged && fg_err_excess < 0.25 * mic_excess {
                if sh_err_pow > 1.65 * fg_err_pow {
                    self.sh_worse_streak = self.sh_worse_streak.saturating_add(1);
                    if self.sh_worse_streak >= 3 {
                        self.weights_sh.clone_from_slice(&self.weights_fg);
                        self.sh_worse_streak = 0;
                    }
                }
            } else {
                self.sh_better_streak = self.sh_better_streak.saturating_sub(1);
                self.sh_worse_streak = self.sh_worse_streak.saturating_sub(1);
            }

            // Declare `fg_converged` when smoothed ABOVE-AMBIENT echo power drops by >= 4.0 dB (`< 0.40 * mic_excess_smooth`)!
            // Works identically on -64 dBFS studio headsets AND low-SNR -40 dBFS USB webcams!
            if !self.fg_converged
                && mic_excess_smooth > 1.2e-5
                && fg_err_excess_smooth < 0.40 * mic_excess_smooth
                && self.yhat_pow_smooth > 0.20 * mic_excess_smooth
            {
                self.fg_converged = true;
            }
        }

        // 6. Apply 480-sample Princen-Bradley Sine-WOLA Residual Echo Suppressor (100% artifact-free passthrough in silence)
        let aligned_slot = part_slots[PRE_DELAY_HOPS.min(NUM_PARTITIONS - 1)].or(part_slots[0]);
        let tail_slot = part_slots[NUM_PARTITIONS - 1];
        self.apply_wola_residual_suppressor(
            &err_fg_hop,
            &yhat_fg_hop,
            mic_hop,
            aligned_slot,
            tail_slot,
            far_echo_plausible,
            far_speech_now,
            out_hop,
        );
    }

    fn constrain_partition_pair(&mut self, p: usize, constrain_fg: bool) {
        let mut td = [0.0_f32; FFT_LEN];
        self.fft.inverse_real(&self.weights_sh[p], &mut td);
        td[HOP_48K..].fill(0.0);
        self.fft.forward_real(&td, &mut self.weights_sh[p]);
        cap_partition_bins(&mut self.weights_sh[p], 4.0);

        if constrain_fg {
            self.fft.inverse_real(&self.weights_fg[p], &mut td);
            td[HOP_48K..].fill(0.0);
            self.fft.forward_real(&td, &mut self.weights_fg[p]);
            cap_partition_bins(&mut self.weights_fg[p], 4.0);
        }
    }

    fn render_wola_passthrough(&mut self, mic_hop: &[f32; HOP_48K], out_hop: &mut [f32; HOP_48K]) {
        let mut win_td = [0.0_f32; FFT_LEN];
        for i in 0..HOP_48K {
            win_td[i] = self.wola_err_prev[i] * self.wola_window[i];
            win_td[HOP_48K + i] = mic_hop[i] * self.wola_window[HOP_48K + i];
        }
        self.wola_err_prev.copy_from_slice(mic_hop);
        self.wola_mic_prev.copy_from_slice(mic_hop);
        self.wola_yhat_prev.fill(0.0);

        for i in 0..HOP_48K {
            out_hop[i] = self.wola_synth_overlap[i] + win_td[i] * self.wola_window[i];
            self.wola_synth_overlap[i] = win_td[HOP_48K + i] * self.wola_window[HOP_48K + i];
        }
    }

    /// Adapts a unified `960`-tap (`0..480 ms`) `2 kHz` NLMS matched filter strictly during active far-end speech.
    /// Freezes adaptation during far-end silence and near-end double-talk so an active delay lock never drifts on room noise.
    fn update_delay_estimator_2k(
        &mut self,
        mic_hop_48k: &[f32; HOP_48K],
        cur_render_hop: u64,
        write_cnt: u64,
        instant_dt: bool,
        delay_render_active: bool,
    ) {
        let mut mic_2k = [0.0_f32; HOP_2K];
        decimate_48k_to_2k_whitened(
            mic_hop_48k,
            &mut self.mic_2k_lp,
            &mut self.mic_2k_prev,
            &mut mic_2k,
        );

        if !delay_render_active {
            return;
        }

        let avail_2k = (write_cnt as usize)
            .saturating_mul(HOP_2K)
            .min(MF_TAPS_2K + HOP_2K);
        if avail_2k < 24 {
            return;
        }

        // When `W_fg` IS converged, freeze both `mf_weights_2k` during double-talk AND lock `lag_hops`
        // (if the physical path ever actually jumps, `phantom_echo_streak` clears `fg_converged` in 20 ms!).
        if self.fg_converged && (instant_dt || self.dt_hangover_hops > 0) {
            return;
        }
        let mu_mf = if self.fg_converged {
            0.14_f32
        } else {
            0.42_f32
        };

        let lead_hops = cur_render_hop.saturating_sub(write_cnt) as usize;
        let min_valid_tap = (lead_hops * HOP_2K).max(2);
        let max_valid_tap = avail_2k.saturating_sub(HOP_2K).min(MF_TAPS_2K);
        if max_valid_tap <= min_valid_tap + 12 {
            return;
        }
        let span = max_valid_tap - min_valid_tap;
        let mic_2k_pow = mic_2k.iter().map(|s| s * s).sum::<f32>() / (HOP_2K as f32);

        let base_start_2k =
            (((cur_render_hop as usize).saturating_sub(1)) * HOP_2K) % DELAY_RING_2K;

        // Single unified `960`-tap (`480 ms`) `2 kHz` NLMS matched filter: all lags compete simultaneously,
        // eliminating periodic pitch-harmonic aliases at shorter lags while converging in < 150 ms!
        for (i, &y) in mic_2k.iter().enumerate() {
            let cur_pos = (base_start_2k + i) % DELAY_RING_2K;
            let anchor = if cur_pos >= max_valid_tap {
                cur_pos
            } else {
                cur_pos + DELAY_RING_2K
            };

            let mut y_hat = 0.0_f32;
            let mut raw_x_sq = 0.0_f32;
            for d in min_valid_tap..max_valid_tap {
                let x = self.far_2k_ring[anchor - d];
                y_hat += self.mf_weights_2k[d] * x;
                raw_x_sq += x * x;
            }
            let avg_far_2k = raw_x_sq / (span as f32);
            // Skip NLMS update when 480ms render window lacks active speech energy or when loud near-end speech dominates!
            if avg_far_2k < 4e-6 || mic_2k_pow > avg_far_2k * 20.0 + 1.2e-3 {
                continue;
            }

            let err = y - y_hat;
            let step = (mu_mf * err) / (raw_x_sq + 4.0e-4);
            for d in min_valid_tap..max_valid_tap {
                let x = self.far_2k_ring[anchor - d];
                self.mf_weights_2k[d] =
                    (self.mf_weights_2k[d] * 0.9994 + step * x).clamp(-4.0, 4.0);
            }
        }

        let mut best_tap = min_valid_tap;
        let mut best_sq = 0.0_f32;
        let mut sum_sq = 0.0_f32;

        for (d, &w) in self.mf_weights_2k[min_valid_tap..max_valid_tap]
            .iter()
            .enumerate()
        {
            let tap = min_valid_tap + d;
            let w2 = w * w;
            sum_sq += w2;
            if w2 > best_sq {
                best_sq = w2;
                best_tap = tap;
            }
        }

        let mean_sq = (sum_sq / (span as f32)).max(1e-10);
        let par = best_sq / mean_sq;

        if par >= 12.0 && best_sq >= 1.2e-4 {
            // Check only 4 ms (`8` taps) prior to `best_tap` at >= 50% amplitude (`0.25` power)
            // so we catch direct arrival without picking up pitch sidelobes!
            let direct_thresh_sq = best_sq * 0.28;
            let search_lo = best_tap.saturating_sub(8).max(min_valid_tap);
            let mut arrival_tap = best_tap;
            for (off, &w) in self.mf_weights_2k[search_lo..best_tap].iter().enumerate() {
                if w * w >= direct_thresh_sq {
                    arrival_tap = search_lo + off;
                    break;
                }
            }

            let est_ms = (arrival_tap as u32).div_ceil(2).clamp(1, 480) as u16;
            let arrival_hop = arrival_tap / HOP_2K;
            let target_lag_hops = arrival_hop
                .saturating_sub(PRE_DELAY_HOPS)
                .min(MAX_DELAY_HOPS);

            // Once `fg_converged` is proven, keep `lag_hops` rock-steady (only allow fine +/- 1 hop drift shift if peak nears edge);
            // large re-locks happen immediately whenever `!self.fg_converged` (cold start or after phantom-echo reset).
            if self.fg_converged {
                if arrival_hop > self.lag_hops && arrival_hop <= self.lag_hops + 10 {
                    self.estimated_delay_ms = est_ms;
                    self.delay_candidate_streak = 0;
                } else if arrival_hop == self.lag_hops || arrival_hop == self.lag_hops + 11 {
                    let drift_step = if target_lag_hops > self.lag_hops {
                        self.lag_hops + 1
                    } else {
                        self.lag_hops.saturating_sub(1)
                    };
                    if self.delay_candidate_hops == drift_step {
                        self.delay_candidate_streak = self.delay_candidate_streak.saturating_add(1);
                        if self.delay_candidate_streak >= 16 {
                            self.apply_lag_shift(drift_step);
                            self.estimated_delay_ms = est_ms;
                            self.delay_candidate_streak = 0;
                        }
                    } else {
                        self.delay_candidate_hops = drift_step;
                        self.delay_candidate_streak = 1;
                    }
                } else {
                    self.delay_candidate_streak = 0;
                }
            } else {
                self.estimated_delay_ms = est_ms;
                if target_lag_hops != self.lag_hops {
                    if self.delay_candidate_hops.abs_diff(target_lag_hops) <= 1 {
                        self.delay_candidate_streak = self.delay_candidate_streak.saturating_add(1);
                    } else {
                        self.delay_candidate_hops = target_lag_hops;
                        self.delay_candidate_streak = 1;
                    }

                    if self.delay_candidate_streak >= 2 {
                        self.apply_lag_shift(target_lag_hops);
                        self.delay_candidate_streak = 0;
                    }
                } else {
                    self.delay_candidate_streak = 0;
                }
            }
        }
    }

    fn apply_lag_shift(&mut self, new_lag_hops: usize) {
        let delta = (new_lag_hops as isize) - (self.lag_hops as isize);
        self.lag_hops = new_lag_hops;
        self.hops_since_path_shift = 0;
        for p in &mut self.sh_tail_grad_acc {
            p.fill(Complex32::default());
        }
        for p in &mut self.fg_tail_grad_acc {
            p.fill(Complex32::default());
        }

        if delta.unsigned_abs() <= 4 {
            shift_partitions(&mut self.weights_fg, delta);
            shift_partitions(&mut self.weights_sh, delta);
        } else {
            for p in &mut self.weights_fg {
                p.fill(Complex32::default());
            }
            for p in &mut self.weights_sh {
                p.fill(Complex32::default());
            }
            self.fg_converged = false;
            self.erle_bin.fill(1.6);
            self.sh_better_streak = 0;
            self.sh_worse_streak = 0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_wola_residual_suppressor(
        &mut self,
        err_hop: &[f32; HOP_48K],
        yhat_hop: &[f32; HOP_48K],
        mic_hop: &[f32; HOP_48K],
        aligned_slot: Option<usize>,
        tail_slot: Option<usize>,
        far_echo_plausible: bool,
        far_speech_now: bool,
        out_hop: &mut [f32; HOP_48K],
    ) {
        let mut e_td = [0.0_f32; FFT_LEN];
        let mut yh_td = [0.0_f32; FFT_LEN];
        let mut m_td = [0.0_f32; FFT_LEN];

        for i in 0..HOP_48K {
            let w0 = self.wola_window[i];
            let w1 = self.wola_window[HOP_48K + i];
            e_td[i] = self.wola_err_prev[i] * w0;
            e_td[HOP_48K + i] = err_hop[i] * w1;

            yh_td[i] = self.wola_yhat_prev[i] * w0;
            yh_td[HOP_48K + i] = yhat_hop[i] * w1;

            m_td[i] = self.wola_mic_prev[i] * w0;
            m_td[HOP_48K + i] = mic_hop[i] * w1;
        }
        self.wola_err_prev.copy_from_slice(err_hop);
        self.wola_yhat_prev.copy_from_slice(yhat_hop);
        self.wola_mic_prev.copy_from_slice(mic_hop);

        let mut e_spec = [Complex32::default(); FREQ_BINS];
        let mut yh_spec = [Complex32::default(); FREQ_BINS];
        let mut m_spec = [Complex32::default(); FREQ_BINS];
        self.fft.forward_real(&e_td, &mut e_spec);
        self.fft.forward_real(&yh_td, &mut yh_spec);
        self.fft.forward_real(&m_td, &mut m_spec);

        if far_echo_plausible {
            if let Some(ts) = tail_slot {
                let x_tail = &self.render_spec_hist[ts];
                for k in 0..FREQ_BINS {
                    self.reverb_tail_psd[k] =
                        0.82 * self.reverb_tail_psd[k] + 0.18 * x_tail[k].norm_sq();
                }
            }
        } else {
            for r in &mut self.reverb_tail_psd {
                *r *= 0.80;
            }
        }

        // Update per-bin ambient noise floor PSD during far-end silence (works on -65 dBFS headsets AND -40 dBFS webcams!)
        if !far_echo_plausible && self.mic_pow_smooth <= self.ambient_mic_pow * 2.8 + 2e-6 {
            for k in 0..FREQ_BINS {
                let pm = m_spec[k].norm_sq();
                if self.noise_floor_psd[k] <= 1e-5 {
                    self.noise_floor_psd[k] = 0.65 * self.noise_floor_psd[k] + 0.35 * pm;
                } else if pm < self.noise_floor_psd[k] {
                    self.noise_floor_psd[k] = 0.80 * self.noise_floor_psd[k] + 0.20 * pm;
                } else {
                    self.noise_floor_psd[k] = 0.985 * self.noise_floor_psd[k] + 0.015 * pm;
                }
            }
        }

        let mut sum_e = 0.0_f32;
        let mut sum_yh = 0.0_f32;
        let mut sum_m = 0.0_f32;
        let mut sum_x = 0.0_f32;
        let mut sum_nl = 0.0_f32;
        let mut sum_pred_res = 0.0_f32;
        let mut sum_amb = 0.0_f32;

        for k in 2..85 {
            let pe = e_spec[k].norm_sq();
            let pyh = yh_spec[k].norm_sq();
            let pm = m_spec[k].norm_sq();
            sum_e += pe;
            sum_yh += pyh;
            sum_m += pm;
            sum_amb += self.noise_floor_psd[k];

            if far_speech_now {
                if let Some(aslot) = aligned_slot {
                    let x_c = self.render_spec_hist[aslot][k];
                    let px = x_c.norm_sq();
                    sum_x += px;
                    sum_nl += self.render_nl_spec_hist[aslot][k];

                    let cross = e_spec[k].mul_conj(x_c);
                    self.coh_xe_re[k] = 0.86 * self.coh_xe_re[k] + 0.14 * cross.re;
                    self.coh_xe_im[k] = 0.86 * self.coh_xe_im[k] + 0.14 * cross.im;
                    self.coh_xx[k] = 0.86 * self.coh_xx[k] + 0.14 * px;
                    self.coh_ee[k] = 0.86 * self.coh_ee[k] + 0.14 * pe;
                }
            }

            let r_lin = pyh / self.erle_bin[k].max(0.08);
            let r_rev = self.reverb_tail_psd[k] * self.coupling_gain * 0.08;
            let r_nl = if far_echo_plausible {
                aligned_slot
                    .map(|s| self.render_nl_spec_hist[s][k] * self.nl_coupling)
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            sum_pred_res += r_lin + r_rev + r_nl;
        }

        // Reverberant far-end hold envelope (`~85 ms` decay) gated strictly on genuine far-end speech!
        let cur_echo_est = if far_speech_now {
            sum_yh.max(sum_x * self.coupling_gain)
        } else {
            0.0
        };
        if cur_echo_est > self.far_echo_hold_pow {
            self.far_echo_hold_pow = 0.50 * self.far_echo_hold_pow + 0.50 * cur_echo_est;
        } else {
            self.far_echo_hold_pow *= 0.90;
        }
        let hold_thresh = (sum_amb * 0.22).max(0.04);
        let far_active = far_echo_plausible || self.far_echo_hold_pow > hold_thresh;

        let mut mean_coh = 0.0_f32;
        for k in 4..48 {
            let num = self.coh_xe_re[k] * self.coh_xe_re[k] + self.coh_xe_im[k] * self.coh_xe_im[k];
            let den = self.coh_xx[k] * self.coh_ee[k] + 1e-12;
            mean_coh += (num / den).clamp(0.0, 1.0);
        }
        mean_coh /= 44.0;

        let sum_e_excess = (sum_e - sum_amb * 1.25).max(0.0);
        let sum_m_excess = (sum_m - sum_amb * 1.25).max(0.0);

        // Coherence & ambient-excess single-talk echo detector works at ERL = -6 dB AND on -40 dBFS webcams!
        let single_talk_echo = far_active
            && ((self.fg_converged && sum_e_excess < 0.32 * (sum_yh + 1e-6))
                || (!self.fg_converged && sum_x > 0.25 && mean_coh > 0.22));

        if single_talk_echo && sum_x > 0.25 {
            let inst_coup = (sum_m_excess.max(sum_m * 0.15) / (sum_x + 1e-5)).clamp(0.01, 12.0);
            self.coupling_gain = 0.86 * self.coupling_gain + 0.14 * inst_coup;
            if self.fg_converged && sum_nl > 1e-4 {
                let inst_nl = ((sum_e_excess * 0.85) / (sum_nl + 1e-6)).clamp(0.005, 8.0);
                self.nl_coupling = 0.88 * self.nl_coupling + 0.12 * inst_nl;
            }
        }

        let near_to_res_ratio = if self.fg_converged {
            sum_e_excess / (sum_pred_res + sum_amb * 0.35 + 1e-5)
        } else if mean_coh < 0.18 && sum_e_excess > sum_x * self.coupling_gain * 1.6 + 2.5 {
            4.0
        } else {
            0.8
        };

        let raw_dt = if !far_active {
            sum_e_excess > (sum_amb * 0.8).max(1.2)
        } else if self.fg_converged {
            // Require genuine near-end speech power above both ambient noise AND end-of-word room reverb decay!
            near_to_res_ratio > self.tuning.dt_ratio_threshold
                && sum_e_excess > 0.36 * sum_m_excess
                && sum_e_excess > 0.14 * self.far_echo_hold_pow + 1.5
                && sum_e <= 1.15 * sum_m + 0.5
        } else {
            near_to_res_ratio > 3.5 && sum_e_excess > 6.0
        };

        if raw_dt {
            self.dt_hangover_hops = 16; // 80 ms hangover
        } else {
            self.dt_hangover_hops = self.dt_hangover_hops.saturating_sub(1);
        }
        let target_dt = if raw_dt {
            1.0
        } else if self.dt_hangover_hops > 0 {
            0.70
        } else {
            0.0
        };
        self.dt_prob_smooth = if target_dt > self.dt_prob_smooth {
            0.45 * self.dt_prob_smooth + 0.55 * target_dt
        } else {
            0.78 * self.dt_prob_smooth + 0.22 * target_dt
        };

        if far_active && self.fg_converged && self.dt_prob_smooth < 0.15 && sum_yh > 0.05 {
            for k in 0..FREQ_BINS {
                let pyh = yh_spec[k].norm_sq();
                let pe = e_spec[k].norm_sq();
                let nf = self.noise_floor_psd[k];
                if pyh > nf * 1.5 || pe > nf * 2.5 {
                    let pe_excess = (pe - 0.85 * nf).max(1e-9);
                    let inst = (pyh / pe_excess).clamp(0.08, 64.0);
                    if inst < self.erle_bin[k] {
                        self.erle_bin[k] = 0.55 * self.erle_bin[k] + 0.45 * inst;
                    } else {
                        self.erle_bin[k] = 0.93 * self.erle_bin[k] + 0.07 * inst;
                    }
                }
            }
        }

        let over_sub = self.tuning.res_over_sub_single * (1.0 - 0.72 * self.dt_prob_smooth);
        let g_floor = self.tuning.res_floor_single
            + (self.tuning.res_floor_double_talk - self.tuning.res_floor_single)
                * self.dt_prob_smooth;
        // On noisy USB webcams (> -50 dBFS room floor), preserve natural background noise floor instead of black-hole gating!
        let preserve_natural_room_tone = self.ambient_mic_pow > 1.0e-5;

        let mut time_smoothed_gain = [1.0_f32; FREQ_BINS];
        for k in 0..FREQ_BINS {
            let pe = e_spec[k].norm_sq();
            let gain = if !far_active {
                1.0
            } else {
                let pyh = yh_spec[k].norm_sq();
                let r_echo = if self.fg_converged {
                    let r_lin = pyh / self.erle_bin[k].max(0.08);
                    let r_rev = (self.reverb_tail_psd[k] * self.coupling_gain * 0.14)
                        + (self.far_echo_hold_pow / 80.0) * 0.04;
                    let r_nl = aligned_slot
                        .map(|s| {
                            self.render_nl_spec_hist[s][k]
                                * (self.nl_coupling + self.tuning.nl_harmonic_weight)
                        })
                        .unwrap_or(0.0);
                    r_lin + r_rev + r_nl
                } else {
                    let px = aligned_slot
                        .map(|s| self.render_spec_hist[s][k].norm_sq())
                        .unwrap_or(0.0);
                    px * self.coupling_gain.max(0.45) * 1.6 + pyh * 0.9
                };

                let hf_boost = if k > 70 && self.dt_prob_smooth < 0.25 {
                    1.6
                } else {
                    1.0
                };
                let eff_echo = r_echo * over_sub * hf_boost;
                let clean_est = (pe - eff_echo).max(0.0);
                let wiener = clean_est / (clean_est + eff_echo + 1e-12);
                let eff_floor = if preserve_natural_room_tone {
                    ((self.noise_floor_psd[k] * 0.85) / (pe + 1e-12))
                        .sqrt()
                        .clamp(g_floor, 0.88)
                } else {
                    g_floor
                };
                wiener.clamp(eff_floor, 1.0)
            };

            let smoothed = if !far_active && self.prev_gain[k] > 0.96 {
                1.0
            } else if gain < self.prev_gain[k] {
                0.35 * self.prev_gain[k] + 0.65 * gain
            } else {
                0.65 * self.prev_gain[k] + 0.35 * gain
            };
            self.prev_gain[k] = smoothed;
            time_smoothed_gain[k] = smoothed;
        }

        // Smooth ONLY real magnitude gains across adjacent bins (NEVER complex `re/im`, which causes 200 Hz WOLA modulation!)
        let mut final_gains = time_smoothed_gain;
        if far_active {
            for k in 1..(FREQ_BINS - 1) {
                if time_smoothed_gain[k] < 0.80 {
                    final_gains[k] = 0.65 * time_smoothed_gain[k]
                        + 0.175 * (time_smoothed_gain[k - 1] + time_smoothed_gain[k + 1]);
                }
            }
        }

        let mut out_spec = [Complex32::default(); FREQ_BINS];
        let mut post_res_pow = 0.0_f32;
        for k in 0..FREQ_BINS {
            let fg = final_gains[k];
            // Only synthesize low-level CNG on ultra-quiet mics (`<= -50 dBFS`); noisy webcams already retain natural room tone!
            let cng_scale = if !preserve_natural_room_tone && far_active {
                ((1.0 - fg * fg).max(0.0) * self.noise_floor_psd[k] * 0.25).sqrt()
            } else {
                0.0
            };
            let n_re = if cng_scale > 0.0 {
                self.next_cng_bipolar() * cng_scale
            } else {
                0.0
            };
            let n_im = if cng_scale > 0.0 && k != 0 && k != FFT_LEN / 2 {
                self.next_cng_bipolar() * cng_scale
            } else {
                0.0
            };

            out_spec[k] = Complex32::new(e_spec[k].re * fg + n_re, e_spec[k].im * fg + n_im);
            if (2..85).contains(&k) {
                post_res_pow += out_spec[k].norm_sq();
            }
        }

        if far_speech_now && self.dt_prob_smooth < 0.20 && sum_m_excess > 0.20 {
            let post_excess = (post_res_pow - sum_amb * 0.90).max(sum_m_excess * 1e-4 + 1e-7);
            let total_ratio = (sum_m_excess / post_excess).max(1.0);
            let erle_db = (10.0 * total_ratio.log10()).min(58.0);
            self.erle_db_smoothed = 0.88 * self.erle_db_smoothed + 0.12 * erle_db;
        }

        let mut synth_td = [0.0_f32; FFT_LEN];
        self.fft.inverse_real(&out_spec, &mut synth_td);
        for i in 0..HOP_48K {
            let s = self.wola_synth_overlap[i] + synth_td[i] * self.wola_window[i];
            out_hop[i] = s.clamp(-1.0, 1.0);
            self.wola_synth_overlap[i] = synth_td[HOP_48K + i] * self.wola_window[HOP_48K + i];
        }
    }

    #[inline]
    fn next_cng_bipolar(&mut self) -> f32 {
        let mut x = self.cng_rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.cng_rng = x;
        let bits = (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as u32;
        (bits as f32 / 8_388_608.0) - 1.0
    }
}

#[inline]
fn cap_partition_bins(bins: &mut [Complex32; FREQ_BINS], max_mag: f32) {
    let max_sq = max_mag * max_mag;
    for c in bins.iter_mut() {
        let nsq = c.norm_sq();
        if nsq > max_sq {
            let scale = max_mag / nsq.sqrt();
            c.re *= scale;
            c.im *= scale;
        }
    }
}

fn shift_partitions(weights: &mut [[Complex32; FREQ_BINS]], delta_hops: isize) {
    let n = weights.len();
    if delta_hops > 0 {
        let d = (delta_hops as usize).min(n);
        for p in 0..(n - d) {
            weights[p] = weights[p + d];
        }
        for slot in &mut weights[(n - d)..n] {
            slot.fill(Complex32::default());
        }
    } else if delta_hops < 0 {
        let d = (delta_hops.unsigned_abs()).min(n);
        for p in (d..n).rev() {
            weights[p] = weights[p - d];
        }
        for slot in &mut weights[..d] {
            slot.fill(Complex32::default());
        }
    }
}

/// Anti-aliased `24:1` (`48 kHz -> 2 kHz`) decimation + 1st-order pre-emphasis (`1 - 0.84 z^-1`)
/// focusing speech energy into `200 .. 950 Hz` for sharp, pitch-decorrelated NLMS impulse peaks.
fn decimate_48k_to_2k_whitened(
    src_48k: &[f32; HOP_48K],
    lp_state: &mut f32,
    prev_2k: &mut f32,
    dst_2k: &mut [f32; HOP_2K],
) {
    for (k, out) in dst_2k.iter_mut().enumerate() {
        let base = k * DECIM_FACTOR_2K;
        let mut acc = 0.0_f32;
        for j in 0..DECIM_FACTOR_2K {
            *lp_state = 0.88 * (*lp_state) + 0.12 * src_48k[base + j];
            acc += *lp_state;
        }
        let s = acc / (DECIM_FACTOR_2K as f32);
        *out = s - 0.84 * (*prev_2k);
        *prev_2k = s;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn fft512_roundtrips_real_signal_accurately() {
        let fft = Fft512::new();
        let mut src = [0.0_f32; FFT_LEN];
        for (i, s) in src.iter_mut().enumerate() {
            *s = 0.6 * (2.0 * PI * 7.0 * (i as f32) / (FFT_LEN as f32)).sin()
                - 0.3 * (2.0 * PI * 63.0 * (i as f32) / (FFT_LEN as f32)).cos();
        }
        let mut spec = [Complex32::default(); FREQ_BINS];
        let mut dst = [0.0_f32; FFT_LEN];
        fft.forward_real(&src, &mut spec);
        fft.inverse_real(&spec, &mut dst);
        for i in 0..FFT_LEN {
            assert!((src[i] - dst[i]).abs() < 1e-5, "fft mismatch at {i}");
        }
    }

    #[test]
    fn cancels_delayed_far_end_echo_by_more_than_18_db() {
        let mut aec = Aec3Pipeline::new();
        let delay_blocks = 12usize; // 120 ms true delay while passing 40 ms hint!
        let mut delay_line: VecDeque<[i16; 480]> = VecDeque::from(vec![[0i16; 480]; delay_blocks]);

        let mut raw_energy = 0.0_f64;
        let mut out_energy = 0.0_f64;

        for block in 0..120usize {
            let mut far = [0i16; 480];
            for (i, s) in far.iter_mut().enumerate() {
                let t = ((block * 480 + i) as f32) / 48_000.0;
                // Modulated prosody + harmonic speech-like chord so delay is uniquely identifiable across 0..480 ms
                let env = ((2.0 * PI * 3.2 * t).sin() + 0.45).clamp(0.0, 1.0);
                let f0 = 260.0 + 55.0 * (2.0 * PI * 1.9 * t).sin();
                let sig = (0.45 * (2.0 * PI * f0 * t).sin()
                    + 0.30 * (2.0 * PI * (f0 * 2.7) * t).sin()
                    + 0.20 * (2.0 * PI * (f0 * 7.5) * t).sin())
                    * env;
                *s = (sig * 12_000.0) as i16;
            }
            aec.analyze_render_10ms(&far, 40);
            delay_line.push_back(far);
            let delayed = delay_line.pop_front().unwrap();

            let mut mic = [0i16; 480];
            for i in 0..480 {
                let prev = if i >= 6 { delayed[i - 6] as i32 } else { 0 };
                mic[i] = ((delayed[i] as i32 * 55 + prev * 22) / 100) as i16;
            }
            if block >= 75 {
                raw_energy += mic.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>();
            }
            aec.process_capture_10ms(&mut mic);
            if block >= 75 {
                out_energy += mic.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>();
            }
        }

        let attenuation = (10.0 * (raw_energy.max(1.0) / out_energy.max(1.0)).log10()) as f32;
        assert!(
            attenuation >= 28.0,
            "expected >= 28 dB echo attenuation, got {attenuation:.2} dB"
        );
    }

    #[test]
    fn double_talk_preserves_near_end_speech() {
        let mut aec = Aec3Pipeline::new();
        let mut orig_energy = 0.0_f64;
        let mut out_energy = 0.0_f64;

        for block in 0..20usize {
            let mut far = [0i16; 480];
            let mut near = [0i16; 480];
            for i in 0..480 {
                let t = ((block * 480 + i) as f32) / 48_000.0;
                far[i] = ((2.0 * PI * 500.0 * t).sin() * 2_000.0) as i16;
                near[i] = ((2.0 * PI * 660.0 * t).sin() * 14_000.0) as i16;
            }
            if block >= 4 {
                orig_energy += near.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>();
            }
            aec.analyze_render_10ms(&far, 40);
            aec.process_capture_10ms(&mut near);
            if block >= 4 {
                out_energy += near.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>();
            }
        }
        let orig_db = 10.0 * (orig_energy / (16.0 * 480.0)).log10() as f32;
        let out_db = 10.0 * (out_energy / (16.0 * 480.0)).log10() as f32;

        assert!(
            (orig_db - out_db).abs() < 2.2,
            "near-end speech distorted during double-talk: orig={orig_db:.2} dB, out={out_db:.2} dB"
        );
    }
}
