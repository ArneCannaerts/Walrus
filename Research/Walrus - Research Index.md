---
tags: [walrus, research, moc]
created: 2026-12-08
status: decisions-settled, awaiting-architecture-approval
---
# Walrus: research and architecture proposal

> [!important] Phase 1 only
> This is the research and architecture proposal. No code, project files, repository setup or dependencies until the architecture is explicitly approved.

## Recommendation in one paragraph
Build Walrus as a Rust workspace with **two processes**: a small always-on **host** that renders wallpapers with **wgpu on Direct3D 12**, and an on-demand **studio** (library + editor) built with **egui**. Windows integration goes straight through Microsoft's **`windows`** crate, hardware video through **Media Foundation**, and extensibility through declarative templates and WGSL shader packages first, with **WebAssembly** plugins for code later.

## Notes
1. [[Walrus - Technology Research]]: crate-by-crate comparison and the chosen stack (section A)
2. [[Walrus - Architecture]]: modules, processes and how they talk (section B)
3. [[Walrus - Scene, Layers and Masking]]: scene model, compositor, masks, effects
4. [[Walrus - Widgets and Clocks]]: data providers, bindings, clock designs, extensibility
5. [[Walrus - Multi-Monitor Design]]: coordinate systems, modes, DPI, hotplug (section C)
6. [[Walrus - Performance and Profiling]]: idle strategy, performance profiles, measurement
7. [[Walrus - Project Structure]]: workspace layout and responsibilities (section D)
8. [[Walrus - Roadmap]]: milestones with scope, challenges and verification (section E)
9. [[Walrus - Risks and Alternatives]]: honest trade-offs and limits (section F)
10. [[Walrus - Final Recommendation and Decisions]]: section G plus the decisions that need Arne
11. [[Walrus - Sources]]

## Stack at a glance
| Concern | Choice | Main reason |
| --- | --- | --- |
| GPU rendering | wgpu, DX12 backend (Vulkan fallback) | Safe Rust API over DX12, shader validation, keeps other OSes open |
| Wallpaper windows | `windows` crate, hand-written host windows | They live inside Explorer's window tree, which winit is not built for |
| Editor UI | egui + egui_dock | Fastest route to a dense, dockable editor that shares the wgpu device |
| Text | cosmic-text shaping + own glyph atlas | Full Unicode shaping, system fonts, per-monitor DPI |
| Shapes and masks | SDF shaders, lyon for arbitrary paths | Crisp at any scale, cheap, animatable |
| Images | `image` (PNG, JPEG, WebP, GIF), resvg (SVG), fast_image_resize | Pure Rust, mature, SIMD resize |
| Video | Media Foundation, D3D11 hardware decode | Ships with Windows, GPU decode, nothing to bundle |
| System data | sysinfo, PDH GPU counters, WinRT media session API | Vendor-neutral, same sources Task Manager uses |
| Time zones | jiff | Correct DST, bundles tzdb on Windows |
| Formats | JSON package for editing + binary cache the host loads, TOML settings | Shareable source, near-zero load cost at runtime |
| Plugins | Templates + WGSL first, WASM (wasmtime) later | Sandboxed, crash-isolated, stable ABI |
| Profiling | tracing + Tracy, wgpu timestamps, ETW/WPA, PresentMon | Budgets are measured, not assumed |
