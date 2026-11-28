//! MODULE_CONTRACT: Multi-format custom ringtone file/byte decoder (`MP3`, `WAV`, `OGG`, `Opus`, `FLAC`, `M4A` via `symphonia` + `opus-pure`), linear resampler, and `48 kHz` loudness conditioning.
//! INVARIANTS: `#![forbid(unsafe_code)]`; enforces `25 MiB` file-size and `60 s` decoded-duration safety bounds; strictly isolated from real-time `cpal` audio callbacks.
//! SAFETY_AND_RT: Non-real-time control/background worker decoding returning immutable `Arc<[i16]>` buffers.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use opus_pure::{OggOpusReader, Trim, MAX_PACKET_SAMPLES};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::tones::raised_cosine_edge;
use crate::CANONICAL_SAMPLE_RATE_HZ;

/// Reserved ringtone preset identifier selecting the user-imported custom ringtone buffer.
pub const CUSTOM_RINGTONE_ID: &str = "custom";
/// Audio file extensions supported for user-imported custom ringtones (`Settings -> Audio`).
pub const SUPPORTED_RINGTONE_EXTENSIONS: [&str; 6] = ["mp3", "wav", "ogg", "opus", "flac", "m4a"];

const MAX_CUSTOM_RINGTONE_FILE_BYTES: usize = 25 * 1024 * 1024; // 25 MiB safety bound
const MAX_CUSTOM_RINGTONE_SECONDS: usize = 60;

pub(crate) fn decode_opus_to_mono_48k(opus_bytes: &[u8]) -> Result<Vec<f32>, String> {
    let mut reader = OggOpusReader::new(Cursor::new(opus_bytes))
        .map_err(|_| "Invalid or corrupted Ogg Opus container".to_string())?;
    let head = reader.head().clone();
    let channels = (head.channel_count as usize).max(1);
    let mut decoder = head
        .decoder(CANONICAL_SAMPLE_RATE_HZ as i32)
        .map_err(|_| "Failed to initialize Opus decoder".to_string())?;
    let Ok(mut trim) = Trim::new(&head, CANONICAL_SAMPLE_RATE_HZ as i32, channels) else {
        return Err("Invalid Opus pre-skip metadata".to_string());
    };

    let max_samples = (CANONICAL_SAMPLE_RATE_HZ as usize) * MAX_CUSTOM_RINGTONE_SECONDS;
    let mut block = vec![0.0_f32; MAX_PACKET_SAMPLES * channels];
    let mut mono_48k: Vec<f32> = Vec::with_capacity((CANONICAL_SAMPLE_RATE_HZ as usize) * 32);

    for pkt_res in reader.packets() {
        let Ok(pkt) = pkt_res else {
            break;
        };
        let Ok(n_frames) = decoder.decode(&pkt.data, MAX_PACKET_SAMPLES, &mut block) else {
            continue;
        };
        let kept = trim.keep(&pkt, &block[..n_frames * channels]);
        if channels == 1 {
            for &s in kept {
                mono_48k.push(if s.is_finite() {
                    s.clamp(-1.0, 1.0)
                } else {
                    0.0
                });
            }
        } else {
            let inv_ch = 1.0 / (channels as f32);
            for frame in kept.chunks_exact(channels) {
                let sum: f32 = frame.iter().copied().sum();
                let m = sum * inv_ch;
                mono_48k.push(if m.is_finite() {
                    m.clamp(-1.0, 1.0)
                } else {
                    0.0
                });
            }
        }
        if mono_48k.len() >= max_samples + CANONICAL_SAMPLE_RATE_HZ as usize {
            break;
        }
    }

    Ok(mono_48k)
}

fn resample_f32_linear(src: &[f32], from_hz: u32, to_hz: u32) -> Vec<f32> {
    if src.is_empty() || from_hz == 0 || to_hz == 0 {
        return Vec::new();
    }
    if from_hz == to_hz {
        return src.to_vec();
    }
    let out_len = (((src.len() as f64) * (to_hz as f64)) / (from_hz as f64))
        .round()
        .max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    let step = (from_hz as f64) / (to_hz as f64);
    let last_idx = src.len() - 1;
    for i in 0..out_len {
        let pos = (i as f64) * step;
        let idx = (pos.floor() as usize).min(last_idx);
        let next = (idx + 1).min(last_idx);
        let frac = (pos - (idx as f64)) as f32;
        out.push(src[idx] + (src[next] - src[idx]) * frac);
    }
    out
}

