//! Minimal daily file logger.
//!
//! Warp Station starts the companion without a visible console, so stderr is
//! usually invisible. A small append-only log next to the settings makes
//! startup and hook failures diagnosable without a logging framework.
//!
//! It deliberately lives beside the settings in `~/.warp/snapit/` rather than
//! the family's shared `~/.warp/logs/`: this app links none of the `warpui-kit-*`
//! crates, so it has no `warpui_kit_platform::logging` and keeps a plain file
//! instead of pulling the tracing stack in for a handful of lines.
//!
//! The live file stays `snapit.log`; the first line of a new UTC day moves the
//! previous file to `snapit-YYYYMMDD.log`. Daily archives and the legacy
//! size-rotated `snapit.log.1` older than 30 days are removed, so the folder
//! keeps the last 30 days of diagnostics.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Days of daily logs kept in the app folder.
const RETENTION_DAYS: i64 = 30;
const SECONDS_PER_DAY: u64 = 24 * 60 * 60;
const RETENTION_SECS: u64 = RETENTION_DAYS as u64 * SECONDS_PER_DAY;
const LEGACY_ROTATED: &str = "snapit.log.1";

static LOG_LOCK: Mutex<()> = Mutex::new(());
static LAST_PRUNE_DAY: AtomicI64 = AtomicI64::new(i64::MIN);

