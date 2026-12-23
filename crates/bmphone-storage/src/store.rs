//! MODULE_CONTRACT: High-level repository (`StorageManager`) managing `accounts.json`, `contacts.json`, `recents.json`, `preferences.json`, and exported Black-Box JSON call traces.
//! INVARIANTS: Bounded FIFO call history (`MAX_RECENTS_ENTRIES = 10_000`); atomic writes on every mutation; validates account and contact constraints prior to persistence.
//! SAFETY_AND_RT: Synchronous disk operations intended for controller initialization and background persistence commands.

use std::path::{Path, PathBuf};

use crate::atomic::{
    read_json_or_default, write_atomic_bytes, write_json_atomic, write_json_compact_atomic,
};
use crate::error::StorageError;
use crate::models::{
    sort_accounts, sort_contacts, AccountId, AccountProfile, AppPreferences, CallHistoryEntry,
    ContactEntry, ContactId, ContactSortOrder, RecentsFilter, MAX_SIP_ACCOUNTS,
};

/// Maximum number of call history items retained in `recents.json` (oldest items beyond `10 000` wrap off the tail).
pub const MAX_RECENTS_ENTRIES: usize = 10_000;

/// Persistent storage coordinator rooted at a configurable configuration/data directory.
#[derive(Debug, Clone)]
pub struct StorageManager {
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl StorageManager {
    /// Creates a [`StorageManager`] using explicit `config_dir` and `data_dir` directories.
    pub fn new(config_dir: impl Into<PathBuf>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
            data_dir: data_dir.into(),
        }
    }

    /// Creates a [`StorageManager`] placing both config and data files under a single root (convenient for tests).
    pub fn single_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn accounts_path(&self) -> PathBuf {
        self.config_dir.join("accounts.json")
    }

    pub fn preferences_path(&self) -> PathBuf {
        self.config_dir.join("preferences.json")
    }

    pub fn contacts_path(&self) -> PathBuf {
        self.data_dir.join("contacts.json")
    }

    pub fn recents_path(&self) -> PathBuf {
        self.data_dir.join("recents.json")
    }

    pub fn diagnostics_dir(&self) -> PathBuf {
        self.data_dir.join("diagnostics")
    }

    pub fn ringtones_dir(&self) -> PathBuf {
        self.data_dir.join("ringtones")
    }

    /// Removes any previously imported `custom.*` ringtone files inside [`Self::ringtones_dir`].
    pub fn clear_custom_ringtone(&self) -> Result<(), StorageError> {
        let dir = self.ringtones_dir();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|stem| stem == "custom")
                {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        Ok(())
    }

