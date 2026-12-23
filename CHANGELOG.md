# Changelog

All notable changes to `bmphone` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.11.2] - 2026-12-23

### Fixed
- **Eliminated In-Call CPU/GPU Spin-Loop & Optimized Voice Visualizer (`bmphone-app`, `bmphone-core`):**
  - Added `request_paced_repaint` compensating for `egui 0.31`'s internal `predicted_dt` (`16.67 ms`) subtraction so `<= 16 ms` repaint requests no longer collapse to `Duration::ZERO` under `vsync: false` (eliminating uncapped multi-thousand-FPS CPU/GPU spikes during calls even with the visualizer disabled).
  - Added a `16 ms` (`<= 62.5 FPS`) frame ceiling in `EframeWindowShell`, adaptive repaint rates (`30 FPS` active speech visualizer, `~11 FPS` silent/hold breathing, `4 FPS` timer-only when visualizer is off or hidden), and activity-driven `PhoneController::tick_with_activity` heartbeat (`0 FPS` idle GPU when no SIP/BLF/MWI/tray events arrive).
  - Replaced per-dot `painter.circle_filled` tessellation in `visualizer.rs` with a single batched `egui::Mesh` using a pre-baked `32×32` soft-dot texture and separable `O(cols + rows)` wave trigonometry.

### Changed
- **Fresh-Install Audio Defaults (`bmphone-storage`, `bmphone-audio`):**
  - Updated new-install defaults to `Mic Gain: 100%` (`0.0 dB`), `Auto Gain: Off`, `Speaker Gain: 100%` (`0.0 dB`), `Auto Level: Off`, `Echo Cancel: Sonora (WebRTC AEC3)` enabled, and `Noise Filter: Med`, while preserving backwards-compatible `BuiltIn` fallback for legacy `preferences.json` files.

## [0.11.1] - 2026-12-23

### Fixed
- **Instant Local Hangup, Resilient `CANCEL`/`BYE` Teardown & Auto Black-Box Traces (`bmsip v0.20.2`, `bmphone-core`):**
  - Upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.20.2` (`f5fd03e`) for `CANCEL` final-response handling (`481`/`408` and `2xx`-without-`487` early-dialog `BYE` escalation), immediate RTP/RTCP teardown on `EngineCommand::Hangup` with preserved Black-Box RTP counters, and `35 s` draining of previous ephemeral UDP sockets on `NetworkChanged`.
  - Decoupled local call hangup (`initiate_local_hangup`, `closing_calls`, `hangup_at_epoch_ms`) so `End Call` closes the active call card, releases audio focus, plays the end tone, and restores any held line immediately (`0 ms`) while `CANCEL`/`BYE` finishes asynchronously; normalized locally cancelled outbound calls ending in `408` timeout to clean `487 / "Cancelled"` in call history.
  - Moved `last_route_ip` tracking onto each `RunningAccount` inside `probe_outbound_route_change`, rebinding only the specific account whose outbound route IP changed instead of cross-rebinding unrelated VPN, LAN, or Docker accounts.
  - Automatically persists Flight Recorder Black-Box JSON snapshots to `diagnostics/` when a call terminates via abnormal signaling timeout (`CANCEL`/`BYE`/`ACK` timeout or `408` on locally ended/connected calls).

## [0.11.0] - 2026-12-23

### Added
- **Hybrid BLF + PIDF Presence (`Event: dialog` + `Event: presence`) & PBX Subscription ACL (`bmsip v0.20.1`, `bmphone-core`, `bmphone-app`):**
  - Upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.20.1` (`20971ac`) for RFC 3863/4480 PIDF/RPID presence companionship, ACL-aware `BlfStatus::Unavailable` with RFC 6665 backoff/halt rules, silent `489` fallback to pure `Event: dialog`, and graceful Digest `401`/`407` de-REGISTER drain on account disable/shutdown.
  - `bmphone-core`: added `ContactBlfStatus::Unavailable` and `note: Option<String>` on `ContactBlfSummary`, mapping unregistered peers (`<basic>closed</basic>`) to `Offline` and denied/missing-hint subscriptions (`403`/`404`/`rejected`/`noresource`) to `Unavailable` with PBX reason text.
  - `bmphone-app`: rendered a muted hollow-ring `N/A` pill badge (`○ N/A`) distinct from filled-dot `Offline` (`● Offline`) without adding extra editor inputs, showing detailed PBX reason tooltips and updating the BLF help popover.
- **RFC 3326 `AnsweredElsewhere` Call Outcome (`bmphone-storage`, `bmphone-core`, `bmphone-app`):**
  - Added `CallOutcomeRecord::AnsweredElsewhere` (`is_missed() == false`) so unanswered inbound calls cancelled with `SIP;cause=200` or `Q.850;cause=26` (e.g., answered on another phone or picked up via BLF) suppress missed-call notifications, unread badge increments, and red missed modals, appearing neutrally as `"Answered elsewhere"` in call history.
- **Expanded 3-PBX Live Verification (`bmphone-core`):**
  - Extended `multi_account_integration.rs` to verify unregistered Asterisk hints (`1004` → `Offline`), missing hints (`9999` → `Unavailable`), instant `Offline` → `Idle` transitions on account disable/re-enable, Kamailio `489 Bad Event` fallback, FreeSWITCH `710` presence transitions, and `AnsweredElsewhere` across Asterisk and FreeSWITCH pickups.

## [0.10.0] - 2026-12-03