pub fn line(message: &str) {
    #[cfg(debug_assertions)]
    eprintln!("warp-snapit: {message}");

    // A panic writes through this function, and the mutex is only ever held
    // for one log call: a poisoned lock must not turn the panic path into a
    // second panic. Recover the guard instead of unwrapping.
    let _guard = LOG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = crate::settings::snapit_root();
    let now_secs = unix_seconds();
    let today = day_number(now_secs);

    // Rotate and prune once a day (or on first use this process) rather than
    // scanning the folder for every drag and hover line.
    if LAST_PRUNE_DAY.swap(today, Ordering::Relaxed) != today {
        rotate_for_day(&dir, now_secs);
        prune_expired(&dir, now_secs);
    }
    append_live(&dir, message, now_secs);
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn day_number(secs: u64) -> i64 {
    (secs / SECONDS_PER_DAY) as i64
}

/// Appends one timestamped line to `snapit.log`, creating the folder if needed.
fn append_live(dir: &Path, message: &str, now_secs: u64) {
    let path = dir.join("snapit.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        // A write failure is not reported: this is the fallback diagnostic and
        // has nowhere better to go than the line it is writing.
        let _ = writeln!(file, "[{now_secs}] {message}");
    }
}

/// Moves a live file last written on an earlier UTC day to
/// `snapit-YYYYMMDD.log` (replacing a same-day archive if one exists).
fn rotate_for_day(dir: &Path, now_secs: u64) {
    let live = dir.join("snapit.log");
    let Ok(modified) = std::fs::metadata(&live).and_then(|metadata| metadata.modified()) else {
        return;
    };
    let modified_secs = modified
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    if day_number(modified_secs) >= day_number(now_secs) {
        return;
    }

    let (year, month, day) = utc_date(modified_secs);
    let archive = dir.join(format!("snapit-{year:04}{month:02}{day:02}.log"));
    if archive.exists() {
        let _ = std::fs::remove_file(&archive);
    }
    let _ = std::fs::rename(live, archive);
}

/// Removes daily archives chosen by their UTC date and the legacy `.1` file by
/// its last write, both older than 30 days. The live `snapit.log` is never
/// pruned here.
fn prune_expired(dir: &Path, now_secs: u64) {
    let today = day_number(now_secs);
    let cutoff = now_secs.saturating_sub(RETENTION_SECS);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(day) = archive_day(name) {
            if today.saturating_sub(day) >= RETENTION_DAYS {
                let _ = std::fs::remove_file(entry.path());
            }
            continue;
        }
        if name != LEGACY_ROTATED {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|metadata| metadata.modified()) else {
            continue;
        };
        let modified_secs = modified
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        if modified_secs < cutoff {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn archive_day(name: &str) -> Option<i64> {
    let bytes = name
        .strip_prefix("snapit-")
        .and_then(|rest| rest.strip_suffix(".log"))?
        .as_bytes();
    if bytes.len() != 8 {
        return None;
    }
    days_from_civil(
        digits(&bytes[..4])?,
        digits(&bytes[4..6])? as u32,
        digits(&bytes[6..])? as u32,
    )
}

fn digits(bytes: &[u8]) -> Option<i64> {
    if !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(
        bytes
            .iter()
            .fold(0_i64, |value, byte| value * 10 + i64::from(byte - b'0')),
    )
}

/// Days since 1970-01-01 for a valid calendar date, else None.
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days: [u32; 12] = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day > month_days[(month - 1) as usize] {
        return None;
    }
    let abbreviated_year = if month <= 2 { year - 1 } else { year };
    let era = if abbreviated_year >= 0 {
        abbreviated_year
    } else {
        abbreviated_year - 399
    } / 400;
    let year_of_era = abbreviated_year - era * 400;
    let month_offset: i64 = if month > 2 {
        i64::from(month - 3)
    } else {
        i64::from(month + 9)
    };
    let day_of_year = (153 * month_offset + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

/// UTC calendar date for epoch seconds: the archive name's `YYYYMMDD` source.
fn utc_date(secs: u64) -> (i64, u32, u32) {
    let days = (secs / SECONDS_PER_DAY) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (year + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const DAY_2026_12_22: u64 = 1_797_897_600;
    const DAY_2026_12_23: u64 = 1_797_984_000;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "snapit-log-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn set_mtime(path: &Path, secs: u64) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open log")
            .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .expect("set log mtime");
    }

    /// One log call at a simulated time, with the file mtime matching it.
    fn write_at(dir: &Path, message: &str, now_secs: u64) {
        rotate_for_day(dir, now_secs);
        prune_expired(dir, now_secs);
        append_live(dir, message, now_secs);
        set_mtime(&dir.join("snapit.log"), now_secs);
    }

    fn write_raw(dir: &Path, name: &str, contents: &str, modified: u64) {
        let path = dir.join(name);
        std::fs::write(&path, contents).unwrap();
        set_mtime(&path, modified);
    }

    #[test]
    fn appends_one_line_per_call() {
        let dir = scratch("append");
        write_at(&dir, "first", DAY_2026_12_23);
        write_at(&dir, "second", DAY_2026_12_23 + 60);

        let text = std::fs::read_to_string(dir.join("snapit.log")).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.lines().all(|line| line.starts_with('[')), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_new_day_archives_the_previous_live_file() {
        let dir = scratch("rollover");
        write_at(&dir, "first", DAY_2026_12_22 + 3600);
        write_at(&dir, "second", DAY_2026_12_23 + 60);

        let live = std::fs::read_to_string(dir.join("snapit.log")).unwrap();
        assert!(live.contains("second"), "{live}");
        assert!(!live.contains("first"), "{live}");

        let archive = dir.join("snapit-20261222.log");
        let archived = std::fs::read_to_string(&archive).unwrap();
        assert!(archived.contains("first"), "{archived}");
        assert!(!archived.contains("second"), "{archived}");

        // Another line on the same day keeps using the live file.
        write_at(&dir, "third", DAY_2026_12_23 + 120);
        assert!(std::fs::read_to_string(&archive).unwrap().contains("first"));
        assert!(
            std::fs::read_to_string(dir.join("snapit.log"))
                .unwrap()
                .contains("third")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn logs_older_than_thirty_days_are_pruned() {
        let dir = scratch("prune");
        let now = DAY_2026_12_23 + 12 * 3600;
        let expired = now - 31 * SECONDS_PER_DAY;
        write_raw(&dir, "snapit-20261120.log", "expired", now);
        write_raw(&dir, "snapit-20261123.log", "thirty-days", now);
        write_raw(&dir, "snapit-20261124.log", "recent", now);
        write_raw(&dir, "snapit-20260230.log", "invalid", now);
        write_raw(&dir, "snapit.log.1", "legacy", expired);
        write_raw(&dir, "snapit.log", "live", now);
        write_raw(&dir, "snapit-notes.log", "keep", expired);
        write_raw(&dir, "other.log", "keep", expired);

        prune_expired(&dir, now);

        assert!(!dir.join("snapit-20261120.log").exists());
        assert!(
            !dir.join("snapit-20261123.log").exists(),
            "the thirtieth prior day is outside the last 30 days"
        );
        assert!(dir.join("snapit-20261124.log").exists());
        assert!(dir.join("snapit-20260230.log").exists());
        assert!(!dir.join("snapit.log.1").exists());
        assert!(
            dir.join("snapit.log").exists(),
            "the live file is rotated, not pruned"
        );
        assert!(dir.join("snapit-notes.log").exists());
        assert!(dir.join("other.log").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn date_formatting_matches_utc_calendar_days() {
        assert_eq!(utc_date(0), (1970, 1, 1));
        assert_eq!(utc_date(1_709_164_800), (2024, 2, 29));
        assert_eq!(utc_date(DAY_2026_12_23), (2026, 12, 23));
        assert_eq!(utc_date(DAY_2026_12_23 - 1), (2026, 12, 22));
        assert_eq!(days_from_civil(1970, 1, 1), Some(0));
        assert_eq!(
            days_from_civil(2026, 12, 23),
            Some(day_number(DAY_2026_12_23))
        );
        assert_eq!(
            days_from_civil(2024, 2, 29),
            Some(day_number(1_709_164_800))
        );
        assert_eq!(days_from_civil(2026, 2, 29), None);
        assert_eq!(
            archive_day("snapit-20261222.log"),
            Some(day_number(DAY_2026_12_22))
        );
        assert_eq!(archive_day("snapit-notes.log"), None);
    }
}
