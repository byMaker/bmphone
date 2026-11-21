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

## 3. Real-Time Callback & Pure-Rust `AEC3` Invariants

When hardware `cpal` streams are active (Stage 3+):

- **Zero RT Violations:** Inside `cpal` input/output callbacks, mutex locks, heap allocations (`Vec`, `Box`, `String`), syscalls, I/O, logging, and panics are strictly forbidden; frames cross thread boundaries solely via pre-allocated lock-free `rtrb` SPSC ring buffers.
- **No Cascaded OS Echo Cancellation:** `bmphone` never enables PipeWire/PulseAudio `echo-cancel` modules alongside internal `AEC3`.
- **Signal Ordering:** Far-end render (`2 x 10 ms`) feeds `AEC3` render analysis immediately prior to speaker output with combined stream latency (`stream_delay_ms`); raw linear microphone capture (`2 x 10 ms`) passes through `AEC3` *before* software mute and *before* `AudioPort::capture_frame_20ms`.
- **Isolated Alert Audio:** Ringtones, ringback tones, and speaker test signals play outside the `AEC3` capture path so alert audio never leaks into outbound RTP or corrupts adaptive filter weights.

---

## 4. Lock-Free Bidirectional Visualizer Telemetry

`SharedVoiceTelemetry` publishes normalized fixed-point (`Q10000`) atomics every `20 ms`:

- `tx_rms` & `tx_bands[3]` (`low`, `mid`, `high` energy proxies for outbound speech).
- `rx_rms`, `rx_bands[3]`, and `rx_frame_seq` (for inbound speech and packet-arrival rhythm).

These metrics drive all 4 user-selectable dot-array visualizers (`Dot Matrix Wave`, `Silk Particle Flow`, `Cloud Transfer`, `Mirror Horizon`) at `60 FPS` with zero lock contention.
