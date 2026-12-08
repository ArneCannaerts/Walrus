---
tags: [walrus, architecture, multi-monitor]
created: 2026-12-08
---
# Multi-monitor technical design (section C)
Back to [[Walrus - Research Index]]

## Principles
1. **One output per monitor.** Each monitor gets its own host window and its own swapchain at native resolution, all sharing one GPU device.
2. **Never assume identical monitors.** Every output carries its own size, rotation, DPI scale, refresh rate and physical size.
3. **Identify monitors by identity, not index.** Configuration survives reboots, re-plugging and port changes.

### Why not one window across the whole virtual desktop
- Monitors can have different refresh rates; one swapchain paces to one of them.
- The virtual desktop union is often L-shaped with holes and negative coordinates; a single surface would allocate and render pixels nobody sees.
- Per-output windows let us pause one monitor (a fullscreen game there) while others keep animating.

## Coordinate systems
| Space | Units | Used for |
| --- | --- | --- |
| **Desktop space** | Physical pixels, Windows virtual-screen coordinates (process is Per-Monitor-DPI-Aware v2) | Where each output is, from the OS |
| **Physical layout space** | Millimetres, from EDID size, user-adjustable | Spanning that lines up across monitors of different pixel density, plus bezel gaps |
| **Output space** | Pixels of one output, origin top-left, already rotated as Windows reports it | Render targets, scissor, widget placement in pixels |
| **Canvas space** | Canvas units of a scene (the design space the author worked in) | Everything inside a wallpaper |
| **Logical units** | Output pixels ÷ DPI scale (96 DPI = 1.0) | Widget sizes, so a clock looks equally large on 100% and 150% monitors |

**Rotation:** Windows reports a portrait monitor as e.g. 1080×1920 in desktop space and rotates scanout itself. We render in desktop orientation; a portrait monitor is simply a tall output. Nothing in the engine special-cases rotation.

## Monitor identity
Key = DisplayConfig target **device path** + EDID manufacturer/product/serial. Fallback when EDID is missing: adapter + connector + native resolution. Two identical monitors without serials are distinguished by connector. The user can rename monitors ("Left portrait").

## Wallpaper modes
Outputs are grouped into **groups**; each group has a mode. Custom mode is simply "more than one group".

| Mode | Mapping | Rendering |
| --- | --- | --- |
| **Independent** | 1 scene → 1 output | Canvas fitted to the output |
| **Spanned** | 1 scene → N selected outputs | Canvas fitted to the **bounding box** of the selected outputs (in physical layout space or desktop space, user choice); each output renders only its viewport into that canvas |
| **Mirrored** | 1 scene → N outputs, each sees the whole canvas | One scene evaluation and shared textures, per-output fit and crop |
| **Custom** | Any partition into groups, each Independent/Spanned/Mirrored | As above, per group |

**Fit per output or per span:** Cover, Contain, Fill (stretch, opt-in only), Center, Tile, plus a **focal point** so cropping a landscape image onto a portrait monitor keeps the subject in view. Crop is previewed in the monitor manager and adjustable per output. Stretching never happens unless the user picks Fill.

### Spanned example: landscape 2560×1440 @ 27" beside portrait 1080×1920 @ 24"
1. Physical layout gives each monitor a rectangle in mm (EDID sizes, user can nudge).
2. Bounding box of the two rectangles = span area; the canvas is Cover-fitted into it with the focal point.
3. Each output's viewport = its own rectangle mapped into canvas space, then scaled to its pixel size. Pixel densities differ, but straight lines continue across the bezel at the same physical size.
4. Areas of the bounding box outside both monitors are simply never rendered.

In **desktop-space spanning** (the alternative, matching how Windows' own "span" works) step 1 uses pixel positions instead; offered because some users align by pixels.

## DPI and text
- Rendering is pixel-exact per output. Widgets default to logical units × that output's scale; a pixel mode is available.
- Text is shaped once and rasterized per output at the output's pixel size, so it is sharp on a 150% and a 100% monitor at once, including text that crosses a monitor edge in a span.
- On `WM_DPICHANGED` only the affected output's glyph atlas entries and layout are refreshed.

## Refresh rates and pacing
- Each output has its own target rate = min(performance profile cap, what its content needs, monitor refresh). A clock-only scene on a 144 Hz monitor still runs at 1 fps.
- A video spanned across a 60 Hz and a 144 Hz monitor is decoded **once**; each output samples the frame for its own present time.
- All outputs render on one render thread, ordered by nearest deadline; GPU work for different outputs is submitted together when deadlines coincide.

## Hotplug and changes
1. Listen for `WM_DISPLAYCHANGE`, `WM_DPICHANGED`, `WM_SETTINGCHANGE` and device arrival/removal.
2. **Debounce** ~500 ms (Windows sends bursts while reconfiguring).
3. Re-enumerate with `QueryDisplayConfig`, diff against the current output list.
4. Removed: destroy window and swapchain, keep its configuration on disk.
5. Added and known: restore its saved assignment. Added and unknown: apply the default rule (user setting: mirror primary, extend the current span, or a chosen default wallpaper).
6. Changed resolution, rotation, DPI or refresh: resize swapchain, recompute fits and viewports, rebuild that output's caches.

**Layout profiles:** a saved set of monitor identities → configuration. Docking and undocking a laptop switches profiles automatically.

## Widgets across monitors
Widgets are placed independently of the wallpaper mode. Each widget anchors to one of:
- a **monitor** (by identity) + anchor point (corner, edge, centre) + offset in logical units. Survives resolution changes.
- the **canvas** of a scene (moves and scales with the wallpaper, useful for designed compositions).
- a **span group** (positioned in the span's physical layout).

If the anchored monitor is missing, the widget is hidden or moved to a fallback monitor (per-widget setting).

## Monitor manager in the studio
Shows the real arrangement from Windows (desktop space) and, separately, the **physical layout** that you can drag to match your desk for spanning. Windows' own arrangement stays in Windows Settings; changing it from Walrus is possible via `SetDisplayConfig` but deliberately out of scope.