### Added
- **Busy Lamp Field (BLF, RFC 4235) & Directed Call Pickup (`bmsip v0.18.0`, `bmphone-storage`, `bmphone-core`, `bmphone-app`):**
  - Upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.18.0` (`749fe69`) for RFC 4235 `Event: dialog` `SUBSCRIBE`/`NOTIFY` parsing and RFC 3891 `Replaces` pickup support.
  - `bmphone-storage`: added `ContactEntry::blf_enabled` and `AccountProfile::pickup_prefix` (`DEFAULT_PICKUP_PREFIX = "**"`) with backwards-compatible JSON migrations and validation.
  - `bmphone-core`: added `ContactBlfStatus` (`Idle | Ringing | Busy | Offline`), `ContactBlfSummary`, `UiCommand::PickupBlfContact`, concrete SIP line auto-pinning for BLF contacts, automatic `SetBlfTargets` synchronization, and local-extension fallback matching when a PBX emits an internal SIP domain (e.g., `@freeswitch`) in `<dialog-info entity="...">` while the account is configured by IP.
  - `bmphone-app`: added an automatic virtual `BLF` group tab in `Contacts`, real-time status pills (`Idle`, `Ringing`, `Busy`, `Offline`), contextual `Pickup` button replacing `Call` while ringing, concrete-line-only `SIP Line` selector when BLF is enabled (hiding `Default Outbound Line`), compact `(?)` help popovers (`268 px`) for BLF and Audio controls, and `Pickup Prefix` configuration in `Settings -> Accounts`.
- **Call Connect & End Tones (`bmphone-audio`, `bmphone-storage`, `bmphone-core`, `bmphone-app`):**
  - Added soft, click-free `Connect Tone` and `End Tone` audio cues with persisted toggles under `Settings -> Audio -> Call Tones`, and isolated `ringtone_preview_playing` state so speaker tests or call tones no longer flip the Ringtone `Preview` button to `Stop`.
- **Multi-PBX Docker BLF & Pickup Testbed (`.devcontainer/{asterisk,freeswitch,kamailio}`, `bmphone-core`):**
  - Enabled RFC 4235 `Event: dialog` presence, Directed Call Pickup (`**1001..**1004`), and single-window solo BLF simulators across all three lab PBXs: Asterisk (`hints`, `notify_early_inuse_ringing`, `610`/`*610`/`**610` via `Custom:blf610`), FreeSWITCH (Sofia SQLite presence, `multiple-registrations=false`, `710`/`*710`/`**710`), and Kamailio (`dialog`, `presence`, `presence_dialoginfo`, `pua_dialoginfo` with in-memory `publ_cache=2`, `489 Bad Event` filtering, and proxy forwarding for `610`/`710`).
  - Added live integration tests `live_all_three_pbx_blf_dialog_presence_and_pickup` and `live_freeswitch_udp_ip_blf_710`.

### Fixed
- `bmphone-app` & `bmphone-platform`: enforced opaque `CentralPanel` fill under Wayland, raised minimum window height to `384x600` to prevent overlapping transfer/DTMF controls, and hardened notification dismissal when answering or cancelling calls.

## [0.9.0] - 2026-11-29

### Added
- **Multi-Distro Linux Release Packaging & GitHub Actions Pipeline (`scripts/package-linux.sh`, `.github/workflows/release.yml`, `.devcontainer`):**
  - Added isolated `BMPHONE_BUILD_MODE=prod` stripped binary packaging (`scripts/package-linux.sh`) producing `.deb` (Ubuntu 22.04+ / Debian 12+ / Mint), `.rpm` (Fedora / openSUSE / RHEL 10+ via 64-bit SONAME dependencies), Arch Linux `.pkg.tar.zst` (`pacman -U` with `.PKGINFO` + `.MTREE`), portable `.tar.gz`, and `SHA256SUMS` without overwriting local `dev` builds.
  - Added automated Debian Bookworm (`glibc 2.35`) GitHub Actions workflow (`.github/workflows/release.yml`) publishing draft-to-immutable GitHub Releases (`Pre-release` for `0.x.y`).
- **Theme Selector (`bmphone-storage`, `bmphone-core`, `bmphone-app`):**
  - Added persisted `ThemePreference` (`Auto | Light | Dark` in `preferences.json`) and an `Appearance -> Theme` selector in `Settings -> General`.

### Changed
- `bmphone-platform::paths`: `ensure_user_desktop_integration` skips redundant `~/.local/share` writes when system-wide package files (`/usr/share/applications/bmphone.desktop` and `/usr/share/icons/hicolor/scalable/apps/bmphone.svg`) are installed.
- `bmphone-app::ui::settings::accounts`: separated `Audio & DTMF` and `Voicemail & MWI` into distinct editor sections.

## [0.8.2] - 2026-11-29

### Added
- `README.md` & `assets/showcase.png`: added multi-account SIP, 2-line active call (`48 kHz` Sonora `AEC3` + `SDES-SRTP`), and call history UI showcase banner.

### Fixed
- `bmphone-platform::linux_dbus::single_instance` & `bmphone-app`: hardened session D-Bus single-instance IPC with 3-attempt forwarding retry (`60 ms` backoff), bus-owner re-acquisition on race/exit, and explicit `SingleInstanceOutcome::ExistingUnreachable` error exit (`--replace` hint) instead of opening a duplicate GUI window when an existing owner fails to respond, plus unit tests for consecutive `DialUri` / `Activate` / `Quit` dispatch.

## [0.8.1] - 2026-11-29

### Added
- **Standard Linux CLI UX & Signal Shutdown (`bmphone-app`, `bmphone-platform`):**
  - Added `-h` / `--help`, `-V` / `--version`, `-v` / `--verbose`, `-q` / `--quiet`, `--replace`, `--quit` (via D-Bus `SingleInstance`), `BMPHONE_LOG`, `NO_COLOR`, and POSIX/GNU exit codes (`0`, `1`, `2`, `130`), plus `SIGINT`/`SIGTERM` handling via `ctrlc` for clean SIP unregistration on console shutdown.
  - Added automatic user-level freedesktop desktop entry and scalable `hicolor` icon installation (`ensure_user_desktop_integration`).
  - Added repository brand kit (`assets/logo.svg`, `assets/logo-512.png`, `assets/social-preview.png`) and `rustdoc` logo branding.

### Changed
- **Brand Mark, Variant A Smart System Tray & Dependency Maintenance (`bmphone-platform`, `bmphone-app`, `NOTICE`):**
  - Updated the window and `Settings -> About` brand icon to the 14-dot `bm` Yaru squircle (`render_app_squircle_rgba`) and redesigned the SNI system tray to Variant A (`phone.svg` outline/solid handset + status dot with registration breathing, call ringing blink, and contextual call/hold/mute/line switching menu actions).
  - Upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.17.1` (`019072d`) and expanded `NOTICE` / `Settings -> About` credits (`symphonia`, `ctrlc`, and embedded AI-generated ringtones).

