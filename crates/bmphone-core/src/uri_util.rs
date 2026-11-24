//! MODULE_CONTRACT: Dial-string normalization (`resolve_dial_target_uri`) and inbound caller identity enrichment (`extract_peer_identity`) against saved directory contacts.
//! INVARIANTS: Accepts bare extensions (`"601"`), `user@domain` targets, or explicit `sip:`/`sips:`/`tel:` URIs without panicking on malformed input; preserves standard `sip:` URI scheme across UDP/TCP/TLS unless `sips:` was explicitly requested (maximizing Asterisk/FreeSWITCH PJSIP compatibility).
//! SAFETY_AND_RT: Pure string and `bmsip_core::sip::SipUri` manipulation; zero I/O.

use bmphone_storage::{AccountProfile, ContactEntry};
use bmsip_core::sip::{NameAddr, SipUri};

use crate::error::CoreError;

/// Normalizes a user-entered number or SIP URI into a dialable [`SipUri`] and canonical display target.
pub fn resolve_dial_target_uri(
    raw_target: &str,
    account: &AccountProfile,
) -> Result<(SipUri, String), CoreError> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidTarget(
            "target number or SIP URI cannot be empty".to_string(),
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    let uri =
        if lower.starts_with("sip:") || lower.starts_with("sips:") || lower.starts_with("tel:") {
            SipUri::parse(trimmed).map_err(|e| CoreError::InvalidTarget(e.to_string()))?
        } else if trimmed.contains('@') {
            SipUri::parse(&format!("sip:{trimmed}"))
                .map_err(|e| CoreError::InvalidTarget(e.to_string()))?
        } else {
            if trimmed.chars().any(char::is_whitespace) {
                return Err(CoreError::InvalidTarget(format!(
                    "invalid whitespace in dial target '{trimmed}'"
                )));
            }
            SipUri::new(account.effective_domain().to_string()).with_user(trimmed.to_string())
        };

    let canonical_target = match &uri.user {
        Some(user) => format!("{user}@{}", uri.host),
        None => uri.host.clone(),
    };
    Ok((uri, canonical_target))
}

/// Extracts `(display_name, canonical_target)` from an inbound SIP `From` header and matches directory contacts.
pub fn extract_peer_identity(
    raw_from_header: &str,
    contacts: &[ContactEntry],
) -> (Option<String>, String) {
    let (header_display, canonical_target, user_only) = match NameAddr::parse(raw_from_header) {
        Ok(na) => {
            let user = na.uri.user.clone();
            let target = match &user {
                Some(u) => format!("{u}@{}", na.uri.host),
                None => na.uri.host.clone(),
            };
            (na.display_name, target, user)
        }
        Err(_) => (None, raw_from_header.trim().to_string(), None),
    };

    for contact in contacts {
        let ct = contact.target.trim();
        let matches_exact = ct.eq_ignore_ascii_case(&canonical_target)
            || ct
                .strip_prefix("sip:")
                .is_some_and(|s| s.eq_ignore_ascii_case(&canonical_target));
        let matches_ext = user_only
            .as_deref()
            .is_some_and(|u| ct.eq_ignore_ascii_case(u));
        if matches_exact || matches_ext {
            return (Some(contact.display_name.clone()), canonical_target);
        }
    }

    (
        header_display.filter(|d| !d.trim().is_empty()),
        canonical_target,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use bmphone_storage::{AccountId, ContactId, SipTransportKind};

    #[test]
    fn resolves_extension_and_matches_directory_contact() {
        let mut acc = AccountProfile::new(
            AccountId::new("work").unwrap(),
            "Work",
            "1004",
            "asterisk",
            "asterisk",
        );
        acc.transport = SipTransportKind::Tls;
        acc.registrar_port = 5061;
        let (uri, canonical) = resolve_dial_target_uri("601", &acc).unwrap();
        assert_eq!(uri.to_string(), "sip:601@asterisk");
        assert_eq!(canonical, "601@asterisk");

        let contacts = vec![ContactEntry {
            id: ContactId::new("c1").unwrap(),
            display_name: "Alexey Kovalev".to_string(),
            target: "1004@asterisk".to_string(),
            group: None,
            preferred_account: None,
            notes: None,
            created_at_epoch_ms: 1,
        }];
        let (disp, peer) = extract_peer_identity("\"1004\" <sip:1004@asterisk>;tag=xyz", &contacts);
        assert_eq!(disp.as_deref(), Some("Alexey Kovalev"));
        assert_eq!(peer, "1004@asterisk");
    }
}
