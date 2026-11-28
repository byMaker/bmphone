//! MODULE_CONTRACT: Pre-allocated 5-channel (`00_rx_raw.wav`, `01_render_ref.wav`, `02_mic_raw.wav`, `03_aec_out.wav`, `04_tx_final.wav`) + `meta.json` diagnostic audio dump recorder (`AecDumpRecorder`) stacked by local timestamp & sequential ID (`YYYY-MM-DD_HH-MM-SS_dump-NNN`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; pre-allocates full `120 s` PCM capacity on `start` so `10 ms` DSP ticks perform zero heap reallocations and zero disk syscalls; flushes WAV + JSON files asynchronously on a background saver thread.
//! SAFETY_AND_RT: Never touched inside `cpal` RT callbacks; invoked strictly from the `10 ms` DSP worker with O(1) slice copies.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::CANONICAL_SAMPLE_RATE_HZ;

/// Maximum duration of a single AEC dump stack (`120 s` = `2 minutes` @ `48 kHz`).
pub const MAX_AEC_DUMP_SECONDS: usize = 120;
const MAX_DUMP_SAMPLES: usize = (CANONICAL_SAMPLE_RATE_HZ as usize) * MAX_AEC_DUMP_SECONDS;
const MAX_DUMP_TICKS: usize = MAX_AEC_DUMP_SECONDS * 120;

/// Immutable UI/controller snapshot of the diagnostic AEC 5-WAV dump subsystem.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AecDumpStatus {
    pub auto_record_calls: bool,
    pub is_recording: bool,
    pub recorded_ms: u32,
    pub saved_count: u32,
    pub last_saved_seq: u32,
    pub last_saved_folder: Option<String>,
    pub base_dir_display: String,
}

/// Shared lock-free/lightweight status cell updated by the DSP worker and background disk writer.
pub struct SharedAecDumpState {
    auto_record_calls: AtomicBool,
    is_recording: AtomicBool,
    recorded_ms: AtomicU32,
    saved_count: AtomicU32,
    last_saved_seq: AtomicU32,
    last_saved_folder: Mutex<Option<String>>,
    base_dir: PathBuf,
}

impl SharedAecDumpState {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            auto_record_calls: AtomicBool::new(false),
            is_recording: AtomicBool::new(false),
            recorded_ms: AtomicU32::new(0),
            saved_count: AtomicU32::new(0),
            last_saved_seq: AtomicU32::new(0),
            last_saved_folder: Mutex::new(None),
            base_dir,
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub fn set_auto_record(&self, enabled: bool) {
        self.auto_record_calls.store(enabled, Ordering::Relaxed);
    }

    pub fn auto_record(&self) -> bool {
        self.auto_record_calls.load(Ordering::Relaxed)
    }

    pub fn set_recording_progress(&self, active: bool, ms: u32) {
        self.is_recording.store(active, Ordering::Relaxed);
        self.recorded_ms.store(ms, Ordering::Relaxed);
    }

    pub fn record_completed_save(&self, folder_name: String) {
        self.saved_count.fetch_add(1, Ordering::Relaxed);
        *self
            .last_saved_folder
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(folder_name);
        self.last_saved_seq.fetch_add(1, Ordering::Release);
    }

    pub fn snapshot(&self) -> AecDumpStatus {
        AecDumpStatus {
            auto_record_calls: self.auto_record_calls.load(Ordering::Relaxed),
            is_recording: self.is_recording.load(Ordering::Relaxed),
            recorded_ms: self.recorded_ms.load(Ordering::Relaxed),
            saved_count: self.saved_count.load(Ordering::Relaxed),
            last_saved_seq: self.last_saved_seq.load(Ordering::Acquire),
            last_saved_folder: self
                .last_saved_folder
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            base_dir_display: self.base_dir.display().to_string(),
        }
    }
}

