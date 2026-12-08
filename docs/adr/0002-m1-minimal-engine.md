# ADR 0002: M1 minimal engine (walrus-host)

Status: accepted, 2026-12-08

## Context

M1 turns the M0 spikes into the always-running host: tray, one window per
monitor inside the desktop WorkerW, static images with Cover / Contain /
Center / Tile / Fill and a focal point, per-monitor assignment from a settings
file, pause when covered, and hotplug. The budget that matters most is idle
cost: a static wallpaper must cost ~0% CPU and fewer than 1 wakeup a second.

## Decisions

### Process and threads

- `apps/walrus-host` runs a single-threaded engine loop that sleeps on a
  `Waiter` with no timeout when nothing animates. It is woken only by the
  platform thread (a notify callback after each `PlatformEvent`) and by the
  image decoder thread when a decode finishes.
- `walrus-platform` owns the message-only window, tray, WinEvent hooks and the
  per-monitor windows on its own thread (`walrus-platform`).
- Images decode on a `walrus-images` thread. Each file is decoded once,
  downscaled to the largest size any output needs (an 8K photo shown on two
  1080p monitors costs 1080p of memory) and freed when nothing shows it.
- Single instance per session through the named mutex `Local\Walrus.Host`.
  `walrus-host --quit` posts `WM_CLOSE` to the running host's message window.

### Drawing

- Only outputs that are dirty and visible are drawn. A static wallpaper is
  drawn once after start, after a resize/DPI/monitor change, after an image
  arrives, and after the desktop window is recreated (Explorer restart).
- All outputs of a frame are submitted together and presented with
  `present_frames` (ADR 0001: waiting for the GPU before `Present` avoids the
  AMD driver's busy-wait inside `Present`).
- When the display is off or the session is locked or remote-disconnected,
  nothing is drawn.

### Window-visibility tracking only while something animates

Measured on Windows 10 22H2: `EVENT_OBJECT_LOCATIONCHANGE` fires for the mouse
cursor (`OBJID_CURSOR`) 180 to 520 times a second while the mouse moves, even
when the hook is limited to the foreground window's thread. With the hook
always installed, a static wallpaper would wake the host hundreds of times a
second whenever the user moves the mouse, for a result (pause when covered)
that a static wallpaper does not need.

So `PlatformOptions::track_visibility` defaults to off and the host turns it on
with `PlatformCommand::TrackVisibility(true)` only when content animates (M2
onward). When on:

- global hooks for foreground change, move/size end, minimize, show/hide and
  cloak;
- a `LOCATIONCHANGE` hook on the foreground thread only, which unhooks itself
  on the first event and is reinstalled 500 ms later, followed by one
  visibility pass. This caps location-driven work at about 2 passes a second
  while the user drags or moves the mouse.

Measured with 4K30 video playing and tracking on: 0 wakeups a second on the
platform thread with no input, and the static host idles at 0.0% CPU and
0.1 wakeups a second.

### Settings

`%APPDATA%\Walrus\settings.toml` (TOML, as planned in the research notes),
`format_version = 1`, unknown keys rejected so typos surface in the log
instead of being ignored. A commented default file is written on first start.
Monitors are matched by identity (device path, then manufacturer + product +
connector), so settings follow a monitor across ports and reboots.
`walrus-host --list-monitors` prints ready-to-paste `[[monitor]]` entries.
Tray: Pause, Reload settings, Open settings folder, Quit.

Logs: `%LOCALAPPDATA%\Walrus\logs\host.log`, previous run kept as
`host.old.log`; panics are logged with a backtrace.

## Measurements (RX 5700 XT, 1080p60 + 1080x1920@75 portrait)

| Case | CPU | Wakeups/s | Private | Working set |
|---|---|---|---|---|
| Static host, idle | 0.0% | 0.1 | ~300 MB | ~150 MB |

Most of the private memory is the D3D12 runtime and driver, not Walrus data.
Whether that is acceptable is an open question for the owner (see ADR 0001).

## Manual test matrix

Verified here: landscape (Cover with focal point) and portrait monitor
(Contain with background colour) at 100% DPI, 60 and 75 Hz; both monitors
covered by maximized windows reported as hidden; single instance; `--quit`
restores the Windows wallpaper.

Still to check on real hardware (needs the owner at the PC):

1. 150% DPI on one monitor: image stays sharp, no gap at the edges.
2. A 144 Hz monitor, if available.
3. Unplug and replug a monitor: its wallpaper comes back with its own settings.
4. Sleep and resume, and lock and unlock: wallpaper still shown, no CPU use
   while locked.
5. Restart Explorer (Task Manager > Windows Explorer > Restart): wallpaper
   comes back within a second.
6. Change the primary monitor or rotate a monitor in Display settings.

## Consequences

- Animated content (M2) must ask for visibility tracking; static scenes never
  pay for it.
- The engine has no frame timer yet; M2 adds the `next_change` scheduler.