## [0.8.0] - 2026-11-28

### Added
- **SIP Voicemail & Message Waiting Indication (RFC 3842 / RFC 6665):**
  - `bmphone-storage`: added `VoicemailMwiPolicy` (`Auto`, `Subscribe`, `Unsolicited`, `Disabled`) and optional `voicemail_target` (backwards-compatible `accounts.json` defaults) plus `AccountProfile::resolve_voicemail_target` with automatic filtering of unconfigured `sip:asterisk@...` placeholders.
  - `bmphone-platform`: added DND-aware `NotificationBackend::notify_voicemail` (with actionable `"Call Voicemail"` D-Bus button and in-place `replaces_id` updates), `NotificationAction::DialVoicemail`, `TrayState::unread_voicemails`, and `TrayAction::CallVoicemail` (`Call Voicemail (N)` menu item + tooltip count).
  - `bmphone-core`: added `AccountVoicemailSummary`, `AppStateSnapshot::{total_unread_voicemails, has_urgent_voicemail}`, `ActiveCallLine::is_voicemail_call`, `UiCommand::{DialVoicemail, RefreshVoicemail}`, automatic `MwiMode` wiring, and DND-guarded unread increase tracking.
  - `bmphone-app`: added a zero-clutter HeaderBar voicemail badge (amber/red, hidden when `0`), per-line voicemail dial action & count tooltip in the account switcher, auto-opening in-call `DTMF` keypad on voicemail retrieval calls, `· N VM` badge on account cards, and `Voicemail` + `MWI` controls in `Settings -> Accounts`.
  - `.devcontainer/asterisk` & `bmphone-core`: configured Asterisk `app_voicemail` (Unsolicited `1001` on `endpoint`, Solicited `1002` on `aor` with `voicemail_extension=*97`, `*97`/`*98`/`*1001..*1004` dialplan) and added `asterisk_voicemail_unsolicited_and_solicited_mwi_and_retrieval_if_lab_available`.

### Changed
- `Cargo.toml`: upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.17.0` (`c4dc5dd`) and added workspace/crate package metadata (`authors`, `homepage`, `repository`, `description`).
- `bmphone-app::ui::settings::audio`: separated `Voice Clarity` and `Ringtone` into dedicated settings cards.

## [0.7.6] - 2026-11-28

### Changed
- `bmphone-platform`, `bmphone-core`, & `bmphone-app`: introduced the `FileDialogBackend` platform trait (`LinuxFileDialogBackend` + `NoopFileDialogBackend`), split `linux_dbus.rs` into `linux_dbus/{single_instance,theme,notifications,file_picker}`, isolated Wayland/X11 event-loop extensions into `window_platform.rs`, and moved FQDN SIP registrar DNS resolution off the UI thread while keeping literal IP binds synchronous.

## [0.7.5] - 2026-11-28

### Changed
- `bmphone-core` & `bmphone-audio`: decomposed monolithic `controller.rs` into `controller/{mod,commands,events,network,classify}`, split `audio/engine.rs` into `engine/{mod,devices,streams,worker}` isolating real-time `cpal` callbacks inside `streams.rs`, extracted file/codec ringtone decoding into `ringtone_decoder.rs`, and centralized storage-to-audio enum conversions (`to_aec_engine_kind`, `to_dsp_level`).

## [0.7.4] - 2026-11-28

### Changed
- `bmphone-app`: split monolithic `settings_view.rs` (`ui/settings/{mod,accounts,audio,general,logs,about}`), `call_view.rs` (`ui/call/{mod,drawers,popovers,incoming_and_summary}`), `components/inputs.rs` (`components/navigation.rs` + `percentage_gain_slider`), and `ui/window_chrome.rs`, unified all four floating popovers behind a single mutually-exclusive `ActivePopover` state + `anchored_popover` container, and grouped in-call drawer state into `InCallUiState`.

## [0.7.3] - 2026-11-28

### Changed
- `bmphone-core`, `bmphone-platform::logging`, & `bmphone-audio::engine`: converted `AppStateSnapshot::{contacts, preferences, audio_devices, logs}` to `Arc`-shared values with sequence-cached log filtering (`AppLogBuffer::snapshot_arc`), debounced `preferences.json` disk writes (`250 ms` idle + shutdown/drop flush) during live gain slider drags, and moved custom ringtone file decoding off the GUI thread (`spawn_custom_ringtone_picker_and_decode`).

### Fixed
- `bmphone-app::ui::settings_view`: redesigned `Settings -> Audio -> Ringtone` into a 2-row header + full-width `ComboBox` layout matching `Microphone` and `Speakers` so action buttons never clip at compact window widths.

## [0.7.2] - 2026-11-28

### Changed
- `bmphone-app::theme`, `bmphone-app::components`, `bmphone-app::ui`, & `bmphone-app::visualizer`: consolidated design tokens (`UiTokens` `radius_xs..radius_lg`, `font_label`, `font_micro`) and semantic palette helpers (`GnomeYaruPalette::tinted_pair`, `fg_subtle`, `fg_disabled`, `border_subtle`, `popover_frame`, `paint_tinted_badge`), unifying popovers, tinted status/security chips, warning banners, shadows, and typography across all views.
- `bmphone-platform::linux_tray`: synchronized system tray status badge colors with `GnomeYaruPalette` and added a `48x48` ARGB32 icon alongside `24x24` for sharp HiDPI tray rendering.

### Fixed
- `bmphone-app::ui::settings_view`: replaced the inverted `Layout::bottom_up` container in `Settings -> Logs` with a top-down `ScrollArea` and measured footer height reserve so the log card, `AEC Call Dump`, and `Export Call Black-Box JSON` stack cleanly without card overlap or bottom-nav clipping.

## [0.7.1] - 2026-11-28

### Added
- `bmphone-audio::voice_dsp`, `bmphone-storage`, `bmphone-core`, & `bmphone-app`: added `48 kHz` 4-level (`Off | Low | Med | High`, `VoiceDspLevel`) voice conditioning (`TxVoiceProcessor` post-AEC `WebRTC AGC2` + RNN-VAD + hard limiter + conditional `80 Hz` HPF + spectral Noise Suppression `~6/12/21 dB`, with a dB-domain residual-echo guard preventing echo amplification during far-end speech, and `RxVoiceNormalizer` pre-AEC speaker `WebRTC AGC2` + limiter with `-78 dBFS` DTX floor priming), exposed via `Settings -> Audio`, contextual `(?)` help popovers, and a dedicated in-call `[🎚 Voice]` live mixer popover.
- `bmphone-audio::aec_dump`: expanded diagnostic call dumps to 5 synchronized `48 kHz` WAV channels (`00_rx_raw.wav` pre-Speaker-AGC through `04_tx_final.wav`) with 20-column per-tick telemetry (`aec_backend_code`, `mic_gain_db_x10`, `spk_gain_db_x10`) and a human-readable DSP switch `"timeline"` log in `meta.json` (retaining backwards-compatible replay of legacy 4-WAV dumps).
- `bmphone-storage`, `bmphone-core`, & `bmphone-app`: added a dedicated `Settings -> Audio` sub-tab (`Accounts | Audio | General | Logs | About`), persisted the last opened directory group (`AppPreferences::last_contact_group`, `UiCommand::SetLastContactGroup`), upgraded group switching to a reusable `scrollable_segmented_tabs` bar with left/right arrows & mouse-wheel/drag scrolling, always displayed effective `SIP Line` bindings in Contacts (accented when custom, subtle muted when default), displayed a blue registered-DND status dot in HeaderBar, visualized saved OS Keyring password status (`AccountRuntimeSummary::has_password`, `labeled_password_row`), preserved custom port/SRTP/TLS settings per transport (`UDP / TCP / TLS`), and added custom multi-format ringtone import (`MP3`, `WAV`, `OGG`, `Opus`, `FLAC`, `M4A` via `symphonia` + `opus-pure` & XDG Portal file chooser).

### Changed
- `Cargo.toml`: upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.16.4` (`bbffa05`), adding automatic `25 s` RFC 5626 §4.4.1 `4`-byte CRLF UDP NAT keep-alives across registered accounts to prevent `60..120 s` Linux conntrack / Wi-Fi router NAT pinhole expiration on inbound calls.
- `bmphone-audio::tones` & `bmphone-app::ui`: extended both embedded/custom and procedural ringtone previews up to `20 s` (`RINGTONE_PREVIEW_MAX_SAMPLES_48K`) with `350 ms` raised-cosine fade-out, standardized segmented switcher heights across `History` and `Logs` (`34 px` compact inline track), anchored `Logs` bottom controls cleanly above the bottom nav bar, reordered `Settings -> General` (`Desktop Behavior & Scale` first, followed by `Voice Visualizer` enabled by default, then `Contacts Directory`), unified the in-call audio controls into `[AEC ▾]` & `[🎚 AGC · DNR · ALC ▾]` dropdowns, and doubled post-call summary display durations.