pub(crate) fn condition_mono_48k_to_i16(
    mut mono_48k: Vec<f32>,
    apply_chiptune_lpf: bool,
) -> Result<Box<[i16]>, String> {
    // Trim leading silence so incoming calls and previews start right on the first note.
    if let Some(first_active) = mono_48k.iter().position(|&v| v.abs() > 0.003) {
        let keep_from = first_active.saturating_sub(240);
        if keep_from > 0 {
            mono_48k.drain(0..keep_from);
        }
    }
    let max_samples = (CANONICAL_SAMPLE_RATE_HZ as usize) * MAX_CUSTOM_RINGTONE_SECONDS;
    if mono_48k.len() > max_samples {
        mono_48k.truncate(max_samples);
    }
    if mono_48k.len() < 1_024 {
        return Err("Audio file contains too little audible audio (< 25 ms)".to_string());
    }

    if apply_chiptune_lpf {
        // Gentle 1-pole low-pass at ~11 kHz (`alpha = 0.58` @ 48 kHz) tames harsh square-wave edges
        // while keeping crisp 8-bit chiptune character.
        let mut lp = 0.0_f32;
        for s in &mut mono_48k {
            lp += 0.58 * (*s - lp);
            *s = lp;
        }
    }

    // Normalize loudness to match built-in softphone ringtones comfortably on headsets (`peak <= 0.18`).
    let sum_sq: f64 = mono_48k.iter().map(|&v| (v as f64) * (v as f64)).sum();
    let rms = (sum_sq / (mono_48k.len() as f64)).sqrt() as f32;
    let peak = mono_48k.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
    let target_rms_gain = if rms > 1e-4 { 0.062 / rms } else { 1.0 };
    let peak_cap_gain = if peak > 1e-4 { 0.180 / peak } else { 1.0 };
    let scale = target_rms_gain.min(peak_cap_gain).clamp(0.02, 2.5);

    let total = mono_48k.len() as u64;
    let fade_in = 1_440u64.min(total / 8); // 30 ms smooth attack
    let fade_out = 7_200u64.min(total / 6); // 150 ms smooth loop tail
    let mut pcm = Vec::with_capacity(mono_48k.len());
    for (idx, &v) in mono_48k.iter().enumerate() {
        let env = raised_cosine_edge(idx as u64, total, fade_in, fade_out);
        let scaled = (v * scale * env).clamp(-0.20, 0.20);
        pcm.push((scaled * 32_767.0).round() as i16);
    }
    Ok(pcm.into_boxed_slice())
}

fn is_ogg_opus_bytes(bytes: &[u8], ext_hint: Option<&str>) -> bool {
    if ext_hint.is_some_and(|e| e.eq_ignore_ascii_case("opus")) {
        return true;
    }
    bytes.starts_with(b"OggS")
        && bytes[..bytes.len().min(128)]
            .windows(8)
            .any(|w| w == b"OpusHead")
}

/// Decodes user-supplied audio (`MP3`, `WAV`, `OGG`, `OPUS`, `FLAC`, `M4A`) into normalized `48 kHz` mono PCM.
pub fn decode_custom_ringtone_bytes(
    bytes: &[u8],
    ext_hint: Option<&str>,
) -> Result<Arc<[i16]>, String> {
    if bytes.is_empty() {
        return Err("Selected audio file is empty".to_string());
    }
    if bytes.len() > MAX_CUSTOM_RINGTONE_FILE_BYTES {
        return Err("Audio file exceeds 25 MiB size limit".to_string());
    }

    if is_ogg_opus_bytes(bytes, ext_hint) {
        let mono_48k = decode_opus_to_mono_48k(bytes)?;
        let pcm = condition_mono_48k_to_i16(mono_48k, false)?;
        return Ok(Arc::from(pcm));
    }

    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = ext_hint {
        let clean = ext.trim().trim_start_matches('.');
        if !clean.is_empty() {
            hint.with_extension(clean);
        }
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|_| {
            "Unsupported or corrupted audio file (supported: MP3, WAV, OGG, Opus, FLAC, M4A)"
                .to_string()
        })?;

    let mut format = probed.format;
    let (track_id, codec_params) = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .map(|t| (t.id, t.codec_params.clone()))
        .ok_or_else(|| "No playable audio track found in file".to_string())?;

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|_| "Audio codec inside file is not supported".to_string())?;

    let mut source_rate_hz = codec_params.sample_rate.unwrap_or(CANONICAL_SAMPLE_RATE_HZ);
    let mut mono_src: Vec<f32> = Vec::with_capacity((source_rate_hz as usize) * 10);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let pkt = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => break,
            Err(_) => break,
        };
        if pkt.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&pkt) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };

        let spec = *decoded.spec();
        if spec.rate > 0 {
            source_rate_hz = spec.rate;
        }
        let channels = spec.channels.count().max(1);
        let frames = decoded.frames();
        let cap = (frames * channels) as u64;
        if sample_buf
            .as_ref()
            .is_none_or(|b| b.capacity() < cap as usize)
        {
            sample_buf = Some(SampleBuffer::<f32>::new(cap, spec));
        }
        if let Some(buf) = sample_buf.as_mut() {
            buf.copy_interleaved_ref(decoded);
            let samples = buf.samples();
            if channels == 1 {
                for &s in samples {
                    mono_src.push(if s.is_finite() {
                        s.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    });
                }
            } else {
                let inv_ch = 1.0 / (channels as f32);
                for frame in samples.chunks_exact(channels) {
                    let sum: f32 = frame.iter().copied().sum();
                    let m = sum * inv_ch;
                    mono_src.push(if m.is_finite() {
                        m.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    });
                }
            }
        }
        let cap_src = (source_rate_hz as usize).saturating_mul(MAX_CUSTOM_RINGTONE_SECONDS + 2);
        if mono_src.len() >= cap_src {
            break;
        }
    }

    let mono_48k = resample_f32_linear(&mono_src, source_rate_hz, CANONICAL_SAMPLE_RATE_HZ);
    let pcm = condition_mono_48k_to_i16(mono_48k, false)?;
    Ok(Arc::from(pcm))
}

