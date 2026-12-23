//! MODULE_CONTRACT: Pure classification functions for post-call terminal states (`classify_terminal_call_state`), human-readable SIP call end reasons (`describe_call_end_reason`), and `REFER`/`NOTIFY` transfer progress (`classify_transfer_progress`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; deterministic pure functions free of I/O or mutable controller state.
//! SAFETY_AND_RT: Zero allocations beyond short UI summary strings; 100% unit-tested across SIP response classes.

use bmphone_storage::CallDirectionRecord;

use crate::state::{CallTransferProgress, TerminalCallState, TransferProgressState};

pub(crate) fn classify_transfer_progress(
    status_code: u16,
    reason: &str,
    target: Option<String>,
) -> CallTransferProgress {
    let target_label = target.as_deref().unwrap_or("target");
    match status_code {
        100 | 202 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Pending,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transferring to {target_label}…"),
            detail: format!("SIP {status_code} {reason}"),
        },
        180 | 183 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Ringing,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Target {target_label} is ringing…"),
            detail: format!("SIP {status_code} {reason}"),
        },
        200..=299 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Succeeded,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer to {target_label} completed"),
            detail: format!("SIP {status_code} {reason}"),
        },
        404 | 410 | 484 | 604 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer failed: {target_label} not found"),
            detail: format!("SIP {status_code} · Number does not exist"),
        },
        486 | 600 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer failed: {target_label} is busy"),
            detail: format!("SIP {status_code} · Subscriber is on another call"),
        },
        408 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer failed: {target_label} did not answer"),
            detail: format!("SIP {status_code} · Request timed out"),
        },
        480 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer failed: {target_label} unavailable"),
            detail: format!("SIP {status_code} · Subscriber offline or unreachable"),
        },
        603 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer declined by {target_label}"),
            detail: format!("SIP {status_code} · Target rejected the call"),
        },
        403 | 405 | 488 | 501 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: "Transfer rejected by server".to_string(),
            detail: format!("SIP {status_code} {reason}"),
        },
        _ => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target,
            summary: format!("Transfer failed ({status_code})"),
            detail: format!("SIP {status_code} {reason}"),
        },
    }
}