## [0.6.8] - 2026-11-26

### Fixed
- `Cargo.toml` (`bmsip v0.16.3` / `31106ca`): upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.16.3`, enabling automatic inbound RTP packet-duration (`ptime` `2.5`–`120` ms) and rate-explicit (`8`/`16`/`48` kHz) adaptation into `20 ms` playout frames (resolving half-speed `-1` octave pitch shift and `50%` packet drops on `10 ms` Asterisk 22 `alaw -> g722` transcoded calls, `30`/`40` ms trunks, `60`/`120` ms Opus frames, and mid-call `ptime` or payload-type switches).
- `bmphone-audio::real_dump_replay`: ignored `<= -68 dBFS` digital-silence quantization floor shifts from `5 ms` WOLA framing across `1 s` slice boundaries during hardware dump verification.

## [0.6.7] - 2026-11-24

### Added
- `bmphone-storage`, `bmphone-core`, & `bmphone-app`: added directory contact groups (`ContactEntry::group`, `MAX_CONTACT_GROUP_CHARS = 50`) with inline group creation/picker, horizontally scrollable group tabs (`<Groups A–Z> | Other`, hidden when no groups exist), global cross-group search, global `ContactSortOrder` (`Name (A–Z)` | `Extension`) in `Settings -> General`, and non-default `SIP Line` badges on contact rows.
- `bmphone-core` & `bmphone-app`: added `Settings -> About` (`Accounts | General | Logs | About` with author/project links, `AGPL-3.0-only` + commercial licensing summary, and collapsible third-party credits), live call security & codec chips (`OPUS`/`G722`/`PCMU`/`PCMA`, `TLS` vs `UDP`/`TCP` lock, `SRTP` vs `RTP` crossed-shield) with account SRTP downgrade warnings, and a segmented split `[▾ | AEC]` in-call control.
- `bmphone-app::build`, `.env.example`, & `docs/TESTING.md`: added compile-time `BMPHONE_BUILD_MODE=dev|prod` `.env` gating (`cfg(bmphone_dev_mode)`) isolating 4-WAV AEC diagnostic dump UI controls to `dev` builds, and added the multi-PBX testing guide (`Asterisk`, `FreeSWITCH` `mod_event_socket`/`mod_tone_stream`, `Kamailio` RPC + route logging).

### Changed
- `Cargo.toml`, `bmphone-storage`, & `bmphone-core`: upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.16.2` (`c6ad6e8`) advertising `User-Agent: bmphone/<ver> (bmsip/<ver>)`, allowed `AccountProfile::domain` to fall back automatically to `registrar_host` (`effective_domain()`), hid disabled accounts from the HeaderBar switcher, and added `100%` unity-gain detent marks with magnetic snap on gain sliders.

### Fixed
- `bmphone-app::components` & `bmphone-platform::linux_dbus`: removed keyboard focus capture from decorative input hitboxes/clear buttons so `Tab` / `Shift+Tab` traverses form fields sequentially, centered the incoming call card, and added `suppress-sound: true` on incoming-call desktop notifications to prevent GNOME/WirePlumber notification ducking.

## [0.6.6] - 2026-11-24

