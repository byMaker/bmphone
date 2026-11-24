//! MODULE_CONTRACT: Realistic acoustic room, micro-speaker nonlinearity, PipeWire/RTP burst jitter, and double-talk benchmark suite for `Aec3Pipeline`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; deterministic PRNG and formant speech synthesis; evaluates ERLE (dB), cold-start suppression (dB), double-talk near-end SDR (dB), and path-change re-lock speed.
//! SAFETY_AND_RT: Offline test/benchmark harness; zero hardware device access required.

#![forbid(unsafe_code)]

use std::f32::consts::PI;

use bmphone_audio::{Aec3Pipeline, Aec3Tuning, CANONICAL_SAMPLE_RATE_HZ};

/// Deterministic xorshift64* PRNG for reproducible speech fricatives, room tails, and mic noise.
#[derive(Clone)]
struct Rng64(u64);

impl Rng64 {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `[-1.0, 1.0]`.
    fn next_f32_bipolar(&mut self) -> f32 {
        let bits = (self.next_u64() >> 40) as u32;
        (bits as f32 / 8_388_608.0) - 1.0
    }
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn bandpass_resonator(freq_hz: f32, q: f32, fs: f32) -> Self {
        let w0 = 2.0 * PI * (freq_hz / fs).clamp(0.002, 0.48);
        let alpha = w0.sin() / (2.0 * q.max(0.3));
        let b0 = alpha;
        let b1 = 0.0;
        let b2 = -alpha;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * w0.cos();
        let a2 = 1.0 - alpha;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Synthesizes fullband (`100 Hz .. 12 kHz`) syllabic speech with voiced formants, pitch prosody,
/// unvoiced sibilant bursts (`4..10 kHz`), and natural inter-word pauses.
struct SpeechTalker {
    rng: Rng64,
    sample_idx: u64,
    base_f0: f32,
    glottal_phase: f32,
    f1: Biquad,
    f2: Biquad,
    f3: Biquad,
    sib: Biquad,
    env_smooth: f32,
}

impl SpeechTalker {
    fn new(seed: u64, base_f0_hz: f32) -> Self {
        let fs = CANONICAL_SAMPLE_RATE_HZ as f32;
        Self {
            rng: Rng64::new(seed),
            sample_idx: 0,
            base_f0: base_f0_hz,
            glottal_phase: 0.0,
            f1: Biquad::bandpass_resonator(520.0, 4.5, fs),
            f2: Biquad::bandpass_resonator(1_650.0, 5.5, fs),
            f3: Biquad::bandpass_resonator(2_850.0, 6.0, fs),
            sib: Biquad::bandpass_resonator(6_400.0, 1.8, fs),
            env_smooth: 0.0,
        }
    }

    fn fill_block(&mut self, out: &mut [f32], target_rms: f32) {
        let fs = CANONICAL_SAMPLE_RATE_HZ as f32;
        let t_block = (self.sample_idx as f32) / fs;

        // Time-varying vowel formant trajectory per 10 ms block
        let f1_hz = 420.0 + 260.0 * (2.0 * PI * 1.7 * t_block).sin();
        let f2_hz = 1_450.0 + 620.0 * (2.0 * PI * 1.1 * t_block + 0.8).cos();
        let f3_hz = 2_750.0 + 380.0 * (2.0 * PI * 0.7 * t_block + 1.9).sin();
        self.f1.b0 = Biquad::bandpass_resonator(f1_hz, 4.5, fs).b0;
        self.f1.b2 = -self.f1.b0;
        self.f1.a1 = Biquad::bandpass_resonator(f1_hz, 4.5, fs).a1;
        self.f1.a2 = Biquad::bandpass_resonator(f1_hz, 4.5, fs).a2;

        self.f2.b0 = Biquad::bandpass_resonator(f2_hz, 5.5, fs).b0;
        self.f2.b2 = -self.f2.b0;
        self.f2.a1 = Biquad::bandpass_resonator(f2_hz, 5.5, fs).a1;
        self.f2.a2 = Biquad::bandpass_resonator(f2_hz, 5.5, fs).a2;

        self.f3.b0 = Biquad::bandpass_resonator(f3_hz, 6.0, fs).b0;
        self.f3.b2 = -self.f3.b0;
        self.f3.a1 = Biquad::bandpass_resonator(f3_hz, 6.0, fs).a1;
        self.f3.a2 = Biquad::bandpass_resonator(f3_hz, 6.0, fs).a2;

        for s in out.iter_mut() {
            let t = (self.sample_idx as f32) / fs;
            self.sample_idx += 1;

            // Phrase & syllable prosody (active ~82% of time with natural micro-pauses)
            let syll = (2.0 * PI * 3.8 * t).sin() * 0.5 + 0.5;
            let phrase = ((2.0 * PI * 0.42 * t + 0.4).sin() + 0.65).clamp(0.0, 1.0);
            let gate = if phrase > 0.08 {
                (0.25 + 0.75 * syll.powf(0.65)) * phrase.min(1.0)
            } else {
                0.0
            };
            self.env_smooth = 0.995 * self.env_smooth + 0.005 * gate;

            let f0 = self.base_f0 * (1.0 + 0.14 * (2.0 * PI * 1.3 * t).sin());
            self.glottal_phase += f0 / fs;
            if self.glottal_phase >= 1.0 {
                self.glottal_phase -= 1.0;
            }
            // Rich harmonic glottal sawtooth/pulse blend (harmonics up to 8 kHz)
            let p = self.glottal_phase;
            let glottal = if p < 0.38 {
                0.5 * (1.0 - (PI * p / 0.38).cos())
            } else if p < 0.52 {
                (PI * (p - 0.38) / 0.28).cos()
            } else {
                0.0
            } - 0.26;

            let noise = self.rng.next_f32_bipolar();
            let voiced = self.f1.tick(glottal) * 1.35
                + self.f2.tick(glottal) * 0.85
                + self.f3.tick(glottal) * 0.48
                + glottal * 0.18;

            // Consonant fricative / sibilant bursts on syllable transitions
            let sib_env = ((2.0 * PI * 3.8 * t + 1.4).sin()).max(0.0).powi(4);
            let unvoiced = self.sib.tick(noise) * sib_env * 0.65;

            *s = (voiced + unvoiced) * self.env_smooth * (target_rms * 3.1);
        }
    }
}

/// Simulated physical room echo path with configurable bulk delay, 48-tap dense/sparse RIR (`RT60 ~ 200 ms`),
/// optional micro-speaker THD nonlinearity, and optional sample clock skew.
struct AcousticEchoChannel {
    ring: Vec<f32>,
    write_pos: usize,
    bulk_delay_samples: usize,
    taps: Vec<(usize, f32)>,
    erl_linear: f32,
    nonlinear_thd: f32,
    drift_ppm: f32,
    read_frac: f64,
}

impl AcousticEchoChannel {
    fn new(delay_ms: f32, erl_db: f32, rt60_ms: f32, nonlinear_thd: f32, drift_ppm: f32) -> Self {
        let cap = 48_000; // 1.0 second history @ 48 kHz
        let bulk_delay_samples = ((delay_ms * 48.0).round() as usize).clamp(48, 22_000);
        // Realistic office/laptop multi-reflection RIR normalized to unit energy before `erl_db`
        let mut raw_taps = Vec::new();
        let early = [
            (0usize, 1.00_f32),
            (31, -0.46),
            (79, 0.34),
            (163, -0.26),
            (281, 0.21),
            (419, -0.17),
            (612, 0.14),
            (887, -0.11),
        ];
        raw_taps.extend_from_slice(&early);

        let mut rng = Rng64::new(0xAEC3_2026);
        if rt60_ms > 15.0 {
            let tau = (rt60_ms / 1_000.0) / 6.9078; // exp(-t/tau) = 10^(-3) at RT60
            let max_tail_samples = ((rt60_ms * 0.75 * 48.0) as usize).min(9_600);
            let mut offset = 1_020usize;
            while offset < max_tail_samples {
                let t_sec = (offset as f32) / 48_000.0;
                let amp = (-t_sec / tau).exp() * 0.11 * rng.next_f32_bipolar();
                raw_taps.push((offset, amp));
                offset += 97; // Prime-spaced diffuse reflections (~2 ms density)
            }
        }

        let norm = raw_taps
            .iter()
            .map(|(_, g)| g * g)
            .sum::<f32>()
            .sqrt()
            .max(1e-6);
        for (_, g) in &mut raw_taps {
            *g /= norm;
        }
        // Positive `erl_db` = echo quieter than render; negative `erl_db` = echo amplified above render!
        let erl_linear = 10.0_f32.powf(-erl_db / 20.0);

        Self {
            ring: vec![0.0; cap],
            write_pos: 0,
            bulk_delay_samples,
            taps: raw_taps,
            erl_linear,
            nonlinear_thd,
            drift_ppm,
            read_frac: 0.0,
        }
    }

    fn set_delay_ms(&mut self, delay_ms: f32) {
        self.bulk_delay_samples = ((delay_ms * 48.0).round() as usize).clamp(48, 22_000);
    }

    fn push_speaker_and_capture_echo(&mut self, spk_48k: &[i16], echo_out: &mut [f32]) {
        let cap = self.ring.len();
        for &s in spk_48k {
            let x = (s as f32) / 32_768.0;
            // Optional AC-coupled micro-speaker harmonic distortion (even 2nd + odd 3rd harmonic saturation)
            let driven = if self.nonlinear_thd > 0.0 {
                let k = self.nonlinear_thd;
                let even_harm = x * x - 0.02;
                let asym = x + k * 0.85 * even_harm + k * 1.4 * x * x * x;
                let gain = 1.0 + 1.8 * k;
                (asym * gain).tanh() / gain.tanh()
            } else {
                x
            };
            self.ring[self.write_pos] = driven;
            self.write_pos = (self.write_pos + 1) % cap;
        }

        let n_len = echo_out.len();
        let step_drift = (self.drift_ppm as f64) * 1e-6;
        for (i, out) in echo_out.iter_mut().enumerate() {
            self.read_frac += step_drift;
            let back_from_end = (n_len - i) + self.bulk_delay_samples;
            let exact_pos =
                (self.write_pos as f64) + (cap as f64) - (back_from_end as f64) + self.read_frac;
            let base_idx = (exact_pos.floor() as usize) % cap;
            let frac = (exact_pos - exact_pos.floor()) as f32;

            let mut acc = 0.0_f32;
            for &(tap_off, gain) in &self.taps {
                let idx0 = (base_idx + cap - tap_off) % cap;
                let idx1 = (idx0 + 1) % cap;
                let s = self.ring[idx0] + (self.ring[idx1] - self.ring[idx0]) * frac;
                acc += s * gain;
            }
            *out = acc * self.erl_linear;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ScenarioMetrics {
    name: &'static str,
    cold_erle_db: f32,
    steady_erle_db: f32,
    dt_echo_supp_db: f32,
    dt_near_sdr_db: f32,
    reported_delay_ms: u16,
    lin_erle_end_db: f32,
    fg_conv: bool,
}

fn energy_sum(xs: &[f32]) -> f64 {
    xs.iter().map(|&v| (v as f64) * (v as f64)).sum()
}

fn f32_to_i16_block(src: &[f32; 480]) -> [i16; 480] {
    let mut out = [0i16; 480];
    for i in 0..480 {
        out[i] = (src[i] * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
    }
    out
}

/// Runs a 6.0-second (`600` x `10 ms` blocks) call scenario:
/// - `0.0 .. 0.6 s`: Cold start far-end speech only
/// - `0.6 .. 3.4 s`: Steady-state far-end speech only (optional echo-path jump at `2.0 s`)
/// - `3.4 .. 5.2 s`: Simultaneous Double-Talk (far-end + near-end speaking together)
/// - `5.2 .. 6.0 s`: Post-double-talk far-end speech only (verifies filter didn't diverge!)
#[allow(clippy::too_many_arguments)]
fn run_scenario_with_tuning(
    tuning: Aec3Tuning,
    verbose_trace: bool,
    name: &'static str,
    true_delay_ms: f32,
    hint_delay_ms: u16,
    jitter_hint_rtp: bool,
    erl_db: f32,
    rt60_ms: f32,
    nonlinear_thd: f32,
    drift_ppm: f32,
    mid_call_jump_to_ms: Option<f32>,
    near_sir_db: f32,
) -> ScenarioMetrics {
    let mut aec = Aec3Pipeline::with_tuning(tuning);
    let mut far_talker = SpeechTalker::new(0x1111_2222, 132.0);
    let mut near_talker = SpeechTalker::new(0x3333_4444, 218.0);
    let mut noise_rng = Rng64::new(0x9999_AAAA);
    let mut room =
        AcousticEchoChannel::new(true_delay_ms, erl_db, rt60_ms, nonlinear_thd, drift_ppm);

    let mut cold_echo_in = 0.0_f64;
    let mut cold_echo_out = 0.0_f64;
    let mut steady_echo_in = 0.0_f64;
    let mut steady_echo_out = 0.0_f64;

    let mut dt_echo_in = 0.0_f64;
    let mut dt_err_vs_near = 0.0_f64;
    let mut dt_near_ref = 0.0_f64;
    let mut near_wola_delay_240 = [0.0_f32; 240];

    // Optional realistic 20 ms RTP render burst buffer (0 blocks on odd ticks, 2 blocks on even ticks)
    let mut pending_rtp_render: Option<[i16; 480]> = None;

    for block_idx in 0..600usize {
        if let Some(new_delay) = mid_call_jump_to_ms {
            if block_idx == 200 {
                room.set_delay_ms(new_delay);
            }
        }

        let mut far_f = [0.0_f32; 480];
        far_talker.fill_block(&mut far_f, 0.14); // ~ -17 dBFS conversational RMS
        let far_i16 = f32_to_i16_block(&far_f);

        let mut echo_f = [0.0_f32; 480];
        room.push_speaker_and_capture_echo(&far_i16, &mut echo_f);

        let in_double_talk = (340..520).contains(&block_idx);
        let mut near_f = [0.0_f32; 480];
        if in_double_talk {
            let echo_rms = (energy_sum(&echo_f) / 480.0).sqrt() as f32;
            let near_rms =
                (echo_rms.max(0.04) * 10.0_f32.powf(near_sir_db / 20.0)).clamp(0.03, 0.24);
            near_talker.fill_block(&mut near_f, near_rms);
        }

        let mut mic_f = [0.0_f32; 480];
        for i in 0..480 {
            let ambient = noise_rng.next_f32_bipolar() * 0.0006; // ~ -64 dBFS mic floor
            mic_f[i] = echo_f[i] + near_f[i] + ambient;
        }
        let mut mic_i16 = f32_to_i16_block(&mic_f);

        // Simulate RTP 20 ms burst arrival + fluctuating software SPSC fill hint if enabled
        if jitter_hint_rtp {
            if let Some(prev_far) = pending_rtp_render.take() {
                let h1 = hint_delay_ms.saturating_sub(10);
                let h2 = hint_delay_ms.saturating_add(10);
                aec.analyze_render_10ms(&prev_far, h1);
                aec.analyze_render_10ms(&far_i16, h2);
            } else {
                pending_rtp_render = Some(far_i16);
            }
        } else {
            aec.analyze_render_10ms(&far_i16, hint_delay_ms);
        }

        aec.process_capture_10ms(&mut mic_i16);

        if verbose_trace
            && name.starts_with("2.")
            && matches!(block_idx, 30 | 80 | 160 | 260 | 330 | 450 | 590)
        {
            let (lag, conv, lin_db, tot_db, dt_p) = aec.debug_state();
            println!(
                "  [trace S2 blk={block_idx:3}] lag_hops={lag:2} conv={conv:5} lin_erle={lin_db:5.1}dB tot_erle={tot_db:5.1}dB dt={dt_p:.2} est={}ms",
                aec.metrics(0).delay_ms
            );
        }
        if verbose_trace
            && name.starts_with("6.")
            && matches!(block_idx, 180 | 205 | 215 | 240 | 300 | 330 | 590)
        {
            let (lag, conv, lin_db, tot_db, dt_p) = aec.debug_state();
            println!(
                "  [trace S6 blk={block_idx:3}] lag_hops={lag:2} conv={conv:5} lin_erle={lin_db:5.1}dB tot_erle={tot_db:5.1}dB dt={dt_p:.2} est={}ms",
                aec.metrics(0).delay_ms
            );
        }

        let mut out_f = [0.0_f32; 480];
        for i in 0..480 {
            out_f[i] = (mic_i16[i] as f32) / 32_768.0;
        }

        if block_idx < 60 {
            cold_echo_in += energy_sum(&echo_f);
            cold_echo_out += energy_sum(&out_f);
        } else if (120..340).contains(&block_idx) || (530..600).contains(&block_idx) {
            // If mid-call jump happened at block 200, evaluate steady post-relock from block 250..340 + 530..600
            let include = if mid_call_jump_to_ms.is_some() {
                (250..340).contains(&block_idx) || (530..600).contains(&block_idx)
            } else {
                true
            };
            if include {
                steady_echo_in += energy_sum(&echo_f);
                steady_echo_out += energy_sum(&out_f);
            }
        } else if in_double_talk {
            // Align clean near-end reference with the 5.0 ms (240-sample) WOLA synthesis lookahead
            let mut near_aligned = [0.0_f32; 480];
            near_aligned[..240].copy_from_slice(&near_wola_delay_240);
            near_aligned[240..480].copy_from_slice(&near_f[..240]);
            near_wola_delay_240.copy_from_slice(&near_f[240..480]);

            dt_echo_in += energy_sum(&echo_f);
            dt_near_ref += energy_sum(&near_aligned);
            // Total error relative to clean near-end speech (measures BOTH residual echo leak AND near-end speech distortion!)
            let mut diff = [0.0_f32; 480];
            for i in 0..480 {
                diff[i] = out_f[i] - near_aligned[i];
            }
            dt_err_vs_near += energy_sum(&diff);
        } else {
            near_wola_delay_240.fill(0.0);
        }
    }

    let cold_erle_db = (10.0 * (cold_echo_in.max(1e-12) / cold_echo_out.max(1e-12)).log10()) as f32;
    let steady_erle_db =
        (10.0 * (steady_echo_in.max(1e-12) / steady_echo_out.max(1e-12)).log10()) as f32;
    let dt_near_sdr_db =
        (10.0 * (dt_near_ref.max(1e-12) / dt_err_vs_near.max(1e-12)).log10()) as f32;
    let dt_echo_supp_db =
        (10.0 * (dt_echo_in.max(1e-12) / dt_err_vs_near.max(1e-12)).log10()) as f32;

    ScenarioMetrics {
        name,
        cold_erle_db,
        steady_erle_db,
        dt_echo_supp_db,
        dt_near_sdr_db,
        reported_delay_ms: aec.metrics(0).delay_ms,
        lin_erle_end_db: aec.debug_state().2,
        fg_conv: aec.debug_state().1,
    }
}

fn run_all_8(tuning: Aec3Tuning, verbose_trace: bool) -> [ScenarioMetrics; 8] {
    [
        run_scenario_with_tuning(
            tuning,
            verbose_trace,
            "1. Ideal 40ms matched hint (headset leak)",
            42.0,
            40,
            false,
            10.0,
            80.0,
            0.0,
            0.0,
            None,
            3.0,
        ),
        run_scenario_with_tuning(
            tuning,
            verbose_trace,
            "2. Real PipeWire 138ms vs 60ms software hint",
            138.0,
            60,
            false,
            6.0,
            180.0,
            0.0,
            0.0,
            None,
            0.0,
        ),
        run_scenario_with_tuning(
            tuning,
            verbose_trace,
            "3. Loud laptop speaker (ERL = -3 dB + 6dB mic)",
            118.0,
            60,
            false,
            -3.0,
            160.0,
            0.04,
            0.0,
            None,
            0.0,
        ),
        run_scenario_with_tuning(
            tuning,
            verbose_trace,
            "4. RTP 20ms bursts + ±10ms hint jitter",
            126.0,
            65,
            true,
            4.0,
            170.0,
            0.03,
            0.0,
            None,
            0.0,
        ),
        run_scenario_with_tuning(
            tuning,
            verbose_trace,
            "5. Micro-speaker 12% THD nonlinearity",
            96.0,
            60,
            true,
            2.0,
            140.0,
            0.12,
            0.0,
            None,
            3.0,
        ),
        run_scenario_with_tuning(
            tuning,
            verbose_trace,
            "6. Mid-call path jump (110ms -> 205ms @ 2.0s)",
            110.0,
            60,
            true,
            4.0,
            150.0,
            0.03,
            0.0,
            Some(205.0),
            0.0,
        ),
        run_scenario_with_tuning(
            tuning,
            verbose_trace,
            "7. Bluetooth / USB high latency (275ms)",
            275.0,
            65,
            true,
            5.0,
            180.0,
            0.03,
            0.0,
            None,
            0.0,
        ),
        run_scenario_with_tuning(
            tuning,
            verbose_trace,
            "8. USB mic/speaker +45 ppm clock drift",
            132.0,
            60,
            true,
            4.0,
            150.0,
            0.02,
            45.0,
            None,
            0.0,
        ),
    ]
}

#[test]
fn aec3_passes_all_8_real_world_acoustic_torture_scenarios() {
    let scenarios = run_all_8(Aec3Tuning::default(), false);

    println!(
        "\n==================== FINAL TUNED AEC3 BENCHMARK (DEFAULT PROFILE) ===================="
    );
    println!(
        "{:<46} | {:>7} | {:>8} | {:>7} | {:>7} | {:>6} | {:>6}",
        "Scenario", "Cold dB", "Steady", "LinERLE", "DT Supp", "DT SDR", "Est ms"
    );
    println!("{}", "-".repeat(106));
    for m in &scenarios {
        println!(
            "{:<46} | {:>6.1}  | {:>7.1}  | {:>6.1}{} | {:>6.1}  | {:>6.1}  | {:>4}ms",
            m.name,
            m.cold_erle_db,
            m.steady_erle_db,
            m.lin_erle_end_db,
            if m.fg_conv { "*" } else { " " },
            m.dt_echo_supp_db,
            m.dt_near_sdr_db,
            m.reported_delay_ms
        );
    }
    println!(
        "======================================================================================\n"
    );

    let expected_delays: [u16; 8] = [42, 138, 118, 126, 96, 205, 275, 132];
    for (m, &exp_ms) in scenarios.iter().zip(expected_delays.iter()) {
        assert!(
            m.reported_delay_ms.abs_diff(exp_ms) <= 6,
            "{}: expected delay ~{}ms, got {}ms",
            m.name,
            exp_ms,
            m.reported_delay_ms
        );
        assert!(
            m.steady_erle_db >= 20.0,
            "{}: expected steady ERLE >= 20 dB, got {:.1} dB",
            m.name,
            m.steady_erle_db
        );
        assert!(
            m.dt_near_sdr_db >= 4.5,
            "{}: expected double-talk near-end SDR >= 4.5 dB, got {:.1} dB",
            m.name,
            m.dt_near_sdr_db
        );
    }
}

#[test]
#[ignore = "full 6-profile hyperparameter sweep (~20s release); run with --ignored --nocapture"]
fn sweep_6_candidates_across_8_acoustic_scenarios() {
    let candidates: [(&str, Aec3Tuning); 6] = [
        (
            "A. Conservative Linear / Light NLP",
            Aec3Tuning {
                fg_mu_max: 0.25,
                shadow_mu_max: 0.58,
                res_over_sub_single: 2.2,
                res_floor_single: 0.015,
                res_floor_double_talk: 0.55,
                dt_ratio_threshold: 2.0,
                nl_harmonic_weight: 0.18,
            },
        ),
        ("B. Balanced Baseline", Aec3Tuning::default()),
        (
            "C. Fast Drift-Tracking + Deep Single-Talk RES",
            Aec3Tuning {
                fg_mu_max: 0.42,
                shadow_mu_max: 0.72,
                res_over_sub_single: 4.2,
                res_floor_single: 0.003,
                res_floor_double_talk: 0.48,
                dt_ratio_threshold: 2.3,
                nl_harmonic_weight: 0.35,
            },
        ),
        (
            "D. Ultra-Deep Suppression + Crisp Double-Talk",
            Aec3Tuning {
                fg_mu_max: 0.40,
                shadow_mu_max: 0.70,
                res_over_sub_single: 4.8,
                res_floor_single: 0.002,
                res_floor_double_talk: 0.52,
                dt_ratio_threshold: 2.1,
                nl_harmonic_weight: 0.42,
            },
        ),
        (
            "E. Aggressive Speakerphone / Laptop Mode",
            Aec3Tuning {
                fg_mu_max: 0.44,
                shadow_mu_max: 0.76,
                res_over_sub_single: 5.5,
                res_floor_single: 0.0015,
                res_floor_double_talk: 0.38,
                dt_ratio_threshold: 2.6,
                nl_harmonic_weight: 0.50,
            },
        ),
        (
            "F. High-Mobility Fast Step",
            Aec3Tuning {
                fg_mu_max: 0.45,
                shadow_mu_max: 0.80,
                res_over_sub_single: 4.5,
                res_floor_single: 0.0025,
                res_floor_double_talk: 0.50,
                dt_ratio_threshold: 2.2,
                nl_harmonic_weight: 0.38,
            },
        ),
    ];

    println!("\n==================== 6-CANDIDATE x 8-SCENARIO SWEEP SUMMARY ====================");
    println!(
        "{:<46} | {:>7} | {:>8} | {:>8} | {:>7} | {:>7}",
        "Candidate Profile", "AvgCold", "AvgStdy", "MinStdy", "AvgDTSp", "AvgSDR"
    );
    println!("{}", "-".repeat(96));

    let mut best_idx = 0usize;
    let mut best_score = f32::NEG_INFINITY;
    let mut all_runs = Vec::with_capacity(candidates.len());

    for (idx, &(label, tuning)) in candidates.iter().enumerate() {
        let res = run_all_8(tuning, false);
        let avg_cold = res.iter().map(|m| m.cold_erle_db).sum::<f32>() / 8.0;
        let avg_steady = res.iter().map(|m| m.steady_erle_db).sum::<f32>() / 8.0;
        let min_steady = res
            .iter()
            .map(|m| m.steady_erle_db)
            .fold(f32::INFINITY, f32::min);
        let avg_dt_supp = res.iter().map(|m| m.dt_echo_supp_db).sum::<f32>() / 8.0;
        let avg_sdr = res.iter().map(|m| m.dt_near_sdr_db).sum::<f32>() / 8.0;

        // Balanced VoIP quality objective: rewards high steady & worst-case ERLE + high double-talk near-end SDR + fast cold start
        let score =
            0.35 * avg_steady + 0.25 * min_steady + 0.25 * (avg_sdr * 2.2) + 0.15 * avg_cold;
        if score > best_score {
            best_score = score;
            best_idx = idx;
        }
        println!(
            "{:<46} | {:>6.1}  | {:>7.1}  | {:>7.1}  | {:>6.1}  | {:>6.1}  (score={score:5.1})",
            label, avg_cold, avg_steady, min_steady, avg_dt_supp, avg_sdr
        );
        all_runs.push(res);
    }
    println!("================================================================================\n");

    let (winner_name, _) = candidates[best_idx];
    let scenarios = &all_runs[best_idx];
    println!("==================== WINNER: {winner_name} ====================");
    println!(
        "{:<46} | {:>7} | {:>8} | {:>7} | {:>7} | {:>6} | {:>6}",
        "Scenario", "Cold dB", "Steady", "LinERLE", "DT Supp", "DT SDR", "Est ms"
    );
    println!("{}", "-".repeat(106));
    for m in scenarios {
        println!(
            "{:<46} | {:>6.1}  | {:>7.1}  | {:>6.1}{} | {:>6.1}  | {:>6.1}  | {:>4}ms",
            m.name,
            m.cold_erle_db,
            m.steady_erle_db,
            m.lin_erle_end_db,
            if m.fg_conv { "*" } else { " " },
            m.dt_echo_supp_db,
            m.dt_near_sdr_db,
            m.reported_delay_ms
        );
    }
    println!("========================================================================\n");
}
