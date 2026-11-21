//! MODULE_CONTRACT: Typed error values (`CoreError`) returned by `bmphone-core` controller commands and URI resolution.
//! INVARIANTS: Never embeds SIP passwords, auth headers, or SRTP keys in error strings.
//! SAFETY_AND_RT: Safe error enum implementing `std::error::Error`; non-panicking `Display`.

use std::fmt;

use bmphone_platform::CredentialError;
use bmphone_storage::StorageError;
use bmsip_engine::EngineError;

/// Errors produced by [`crate::PhoneController`] operations.
#[derive(Debug)]
pub enum CoreError {
    Storage(StorageError),
    Credential(CredentialError),
    Engine(EngineError),
    InvalidTarget(String),
    AccountNotFound(String),
    CallNotFound(String),
    Validation(String),
    NetworkResolution(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(e) => write!(f, "{e}"),
            Self::Credential(e) => write!(f, "{e}"),
            Self::Engine(e) => write!(f, "SIP engine error: {e}"),
            Self::InvalidTarget(msg) => write!(f, "invalid dial target: {msg}"),
            Self::AccountNotFound(id) => write!(f, "account '{id}' not found"),
            Self::CallNotFound(id) => write!(f, "call '{id}' not found"),
            Self::Validation(msg) => write!(f, "{msg}"),
            Self::NetworkResolution(msg) => write!(f, "registrar address resolution failed: {msg}"),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<StorageError> for CoreError {
    fn from(value: StorageError) -> Self {
        Self::Storage(value)
    }
}

impl From<CredentialError> for CoreError {
    fn from(value: CredentialError) -> Self {
        Self::Credential(value)
    }
}

impl From<EngineError> for CoreError {
    fn from(value: EngineError) -> Self {
        Self::Engine(value)
    }
}