### Added
- `bmphone-audio`, `bmphone-storage`, `bmphone-core`, & `bmphone-app`: added `MultiBackendAec` (`AecEngineKind`, `EchoCancellerBackend`) embedding three selectable pure-Rust `48 kHz` echo cancellation backends (`Built-in` `bmphone` P-MDF, `Sonora 0.3` `BSD-3-Clause` WebRTC APM, and `AEC3 0.4` `MIT OR BSD-3-Clause` WebRTC port) selectable in `Settings -> General -> Echo Cancel` and displayed on the in-call `AEC` pill with live `Delay` / `ERLE` hover telemetry.
- `bmphone-audio::aec_dump`, `bmphone-core`, & `bmphone-app`: added non-blocking synchronized 4-WAV + `meta.json` diagnostic call dump recording (`01_render_ref.wav`, `02_mic_raw.wav`, `03_aec_out.wav`, `04_tx_final.wav` into `artifacts/aec-dump/<timestamp>_dump-NNN/` via `--aec-dump`, `Settings -> Logs`, or in-call `[● Dump]`), plus `aec_torture_suite` (8 synthetic acoustic scenarios) and `real_dump_replay` integration tests.
- `.devcontainer` & `bmphone-core`: expanded the multi-PBX testbed (`FreeSWITCH` TLS/TCP + SDES-SRTP, `Kamailio` TCP/UDP proxy trunks to `Asterisk` `6xx` and `FreeSWITCH` `7xx`, `Asterisk` optimistic SDES + SAN IPs) and added live 3-server `multi_pbx_freeswitch_and_kamailio_proxy_routing_and_srtp_if_lab_available` verification.

### Changed
- `bmphone-audio::aec3`: replaced the legacy `16 kHz` time-domain NLMS filter with a fullband `48 kHz` `512`-FFT Overlap-Save Dual-Filter (Foreground + Shadow) Proportionate MDF (`140 ms` RIR with broadband stopband regularization and $C^0$-continuous `fg_sub_gain` ramping), unified `960`-tap (`0..480 ms`) `2 kHz` NLMS delay estimator, `38 Hz` DC blockers, ambient-noise-compensated convergence/DTD (preserving natural room tone on noisy USB webcams without pumping), and `480`-sample Princen-Bradley Sine-WOLA residual echo suppressor.
- `Cargo.toml`: upgraded `bmsip` (`bmsip-core`, `bmsip-media`, `bmsip-engine`) to `v0.16.1` (`4ba4fde`), eliminating jitter-buffer empty-underrun `late_drops` spirals and `50 Hz` multi-frame PLC buzz on hardware SIP phones, and styled the `Default` account indicator in `Settings -> Accounts` as a pill badge.

## [0.6.5] - 2026-11-24

### Added
- `bmphone-audio`: upgraded `cpal` to `0.18` (`pulseaudio` backend) for human-readable PipeWire/PulseAudio device discovery (`AudioDeviceItem`) with `.monitor` loopback source filtering, embedded 4 full-length `48 kHz` Ogg Opus 8-bit ringtones (`ringtones/*.opus`, decoded via pure-Rust `opus-pure`) with 1-click preview/stop, and added lock-free TX/RX ITU-T Q.23 DTMF impulse telemetry (`dtmf_frequencies_hz`, `tx_dtmf_seq`, `rx_dtmf_seq`).
- `bmphone-storage` & `bmphone-core`: added persisted SIP call termination reason summaries (`CallHistoryEntry::end_reason`), enforced `MAX_SIP_ACCOUNTS = 10` across storage and controller validation, added field length caps (`24..128` chars) with `"..."` truncation helpers, and standardized discrete `90%..180%` (`10%` step) `UI_SCALE_STEPS_PCT`.
- `bmphone-app::visualizer`: added exact logarithmic ITU-T Q.23 dual-band (`697..941 Hz` + `1209..1633 Hz`) DTMF keypress excitation with elastic dot-fabric waves on `Spectrum Bars`, plus direct physical keyboard (`0–9, *, #`) DTMF input during active calls.

### Changed
- `bmphone-app`: renamed `Recents` to `History` (and `Contacts` to `Call` during active calls) and `Settings -> Audio` to `Settings -> General`, streamlined `Voice Visualizer` to a toggleable `Spectrum Bars` (`Off | On`) mode, unified inline `Accounts` and `Contacts` editors (grouped sections, single-row edit lock, single-column codec selectors, clear `[×]` inputs, `0%..200%` gain sliders, `Active` badge placement), and aligned `History` outcome icons with terminal call states.

### Fixed
- `bmphone-app::main` & `bmphone-app::ui`: eliminated Wayland `[×]` close-to-background hangs by running each `eframe` window session on a dedicated `bmphone-gui-window` thread (`with_any_thread(true)`, `vsync: false`) so `EventLoop` and its `wl_display` socket drop immediately on hide, and restored reliable bottom-edge/corner frameless window resize grips (`Order::Tooltip`).

## [0.6.4] - 2026-11-22

### Changed
- `bmphone-audio::telemetry`: upgraded `SharedVoiceTelemetry` and `compute_frame_vis_metrics` from 3 split bands to a 16-band logarithmic `48 kHz` RBJ biquad resonator filterbank (`100 Hz .. 14 000 Hz`, `Q = 2.5`, `VIS_SPECTRUM_BANDS = 16`) with spectral-tilt compensation and perceptual narrowband scaling.
- `bmphone-storage` & `bmphone-app`: replaced the previous call visualizers with a full-canvas undulating dot fabric (`70%` grid opacity) and gap-free opposing coral-red (`TX`) / blue (`RX`) horizontal dot-matrix spectrum bars with always-visible edge markers in two selectable modes (`Spectrum Bars` and `Center Wings`), simplifying `Settings -> Audio -> Voice Visualizer` to a 2-mode toggle with backwards-compatible `preferences.json` deserialization.

## [0.6.3] - 2026-11-22

