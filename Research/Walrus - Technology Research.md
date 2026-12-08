---
tags: [walrus, research, tech-stack]
created: 2026-12-08
---
# Technology research (section A)
Back to [[Walrus - Research Index]]

Versions noted as of December 2026: wgpu is at v31, egui/eframe at 0.36, Slint at 1.17, Vello at 0.8. See [[Walrus - Sources]].

## Rendering and graphics API
| Option | Strengths | Weaknesses | Fit |
| --- | --- | --- | --- |
| **wgpu** (DX12 backend) | Safe Rust API; WGSL shaders validated by naga before they reach the driver; DX12, Vulkan, Metal backends; used in Firefox and many Rust engines; compute shaders for particles | Breaking release every ~12 weeks (v26 to v31 in about a year); some native features need unsafe `wgpu-hal` escape hatches (video texture import); small per-call overhead vs raw DX12 | **Chosen.** Our scenes are a few dozen draws per output, so the abstraction cost is negligible; safety and shader validation matter more, especially for user shaders |
| Raw Direct3D 12 (`windows` crate) | Full control: DirectComposition, dirty-rect present, video interop, HDR | Everything unsafe; Windows-only; you write your own resource tracking and barriers; months of extra work | Used only through `wgpu-hal` where needed |
| Direct3D 11 | Simplest Media Foundation interop; very mature | Windows-only, older model, no path to other OSes, no compute ergonomics like DX12/Vulkan | Used only inside the video decoder |
| Vulkan (`ash`) | Cross-platform, explicit | Verbose and unsafe; Windows video interop harder than with D3D; driver quality varies on Windows laptops | wgpu fallback backend only |
| Vello (GPU 2D vector) | Beautiful vector and text rendering | Self-described as beta in 2026 Q1; compute-heavy for an idle-sensitive app | Not now; revisit for vector-heavy widgets |

**Why wgpu over raw DX12:** the hard parts of this app are composition, masking, scheduling and Windows integration, not squeezing draw-call throughput. wgpu removes a large class of GPU bugs, and its `as_hal` escape hatch still lets us reach the underlying `ID3D12Device` for video interop.

## Window management
| Option | Notes | Fit |
| --- | --- | --- |
| winit | Great for normal app windows; owns the event loop; not designed for windows parented into Explorer's WorkerW/Progman, and its loop is not built around `MsgWaitForMultipleObjects` idle sleeping | Used by the studio (through eframe) only |
| **`windows` crate, own host windows** | Microsoft's official bindings; full Win32 + WinRT; we create one small child window per monitor inside the desktop window tree and hand its HWND to wgpu via raw-window-handle | **Chosen for the host** |

## Desktop UI frameworks (studio)
| Option | Strengths | Weaknesses | Fit |
| --- | --- | --- | --- |
| **egui + egui_dock** | Immediate mode makes complex editors (trees, inspectors, gizmos, undo) quick to build; native wgpu integration so the live preview renders inside the editor with the same device; huge widget ecosystem; MIT/Apache | Looks "tool-like" unless themed; redraws whole UI on each input (fine, only while the editor is open); accessibility improving but not native | **Recommended** |
| Slint | Declarative markup, polished look, low memory, good designer tooling | License is GPLv3, royalty-free with attribution, or paid; complex editor widgets (drag-drop trees, canvas gizmos) need more custom work; wgpu texture embedding is behind an unstable feature | Strong alternative if visual polish beats build speed |
| iced | Elm-style, wgpu-based, used by COSMIC | API still churns; fewer editor-grade widgets | Not chosen |
| Tauri / webview | Fast to style | Ships a browser engine; contradicts "Rust-native, lightweight" | Rejected |

The studio is a **separate process**, so its memory never counts against the idle wallpaper.

## Text and vector shapes
- **cosmic-text** for shaping, font fallback and system font discovery; **glyphon** as a reference/starting point for a wgpu glyph atlas (it tracks wgpu versions, so we may own the atlas code).
- Text is rasterized per output at that output's pixel size, so it is sharp on every DPI.
- **Signed distance fields** in shaders for rectangles, rounded rects, circles, rings, arcs and polygons (clock faces, shape masks, widget backgrounds). **lyon** tessellates arbitrary SVG-like paths.
- **resvg** rasterizes SVG assets at the needed size.

## Image processing
| Crate | Role |
| --- | --- |
| `image` (with zune-jpeg, image-webp, png, gif decoders) | Decode PNG, JPEG, WebP (still and animated), GIF, BMP, TIFF |
| fast_image_resize | SIMD downscale to output size before upload, so a 8K source does not sit in VRAM for a 1080p monitor |
| resvg | SVG |
| (optional) intel_tex / BC7 encode | Pre-compressed textures in the asset cache for large libraries; decision deferred to profiling |

AVIF and JPEG XL decoding pull in C or large dependencies; offered later as optional features.

