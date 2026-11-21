# Audio Pipeline, Pure-Rust AEC3 & Voice Visualizer Telemetry

## 1. Canonical `48 000 Hz` Framing Contract

`bmphone-audio` standardizes all internal voice processing at **`48 000 Hz` mono 16-bit/float PCM**:

- **`bmsip_engine::AudioPort` quantum:** `20 ms` = **`960` samples** (`FRAME_SAMPLES_48KHZ_20MS`).
- **`AEC3` sub-block quantum:** `10 ms` = **`480` samples** (`AEC3_SUBBLOCK_SAMPLES_10MS`), giving an exact `2 x 10 ms` subdivision per `20 ms` RTP packet without fractional buffering jitter.
- Codec sample-rate adaptation (`Opus 48 kHz`, `G.722 16 kHz`, `G.711 8 kHz`) is handled transparently inside `bmsip-media` / `bmsip-engine`.

---

## 2. Single-Focus Multi-Account Arbitration (`SingleFocusAudioHub`)

Because `bmphone-core` maintains `0..N` concurrently registered `SipEngine` instances, each engine receives a lightweight `EngineAudioBridge` (`AudioPort`) bound to an atomic slot ID:

1. At most **one** `(AccountId, CallId)` holds hardware audio focus at any moment (`focused_slot_id`).
2. Focused slot frames flow through capture/playback and update `SharedVoiceTelemetry`.
3. Unfocused or locally held engines read zero-filled `960`-sample frames and discard decoded playout without blocking their `20 ms` RTP/RTCP workers.
4. Switching active calls in `PhoneController` automatically sends `EngineCommand::Hold` to the previously active call before moving `focused_slot_id`.

---

## 3. Real-Time Callback, Drift Compensation & Pure-Rust `AEC3` Invariants

When hardware `cpal` streams are active (`AudioRuntime`, introduced in `v0.3.0`):

- **Zero RT Violations:** Inside `cpal` input/output callbacks, mutex locks, heap allocations (`Vec`, `Box`, `String`), syscalls, I/O, logging, and panics are strictly forbidden; frames cross thread boundaries solely via pre-allocated lock-free `rtrb` SPSC ring buffers.
- **On-Demand Hardware Stream Lifecycle:** Capture and playback `cpal` streams open only while needed (`voice_active`, `Settings -> Audio` monitoring, `Test Mic (3s)`, or active ringtone/chime playback) with a `600 ms` idle-close hysteresis and `500 ms` hot-unplug retry backoff. Input configuration prefers native `1`-channel mono `48 000 Hz`, and `2`-channel headset inputs avoid `-6 dB` attenuation when only one channel carries the mic signal.
- **Edge Resampling, Pre-Roll & Clock Drift:** Devices operating outside `48 000 Hz` pass through allocation-free `LinearResampler` instances at the I/O edges. Outbound TX capture holds a `30 ms` (`1 440`-sample) SPSC pre-roll before streaming full `960`-sample `20 ms` frames (smoothing brief underruns with a `64`-sample ramp), hardware output pre-seeds `30 ms` of silence and paces `1 × 480`-sample block per `10 ms` tick, and `DriftCompensator` maintains `10..120 ms` equilibrium via smooth `479`/`480`/`481`-sample adaptation.
- **No Cascaded OS Echo Cancellation & Live Bypass:** `bmphone` never enables PipeWire/PulseAudio `echo-cancel` modules alongside internal `AEC3`, and users can toggle `AEC: ON / OFF` live during a call (`UiCommand::SetAecEnabled`) or in `Settings -> Audio` to run clean direct audio.
- **Signal Ordering:** Far-end render (`2 x 10 ms`) passes optional `speaker_gain_db` soft limiting and feeds `Aec3Pipeline::analyze_render_10ms` immediately prior to speaker output (`stream_delay_ms`); raw linear microphone capture passes `Aec3Pipeline::process_capture_10ms` (`512`-tap `16 kHz` NLMS + Geigel double-talk guard with `150 ms` speech hangover + smoothed NLP gate) *before* `mic_gain_db` soft limiting, software mute, and `AudioPort::capture_frame_20ms`.
- **Isolated Alert Audio:** Ringtones (`RINGTONE_PRESETS`), ETSI `425 Hz` ringback, and speaker test signals stream through a separate alert `rtrb` queue mixed directly in the `cpal` output callback outside `AEC3` so alert audio never leaks into outbound RTP or corrupts adaptive filter weights.

---

## 4. Lock-Free Bidirectional Visualizer Telemetry

`SharedVoiceTelemetry` publishes normalized fixed-point (`Q10000`) atomics every `20 ms`:

- `tx_rms` & `tx_bands[3]` (`low`, `mid`, `high` energy proxies for outbound speech).
- `rx_rms`, `rx_bands[3]`, and `rx_frame_seq` (for inbound speech and packet-arrival rhythm).

These metrics drive all 4 user-selectable dot-array visualizers (`Dot Matrix Wave`, `Silk Particle Flow`, `Cloud Transfer`, `Mirror Horizon`) at `60 FPS` with zero lock contention.
