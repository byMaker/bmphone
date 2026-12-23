//! MODULE_CONTRACT: Serializable, secret-free configuration and domain structs for multi-account SIP profiles, directory contacts, call history, audio/ringtone preferences, and the 4 dot-array voice visualizers.
//! INVARIANTS: Zero password, private-key, or token fields exist on [`AccountProfile`] or [`AppPreferences`]; `SrtpPolicy::SdesRequired` requires `SipTransportKind::Tls` unless `allow_lab_cleartext_sdes` is explicitly enabled.
//! SAFETY_AND_RT: Plain value types (`Clone + Send + Sync`); validation is pure and panic-free.

use serde::{Deserialize, Serialize};

use crate::error::StorageError;

/// Maximum number of configured SIP account profiles allowed (`accounts.json`).
pub const MAX_SIP_ACCOUNTS: usize = 10;

/// Maximum UTF-8 character lengths enforced on user-editable text fields.
pub const MAX_ACCOUNT_LABEL_CHARS: usize = 24;
pub const MAX_DISPLAY_NAME_CHARS: usize = 32;
pub const MAX_SIP_USERNAME_CHARS: usize = 48;
pub const MAX_SIP_PASSWORD_CHARS: usize = 128;
pub const MAX_HOST_DOMAIN_CHARS: usize = 96;
pub const MAX_SIP_TARGET_CHARS: usize = 96;
pub const MAX_CONTACT_GROUP_CHARS: usize = 50;
pub const MAX_PICKUP_PREFIX_CHARS: usize = 16;

/// Default feature-access code dialed before an extension for directed BLF call pickup (`**1002`).
pub const DEFAULT_PICKUP_PREFIX: &str = "**";

fn default_pickup_prefix() -> String {
    DEFAULT_PICKUP_PREFIX.to_string()
}

/// Truncates `text` to at most `max_chars` Unicode scalar values, appending `"..."` if shortened.
pub fn truncate_with_dots(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if max_chars == 0 {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    if max_chars <= 3 {
        return trimmed.chars().take(max_chars).collect();
    }
    let mut out: String = trimmed.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

/// Clamps `text` in place to at most `max_chars` Unicode scalar values (without ellipsis).
pub fn clamp_chars_in_place(text: &mut String, max_chars: usize) {
    if text.chars().count() > max_chars {
        if let Some((byte_idx, _)) = text.char_indices().nth(max_chars) {
            text.truncate(byte_idx);
        }
    }
}

/// Stable identifier for a configured SIP account profile.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AccountId(pub String);

impl AccountId {
    /// Creates an [`AccountId`] after trimming surrounding whitespace.
    pub fn new(raw: impl Into<String>) -> Result<Self, StorageError> {
        let trimmed = raw.into().trim().to_string();
        if trimmed.is_empty() {
            return Err(StorageError::Validation(
                "account id must not be empty".to_string(),
            ));
        }
        Ok(Self(trimmed))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Stable identifier for a saved directory contact.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ContactId(pub String);

impl ContactId {
    pub fn new(raw: impl Into<String>) -> Result<Self, StorageError> {
        let trimmed = raw.into().trim().to_string();
        if trimmed.is_empty() {
            return Err(StorageError::Validation(
                "contact id must not be empty".to_string(),
            ));
        }
        Ok(Self(trimmed))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Signaling transport protocol configured for an [`AccountProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SipTransportKind {
    #[default]
    Udp,
    Tcp,
    Tls,
}

impl SipTransportKind {
    pub fn default_port(self) -> u16 {
        match self {
            Self::Udp | Self::Tcp => 5060,
            Self::Tls => 5061,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Udp => "UDP",
            Self::Tcp => "TCP",
            Self::Tls => "TLS",
        }
    }
}

/// Media encryption policy configured for an [`AccountProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SrtpPolicy {
    #[default]
    Disabled,
    SdesOptional,
    SdesRequired,
}

/// Outbound DTMF signaling mechanism configured per SIP account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DtmfMode {
    #[default]
    Rfc4733,
    SipInfo,
    Dual,
}

impl DtmfMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rfc4733 => "RFC 4733",
            Self::SipInfo => "SIP INFO",
            Self::Dual => "Both",
        }
    }
}

/// SIP Message Waiting Indication (RFC 3842 / RFC 6665) mode configured per [`AccountProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoicemailMwiPolicy {
    #[default]
    Auto,
    Subscribe,
    Unsolicited,
    Disabled,
}

impl VoicemailMwiPolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Subscribe => "Sub",
            Self::Unsolicited => "Push",
            Self::Disabled => "Off",
        }
    }
}