## Video playback
| Option | Strengths | Weaknesses | Fit |
| --- | --- | --- | --- |
| **Media Foundation Source Reader + DXGI device manager** | Built into Windows; hardware decode (DXVA) of H.264 and, where the codec extension and GPU allow, HEVC, VP9, AV1; output is NV12 GPU textures; no DLLs to ship | Windows-only; container support limited to what Windows supports (MP4, MOV, MKV via extensions, WebM via extensions); codec availability varies per PC | **Chosen** |
| FFmpeg (ffmpeg-next / rsmpeg) with d3d11va | Plays nearly anything | LGPL DLLs, 50+ MB, C attack surface on user-supplied files | Optional plugin later (decision 3) |
| GStreamer | Powerful pipelines | Even heavier runtime | Rejected |

**Zero-copy path:** MF decodes on a D3D11 device on the same adapter into shared NT-handle textures; the render engine opens them in D3D12 and wraps them as wgpu textures through `wgpu-hal`; a shader converts NV12 to RGB. **Fallback path:** copy decoded frames through a staging buffer. The zero-copy path is the riskiest piece of the stack and is spiked first (see [[Walrus - Roadmap]]).

## Windows desktop integration
- Desktop embedding: the standard technique sends Progman the undocumented `0x052C` message so Explorer creates a WorkerW behind the icons, then parents our windows there. Windows 11 24H2 changed this window tree and Microsoft temporarily blocked 24H2 upgrades on PCs with wallpaper apps until vendors updated. This module is isolated and tested per Windows build.
- Monitors: `QueryDisplayConfig` (stable target IDs, device paths, rotation, refresh), `EnumDisplayMonitors` / `GetMonitorInfo`, `GetDpiForMonitor`, EDID physical size; events `WM_DISPLAYCHANGE`, `WM_DPICHANGED`, `WM_SETTINGCHANGE`, device notifications.
- Visibility: `SetWinEventHook` (foreground and location changes, no polling), `SHQueryUserNotificationState` (fullscreen D3D apps, presentation mode), DWM cloaking state, `MonitorFromWindow`.
- Power and session: `RegisterPowerSettingNotification` (AC/battery, display off, battery saver), `WTSRegisterSessionNotification` (lock/unlock, remote session).
- Media info: WinRT `GlobalSystemMediaTransportControlsSessionManager` through the `windows` crate.
- Tray, autostart (Run key or Task Scheduler), single-instance mutex.

## System monitoring
| Data | Source | Note |
| --- | --- | --- |
| CPU, RAM, network, uptime | sysinfo | Refresh only the parts requested |
| GPU utilization | PDH "GPU Engine" counters | What Task Manager uses; vendor-neutral |
| VRAM | DXGI `QueryVideoMemoryInfo` | Per adapter |
| Temperatures | Vendor APIs (NVML etc.) | Optional, not portable |
| Weather | HTTP via ureq to a provider (Open-Meteo needs no key) | Decision 8 |
| Calendar | ICS feed (icalendar crate) | Windows calendar API is restricted for desktop apps |

## Concurrency
Plain threads plus crossbeam-channel, not a full async runtime in the host: a platform/message thread, one render thread, one decode thread per active video, a small worker pool for decode/IO, and a provider scheduler. Network requests are rare and blocking-on-a-worker is enough. This keeps the binary small and wakeups explicit.

## Serialization and formats
- serde everywhere. **Scene format:** JSON (`scene.json`) inside a zip package `.walrus` with `assets/`; JSON because users and tools can read and diff it, and JSON Schema (schemars) gives editor validation. RON was considered (nicer for Rust) but is less shareable.
- **Settings:** TOML (`settings.toml`), hand-editable.
- **Versioning:** every file has `format_version`; loading runs a chain of pure migration functions `v1 -> v2 -> ...` with tests per step. Unknown fields from newer versions are preserved when possible.
- **Runtime loading (decided):** the host never parses JSON. When a scene is saved or imported, it is compiled to a compact postcard binary cache that the host memory-loads; the cache is always rebuildable from the JSON.

## Plugin architecture options
| Option | Verdict |
| --- | --- |
| Native Rust dylibs | Rejected: Rust has no stable ABI, a plugin crash kills the host, no sandbox |
| `abi_stable` dylibs | Workable but unsafe and still crash-coupled |
| Lua (mlua) | Easy scripting, but a C dependency and weaker sandbox story |
| **WASM via wasmtime (component model, WIT interfaces)** | Sandboxed, crash-isolated, language-agnostic, versioned interfaces. Costs several MB of binary and a few MB per instance; loaded only when a plugin is used. wasmi (interpreter) is a smaller alternative for low-frequency widgets |
| **Declarative templates + WGSL shader packages** | Covers most custom widgets, clocks and effects with no code at all; shaders are validated by naga |

Chosen: templates and shader packages from the start, WASM plugins in a later milestone. Plugins never touch the GPU directly; they emit engine primitives and data.