/// Raw file bytes, normalized lowercase extension, and decoded `48 kHz` mono PCM.
pub type DecodedCustomRingtone = (Vec<u8>, String, Arc<[i16]>);

/// Reads and decodes a custom ringtone file from disk into normalized `48 kHz` mono PCM.
pub fn decode_custom_ringtone_file(path: &Path) -> Result<DecodedCustomRingtone, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    if meta.len() > MAX_CUSTOM_RINGTONE_FILE_BYTES as u64 {
        return Err("Audio file exceeds 25 MiB size limit".to_string());
    }
    let bytes =
        std::fs::read(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| SUPPORTED_RINGTONE_EXTENSIONS.contains(&s.as_str()))
        .unwrap_or_else(|| {
            if bytes.starts_with(b"OggS") {
                if bytes[..bytes.len().min(128)]
                    .windows(8)
                    .any(|w| w == b"OpusHead")
                {
                    "opus".to_string()
                } else {
                    "ogg".to_string()
                }
            } else if bytes.starts_with(b"RIFF") {
                "wav".to_string()
            } else if bytes.starts_with(b"fLaC") {
                "flac".to_string()
            } else if bytes.starts_with(b"ID3")
                || (bytes.len() > 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
            {
                "mp3".to_string()
            } else {
                "m4a".to_string()
            }
        });
    let pcm = decode_custom_ringtone_bytes(&bytes, Some(&ext))?;
    Ok((bytes, ext, pcm))
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use crate::tones::{TonePlayer, RAW_OPUS_HIGH_SCORE_CALL};

    #[test]
    fn custom_ringtone_decodes_wav_and_opus_safely_and_rejects_invalid_bytes() {
        // Synthesize a 16 kHz stereo 16-bit PCM WAV file in memory (~150 ms tone).
        let sample_rate = 16_000_u32;
        let channels = 2_u16;
        let frames = 2_400_u32;
        let data_bytes = frames * (channels as u32) * 2;
        let mut wav = Vec::with_capacity((44 + data_bytes) as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * (channels as u32) * 2).to_le_bytes());
        wav.extend_from_slice(&(channels * 2).to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let s = (((i as f32) * TAU * 660.0 / (sample_rate as f32)).sin() * 14_000.0) as i16;
            wav.extend_from_slice(&s.to_le_bytes());
            wav.extend_from_slice(&s.to_le_bytes());
        }

        let decoded_wav = decode_custom_ringtone_bytes(&wav, Some("wav")).expect("decode wav");
        assert!(decoded_wav.len() >= 6_000); // Resampled 16 kHz -> 48 kHz (~7200 samples)
        assert!(decoded_wav.iter().all(|&s| s.abs() < 7_000));

        let mut player =
            TonePlayer::with_stream_warmup_and_custom(0, Some(Arc::clone(&decoded_wav)));
        player.start_ringtone_preview(CUSTOM_RINGTONE_ID);
        let mut out = [0i16; 960];
        assert!(player.fill_samples_48k(&mut out, 1.0));
        assert!(out.iter().any(|&s| s.abs() > 200));

        // Ogg Opus user import also decodes cleanly.
        let decoded_opus = decode_custom_ringtone_bytes(RAW_OPUS_HIGH_SCORE_CALL, Some("opus"))
            .expect("decode opus");
        assert!(decoded_opus.len() > 48_000 * 30);

        assert!(decode_custom_ringtone_bytes(b"", Some("mp3")).is_err());
        assert!(decode_custom_ringtone_bytes(b"not valid audio", Some("mp3")).is_err());
    }
}
