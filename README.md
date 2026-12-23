# warp-snapit

A Windows zone snapper: drag a window's title bar, see the layout zones on
every monitor, and drop the window into the zone under the pointer. A Rust port
of the .NET `Tools.SnapIt` companion.

Part of the [warp suite](https://github.com/enginkirmaci/warp-suite). Windows
only.

The install bundle, the per-app release assets and the app table are in
[warp-suite's README](https://github.com/enginkirmaci/warp-suite#the-suite).

## Run

```sh
# Windows
cargo build --release
target\release\warp-snapit.exe --parent <warp-station pid>

# Print the monitor/layout/zone math without starting the engine
target\release\warp-snapit.exe --dump-zones

# Linux: the shared math and settings tests only (the engine is Windows-only)
cargo test
```

Warp Station launches it with `--parent <pid>`, so it exits when Station does.
The `snapit.executable` setting in Warp Station names the exe.

## What it does

- Hooks the mouse and keyboard globally with low-level Win32 hooks.
- Detects a drag of the foreground window's title bar.
- Shows one click-through overlay per active monitor with the same layout zones
  as the .NET app.
- Highlights the zone under the pointer and places the window there on
  release. `Esc` cancels.
- Optionally applies `DWMWCP_DONOTROUND` to newly shown windows.
- Exits with Warp Station when launched with `--parent <pid>`.

## Shared configuration

warp-snapit writes these versioned snake_case files, and Warp Station reads the
layouts from the same folder for its SnapIt page preview:

```
%USERPROFILE%\.warp\snapit\settings.json
%USERPROFILE%\.warp\snapit\excluded_applications.json
%USERPROFILE%\.warp\snapit\layouts\*.json
```

Only `layouts/*.json` is shared with Warp Station; the two settings files are
this app's own. The files are the current versioned snake_case schema
(`schema_version` 1). Older, unversioned or non-object documents are not read
and not rewritten: the app falls back to defaults (or skips the layout), logs
one internal line, and leaves the file untouched. Missing user files are seeded
from `<exe dir>\settings\snapit`, and the `release` workflow stages that default
seed next to the exe.

`snapit.log` in the settings folder (not the family's shared `~/.warp/logs/`,
because this app links none of the `warpui-kit-*` crates) records startup, hook
and overlay failures. It stays the live file; the first line of a new UTC day
moves the previous file to `snapit-YYYYMMDD.log`. Daily archives and the legacy
`snapit.log.1` older than 30 days are removed, so the folder keeps the last 30
days of diagnostics.

## License

GPL-3.0. See [LICENSE](LICENSE).
