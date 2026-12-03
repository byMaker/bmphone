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

fn strip_sip_wrapper_and_params(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix('<') {
        if let Some((inside, _)) = rest.split_once('>') {
            s = inside.trim();
        }
    }
    let lower = s.to_ascii_lowercase();
    let without_scheme = if lower.starts_with("sips:") {
        &s[5..]
    } else if lower.starts_with("sip:") || lower.starts_with("tel:") {
        &s[4..]
    } else {
        s
    };
    without_scheme
        .split([';', '?'])
        .next()
        .unwrap_or(without_scheme)
        .trim()
}

fn strip_host_port(host: &str) -> &str {
    let trimmed = host.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((ip6, _)) = rest.split_once(']') {
            return ip6.trim();
        }
    }
    trimmed.split(':').next().unwrap_or(trimmed).trim()
}

/// Extracts the bare user/extension portion from a dial target or SIP URI (`sip:1002@pbx:5060` -> `"1002"`).
pub fn extract_target_user_part(raw_target: &str) -> Option<String> {
    let core = strip_sip_wrapper_and_params(raw_target);
    if core.is_empty() || core.chars().any(char::is_whitespace) {
        return None;
    }
    let user = core.split('@').next().unwrap_or(core).trim();
    (!user.is_empty()).then(|| user.to_string())
}

/// Computes an account-scoped canonical matching key so bare extensions (`"1002"`),
/// domain URIs (`"sip:1002@pbx.local"`), and registrar-IP NOTIFY entities (`"sip:1002@127.0.0.1:5060"`) align.
pub fn canonical_blf_key(raw_target: &str, account: &AccountProfile) -> Option<String> {
    let core = strip_sip_wrapper_and_params(raw_target);
    if core.is_empty() || core.chars().any(char::is_whitespace) {
        return None;
    }
    let (user_raw, opt_host) = match core.split_once('@') {
        Some((u, h)) => (u.trim(), Some(strip_host_port(h))),
        None => (core, None),
    };
    if user_raw.is_empty() {
        return None;
    }
    let user_lower = user_raw.to_ascii_lowercase();
    let eff_dom = strip_host_port(account.effective_domain());
    let reg_host = strip_host_port(&account.registrar_host);
    match opt_host {
        None | Some("") => Some(format!("local:{user_lower}")),
        Some(h)
            if (!eff_dom.is_empty() && h.eq_ignore_ascii_case(eff_dom))
                || (!reg_host.is_empty() && h.eq_ignore_ascii_case(reg_host)) =>
        {
            Some(format!("local:{user_lower}"))
        }
        Some(h) => Some(format!("ext:{user_lower}@{}", h.to_ascii_lowercase())),
    }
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
            blf_enabled: false,
            created_at_epoch_ms: 1,
        }];
        let (disp, peer) = extract_peer_identity("\"1004\" <sip:1004@asterisk>;tag=xyz", &contacts);
        assert_eq!(disp.as_deref(), Some("Alexey Kovalev"));
        assert_eq!(peer, "1004@asterisk");
    }

    #[test]
    fn canonical_blf_key_matches_extensions_domain_and_registrar_ip() {
        let acc = AccountProfile::new(
            AccountId::new("work").unwrap(),
            "Work",
            "1001",
            "pbx.company",
            "193.106.171.221",
        );
        let expected = Some("local:1002".to_string());
        assert_eq!(canonical_blf_key("1002", &acc), expected);
        assert_eq!(canonical_blf_key("sip:1002@pbx.company", &acc), expected);
        assert_eq!(
            canonical_blf_key("<sip:1002@193.106.171.221:5060>;tag=abc", &acc),
            expected
        );
        assert_eq!(
            canonical_blf_key("sip:alice@other.pbx:5061", &acc),
            Some("ext:alice@other.pbx".to_string())
        );
        assert_eq!(
            extract_target_user_part("sip:1002@pbx.company:5060"),
            Some("1002".to_string())
        );
        assert_eq!(extract_target_user_part("1002"), Some("1002".to_string()));
    }
}