/// Per-`10 ms`-tick execution record enabling exact bit-for-bit offline replay of `Aec3Pipeline`
/// and full live-switch inspection of `RxVoiceNormalizer` and `TxVoiceProcessor`.
#[derive(Debug, Clone, Copy)]
pub struct AecDumpTick {
    pub render_samples: u16,
    pub capture_blocks: u8,
    pub delay_hint_ms: u16,
    pub est_delay_ms: u16,
    pub lin_erle_db_x10: i16,
    pub tot_erle_db_x10: u16,
    pub dt_prob_pct: u8,
    pub fg_converged: bool,
    pub aec3_enabled: bool,
    pub mic_muted: bool,
    pub rx_raw_samples: u16,
    pub mic_agc_lvl: u8,
    pub mic_ns_lvl: u8,
    pub spk_agc_lvl: u8,
    pub far_echo_guard: bool,
    pub tx_gain_db_x10: i16,
    pub rx_gain_db_x10: i16,
    pub aec_backend_code: u8,
    pub mic_gain_db_x10: i16,
    pub spk_gain_db_x10: i16,
}

/// Session metadata captured alongside the 5 mono `48 kHz` WAV streams.
#[derive(Debug, Clone)]
pub struct AecDumpMeta {
    pub started_epoch_ms: u64,
    pub input_device: String,
    pub input_hw_rate_hz: u32,
    pub output_device: String,
    pub output_hw_rate_hz: u32,
    pub mic_gain_db: f32,
    pub speaker_gain_db: f32,
    pub aec3_enabled_initial: bool,
    pub aec_backend: &'static str,
    pub mic_agc_level: &'static str,
    pub mic_ns_level: &'static str,
    pub speaker_agc_level: &'static str,
    pub in_drift_adjustments: u32,
    pub out_drift_adjustments: u32,
}

/// Completed in-memory 5-stream recording handed off to a background thread for disk persistence.
pub struct AecDumpPayload {
    pub meta: AecDumpMeta,
    pub rx_raw: Vec<i16>,
    pub render_ref: Vec<i16>,
    pub mic_raw: Vec<i16>,
    pub aec_out: Vec<i16>,
    pub tx_final: Vec<i16>,
    pub ticks: Vec<AecDumpTick>,
}

/// Pre-allocated in-RAM recorder owned by `run_dsp_worker`.
pub struct AecDumpRecorder {
    active: Option<AecDumpPayload>,
}

impl Default for AecDumpRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl AecDumpRecorder {
    pub fn new() -> Self {
        Self { active: None }
    }

    pub fn is_recording(&self) -> bool {
        self.active.is_some()
    }

    pub fn recorded_ms(&self) -> u32 {
        let Some(ref p) = self.active else {
            return 0;
        };
        let samples = p.mic_raw.len().max(p.render_ref.len());
        ((samples as u64 * 1_000) / (CANONICAL_SAMPLE_RATE_HZ as u64)) as u32
    }

    pub fn is_full(&self) -> bool {
        self.active.as_ref().is_some_and(|p| {
            p.mic_raw.len() >= MAX_DUMP_SAMPLES || p.render_ref.len() >= MAX_DUMP_SAMPLES
        })
    }

    /// Pre-allocates all 5 `48 kHz` PCM buffers (`120 s` capacity) up front before recording starts.
    pub fn start(&mut self, meta: AecDumpMeta) {
        self.active = Some(AecDumpPayload {
            meta,
            rx_raw: Vec::with_capacity(MAX_DUMP_SAMPLES),
            render_ref: Vec::with_capacity(MAX_DUMP_SAMPLES),
            mic_raw: Vec::with_capacity(MAX_DUMP_SAMPLES),
            aec_out: Vec::with_capacity(MAX_DUMP_SAMPLES),
            tx_final: Vec::with_capacity(MAX_DUMP_SAMPLES),
            ticks: Vec::with_capacity(MAX_DUMP_TICKS),
        });
    }

    #[inline]
    pub fn push_rx_raw_samples(&mut self, samples: &[i16]) {
        if let Some(ref mut p) = self.active {
            let rem = MAX_DUMP_SAMPLES.saturating_sub(p.rx_raw.len());
            let n = samples.len().min(rem);
            if n > 0 {
                p.rx_raw.extend_from_slice(&samples[..n]);
            }
        }
    }

    #[inline]
    pub fn push_render_samples(&mut self, samples: &[i16]) {
        if let Some(ref mut p) = self.active {
            let rem = MAX_DUMP_SAMPLES.saturating_sub(p.render_ref.len());
            let n = samples.len().min(rem);
            if n > 0 {
                p.render_ref.extend_from_slice(&samples[..n]);
            }
        }
    }

