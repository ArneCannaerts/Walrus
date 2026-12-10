# ADR 0009: M6 studio, part 1

Status: accepted, 2026-12-10

## Context

Until now the host was configured by editing `settings.toml` by hand and
choosing "Reload" in the tray. M6 adds the studio: a library of wallpapers,
monitor management and settings. The approved architecture says the studio is
a separate process, that closing it costs the host nothing, and that the two
talk over IPC. Two choices below depart from what the plan assumed and are
explained first.

## Deviations from the plan

### eframe with the `glow` backend, not `egui-wgpu`

The plan named egui on wgpu so the studio could share the renderer. The
`egui-wgpu` releases that exist today (0.36 to 0.38) need wgpu 30; the
workspace is on wgpu 31 (ADR 0007 and the D3D11 present depend on it). Two
wgpu versions in one tree would double compile time and risk type clashes for
no gain, so the studio window uses eframe's OpenGL backend instead, and
previews are drawn by `walrus-render` offscreen (see below), read back as RGBA
and shown as ordinary egui textures. The studio's own window is not the
performance-critical path; the host is, and it is unchanged. Revisit when
egui-wgpu supports wgpu 31: the preview code does not depend on the window
backend.

### Previews use the software rasterizer

Scene thumbnails are drawn with WARP (`Gpu::new_software`) on a thread of
their own. A thumbnail is one small frame, so the CPU cost is negligible, and
the studio stays off the graphics driver the host is presenting through (the
AMD driver issue behind ADR 0007). Live preview of a scene in the editor (M7)
will need the real GPU and is a separate decision.

## Decisions

### One settings file, edited by the studio, read by the host

Settings do not travel over IPC. The studio edits `settings.toml`, saves it
atomically (temporary file, then rename), and tells the host to reload. A host
that restarts, or is not running yet, loses nothing, and hand editing keeps
working. The cost is that saving rewrites the file without its comments. A
file the studio did not write is first copied to `settings.toml.bak` once;
files the studio wrote start with a marker line and are not backed up again.
The studio never writes over a file it failed to parse.

The settings code moved from the host into the shared `walrus-config` crate:
parsing and validation (unchanged), the edit operations the studio needs (set
what a monitor, group or "everywhere" shows, fit options, groups, span layout,
monitor positions and sizes), saving, profiles, and `[behavior]`.

### `[behavior]`

`pause_on_battery`, `pause_on_battery_saver` (default on), `pause_when_covered`
(default on) and `max_fps` (5 to 240, default 60, replacing the host's fixed
60). The host tracks power events it already received and now acts on them. A
raw occlusion state is kept per output, so turning the covered rule off in
the settings takes effect without waiting for the next window event.

### Profiles

A profile is a complete settings file in `profiles\` next to `settings.toml`,
with a `[profile]` table (`name`, `monitors` as `short_key` strings). When the
connected monitors are exactly the set a profile names, the host uses it in
memory instead of the settings file, and switches back when they change
(a laptop on and off its dock). The studio's "Use these settings" copies a
profile over `settings.toml` for people who want that instead. Profiles that
do not parse are skipped and logged, so one bad file does not hide the rest.

### IPC: a per-user named pipe, one request per connection

`walrus-platform::pipe` serves `\\.\pipe\Walrus.Host.<user>` with a protected
DACL that grants only the signed-in user, rejects remote clients, and claims
the first-instance flag so a second host cannot also serve it. The client is
a plain `File` opened on the path. A frame is a little-endian length, a
protocol number and a postcard body; a mismatching protocol or an oversized
frame is reported, not trusted. Requests: `Status`, `Reload`,
`SetPaused(bool)`, `Quit`. The server thread hands each request to the host
loop (which stays single-threaded and owns all state) and waits up to five
seconds for the answer. A failed reload keeps the previous settings and
reports why; the reason stays in `Status` until a reload succeeds.

The studio talks to the host from a thread of its own that polls `Status`
every two seconds only while the window is open, and repaints only when what
is shown changes. Closing the studio stops all of it.

### Autostart

Registry `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `Walrus`,
pointing to `walrus-host.exe` next to the studio. No administrator rights.
Only the host starts at sign-in; the studio opens when asked.

### Library

The studio lists pictures, videos and scene folders found one level deep in
the library folder (`%APPDATA%\Walrus\library`) and in folders or files the
user adds (kept in `studio.toml`, referenced in place, never copied and never
deleted by "remove"). Dropping files on the window adds them. "New clock or
widget" builds a scene from `walrus-widgets::designs` into the library.
Videos have no thumbnail yet.

## Memory

The host gained an IPC thread (256 KB stack, parked in `ConnectNamedPipe`),
a status snapshot built on demand, and no new allocations while idle; host
memory is otherwise unchanged and the deferred reduction work stays
deferred. The studio is a separate process and costs memory only while open.
Measured on Arne's PC (release builds, two monitors, one still picture): host 200 MB private bytes (209.7 MB by its own readout) with the studio closed, open and closed again, unchanged; studio 101 MB private while open (OpenGL window plus a software renderer started for scene previews). The host figure is the deferred ~240 MB problem, not made worse by M6.

## Consequences

- Hand-edited comments are lost the first time the studio saves; a backup
  exists.
- The studio can be wrong about what is on screen only for a few seconds:
  status is polled, not pushed.
- The preview path being software-rendered means previews of very heavy
  scenes can be slow; they are drawn once and cached per session.