/// Built-in audio codec selection order for an [`AccountProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodecChoice {
    Opus,
    G722,
    Pcmu,
    Pcma,
}

impl CodecChoice {
    pub const ALL: [Self; 4] = [Self::Opus, Self::G722, Self::Pcmu, Self::Pcma];

    pub fn default_priority() -> Vec<Self> {
        vec![Self::Opus, Self::G722, Self::Pcmu, Self::Pcma]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Opus => "Opus 48k",
            Self::G722 => "G.722 16k",
            Self::Pcmu => "PCMU 8k",
            Self::Pcma => "PCMA 8k",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Self::Opus => "OPUS",
            Self::G722 => "G722",
            Self::Pcmu => "PCMU",
            Self::Pcma => "PCMA",
        }
    }
}

/// Secret-free SIP account profile stored on disk (`accounts.json`).
///
/// SIP passwords and client TLS private keys are stored exclusively in `CredentialStore` (OS keyring).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountProfile {
    pub id: AccountId,
    pub label: String,
    pub enabled: bool,
    pub username: String,
    pub domain: String,
    pub registrar_host: String,
    pub registrar_port: u16,
    pub display_name: Option<String>,
    pub transport: SipTransportKind,
    pub srtp_policy: SrtpPolicy,
    pub allow_lab_cleartext_sdes: bool,
    pub tls_accept_invalid_certs: bool,
    pub tls_server_name: Option<String>,
    pub tls_ca_cert_pem: Option<String>,
    pub expires_secs: u32,
    pub preferred_codecs: Vec<CodecChoice>,
    #[serde(default)]
    pub dtmf_mode: DtmfMode,
    #[serde(default)]
    pub do_not_disturb: bool,
    #[serde(default)]
    pub voicemail_mwi: VoicemailMwiPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voicemail_target: Option<String>,
    #[serde(default = "default_pickup_prefix")]
    pub pickup_prefix: String,
}