    #[inline]
    pub fn push_capture_triplet(&mut self, raw: &[i16], post_aec: &[i16], final_tx: &[i16]) {
        if let Some(ref mut p) = self.active {
            let rem = MAX_DUMP_SAMPLES.saturating_sub(p.mic_raw.len());
            let n = raw.len().min(post_aec.len()).min(final_tx.len()).min(rem);
            if n > 0 {
                p.mic_raw.extend_from_slice(&raw[..n]);
                p.aec_out.extend_from_slice(&post_aec[..n]);
                p.tx_final.extend_from_slice(&final_tx[..n]);
            }
        }
    }

    #[inline]
    pub fn push_tick(&mut self, tick: AecDumpTick) {
        if let Some(ref mut p) = self.active {
            if p.ticks.len() < MAX_DUMP_TICKS {
                p.ticks.push(tick);
            }
        }
    }

    /// Takes the finished buffer if non-empty (`>= 100 ms` captured) and resets to idle.
    pub fn finish(&mut self, in_drifts: u32, out_drifts: u32) -> Option<AecDumpPayload> {
        let mut payload = self.active.take()?;
        if payload.mic_raw.len() < 4_800 && payload.render_ref.len() < 4_800 {
            return None;
        }
        payload.meta.in_drift_adjustments = in_drifts;
        payload.meta.out_drift_adjustments = out_drifts;
        Some(payload)
    }
}

/// Resolves the default root directory for AEC dump stacks:
/// prefers `./artifacts/aec-dump` (or `<repo>/artifacts/aec-dump` next to `target/{release,debug}/bmphone`), falling back to `fallback_dir`.
pub fn resolve_default_aec_dump_dir(fallback_dir: &Path) -> PathBuf {
    if Path::new("Cargo.toml").is_file() || Path::new("artifacts").is_dir() {
        return PathBuf::from("artifacts").join("aec-dump");
    }
    if let Ok(exe) = std::env::current_exe() {
        // `<repo>/target/release/bmphone` -> `<repo>`
        if let Some(repo_root) = exe
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            if repo_root.join("Cargo.toml").is_file() {
                return repo_root.join("artifacts").join("aec-dump");
            }
        }
    }
    fallback_dir.to_path_buf()
}

/// Spawns a detached background disk saver so `run_dsp_worker` never blocks on filesystem writes.
pub fn spawn_save_aec_dump(payload: AecDumpPayload, shared: Arc<SharedAecDumpState>) {
    let _ = thread::Builder::new()
        .name("bmphone-aec-dump-save".to_string())
        .spawn(move || {
            if let Ok(folder_name) = write_aec_dump_stack(shared.base_dir(), &payload) {
                shared.record_completed_save(folder_name);
            }
        });
}

/// Writes `00_rx_raw.wav`, `01_render_ref.wav`, `02_mic_raw.wav`, `03_aec_out.wav`, `04_tx_final.wav`, and `meta.json`
/// into a new unique `<base_dir>/YYYY-MM-DD_HH-MM-SS_dump-NNN/` directory, returning its folder name.
pub fn write_aec_dump_stack(base_dir: &Path, payload: &AecDumpPayload) -> std::io::Result<String> {
    fs::create_dir_all(base_dir)?;
    let next_idx = next_dump_sequence_number(base_dir);
    let ts_prefix = format_local_or_utc_timestamp(payload.meta.started_epoch_ms);
    let folder_name = format!("{ts_prefix}_dump-{next_idx:03}");
    let stack_dir = base_dir.join(&folder_name);
    fs::create_dir_all(&stack_dir)?;

    write_wav_mono_16bit(
        &stack_dir.join("00_rx_raw.wav"),
        CANONICAL_SAMPLE_RATE_HZ,
        &payload.rx_raw,
    )?;
    write_wav_mono_16bit(
        &stack_dir.join("01_render_ref.wav"),
        CANONICAL_SAMPLE_RATE_HZ,
        &payload.render_ref,
    )?;
    write_wav_mono_16bit(
        &stack_dir.join("02_mic_raw.wav"),
        CANONICAL_SAMPLE_RATE_HZ,
        &payload.mic_raw,
    )?;
    write_wav_mono_16bit(
        &stack_dir.join("03_aec_out.wav"),
        CANONICAL_SAMPLE_RATE_HZ,
        &payload.aec_out,
    )?;
    write_wav_mono_16bit(
        &stack_dir.join("04_tx_final.wav"),
        CANONICAL_SAMPLE_RATE_HZ,
        &payload.tx_final,
    )?;
    write_meta_json(&stack_dir.join("meta.json"), &folder_name, payload)?;

    Ok(folder_name)
}

