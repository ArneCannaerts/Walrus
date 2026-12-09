# ADR 0007: Present through Direct3D 11

Status: accepted, 2026-12-09

## Context

ADR 0003 recorded a known issue: on the development machine (RX 5700 XT), a
thread inside AMD's D3D12 driver (`amdxc64.dll+0x14b2f0`) takes a whole CPU
core whenever the host has presented a few frames and then pauses: a clock
between ticks, an animation that has ended, an animated scene covered by
windows (covered outputs stop animating). The suspected trigger, Radeon
Anti-Lag, turned out not to be the cause.

Findings, each measured with `walrus-bench` on the development machine:

- Turning off Radeon Anti-Lag, the in-game overlay and metrics tracking
  (`amdihk64.dll` still loads into the process) changes nothing.
- A bare D3D12 program (no wgpu) that clears and presents never spins. The
  same program spins as soon as its frames contain a draw call: two frames
  that draw, presented, then a pause, and one core stays at 100% until the
  next present. Presenting from a second queue that only copies does not
  help (the trigger is per device, and a process has one D3D12 device per
  adapter).
- The same program drawing with D3D12 into a shared texture and presenting
  it through a D3D11 device that only copies never spins.

So the trigger is in the driver and applies to every D3D12 program that
draws. It would make every clock wallpaper, and every animated wallpaper
behind open windows, hold a core at 100% on AMD GPUs.

## Decision

Rendering stays on wgpu (D3D12). Presentation moves to Direct3D 11:

- One `Presenter` per GPU: a D3D11 device on the same adapter (found by
  LUID), multithread-protected, frame latency 1, and one fence shared
  between the two devices. It is created with the first output, so
  offscreen use (tests, previews, `scene_cost`) never creates it.
- Each `OutputSurface` owns a D3D11 flip-model swapchain (two buffers,
  `FLIP_DISCARD`, `B8G8R8A8_UNORM`) and a texture created on wgpu's D3D12
  device as a shared, simultaneous-access, typeless BGRA texture, opened on
  the D3D11 device and wrapped as a wgpu texture. The compositor draws into
  it through the same sRGB view as before.
- `present_frames` keeps its signature and its purpose:
  1. the D3D12 queue waits (GPU-side) until D3D11 has finished copying the
     previous frames;
  2. wgpu submits, and the render thread waits for the GPU on the CPU;
  3. D3D11 copies every output's texture into its back buffer, signals the
     shared fence, and the render thread waits for that too;
  4. every swapchain presents.
  The CPU waits keep the M0 rule that nothing is pending on the GPU at
  `Present` (waiting is cheaper than letting drivers busy-wait inside it;
  without the second wait, 1080p60 video took 5.0% instead of 3.3%).
- Simultaneous access means no state transitions between the devices: the
  texture decays to `COMMON` after each submission and is promoted to a
  render target implicitly, so wgpu is told it already is one and issues no
  barriers for it.
- A removed D3D11 device marks the presenter lost; the host then rebuilds
  the renderer, as for a lost D3D12 device.

Platforms other than Windows keep the plain wgpu swapchain
(`surface_portable.rs`).

## Measurements

RX 5700 XT, 1080p60 landscape plus 1080x1920@75 portrait, whole host
process, `--ignore-occlusion`, 10 s after 6 s of warm-up.

| Case | Before | After |
| --- | --- | --- |
| Scene with a 1 Hz tick | 100% CPU, 306 MB private | **0.00%**, 238 MB |
| Animation that ended (at rest) | 100%, 275 MB | **0.00%**, 202 MB |
| 60 fps rotation on both monitors | 4.7% CPU, 4.0% GPU, 309 MB | 1.3 to 2.3% CPU, 2.3% GPU, 239 MB |
| 1080p60 video on both monitors | 3.6% CPU, 453 MB (ADR 0004) | 3.3 to 4.4% CPU, 378 to 388 MB |

The test program `walrus-render/examples/present_idle.rs` reproduces the
issue (`present_idle 10 20 draw` under `walrus-bench`): 100% of a core at
rest before, 0% now. Private memory went down by about 70 MB, mostly
because the D3D12 swapchains and their latency machinery are gone; the
extra texture per output (8 MB at 1080p) and the D3D11 device cost less.
The extra copy is about 0.1 ms of GPU at 4K. The picture was checked by
capturing both outputs (`capture_desktop`): a text scene and a test video,
both monitors, identical colours to the offscreen render.

## Consequences

- `OutputSurface` and `present_frames` are Windows-specific
  implementations behind the same API; callers did not change.
- Every frame costs one more full-output copy on the GPU and one more CPU
  wait. Both are small next to the core the driver spent.
- If AMD fixes the driver, presenting from D3D12 again is a local change in
  `surface.rs`; the issue can be re-checked with `present_idle`.
- The memory budget discussion (ADR 0001) gets a little better, not worse.
