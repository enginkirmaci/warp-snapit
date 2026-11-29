//! Ties the companion's lifetime to Warp Station (`--parent <pid>`).

use std::ffi::c_void;
use std::fmt;
use std::thread;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::hooks::WM_APP_SHUTDOWN;

/// Why the parent could not be watched.
///
/// The two cases are not the same failure: a missing PID means Station is
/// already gone and exiting quietly is right, while an access-denied handle or
/// a thread that could not spawn is a real fault the log must name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// `OpenProcess` found no such process (it has already exited).
    NotFound,
    /// `OpenProcess` failed for another reason — most often access denied when
    /// the parent runs at a higher integrity level.
    OpenFailed(u32),
    /// The watcher thread could not be spawned.
    SpawnFailed,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("the process does not exist"),
            Self::OpenFailed(code) => write!(f, "OpenProcess failed with error {code}"),
            Self::SpawnFailed => f.write_str("the parent watcher thread could not be spawned"),
        }
    }
}

/// Watches `pid` on a background thread and posts a shutdown message to the
/// engine when it exits.
///
/// Returns the [`Reason`] when no watcher was installed, so the caller can log
/// the real failure instead of always claiming the parent is missing.
pub fn watch(pid: u32, engine: HWND) -> Result<(), Reason> {
    // SAFETY: SYNCHRONIZE is the only access right needed; the returned
    // handle is owned by the watcher thread, or closed below on spawn failure.
    let handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) => handle,
        Err(err) => {
            // `from_thread` maps the Win32 code into an HRESULT; the low 16
            // bits are that code again. A vanished process is the documented
            // "parent not found" case; anything else (access denied, an
            // invalid PID) is a different failure and is reported as such.
            let win32 = (err.code().0 as u32) & 0xFFFF;
            return Err(if win32 == ERROR_INVALID_PARAMETER.0 {
                Reason::NotFound
            } else {
                Reason::OpenFailed(win32)
            });
        }
    };

    let raw_engine = engine.0 as isize;
    let raw_handle = handle.0 as isize;
    let spawned = thread::Builder::new()
        .name("snapit-parent-watch".into())
        .spawn(move || {
            let handle = HANDLE(raw_handle as *mut c_void);
            // SAFETY: `handle` is owned by this thread alone and closed here;
            // the engine window may be gone, which only fails the post.
            unsafe {
                let _ = WaitForSingleObject(handle, INFINITE);
                let _ = PostMessageW(
                    Some(HWND(raw_engine as *mut c_void)),
                    WM_APP_SHUTDOWN,
                    WPARAM(0),
                    LPARAM(0),
                );
                let _ = CloseHandle(handle);
            }
        });

    if spawned.is_err() {
        // SAFETY: the watcher thread was not spawned, so this thread still
        // owns the handle and closes it here.
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Err(Reason::SpawnFailed);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The log line must distinguish the three outcomes: the review's finding
    /// was that "access denied" was reported as "not found".
    #[test]
    fn each_reason_names_its_own_failure() {
        assert_eq!(Reason::NotFound.to_string(), "the process does not exist");
        assert!(
            Reason::OpenFailed(5).to_string().contains("error 5"),
            "an access-denied code survives in the message"
        );
        assert!(
            Reason::SpawnFailed
                .to_string()
                .contains("could not be spawned")
        );
        assert_ne!(Reason::NotFound, Reason::OpenFailed(5));
    }
}