pub fn now_epoch_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn next_dump_sequence_number(base_dir: &Path) -> u32 {
    let mut max_num = 0u32;
    if let Ok(entries) = fs::read_dir(base_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if let Some(pos) = s.rfind("dump-") {
                let digits: String = s[pos + 5..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(n) = digits.parse::<u32>() {
                    max_num = max_num.max(n);
                }
            }
        }
    }
    max_num.saturating_add(1)
}

fn write_wav_mono_16bit(path: &Path, sample_rate: u32, samples: &[i16]) -> std::io::Result<()> {
    let data_bytes = (samples.len() as u32).saturating_mul(2);
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate.saturating_mul(2);

    let file = File::create(path)?;
    let mut w = BufWriter::with_capacity(64 * 1024, file);
    w.write_all(b"RIFF")?;
    w.write_all(&riff_size.to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&16u32.to_le_bytes())?; // PCM fmt chunk size
    w.write_all(&1u16.to_le_bytes())?; // AudioFormat = 1 (PCM)
    w.write_all(&1u16.to_le_bytes())?; // NumChannels = 1 (Mono)
    w.write_all(&sample_rate.to_le_bytes())?;
    w.write_all(&byte_rate.to_le_bytes())?;
    w.write_all(&2u16.to_le_bytes())?; // BlockAlign = 2 bytes
    w.write_all(&16u16.to_le_bytes())?; // BitsPerSample = 16
    w.write_all(b"data")?;
    w.write_all(&data_bytes.to_le_bytes())?;

    let mut chunk_buf = [0u8; 4_096];
    let mut idx = 0usize;
    while idx < samples.len() {
        let take = (samples.len() - idx).min(chunk_buf.len() / 2);
        for k in 0..take {
            let le = samples[idx + k].to_le_bytes();
            chunk_buf[k * 2] = le[0];
            chunk_buf[k * 2 + 1] = le[1];
        }
        w.write_all(&chunk_buf[..take * 2])?;
        idx += take;
    }
    w.flush()
}