    /// Atomically installs a validated custom ringtone copy (`data_dir/ringtones/custom.<ext>`).
    pub fn install_custom_ringtone_bytes(
        &self,
        ext: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, StorageError> {
        let clean_ext: String = ext
            .trim()
            .trim_start_matches('.')
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect::<String>()
            .to_ascii_lowercase();
        let safe_ext = if clean_ext.is_empty() {
            "bin".to_string()
        } else {
            clean_ext
        };
        self.clear_custom_ringtone()?;
        let dest = self.ringtones_dir().join(format!("custom.{safe_ext}"));
        write_atomic_bytes(&dest, bytes)?;
        Ok(dest)
    }

    pub fn load_accounts(&self) -> Result<Vec<AccountProfile>, StorageError> {
        let mut accounts: Vec<AccountProfile> = read_json_or_default(&self.accounts_path())?;
        if accounts.len() > MAX_SIP_ACCOUNTS {
            accounts.truncate(MAX_SIP_ACCOUNTS);
        }
        for acc in &mut accounts {
            acc.clamp_field_lengths();
            acc.validate()?;
        }
        sort_accounts(&mut accounts);
        Ok(accounts)
    }

    pub fn save_accounts(&self, accounts: &[AccountProfile]) -> Result<(), StorageError> {
        if accounts.len() > MAX_SIP_ACCOUNTS {
            return Err(StorageError::Validation(format!(
                "Maximum of {MAX_SIP_ACCOUNTS} SIP accounts reached"
            )));
        }
        for acc in accounts {
            acc.validate()?;
        }
        let mut sorted = accounts.to_vec();
        sort_accounts(&mut sorted);
        write_json_atomic(&self.accounts_path(), &sorted)
    }

    pub fn upsert_account(
        &self,
        mut profile: AccountProfile,
    ) -> Result<Vec<AccountProfile>, StorageError> {
        profile.clamp_field_lengths();
        profile.validate()?;
        let mut accounts = self.load_accounts()?;
        if let Some(existing) = accounts.iter_mut().find(|a| a.id == profile.id) {
            *existing = profile;
        } else {
            if accounts.len() >= MAX_SIP_ACCOUNTS {
                return Err(StorageError::Validation(format!(
                    "Maximum of {MAX_SIP_ACCOUNTS} SIP accounts reached"
                )));
            }
            accounts.push(profile);
        }
        sort_accounts(&mut accounts);
        self.save_accounts(&accounts)?;
        Ok(accounts)
    }

    pub fn remove_account(&self, id: &AccountId) -> Result<Vec<AccountProfile>, StorageError> {
        let mut accounts = self.load_accounts()?;
        accounts.retain(|a| &a.id != id);
        self.save_accounts(&accounts)?;
        Ok(accounts)
    }

    pub fn load_preferences(&self) -> Result<AppPreferences, StorageError> {
        let mut prefs: AppPreferences = read_json_or_default(&self.preferences_path())?;
        prefs.audio.visualizer.sensitivity = prefs.audio.visualizer.sensitivity.clamp(0.25, 2.5);
        Ok(prefs)
    }

    pub fn save_preferences(&self, prefs: &AppPreferences) -> Result<(), StorageError> {
        write_json_atomic(&self.preferences_path(), prefs)
    }

    pub fn load_contacts(&self) -> Result<Vec<ContactEntry>, StorageError> {
        let mut contacts: Vec<ContactEntry> = read_json_or_default(&self.contacts_path())?;
        for contact in &mut contacts {
            contact.clamp_field_lengths();
        }
        sort_contacts(&mut contacts, ContactSortOrder::ByName);
        Ok(contacts)
    }

    pub fn save_contacts(&self, contacts: &[ContactEntry]) -> Result<(), StorageError> {
        for contact in contacts {
            contact.validate()?;
        }
        write_json_atomic(&self.contacts_path(), &contacts)
    }

    pub fn upsert_contact(
        &self,
        mut entry: ContactEntry,
    ) -> Result<Vec<ContactEntry>, StorageError> {
        entry.clamp_field_lengths();
        entry.validate()?;
        let mut contacts = self.load_contacts()?;
        if let Some(existing) = contacts.iter_mut().find(|c| c.id == entry.id) {
            *existing = entry;
        } else {
            contacts.push(entry);
        }
        sort_contacts(&mut contacts, ContactSortOrder::ByName);
        self.save_contacts(&contacts)?;
        Ok(contacts)
    }

    pub fn delete_contact(&self, id: &ContactId) -> Result<Vec<ContactEntry>, StorageError> {
        let mut contacts = self.load_contacts()?;
        contacts.retain(|c| &c.id != id);
        self.save_contacts(&contacts)?;
        Ok(contacts)
    }

    /// Case-insensitive global search across contact display names, SIP URIs/numbers, and group names,
    /// preserving the input slice's ordering.
    pub fn search_contacts(contacts: &[ContactEntry], query: &str) -> Vec<ContactEntry> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return contacts.to_vec();
        }
        contacts
            .iter()
            .filter(|c| {
                c.display_name.to_lowercase().contains(&q)
                    || c.target.to_lowercase().contains(&q)
                    || c.group
                        .as_deref()
                        .is_some_and(|g| g.to_lowercase().contains(&q))
            })
            .cloned()
            .collect()
    }

    pub fn load_recents(&self) -> Result<Vec<CallHistoryEntry>, StorageError> {
        let mut recents: Vec<CallHistoryEntry> = read_json_or_default(&self.recents_path())?;
        if recents.len() > MAX_RECENTS_ENTRIES {
            recents.truncate(MAX_RECENTS_ENTRIES);
        }
        Ok(recents)
    }

    /// Prepends `entry` onto an already-loaded `existing` slice in memory (FIFO ring capped at [`MAX_RECENTS_ENTRIES`])
    /// and atomically persists compact `recents.json` without re-reading disk.
    pub fn prepend_recent(
        &self,
        existing: &[CallHistoryEntry],
        entry: CallHistoryEntry,
    ) -> Result<Vec<CallHistoryEntry>, StorageError> {
        let keep = existing.len().min(MAX_RECENTS_ENTRIES.saturating_sub(1));
        let mut recents = Vec::with_capacity(keep + 1);
        recents.push(entry);
        recents.extend(existing.iter().take(keep).cloned());
        write_json_compact_atomic(&self.recents_path(), &recents)?;
        Ok(recents)
    }

    pub fn record_recent(
        &self,
        entry: CallHistoryEntry,
    ) -> Result<Vec<CallHistoryEntry>, StorageError> {
        let existing = self.load_recents()?;
        self.prepend_recent(&existing, entry)
    }

    pub fn clear_recents(&self) -> Result<(), StorageError> {
        let empty: Vec<CallHistoryEntry> = Vec::new();
        write_json_compact_atomic(&self.recents_path(), &empty)
    }

    pub fn filter_recents(
        recents: &[CallHistoryEntry],
        filter: RecentsFilter,
    ) -> Vec<CallHistoryEntry> {
        match filter {
            RecentsFilter::All => recents.to_vec(),
            RecentsFilter::Missed => recents
                .iter()
                .filter(|r| r.outcome.is_missed())
                .cloned()
                .collect(),
        }
    }

    /// Atomically writes a `bmsip` Flight Recorder Black-Box JSON trace under `<data_dir>/diagnostics/`.
    pub fn save_black_box_trace(
        &self,
        call_id: &str,
        epoch_ms: u64,
        json_payload: &str,
    ) -> Result<PathBuf, StorageError> {
        let sanitized: String = call_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(48)
            .collect();
        let file_name = format!("call-{epoch_ms}-{sanitized}.json");
        let target = self.diagnostics_dir().join(file_name);
        write_atomic_bytes(&target, json_payload.as_bytes())?;
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        CallDirectionRecord, CallOutcomeRecord, SipTransportKind, SrtpPolicy, VisualizerStyle,
    };

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("bmphone-storage-{tag}-{nanos}"))
    }

    #[test]
    fn account_validation_enforces_tls_for_sdes_required() {
        let mut acc = AccountProfile::new(
            AccountId::new("work").unwrap(),
            "Work PBX",
            "1001",
            "pbx.company",
            "pbx.company",
        );
        acc.srtp_policy = SrtpPolicy::SdesRequired;
        acc.transport = SipTransportKind::Udp;
        assert!(acc.validate().is_err());

        acc.transport = SipTransportKind::Tls;
        acc.registrar_port = 5061;
        assert!(acc.validate().is_ok());

        // Empty SIP Domain is valid and virtually falls back to mandatory Registrar host.
        acc.domain.clear();
        acc.registrar_host = "172.21.0.4".to_string();
        assert!(acc.validate().is_ok());
        assert_eq!(acc.effective_domain(), "172.21.0.4");
        assert_eq!(acc.aor_display(), "1001@172.21.0.4");

        // Registrar host itself is mandatory even when SIP Domain is set.
        acc.domain = "pbx.company".to_string();
        acc.registrar_host.clear();
        assert!(acc.validate().is_err());
    }

    #[test]
    fn contacts_recents_and_blackbox_roundtrip_atomically() {
        let root = unique_temp_dir("roundtrip");
        let store = StorageManager::single_root(&root);

        let acc_id = AccountId::new("work").unwrap();
        let acc = AccountProfile::new(acc_id.clone(), "Work", "1001", "asterisk", "asterisk");
        store.upsert_account(acc).unwrap();
        assert_eq!(store.load_accounts().unwrap().len(), 1);

        let missed = CallHistoryEntry {
            id: "call-1".to_string(),
            account_id: acc_id.clone(),
            account_label: "Work".to_string(),
            peer_display: None,
            peer_target: "1015@asterisk".to_string(),
            direction: CallDirectionRecord::Inbound,
            outcome: CallOutcomeRecord::Missed,
            end_reason: Some("Missed".to_string()),
            started_at_epoch_ms: 1_700_000_000_000,
            duration_secs: 0,
            negotiated_codec: None,
            srtp_active: false,
        };
        let recents = store.record_recent(missed.clone()).unwrap();
        assert_eq!(recents.len(), 1);
        assert_eq!(recents[0].account_label, "Work");
        assert_eq!(recents[0].end_reason.as_deref(), Some("Missed"));

        // Verify legacy JSON without `account_label` deserializes cleanly.
        let legacy_entry: CallHistoryEntry = serde_json::from_str(
            r#"{"id":"legacy-1","account_id":"work","peer_display":null,"peer_target":"605","direction":"outbound","outcome":{"kind":"answered"},"started_at_epoch_ms":1700000000000,"duration_secs":8,"negotiated_codec":"OPUS","srtp_active":false}"#,
        )
        .unwrap();
        assert_eq!(legacy_entry.account_label, "");
        assert_eq!(
            StorageManager::filter_recents(&recents, RecentsFilter::Missed).len(),
            1
        );

        let draft = missed.to_contact_draft(
            ContactId::new("c-1015").unwrap(),
            Some("New Colleague".to_string()),
            1_700_000_005_000,
        );
        let contacts = store.upsert_contact(draft).unwrap();
        assert_eq!(contacts.len(), 1);
        assert_eq!(
            StorageManager::search_contacts(&contacts, "colleague").len(),
            1
        );

        let mut prefs = store.load_preferences().unwrap();
        assert!((prefs.ui_scale - 1.0).abs() < 1e-4);
        assert!(prefs.audio.visualizer.enabled);
        assert!(prefs.audio.aec3_enabled);
        assert_eq!(
            prefs.audio.aec_backend,
            crate::models::EchoCancellerBackend::Sonora
        );
        assert!((prefs.audio.mic_gain_db - 0.0).abs() < 1e-4);
        assert!((prefs.audio.speaker_gain_db - 0.0).abs() < 1e-4);
        assert_eq!(prefs.audio.mic_agc, crate::models::VoiceDspLevel::Off);
        assert_eq!(prefs.audio.speaker_agc, crate::models::VoiceDspLevel::Off);
        assert_eq!(
            prefs.audio.mic_noise_suppression,
            crate::models::VoiceDspLevel::Medium
        );
        prefs.ui_scale = 1.25;
        prefs.audio.visualizer.enabled = false;
        prefs.audio.aec3_enabled = false;
        prefs.audio.aec_backend = crate::models::EchoCancellerBackend::BuiltIn;
        store.save_preferences(&prefs).unwrap();
        let reloaded = store.load_preferences().unwrap();
        assert!(!reloaded.audio.visualizer.enabled);
        assert!(!reloaded.audio.aec3_enabled);
        assert_eq!(
            reloaded.audio.aec_backend,
            crate::models::EchoCancellerBackend::BuiltIn
        );
        assert_eq!(
            reloaded.audio.visualizer.style,
            VisualizerStyle::SpectrumBars
        );
        assert!((reloaded.ui_scale - 1.25).abs() < 1e-4);
        let legacy_fallback: VisualizerStyle = serde_json::from_str("\"center_wings\"").unwrap();
        assert_eq!(legacy_fallback, VisualizerStyle::SpectrumBars);
        let legacy_prefs: crate::models::AppPreferences = serde_json::from_str(
            r#"{"default_outbound_account":null,"close_to_tray":true,"do_not_disturb":false,"audio":{"input_device":null,"output_device":null,"ringtone_id":"yaru_soft_pulse","aec3_enabled":false,"mic_gain_db":6.0,"visualizer":{"enabled":true,"style":"dot_matrix_wave","sensitivity":1.0}}}"#,
        )
        .unwrap();
        assert!((legacy_prefs.ui_scale - 1.0).abs() < 1e-4);
        assert_eq!(
            legacy_prefs.audio.aec_backend,
            crate::models::EchoCancellerBackend::BuiltIn
        );

        let trace_path = store
            .save_black_box_trace("call-1@host", 1_700_000_010_000, r#"{"events":[]}"#)
            .unwrap();
        assert!(trace_path.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn account_profile_persists_codec_order_and_dtmf_mode() {
        use crate::models::{CodecChoice, DtmfMode};

        let root = unique_temp_dir("codec-dtmf");
        let store = StorageManager::single_root(&root);
        let mut acc = AccountProfile::new(
            AccountId::new("g722-line").unwrap(),
            "Studio G.722",
            "1002",
            "pbx.local",
            "127.0.0.1",
        );
        acc.preferred_codecs = vec![CodecChoice::G722, CodecChoice::Pcmu];
        acc.dtmf_mode = DtmfMode::Dual;
        store.upsert_account(acc).unwrap();

        let loaded = store.load_accounts().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].preferred_codecs,
            vec![CodecChoice::G722, CodecChoice::Pcmu]
        );
        assert_eq!(loaded[0].dtmf_mode, DtmfMode::Dual);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recents_fifo_ring_caps_at_10000_entries_and_persists_fast() {
        let root = unique_temp_dir("recents-10k");
        let store = StorageManager::single_root(&root);
        let acc_id = AccountId::new("line-1").unwrap();

        let existing: Vec<CallHistoryEntry> = (0..MAX_RECENTS_ENTRIES)
            .rev()
            .map(|i| CallHistoryEntry {
                id: format!("rec-{i}"),
                account_id: acc_id.clone(),
                account_label: "Asterisk".to_string(),
                peer_display: None,
                peer_target: "605".to_string(),
                direction: CallDirectionRecord::Outbound,
                outcome: CallOutcomeRecord::Answered,
                end_reason: Some("Ended by you".to_string()),
                started_at_epoch_ms: 1_795_000_000_000 + (i as u64) * 1_000,
                duration_secs: 5,
                negotiated_codec: Some("OPUS".to_string()),
                srtp_active: false,
            })
            .collect();

        let newest = CallHistoryEntry {
            id: "rec-10000".to_string(),
            account_id: acc_id,
            account_label: "Asterisk".to_string(),
            peer_display: None,
            peer_target: "609".to_string(),
            direction: CallDirectionRecord::Outbound,
            outcome: CallOutcomeRecord::Answered,
            end_reason: Some("Ended by peer".to_string()),
            started_at_epoch_ms: 1_795_020_000_000,
            duration_secs: 12,
            negotiated_codec: Some("OPUS".to_string()),
            srtp_active: false,
        };

        let updated = store.prepend_recent(&existing, newest).unwrap();
        assert_eq!(updated.len(), MAX_RECENTS_ENTRIES);
        assert_eq!(updated[0].id, "rec-10000");
        assert_eq!(updated[MAX_RECENTS_ENTRIES - 1].id, "rec-1");

        let reloaded = store.load_recents().unwrap();
        assert_eq!(reloaded.len(), MAX_RECENTS_ENTRIES);
        assert_eq!(reloaded[0].id, "rec-10000");
        assert_eq!(reloaded[MAX_RECENTS_ENTRIES - 1].id, "rec-1");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enforces_maximum_of_ten_sip_accounts_while_allowing_updates() {
        let root = unique_temp_dir("max-10-accounts");
        let store = StorageManager::single_root(&root);

        for i in 1..=MAX_SIP_ACCOUNTS {
            let acc = AccountProfile::new(
                AccountId::new(format!("acc-{i}")).unwrap(),
                format!("Line {i}"),
                format!("10{i:02}"),
                "pbx.local",
                "127.0.0.1",
            );
            let list = store.upsert_account(acc).unwrap();
            assert_eq!(list.len(), i);
        }

        // 11th new account must be rejected.
        let eleventh = AccountProfile::new(
            AccountId::new("acc-11").unwrap(),
            "Line 11",
            "1011",
            "pbx.local",
            "127.0.0.1",
        );
        assert!(store.upsert_account(eleventh).is_err());
        assert_eq!(store.load_accounts().unwrap().len(), MAX_SIP_ACCOUNTS);

        // Updating an existing account at 10/10 must succeed.
        let mut fifth = AccountProfile::new(
            AccountId::new("acc-5").unwrap(),
            "Updated Line 5",
            "1005",
            "pbx.local",
            "127.0.0.1",
        );
        fifth.enabled = false;
        let updated_list = store.upsert_account(fifth).unwrap();
        assert_eq!(updated_list.len(), MAX_SIP_ACCOUNTS);
        let updated_fifth = updated_list
            .iter()
            .find(|a| a.id.as_str() == "acc-5")
            .unwrap();
        assert_eq!(updated_fifth.label, "Updated Line 5");
        assert!(!updated_fifth.enabled);
        assert_eq!(updated_list.last().unwrap().id.as_str(), "acc-5");

        // Removing one frees a slot for a new 10th account.
        let after_rm = store
            .remove_account(&AccountId::new("acc-10").unwrap())
            .unwrap();
        assert_eq!(after_rm.len(), MAX_SIP_ACCOUNTS - 1);
        let replacement = AccountProfile::new(
            AccountId::new("acc-11").unwrap(),
            "Line 11",
            "1011",
            "pbx.local",
            "127.0.0.1",
        );
        assert_eq!(
            store.upsert_account(replacement).unwrap().len(),
            MAX_SIP_ACCOUNTS
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn contact_groups_and_sort_order_by_name_and_extension_work() {
        use crate::models::{sort_contacts, ContactSortOrder, MAX_CONTACT_GROUP_CHARS};

        let root = unique_temp_dir("contact-groups-sort");
        let store = StorageManager::single_root(&root);

        let overlong_group = "G".repeat(MAX_CONTACT_GROUP_CHARS + 12);
        let entries = [
            ("Zoe", "sip:100@pbx.local", Some("Support")),
            ("Alice", "1004", Some("Sales")),
            ("Bob", "35", Some("Sales")),
            ("Charlie", "36@pbx.local", None),
            ("Dave", "sip:alice@pbx.local", Some(overlong_group.as_str())),
        ];

        let mut loaded = Vec::new();
        for (idx, (name, target, grp)) in entries.iter().enumerate() {
            loaded = store
                .upsert_contact(ContactEntry {
                    id: ContactId::new(format!("cg-{idx}")).unwrap(),
                    display_name: (*name).to_string(),
                    target: (*target).to_string(),
                    group: grp.map(str::to_owned),
                    preferred_account: None,
                    notes: None,
                    blf_enabled: false,
                    created_at_epoch_ms: 1_795_000_000_000 + idx as u64,
                })
                .unwrap();
        }

        // Group length is clamped to MAX_CONTACT_GROUP_CHARS (50).
        let dave = loaded.iter().find(|c| c.display_name == "Dave").unwrap();
        assert_eq!(
            dave.group.as_deref().map(|g| g.chars().count()),
            Some(MAX_CONTACT_GROUP_CHARS)
        );

        // Global search matches group name as well as display name / target.
        assert_eq!(StorageManager::search_contacts(&loaded, "sales").len(), 2);
        assert_eq!(StorageManager::search_contacts(&loaded, "support").len(), 1);

        // Sort by Name (A-Z): Alice, Bob, Charlie, Dave, Zoe.
        sort_contacts(&mut loaded, ContactSortOrder::ByName);
        let by_name: Vec<&str> = loaded.iter().map(|c| c.display_name.as_str()).collect();
        assert_eq!(by_name, vec!["Alice", "Bob", "Charlie", "Dave", "Zoe"]);

        // Sort by Extension (numeric ascending before alphanumeric): 35, 36, 100, 1004, alice.
        sort_contacts(&mut loaded, ContactSortOrder::ByExtension);
        let by_ext: Vec<&str> = loaded.iter().map(|c| c.display_name.as_str()).collect();
        assert_eq!(by_ext, vec!["Bob", "Charlie", "Zoe", "Alice", "Dave"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn accounts_sort_alphabetically_ascending_automatically() {
        let root = unique_temp_dir("accounts-sort-az");
        let store = StorageManager::single_root(&root);

        for (id, label, user) in [
            ("id-b", "branch-sip", "36"),
            ("id-k", "Kamailio Proxy", "1001"),
            ("id-o", "Ω Office PBX", "200"),
            ("id-a", "Asterisk", "1002"),
            ("id-f", "FreeSWITCH", "1004"),
        ] {
            let acc = AccountProfile::new(
                AccountId::new(id).unwrap(),
                label,
                user,
                "pbx.local",
                "127.0.0.1",
            );
            store.upsert_account(acc).unwrap();
        }

        let loaded = store.load_accounts().unwrap();
        let labels: Vec<&str> = loaded.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Asterisk",
                "branch-sip",
                "FreeSWITCH",
                "Kamailio Proxy",
                "Ω Office PBX"
            ]
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
