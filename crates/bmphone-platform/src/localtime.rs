//! MODULE_CONTRACT: Safe RFC 8536 TZif (`/etc/localtime`) local timezone offset lookup and civil calendar date/time formatting (`LocalDateTime`, `format_call_timestamp_compact`, `format_call_timestamp_full`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; parses `/etc/localtime` once per process (`OnceLock`) with zero per-call syscalls; falls back cleanly to UTC (`+00:00`) if timezone data is absent or malformed.
//! SAFETY_AND_RT: Pure bounded slice parsing and integer calendar arithmetic (`O(log N)` binary search over transitions); zero `.unwrap()`/`.expect()` in production paths.

use std::fs;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy)]
struct TzTypeInfo {
    utoff_secs: i32,
    is_dst: bool,
}

#[derive(Debug, Clone)]
struct TzifZone {
    transitions: Vec<i64>,
    type_indices: Vec<u8>,
    types: Vec<TzTypeInfo>,
}

impl TzifZone {
    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 44 || &bytes[0..4] != b"TZif" {
            return None;
        }
        let version = bytes[4];
        let isutcnt1 = read_u32_be(bytes, 20)? as usize;
        let isstdcnt1 = read_u32_be(bytes, 24)? as usize;
        let leapcnt1 = read_u32_be(bytes, 28)? as usize;
        let timecnt1 = read_u32_be(bytes, 32)? as usize;
        let typecnt1 = read_u32_be(bytes, 36)? as usize;
        let charcnt1 = read_u32_be(bytes, 40)? as usize;

        let v1_data_len = timecnt1
            .checked_mul(5)?
            .checked_add(typecnt1.checked_mul(6)?)?
            .checked_add(charcnt1)?
            .checked_add(leapcnt1.checked_mul(8)?)?
            .checked_add(isstdcnt1)?
            .checked_add(isutcnt1)?;
        let v2_hdr = 44usize.checked_add(v1_data_len)?;

        if version >= b'2'
            && bytes.len() >= v2_hdr.saturating_add(44)
            && &bytes[v2_hdr..v2_hdr + 4] == b"TZif"
        {
            let timecnt = read_u32_be(bytes, v2_hdr + 32)? as usize;
            let typecnt = read_u32_be(bytes, v2_hdr + 36)? as usize;
            if typecnt == 0 || timecnt > 16_384 || typecnt > 512 {
                return None;
            }
            let data_off = v2_hdr + 44;
            let idx_off = data_off.checked_add(timecnt.checked_mul(8)?)?;
            let types_off = idx_off.checked_add(timecnt)?;
            let end_off = types_off.checked_add(typecnt.checked_mul(6)?)?;
            if bytes.len() < end_off {
                return None;
            }

            let mut transitions = Vec::with_capacity(timecnt);
            for i in 0..timecnt {
                transitions.push(read_i64_be(bytes, data_off + i * 8)?);
            }
            let type_indices = bytes[idx_off..types_off].to_vec();
            let mut types = Vec::with_capacity(typecnt);
            for i in 0..typecnt {
                let off = types_off + i * 6;
                let utoff_secs = read_i32_be(bytes, off)?;
                let is_dst = bytes[off + 4] != 0;
                types.push(TzTypeInfo { utoff_secs, is_dst });
            }
            return Some(Self {
                transitions,
                type_indices,
                types,
            });
        }