fn json_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn lvl_name(code: u8) -> &'static str {
    match code {
        0 => "off",
        1 => "low",
        2 => "med",
        _ => "high",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TimelineState {
    aec_on: bool,
    aec_backend_code: u8,
    mic_muted: bool,
    mic_agc_lvl: u8,
    mic_ns_lvl: u8,
    spk_agc_lvl: u8,
    mic_gain_db_x10: i16,
    spk_gain_db_x10: i16,
}

fn build_timeline_entries(ticks: &[AecDumpTick]) -> Vec<String> {
    let mut entries = Vec::new();
    let mut rx_sample: u64 = 0;
    let mut tx_sample: u64 = 0;
    let mut prev_state: Option<TimelineState> = None;

    for (idx, t) in ticks.iter().enumerate() {
        let state = TimelineState {
            aec_on: t.aec3_enabled,
            aec_backend_code: t.aec_backend_code,
            mic_muted: t.mic_muted,
            mic_agc_lvl: t.mic_agc_lvl,
            mic_ns_lvl: t.mic_ns_lvl,
            spk_agc_lvl: t.spk_agc_lvl,
            mic_gain_db_x10: t.mic_gain_db_x10,
            spk_gain_db_x10: t.spk_gain_db_x10,
        };
        if idx == 0 || prev_state != Some(state) {
            let sec = (tx_sample.max(rx_sample) as f64) / 48_000.0;
            let aec_str = if !t.aec3_enabled {
                "off"
            } else {
                match t.aec_backend_code {
                    0 => "built_in",
                    1 => "sonora",
                    _ => "webrtc_aec3",
                }
            };
            let mic_gain_str = if t.mic_agc_lvl > 0 {
                format!("auto({:+.1}dB)", f32::from(t.mic_gain_db_x10) / 10.0)
            } else {
                format!("{:+.1}dB", f32::from(t.mic_gain_db_x10) / 10.0)
            };
            let spk_gain_str = format!("{:+.1}dB", f32::from(t.spk_gain_db_x10) / 10.0);
            entries.push(format!(
                "{sec:06.2}s (rx={rx_sample}, tx={tx_sample}): aec={aec_str}, mute={}, mic_gain={mic_gain_str}, mic_agc={}, ns={}, spk_gain={spk_gain_str}, spk_agc={}",
                if t.mic_muted { "on" } else { "off" },
                lvl_name(t.mic_agc_lvl),
                lvl_name(t.mic_ns_lvl),
                lvl_name(t.spk_agc_lvl),
            ));
            prev_state = Some(state);
        }
        rx_sample = rx_sample.saturating_add(u64::from(t.rx_raw_samples));
        tx_sample = tx_sample.saturating_add(u64::from(t.capture_blocks) * 480);
    }

    entries
}

fn write_meta_json(
    path: &Path,
    folder_name: &str,
    payload: &AecDumpPayload,
) -> std::io::Result<()> {
    let file = File::create(path)?;
    let mut w = BufWriter::with_capacity(32 * 1024, file);
    let dur_secs = (payload.mic_raw.len().max(payload.render_ref.len()) as f64)
        / (CANONICAL_SAMPLE_RATE_HZ as f64);

    writeln!(w, "{{")?;
    writeln!(w, "  \"dump_id\": \"{}\",", json_escape(folder_name))?;
    writeln!(
        w,
        "  \"started_epoch_ms\": {},",
        payload.meta.started_epoch_ms
    )?;
    writeln!(w, "  \"sample_rate_hz\": {},", CANONICAL_SAMPLE_RATE_HZ)?;
    writeln!(w, "  \"duration_secs\": {:.3},", dur_secs)?;
    writeln!(w, "  \"rx_raw_samples\": {},", payload.rx_raw.len())?;
    writeln!(w, "  \"render_samples\": {},", payload.render_ref.len())?;
    writeln!(w, "  \"capture_samples\": {},", payload.mic_raw.len())?;
    writeln!(
        w,
        "  \"input_device\": \"{}\",",
        json_escape(&payload.meta.input_device)
    )?;
    writeln!(
        w,
        "  \"input_hw_rate_hz\": {},",
        payload.meta.input_hw_rate_hz
    )?;
    writeln!(
        w,
        "  \"output_device\": \"{}\",",
        json_escape(&payload.meta.output_device)
    )?;
    writeln!(
        w,
        "  \"output_hw_rate_hz\": {},",
        payload.meta.output_hw_rate_hz
    )?;
    writeln!(w, "  \"mic_gain_db\": {:.2},", payload.meta.mic_gain_db)?;
    writeln!(
        w,
        "  \"speaker_gain_db\": {:.2},",
        payload.meta.speaker_gain_db
    )?;
    writeln!(
        w,
        "  \"aec3_enabled_initial\": {},",
        payload.meta.aec3_enabled_initial
    )?;
    writeln!(w, "  \"aec_backend\": \"{}\",", payload.meta.aec_backend)?;
    writeln!(
        w,
        "  \"mic_agc_level\": \"{}\",",
        payload.meta.mic_agc_level
    )?;
    writeln!(w, "  \"mic_ns_level\": \"{}\",", payload.meta.mic_ns_level)?;
    writeln!(
        w,
        "  \"speaker_agc_level\": \"{}\",",
        payload.meta.speaker_agc_level
    )?;
    writeln!(
        w,
        "  \"in_drift_adjustments\": {},",
        payload.meta.in_drift_adjustments
    )?;
    writeln!(
        w,
        "  \"out_drift_adjustments\": {},",
        payload.meta.out_drift_adjustments
    )?;
    let timeline = build_timeline_entries(&payload.ticks);
    writeln!(w, "  \"timeline\": [")?;
    for (i, line) in timeline.iter().enumerate() {
        let comma = if i + 1 < timeline.len() { "," } else { "" };
        writeln!(w, "    \"{}\"{comma}", json_escape(line))?;
    }
    writeln!(w, "  ],")?;
    writeln!(
        w,
        "  \"channels\": [\"00_rx_raw.wav\", \"01_render_ref.wav\", \"02_mic_raw.wav\", \"03_aec_out.wav\", \"04_tx_final.wav\"],"
    )?;
    writeln!(
        w,
        "  \"tick_schema\": [\"render_samples\", \"capture_blocks\", \"delay_hint_ms\", \"est_delay_ms\", \"lin_erle_db_x10\", \"tot_erle_db_x10\", \"dt_prob_pct\", \"fg_converged\", \"aec3_enabled\", \"mic_muted\", \"rx_raw_samples\", \"mic_agc_lvl\", \"mic_ns_lvl\", \"spk_agc_lvl\", \"far_echo_guard\", \"tx_gain_db_x10\", \"rx_gain_db_x10\", \"aec_backend_code\", \"mic_gain_db_x10\", \"spk_gain_db_x10\"],"
    )?;
    writeln!(w, "  \"ticks\": [")?;
    for (i, t) in payload.ticks.iter().enumerate() {
        let comma = if i + 1 < payload.ticks.len() { "," } else { "" };
        writeln!(
            w,
            "    [{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}]{comma}",
            t.render_samples,
            t.capture_blocks,
            t.delay_hint_ms,
            t.est_delay_ms,
            t.lin_erle_db_x10,
            t.tot_erle_db_x10,
            t.dt_prob_pct,
            u8::from(t.fg_converged),
            u8::from(t.aec3_enabled),
            u8::from(t.mic_muted),
            t.rx_raw_samples,
            t.mic_agc_lvl,
            t.mic_ns_lvl,
            t.spk_agc_lvl,
            u8::from(t.far_echo_guard),
            t.tx_gain_db_x10,
            t.rx_gain_db_x10,
            t.aec_backend_code,
            t.mic_gain_db_x10,
            t.spk_gain_db_x10,
        )?;
    }
    writeln!(w, "  ]")?;
    writeln!(w, "}}")?;
    w.flush()
}

/// Formats `epoch_ms` as `YYYY-MM-DD_HH-MM-SS` using `/etc/localtime` TZif v2/v1 (falling back to UTC).
fn format_local_or_utc_timestamp(epoch_ms: u64) -> String {
    let unix_secs = (epoch_ms / 1_000) as i64;
    let offset_secs = local_tz_offset_secs(unix_secs);
    let local_secs = unix_secs.saturating_add(i64::from(offset_secs));
    let days = local_secs.div_euclid(86_400);
    let rem = local_secs.rem_euclid(86_400);
    let hour = (rem / 3_600) as u8;
    let minute = ((rem % 3_600) / 60) as u8;
    let second = (rem % 60) as u8;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (if m <= 2 { y + 1 } else { y }) as i32;

    format!("{year:04}-{m:02}-{d:02}_{hour:02}-{minute:02}-{second:02}")
}

fn local_tz_offset_secs(unix_secs: i64) -> i32 {
    let Ok(bytes) = fs::read("/etc/localtime") else {
        return 0;
    };
    if bytes.len() < 44 || &bytes[0..4] != b"TZif" {
        return 0;
    }
    let read_u32 = |off: usize| -> Option<u32> {
        let s = bytes.get(off..off + 4)?;
        Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    };
    let read_i32 = |off: usize| -> Option<i32> {
        let s = bytes.get(off..off + 4)?;
        Some(i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    };
    let read_i64 = |off: usize| -> Option<i64> {
        let s = bytes.get(off..off + 8)?;
        Some(i64::from_be_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    };

    let isut1 = read_u32(20).unwrap_or(0) as usize;
    let isstd1 = read_u32(24).unwrap_or(0) as usize;
    let leap1 = read_u32(28).unwrap_or(0) as usize;
    let timecnt1 = read_u32(32).unwrap_or(0) as usize;
    let typecnt1 = read_u32(36).unwrap_or(0) as usize;
    let charcnt1 = read_u32(40).unwrap_or(0) as usize;
    let v2_hdr = 44usize
        .saturating_add(timecnt1.saturating_mul(5))
        .saturating_add(typecnt1.saturating_mul(6))
        .saturating_add(charcnt1)
        .saturating_add(leap1.saturating_mul(8))
        .saturating_add(isstd1)
        .saturating_add(isut1);

    if bytes[4] >= b'2'
        && bytes.len() >= v2_hdr.saturating_add(44)
        && &bytes[v2_hdr..v2_hdr + 4] == b"TZif"
    {
        let timecnt = read_u32(v2_hdr + 32).unwrap_or(0) as usize;
        let typecnt = read_u32(v2_hdr + 36).unwrap_or(0) as usize;
        let data_off = v2_hdr + 44;
        let idx_off = data_off.saturating_add(timecnt.saturating_mul(8));
        let types_off = idx_off.saturating_add(timecnt);
        let end_off = types_off.saturating_add(typecnt.saturating_mul(6));
        if typecnt > 0 && bytes.len() >= end_off {
            let mut chosen_type = 0usize;
            for i in 0..timecnt {
                if let Some(tr) = read_i64(data_off + i * 8) {
                    if unix_secs >= tr {
                        chosen_type = usize::from(bytes[idx_off + i]);
                    } else {
                        break;
                    }
                }
            }
            if chosen_type < typecnt {
                return read_i32(types_off + chosen_type * 6).unwrap_or(0);
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_sequential_four_wav_plus_meta_json_stacks() {
        let tmp =
            std::env::temp_dir().join(format!("bmphone-aec-dump-test-{}", now_epoch_ms_u64()));
        let _ = fs::remove_dir_all(&tmp);

        let mut rec = AecDumpRecorder::new();
        rec.start(AecDumpMeta {
            started_epoch_ms: 1_795_517_000_000,
            input_device: "USB Webcam Mic".to_string(),
            input_hw_rate_hz: 48_000,
            output_device: "HDMI Monitor Speakers".to_string(),
            output_hw_rate_hz: 48_000,
            mic_gain_db: 6.0,
            speaker_gain_db: 0.0,
            aec3_enabled_initial: true,
            aec_backend: "built_in",
            mic_agc_level: "medium",
            mic_ns_level: "low",
            speaker_agc_level: "off",
            in_drift_adjustments: 0,
            out_drift_adjustments: 0,
        });

        let block_rx = [900i16; 480];
        let block_a = [1200i16; 480];
        let block_b = [-800i16; 480];
        let block_c = [50i16; 480];
        let block_d = [100i16; 480];
        for _ in 0..12 {
            rec.push_rx_raw_samples(&block_rx);
            rec.push_render_samples(&block_a);
            rec.push_capture_triplet(&block_b, &block_c, &block_d);
            rec.push_tick(AecDumpTick {
                render_samples: 480,
                capture_blocks: 1,
                delay_hint_ms: 95,
                est_delay_ms: 138,
                lin_erle_db_x10: 115,
                tot_erle_db_x10: 354,
                dt_prob_pct: 0,
                fg_converged: true,
                aec3_enabled: true,
                mic_muted: false,
                rx_raw_samples: 480,
                mic_agc_lvl: 2,
                mic_ns_lvl: 1,
                spk_agc_lvl: 0,
                far_echo_guard: true,
                tx_gain_db_x10: 18,
                rx_gain_db_x10: 0,
                aec_backend_code: 0,
                mic_gain_db_x10: 60,
                spk_gain_db_x10: 0,
            });
        }

        let payload = rec.finish(1, 2).expect("non-empty dump payload");
        let name1 = write_aec_dump_stack(&tmp, &payload).expect("stack 1 saved");
        let name2 = write_aec_dump_stack(&tmp, &payload).expect("stack 2 saved");
        assert!(name1.ends_with("_dump-001"), "got {name1}");
        assert!(name2.ends_with("_dump-002"), "got {name2}");

        let s1 = tmp.join(&name1);
        for fname in [
            "00_rx_raw.wav",
            "01_render_ref.wav",
            "02_mic_raw.wav",
            "03_aec_out.wav",
            "04_tx_final.wav",
            "meta.json",
        ] {
            let meta = fs::metadata(s1.join(fname)).expect(fname);
            assert!(meta.len() > 44);
        }
        let meta_str = fs::read_to_string(s1.join("meta.json")).expect("read meta.json");
        assert!(
            meta_str.contains("\"timeline\":"),
            "expected timeline summary in meta.json"
        );
        let wav_bytes = fs::read(s1.join("01_render_ref.wav")).unwrap();
        assert_eq!(&wav_bytes[0..4], b"RIFF");
        assert_eq!(&wav_bytes[8..12], b"WAVE");
        assert_eq!(wav_bytes.len(), 44 + 12 * 480 * 2);

        let _ = fs::remove_dir_all(&tmp);
    }
}