impl AccountProfile {
    /// Creates a standard UDP SIP account profile with `Opus > G.722 > PCMU > PCMA` codec priority.
    pub fn new(
        id: AccountId,
        label: impl Into<String>,
        username: impl Into<String>,
        domain: impl Into<String>,
        registrar_host: impl Into<String>,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            enabled: true,
            username: username.into(),
            domain: domain.into(),
            registrar_host: registrar_host.into(),
            registrar_port: SipTransportKind::Udp.default_port(),
            display_name: None,
            transport: SipTransportKind::Udp,
            srtp_policy: SrtpPolicy::Disabled,
            allow_lab_cleartext_sdes: false,
            tls_accept_invalid_certs: false,
            tls_server_name: None,
            tls_ca_cert_pem: None,
            expires_secs: 300,
            preferred_codecs: CodecChoice::default_priority(),
            dtmf_mode: DtmfMode::Rfc4733,
            do_not_disturb: false,
            voicemail_mwi: VoicemailMwiPolicy::Auto,
            voicemail_target: None,
            pickup_prefix: DEFAULT_PICKUP_PREFIX.to_string(),
        }
    }

    /// Sanitizes legacy over-length strings when loading existing `accounts.json` files from disk.
    pub fn clamp_field_lengths(&mut self) {
        self.label = self
            .label
            .trim()
            .chars()
            .take(MAX_ACCOUNT_LABEL_CHARS)
            .collect();
        if let Some(ref mut disp) = self.display_name {
            *disp = disp.trim().chars().take(MAX_DISPLAY_NAME_CHARS).collect();
            if disp.is_empty() {
                self.display_name = None;
            }
        }
        self.username = self
            .username
            .trim()
            .chars()
            .take(MAX_SIP_USERNAME_CHARS)
            .collect();
        self.domain = self
            .domain
            .trim()
            .chars()
            .take(MAX_HOST_DOMAIN_CHARS)
            .collect();
        self.registrar_host = self
            .registrar_host
            .trim()
            .chars()
            .take(MAX_HOST_DOMAIN_CHARS)
            .collect();
        if let Some(ref mut sni) = self.tls_server_name {
            *sni = sni.trim().chars().take(MAX_HOST_DOMAIN_CHARS).collect();
            if sni.is_empty() {
                self.tls_server_name = None;
            }
        }
        if let Some(ref mut vm) = self.voicemail_target {
            *vm = vm.trim().chars().take(MAX_SIP_TARGET_CHARS).collect();
            if vm.is_empty() {
                self.voicemail_target = None;
            }
        }
        self.pickup_prefix = self
            .pickup_prefix
            .trim()
            .chars()
            .take(MAX_PICKUP_PREFIX_CHARS)
            .collect();
    }

    /// Validates transport/security and field-length invariants before persisting or spawning a `SipEngine`.
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.label.trim().is_empty() {
            return Err(StorageError::Validation(
                "account label must not be empty".to_string(),
            ));
        }
        if self.label.trim().chars().count() > MAX_ACCOUNT_LABEL_CHARS {
            return Err(StorageError::Validation(format!(
                "account label must be at most {MAX_ACCOUNT_LABEL_CHARS} characters"
            )));
        }
        if let Some(ref disp) = self.display_name {
            if disp.trim().chars().count() > MAX_DISPLAY_NAME_CHARS {
                return Err(StorageError::Validation(format!(
                    "display name must be at most {MAX_DISPLAY_NAME_CHARS} characters"
                )));
            }
        }
        if self.username.trim().is_empty() {
            return Err(StorageError::Validation(
                "SIP username must not be empty".to_string(),
            ));
        }
        if self.username.trim().chars().count() > MAX_SIP_USERNAME_CHARS {
            return Err(StorageError::Validation(format!(
                "SIP username must be at most {MAX_SIP_USERNAME_CHARS} characters"
            )));
        }
        if self.domain.trim().chars().count() > MAX_HOST_DOMAIN_CHARS {
            return Err(StorageError::Validation(format!(
                "SIP domain must be at most {MAX_HOST_DOMAIN_CHARS} characters"
            )));
        }
        if self.registrar_host.trim().is_empty() || self.registrar_port == 0 {
            return Err(StorageError::Validation(
                "registrar host and non-zero port are required".to_string(),
            ));
        }
        if self.registrar_host.trim().chars().count() > MAX_HOST_DOMAIN_CHARS {
            return Err(StorageError::Validation(format!(
                "registrar host must be at most {MAX_HOST_DOMAIN_CHARS} characters"
            )));
        }
        if let Some(ref sni) = self.tls_server_name {
            if sni.trim().chars().count() > MAX_HOST_DOMAIN_CHARS {
                return Err(StorageError::Validation(format!(
                    "TLS SNI must be at most {MAX_HOST_DOMAIN_CHARS} characters"
                )));
            }
        }
        if self.srtp_policy == SrtpPolicy::SdesRequired
            && self.transport != SipTransportKind::Tls
            && !self.allow_lab_cleartext_sdes
        {
            return Err(StorageError::Validation(
                "SDES-SRTP Required mandates TLS signaling transport".to_string(),
            ));
        }
        if self.preferred_codecs.is_empty() {
            return Err(StorageError::Validation(
                "at least one audio codec must be enabled".to_string(),
            ));
        }
        if let Some(ref vm) = self.voicemail_target {
            let trimmed = vm.trim();
            if trimmed.chars().count() > MAX_SIP_TARGET_CHARS {
                return Err(StorageError::Validation(format!(
                    "voicemail target must be at most {MAX_SIP_TARGET_CHARS} characters"
                )));
            }
            if trimmed.chars().any(char::is_whitespace) {
                return Err(StorageError::Validation(
                    "voicemail target must not contain spaces".to_string(),
                ));
            }
        }
        let pickup_trimmed = self.pickup_prefix.trim();
        if pickup_trimmed.chars().count() > MAX_PICKUP_PREFIX_CHARS {
            return Err(StorageError::Validation(format!(
                "pickup prefix must be at most {MAX_PICKUP_PREFIX_CHARS} characters"
            )));
        }
        if pickup_trimmed.chars().any(char::is_whitespace) {
            return Err(StorageError::Validation(
                "pickup prefix must not contain spaces".to_string(),
            ));
        }
        Ok(())
    }

    /// Resolves the dialable voicemail retrieval number/URI using profile override first,
    /// falling back to a non-placeholder `Message-Account` URI received from the PBX via MWI.
    pub fn resolve_voicemail_target(&self, mwi_message_account: Option<&str>) -> Option<String> {
        if let Some(ref custom) = self.voicemail_target {
            let trimmed = custom.trim();
            if !trimmed.is_empty() && !trimmed.chars().any(char::is_whitespace) {
                return Some(trimmed.to_string());
            }
        }
        if let Some(raw) = mwi_message_account {
            let cleaned = raw
                .trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .trim();
            if !cleaned.is_empty() && !cleaned.chars().any(char::is_whitespace) {
                let lower = cleaned.to_ascii_lowercase();
                let without_scheme = lower
                    .strip_prefix("sips:")
                    .or_else(|| lower.strip_prefix("sip:"))
                    .or_else(|| lower.strip_prefix("tel:"))
                    .unwrap_or(&lower);
                let before_params = without_scheme
                    .split([';', '?'])
                    .next()
                    .unwrap_or(without_scheme);
                let user_part = before_params
                    .split('@')
                    .next()
                    .unwrap_or(before_params)
                    .trim();
                // Asterisk emits `sip:asterisk@<host>` when `voicemail_extension` is not configured.
                if !user_part.is_empty() && !user_part.eq_ignore_ascii_case("asterisk") {
                    return Some(cleaned.to_string());
                }
            }
        }
        None
    }

    /// Formats a voicemail target concisely (e.g. `*97` instead of `sip:*97@asterisk`) for tooltips.
    pub fn compact_voicemail_target_label(&self, target: &str) -> String {
        let cleaned = target
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim();
        let lower = cleaned.to_ascii_lowercase();
        let without_scheme = if lower.starts_with("sips:") {
            &cleaned[5..]
        } else if lower.starts_with("sip:") || lower.starts_with("tel:") {
            &cleaned[4..]
        } else {
            cleaned
        };
        let without_params = without_scheme
            .split([';', '?'])
            .next()
            .unwrap_or(without_scheme);
        if let Some((user, host_port)) = without_params.split_once('@') {
            let host_only = host_port.split(':').next().unwrap_or(host_port).trim();
            if host_only.eq_ignore_ascii_case(self.effective_domain())
                || host_only.eq_ignore_ascii_case(self.registrar_host.trim())
            {
                return user.to_string();
            }
        }
        without_params.to_string()
    }

    /// Returns the explicit SIP domain if configured, or virtually falls back to `registrar_host`.
    pub fn effective_domain(&self) -> &str {
        let dom = self.domain.trim();
        if dom.is_empty() {
            self.registrar_host.trim()
        } else {
            dom
        }
    }

    /// Concise `user@domain` identity string for HeaderBar pills and logs.
    pub fn aor_display(&self) -> String {
        format!("{}@{}", self.username, self.effective_domain())
    }
}

