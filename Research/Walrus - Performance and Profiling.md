---
tags: [walrus, performance]
created: 2026-12-08
---
# Performance, resource management and profiling
Back to [[Walrus - Research Index]]

## Idle strategy: render only when something changes
- Every content source and provider reports **`next_change(t)`**: never (static image), next video frame time, next second or minute (clock), next poll (widget), continuous (shader, particles, playing animation).
- The scheduler takes the earliest deadline over **visible** outputs and sleeps on `MsgWaitForMultipleObjects` with a waitable high-resolution timer. No polling loops, no busy waits.
- A static wallpaper renders once per output and then the host only wakes for OS events.
- Present with `Fifo` (vsync) and frame-latency waitable swapchains so we never queue extra frames.

## Visibility rules
| Situation | Detection | Default action |
| --- | --- | --- |
| Fullscreen app on a monitor | Foreground window covers the monitor rect (event hook, not polling) + `SHQueryUserNotificationState` | Pause that output only |
| Maximized windows cover the desktop | Window location events, union of window rects per monitor | Pause or 1 fps, per profile |
| Display off / session locked / remote desktop | Power and session notifications | Pause everything, release video decoders |
| On battery / battery saver | Power notifications | Switch to Power saving profile (configurable) |
| Specific apps running | Foreground process name list | User rules ("pause when game X runs") |

## Performance profiles
| Profile | Frame cap | Effects | Video | Widgets |
| --- | --- | --- | --- | --- |
| High quality | Monitor refresh | All | Full rate | Requested intervals |
| Balanced | 60 fps, adaptive | All, blur downsampled | Full rate, decoder paused when covered | Requested intervals, min 1 s |
| Power saving | 30 fps | Expensive effects off, particle count halved | 30 fps, paused when partly covered | Min 5 s |
| Paused | 0 | n/a | Decoders released | Providers stopped |

## GPU and memory management
- **Texture cache** with a VRAM budget (from DXGI `QueryVideoMemoryInfo`), LRU eviction, images downscaled to the largest output that shows them, mipmaps only where scaled down.
- Assets shared across outputs (mirror mode) are uploaded once.
- Offscreen targets come from a pool keyed by size and format, reused across frames.
- Video: decoder runs only when visible; frames stay on the GPU on the zero-copy path.

## Threads
Platform/message thread, one render thread, one decode thread per active video, worker pool for image decode and IO, provider scheduler. Idle threads block on channels; nothing spins.

## Measuring instead of assuming
| Tool | Measures |
| --- | --- |
| `tracing` spans + **Tracy** (feature-gated, off in release) | CPU time per system per frame, allocations |
| wgpu **timestamp queries** | GPU time per pass |
| **PIX for Windows** | GPU captures, DX12 pass inspection |
| **Windows Performance Recorder / Analyzer (ETW)** | CPU usage, context switches, **wakeups per second**, power |
| **PresentMon** | Frame pacing, present mode, dropped frames per output |
| Process private bytes / VRAM counters | Memory over time |

A small **benchmark harness** (`tools/bench`) runs reference scenes (static image, 4K video, clock-only, heavy mask/effect stack, three-monitor span) for a fixed time and records CPU %, GPU %, RAM, VRAM, wakeups/s and frame times. Each milestone has budgets checked against this harness. Proposed starting budgets, to be confirmed on your hardware in the first milestone:

- Static image, any number of monitors: ~0% CPU averaged over a minute, under 1 wakeup per second, under 60 MB RAM.
- Clock-only widget scene: one wake per second (or minute), under 0.5% CPU.
- 4K H.264 video on the hardware path: dominated by the GPU's video engine, low single-digit CPU %.

## Template scenes on the real GPU (2026-12-10, M10 pass)

`scene_cost` at 1920x1080, 240 frames, the editor's templates (`cargo run -p walrus-editor --example dump_templates`), AMD RX 5700 XT, release build:

| Template | CPU ms/frame | GPU ms/frame | Layer memory | Glyph atlas |
| --- | --- | --- | --- | --- |
| Blank | 0.013 | 0.045 | 0 | 0 |
| Digital clock | 0.039 | 0.046 | 0 | 0.3 MB |
| Analog clock | 0.402 | 0.354 | 4.0 MB | 0 |
| Ring clock | 0.380 | 0.432 | 6.1 MB | 0.3 MB |
| System monitor | 0.271 | 0.252 | 1.4 MB | 0.3 MB |

All are far inside a 16.7 ms frame; a scene is only redrawn when the evaluator says something changes (`NextChange`), so a clock does not cost 60 frames a second. The first system-monitor frame ranks fonts for 19.5 ms (off the render thread in the host, see M5). Host process memory with a scene shown is unchanged by M10 (the open question about the ~200 MB private figure stands).
