# Configuration, OS Keyring Security & Call Diagnostics

## 1. XDG Directory Layout

`bmphone-platform::AppPaths` resolves standard Linux XDG user directories (`com.bymaker.bmphone`):

- **Configuration (`~/.config/bmphone/`):**
  - `accounts.json` — Secret-free multi-account SIP profiles (`AccountProfile`).
  - `preferences.json` — Default outbound line, close-to-tray policy, DND flag, audio/ringtone devices, `AEC3` toggle, and selected `VisualizerStyle`.
- **Application Data (`~/.local/share/bmphone/`):**
  - `contacts.json` — Directory entries (`ContactEntry`) with optional per-contact preferred outbound account.
  - `recents.json` — Bounded call history (`MAX_RECENTS_ENTRIES = 500`).
  - `diagnostics/call-<epoch_ms>-<call_id>.json` — Exported `bmsip` Flight Recorder Black-Box call snapshots.

Every file update uses `write_atomic_bytes` (temporary sibling file + `sync_all` + `fs::rename`) so power loss or crashes never leave partial JSON files.

---

## 2. Zero-Plaintext Credential Storage

SIP passwords and private keys are **never** written to `accounts.json`, CLI arguments, or log files:

- Production Linux runs store credentials in the desktop OS Keyring (`Secret Service` / GNOME Keyring / KWallet) via `OsKeyringCredentialStore` under service `com.bymaker.bmphone` and key `account:<account_id>:sip_password`.
- Headless tests inside the `dev` container inject `InMemoryCredentialStore`.
- Secrets in memory are wrapped in `RedactedSecret`, whose `fmt::Debug` implementation unconditionally prints `RedactedSecret("[REDACTED]")`.

---

## 3. Transport & SRTP Validation Rules

`AccountProfile::validate` enforces RFC 4568 §8 security invariants before persisting or starting an engine:

- `SrtpPolicy::SdesRequired` **requires** `SipTransportKind::Tls` (`sips:` / port `5061` by default) so SDES `a=crypto:` master keys are never transmitted in cleartext over untrusted networks.
- `allow_lab_cleartext_sdes` defaults to `false` and exists strictly for isolated container interoperability tests.

---

## 4. Redacted Application Logs & Black-Box Call Traces

- **`AppLogBuffer` (`Settings -> Logs`):** Bounded in-memory ring buffer (`1000` entries) that automatically scrubs registered account passwords, SIP `Authorization:` / `Proxy-Authorization:` headers, and `inline:` SDES key material prior to storage and clipboard export.
- **Black-Box JSON Traces:** When a call terminates (or on explicit `ExportCallBlackBox`), `bmphone-core` captures the structured `bmsip` Flight Recorder JSON containing SIP state transitions, timer firings, and RTP/RTCP counters without exposing credential material.
