# ADR 0004: M4 video wallpapers, spanning and mirroring, GPU choice

Status: accepted, 2026-12-08

## Context

M4 makes video a first-class wallpaper (on its own and inside scenes) and
adds wallpapers that cover several monitors: one picture spanned across them,
or the same picture mirrored on each. It also had to bring video memory down
from what M0 measured (a 4K video cost about 730 MB) and pick the right GPU on
machines with more than one.

## Decisions

### Video as content

- `settings.toml`: `video = 'path'` next to `image` and `scene`, in
  `[wallpaper]`, a `[[monitor]]` table or a `[[group]]` (only one of the three
  per table). Videos loop and have no sound.
- `scene.json`: a node's content can be `{ "video": { "asset", "size"?, "crop"? } }`,
  like an image. An asset is either a video or an image, never both. Scene
  videos play in real time; they are not tied to the scene's keyframe clock.
- One `VideoPlayer` per file, however many outputs or nodes show it
  (`walrus-host::videos`), so spanned and mirrored videos are decoded once and
  stay in sync. Video texture keys start at `1 << 62` so they never collide
  with images.
- A player decodes only while a visible output shows it. Covered outputs keep
  their last frame. While nothing can be seen at all (displays off, session
  locked) every player is closed, which frees the decoder's memory, and
  reopened afterwards (playback restarts from the beginning).

### Video pipeline: NV12 and our own conversion

M0 had Media Foundation convert frames to BGRA with the D3D11 video processor
and shared four BGRA textures with the renderer, which sampled them directly.
Now:

1. The source reader is asked for NV12, the decoders' native format, so Media
   Foundation inserts no video processor (and allocates none of its surfaces).
2. The decoder copies each frame into one of **three** shared NV12 *slots*.
3. When a frame is due, the render thread converts its slot into the player's
   single RGBA8 *target* texture in a small render pass
   (`walrus-render::video::FrameConverter`), submits it right away and signals
   the slot's release fence. The slot goes straight back to the decoder.
4. The compositor only ever samples the target. Drawing no longer waits on
   the decoder, `present_frames` no longer needs video hooks, and mirrored or
   spanned outputs read the same converted frame.

Colour: we apply the matrix the file declares (`MF_MT_YUV_MATRIX`: BT.601,
BT.709, BT.2020, SMPTE 240M; if none, BT.709 from 720 lines up, BT.601 below)
and its range (`MF_MT_VIDEO_NOMINAL_RANGE`, studio range unless it says full).
Chroma is upsampled bilinearly. On the test videos, the colour bars now come
out at exactly the levels they were encoded with; the video processor's
output was visibly off. Unit tests check the matrices, and a WARP test
converts a real NV12 texture.

When the decoder cannot produce NV12 (10-bit video) the reader falls back to
the video processor's BGRA, and the same pass just copies it.

Slots are only ever read by shaders, never copied, because that is the one
access the shared-texture import (shared resources start in `COMMON` and are
promoted implicitly) supports without explicit state transitions.

### Monitor groups: span and mirror

```toml
[[group]]
name = "desk"
mode = "span"          # or "mirror"
layout = "physical"    # span only: "desktop" (pixels, default) or "physical" (mm)
video = 'C:\Videos\panorama.mp4'

[[monitor]]
manufacturer = "DEL"
product = 41234
group = "desk"
position_mm = [600, 40]  # optional, physical layout: top-left corner
size_mm = [597, 336]     # optional: if the monitor reports a wrong size
```

- A monitor's own table wins over its group, which wins over `[wallpaper]`.
- Members may not set content. In a span group they may not set fit, focal
  point or scale either (the group's apply to the whole span); in a mirror
  group they may, so each monitor can frame the picture differently.
- A span needs at least two connected members; with one, that monitor simply
  shows the group's wallpaper.
- `walrus-core::span` places members on the span:
  - *desktop*: Windows' desktop coordinates, in pixels;
  - *physical*: millimetres from each monitor's reported size (EDID), scaled
    by the highest pixel density, so a picture keeps its proportions across
    monitors of different sizes and densities. Without `position_mm`, monitors
    are laid out edge to edge in the same arrangement as on the desktop. If a
    monitor reports no size, the group falls back to the desktop layout and
    the log says so.
- Content is fitted to the whole span, then each output draws its part.

### GPU choice

The device now runs on the adapter that drives the most desktop monitors (on
a tie, the one driving the primary monitor), found through DXGI, falling back
to the high-performance adapter. On a laptop whose integrated GPU drives the
screen, drawing on the discrete GPU would copy every frame across and keep
both awake. When monitors change and another adapter now drives the most of
them (docking), the host rebuilds its renderer on it, through the same path
as after a device loss.

## Measurements (RX 5700 XT, 1920x1080@60 + 1080x1920@75, `--ignore-occlusion`, 10 s)

| Case | CPU (process) | Wakeups/s | Private | Working set | GPU video |
| --- | --- | --- | --- | --- | --- |
| 1080p60 on both monitors, BGRA path (before) | 6.6% | 2320 | 448 MB | 189 MB | 17% |
| 1080p60 on both monitors, NV12 path | **3.6%** | 1920 | 453 MB | 206 MB | 18% |
| 4K30 spanned over both, BGRA path (before) | 2.0% | 1260 | 995 MB | 541 MB | 24% |
| 4K30 spanned over both, NV12 path | **1.1%** | 990 | **816 MB** | **410 MB** | 25% |
| Static image spanned over both | 0.0% | 0.2 | 259 MB | 140 MB | 0% |

Notes on memory:

- On this AMD driver, *private bytes* include GPU memory: ten 4K textures
  add 320 MB of private bytes. So these numbers are mostly video memory, not
  RAM; the working set is the RAM actually in use.
- What remains for a 4K video is almost all inside the hardware decoder:
  about 170 MB when the decoder is created (its 12 NV12 surfaces) and about
  390 MB more on the first frame (driver-internal buffers). Asking for low
  latency (`MF_LOW_LATENCY`) saves only about 20 MB. Neither is ours to shrink
  without writing our own D3D12 video decoding, which is not worth it. Closing
  players while nothing is visible is the lever we have.

## Not covered

- HDR and 10-bit video use Media Foundation's BGRA conversion: no tone
  mapping of our own.
- The target texture has the video's full size even when every output shows
  it smaller (a 4K video mirrored on 1080p monitors). Converting to the
  largest size actually shown would save memory and GPU time; later.
- Spans were checked on hardware with two monitors of the same pixel density,
  so the physical layout matched the desktop layout there; layouts with
  different densities are covered by unit tests only.
- Machines with several GPUs were not available; the adapter choice is
  covered by a unit test of the selection rule.

## Consequences

- `VideoPlayer::open` takes one texture key; `update` submits the conversion
  itself. `present_frames` and `render_to_rgba` lost their submit hooks.
- The device requests `TEXTURE_FORMAT_NV12` when available; without it,
  videos use the BGRA path.
- `[[group]]` and the new monitor keys are part of the settings format.