### Added
- `bmphone-platform`, `bmphone-storage`, `bmphone-core`, & `bmphone-app`: expanded `Recents` FIFO call history to `MAX_RECENTS_ENTRIES = 10_000` (`Arc<[CallHistoryEntry]>`, compact atomic JSON `prepend_recent`, persisted `account_label`), added safe RFC 8536 `/etc/localtime` local calendar formatting (`LocalDateTime`, `format_call_timestamp_compact`, `format_call_timestamp_full`), virtualized `Recents` scrolling via `ScrollArea::show_rows` (`O(1)` per-frame rendering), and added local date/time + SIP line/codec metadata to call history cards.
- `.devcontainer/asterisk`: enabled native Opus transcoding (`asterisk-opus`), isolated `604` DTMF voice IVR (`#` plays `tt-monkeys`), updated `608` to emit `SIP 603 Decline` (`PJSIPHangup(603)`), and added extension `609` (`48 kHz` `.sln48` 10-tone full-spectrum interactive generator `100 Hz..14 kHz` + auto-sweep).

### Fixed
- `bmphone-audio::engine` & `bmphone-audio::resample`: eliminated cold-start USB/PipeWire wakeup glitches and `11 Hz` drift modulation by introducing a consumer-side Lindley playout gate inside `OutputMixerState` (`cb[00]` prefill isolation + `Q_48 + 1_920` arming threshold + `64`-sample onset fade), preferred `40 ms` (`Fixed(1920)`) hardware buffer sizing with `Default` fallback, `Q`-relative EMA-smoothed `DriftCompensator` watermarks, linear speaker gain scaling, and non-blocking background device enumeration (`bmphone-audio-enum`).
- `bmphone-app::ui`: suppressed duplicate raw URI subtitles on incoming/post-call cards when no contact display name is present, and scheduled immediate `8 ms` repaint ticks after user commands.

## [0.6.2] - 2026-11-22

### Added
- `bmphone-storage` & `bmphone-core`: added per-account Do Not Disturb (`AccountProfile::do_not_disturb`, `UiCommand::SetAccountDnd`), single-line network reconnect (`UiCommand::ReconnectAccount`), structured in-call transfer progress classification (`CallTransferProgress`, `TransferProgressState`), 2-line concurrency cap with auto-resume on failed consultation calls, and expanded Asterisk 20 testbed dialplan (`602` Speaking Clock, `603` Music on Hold, `604` interactive DTMF voice readback IVR, `605` Milliwatt, `606` delayed answer, `607` Busy, `608` Decline).
- `bmphone-app`: added reusable `animated_collapsible` inline drawers, 3-line SIP account cards (`list_row_3line`), linked `2x2` priority codec dropdowns (`render_linked_codec_dropdowns`), `solid_button_enabled`, and a floating web-app style top mini-toast overlay (`floating_toast_overlay`, `ToastKind`).

### Changed
- `bmphone-app::ui`: anchored active-call bottom controls (`End Call` / `End Line One` / `End Line Two`, `[Mute][Hold][DTMF][Xfer]`, compact `3x4` DTMF keypad with sent-digits readout above keys, and context-aware Transfer drawer with inline `3x4` keypad toggle and `Connect Active Lines`) via `Layout::bottom_up`, moved call identity/timer/codec details to the top header, upgraded the 2-line switcher to full-width 50/50 3-line cards (`Line One` / `Line Two`), fixed hover border expansion (`expansion = 0.0`) and tooltip wrapping (`tooltip_width = 240.0`), and unified all error/transfer notifications onto the floating top mini-toast.

## [0.6.1] - 2026-11-22

### Changed
- `bmphone-app`: modularized the UI into centralized design tokens (`theme::UiTokens`, `ControlSize`), a reusable slot-based component library (`components/{buttons,inputs,containers,icons}`), and dedicated screen modules (`ui/{header,call_view,contacts_view,dialpad_view,recents_view,settings_view}`).
- `bmphone-app::ui`: centered the active call identity, timer, and phase status hero on the call screen, streamlined the HeaderBar account popover (non-clickable single profile, inline DND + icon reconnect, bottom `Manage` action), and wrapped long status banner messages so narrow window widths never overflow.

## [0.6.0] - 2026-11-22

### Added
- `bmphone-core`: added terminal call state classification (`TerminalCallState`, `LastCallOutcome`, `UiCommand::DismissLastCallOutcome`) and persisted `UiCommand::SetUiScale` (`0.80..=1.60`).
- `bmphone-app`: added resizable window bounds (`384x560`..`840x1280 px`), UI scaling (`80%..160%`), Phosphor icon integration (`egui-phosphor`), floating account switcher, post-call & call-setup status screens, and a centered delete confirmation modal.

### Changed
- `bmphone-app`: unified button/input geometry, pointer cursors, and section fade transitions, and restricted the ambient voice visualizer to the active call screen.
- `bmphone-storage`, `bmphone-audio`, & `bmphone-app::visualizer`: added `AppPreferences::ui_scale`, streamlined visualizers to `Dot Matrix` and `Mirror Horizon` (with legacy JSON deserialization fallback), raised the `dBFS` soft noise-floor knee (`-51..-8 dBFS`), and smoothed envelope/wavefront motion to eliminate micro-spikes.

## [0.5.2] - 2026-11-21

### Fixed
- `bmphone-audio::engine` & `bmphone-audio::tones`: moved `TonePlayer` waveform synthesis directly inside the real-time `cpal` output callback (`OutputMixerState`) driven by a lock-free `ToneCommand` SPSC queue (`32` slots) and `alert_gain_q1000` atomic, eliminating `10 ms`-tick underruns under PipeWire's `1024`-frame (`21.33 ms`) ALSA quantum.
- `bmphone-audio::engine`: added `2 400`-sample (`50 ms`) silence pre-seed before `stream.play()`, `960`-sample (`20 ms`) cold stream warmup, widened `out_drift` bounds (`1 920..6 240` samples = `40..130 ms`), smooth exponential underrun decay (`last_voice_sample`), and `soft_mix_i16` knee limiting above `26 000`.
- `bmphone-audio::tones`: replaced sharp linear ramps with $C^1$-continuous raised-cosine envelopes, added $C^0$ de-click tail stitching (`declick_offset_f`) across rapid tone retriggers, and recalibrated headset alert amplitudes (`-20.9 dBFS` DTMF sidetone, `-16.5..-19.6 dBFS` ringtones/ringback/chimes) with continuity & PipeWire `1024`-quantum regression tests.

