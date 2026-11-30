# warp-snapit — agent instructions

Read [`../warp-suite/AGENTS.md`](../warp-suite/AGENTS.md) first. This file adds
only the app-specific facts. The user-facing description is in
[`README.md`](README.md).

## Shape

warp-snapit is a standalone Rust port of the .NET `Tools.SnapIt` companion.
It is **Windows-only**: the package, the binary and the directory are all
`warp-snapit`. It does not link GPUI or the `warpui-kit-*` crates.

The platform-neutral modules compile and test on Linux. The engine is gated:

```text
cli, config, geometry, log, render,
settings, zones                                 # every platform, unit-tested
app, cornering, engine, hooks, overlay,
parent_watch, win32                             # #[cfg(windows)]
```

`src/lib.rs` is the module list; `src/main.rs` parses the CLI and dispatches to
`warp_snapit::run` on Windows.

## CLI

```text
warp-snapit [--parent <PID>] [--dump-zones] [-h|--help] [-V|--version]
```

- `--parent <pid>` — exit when the given process exits; Warp Station uses it
  to tie the companion to its own lifetime.
- `--dump-zones` — print monitors and snap zones, then exit; the
  platform-neutral layout check.
- The release binary is console-subsystem on purpose; it logs to `snapit.log`
  and can be diagnosed from a terminal.

## Shared configuration

Reads the versioned snake_case files; Warp Station reads the same layouts:

```text
%USERPROFILE%\.warp\snapit\settings.json
%USERPROFILE%\.warp\snapit\excluded_applications.json
%USERPROFILE%\.warp\snapit\layouts\*.json
```

Warp Station reads `layouts/*.json` only, for its SnapIt page preview; it does
not read `settings.json` or `excluded_applications.json`, which belong to this
app alone.

The old .NET-shaped `Settings.json`, `ExcludedApplicationSettings.json` and
PascalCase layouts are importer input only: they are read once, rewritten
native, then retired. Keep the value quirks the importer tolerates: numbers may
be strings, points/sizes are `"x,y"`, colours are `"#AARRGGBB"`, and
`AreaPadding`/`BorderThickness` may be a number or a thickness string. Missing
user files are seeded from `<exe dir>\settings\snapit`; the `release` workflow
stages the default seed next to the exe.

Changing a field, a file name or the settings location is a cross-app contract
change: update Warp Station in the same commit. The schema contract is
[`../warp-suite/docs/agents/settings-schema.md`](../warp-suite/docs/agents/settings-schema.md).

## Engine notes

- The overlay is layered Win32 windows; `render` draws areas, borders, mini
  overlays and the merged-zone icon into a `tiny-skia` pixmap, and
  `win32::LayerSurface` uploads it with `UpdateLayeredWindow`.
- The engine thread owns all windows and processes coalesced hook messages
  (`WM_APP_DRAG_START` / `MOUSE_MOVE` / `DRAG_END` / `CANCEL`). Mouse moves
  never block the hook threads.
- The drop is resolved at the button-up point the hook carries in
  `WM_APP_DRAG_END`, not at the last coalesced move, and the zone that was
  highlighted is kept when the release point is still inside it. A merged
  zone is armed by its mini; the sticky hit test needs that zone's own index,
  which is not the overlay-window index (`zones::Hover` keeps the two apart).
- While the overlays are up, a 250 ms timer checks the physical button. If it
  is up, the pointer has been quiet for 300 ms and the drag still has no end,
  the engine finishes the drag itself: a missed hook event must not leave the
  overlay painted on screen.
- Placement is delayed by 100 ms with a one-shot `WM_TIMER` and repeated when
  the window crosses monitors with different DPI, matching
  `SnapManager.MoveWindow`.
- A drag, a hover change and a drop each write one line to
  `~/.warp/snapit/snapit.log`; that file is the field diagnostic for "the
  window did not move" reports. This is the family's one logging exception:
  the other apps log under `~/.warp/logs/` through
  `warpui_kit_platform::logging`, while this app deliberately links no
  `warpui-kit-*` crate, so it keeps one plain capped file beside its settings
  instead of pulling the tracing stack in for a handful of lines. At 4 MB the
  file is renamed to `snapit.log.1` (replacing the previous one), so a long
  session cannot grow it without bound.
- The process holds the mutex `Local\DevTools.SnapIt.Rust`.
- DPI awareness is per-monitor v2; the startup path also handles
  `SetConsoleCtrlHandler` and the parent watcher.

## Tests and builds

`cargo test -p warp-snapit` runs the neutral modules on any platform; the
app builds only on Windows.

Captures and review reports are working files, not repository content: the
empty, never-tracked `reports/` directory was removed, and a report that is
still useful belongs in `plans/` or `docs/agents/` rather than a new one.

The shared build cache and the `.cargo/config.toml` kit override are in
[`local-setup.md`](../warp-suite/docs/agents/local-setup.md).

The unit tests live beside the neutral modules (`cli`, `config`, `geometry`,
`log`, `render`, `settings`, `zones`). There are no Linux tests for the Win32
engine.

Windows:

```powershell
scripts\build.ps1 -App warp-snapit
```

The suite ships a portable zip with `warp-snapit.exe` plus the default settings
seed. `linux_skip = true` keeps it out of the Linux bundle. There is no `.iss`
and no installer.

## Do not

- Make a neutral module depend on `windows` or `tiny-skia` in a way that
  breaks its Linux unit tests.
- Reintroduce the PascalCase field names; the old spelling belongs in the
  importer fixture only.
- Change the `"x,y"` encoding.
- Add a desktop entry or an installer; this app is a Windows portable zip.
- Hide the console in the release binary; the log and `--dump-zones` are
  diagnostic surfaces.

