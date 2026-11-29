# bmphone Architecture

## 1. Crate Dependency DAG & Layer Contracts

Every crate in the `bmphone` workspace enforces `#![forbid(unsafe_code)]` and consumes `bmsip` (`v0.17.1`) strictly as a pinned GitHub `git` dependency without duplicating SIP, SDP, RTP/RTCP, SRTP, or codec logic.

```text
                ┌───────────────┐
                │  bmphone-app  │  (Ubuntu GNOME `eframe`/`egui` Desktop UI)
                └───────┬───────┘
                        │ UiCommand / AppStateSnapshot
                        ▼
                ┌───────────────┐
                │ bmphone-core  │  (Headless Multi-Account Supervisor)
                └──┬────┬────┬──┘
       ┌───────────┘    │    └────────────┐
       ▼                ▼                 ▼
┌──────────────┐ ┌───────────────┐ ┌──────────────────┐
│bmphone-audio │ │bmphone-storage│ │bmphone-platform  │
│ (48kHz Hub & │ │ (Atomic JSON  │ │ (Keyring, Logs,  │
│  Telemetry)  │ │  Persistence) │ │  SNI & D-Bus)    │
└──────┬───────┘ └───────────────┘ └──────────────────┘
       │ AudioPort
       ▼
┌──────────────┐
│ bmsip-engine │  (0..N isolated SIP/RTP/SRTP engines)
└──────────────┘
```

### Layer Invariants

- **`bmphone-storage`:** Crash-safe atomic JSON writes (`temp file + sync_all + fs::rename`) for `AccountProfile`s (`MAX_SIP_ACCOUNTS = 10`), `Contacts`, `10 000`-entry FIFO `History` (`Recents`), `AppPreferences`, and exported `bmsip` Black-Box JSON call traces. Zero secret fields exist in serialized structs.
- **`bmphone-platform`:** Narrow traits and Linux D-Bus/TZif adapters isolating OS Keyring (`OsKeyringCredentialStore` + `InMemoryCredentialStore`), secret-redacting `AppLogBuffer`, RFC 8536 `/etc/localtime` local calendar formatting (`LocalDateTime`), XDG Portal theme detection (`LinuxThemeDetector`), pure-Rust SVG/squircle rasterizer & Variant A `StatusNotifierItem` + `dbusmenu` tray (`icon.rs`, `LinuxTrayBackend`), automatic user `.desktop` / `hicolor` icon setup (`paths.rs`), POSIX `SIGINT`/`SIGTERM` signal flag (`signals.rs`), actionable `org.freedesktop.Notifications` (`LinuxNotificationBackend`), and single-instance D-Bus wakeup (`com.bymaker.bmphone.SingleInstance`).
- **`bmphone-audio`:** Canonical `48 000 Hz` mono framing (`960` samples per `20 ms` `AudioPort` frame = `2 x 480`-sample `10 ms` `AEC3` sub-blocks), lock-free `rtrb` SPSC hardware queues, on-demand `cpal 0.18` (`pulseaudio`) headset capture/playback (`AudioRuntime`) with edge resampling and drift compensation, unified `MultiBackendAec` dispatcher over three pure-Rust echo cancellation engines (`BuiltIn` `Aec3Pipeline` Dual-Filter P-MDF, `Sonora` WebRTC APM `BSD-3-Clause`, and `WebrtcAec3` `MIT OR BSD-3-Clause`), 4-level (`Off | Low | Med | High`) `48 kHz` `TxVoiceProcessor` (post-AEC `WebRTC AGC2` + RNN-VAD + limiter + residual-echo guard + `NS`) and `RxVoiceNormalizer` (pre-AEC speaker `WebRTC AGC2` + limiter with `-78 dBFS` DTX floor priming), non-blocking 5-WAV + `meta.json` `"timeline"` diagnostic `AecDumpRecorder`, procedural + embedded `48 kHz` Opus (`opus-pure`) `TonePlayer` (`20 s` previews), wait-free atomic focus/mute gating (`SingleFocusAudioHub`), and lock-free `VoiceVisSnapshot` spectral + ITU-T Q.23 DTMF metrics.
- **`bmphone-core`:** Zero GUI dependencies. Spawns one independent `bmsip_engine::SipEngine` per enabled `AccountId` (`0..=10`) with `25 s` RFC 5626 UDP NAT keep-alives, tracks per-account RFC 3842 / RFC 6665 Voicemail MWI state (`VoicemailMwiPolicy`, `AccountVoicemailSummary`, `DialVoicemail`, DND-aware notification deduplication), caches Keyring password presence (`has_password`), and enforces **Single-Focus Audio Arbitration**: dialing, answering, or focusing a second call across any account automatically places the previously active call on `SIP Hold` (`EngineCommand::Hold`) before switching audio focus.
- **`bmphone-app`:** Immediate-mode Ubuntu GNOME (Libadwaita + Yaru) single-window UI (`420x640` up to `840x1280 px`, `90%..180%` scale) rendering `AppStateSnapshot`s across `Accounts | Audio | General | Logs | About` (including persisted `Auto / Light / Dark` `ThemePreference`), call workflows with decoupled `[▾ | AEC]` & `[🎚 Voice]` mixer controls, zero-clutter HeaderBar voicemail pill & auto-opening `DTMF` keypad on voicemail retrieval calls, `egui-phosphor` icons, toggleable 16-band `Spectrum Bars` + DTMF call background (on by default), persisted contact groups & always-visible SIP line badges, and non-blocking `UiCommand` dispatch.

