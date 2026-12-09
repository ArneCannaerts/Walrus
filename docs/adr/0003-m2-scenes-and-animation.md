# ADR 0003: M2 scene model, keyframe animation and animated images

Status: accepted, 2026-12-08

## Context

M2 adds layered scenes: a canvas with images, solids and groups, each with a
transform, opacity and blend mode, any of which can be animated with
keyframes; plus animated GIF / APNG / WebP. The scene file is what the studio
(M5) will edit, so its format must be stable and versioned, and the host must
stay near 0% CPU whenever nothing on screen changes, even inside an animated
scene.

## Decisions

### Scene file: `scene.json` (walrus-scene `document`)

- One folder per scene: `scene.json` plus its assets. Asset paths are
  relative, use `/`, and may not be absolute or contain `..`, so a scene
  folder can be zipped and shared.
- `format_version` (currently 1). Older files are upgraded in memory by a
  chain of JSON-to-JSON steps (`migrate.rs`) before they are parsed; newer
  files are refused with `TooNew` rather than half-loaded.
- Strict parsing (`deny_unknown_fields`): a typo is an error, not a silently
  ignored field. Consequence: unknown fields are not preserved on save. That
  is fine while the studio is the only writer; if third-party tools ever add
  fields, we add an explicit `extensions` map instead of relaxing this.
- Units people can read: sRGB hex colours, degrees, seconds, canvas pixels.
- Nodes are a flat list sorted by id; the tree is `root` plus `children` of
  group content. Every node is listed exactly once and reachable; validation
  also checks asset references, sizes, crops and speeds.
- Crop lives on image content (`crop` in source pixels), not as a separate
  mask, which M3 adds.

### Animation (`walrus-core::anim`)

- Any animatable property is either a bare constant or
  `{ "keyframes": [{ time, value, easing }], "repeat": none | loop | ping_pong }`.
  Easing: linear, hold, ease_in, ease_out, ease_in_out, cubic_bezier
  (CSS-compatible solver).
- Every track answers `next_change(t)`: `Never`, `At(t)` (holds and
  between-loop rests), or `Continuous`. Evaluation folds these over the
  scene, so the host knows exactly when the next frame is due and sleeps in
  between. A scene that holds still for 5 s costs no frames for 5 s.

### Compiled scene cache (postcard)

- The host never parses JSON on a normal start. It loads
  `%LOCALAPPDATA%\Walrus\cache\scenes\<fnv64(path)>.bin`, a postcard
  `CompiledScene` stamped with the file's path, size and modification time.
  If the stamp or `CACHE_VERSION` differ, the host compiles `scene.json` once
  and rewrites the cache atomically. The studio will write the cache itself
  on save.
- Compilation drops hidden, disabled and fully transparent nodes, converts
  to radians and absolute asset paths, orders nodes depth first with subtree
  ends, marks which nodes animate, and records each asset's largest on-screen
  size so images are decoded no larger than needed.
- postcard is not self-describing, so animatable values have a separate
  binary form with no skipped fields (`BinRepr`).

### Evaluation and drawing

- `evaluate(scene, t, view, resources)` turns a compiled scene into the same
  `FrameSnapshot` the M1 renderer draws, plus `next_change`. The view maps the
  canvas onto each output with the wallpaper's fit mode and focal point, so a
  1920x1080 scene covers a portrait monitor the same way an image does.
- Groups are drawn into an offscreen layer (Rgba16Float) only when the result
  would differ otherwise: opacity below 1 with more than one item, or a
  non-normal blend mode. A group with a single normal child folds its opacity
  into the child.
- Static parts of an animated scene are drawn once into a cached layer and
  reused each frame (`DrawItem::Cached`): only top-level runs of static nodes
  that are complete (all images loaded), worth caching (more than one item or
  a group), and exact (at the bottom of the scene, or blending normally).
  Caches are keyed by output and an engine-wide epoch bumped on any image,
  size or config change, and freed as soon as a frame no longer uses them.