## [0.5.1] - 2026-11-21

### Fixed
- `bmphone-audio::tones`, `bmphone-audio::engine`, & `bmphone-core`: added `110 ms` ITU-T Q.23 dual-tone local DTMF sidetone (`ActiveToneKind::DtmfSidetone`, `UiCommand::PlayDtmfFeedback`) routed cleanly via the isolated alert queue on both dialpad clicks and active-call DTMF sends, and separated `tx_dtmf` / `rx_dtmf` tracking in `PhoneController` so far-end echoed/received digits render distinctly (`DTMF: 123 (Rx 123)`).
- `bmphone-audio::telemetry` & `bmphone-app::visualizer`: replaced linear `rms * 3.2` scaling in `compute_frame_vis_metrics` with logarithmic `dBFS` perceptual scaling (`-56..-8 dBFS` RMS, `-58..-10 dBFS` low/mid, `-60..-12 dBFS` high) and lowered visualizer activation thresholds so unboosted `0 dB` headset calls drive crisp voice and packet-pulse motion.
- `bmphone-app::widgets`, `bmphone-storage`, & `bmphone-app::ui`: fixed `styled_input_with` horizontal cursor advancement using detached `ui.new_child(...)` + spacing-aware width math, bounded left label columns with `.truncate()` across `Accounts` (compact `OPUS+3` codec summary), `Contacts`, `Recents`, and In-Call header (`VisualizerStyle::short_label()`), and gave `TopBottomPanel::bottom("bottom-switcher")` a matching `16 px` rounded card frame.

## [0.5.0] - 2026-11-21

### Added
- `bmphone-audio::telemetry`: added `tx_frame_seq` counter on active TX voice frames and replaced placeholder difference accumulators with a `48 kHz` 2-pole cascade 3-band speech filterbank (`low < 450 Hz`, `mid 450..2800 Hz`, `high > 2800 Hz`) with spectral separation tests.
- `bmphone-audio::router` & `bmphone-audio::engine`: exposed idle-safe monitor telemetry updates (`SingleFocusAudioHub::update_monitor_tx` / `clear_monitor_telemetry`) so `Settings -> Audio` feeds real live headset speech metrics into the preview.
- `bmphone-app::visualizer`: added persistent 60-FPS `VisualizerMotionState` with asymmetric attack/release envelope smoothing, decaying peak-hold dots (`MirrorHorizon`), double-talk violet overlap tinting, and bidirectional TX/RX wavefront pulse emitters across all 4 pure-dot modes.

## [0.4.0] - 2026-11-21

### Added
- `bmphone-storage`: added `DtmfMode` (`Rfc4733`, `SipInfo`, `Dual`) to `AccountProfile` and `CodecChoice` metadata helpers (`ALL`, `label`, `short_badge`).
- `bmphone-core`: implemented `DtmfMode`-aware `SendDtmf`, `DtmfReceived` / `dtmf_history` tracking, `TransferStatus` tracking & clean auto-hangup on `2xx` completion, remote `CallTransferRequested` (`REFER`) following, `CallMediaUpdated` logging, automatic outbound route IP change detection + `UiCommand::ReconnectNetwork` recovery (`EngineCommand::NetworkChanged`), `last_black_box_call` exposure, and `stage4_codec_priority_dtmf_attended_transfer_and_network_recovery` integration tests.
- `bmphone-app`: upgraded in-call `DTMF` (live physical keyboard typing + history readout), `Xfer` panel (`+ Consult Call (2nd Line)` + 1-click `Complete Attended Xfer -> <Peer>` + Blind `REFER`), `183` Early Media / Hold timer indicators, HeaderBar `Reconnect` button, full account editor controls (`Display Name`, `DTMF Mode`, TLS SNI hostname, Lab Cleartext SDES validation/override, and per-account `CodecChoice` priority reordering), and `Export Call Black-Box JSON` in `Settings -> Logs`.

### Changed
- `bmphone-storage` & `bmphone-audio`: set `aec3_enabled: false` by default for fresh profiles so headset calls start on clean direct audio while `AEC: ON / OFF` remains 1-click toggleable.

## [0.3.1] - 2026-11-21

### Fixed
- `bmphone-platform::linux_tray` & `bmphone-app`: cached `StatusNotifierWatcher` D-Bus availability on a background worker (`3 s` interval) instead of executing synchronous `NameHasOwner` IPC on every UI frame, and initiated `ViewportCommand::StartDrag` directly on pointer press in the HeaderBar for smooth Wayland/X11 window movement.
- `bmphone-audio::router` & `bmphone-audio::engine`: added `30 ms` TX SPSC pre-roll with zero-ramp underrun concealment (`EngineAudioBridge::capture_frame_20ms`), preferred mono `48 kHz` input stream selection, lossless dominant-channel extraction for dual-channel mono headsets, `1`-block/`10 ms` speaker playout pacing with `30 ms` output pre-seed, and `speaker_gain_db` / boosted default `+6 dB` mic gain via soft-knee limiting.
- `bmphone-audio::aec3`: added a `150 ms` double-talk speech hangover and smoothed NLP release curves so loopback/echo-test speech does not progressively fade out.

### Added
- `bmphone-storage`, `bmphone-core`, & `bmphone-app`: added live in-call `AEC: ON / OFF` toggle pill (`UiCommand::SetAecEnabled`), prominent `Settings -> Audio` echo cancellation toggle button, expanded `-12..+24 dB` Mic Gain slider, and `-12..+18 dB` Speaker Gain control.

## [0.3.0] - 2026-11-21

