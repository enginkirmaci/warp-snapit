# warp-snapit — agent instructions

Read [`../warp-suite/AGENTS.md`](../warp-suite/AGENTS.md) first. This file adds
only the app-specific facts. The user-facing description is in
[`README.md`](README.md).

## Shape

warp-snapit is a standalone Rust port of the .NET `Tools.SnapIt` companion.
**Windows-only**, and it deliberately links no `warpui-kit-*` crate. The
neutral modules (`cli`, `config`, `geometry`, `log`, `render`, `settings`,
`zones`) compile and test on Linux; `app`, `cornering`, `engine`, `hooks`,
`overlay`, `parent_watch` and `win32` are `#[cfg(windows)]`.

## CLI

```text
warp-snapit [--parent <PID>] [--dump-zones] [-h|--help] [-V|--version]
```

- `--parent <pid>` — exit when the given process exits; Warp Station ties the
  companion to its own lifetime with it.
- `--dump-zones` — print monitors and snap zones, then exit.
- The release binary is console-subsystem on purpose: it logs to `snapit.log`
  and can be diagnosed from a terminal.

## Shared configuration

Warp Station reads the same layouts; this app also owns
`settings.json` and `excluded_applications.json`:

```text
%USERPROFILE%\.warp\snapit\{settings,excluded_applications}.json
%USERPROFILE%\.warp\snapit\layouts\*.json
```

The files are the current versioned snake_case schema (`schema_version` 1).
Older, unversioned or non-object documents are not read and not rewritten: the
app falls back to defaults (or skips the layout), logs one internal line, and
leaves the file untouched. The parser accepts the schema's value forms: numbers
may be strings, points/sizes are `"x,y"`, and colours are `"#AARRGGBB"`. Missing
user files are seeded from `<exe dir>\settings\snapit`.

**Changing a field, a file name or the settings location is a cross-app
contract change: update Warp Station in the same commit.** The schema contract
is
[`../warp-suite/docs/agents/settings-schema.md`](../warp-suite/docs/agents/settings-schema.md).

## Engine notes

- Layered Win32 windows: `render` draws into a `tiny-skia` pixmap and
  `win32::LayerSurface` uploads it with `UpdateLayeredWindow`.
- The engine thread owns all windows and processes coalesced hook messages, so
  mouse moves never block the hook threads. The drop is resolved at the
  button-up point the hook carries, not at the last coalesced move.
- While the overlays are up, a 250 ms timer finishes a drag the hooks lost: a
  missed event must not leave the overlay painted on screen.
- A drag, a hover change and a drop each write one line to
  `~/.warp/snapit/snapit.log` — the field diagnostic for "the window did not
  move". This is the family's one logging exception, because the app links no
  kit crate; the live file stays `snapit.log`, the first line of a new UTC day
  moves it to `snapit-YYYYMMDD.log`, and archives (plus the legacy
  `snapit.log.1`) older than 30 days are pruned.
- The process holds the mutex `Local\WarpSnapit.Rust`. DPI awareness is
  per-monitor v2.

## Tests and builds

`cargo test -p warp-snapit` runs the neutral modules on any platform; the app
builds only on Windows, through the warp-installer engine (`warp-installer build --app
warp-snapit` from a suite checkout, or `warp-installer build --standalone --root
../warp-snapit`). The suite ships a portable zip with the exe plus the default
settings seed; `linux_skip = true` keeps it out of the Linux bundle. There is no
per-app setup exe: Windows installation, shortcuts and uninstall go through
`warp-installer` (combined suite, team channel or `install --local`).

Captures and review reports are working files, not repository content: a report
that is still useful belongs in `plans/` or `docs/agents/`.

The shared build cache and the `.cargo/config.toml` kit override are in
[`local-setup.md`](../warp-suite/docs/agents/local-setup.md).

## Do not

- Make a neutral module depend on `windows` or `tiny-skia` in a way that
  breaks its Linux unit tests.
- Reintroduce the old PascalCase field names; the schema is snake_case.
- Change the `"x,y"` encoding.
- Add a desktop entry or an installer; this app is a Windows portable zip.
- Hide the console in the release binary; the log and `--dump-zones` are
  diagnostic surfaces.
