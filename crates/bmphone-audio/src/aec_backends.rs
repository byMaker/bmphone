//! MODULE_CONTRACT: Unified `48 000 Hz` multi-engine Acoustic Echo Cancellation dispatcher (`MultiBackendAec`, `AecEngineKind`) wrapping three pure-Rust implementations: `BuiltIn` (`Aec3Pipeline` P-MDF), `Sonora` (`sonora` `BSD-3-Clause` WebRTC APM), and `WebrtcAec3` (`aec3` `MIT OR BSD-3-Clause` WebRTC AEC3 pipeline).
//! INVARIANTS: `#![forbid(unsafe_code)]`; canonical `48 kHz` mono `10 ms` (`480`-sample) capture processing with lock-free `1 024`-sample render staging FIFOs so drift-adapted `479`/`480`/`481` speaker blocks never drop or misalign samples across engine backends.
//! SAFETY_AND_RT: Runs on the dedicated `10 ms` DSP worker thread outside `cpal` real-time callbacks; steady-state capture/render paths reuse pre-allocated stack/struct buffers.

use ::aec3::nodes::audio::AudioFormat as CrateAudioFormat;
use ::aec3::pipelines::linear::{self as crate_linear, LinearPipeline};
use sonora::config::{EchoCanceller, HighPassFilter, MaxProcessingRate, Pipeline};
use sonora::{AudioProcessing, Config as SonoraConfig, StreamConfig};

use crate::{Aec3Metrics, Aec3Pipeline, AEC3_SUBBLOCK_SAMPLES_10MS, CANONICAL_SAMPLE_RATE_HZ};

const RENDER_STAGE_CAPACITY: usize = 2_048;

/// Selectable `48 kHz` echo cancellation engine implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AecEngineKind {
    /// First-party `bmphone` Dual-Filter Proportionate MDF + `2 kHz` NLMS delay estimator + Sine-WOLA RES.
    #[default]
    BuiltIn,
    /// `sonora` (`BSD-3-Clause`) pure-Rust port of Google WebRTC AudioProcessing (`AEC3` + HPF).
    Sonora,
    /// `aec3` (`MIT OR BSD-3-Clause`) pure-Rust graph/pipeline port of Google WebRTC `AEC3`.
    WebrtcAec3,
}

impl AecEngineKind {
    pub const ALL: [Self; 3] = [Self::BuiltIn, Self::Sonora, Self::WebrtcAec3];

    pub fn id_str(self) -> &'static str {
        match self {
            Self::BuiltIn => "built_in",
            Self::Sonora => "sonora",
            Self::WebrtcAec3 => "webrtc_aec3",
        }
    }

    #[inline]
    pub const fn code(self) -> u8 {
        match self {
            Self::BuiltIn => 0,
            Self::Sonora => 1,
            Self::WebrtcAec3 => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::BuiltIn => "Built-in (bmphone P-MDF)",
            Self::Sonora => "Sonora (WebRTC AEC3)",
            Self::WebrtcAec3 => "AEC3 (WebRTC Port)",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Self::BuiltIn => "Built-in",
            Self::Sonora => "Sonora",
            Self::WebrtcAec3 => "WebRTC",
        }
    }
}

struct SonoraAecRunner {
    apm: AudioProcessing,
    render_stage: [i16; RENDER_STAGE_CAPACITY],
    render_stage_len: usize,
    delay_seeded: bool,
    last_hint_ms: u16,
    cached_delay_ms: u16,
    cached_erle_x10: u16,
}

