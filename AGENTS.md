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

```sh
cargo test -p warp-snapit     # Linux: cli, config, geometry, render, settings, zones
cargo build -p warp-snapit    # only on Windows
```

Captures and review reports are working files, not repository content: the
empty, never-tracked `reports/` directory was removed, and a report that is
still useful belongs in `plans/` or `docs/agents/` rather than a new one.

### Build output

`target/` is a **symlink** to the suite's shared build cache
(`~/.cache/warp-suite/target`), so a standalone `cargo build` here and a build
through `warp-suite/apps/<app>` reuse one dependency tree instead of compiling
the gpui graph twice. Two consequences:

- `[profile.dev] debug = "line-tables-only"` in this app's `Cargo.toml` must
  stay identical to warp-suite's root `[profile.dev]`. Cargo keys a crate's
  fingerprint on the resolved profile, so a different setting makes every
  shared dependency compile a second time. Set `debug = 2` temporarily only
  when a session needs gdb/lldb variable inspection.
- `cargo clean` here removes the **symlink**, not the cache: the next build
  then creates a real `target/` on the slow disk. Re-link with
  `ln -s ~/.cache/warp-suite/target target` (or run
  `warp-suite/scripts/dev/link-apps.sh`, which manages these links).

`.vscode/` carries the F5 setup for this checkout: a `cargo build` task and a
gdb (Linux) / cppvsdbg (Windows) launch config that reads the binary from
`target/debug/`.

`.cargo/config.toml` (gitignored, machine-local) points the warpui-kit crates
at the sibling `warp-suite/kits/` checkout with cargo's `paths` override, so a
build here uses the same kit sources as a build through
`warp-suite/apps/<app>` and the two share the compiled kit artifacts. Kit
breakpoints resolve to `kits/`, not to a `~/.cargo/git/checkouts` copy.
`Cargo.toml` and `Cargo.lock` keep the pinned tag, so CI's `--locked` build is
unaffected; delete the file to build against the tag again.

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

## Public history and secrets

- Never commit a token, PAT, password, private IP, Wi-Fi SSID, home path or
  personal email in file content. Use placeholders in docs and examples.
- A commit's author and committer are public. Use a public identity (the
  GitHub noreply address), never a private address.
- Pass credentials through GitHub Actions secrets only; never echo or log
  them.
- Before publishing, force-pushing or adding a remote, run this over the
  current tree and every ref:

  ```sh
  git grep -n -i -E '192\.168\.[0-9]+\.[0-9]+|10\.[0-9]+\.[0-9]+\.[0-9]+|/home/[a-z]+|ghp_|gho_|github_pat_|ghs_' -- .
  ```