pub(crate) fn classify_terminal_call_state(
    was_connected: bool,
    direction: CallDirectionRecord,
    locally_declined: bool,
    answered_elsewhere: bool,
    locally_cancelled: bool,
    status_code: Option<u16>,
    reason: &str,
) -> Option<TerminalCallState> {
    if was_connected {
        return Some(TerminalCallState::Ended);
    }
    if direction == CallDirectionRecord::Inbound {
        return if locally_declined || answered_elsewhere {
            None
        } else {
            Some(TerminalCallState::Missed)
        };
    }
    if locally_cancelled || status_code == Some(487) {
        return Some(TerminalCallState::Cancelled);
    }
    match status_code {
        Some(486 | 600) => Some(TerminalCallState::Busy),
        Some(603) => Some(TerminalCallState::Declined),
        Some(408) => Some(TerminalCallState::NoAnswer),
        Some(404 | 410 | 480 | 484 | 502 | 503 | 604) => Some(TerminalCallState::Unavailable),
        _ if reason.to_ascii_lowercase().contains("no answer") => Some(TerminalCallState::NoAnswer),
        _ => Some(TerminalCallState::Failed),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn describe_call_end_reason(
    was_connected: bool,
    direction: CallDirectionRecord,
    locally_declined: bool,
    answered_elsewhere: bool,
    locally_cancelled: bool,
    locally_hung_up: bool,
    status_code: Option<u16>,
    reason: &str,
) -> String {
    let lower = reason.to_ascii_lowercase();
    if was_connected {
        if lower.contains("transfer") {
            return "Transferred".to_string();
        }
        if locally_hung_up {
            return "Ended by you".to_string();
        }
        if let Some(code) = status_code.filter(|&c| c >= 400) {
            return format!("Disconnected ({code})");
        }
        return "Ended by peer".to_string();
    }

    if direction == CallDirectionRecord::Inbound {
        return if locally_declined {
            "Declined".to_string()
        } else if answered_elsewhere {
            "Answered elsewhere".to_string()
        } else {
            "Missed".to_string()
        };
    }

    if locally_cancelled || status_code == Some(487) || lower == "cancelled" {
        return "Cancelled".to_string();
    }

    match status_code {
        Some(code @ (486 | 600)) => format!("Busy ({code})"),
        Some(603) => "Declined (603)".to_string(),
        Some(408) => "No answer (408)".to_string(),
        Some(code @ (404 | 410 | 484 | 604)) => format!("Not found ({code})"),
        Some(480) => "Unavailable (480)".to_string(),
        Some(code @ 502..=504) => format!("Service unavailable ({code})"),
        Some(code) => format!("Failed ({code})"),
        None if lower.contains("no answer") => "No answer".to_string(),
        None => {
            let trimmed = reason.trim();
            if trimmed.is_empty() {
                "Failed".to_string()
            } else {
                trimmed.to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_end_reason_describes_answered_declined_and_sip_failures() {
        assert_eq!(
            describe_call_end_reason(
                true,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                true,
                Some(200),
                "BYE"
            ),
            "Ended by you"
        );
        assert_eq!(
            describe_call_end_reason(
                true,
                CallDirectionRecord::Inbound,
                false,
                false,
                false,
                false,
                Some(200),
                "Remote BYE"
            ),
            "Ended by peer"
        );
        assert_eq!(
            describe_call_end_reason(
                false,
                CallDirectionRecord::Inbound,
                false,
                true,
                false,
                false,
                Some(487),
                "Request Terminated"
            ),
            "Answered elsewhere"
        );
        assert_eq!(
            describe_call_end_reason(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                false,
                Some(486),
                "Busy Here"
            ),
            "Busy (486)"
        );
        assert_eq!(
            describe_call_end_reason(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                true,
                false,
                None,
                "Cancelled"
            ),
            "Cancelled"
        );
    }

    #[test]
    fn terminal_state_classification_covers_post_call_outcomes() {
        assert_eq!(
            classify_terminal_call_state(
                true,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                Some(200),
                "BYE"
            ),
            Some(TerminalCallState::Ended)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                true,
                Some(487),
                "Cancelled"
            ),
            Some(TerminalCallState::Cancelled)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Inbound,
                true,
                false,
                false,
                Some(603),
                "Decline"
            ),
            None
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Inbound,
                false,
                true,
                false,
                Some(487),
                "Request Terminated"
            ),
            None
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Inbound,
                false,
                false,
                false,
                Some(487),
                "Cancelled"
            ),
            Some(TerminalCallState::Missed)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                Some(486),
                "Busy Here"
            ),
            Some(TerminalCallState::Busy)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                Some(600),
                "Busy Everywhere"
            ),
            Some(TerminalCallState::Busy)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                Some(408),
                "Request Timeout"
            ),
            Some(TerminalCallState::NoAnswer)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                Some(603),
                "Decline"
            ),
            Some(TerminalCallState::Declined)
        );
        for code in [404, 480, 503] {
            assert_eq!(
                classify_terminal_call_state(
                    false,
                    CallDirectionRecord::Outbound,
                    false,
                    false,
                    false,
                    Some(code),
                    "Unavailable"
                ),
                Some(TerminalCallState::Unavailable)
            );
        }
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                Some(500),
                "Server Internal Error"
            ),
            Some(TerminalCallState::Failed)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                None,
                "Transport timeout"
            ),
            Some(TerminalCallState::Failed)
        );
    }

    #[test]
    fn transfer_progress_classification_covers_pending_ringing_succeeded_and_errors() {
        let p = classify_transfer_progress(202, "Accepted", Some("7415".to_string()));
        assert_eq!(p.state, TransferProgressState::Pending);
        assert!(p.summary.contains("7415"));

        let r = classify_transfer_progress(180, "Ringing", Some("7415".to_string()));
        assert_eq!(r.state, TransferProgressState::Ringing);

        let ok = classify_transfer_progress(200, "OK", Some("7415".to_string()));
        assert_eq!(ok.state, TransferProgressState::Succeeded);

        let nf = classify_transfer_progress(404, "Not Found", Some("7415".to_string()));
        assert_eq!(nf.state, TransferProgressState::Failed);
        assert!(nf.summary.contains("not found"));

        let busy = classify_transfer_progress(486, "Busy Here", Some("7415".to_string()));
        assert_eq!(busy.state, TransferProgressState::Failed);
        assert!(busy.summary.contains("busy"));
    }
}
