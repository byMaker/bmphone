//! MODULE_CONTRACT: Bounded in-memory application log ring buffer (`AppLogBuffer`) with automatic SIP/SRTP secret scrubbing.
//! INVARIANTS: Never stores or exports known secret values, `Authorization` / `Proxy-Authorization` headers, or SDES `inline:` key material; bounded to a fixed capacity so memory never grows unboundedly.
//! SAFETY_AND_RT: Lock-protected ring buffer for control-plane diagnostics (`Settings -> Logs`); never called from real-time `cpal` audio callbacks.

use std::collections::VecDeque;
use std::io::IsTerminal;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Parses a `BMPHONE_LOG`-style log threshold (`error`, `warn`, `info`, `off`), returning
/// `Some(Some(level))` for enabled thresholds, `Some(None)` for `"off"`, and `None` if unrecognized.
pub fn parse_env_log_level(raw: &str) -> Option<Option<LogLevel>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "quiet" | "0" => Some(None),
        "error" | "err" => Some(Some(LogLevel::Error)),
        "warn" | "warning" => Some(Some(LogLevel::Warn)),
        "info" | "debug" | "trace" | "1" | "true" => Some(Some(LogLevel::Info)),
        _ => None,
    }
}

/// Severity level for structured application log entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

/// Structured entry displayed in `Settings -> Logs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub epoch_ms: u64,
    pub level: LogLevel,
    pub category: String,
    pub message: String,
}

impl LogEntry {
    /// Formats a single compact line suitable for clipboard export in local wall-clock time.
    pub fn format_line(&self) -> String {
        let dt = crate::localtime::LocalDateTime::from_epoch_ms(self.epoch_ms);
        format!(
            "{:02}:{:02}:{:02} [{}] [{}] {}",
            dt.hour,
            dt.minute,
            dt.second,
            self.level.as_str(),
            self.category,
            self.message
        )
    }
}

struct LogBufferInner {
    entries: VecDeque<LogEntry>,
    capacity: usize,
    sensitive_tokens: Vec<String>,
    seq: u64,
    cached_snapshot: Option<(u64, LogLevel, Arc<[LogEntry]>)>,
    console_min_level: Option<LogLevel>,
}

/// Thread-safe, secret-redacting bounded log buffer backing `Settings -> Logs`.
pub struct AppLogBuffer {
    inner: Mutex<LogBufferInner>,
}

impl Default for AppLogBuffer {
    fn default() -> Self {
        Self::new(1_000)
    }
}

impl AppLogBuffer {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(16);
        Self {
            inner: Mutex::new(LogBufferInner {
                entries: VecDeque::with_capacity(cap.min(256)),
                capacity: cap,
                sensitive_tokens: Vec::new(),
                seq: 1,
                cached_snapshot: None,
                console_min_level: None,
            }),
        }
    }

    /// Enables or disables mirroring redacted entries at or above `min_level` to `stderr`.
    pub fn set_console_mirror(&self, min_level: Option<LogLevel>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.console_min_level = min_level;
    }

    /// Registers a secret string (e.g. a loaded SIP password) so any accidental occurrence is scrubbed before logging.
    pub fn register_secret_token(&self, secret: &str) {
        let trimmed = secret.trim();
        if trimmed.len() < 3 {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.sensitive_tokens.iter().any(|s| s == trimmed) {
            guard.sensitive_tokens.push(trimmed.to_string());
        }
    }

    pub fn push(&self, level: LogLevel, category: impl Into<String>, message: impl AsRef<str>) {
        let epoch_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.push_at(epoch_ms, level, category, message);
    }

    pub fn push_at(
        &self,
        epoch_ms: u64,
        level: LogLevel,
        category: impl Into<String>,
        message: impl AsRef<str>,
    ) {
        let mirror_entry = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let scrubbed = redact_sensitive_text(message.as_ref(), &guard.sensitive_tokens);
            if guard.entries.len() >= guard.capacity {
                guard.entries.pop_front();
            }
            let entry = LogEntry {
                epoch_ms,
                level,
                category: category.into(),
                message: scrubbed,
            };
            let should_mirror = guard.console_min_level.is_some_and(|min| level >= min);
            guard.entries.push_back(entry.clone());
            guard.seq = guard.seq.wrapping_add(1);
            guard.cached_snapshot = None;
            should_mirror.then_some(entry)
        };

        if let Some(entry) = mirror_entry {
            let use_color =
                std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
            if use_color {
                let dt = crate::localtime::LocalDateTime::from_epoch_ms(entry.epoch_ms);
                let lvl_col = match entry.level {
                    LogLevel::Info => "\x1b[32mINFO\x1b[0m",
                    LogLevel::Warn => "\x1b[33mWARN\x1b[0m",
                    LogLevel::Error => "\x1b[31;1mERROR\x1b[0m",
                };
                eprintln!(
                    "\x1b[2m{:02}:{:02}:{:02}\x1b[0m [{lvl_col}] \x1b[1m[{}]\x1b[0m {}",
                    dt.hour, dt.minute, dt.second, entry.category, entry.message
                );
            } else {
                eprintln!("{}", entry.format_line());
            }
        }
    }

    /// Returns a zero-copy cached `Arc` slice of entries at or above `min_level`.
    pub fn snapshot_arc(&self, min_level: LogLevel) -> Arc<[LogEntry]> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_seq, cached_lvl, ref cached_arc)) = guard.cached_snapshot {
            if cached_seq == guard.seq && cached_lvl == min_level {
                return Arc::clone(cached_arc);
            }
        }
        let filtered: Arc<[LogEntry]> = guard
            .entries
            .iter()
            .filter(|e| e.level >= min_level)
            .cloned()
            .collect::<Vec<_>>()
            .into();
        let cur_seq = guard.seq;
        guard.cached_snapshot = Some((cur_seq, min_level, Arc::clone(&filtered)));
        filtered
    }

    /// Returns a snapshot of entries at or above `min_level`.
    pub fn snapshot(&self, min_level: LogLevel) -> Vec<LogEntry> {
        self.snapshot_arc(min_level).to_vec()
    }

    /// Formats filtered entries as a newline-delimited string for `Copy Logs`.
    pub fn export_text(&self, min_level: LogLevel) -> String {
        self.snapshot_arc(min_level)
            .iter()
            .map(LogEntry::format_line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.clear();
        guard.seq = guard.seq.wrapping_add(1);
        guard.cached_snapshot = None;
    }
}

