# warp-snapit

A Windows zone snapper: drag a window's title bar, see the layout zones on
every monitor, and drop the window into the zone under the pointer. A Rust port
of the retired .NET `Tools.SnapIt` companion.

Part of the [warp suite](https://github.com/enginkirmaci/warp-suite). Windows
only.

## Install

The normal way is the suite bundle, which installs every warp app at once.
Download `warp-suite-<version>-windows-x64.zip` from the
[suite release](https://github.com/enginkirmaci/warp-suite/releases), extract
it, and run `install.cmd`. It installs under
`%LOCALAPPDATA%\Programs\warp-suite` with a Start Menu folder. The same ZIP is
portable: run the executables under `apps\` without installing.

warp-snapit also ships on its own as a portable zip on
[this repository's releases](https://github.com/enginkirmaci/warp-snapit/releases).
There is no installer: the zip holds `warp-snapit.exe` and the default settings
seed.

The suite skips this app on Linux, and so does its Linux bundle.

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
this app's own. The old .NET-shaped `Settings.json`,
`ExcludedApplicationSettings.json` and PascalCase layouts are imported once,
rewritten native, then retired. Missing user files are seeded from
`<exe dir>\settings\snapit`, and the `release` workflow stages that default seed
next to the exe.

`snapit.log` in the settings folder (not the family's shared `~/.warp/logs/`,
because this app links none of the `warpui-kit-*` crates) records startup, hook
and overlay failures. It is capped: at 4 MB it rotates to `snapit.log.1`,
replacing the previous one.

## Siblings

| App | What it adds |
| --- | --- |
| [warp-station](https://github.com/enginkirmaci/warp-station) | the workbench that launches this app and reads the same layouts |
| [warp-agent](https://github.com/enginkirmaci/warp-agent) | the chat client |
| [warp-notes](https://github.com/enginkirmaci/warp-notes) | per-repo markdown notes |
| [warp-pomodoro](https://github.com/enginkirmaci/warp-pomodoro) | the focus timer |
| [warp-flow](https://github.com/enginkirmaci/warp-flow) | the workflow engine |

## Build and package

```sh
cargo build --release
```

The `release` workflow runs on `windows-latest` and stages the portable zip:
`warp-snapit.exe` plus the default settings seed. The assets stay here under
`packaging/`.

## License

GPL-3.0. See [LICENSE](LICENSE).
