# Walrus

A live-wallpaper engine for Windows 10 (22H2) and 11, written in Rust. It shows
pictures, videos and animated scenes (clocks, system monitors, weather) behind
your desktop icons, on every monitor, and stays out of the way: a wallpaper
that does not move costs nothing, and moving ones pause when a window covers
them, when the PC runs on battery or when the display is off.

Two programs:

- **walrus-host** is the small always-running part. It draws the wallpapers and
  lives in the tray.
- **walrus-studio** is the app you open when you want to change something:
  pick what each monitor shows, make scenes in the editor, change settings.
  Closing it costs the host nothing.

Everything is free software (MIT or Apache-2.0), nothing is sent over the
network unless you turn the update check on, and nothing needs administrator
rights.

## Install

Download `Walrus-<version>-windows-x64.zip`, unzip it, double-click
**Install Walrus.cmd**, then open **Walrus Studio** from the Start menu. See
[docs/user-guide.md](docs/user-guide.md) for the first steps.

To remove it, use *Apps & features* in Windows settings or
`uninstall.ps1` in the install folder. Your settings and library are kept
unless you say otherwise.

## Build from source

You need Windows, [Rust](https://rustup.rs) (stable) and the Visual Studio
Build Tools with a Windows SDK.

```powershell
cargo build --release -p walrus-host -p walrus-studio
cargo test --workspace
tools\package.ps1          # makes dist\Walrus-<version>-windows-x64.zip
```

More in [docs/building.md](docs/building.md).

## Documentation

- [User guide](docs/user-guide.md)
- [Building, testing and measuring](docs/building.md)
- [Design decisions](docs/adr/) (one note per decision)
- [Hand-test checklists](docs/manual-tests-m6.md) for the studio and the
  [editor](docs/manual-tests-m7.md)
- The plan and research notes are an Obsidian vault in `Research/`; start
  with *Walrus - Research Index*.

## Layout

| Folder | What it is |
| --- | --- |
| `apps/walrus-host` | the wallpaper process: windows behind the desktop, render loop, tray, IPC server |
| `apps/walrus-studio` | the app: monitors, library, settings, scene editor |
| `crates/walrus-core` | shared types (colours, monitors, geometry) |
| `crates/walrus-scene` | the scene format, validation, animation, masks, undoable commands |
| `crates/walrus-render` | the wgpu renderer and the Direct3D 11 presenter |
| `crates/walrus-media` | video decoding through Media Foundation |
| `crates/walrus-text` | fonts and text layout |
| `crates/walrus-widgets` | data sources (time, CPU, memory, network, weather) and the clock/widget designs |
| `crates/walrus-editor` | the editor's logic: edits, undo, gizmo geometry, properties, packages, templates |
| `crates/walrus-config` | the settings file, profiles |
| `crates/walrus-ipc` | the host/studio link |
| `crates/walrus-platform` | Windows integration |
| `crates/walrus-diag` | local crash reports |
| `crates/walrus-i18n` | translations (English, Dutch) |
