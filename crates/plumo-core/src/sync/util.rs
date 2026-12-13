//! Helpers shared by the sync engine, the backends, key management and pairing.

use std::{
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use rand::{RngCore, rngs::OsRng};
use sha2::{Digest, Sha256};

use crate::crypto::hex_encode;

pub(crate) fn now_ms() -> u64 {
    system_time_ms(SystemTime::now()).unwrap_or(0)
}

pub(crate) fn now_secs() -> u64 {
    now_ms() / 1000
}

pub(crate) fn system_time_ms(t: SystemTime) -> Option<u64> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

pub(crate) fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buf);
    hex_encode(&buf)
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&Sha256::digest(data))
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant).
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `(year, month, day)` of a day count since 1970-01-01.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe + era * 400;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `YYYYMMDD-HHMMSS` (UTC) of a Unix millisecond timestamp.
pub(crate) fn compact_utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (y, mo, d) = civil_from_days((secs / 86_400) as i64);
    let sod = secs % 86_400;
    format!(
        "{y:04}{mo:02}{d:02}-{:02}{:02}{:02}",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

/// Inverse of [`compact_utc`].
pub(crate) fn parse_compact_utc(s: &str) -> Option<u64> {
    let (date, time) = s.split_once('-')?;
    if date.len() != 8 || time.len() != 6 || !s.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return None;
    }
    let num = |r: std::ops::Range<usize>, src: &str| src[r].parse::<u32>().ok();
    let (y, m, d) = (num(0..4, date)?, num(4..6, date)?, num(6..8, date)?);
    let (h, mi, sec) = (num(0..2, time)?, num(2..4, time)?, num(4..6, time)?);
    let days = u64::try_from(days_from_civil(i64::from(y), m, d)).ok()?;
    Some((days * 86_400 + u64::from(h * 3600 + mi * 60 + sec)) * 1000)
}

/// One path segment that every platform can store and that cannot escape
/// its parent: no `.`/`..`, separators, drive colons, control or
/// Windows-reserved characters, trailing dots or spaces, or device names.
pub(crate) fn safe_segment(seg: &str) -> bool {
    if seg.is_empty() || seg == "." || seg == ".." || seg.len() > 255 || seg.ends_with(['.', ' ']) {
        return false;
    }
    if seg.chars().any(|c| {
        c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
    }) {
        return false;
    }
    let stem = seg
        .split('.')
        .next()
        .unwrap_or(seg)
        .trim_end()
        .to_ascii_uppercase();
    let numbered = stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.as_bytes()[3].is_ascii_digit();
    !(numbered
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ))
}

/// Device ids double as key segments, so they are restricted to `[A-Za-z0-9_-]`.
pub(crate) fn valid_device_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Writes through a temporary sibling and a rename, so readers never see a
/// half-written file.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}.plumo-sync-tmp", random_hex(4)));
    if fs::write(&tmp, data).is_ok() {
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    // Some synced folders (and very long names) refuse the temporary file.
    fs::write(path, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_round_trip() {
        for days in [-1, 0, 365, 11_016, 20_800, 30_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(civil_from_days(20_800), (2026, 12, 13));
        let ms = 1_797_141_901_000;
        assert_eq!(compact_utc(ms), "20261213-060501");
        assert_eq!(parse_compact_utc("20261213-060501"), Some(ms));
        assert_eq!(parse_compact_utc("2026121-060501"), None);
    }

    #[test]
    fn segment_rules() {
        assert!(safe_segment("笔记 1.md"));
        assert!(safe_segment(".plumo"));
        for bad in [
            "", ".", "..", "a:b", "a\\b", "x.", "x ", "CON", "com1.txt", "LPT9", "a*b",
        ] {
            assert!(!safe_segment(bad), "{bad}");
        }
        assert!(safe_segment("COM10") && safe_segment("CONSOLE.md"));
        assert!(valid_device_id("d-0a1b") && !valid_device_id("../x") && !valid_device_id(""));
    }
}