/// Global sort order applied to contacts across all directory groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactSortOrder {
    #[default]
    ByName,
    ByExtension,
}

impl ContactSortOrder {
    pub const ALL: [Self; 2] = [Self::ByName, Self::ByExtension];

    pub fn label(self) -> &'static str {
        match self {
            Self::ByName => "Name (A–Z)",
            Self::ByExtension => "Extension",
        }
    }
}

/// Entry in the Contacts directory (`contacts.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactEntry {
    pub id: ContactId,
    pub display_name: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub preferred_account: Option<AccountId>,
    pub notes: Option<String>,
    #[serde(default)]
    pub blf_enabled: bool,
    pub created_at_epoch_ms: u64,
}

impl ContactEntry {
    pub fn clamp_field_lengths(&mut self) {
        self.display_name = self
            .display_name
            .trim()
            .chars()
            .take(MAX_DISPLAY_NAME_CHARS)
            .collect();
        self.target = self
            .target
            .trim()
            .chars()
            .take(MAX_SIP_TARGET_CHARS)
            .collect();
        if let Some(ref mut grp) = self.group {
            *grp = grp.trim().chars().take(MAX_CONTACT_GROUP_CHARS).collect();
            if grp.is_empty() {
                self.group = None;
            }
        }
    }

    pub fn validate(&self) -> Result<(), StorageError> {
        if self.display_name.trim().is_empty() {
            return Err(StorageError::Validation(
                "contact display name must not be empty".to_string(),
            ));
        }
        if self.display_name.trim().chars().count() > MAX_DISPLAY_NAME_CHARS {
            return Err(StorageError::Validation(format!(
                "contact name must be at most {MAX_DISPLAY_NAME_CHARS} characters"
            )));
        }
        if self.target.trim().is_empty() {
            return Err(StorageError::Validation(
                "contact number or SIP URI must not be empty".to_string(),
            ));
        }
        if self.target.trim().chars().count() > MAX_SIP_TARGET_CHARS {
            return Err(StorageError::Validation(format!(
                "contact URI must be at most {MAX_SIP_TARGET_CHARS} characters"
            )));
        }
        if let Some(ref grp) = self.group {
            if grp.trim().chars().count() > MAX_CONTACT_GROUP_CHARS {
                return Err(StorageError::Validation(format!(
                    "contact group must be at most {MAX_CONTACT_GROUP_CHARS} characters"
                )));
            }
        }
        Ok(())
    }
}

