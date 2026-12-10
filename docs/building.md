# Building, testing and measuring

## Requirements

- Windows 10 22H2 or newer
- Rust stable (1.90 or newer), installed with rustup
- Visual Studio Build Tools (C++ workload) and a Windows 10/11 SDK

The Bash tool of some editors needs cargo on the path:
`export PATH="$PATH:$HOME/.cargo/bin"`.

## Build and run

```powershell
cargo build --release -p walrus-host -p walrus-studio
target\release\walrus-host.exe          # the wallpaper process
target\release\walrus-studio.exe        # the app
```

Useful flags:

- `walrus-host --list-monitors` prints ready-made `[[monitor]]` tables,
  `--quit` asks a running host to exit, `--log-level debug` logs more.
- `walrus-studio --sandbox <folder>` keeps settings, library, crash reports
  and studio state in that folder, to try things without touching the real
  ones. `--edit <scene folder> [--select <layer number>]` opens the editor
  directly, `--page monitors|library|settings` picks the page and
  `--screenshot <png>` saves a picture of the window and exits.

## Tests

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets
```

The tests need no GPU: pictures are drawn with the Windows software
rasterizer (WARP). The editor's pointer tests play scripted input into the
real canvas code. What only a person can check is in the
[M6](manual-tests-m6.md) and [M7](manual-tests-m7.md) checklists and the
[release checklist](manual-tests-m10.md).

## Packaging

```powershell
tools\package.ps1
```

makes `dist\Walrus-<version>-windows-x64.zip` (with a `.sha256` next to it).
`tools\install.ps1` installs for the current user without administrator
rights; `tools\uninstall.ps1` removes it. Both take `-InstallDir`, and the
installer takes `-Autostart`, `-NoShortcuts` and `-NoRegistry`.

## Measuring

- `tools\measure-host.ps1 -Scene <scene.json>` starts the host on a scene and
  reports memory, CPU and frames over a window. Run it with the displays on
  (a host whose displays are asleep draws nothing).
- `target\release\walrus-bench.exe --warmup 4 --seconds 10 -- <command>`
  measures any command without administrator rights.
- `cargo run --release -p walrus-render --example scene_cost -- <scene.json>`
  renders a scene offscreen on the real GPU and reports the cost per frame.

## Where decisions are written down

`docs/adr/` holds one note per decision that changed or settled something in
the plan. The plan itself is in `Research/`.
