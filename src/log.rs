//! Minimal file logger.
//!
//! Warp Station starts the companion without a visible console, so stderr is
//! usually invisible. A small append-only log next to the settings makes
//! startup and hook failures diagnosable without a logging framework.
//!
//! It deliberately lives beside the settings in `~/.warp/snapit/` rather than
//! the family's shared `~/.warp/logs/`: this app links none of the `warpui-kit-*`
//! crates, so it has no `warpui_kit_platform::logging` and keeps one plain file
//! instead of pulling the tracing stack in for a handful of lines.
//!
//! The file is capped at [`MAX_LOG_BYTES`]: crossing it renames the file to
//! `snapit.log.1` (replacing the previous one) before the next line is
//! appended, so a long-running session cannot grow it without bound.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Rotate once the file reaches this size. A few MB is months of drags: each
/// drag, hover change and drop writes one short line.
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;

static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn line(message: &str) {
    #[cfg(debug_assertions)]
    eprintln!("warp-snapit: {message}");

    let path = crate::settings::snapit_root().join("snapit.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    // A panic writes through this function, and the mutex is only ever held
    // for one `writeln!`: a poisoned lock must not turn the panic path into a
    // second panic. Recover the guard instead of unwrapping.
    let _guard = LOG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    append(&path, message);
}

fn append(path: &Path, message: &str) {
    rotate_if_needed(path, MAX_LOG_BYTES);

    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        // A write failure is not reported: this is the fallback diagnostic and
        // has nowhere better to go than the line it is writing.
        let _ = writeln!(file, "[{secs}] {message}");
    }
}

/// Renames `path` to `<name>.1` once it has reached `limit` bytes. A missing
/// file or a failed rename is ignored: the next append still works, the cap is
/// just enforced at the next attempt.
fn rotate_if_needed(path: &Path, limit: u64) {
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    if metadata.len() < limit {
        return;
    }

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "snapit.log".into());
    let rotated = path.with_file_name(format!("{file_name}.1"));
    let _ = std::fs::rename(path, rotated);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "snapit-log-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("snapit.log")
    }

    #[test]
    fn appends_one_line_per_call() {
        let path = scratch("append");
        append(&path, "first");
        append(&path, "second");

        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.lines().all(|line| line.starts_with('[')), "{text}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn crossing_the_cap_keeps_one_rotated_file() {
        let path = scratch("rotate");
        // a cap below one line's length: the second line rotates first
        append(&path, "first");
        rotate_if_needed(&path, 1);
        assert!(path.with_file_name("snapit.log.1").is_file(), "rotated");
        assert!(!path.exists(), "rotation moves the file, not copies it");

        append(&path, "second");
        // a second rotation replaces `.1` instead of growing a chain
        rotate_if_needed(&path, 1);
        append(&path, "third");
        let rotated = std::fs::read_to_string(path.with_file_name("snapit.log.1")).unwrap();
        assert!(rotated.contains("second"), "{rotated}");
        assert!(
            !rotated.contains("first"),
            "`first` was replaced: {rotated}"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("third"), "{text}");

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_missing_file_is_not_rotated() {
        let path = scratch("missing");
        rotate_if_needed(&path, 0);
        assert!(!path.with_file_name("snapit.log.1").exists());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