/// Extracts a natural sort key `(bucket, numeric_ext, user_lower, full_target_lower)` from a SIP URI or extension.
fn extension_sort_key(target: &str) -> (u8, u128, String, String) {
    let trimmed = target.trim();
    let lower_full = trimmed.to_ascii_lowercase();
    let without_scheme = lower_full
        .strip_prefix("sips:")
        .or_else(|| lower_full.strip_prefix("sip:"))
        .or_else(|| lower_full.strip_prefix("tel:"))
        .unwrap_or(&lower_full);
    let before_params = without_scheme
        .split([';', '?'])
        .next()
        .unwrap_or(without_scheme);
    let user_part = before_params
        .split('@')
        .next()
        .unwrap_or(before_params)
        .trim();

    if !user_part.is_empty() && user_part.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(num) = user_part.parse::<u128>() {
            return (0, num, user_part.to_string(), lower_full);
        }
    }
    if let Some(digits) = user_part.strip_prefix('+') {
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(num) = digits.parse::<u128>() {
                return (1, num, user_part.to_string(), lower_full);
            }
        }
    }
    (2, u128::MAX, user_part.to_string(), lower_full)
}

/// Sorts `accounts` in place alphabetically ascending by `label` (case-insensitive),
/// with deterministic tie-breakers on `username` and `id`.
pub fn sort_accounts(accounts: &mut [AccountProfile]) {
    accounts.sort_by(|a, b| {
        a.label
            .trim()
            .to_lowercase()
            .cmp(&b.label.trim().to_lowercase())
            .then_with(|| extension_sort_key(&a.username).cmp(&extension_sort_key(&b.username)))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Sorts `contacts` in place according to the global [`ContactSortOrder`].
pub fn sort_contacts(contacts: &mut [ContactEntry], order: ContactSortOrder) {
    match order {
        ContactSortOrder::ByName => {
            contacts.sort_by(|a, b| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
                    .then_with(|| extension_sort_key(&a.target).cmp(&extension_sort_key(&b.target)))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        ContactSortOrder::ByExtension => {
            contacts.sort_by(|a, b| {
                extension_sort_key(&a.target)
                    .cmp(&extension_sort_key(&b.target))
                    .then_with(|| {
                        a.display_name
                            .to_lowercase()
                            .cmp(&b.display_name.to_lowercase())
                    })
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
    }
}

/// Direction of a historical call in `recents.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallDirectionRecord {
    Inbound,
    Outbound,
}

/// Final disposition of a historical call in `recents.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallOutcomeRecord {
    Answered,
    Missed,
    AnsweredElsewhere,
    Declined,
    Failed {
        status_code: Option<u16>,
        reason: String,
    },
}

impl CallOutcomeRecord {
    pub fn is_missed(&self) -> bool {
        matches!(self, Self::Missed)
    }
}

/// Filter applied to the Recents call history view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecentsFilter {
    #[default]
    All,
    Missed,
}

/// Persisted call log record (`recents.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallHistoryEntry {
    pub id: String,
    pub account_id: AccountId,
    #[serde(default)]
    pub account_label: String,
    pub peer_display: Option<String>,
    pub peer_target: String,
    pub direction: CallDirectionRecord,
    pub outcome: CallOutcomeRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<String>,
    pub started_at_epoch_ms: u64,
    pub duration_secs: u32,
    pub negotiated_codec: Option<String>,
    pub srtp_active: bool,
}

impl CallHistoryEntry {
    /// Builds a pre-populated [`ContactEntry`] draft so users can save unknown callers from Recents.
    pub fn to_contact_draft(
        &self,
        new_id: ContactId,
        override_name: Option<String>,
        now_epoch_ms: u64,
    ) -> ContactEntry {
        let fallback_name = self
            .peer_display
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.peer_target.clone());
        let display_name = override_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_name);
        ContactEntry {
            id: new_id,
            display_name,
            target: self.peer_target.clone(),
            group: None,
            preferred_account: Some(self.account_id.clone()),
            notes: None,
            blf_enabled: false,
            created_at_epoch_ms: now_epoch_ms,
        }
    }
}

/// Opposing dot-matrix spectrum visualizer layout (`SpectrumBars`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualizerStyle {
    /// Bottom-to-top logarithmic frequency bars (`100 Hz -> 14 kHz`) meeting across a wave dot fabric,
    /// with ITU-T Q.23 dual-band DTMF impulse highlighting.
    #[default]
    SpectrumBars,
}

impl<'de> serde::Deserialize<'de> for VisualizerStyle {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let _raw = String::deserialize(deserializer)?;
        Ok(Self::SpectrumBars)
    }
}

