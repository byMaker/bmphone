# Configuration, OS Keyring Security & Call Diagnostics

## 1. XDG Directory Layout

`bmphone-platform::AppPaths` resolves standard Linux XDG user directories (`com.bymaker.bmphone`):

- **Configuration (`~/.config/bmphone/`):**
  - `accounts.json` — Secret-free multi-account SIP profiles (`AccountProfile`, capped at `MAX_SIP_ACCOUNTS = 10`) including optional `domain` (falling back automatically to `registrar_host` via `effective_domain()`), per-account `preferred_codecs` order (`Opus`, `G.722`, `PCMU`, `PCMA`), `dtmf_mode` (`rfc4733`, `sip_info`, `dual`), `voicemail_mwi` (`auto`, `subscribe`, `unsolicited`, `disabled`), optional `voicemail_target` (e.g. `*97`), TLS options (`tls_server_name`, `tls_accept_invalid_certs`), and SRTP policy.
  - `preferences.json` — Default outbound line, close-to-background policy, DND flag, `theme_preference` (`auto` | `light` | `dark`), persisted `ui_scale` (`0.90..=1.80` in `10%` steps), global `contact_sort_order` (`by_name` | `by_extension`), `last_contact_group` (persisted active directory tab), audio/ringtone devices, `mic_gain_db` / `speaker_gain_db`, echo cancellation toggle (`aec3_enabled`) + selected engine (`aec_backend`: `built_in` | `sonora` | `webrtc_aec3`), 4-level Voice DSP settings (`mic_agc`, `mic_noise_suppression`, `speaker_agc`: `off | low | medium | high`), and `Voice Visualizer` (`Spectrum Bars` `enabled` toggle, defaulting to `true`).
- **Application Data (`~/.local/share/bmphone/`):**
  - `contacts.json` — Directory entries (`ContactEntry`) with optional contact `group` (`<= 50` chars) and optional per-contact preferred outbound account.
  - `recents.json` — Bounded FIFO `History` call log (`MAX_RECENTS_ENTRIES = 10_000`, compact atomic JSON) storing caller identity, SIP line (`account_id` + `account_label`), direction, outcome/duration, human-readable SIP termination reason (`end_reason`), codec/SRTP metadata, and epoch millisecond timestamp rendered in local system timezone (`/etc/localtime` RFC 8536 TZif).
  - `diagnostics/call-<epoch_ms>-<call_id>.json` — Exported `bmsip` Flight Recorder Black-Box call snapshots.

Every file update uses `write_atomic_bytes` (temporary sibling file + `sync_all` + `fs::rename`) so power loss or crashes never leave partial JSON files.

---

## 2. Zero-Plaintext Credential Storage

SIP passwords and private keys are **never** written to `accounts.json`, CLI arguments, or log files:

- Production Linux runs store credentials in the desktop OS Keyring (`Secret Service` / GNOME Keyring / KWallet) via `OsKeyringCredentialStore` under service `com.bymaker.bmphone` and key `account:<account_id>:sip_password`. `PhoneController` caches non-empty password presence once at startup and on account updates (`AccountRuntimeSummary::has_password`) so `Settings -> Accounts` displays Keyring password status without per-frame D-Bus queries.
- Headless tests inside the `dev` container inject `InMemoryCredentialStore`.
- Secrets in memory are wrapped in `RedactedSecret`, whose `fmt::Debug` implementation unconditionally prints `RedactedSecret("[REDACTED]")`.

---

## 3. Transport & SRTP Validation Rules

`AccountProfile::validate` enforces RFC 4568 §8 security invariants before persisting or starting an engine:

- `SrtpPolicy::SdesRequired` **requires** `SipTransportKind::Tls` (`sips:` / port `5061` by default) so SDES `a=crypto:` master keys are never transmitted in cleartext over untrusted networks.
- `allow_lab_cleartext_sdes` defaults to `false` and exists strictly for isolated container/lab interoperability tests.
- When `Transport == TLS`, `Settings -> Accounts` allows configuring an optional TLS SNI hostname (`tls_server_name`) and self-signed lab certificate acceptance (`tls_accept_invalid_certs`), while preserving custom ports and SRTP options per transport (`UDP / TCP / TLS`) when toggling protocols in the editor.
- During active and incoming calls, `bmphone-app` displays live signaling (`TLS` vs unencrypted `UDP`/`TCP`) and media (`SRTP` vs unencrypted `RTP`) security badges alongside an explicit warning banner whenever an account configured for `SRTP` (`Opt`) is downgraded by the remote peer to plain `RTP` or exchanges SDES keys over cleartext SIP.

