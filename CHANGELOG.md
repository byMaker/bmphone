# Changelog

All notable changes to `bmphone` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-11-21

### Added
- Initial Cargo workspace (`bmphone-storage`, `bmphone-platform`, `bmphone-audio`, `bmphone-core`, `bmphone-app`) with `#![forbid(unsafe_code)]` across all crates and `bmsip` pinned at `v0.16.0`.
- Reproducible `.devcontainer` and `docker-compose.yml` environment with `dev` plus **Asterisk 20**, **FreeSWITCH 1.10**, and **Kamailio 5.8**.
- `bmphone-storage`: crash-safe atomic JSON persistence for multi-account SIP profiles (zero plaintext secrets), Contacts directory, Recents call history (`+ Save` contact draft builder), audio/ringtone preferences, all 4 `VisualizerStyle` presets, and `bmsip` Black-Box JSON call trace exports.
- `bmphone-platform`: `CredentialStore` backed by Linux OS Keyring (`Secret Service` / `keyring`) plus `InMemoryCredentialStore`, `RedactedSecret`, secret-scrubbing `AppLogBuffer`, XDG `AppPaths`, and desktop tray/notification/theme traits.
- `bmphone-audio`: `48 000 Hz` `SingleFocusAudioHub`, `EngineAudioBridge` (`bmsip_engine::AudioPort`), and wait-free `SharedVoiceTelemetry` (`TX`/`RX` RMS and 3-band energy metrics).
- `bmphone-core`: headless multi-account `PhoneController` orchestrating `0..N` concurrent `SipEngine`s with automatic single-focus `SIP Hold` arbitration, Do Not Disturb auto-decline, directory caller-ID matching, and deterministic P2P + Asterisk integration tests.