---

## 2. Concurrency & Wayland/X11 Background Model

1. **No Global Singletons:** Multiple `PhoneController` instances run concurrently in integration tests within one process.
2. **Dedicated GUI Window Session Thread & Background Polling:** Each visible `eframe` window session runs on a dedicated `bmphone-gui-window` thread (`with_any_thread(true)`, `vsync: false`). When `[×]` hides `bmphone` to the background, exiting that thread drops `eframe`'s thread-local `EventLoop` and closes the Wayland `wl_display` socket immediately without compositor stalls, while `main` continues ticking `PhoneController` (`50 ms`) for SIP registrations, incoming calls, tray clicks, and D-Bus wakeups before spawning a fresh window session on restore.
3. **Graceful Vanilla GNOME Fallback:** `LinuxTrayBackend::is_available` caches `org.freedesktop.DBus.NameHasOwner("org.kde.StatusNotifierWatcher")` on a `3 s` background worker thread; single-instance D-Bus activation (`bmphone`) always raises or reopens an existing background instance.

---

## 3. Staged Roadmap

- **`v0.1.0` (Stage 1 — Completed):** Workspace scaffold, Docker multi-PBX lab, atomic `bmphone-storage`, OS Keyring & redacted `AppLogBuffer`, `SingleFocusAudioHub`, headless multi-account `PhoneController`, and PBX integration tests.
- **`v0.2.0`–`v0.2.2` (Stage 2 — Completed):** Ubuntu GNOME (Libadwaita + Yaru) frameless `eframe`/`egui` desktop UI (`420x640 px`), XDG Portal Dark/Light sync, Contacts-first workflow, `StatusNotifierItem` tray, D-Bus single-instance wakeup, actionable Freedesktop notifications, system fonts & vector icons, and selectable dot-array voice visualizers.
- **`v0.3.0`–`v0.3.1` (Stage 3 — Completed):** On-demand `48 kHz` `cpal` headset capture/playback over `rtrb` SPSC ring buffers, pure-Rust `AEC3` with live bypass toggle, device hot-plug recovery & drift compensation, `Settings -> Audio` device pickers, Mic/Speaker Gain, 3-second Mic Record/Playback test, Speaker test, and isolated procedural ringtones.
- **`v0.4.0` (Stage 4 — Completed):** Complete multi-line call controls (`183` Early Media, keyboard & dual `DTMF`, Blind/Attended `REFER`/`Replaces` Transfer, `NetworkChanged` route recovery, per-account codec priority & TLS/SDES UI controls, and in-app Black-Box JSON export).
- **`v0.5.0`–`v0.5.2` (Stage 5 — Completed):** True `48 kHz` 3-band speech filterbank (`low < 450 Hz`, `mid 450..2800 Hz`, `high > 2800 Hz`), logarithmic `dBFS` perceptual telemetry, `110 ms` ITU-T Q.23 DTMF sidetone, and callback-resident `TonePlayer` synthesis eliminating PipeWire `1024`-quantum underruns.
- **`v0.6.0`–`v0.6.8` (Stage 6 — Completed):** Elastic `2×` window sizing (`384x560..840x1280 px`), `90%..180%` UI scaling, HeaderBar Minimize + enabled-only account switcher (`0..10` accounts, per-account DND & reconnect), `egui-phosphor` icons, modular `UiTokens` + `components/` + `ui/` screen architecture, unified inline editors with `Tab` focus traversal & floating mini-toasts, directory contact groups (`<Groups A–Z> | Other`) + global `Name`/`Extension` sorting, 2-line call switcher, codec & TLS/SRTP encryption badges + split `[▾ | AEC]` selector, `Settings -> About`, virtualized `10 000`-entry `History` log, native PipeWire/PulseAudio `cpal 0.18` enumeration, Lindley-gated `40 ms` playout, automatic inbound RTP `ptime` (`2.5`–`120` ms) & rate adaptation (`bmsip v0.16.3`), three selectable pure-Rust `48 kHz` echo cancellation engines + `.env`-gated (`dev`/`prod`) 4-WAV diagnostic call dump recorder, embedded `48 kHz` 8-bit Opus ringtones, clean Wayland hide-to-background thread lifecycle, toggleable 16-band `Spectrum Bars` call visualizer with ITU-T Q.23 dual-band DTMF impulses, and multi-PBX `Asterisk` + `FreeSWITCH` + `Kamailio` integration suite.
- **`v0.7.1`–`v0.7.6` (Stage 7 — Completed):** `48 kHz` 4-level Voice DSP (`TxVoiceProcessor` post-AEC `WebRTC AGC2` + residual-echo guard + `NS`, pre-AEC `RxVoiceNormalizer` Speaker `AGC2` + limiter with `-78 dBFS` DTX priming), 5-WAV (`00_rx_raw`..`04_tx_final`) + `"timeline"` diagnostic dumps, automatic `25 s` RFC 5626 UDP CRLF NAT keep-alives (`bmsip v0.16.4`), dedicated `Settings -> Audio` tab with `(?)` help popovers & 2-row full-width Ringtone picker, decoupled in-call `[🎚 Voice]` live mixer, off-thread custom multi-format ringtone decoding (`ringtone_decoder.rs` + `FileDialogBackend` via `symphonia` + `opus-pure`) with `20 s` previews, `Arc`-backed zero-copy UI snapshots & debounced preference disk flushes, non-blocking FQDN DNS resolution on account startup, modular `controller/{mod,commands,events,network,classify}`, `audio/engine/{mod,devices,streams,worker}`, `linux_dbus/{single_instance,theme,notifications,file_picker}`, and `ui/{settings,call}/*` + `ActivePopover` architecture, reordered `Settings -> General`, scrollable contact group tabs & persisted section + always-visible SIP line bindings, standardized compact segmented filters & unified design-token system (`UiTokens` / `GnomeYaruPalette`), `24px` + `48px` HiDPI tray icons, blue registered-DND indicator, OS Keyring password status indicator, and per-transport account port/SRTP preservation.
- **`v0.8.0`–`v0.8.2` (Stage 8 — Completed):** End-to-end SIP Voicemail & Message Waiting Indication (`bmsip v0.17.0`–`v0.17.1`, RFC 3842 `application/simple-message-summary` & RFC 6665 `SUBSCRIBE`/`NOTIFY`), hybrid `VoicemailMwiPolicy::{Auto, Subscribe, Unsolicited, Disabled}`, automatic `sip:asterisk@...` placeholder filtering & custom mailbox override (`*97`), zero-clutter HeaderBar unread pill & per-line dropdown dial action, actionable Freedesktop voicemail notifications & Variant A SNI tray (`phone.svg` status handset + contextual call/line menu), automatic in-call DTMF keypad activation on voicemail retrieval, separated `Voice Clarity` / `Ringtone` audio settings cards, Dockerized Asterisk `app_voicemail` integration suite, `bm` 14-dot desktop icon & `.desktop` installer, standard Linux CLI flags / `SIGINT` graceful shutdown, repository brand kit & UI showcase, and hardened D-Bus single-instance IPC retry/guard.
- **`v0.9.0` (Current — Stage 9):** Multi-distro stripped `prod` Linux release packaging (`scripts/package-linux.sh`: `.deb`, `.rpm`, Arch `.pkg.tar.zst`, portable `.tar.gz`, `SHA256SUMS`), system-package desktop/icon detection in `paths.rs`, automated Debian Bookworm GitHub Actions release pipeline (`.github/workflows/release.yml`), persisted `ThemePreference` (`Auto | Light | Dark`) in `Settings -> General`, and separated `Audio & DTMF` / `Voicemail & MWI` account editor sections.
