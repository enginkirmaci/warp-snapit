//! Process startup: DPI awareness, single instance, window classes, hooks and
//! the message loop.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, HWND, LPARAM,
    SetLastError, WPARAM,
};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GWLP_USERDATA, GetWindowLongPtrW, PostMessageW, SetProcessDPIAware,
    SetWindowLongPtrW, UnregisterClassW, WM_DPICHANGED,
};
use windows::core::{BOOL, w};

use crate::cli::Cli;
use crate::engine::{self, Engine};
use crate::hooks::{Runtime, WM_APP_DISPLAY_CHANGED, WM_APP_SHUTDOWN};
use crate::log;
use crate::parent_watch;
use crate::settings::Config;
use crate::win32;
use crate::zones::MonitorZones;

static ENGINE_WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Keeps the named mutex alive for the lifetime of the process. The name is
/// the single-instance key: a second launch exits quietly instead of
/// installing a second set of global hooks.
struct InstanceGuard(HANDLE);

impl InstanceGuard {
    fn acquire() -> Result<Option<Self>> {
        // CreateMutexW only sets the last error when the name already exists;
        // clear it first so a stale value cannot look like a second instance.
        // SAFETY: SetLastError only writes the thread's last-error slot.
        unsafe {
            SetLastError(ERROR_SUCCESS);
        }
        // SAFETY: no security descriptor, and `w!` is a NUL-terminated static
        // name; the returned handle is owned below.
        let handle = unsafe { CreateMutexW(None, false, w!("Local\\DevTools.SnapIt.Rust")) }
            .context("create the SnapIt instance mutex")?;

        // SAFETY: reads the last error set by the CreateMutexW above, with no
        // intervening Win32 call.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: `handle` is the mutex handle returned above, closed
            // exactly once on this early-exit path.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }

        Ok(Some(Self(handle)))
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // SAFETY: the handle was created in acquire, stored exclusively in
        // this newtype, and Drop runs exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn run(cli: Cli) -> Result<()> {
    enable_dpi_awareness();

    // The guard is taken before anything reads or writes the shared tree, so
    // two launchers racing on a first start cannot both adopt, seed and import
    // the same files. `CreateMutexW` only opens a handle (it does not block),
    // so acquiring it early costs nothing.
    let instance = InstanceGuard::acquire()?;

    if cli.dump_zones {
        // Read-only on purpose: `Config::load` adopts the pre-suite folder,
        // seeds missing files and rewrites / retires the old ones, so a
        // diagnostic run would change the state it is meant to describe. A
        // running engine is fine: the guard above reports `None` and the dump
        // still prints, which is when the layout question usually comes up.
        let config = Config::load_read_only();
        dump_zones(&config);
        return Ok(());
    }

    // A failed settings read is reported by `settings::load_settings` itself
    // (one named line each) and by the `--dump-zones` output above. No
    // `MessageBoxW` here: it is safe before the message loop, but Warp Station
    // starts this process with `CREATE_NO_WINDOW` at login, so the box would
    // block snapping behind a dialog nobody asked for on every boot.
    let Some(_instance) = instance else {
        log::line("another snapit instance is already running");
        return Ok(());
    };

    let config = Config::load();

    let runtime = Runtime::new(config.settings.clone());

    let engine_class = w!("SnapItRustEngine");
    win32::register_class(engine_class, Some(engine::window_proc))
        .context("register the SnapIt engine window class")?;
    win32::register_class(w!("SnapItRustOverlay"), Some(overlay_proc))
        .context("register the SnapIt overlay window class")?;

    let engine_window = win32::create_message_window(engine_class)?;
    ENGINE_WINDOW.store(engine_window.0 as isize, Ordering::Release);

    let mut engine = match Engine::new(engine_window, config, Arc::clone(&runtime)) {
        Ok(engine) => Box::new(engine),
        Err(error) => {
            ENGINE_WINDOW.store(0, Ordering::Release);
            win32::destroy_window(engine_window);
            return Err(error);
        }
    };

    runtime.set_engine(engine_window);

    // Publish the engine pointer before installing hooks so an event that
    // arrives immediately is not dispatched to DefWindowProc.
    let engine_ptr = engine.as_mut() as *mut Engine;
    // SAFETY: the window was just created on this thread and the pointer stays
    // valid until it is cleared or reclaimed below.
    unsafe {
        SetWindowLongPtrW(engine_window, GWLP_USERDATA, engine_ptr as isize);
    }

    // Watch the parent only once the window can process WM_APP_SHUTDOWN, so a
    // parent that exits during startup cannot leave an orphaned companion.
    if let Some(pid) = cli.parent
        && let Err(reason) = parent_watch::watch(pid, engine_window)
    {
        // Name the real failure: "not found" is only one of the three ways the
        // watcher declines, and reporting an access-denied handle as a missing
        // process sends the owner looking for the wrong problem.
        log::line(&format!("cannot watch parent process {pid}: {reason}"));
        // SAFETY: the window exists and is not pumped yet; clearing the engine
        // pointer before the box is dropped below keeps any message from
        // reaching freed memory.
        unsafe {
            SetWindowLongPtrW(engine_window, GWLP_USERDATA, 0);
        }
        drop(engine);
        ENGINE_WINDOW.store(0, Ordering::Release);
        win32::destroy_window(engine_window);
        return Ok(());
    }

    if let Err(error) = engine.start_hooks() {
        // SAFETY: the window exists and is not pumped yet; clearing the engine
        // pointer before the box is dropped below keeps any message from
        // reaching freed memory.
        unsafe {
            SetWindowLongPtrW(engine_window, GWLP_USERDATA, 0);
        }
        drop(engine);
        ENGINE_WINDOW.store(0, Ordering::Release);
        win32::destroy_window(engine_window);
        return Err(error);
    }

    // SAFETY: console_ctrl stays registered until it is removed after the
    // message loop ends, and it only touches the atomic and PostMessageW.
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(console_ctrl), true);
    }

    // The engine pointer is already stored in GWLP_USERDATA; keep ownership
    // raw until the message loop ends and we reclaim it below.
    let _ = Box::into_raw(engine);

    log::line("snapit started");
    win32::message_loop();

    // SAFETY: the message loop has ended, so no window_proc can run anymore;
    // this block removes the ctrl handler, reclaims the raw engine box and
    // tears the window/classes down in the reverse of the setup order.
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(console_ctrl), false);

        let stored = GetWindowLongPtrW(engine_window, GWLP_USERDATA) as *mut Engine;
        SetWindowLongPtrW(engine_window, GWLP_USERDATA, 0);
        if !stored.is_null() {
            drop(Box::from_raw(stored));
        }

        // Clear the published handle *before* the window is destroyed, not
        // after: `console_ctrl` and the parent watcher post to whatever value
        // is in here, and a pointer published during the gap would target a
        // handle Windows has already handed to another window.
        ENGINE_WINDOW.store(0, Ordering::Release);
        win32::destroy_window(engine_window);
        if let Ok(module) = win32::module_handle() {
            let _ = UnregisterClassW(engine_class, Some(module));
            let _ = UnregisterClassW(w!("SnapItRustOverlay"), Some(module));
        }
    }

    log::line("snapit stopped");
    Ok(())
}