- Images sampled through a crop clamp to the crop rectangle in the shader, so
  bilinear filtering never bleeds in pixels from outside the crop.

### Animated images

- GIF, APNG and animated WebP are decoded once into one GPU texture per frame
  (no decoding while playing), downscaled to the size the wallpaper needs, and
  held to 256 MB per animation by shrinking the frames further. Frames shorter
  than 11 ms show for 100 ms, as browsers do. They loop forever and report
  their next frame time like keyframes do.

### Host scheduling

- Each output has its own `next_due`. The engine sleeps until the earliest due
  visible output; `Continuous` means one frame per refresh interval, capped at
  60 fps. Outputs that are covered or on a display that is off do not
  animate; they catch up when they become visible again.
- A scene is drawn only once all its assets are decoded, so it never appears
  piece by piece.

### Golden-image tests

- `crates/walrus-render/tests/golden.rs` renders scenes from
  `tests/golden/*.json` on WARP (the software rasterizer, identical on every
  machine) and compares them with reviewed PNGs: transforms, blend modes, group
  isolation, premultiplied alpha, mid-animation keyframes, a portrait cover
  fit, and a check that cached layers match direct drawing. Re-bless with
  `WALRUS_BLESS=1` after an intended change.

## Measurements (RX 5700 XT, 1080p60 + 1080x1920@75 portrait, `--ignore-occlusion`)

| Case | CPU (whole process) | Wakeups/s | Private | Notes |
| --- | --- | --- | --- | --- |
| M1 static image | 0.00% | 1.0 | 230 MB | unchanged |
| Scene, 60 fps continuous motion, both monitors | 5.2% | 255 | 282 MB | render thread only |
| Scene with a 1 Hz tick + GIF on portrait | 0.3% | 102 | 296 MB | |
| Scene with a 1 Hz tick | **100%** | 6 | 280 MB | AMD driver thread, see below; our threads 0.0% |

## Known issue: AMD driver thread spins after the animation pauses

Resolved by ADR 0007 (present through Direct3D 11). Anti-Lag was not the
cause; the trigger is any D3D12 program that draws.

On the development machine, a thread inside AMD's D3D12 driver
(`amdxc64.dll`, start offset `0x14b2f0`) takes a whole CPU core whenever the
host has presented at least three frames and then pauses for longer than about
a frame (a 1 Hz tick, or an animation that has finished). The host's own
threads are idle at that point.

What we know from sampling its stack and reading the driver code:

- The driver creates the thread on a present once an internal flag is set,
  at time-critical priority. It measures frame latency: for each frame it
  waits up to 200 ms on that frame's GPU fence and records CPU and GPU
  timestamps.
- When it has caught up with the last presented frame, the next frame's
  fence has never been submitted. The wait then returns at once and the
  thread polls the fence status with `Sleep(0)` until a new frame arrives.
  Games never stop presenting, so they never notice.
- It is not affected by present mode, frame latency, DXGI-from-visual
  swapchains, the frame-latency waitable object, recreating the swapchain,
  extra submissions after the present, or taking over Anti-Lag through
  AMD's Anti-Lag 2 SDK (enabled or disabled).
- The driver settings on that machine have Radeon Anti-Lag enabled
  (`KMD_DeLagEnabled = 1`) and the code sits in the driver's Anti-Lag
  ("Delag") area, so the likely trigger is that user setting. Static
  wallpapers (M1) present once per change and never reach three frames, so
  they are not affected.

Next step: confirm with Anti-Lag switched off. If that removes it, the host
will detect the setting and log a clear warning, and the documentation will
tell AMD users to exclude Walrus from Anti-Lag. If it does not, we need a
different mitigation before animated scenes ship.

## Consequences

- The scene format and its migration chain are now a compatibility promise.
- The renderer gained offscreen layers and a layer cache; their memory is
  counted in `layer_memory_bytes` and freed when unused.
- Continuous animation costs about 5% of one core at 60 fps across two
  monitors; profiling that render path is M6 work.