impl VisualizerStyle {
    pub const ALL: [Self; 1] = [Self::SpectrumBars];

    pub fn label(self) -> &'static str {
        match self {
            Self::SpectrumBars => "Spectrum Bars",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::SpectrumBars => "Spectrum",
        }
    }

    pub fn next(self) -> Self {
        Self::SpectrumBars
    }
}

/// Configuration for the In-Call bidirectional dot-array visualizer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualizerConfig {
    #[serde(default = "default_vis_enabled")]
    pub enabled: bool,
    pub style: VisualizerStyle,
    /// Legacy sensitivity multiplier retained for `preferences.json` compatibility.
    #[serde(default = "default_vis_sensitivity")]
    pub sensitivity: f32,
}

fn default_vis_enabled() -> bool {
    true
}

fn default_vis_sensitivity() -> f32 {
    1.0
}

impl Default for VisualizerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            style: VisualizerStyle::SpectrumBars,
            sensitivity: 1.0,
        }
    }
}

/// Selectable `48 kHz` acoustic echo cancellation engine persisted in `preferences.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EchoCancellerBackend {
    /// First-party `bmphone` Dual-Filter Proportionate MDF + `2 kHz` NLMS delay estimator + Sine-WOLA RES.
    #[default]
    BuiltIn,
    /// `sonora` (`BSD-3-Clause`) pure-Rust port of Google WebRTC AudioProcessing (`AEC3` + HPF).
    Sonora,
    /// `aec3` (`MIT OR BSD-3-Clause`) pure-Rust graph/pipeline port of Google WebRTC `AEC3`.
    WebrtcAec3,
}

impl EchoCancellerBackend {
    pub const ALL: [Self; 3] = [Self::BuiltIn, Self::Sonora, Self::WebrtcAec3];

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

/// Four-state intensity selector (`Off | Low | Medium | High`) for voice leveling and noise suppression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceDspLevel {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

impl VoiceDspLevel {
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    #[inline]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Low => "Low",
            Self::Medium => "Med",
            Self::High => "High",
        }
    }
}

impl<'de> Deserialize<'de> for VoiceDspLevel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawLevel {
            Bool(bool),
            Str(String),
        }
        match RawLevel::deserialize(deserializer)? {
            RawLevel::Bool(false) => Ok(Self::Off),
            RawLevel::Bool(true) => Ok(Self::Medium),
            RawLevel::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                "off" | "none" | "false" | "0" => Ok(Self::Off),
                "low" | "soft" | "1" => Ok(Self::Low),
                "medium" | "med" | "moderate" | "true" | "2" => Ok(Self::Medium),
                "high" | "strong" | "boost" | "3" => Ok(Self::High),
                _ => Ok(Self::Off),
            },
        }
    }
}

/// Persisted audio device, echo cancellation, voice leveling/noise suppression, ringtone, and visualizer settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioPreferences {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub ringtone_id: String,
    #[serde(default)]
    pub custom_ringtone_path: Option<String>,
    #[serde(default)]
    pub custom_ringtone_name: Option<String>,
    pub aec3_enabled: bool,
    #[serde(default)]
    pub aec_backend: EchoCancellerBackend,
    pub mic_gain_db: f32,
    #[serde(default)]
    pub speaker_gain_db: f32,
    #[serde(default, alias = "mic_agc_enabled")]
    pub mic_agc: VoiceDspLevel,
    #[serde(default)]
    pub mic_noise_suppression: VoiceDspLevel,
    #[serde(default, alias = "speaker_agc_enabled")]
    pub speaker_agc: VoiceDspLevel,
    #[serde(default)]
    pub connect_tone_enabled: bool,
    #[serde(default)]
    pub end_tone_enabled: bool,
    pub visualizer: VisualizerConfig,
}