fn enable_dpi_awareness() {
    // SAFETY: both calls only set this process's DPI awareness mode; the
    // context constant is the documented pseudo-handle.
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_err() {
            let _ = SetProcessDPIAware();
        }
    }
}

/// # Safety
///
/// Only registered as the `WNDPROC` of the overlay window class: Windows owns
/// the parameter values for the duration of the call and they are not valid
/// outside it.
unsafe extern "system" fn overlay_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    if message == WM_DPICHANGED {
        // An overlay paints into a DIB sized for the DPI it was built at, and
        // `MonitorZones` bakes that scale into the split bands, the padding and
        // the layout lines: a scale change needs the overlay rebuilt, not
        // resized. The engine owns that rebuild, and this window proc has no
        // engine pointer, so post the engine a message rather than reaching
        // into window state from here — the post is also what keeps the engine
        // from destroying this window inside its own wndproc.
        let raw = ENGINE_WINDOW.load(Ordering::Acquire);
        if raw != 0 {
            // SAFETY: `raw` is the engine window handle published by run();
            // posting to it is safe whether or not the window still exists,
            // and the message carries no pointers.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut c_void)),
                    WM_APP_DISPLAY_CHANGED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        // Skip the default handling: it adopts the suggested rectangle from
        // lparam, and the rebuild replaces this window with one sized to the
        // new work area, so that resize would only flicker the old DIB.
        return windows::Win32::Foundation::LRESULT(0);
    }

    // SAFETY: the parameters are the ones the OS passed to this wndproc.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// # Safety
///
/// Only registered via `SetConsoleCtrlHandler`: Windows calls it on its own
/// handler thread with `_ctrl_type` owned by the OS, at any point in `run`,
/// which the atomic read + PostMessageW body tolerates.
unsafe extern "system" fn console_ctrl(_ctrl_type: u32) -> BOOL {
    let raw = ENGINE_WINDOW.load(Ordering::Acquire);
    if raw == 0 {
        return BOOL(0);
    }

    // SAFETY: `raw` is the engine window handle published by run(); posting
    // to it is safe whether or not the window still exists.
    let posted = unsafe {
        PostMessageW(
            Some(HWND(raw as *mut c_void)),
            WM_APP_SHUTDOWN,
            WPARAM(0),
            LPARAM(0),
        )
    };

    if posted.is_ok() { BOOL(1) } else { BOOL(0) }
}

fn dump_zones(config: &Config) {
    // The log line is invisible to the owner Warp Station launched
    // (`CREATE_NO_WINDOW`), and this app has no window or toast to put a
    // warning in; the terminal is the surface the CLI exists for. Print the
    // collection failures above the layout they changed the meaning of.
    for problem in &config.problems {
        println!("settings: {problem}");
    }

    let monitors = win32::monitors();
    if monitors.is_empty() {
        println!("No monitors found.");
        return;
    }

    for monitor in monitors {
        let keys = monitor.keys();
        let primary = if monitor.primary { " (primary)" } else { "" };
        println!(
            "{}{}: bounds {}x{} at ({}, {}), work area {}x{} at ({}, {}), dpi {}",
            monitor.device,
            primary,
            monitor.bounds.width(),
            monitor.bounds.height(),
            monitor.bounds.left,
            monitor.bounds.top,
            monitor.work.width(),
            monitor.work.height(),
            monitor.work.left,
            monitor.work.top,
            monitor.dpi,
        );

        if !monitor.device_path.is_empty() {
            println!("  interface: {}", monitor.device_path);
        }

        if config.is_deactivated(&keys) {
            println!("  deactivated");
            continue;
        }

        let layout = config.layout_for(&keys);
        match layout {
            Some(layout) => println!("  layout: {} ({})", layout.name, layout.guid),
            None => println!("  layout: none (full screen)"),
        }

        let zones = MonitorZones::build_scaled(
            monitor.work.width(),
            monitor.work.height(),
            layout,
            monitor.dpi as f32 / 96.0,
        );
        for (index, area) in zones.areas.iter().enumerate() {
            println!(
                "  area {index}: {}x{} at ({}, {})",
                area.width(),
                area.height(),
                area.left,
                area.top,
            );
        }
        for (index, overlay) in zones.overlays.iter().enumerate() {
            println!(
                "  overlay {index}: full {}x{} at ({}, {}), mini {}x{} at ({}, {})",
                overlay.full.width(),
                overlay.full.height(),
                overlay.full.left,
                overlay.full.top,
                overlay.mini.width(),
                overlay.mini.height(),
                overlay.mini.left,
                overlay.mini.top,
            );
        }
    }
}
