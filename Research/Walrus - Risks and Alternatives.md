---
tags: [walrus, risks]
created: 2026-12-08
---
# Risks and alternatives (section F)
Back to [[Walrus - Research Index]]

| Risk | Impact | Mitigation / alternative |
| --- | --- | --- |
| **Desktop embedding is undocumented.** It relies on Explorer's WorkerW/Progman windows; Windows 11 24H2 changed that tree and Microsoft held back 24H2 upgrades on PCs with wallpaper apps until vendors updated | A Windows update can break wallpapers overnight | Isolated in `walrus-platform`, tested per build including Insider builds, fallback strategies, clear error state |
| **Zero-copy video depends on wgpu-hal internals** (unsafe, changes with wgpu versions) | Extra maintenance every wgpu upgrade | Pin wgpu, upgrade deliberately; keep the copy path as a working fallback |
| **wgpu breaking releases** about every 12 weeks | Upgrade work | Upgrade on our schedule, not each release |
| **Codec availability varies.** HEVC and AV1 need Windows Store extensions and capable GPUs | Some user videos will not play | Detect and report clearly; optional FFmpeg plugin later (decision 3); recommend H.264/VP9 on import |
| **Advanced blend modes and stacked masks cost extra passes** | GPU cost on weak iGPUs | Layer caching, cost hints in the editor, profile-based limits |
| **Interactive wallpapers** (mouse reacting) need a global low-level mouse hook, since icons sit on top of our window | Hooks add latency risk and are flagged by some anti-cheat software | Out of scope initially (decision 7) |
| **HTML/web wallpapers** like Wallpaper Engine's need an embedded browser (CEF/WebView2) | Large memory and dependency cost | Not proposed; possible later as an optional isolated plugin |
| **Wallpaper Engine content/Workshop compatibility** | Users may expect it | Not proposed: proprietary format and ecosystem |
| **GPU utilization numbers** differ between PDH and vendor tools | Widget values may not match other tools exactly | Document the source; optional vendor provider |
| **Fullscreen detection edge cases** (borderless games, overlays, multiple monitors) | Wallpaper keeps rendering under a game | Several signals combined, per-app rules, per-monitor pausing |
| **Hybrid-GPU laptops**: monitors wired to the discrete GPU while we render on the integrated one, or the reverse | Wasted power or cross-adapter copies | Choose the adapter that drives each monitor; setting override (decision 6) |
| **egui look** may feel like a developer tool | Perception vs commercial apps | Custom theme from day one; Slint stays the fallback if you prefer polish over build speed |
| **WASM plugin overhead** (wasmtime adds several MB) | Bigger binary | Feature-gated, loaded only when a plugin is installed; wasmi as lighter alternative |
| **Scope.** Wallpaper Engine is years of work by a dedicated team | Timeline | Milestones deliver a usable app early; advanced features layer on top |

## Decisions that may need revisiting later
- Two processes vs one: if IPC proves painful for live editing, the studio could host the engine in-process while open. The crate split keeps this cheap.
- JSON vs a binary scene format: if huge particle or keyframe data makes JSON slow, add binary sidecar files inside the package.
- egui vs Slint: the studio is isolated behind IPC and the scene command API, so swapping UI frameworks would not touch the engine.