impl SonoraAecRunner {
    fn new() -> Self {
        let stream_cfg = StreamConfig::new(CANONICAL_SAMPLE_RATE_HZ, 1);
        let cfg = SonoraConfig {
            pipeline: Pipeline {
                maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
                multi_channel_render: false,
                multi_channel_capture: false,
                ..Pipeline::default()
            },
            echo_canceller: Some(EchoCanceller::default()),
            high_pass_filter: Some(HighPassFilter::default()),
            ..SonoraConfig::default()
        };
        let apm = AudioProcessing::builder()
            .config(cfg)
            .capture_config(stream_cfg)
            .render_config(stream_cfg)
            .build();
        Self {
            apm,
            render_stage: [0; RENDER_STAGE_CAPACITY],
            render_stage_len: 0,
            delay_seeded: false,
            last_hint_ms: 60,
            cached_delay_ms: 60,
            cached_erle_x10: 0,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn push_render_samples(&mut self, far_samples_48k: &[i16], stream_delay_ms: u16) {
        self.last_hint_ms = stream_delay_ms.clamp(5, 480);
        for &s in far_samples_48k {
            if self.render_stage_len >= RENDER_STAGE_CAPACITY {
                self.render_stage
                    .copy_within(AEC3_SUBBLOCK_SAMPLES_10MS..self.render_stage_len, 0);
                self.render_stage_len -= AEC3_SUBBLOCK_SAMPLES_10MS;
            }
            self.render_stage[self.render_stage_len] = s;
            self.render_stage_len += 1;

            if self.render_stage_len >= AEC3_SUBBLOCK_SAMPLES_10MS {
                let mut in_blk = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
                let mut out_blk = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
                in_blk.copy_from_slice(&self.render_stage[..AEC3_SUBBLOCK_SAMPLES_10MS]);
                if self.render_stage_len > AEC3_SUBBLOCK_SAMPLES_10MS {
                    self.render_stage
                        .copy_within(AEC3_SUBBLOCK_SAMPLES_10MS..self.render_stage_len, 0);
                }
                self.render_stage_len -= AEC3_SUBBLOCK_SAMPLES_10MS;
                let _ = self.apm.process_render_i16(&in_blk, &mut out_blk);
            }
        }
    }

    fn process_capture_10ms(&mut self, near_48k: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS]) {
        if !self.delay_seeded {
            self.delay_seeded = true;
            let _ = self.apm.set_stream_delay_ms(i32::from(self.last_hint_ms));
        }
        let src = *near_48k;
        let _ = self.apm.process_capture_i16(&src, near_48k);
        let stats = self.apm.statistics();
        if let Some(d) = stats.delay_ms {
            if d >= 0 {
                self.cached_delay_ms = (d as u32).min(500) as u16;
            }
        }
        if let Some(erle) = stats.echo_return_loss_enhancement {
            if erle.is_finite() {
                self.cached_erle_x10 = (erle.clamp(0.0, 60.0) * 10.0).round() as u16;
            }
        }
    }
}

struct WebrtcAec3CrateRunner {
    pipeline: Option<LinearPipeline>,
    render_stage: [f32; RENDER_STAGE_CAPACITY],
    render_stage_len: usize,
    cached_delay_ms: u16,
    cached_erle_x10: u16,
}

impl WebrtcAec3CrateRunner {
    fn new() -> Self {
        let fmt = CrateAudioFormat::ten_ms(CANONICAL_SAMPLE_RATE_HZ, 1);
        let pipeline = crate_linear::builder(fmt, fmt)
            .enable_high_pass_filter(true)
            .enable_noise_suppression(false)
            .enable_gain_controller2(false)
            .enable_post_filter(true)
            .export_metrics(true)
            .initial_delay_ms(60)
            .build()
            .ok();
        Self {
            pipeline,
            render_stage: [0.0; RENDER_STAGE_CAPACITY],
            render_stage_len: 0,
            cached_delay_ms: 60,
            cached_erle_x10: 0,
        }
    }

    fn reset(&mut self) {
        if let Some(ref mut pipe) = self.pipeline {
            let _ = pipe.reset_aec3();
            let _ = pipe.reset_high_pass();
            let _ = pipe.reset_post_filter();
        } else {
            *self = Self::new();
        }
        self.render_stage_len = 0;
        self.cached_delay_ms = 60;
        self.cached_erle_x10 = 0;
    }

    fn push_render_samples(&mut self, far_samples_48k: &[i16], _stream_delay_ms: u16) {
        let Some(ref mut pipe) = self.pipeline else {
            return;
        };
        for &s in far_samples_48k {
            if self.render_stage_len >= RENDER_STAGE_CAPACITY {
                self.render_stage
                    .copy_within(AEC3_SUBBLOCK_SAMPLES_10MS..self.render_stage_len, 0);
                self.render_stage_len -= AEC3_SUBBLOCK_SAMPLES_10MS;
            }
            self.render_stage[self.render_stage_len] = (s as f32) / 32_768.0;
            self.render_stage_len += 1;

            if self.render_stage_len >= AEC3_SUBBLOCK_SAMPLES_10MS {
                let mut r_blk = [0.0_f32; AEC3_SUBBLOCK_SAMPLES_10MS];
                r_blk.copy_from_slice(&self.render_stage[..AEC3_SUBBLOCK_SAMPLES_10MS]);
                if self.render_stage_len > AEC3_SUBBLOCK_SAMPLES_10MS {
                    self.render_stage
                        .copy_within(AEC3_SUBBLOCK_SAMPLES_10MS..self.render_stage_len, 0);
                }
                self.render_stage_len -= AEC3_SUBBLOCK_SAMPLES_10MS;
                let _ = pipe.handle_render_frame(&r_blk);
            }
        }
    }

