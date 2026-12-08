# ADR 0001: M0 risk spikes: desktop embedding, zero-copy video, harness

- Status: accepted
- Date: 2026-12-08
- Milestone: M0 (see `Research/Walrus - Roadmap.md`)

## Context

M0 tests the risky technology before any product code exists, so a surprise
cannot invalidate the approved architecture later. Three questions:

1. Can our own wgpu (DX12) windows sit behind the desktop icons on every
   monitor of the target system?
2. Can hardware-decoded video reach wgpu without CPU copies (the "zero-copy
   path"), or do we need the copy path?
3. Can we measure CPU, wakeups, memory and GPU engine use repeatably, so
   every later milestone is checked against budgets?

Test machine: Windows 10 22H2 (19045), AMD Radeon RX 5700 XT, two monitors
(one landscape, one portrait).

## Decisions

### 1. Desktop embedding: classic WorkerW, Progman fallback for 24H2

`walrus-platform::desktop` sends `0x052C` to Progman, then parents one
`WS_CHILD` output window per monitor to the WorkerW that follows the window
holding `SHELLDLL_DefView`. On Windows 11 24H2 ("raised desktop") the plan is
to parent to Progman below `SHELLDLL_DefView` instead.

- Verified on Windows 10 22H2: the WorkerW covers the virtual desktop
  (0,-663)–(3000,1257). Both monitors show the test pattern behind the icons,
  and a PrintWindow capture confirms it.
- **Not tested yet:** the 24H2 path. It is implemented from public
  descriptions and needs a Windows 11 24H2 machine before release (M10).
- Monitor identity is built from QueryDisplayConfig (EDID manufacturer and
  product, connector, device path), with the GDI monitor rect as the
  authoritative geometry. DisplayConfig reports the unrotated size for
  rotated monitors.

### 2. Video: the zero-copy path

Media Foundation SourceReader decodes on a D3D11 device created on the same
adapter (by LUID) as the wgpu DX12 device. The video processor outputs
BGRA, and each frame is copied GPU to GPU into one of four shared NT-handle
textures. D3D12 opens them and wraps them as wgpu textures through
`wgpu-hal`. Two shared fences order the work: frame ready (D3D11 signals,
the render queue waits) and slot released (the render queue signals, the
decoder waits). Pacing is by presentation timestamp.

- Verified: 1080p60 renders at exactly 60.0 fps with every frame distinct, on
  a hardware decoder. Colour bars are correct within the encoder's colour
  matrix.
- The copy path (CPU readback) is not needed and is not built.
- All unsafe interop lives in `walrus-render::interop` and
  `walrus-media::video::mf`.

### 3. Present: wait for the GPU before `Present`

**Finding.** At first, video on the desktop cost 15–25% of one core, almost
all of it on the render thread, and decoding was not the cause
(`mf_cost`: 0.3–1.4 ms of CPU per frame). Without admin rights for ETW, a
small in-process sampler (`walrus-media/examples/common/sampler.rs`) showed
that AMD's D3D12 driver busy-waits inside `IDXGISwapChain::Present`. It polls
with `Sleep(0)` and `QueryPerformanceCounter` while GPU work for the frame,
or the previous present, is still pending. That cost 0.6–3 ms of CPU per
present, even for a solid colour. Mailbox, Immediate, frame latency 2,
DirectComposition (`DxgiFromVisual`) and a single output all showed the same
behaviour.

**Decision.** `walrus_render::present_frames`:

1. submits all outputs' work in one submission,
2. waits on the fence (a kernel event, so the thread sleeps),
3. presents each output, waiting on an empty submission between presents.

The compositor gained `begin_frame()` so that several outputs can be encoded
into one submission.

**Cost.** The render thread blocks for the GPU time of the frame, under 1 ms
for a wallpaper. That adds latency only, which does not matter for a
wallpaper.

### 4. Benchmark harness

`tools/walrus-bench` runs a command for a warm-up and measurement window.
It reports these as one JSON line:

- CPU % of one core
- context switches per second (wakeups)
- threads, private and working-set memory
- GPU 3D and video-engine utilisation (PDH `GPU Engine` counters filtered by
  pid)
- with `--threads`, the hottest threads by CPU and wakeups

It uses no admin rights.

## Measurements (release build, two monitors, 20 s windows)

| Scenario | CPU (% one core) | Wakeups/s | Private MB | GPU 3D | GPU video |
|---|---|---|---|---|---|
| 4K30 H.264, before fix | 15–25 | ~1300 | ~1000 | 2.5% | 25% |
| 4K30 H.264, after fix | **2.0–2.4** | 1270–1760 | ~1000 | 4% | 25% |
| 1080p60 H.264, before fix | 20–22 | ~2340 | ~450 | 3.5% | 17% |
| 1080p60 H.264, after fix | **5–8** | 2600–3000 | ~445 | 5.7% | 17% |
| Test pattern, no video, 60 fps | 3.1 | ~1200 | 250 | 4% | 0 |

Against the proposed budget, 4K hardware video ("low single-digit CPU %")
passes.

## Open issues carried forward

- **Memory is far above the "few tens of MB" host target.** A wgpu DX12
  process with two swapchains is already about 250 MB private and 165 MB
  working set on this machine, and that is the driver's and runtime's
  baseline. 4K video adds about 730 MB private, mostly Media Foundation's
  decoder and processor surface pools. M1 will measure the idle host with a
  static image. If DX12 alone keeps it above budget, the budget needs
  revisiting with Arne. We will not silently change it. Video memory
  reduction (NV12 slots, a smaller decoder pool, our own D3D11 video
  processor) belongs to M4.
- **Wakeups.** Most of them come from driver and Media Foundation threads,
  about 40 per frame. The render thread itself wakes about 4 times per
  frame. The platform thread's out-of-context `EVENT_OBJECT_LOCATIONCHANGE`
  hook also receives cursor-move events while the mouse moves (up to
  several hundred per second). They are filtered cheaply, and only while
  the user is active.
- **1080p60 costs about twice as much CPU per frame as 4K30.** This is
  probably present pacing at the display's own rate. Revisit with
  PresentMon in M4; a frame-rate cap option is the fallback.
- **The 24H2 desktop path** is untested (see decision 1).
- **One present per monitor.** A single swapchain spanning the WorkerW would
  halve present calls on one-GPU systems. It conflicts with "follow the GPU
  that drives each monitor" and with per-monitor pause, so it is not
  pursued. It is recorded here only as an option.

## Notes on dependencies

- `windows` 0.62 is pinned to the version `wgpu-hal` 31 uses, so D3D12
  interface types are shared between our interop code and wgpu without
  conversion.
- wgpu 31 with the FXC compiler (it ships with Windows; no DXC DLL to
  bundle).
- `WGPU_*` environment variables (for example
  `WGPU_DX12_PRESENTATION_SYSTEM`) override the backend options, for
  diagnosis only.
