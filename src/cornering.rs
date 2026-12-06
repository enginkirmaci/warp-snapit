//! Optional "don't round corners on new windows" feature
//! (`EnableAutomaticWindowCornering`).
//!
//! The WinEvent callback must return fast, so it only forwards the HWND to a
//! worker that waits 100 ms (windows often appear before their final size) and
//! then applies DWM's `DWMWCP_DONOTROUND`, deduplicating for 30 seconds like
//! the .NET `WindowEventService`.
//!
//! The queue between the two is bounded. A callback that is handed windows
//! faster than the worker drains them — one per show, and every window a
//! show/hide loop re-shows — must not grow the heap without bound, so a full
//! queue drops the *new* handle and counts it; the handle that was already
//! queued is as good as the one arriving now. The worker also keeps the wait
//! as a timestamp rather than a `thread::sleep` per item: a burst of handles
//! then coalesces into one wait, and the handles that arrived during it are
//! handled in the same pass.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_SHOW, OBJID_WINDOW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

use crate::log;
use crate::settings::{self, ExcludedApplication};
use crate::win32;

/// How many handles may wait between the callback and the worker. Showing 24
/// windows in one burst is far past anything a desktop produces (a session
/// start is the worst case), and the worker drains the queue every 100 ms.
const QUEUE_DEPTH: usize = 24;

/// How long a shown window is given to settle before its corners are touched:
/// windows often appear before their final size.
const SETTLE: Duration = Duration::from_millis(100);

/// The shortest gap between two "dropped N events" log lines.
const DROP_REPORT_INTERVAL: Duration = Duration::from_secs(5);

/// Handles the callback had to drop because the queue was full, for the log.
static DROPPED: AtomicU64 = AtomicU64::new(0);

static EVENT_SENDER: OnceLock<mpsc::SyncSender<isize>> = OnceLock::new();

pub struct Cornering {
    hook: HWINEVENTHOOK,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Cornering {
    pub fn start(excluded: Vec<ExcludedApplication>) -> Option<Self> {
        let (sender, receiver) = mpsc::sync_channel(QUEUE_DEPTH);
        if EVENT_SENDER.set(sender).is_err() {
            return None;
        }

        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("snapit-cornering".into())
            .spawn(move || worker(receiver, thread_stop, excluded))
            .ok()?;

        // SAFETY: `win_event_proc` is a static fn that lives for the whole
        // process, and the hook is unhooked in Drop on this thread.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };

        if hook.0.is_null() {
            log::line("SetWinEventHook failed; window cornering disabled");
            stop.store(true, Ordering::Release);
            wake_worker();
            let _ = thread.join();
            return None;
        }

        log::line("window cornering monitoring started");
        Some(Self {
            hook,
            stop,
            thread: Some(thread),
        })
    }
}

/// Tells the worker to look at `stop` / drain. `try_send`: the worker may be
/// mid-item on shutdown, and this must not block the hook thread.
fn wake_worker() {
    if let Some(sender) = EVENT_SENDER.get() {
        let _ = sender.try_send(0);
    }
}

impl Drop for Cornering {
    fn drop(&mut self) {
        // SAFETY: `self.hook` is the hook SetWinEventHook returned, unhooked
        // exactly once here before the worker thread is joined.
        unsafe {
            let _ = UnhookWinEvent(self.hook);
        }
        self.stop.store(true, Ordering::Release);
        wake_worker();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// # Safety
///
/// Only installed via `SetWinEventHook` (WINEVENT_OUTOFCONTEXT): Windows calls
/// it on the thread that pumps the installing thread's message loop, with the
/// parameters owned by the OS for the duration of the call.
unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_OBJECT_SHOW || id_object != OBJID_WINDOW.0 || hwnd.0.is_null() {
        return;
    }

    if let Some(sender) = EVENT_SENDER.get()
        && sender.try_send(hwnd.0 as isize).is_err()
    {
        // Full queue: dropping the newest handle is right. It is one more
        // window to de-round, and the worker is already behind; blocking here
        // would stall the message loop that dispatches every later event.
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

fn worker(
    receiver: mpsc::Receiver<isize>,
    stop: Arc<AtomicBool>,
    excluded: Vec<ExcludedApplication>,
) {
    let mut seen: HashMap<isize, Instant> = HashMap::new();
    // The handle waiting out the settle delay, if any. One slot, so a burst
    // does not stack sleeps: the newest handle replaces it.
    let mut pending: Option<isize> = None;
    let mut settle_at: Option<Instant> = None;
    let mut reported_drops = 0u64;
    let mut last_drop_report = Instant::now();

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }

        // Wait for the next handle, or only until the settle delay expires.
        let now = Instant::now();
        let timeout = match settle_at {
            Some(at) if at > now => at - now,
            Some(_) => Duration::from_millis(0),
            None => Duration::from_millis(250),
        };

        match receiver.recv_timeout(timeout) {
            Ok(raw) => {
                // A zero handle is the wake-up sentinel used during shutdown.
                if raw != 0 {
                    if pending.is_some() {
                        // The previous handle has not settled yet: keep the
                        // newest, drop the stale one rather than queue a
                        // second sleep behind it.
                        DROPPED.fetch_add(1, Ordering::Relaxed);
                    }
                    pending = Some(raw);
                    // Never push the deadline out: a window that keeps showing
                    // must not starve the ones already waiting behind it, so
                    // the burst is handled at the first deadline with the
                    // newest handle in the slot.
                    settle_at.get_or_insert_with(|| Instant::now() + SETTLE);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // Report a run of drops at most once every few seconds: the log is a
        // field diagnostic, and a sustained overload would otherwise write a
        // line per window shown.
        let dropped = DROPPED.load(Ordering::Relaxed);
        if dropped != reported_drops && last_drop_report.elapsed() >= DROP_REPORT_INTERVAL {
            log::line(&format!(
                "window cornering dropped {dropped} event(s); the worker is behind"
            ));
            reported_drops = dropped;
            last_drop_report = Instant::now();
        }

        let Some(raw) = pending else {
            continue;
        };
        if settle_at.is_some_and(|at| at > Instant::now()) {
            continue;
        }
        pending = None;
        settle_at = None;

        let now = Instant::now();
        seen.retain(|_, seen_at| now.duration_since(*seen_at) < Duration::from_secs(30));
        if seen.contains_key(&raw) {
            continue;
        }
        seen.insert(raw, now);

        let hwnd = HWND(raw as *mut c_void);
        if !win32::is_window(hwnd) || !win32::is_window_visible(hwnd) {
            continue;
        }

        let title = win32::window_text(hwnd);
        if title.trim().is_empty() || title == "Program Manager" {
            continue;
        }

        if settings::is_excluded(&excluded, &title) {
            continue;
        }

        if win32::window_rect(hwnd).is_none_or(|rect| rect.is_empty()) {
            continue;
        }

        win32::set_no_round_corners(hwnd);
    }
}