/// Scrubs registered secret tokens, SIP `Authorization` / `Proxy-Authorization` headers, and SDES `inline:` keys.
pub fn redact_sensitive_text(input: &str, known_secrets: &[String]) -> String {
    let mut current = input.to_string();
    for secret in known_secrets {
        if !secret.is_empty() && current.contains(secret) {
            current = current.replace(secret, "[REDACTED]");
        }
    }

    let mut out_lines = Vec::new();
    for line in current.split('\n') {
        let lower = line.trim_start().to_ascii_lowercase();
        if lower.starts_with("authorization:") || lower.starts_with("proxy-authorization:") {
            let header_name = line.split(':').next().unwrap_or("Authorization");
            out_lines.push(format!("{header_name}: [REDACTED]"));
            continue;
        }
        out_lines.push(redact_inline_sdes(line));
    }
    out_lines.join("\n")
}

fn redact_inline_sdes(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let Some(idx) = lower.find("inline:") else {
        return line.to_string();
    };
    let prefix = &line[..idx + "inline:".len()];
    let rest = &line[idx + "inline:".len()..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == ';' || c == '"' || c == '\r')
        .unwrap_or(rest.len());
    format!("{prefix}[REDACTED]{}", &rest[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_passwords_auth_headers_and_sdes_keys() {
        let buf = AppLogBuffer::new(32);
        buf.register_secret_token("secret1001");
        buf.push_at(
            1_000,
            LogLevel::Info,
            "SIP",
            "login using secret1001\nAuthorization: Digest username=\"1001\", response=\"abcd\"\na=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:d0RmdmcmVCspeEc3QGZiNWpVLFJhQX1cfHAwJSoj",
        );

        let exported = buf.export_text(LogLevel::Info);
        assert!(!exported.contains("secret1001"));
        assert!(!exported.contains("response=\"abcd\""));
        assert!(!exported.contains("d0RmdmcmVCspeEc3QGZiNWpVLFJhQX1cfHAwJSoj"));
        assert!(exported.contains("[REDACTED]"));

        let s1 = buf.snapshot_arc(LogLevel::Info);
        let s2 = buf.snapshot_arc(LogLevel::Info);
        assert!(Arc::ptr_eq(&s1, &s2));
        buf.push_at(2_000, LogLevel::Warn, "APP", "second");
        let s3 = buf.snapshot_arc(LogLevel::Info);
        assert!(!Arc::ptr_eq(&s1, &s3));
        assert_eq!(s3.len(), 2);
    }

    #[test]
    fn parses_console_log_levels_case_insensitively() {
        assert_eq!(parse_env_log_level("off"), Some(None));
        assert_eq!(parse_env_log_level("QUIET"), Some(None));
        assert_eq!(parse_env_log_level("error"), Some(Some(LogLevel::Error)));
        assert_eq!(parse_env_log_level("warn"), Some(Some(LogLevel::Warn)));
        assert_eq!(parse_env_log_level("INFO"), Some(Some(LogLevel::Info)));
        assert_eq!(parse_env_log_level("debug"), Some(Some(LogLevel::Info)));
        assert_eq!(parse_env_log_level("bogus"), None);
    }
}