impl Default for AudioPreferences {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            ringtone_id: "yaru_soft_pulse".to_string(),
            custom_ringtone_path: None,
            custom_ringtone_name: None,
            aec3_enabled: true,
            aec_backend: EchoCancellerBackend::Sonora,
            mic_gain_db: 0.0,
            speaker_gain_db: 0.0,
            mic_agc: VoiceDspLevel::Off,
            mic_noise_suppression: VoiceDspLevel::Medium,
            speaker_agc: VoiceDspLevel::Off,
            connect_tone_enabled: false,
            end_tone_enabled: false,
            visualizer: VisualizerConfig::default(),
        }
    }
}

/// Bounds and 10%-step options for the global UI zoom factor (`90%..180%`).
pub const MIN_UI_SCALE: f32 = 0.90;
pub const MAX_UI_SCALE: f32 = 1.80;
pub const UI_SCALE_STEPS_PCT: [i32; 10] = [90, 100, 110, 120, 130, 140, 150, 160, 170, 180];

/// User color-scheme preference persisted in `preferences.json` (`Auto | Light | Dark`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    /// Follow the desktop environment / XDG Desktop Portal color scheme.
    #[default]
    Auto,
    Light,
    Dark,
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Light, Self::Dark];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

fn default_ui_scale() -> f32 {
    1.0
}