        if typecnt1 == 0 || timecnt1 > 16_384 || typecnt1 > 512 || bytes.len() < v2_hdr {
            return None;
        }
        let data_off = 44usize;
        let idx_off = data_off + timecnt1 * 4;
        let types_off = idx_off + timecnt1;
        let mut transitions = Vec::with_capacity(timecnt1);
        for i in 0..timecnt1 {
            transitions.push(i64::from(read_i32_be(bytes, data_off + i * 4)?));
        }
        let type_indices = bytes[idx_off..types_off].to_vec();
        let mut types = Vec::with_capacity(typecnt1);
        for i in 0..typecnt1 {
            let off = types_off + i * 6;
            let utoff_secs = read_i32_be(bytes, off)?;
            let is_dst = bytes[off + 4] != 0;
            types.push(TzTypeInfo { utoff_secs, is_dst });
        }
        Some(Self {
            transitions,
            type_indices,
            types,
        })
    }

    fn offset_seconds(&self, unix_secs: i64) -> i32 {
        let default_off = self
            .types
            .iter()
            .find(|t| !t.is_dst)
            .or_else(|| self.types.first())
            .map_or(0, |t| t.utoff_secs);
        if self.transitions.is_empty() {
            return default_off;
        }
        let trans_idx = match self.transitions.binary_search(&unix_secs) {
            Ok(exact) => exact,
            Err(0) => return default_off,
            Err(ins) => ins - 1,
        };
        let type_idx = self.type_indices.get(trans_idx).copied().unwrap_or(0) as usize;
        self.types
            .get(type_idx)
            .map_or(default_off, |t| t.utoff_secs)
    }
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_be(bytes: &[u8], off: usize) -> Option<i32> {
    let slice = bytes.get(off..off + 4)?;
    Some(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i64_be(bytes: &[u8], off: usize) -> Option<i64> {
    let slice = bytes.get(off..off + 8)?;
    Some(i64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn system_tz() -> Option<&'static TzifZone> {
    static TZ_CACHE: OnceLock<Option<TzifZone>> = OnceLock::new();
    TZ_CACHE
        .get_or_init(|| {
            let bytes = fs::read("/etc/localtime").ok()?;
            TzifZone::parse(&bytes)
        })
        .as_ref()
}

/// Decomposed civil calendar timestamp in the user's local system timezone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub local_days_since_epoch: i64,
}

impl LocalDateTime {
    /// Converts `epoch_ms` using the cached system `/etc/localtime` zone (or UTC fallback).
    pub fn from_epoch_ms(epoch_ms: u64) -> Self {
        let unix_secs = (epoch_ms / 1_000) as i64;
        let offset = system_tz().map_or(0, |tz| tz.offset_seconds(unix_secs));
        Self::from_unix_secs_with_offset(unix_secs, offset)
    }

    /// Pure deterministic conversion given an explicit UTC offset in seconds.
    pub fn from_unix_secs_with_offset(unix_secs: i64, utoff_secs: i32) -> Self {
        let local_secs = unix_secs.saturating_add(i64::from(utoff_secs));
        let days = local_secs.div_euclid(86_400);
        let rem = local_secs.rem_euclid(86_400);
        let hour = (rem / 3_600) as u8;
        let minute = ((rem % 3_600) / 60) as u8;
        let second = (rem % 60) as u8;

        // Howard Hinnant's exact civil_from_days proleptic Gregorian algorithm.
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u32;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = (if m <= 2 { y + 1 } else { y }) as i32;

        Self {
            year,
            month: m as u8,
            day: d as u8,
            hour,
            minute,
            second,
            local_days_since_epoch: days,
        }
    }
}

fn short_month_name(month: u8) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "Jan",
    }
}

/// Formats a call timestamp compactly for `Recents` rows (`Today, 16:24` / `Yesterday, 14:05` / `22 Nov, 16:24` / `22 Nov 2025, 16:24`).
pub fn format_call_timestamp_compact(epoch_ms: u64, now_epoch_ms: u64) -> String {
    let dt = LocalDateTime::from_epoch_ms(epoch_ms);
    let now = LocalDateTime::from_epoch_ms(now_epoch_ms);
    format_compact_pair(dt, now)
}

fn format_compact_pair(dt: LocalDateTime, now: LocalDateTime) -> String {
    if dt.local_days_since_epoch == now.local_days_since_epoch {
        format!("Today, {:02}:{:02}", dt.hour, dt.minute)
    } else if dt.local_days_since_epoch + 1 == now.local_days_since_epoch {
        format!("Yesterday, {:02}:{:02}", dt.hour, dt.minute)
    } else if dt.year == now.year {
        format!(
            "{:02} {}, {:02}:{:02}",
            dt.day,
            short_month_name(dt.month),
            dt.hour,
            dt.minute
        )
    } else {
        format!(
            "{:02} {} {}, {:02}:{:02}",
            dt.day,
            short_month_name(dt.month),
            dt.year,
            dt.hour,
            dt.minute
        )
    }
}

/// Formats a full ISO-like local timestamp (`YYYY-MM-DD HH:MM:SS`) for hover tooltips and exports.
pub fn format_call_timestamp_full(epoch_ms: u64) -> String {
    let dt = LocalDateTime::from_epoch_ms(epoch_ms);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_calendar_and_relative_labels_are_exact() {
        // 2026-11-22 15:24:08 UTC +01:00 -> 2026-11-22 16:24:08 local
        let now = LocalDateTime::from_unix_secs_with_offset(1_795_361_048, 3_600);
        assert_eq!(
            (now.year, now.month, now.day, now.hour, now.minute, now.second),
            (2026, 11, 22, 16, 24, 8)
        );

        let earlier_today = LocalDateTime::from_unix_secs_with_offset(1_795_361_048 - 7_200, 3_600);
        assert_eq!(format_compact_pair(earlier_today, now), "Today, 14:24");

        let yesterday = LocalDateTime::from_unix_secs_with_offset(1_795_361_048 - 86_400, 3_600);
        assert_eq!(format_compact_pair(yesterday, now), "Yesterday, 16:24");

        let earlier_year =
            LocalDateTime::from_unix_secs_with_offset(1_795_361_048 - 10 * 86_400, 3_600);
        assert_eq!(format_compact_pair(earlier_year, now), "12 Nov, 16:24");

        let prev_year =
            LocalDateTime::from_unix_secs_with_offset(1_795_361_048 - 400 * 86_400, 3_600);
        assert_eq!(format_compact_pair(prev_year, now), "18 Oct 2025, 16:24");
    }
}
