//! MODULE_CONTRACT: Zero-plaintext secret storage abstraction (`CredentialStore`) with OS Keyring (`Secret Service`) and deterministic in-memory backends.
//! INVARIANTS: [`RedactedSecret`] suppresses secret material in `fmt::Debug`; `CredentialError` never echoes secret values.
//! SAFETY_AND_RT: Keyring access may block on D-Bus IPC and must only be invoked from controller/worker contexts, never from audio or UI render callbacks.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

/// Wrapper around sensitive strings (SIP passwords, TLS private keys) whose `Debug` output is always redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedSecret(String);

impl RedactedSecret {
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for RedactedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RedactedSecret(\"[REDACTED]\")")
    }
}

/// Errors returned by [`CredentialStore`] implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialError {
    NotFound(String),
    BackendUnavailable(String),
    AccessFailed(String),
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(account) => write!(f, "no stored credential for account '{account}'"),
            Self::BackendUnavailable(reason) => {
                write!(f, "OS credential store unavailable: {reason}")
            }
            Self::AccessFailed(reason) => write!(f, "credential store operation failed: {reason}"),
        }
    }
}

impl std::error::Error for CredentialError {}

/// Narrow platform trait for storing and retrieving SIP account passwords outside disk config files.
pub trait CredentialStore: Send + Sync {
    fn set_sip_password(
        &self,
        account_id: &str,
        secret: &RedactedSecret,
    ) -> Result<(), CredentialError>;

    fn get_sip_password(&self, account_id: &str)
        -> Result<Option<RedactedSecret>, CredentialError>;

    fn delete_sip_password(&self, account_id: &str) -> Result<(), CredentialError>;
}

/// Thread-safe in-memory credential store for headless tests and CI containers without a Secret Service daemon.
#[derive(Debug, Default)]
pub struct InMemoryCredentialStore {
    secrets: Mutex<HashMap<String, RedactedSecret>>,
}

impl InMemoryCredentialStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for InMemoryCredentialStore {
    fn set_sip_password(
        &self,
        account_id: &str,
        secret: &RedactedSecret,
    ) -> Result<(), CredentialError> {
        let mut guard = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(account_id.to_string(), secret.clone());
        Ok(())
    }

    fn get_sip_password(
        &self,
        account_id: &str,
    ) -> Result<Option<RedactedSecret>, CredentialError> {
        let guard = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.get(account_id).cloned())
    }

    fn delete_sip_password(&self, account_id: &str) -> Result<(), CredentialError> {
        let mut guard = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(account_id);
        Ok(())
    }
}

/// OS Keyring credential store backed by `keyring` (`Secret Service` / `KWallet` on Linux).
#[derive(Debug, Clone)]
pub struct OsKeyringCredentialStore {
    service_name: String,
}

impl Default for OsKeyringCredentialStore {
    fn default() -> Self {
        Self::new("com.bymaker.bmphone")
    }
}

impl OsKeyringCredentialStore {
    pub fn new(service_name: impl Into<String>) -> Self {
        Self {
            service_name: service_name.into(),
        }
    }

    fn entry_for(&self, account_id: &str) -> Result<keyring::Entry, CredentialError> {
        let user_key = format!("account:{account_id}:sip_password");
        keyring::Entry::new(&self.service_name, &user_key)
            .map_err(|e| CredentialError::BackendUnavailable(e.to_string()))
    }
}

impl CredentialStore for OsKeyringCredentialStore {
    fn set_sip_password(
        &self,
        account_id: &str,
        secret: &RedactedSecret,
    ) -> Result<(), CredentialError> {
        let entry = self.entry_for(account_id)?;
        entry
            .set_password(secret.expose_secret())
            .map_err(|e| CredentialError::AccessFailed(e.to_string()))
    }

    fn get_sip_password(
        &self,
        account_id: &str,
    ) -> Result<Option<RedactedSecret>, CredentialError> {
        let entry = self.entry_for(account_id)?;
        match entry.get_password() {
            Ok(pw) => Ok(Some(RedactedSecret::new(pw))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(keyring::Error::NoStorageAccess(err)) => {
                Err(CredentialError::BackendUnavailable(err.to_string()))
            }
            Err(other) => Err(CredentialError::AccessFailed(other.to_string())),
        }
    }

    fn delete_sip_password(&self, account_id: &str) -> Result<(), CredentialError> {
        let entry = self.entry_for(account_id)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(other) => Err(CredentialError::AccessFailed(other.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_secret_never_leaks_in_debug() {
        let secret = RedactedSecret::new("super-secret-sip-pass");
        let dbg = format!("{secret:?}");
        assert!(!dbg.contains("super-secret-sip-pass"));
        assert!(dbg.contains("[REDACTED]"));
    }

    #[test]
    fn in_memory_credential_store_crud() {
        let store = InMemoryCredentialStore::new();
        assert_eq!(store.get_sip_password("acc1").unwrap(), None);
        store
            .set_sip_password("acc1", &RedactedSecret::new("s3cr3t"))
            .unwrap();
        assert_eq!(
            store
                .get_sip_password("acc1")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "s3cr3t"
        );
        store.delete_sip_password("acc1").unwrap();
        assert_eq!(store.get_sip_password("acc1").unwrap(), None);
    }
}