### Added
- `bmphone-audio::engine`: added on-demand `48 000 Hz` `cpal` audio runtime (`AudioRuntime`) with filtered PipeWire/PulseAudio/ALSA device discovery (`is_usable_linux_device_name`), `600 ms` idle stream-close hysteresis, USB/Bluetooth unplug recovery backoff, `3 s` microphone record/playback self-test, live mic VU meter, and soft-clipped microphone gain control (`-12..=+18 dB`).
- `bmphone-audio::resample`: added allocation-free `LinearResampler` and watermark-bounded `DriftCompensator` (`479`/`480`/`481` smooth sample adaptation) across asynchronous capture and playback quartz clocks.
- `bmphone-audio::aec3`: added pure Safe-Rust `Aec3Pipeline` (`2 x 480`-sample `10 ms` sub-blocks, `0..=320 ms` render delay ring, `16 kHz` `512`-tap NLMS adaptive filter, Geigel double-talk detector, NLP + high-band coherence gate, and lock-free `delay_ms` / `ERLE` telemetry).
- `bmphone-audio::tones`: added isolated procedural `TonePlayer` with 4 selectable ringtone presets (`Yaru Soft Pulse`, `Nordic Marimba`, `Classic Studio Bell`, `Minimal Droplet`), ETSI `425 Hz` outbound ringback, and speaker test chimes routed strictly outside `Aec3Pipeline`.
- `bmphone-core` & `bmphone-app`: wired `AudioRuntime` into `PhoneController` call/DND/preferences lifecycle and upgraded `Settings -> Audio` with Microphone/Speakers selectors, live VU level bar, Mic Gain slider, `Test Mic (3s)`, `Test Speakers`, Ringtone preset `Preview`, and live `AEC3` telemetry readout.

## [0.2.2] - 2026-11-21

### Changed
- `bmphone-app`: enlarged default window geometry (`420x640 px`, min `384x560 px`), proportional/monospace font scale (`15.0 px` body, `19.0 px` headings), HeaderBar controls, segmented tabs, input boxes, and call action pills for improved readability on desktop displays.
- `README.md`: trimmed visualizer feature pitch to keep project documentation focused on core SIP telephony, security, and desktop integration.

## [0.2.1] - 2026-11-21

### Fixed
- `bmphone-app`: replaced OS Wayland CSD titlebar chrome with a frameless `16px`-rounded draggable Libadwaita HeaderBar shell (`with_decorations(false)` + `with_transparent(true)`), fixing high-contrast typography in Light mode (`Visuals::strong_text_color` via `widgets.active.fg_stroke`).
- `bmphone-platform` & `bmphone-app`: added `ab_glyph`-validated Linux system font loading (`Ubuntu Sans` / `Ubuntu Sans Mono` / `DejaVu`) and custom vector `egui::Painter` icons (chevron, `#`, `×`, backspace, Keyring lock badge, call direction arrows) to eliminate missing Unicode glyph boxes.
- `bmphone-app::widgets`: introduced custom Libadwaita segmented tab tracks, `36px` focus-highlighted inputs, rounded `16px`-radius outline pills (`Mute` / `Hold` / `DTMF` / `Xfer`), crisp solid CTA buttons, divided bottom nav bar, and a live animated visualizer preview inside `Settings -> Audio`.

## [0.2.0] - 2026-11-21

### Added
- `bmphone-app`: compact single-window (`348x520 px`) Ubuntu GNOME (Libadwaita + Yaru `#E95420`) desktop UI in English using `eframe` / `egui` (`glow`, Wayland & X11) with Contacts-first home, search/quick-URI bar, inline contact & multi-account editors, on-demand `#` dialpad, `Recents` with `+ Save` to Contacts, multi-line active call switcher, and `Settings` (`Accounts`, `Audio`, redacted `Logs` with clipboard copy and clean quit).
- `bmphone-app::visualizer`: `egui::Painter` implementations of all 4 selectable pure-dot voice visualizers (`Dot Matrix Wave`, `Silk Particle Flow`, `Cloud Transfer`, `Mirror Horizon`) with sensitivity control and live click-to-cycle during calls.
- `bmphone-platform`: `LinuxTrayBackend` (`StatusNotifierItem` + `com.canonical.dbusmenu` via `ksni`) with dynamic ARGB32 status badge synthesis and `StatusNotifierWatcher` detection for graceful vanilla GNOME fallback.
- `bmphone-platform`: `LinuxNotificationBackend` (`org.freedesktop.Notifications`) with `Critical` incoming-call banners (`Answer` / `Decline` buttons) and automatic `CloseNotification` on answer or `CANCEL`.
- `bmphone-platform`: `LinuxThemeDetector` polling XDG Desktop Portal `org.freedesktop.appearance` `color-scheme` (`Dark` / `Light`) and `acquire_or_forward_single_instance` (`com.bymaker.bmphone.SingleInstance`) raising existing windows or forwarding `sip:` URIs.

## [0.1.0] - 2026-11-21

### Added
- Initial Cargo workspace (`bmphone-storage`, `bmphone-platform`, `bmphone-audio`, `bmphone-core`, `bmphone-app`) with `#![forbid(unsafe_code)]` across all crates and `bmsip` pinned at `v0.16.0`.
- Reproducible `.devcontainer` and `docker-compose.yml` environment with `dev` plus **Asterisk 20**, **FreeSWITCH 1.10**, and **Kamailio 5.8**.
- `bmphone-storage`: crash-safe atomic JSON persistence for multi-account SIP profiles (zero plaintext secrets), Contacts directory, Recents call history (`+ Save` contact draft builder), audio/ringtone preferences, all 4 `VisualizerStyle` presets, and `bmsip` Black-Box JSON call trace exports.
- `bmphone-platform`: `CredentialStore` backed by Linux OS Keyring (`Secret Service` / `keyring`) plus `InMemoryCredentialStore`, `RedactedSecret`, secret-scrubbing `AppLogBuffer`, XDG `AppPaths`, and desktop tray/notification/theme traits.
- `bmphone-audio`: `48 000 Hz` `SingleFocusAudioHub`, `EngineAudioBridge` (`bmsip_engine::AudioPort`), and wait-free `SharedVoiceTelemetry` (`TX`/`RX` RMS and 3-band energy metrics).
- `bmphone-core`: headless multi-account `PhoneController` orchestrating `0..N` concurrent `SipEngine`s with automatic single-focus `SIP Hold` arbitration, Do Not Disturb auto-decline, directory caller-ID matching, and deterministic P2P + Asterisk integration tests.