    fn process_capture_10ms(&mut self, near_48k: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS]) {
        let Some(ref mut pipe) = self.pipeline else {
            return;
        };
        let mut cap_f32 = [0.0_f32; AEC3_SUBBLOCK_SAMPLES_10MS];
        let mut out_f32 = [0.0_f32; AEC3_SUBBLOCK_SAMPLES_10MS];
        for (dst, &src) in cap_f32.iter_mut().zip(near_48k.iter()) {
            *dst = (src as f32) / 32_768.0;
        }
        if pipe
            .process_capture_frame(&cap_f32, &mut out_f32)
            .unwrap_or(false)
        {
            for (dst, &val) in near_48k.iter_mut().zip(out_f32.iter()) {
                *dst = (val * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
            }
        }
        while let Ok(Some(pkt)) = pipe.try_pull_metrics() {
            let m = pkt.payload();
            if m.delay_ms >= 0 {
                self.cached_delay_ms = (m.delay_ms as u32).min(500) as u16;
            }
            if m.echo_return_loss_enhancement.is_finite() {
                self.cached_erle_x10 =
                    (m.echo_return_loss_enhancement.clamp(0.0, 60.0) * 10.0).round() as u16;
            }
        }
    }
}

enum ActiveBackendState {
    BuiltIn(Box<Aec3Pipeline>),
    Sonora(Box<SonoraAecRunner>),
    WebrtcAec3(Box<WebrtcAec3CrateRunner>),
}

/// Unified `48 kHz` echo cancellation dispatcher switching cleanly across all 3 embedded engines.
pub struct MultiBackendAec {
    kind: AecEngineKind,
    state: ActiveBackendState,
}

impl Default for MultiBackendAec {
    fn default() -> Self {
        Self::new(AecEngineKind::BuiltIn)
    }
}

impl MultiBackendAec {
    pub fn new(kind: AecEngineKind) -> Self {
        let state = match kind {
            AecEngineKind::BuiltIn => ActiveBackendState::BuiltIn(Box::default()),
            AecEngineKind::Sonora => ActiveBackendState::Sonora(Box::new(SonoraAecRunner::new())),
            AecEngineKind::WebrtcAec3 => {
                ActiveBackendState::WebrtcAec3(Box::new(WebrtcAec3CrateRunner::new()))
            }
        };
        Self { kind, state }
    }

    pub fn kind(&self) -> AecEngineKind {
        self.kind
    }

    /// Switches the active backend (rebuilding internal state only when `next != self.kind`).
    pub fn set_kind(&mut self, next: AecEngineKind) {
        if self.kind != next {
            *self = Self::new(next);
        }
    }

    pub fn reset(&mut self) {
        match &mut self.state {
            ActiveBackendState::BuiltIn(aec) => aec.reset(),
            ActiveBackendState::Sonora(s) => s.reset(),
            ActiveBackendState::WebrtcAec3(w) => w.reset(),
        }
    }

    pub fn push_render_samples(&mut self, far_samples_48k: &[i16], stream_delay_ms: u16) {
        match &mut self.state {
            ActiveBackendState::BuiltIn(aec) => {
                aec.push_render_samples(far_samples_48k, stream_delay_ms);
            }
            ActiveBackendState::Sonora(s) => {
                s.push_render_samples(far_samples_48k, stream_delay_ms);
            }
            ActiveBackendState::WebrtcAec3(w) => {
                w.push_render_samples(far_samples_48k, stream_delay_ms);
            }
        }
    }

    pub fn analyze_render_10ms(
        &mut self,
        far_end_48k: &[i16; AEC3_SUBBLOCK_SAMPLES_10MS],
        stream_delay_ms: u16,
    ) {
        self.push_render_samples(far_end_48k, stream_delay_ms);
    }

    pub fn process_capture_10ms(&mut self, near_48k: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS]) {
        match &mut self.state {
            ActiveBackendState::BuiltIn(aec) => aec.process_capture_10ms(near_48k),
            ActiveBackendState::Sonora(s) => s.process_capture_10ms(near_48k),
            ActiveBackendState::WebrtcAec3(w) => w.process_capture_10ms(near_48k),
        }
    }

    pub fn metrics(&self, drift_adjustments: u32) -> Aec3Metrics {
        match &self.state {
            ActiveBackendState::BuiltIn(aec) => aec.metrics(drift_adjustments),
            ActiveBackendState::Sonora(s) => Aec3Metrics {
                delay_ms: s.cached_delay_ms,
                erle_db_x10: s.cached_erle_x10,
                drift_adjustments,
            },
            ActiveBackendState::WebrtcAec3(w) => Aec3Metrics {
                delay_ms: w.cached_delay_ms,
                erle_db_x10: w.cached_erle_x10,
                drift_adjustments,
            },
        }
    }

    /// Diagnostic snapshot `(lag_hops, fg_converged, lin_erle_db, total_erle_db, dt_prob)` for `meta.json` dump ticks.
    pub fn debug_state(&self) -> (usize, bool, f32, f32, f32) {
        match &self.state {
            ActiveBackendState::BuiltIn(aec) => aec.debug_state(),
            ActiveBackendState::Sonora(s) => {
                let erle = (s.cached_erle_x10 as f32) / 10.0;
                (
                    (s.cached_delay_ms as usize) / 5,
                    erle >= 4.0,
                    erle,
                    erle,
                    0.0,
                )
            }
            ActiveBackendState::WebrtcAec3(w) => {
                let erle = (w.cached_erle_x10 as f32) / 10.0;
                (
                    (w.cached_delay_ms as usize) / 5,
                    erle >= 4.0,
                    erle,
                    erle,
                    0.0,
                )
            }
        }
    }
}