/// Top-level application preferences stored in `preferences.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppPreferences {
    pub default_outbound_account: Option<AccountId>,
    pub close_to_tray: bool,
    pub do_not_disturb: bool,
    #[serde(default)]
    pub theme_preference: ThemePreference,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    #[serde(default)]
    pub contact_sort_order: ContactSortOrder,
    #[serde(default)]
    pub last_contact_group: Option<String>,
    pub audio: AudioPreferences,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            default_outbound_account: None,
            close_to_tray: true,
            do_not_disturb: false,
            theme_preference: ThemePreference::Auto,
            ui_scale: 1.0,
            contact_sort_order: ContactSortOrder::ByName,
            last_contact_group: None,
            audio: AudioPreferences::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_preserve_last_contact_group_and_default_visualizer_enabled() {
        let mut prefs = AppPreferences::default();
        assert!(prefs.audio.visualizer.enabled);
        assert_eq!(prefs.last_contact_group, None);
        assert_eq!(prefs.theme_preference, ThemePreference::Auto);

        prefs.last_contact_group = Some("Engineering".to_string());
        let json = serde_json::to_string(&prefs).expect("serialize prefs");
        let parsed: AppPreferences = serde_json::from_str(&json).expect("deserialize prefs");
        assert_eq!(parsed.last_contact_group.as_deref(), Some("Engineering"));
        assert!(parsed.audio.visualizer.enabled);
    }

    #[test]
    fn preferences_theme_migration_and_roundtrip() {
        let legacy_json = r#"{
            "default_outbound_account": null,
            "close_to_tray": true,
            "do_not_disturb": false,
            "audio": {
                "input_device": null,
                "output_device": null,
                "ringtone_id": "yaru_soft_pulse",
                "aec3_enabled": false,
                "mic_gain_db": 6.0,
                "visualizer": {
                    "enabled": true,
                    "style": "spectrum_bars"
                }
            }
        }"#;
        let legacy: AppPreferences =
            serde_json::from_str(legacy_json).expect("deserialize legacy prefs");
        assert_eq!(legacy.theme_preference, ThemePreference::Auto);
        assert!(!legacy.audio.connect_tone_enabled);
        assert!(!legacy.audio.end_tone_enabled);

        for mode in ThemePreference::ALL {
            let mut prefs = AppPreferences {
                theme_preference: mode,
                ..Default::default()
            };
            prefs.audio.connect_tone_enabled = true;
            prefs.audio.end_tone_enabled = true;
            let json = serde_json::to_string(&prefs).expect("serialize theme pref");
            let parsed: AppPreferences = serde_json::from_str(&json).expect("roundtrip theme pref");
            assert_eq!(parsed.theme_preference, mode);
            assert!(parsed.audio.connect_tone_enabled);
            assert!(parsed.audio.end_tone_enabled);
            prefs.theme_preference = ThemePreference::Auto;
            assert_eq!(prefs.theme_preference.label(), "Auto");
        }
    }

    #[test]
    fn account_profile_voicemail_migration_and_target_resolution() {
        let legacy_json = r#"{
            "id": "work",
            "label": "Work",
            "enabled": true,
            "username": "1001",
            "domain": "asterisk",
            "registrar_host": "asterisk",
            "registrar_port": 5060,
            "display_name": null,
            "transport": "udp",
            "srtp_policy": "disabled",
            "allow_lab_cleartext_sdes": false,
            "tls_accept_invalid_certs": false,
            "tls_server_name": null,
            "tls_ca_cert_pem": null,
            "expires_secs": 300,
            "preferred_codecs": ["opus", "pcmu"]
        }"#;
        let mut acc: AccountProfile =
            serde_json::from_str(legacy_json).expect("deserialize legacy account");
        assert_eq!(acc.voicemail_mwi, VoicemailMwiPolicy::Auto);
        assert_eq!(acc.voicemail_target, None);

        // Rejects Asterisk unconfigured placeholder `sip:asterisk@...`
        assert_eq!(
            acc.resolve_voicemail_target(Some("sip:asterisk@172.21.0.3")),
            None
        );
        // Accepts valid PBX-supplied Message-Account
        assert_eq!(
            acc.resolve_voicemail_target(Some("<sip:*97@asterisk>"))
                .as_deref(),
            Some("sip:*97@asterisk")
        );
        assert_eq!(
            acc.compact_voicemail_target_label("sip:*97@asterisk"),
            "*97"
        );

        // Explicit manual override wins over Message-Account
        acc.voicemail_target = Some("*98".to_string());
        assert_eq!(
            acc.resolve_voicemail_target(Some("sip:*97@asterisk"))
                .as_deref(),
            Some("*98")
        );
    }

    #[test]
    fn blf_contact_and_account_pickup_prefix_migrations_roundtrip() {
        let legacy_contact_json = r#"{
            "id": "c-1002",
            "display_name": "Bob",
            "target": "1002",
            "group": null,
            "preferred_account": null,
            "notes": null,
            "created_at_epoch_ms": 1700000000000
        }"#;
        let mut contact: ContactEntry =
            serde_json::from_str(legacy_contact_json).expect("deserialize legacy contact");
        assert!(!contact.blf_enabled);

        contact.blf_enabled = true;
        let roundtrip: ContactEntry =
            serde_json::from_str(&serde_json::to_string(&contact).expect("serialize contact"))
                .expect("roundtrip contact");
        assert!(roundtrip.blf_enabled);

        let legacy_account_json = r#"{
            "id": "work",
            "label": "Work",
            "enabled": true,
            "username": "1001",
            "domain": "asterisk",
            "registrar_host": "asterisk",
            "registrar_port": 5060,
            "display_name": null,
            "transport": "udp",
            "srtp_policy": "disabled",
            "allow_lab_cleartext_sdes": false,
            "tls_accept_invalid_certs": false,
            "tls_server_name": null,
            "tls_ca_cert_pem": null,
            "expires_secs": 300,
            "preferred_codecs": ["opus", "pcmu"]
        }"#;
        let mut acc: AccountProfile =
            serde_json::from_str(legacy_account_json).expect("deserialize legacy account");
        assert_eq!(acc.pickup_prefix, DEFAULT_PICKUP_PREFIX);
        assert!(acc.validate().is_ok());

        // Empty string explicitly selects pure SIP INVITE with Replaces and must survive roundtrip.
        acc.pickup_prefix.clear();
        let acc_roundtrip: AccountProfile =
            serde_json::from_str(&serde_json::to_string(&acc).expect("serialize account"))
                .expect("roundtrip account");
        assert_eq!(acc_roundtrip.pickup_prefix, "");
        assert!(acc_roundtrip.validate().is_ok());

        acc.pickup_prefix = "** 1".to_string();
        assert!(acc.validate().is_err());

        let ae_json = serde_json::to_string(&CallOutcomeRecord::AnsweredElsewhere)
            .expect("serialize AnsweredElsewhere");
        assert!(ae_json.contains("answered_elsewhere"));
        let ae_roundtrip: CallOutcomeRecord =
            serde_json::from_str(&ae_json).expect("deserialize AnsweredElsewhere");
        assert_eq!(ae_roundtrip, CallOutcomeRecord::AnsweredElsewhere);
        assert!(!ae_roundtrip.is_missed());
    }
}
