---
tags: [walrus, decision]
created: 2026-12-08
status: decisions-settled, awaiting-architecture-approval
---
# Final recommendation and decisions (section G)
Back to [[Walrus - Research Index]]

## Why this stack
- **Rendering: wgpu on DX12.** The difficult parts of Walrus are composition, masking, scheduling and Windows integration, not raw draw-call throughput. wgpu gives a safe API, validated shaders (important once users write their own), compute for particles, and still lets us reach DX12 directly for video interop. Raw DX12 would cost months of unsafe resource-management code for no visible benefit; Vulkan is weaker on Windows video interop.
- **UI: egui in a separate studio process.** An editor with layer trees, inspectors, gizmos and undo is egui's strength, and its wgpu integration lets the editor preview use the exact same renderer. Because it lives in its own process, it costs nothing while you are just using your desktop.
- **How the engine works:** scene data → animation and bindings evaluated for time *t* → immutable snapshot per monitor → render graph that isolates only what needs it → per-monitor swapchain. See [[Walrus - Scene, Layers and Masking]].
- **How multi-monitor works:** one window and swapchain per monitor, identity-based configuration, explicit coordinate spaces including a millimetre-based physical layout for spanning, per-monitor pacing and pausing. See [[Walrus - Multi-Monitor Design]].
- **How it stays light:** render only on `next_change`, sleep on OS waits, pause per monitor when covered, shared data polling, layer caching, downscaled textures, studio out of process. Verified with Tracy, ETW and PresentMon against budgets. See [[Walrus - Performance and Profiling]].
- **How it grows:** new content kinds implement `ContentSource`, new data implements `DataProvider`, new clocks and widgets are templates, new effects are WGSL packages, third-party code arrives as sandboxed WASM. None of these require editing the core renderer.

## Why this beats the alternatives
| Alternative | Why not |
| --- | --- |
| Raw DX12 renderer | Same result on screen, far more unsafe code, Windows lock-in |
| Single process with built-in editor | Editor memory and crash risk always present |
| One window across all monitors | Breaks mixed refresh rates, wastes pixels, cannot pause per monitor |
| FFmpeg by default | 50+ MB of C DLLs and licence obligations for formats most users never need |
| Native Rust dylib plugins | No stable ABI, no sandbox, a plugin crash kills the wallpaper |

## Decisions (settled with Arne on 2026-12-08)
| # | Topic | Decision | Why |
| --- | --- | --- | --- |
| 1 | UI framework | **egui** + egui_dock | Free (MIT/Apache), fastest editor development, shares the wgpu renderer for live preview |
| 2 | Licence | Personal use, possibly open source on GitHub later; dual **MIT/Apache-2.0** | Compatible with every chosen crate |
| 3 | Video | **Media Foundation only** | Most efficient: built into Windows, hardware decode, nothing extra to load |
| 4 | Minimum Windows | **Windows 10 22H2** and Windows 11 | Arne runs Windows 10; primary test machine |
| 5 | Scene format | **JSON package for editing/sharing + compact binary cache (postcard) that the host loads** | The host never parses JSON at runtime; the cache is rebuilt only when a scene changes |
| 6 | GPU selection | Follow the GPU that drives each monitor | Desktop PC, so no hybrid-GPU concerns |
| 7 | Interactive wallpapers | **Out of scope** for now | No global mouse hook |
| 8 | Weather | **Open-Meteo** | No API key |
| 9 | Plugins | Templates + WGSL shader packages first, **WASM in M9** | Covers most custom widgets with zero runtime overhead; code plugins later |

> [!warning] Waiting for approval
> Nothing has been created, installed or initialized. Implementation starts with M0 only after explicit approval of this architecture.