---

## 4. Voicemail & Message Waiting Indication (RFC 3842 / RFC 6665)

Each SIP account configures a `VoicemailMwiPolicy` (`Auto` default, `Subscribe`, `Unsolicited`, or `Disabled`) in `Settings -> Accounts`:

- **`Auto` Hybrid Mode:** Advertises `Allow: ... SUBSCRIBE` and `Allow-Events: message-summary, refer`. If the PBX pushes an unsolicited out-of-dialog `NOTIFY (Event: message-summary)` right after `REGISTER`, `bmsip` latches passive unsolicited mode; otherwise it sends `SUBSCRIBE (Event: message-summary)` after `1.5 s` and silently falls back to passive mode on `404`/`405`/`489`/`501`.
- **Mailbox Retrieval Target Precedence:** `AccountProfile::resolve_voicemail_target` prefers the explicit `voicemail_target` setting (e.g. `*97`), then falls back to the PBX `Message-Account` URI from `application/simple-message-summary` while ignoring unconfigured Asterisk `sip:asterisk@...` placeholders.
- **Asterisk `res_pjsip` Deployment Note:** Specify `mailboxes = <ext>@default` on `type=endpoint` for **Unsolicited MWI**, or on `type=aor` for **Solicited MWI** (never both on one subscriber, or `NOTIFY` events duplicate). Always set `voicemail_extension = *97` on the `endpoint` (and also on `type=aor` when using Solicited MWI) so `Message-Account` resolves directly.

---

## 5. Network Recovery & UDP NAT Keep-Alive (`NetworkChanged`, RFC 5626)

`bmsip-engine` automatically transmits lightweight `25 s` RFC 5626 §4.4.1 `4`-byte CRLF (`\r\n\r\n`) NAT keep-alives over registered UDP sockets to prevent Linux conntrack or consumer router pinhole expiration before `REGISTER` expiry. Alongside this, `PhoneController` probes the active outbound UDP route address **per enabled account** every `5 s` (`tick`) for non-loopback bindings: when a VPN tunnel connects/disconnects or the workstation switches between Wi-Fi and Ethernet, `PhoneController` logs `[NET]` and triggers `EngineCommand::NetworkChanged` + re-`REGISTER` only on the account whose outbound IP changed (without cross-rebinding unrelated VPN, LAN, or Docker accounts). Users can also invoke manual recovery anytime from the HeaderBar dropdown via **`Reconnect`**.

---

## 6. Redacted Application Logs & Black-Box Call Traces

- **`AppLogBuffer` (`Settings -> Logs`):** Bounded in-memory ring buffer (`1000` entries) that automatically scrubs registered account passwords, SIP `Authorization:` / `Proxy-Authorization:` headers, and `inline:` SDES key material prior to storage and clipboard export.
- **Black-Box JSON Traces & 5-WAV Acoustic Dumps:** When a call terminates (or on explicit `ExportCallBlackBox` / **`Export Call Black-Box JSON`** button in `Settings -> Logs`), `bmphone-core` captures the structured `bmsip` Flight Recorder JSON containing SIP state transitions, timer firings, and RTP/RTCP counters without exposing credential material. Abnormal signaling timeouts (`CANCEL`/`BYE`/`ACK` timeouts or `408` on locally ended/connected calls) are also **automatically persisted** to `diagnostics/call-<epoch_ms>-<call_id>.json`. For acoustic/DSP troubleshooting, `Settings -> Logs -> AEC Call Dump` (or `--aec-dump` / in-call `[● Dump]`) writes synchronized `48 kHz` 5-channel WAV (`00_rx_raw`..`04_tx_final`) + `meta.json` (`"timeline"` + per-tick telemetry) stacks into `artifacts/aec-dump/` (or `$BMPHONE_AEC_DUMP_DIR`).
