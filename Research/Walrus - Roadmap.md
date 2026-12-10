---
tags: [walrus, roadmap]
created: 2026-12-08
---
# Development roadmap (section E)
Back to [[Walrus - Research Index]]

Each milestone ends with a working app. Risky technology is tested first (M0) so a surprise cannot invalidate the architecture later.

```mermaid
flowchart LR
  M0[M0 Risk spikes] --> M1[M1 Minimal engine] --> M2[M2 Scene + compositor] --> M3[M3 Masking]
  M2 --> M4[M4 Video + monitor modes]
  M2 --> M5[M5 Text, widgets, clocks]
  M3 --> M7
  M4 --> M6[M6 Studio: library, monitors, settings]
  M5 --> M6 --> M7[M7 Studio: editor] --> M8[M8 Effects, shaders, particles] --> M9[M9 Plugins] --> M10[M10 Release polish]
```

## M0: Risk spikes and harness
- **Builds:** throwaway spikes (not product code) for (1) a wgpu DX12 swapchain inside the desktop WorkerW on Windows 10 22H2, 11 23H2, 24H2, 25H2; (2) Media Foundation hardware decode into a wgpu texture through shared handles; (3) the benchmark harness.
- **Modules:** platform, media, render (spike level), tools/bench.
- **Challenges:** undocumented desktop window tree; D3D11↔D3D12 sharing through wgpu-hal.
- **Dependencies:** none.
- **Verified by:** colour fill visible behind icons on every tested build; 4K video plays with measured CPU %; written ADR choosing zero-copy or copy path.

## M1: Minimal engine
- **Builds:** host app with tray, monitor enumeration + identity, one window per monitor, static images with Cover/Contain/Center/Tile + focal point, per-monitor assignment from a TOML/JSON config, fullscreen pause, hotplug handling.
- **Modules:** core, platform, render, media, host.
- **Challenges:** debounce and diff of display changes; DPI awareness; zero idle cost.
- **Dependencies:** M0.
- **Verified by:** manual test matrix (landscape + portrait, 100% + 150% DPI, 60 + 144 Hz, unplug/replug, sleep/resume); harness shows ~0% idle CPU; unit tests for fit math and identity matching.

## M2: Scene model and compositor
- **Builds:** scene data model, JSON package format with `format_version` and migrations, layers with transform/crop/opacity/blend/groups/visibility/lock/duplicate, animated images, keyframe animation, frame scheduler with `next_change`, layer caching.
- **Modules:** scene, render, media, host.
- **Challenges:** isolation rules in the render graph; correct premultiplied blending; scheduler correctness.
- **Dependencies:** M1.
- **Verified by:** golden-image tests (offscreen render compared with reference PNGs within tolerance); serialization round-trip and migration tests; harness budgets.

## M3: Masking
- **Builds:** image, alpha, shape, gradient, layer and clipping masks; add/subtract/intersect/difference; opacity, invert, feather; animated masks; cycle detection.
- **Modules:** scene, render.
- **Challenges:** cost of multiple masks; dependency ordering between layers.
- **Dependencies:** M2.
- **Verified by:** golden images per mask type and combination; validation tests for cycles; GPU time per mask from timestamps.

## M4: Video and multi-monitor modes
- **Builds:** production video pipeline (MP4/H.264, HEVC/VP9/AV1 where the PC supports them), looping, pause when hidden; Independent, Spanned (physical and desktop layout), Mirrored, Custom groups; layout profiles; per-output pacing.
- **Modules:** media, render, scene, platform.
- **Challenges:** keeping one video in sync across outputs with different refresh rates; physical size data missing on some monitors.
- **Dependencies:** M2 (M0 for the video path).
- **Verified by:** span alignment tests on layout fixtures (pure math); PresentMon pacing per output; harness CPU for 4K video.

## M5: Text, widgets and clocks
- **Builds:** text rendering, data providers (time, CPU, GPU, RAM, network, uptime, media, weather, calendar, custom text, image), binding/format engine, 5-6 clock designs, world clock, widget anchors per monitor/canvas/span.
- **Modules:** widgets, render, scene.
- **Challenges:** glyph atlas per DPI; shared polling; time-zone correctness.
- **Dependencies:** M2.
- **Verified by:** provider tests (one poll for many subscribers, stops when hidden); DST/time-zone unit tests; golden images for clock designs; wakeups/s for a clock-only scene.
- **Status (2026-12-09):** done except `gpu`, `media`, `calendar` providers and widget anchors per monitor/span (placement is by node position for now); see [[Walrus - Widgets and Clocks]] and ADR 0008. Wake-ups of the running host still to be measured with the displays on (`tools/measure-host.ps1`).

## M6: Studio part 1
- **Builds:** egui studio app: wallpaper library (browse, import, categories, preview, presets), monitor manager (live arrangement, physical layout, mode setup), settings (profiles, startup, rules); IPC to host.
- **Modules:** studio, ipc, scene, host.
- **Challenges:** live preview with the same engine; IPC robustness when host restarts.
- **Dependencies:** M4, M5.
- **Verified by:** end-to-end flows done by hand from a written checklist; IPC tests; studio closed = host memory unchanged.
- **Status (2026-12-10):** built and pushed: `walrus-config` (settings, edit API, profiles, `[behavior]`), `walrus-ipc` + per-user named pipe, host honours battery / covered / max_fps and switches profile by connected monitors, studio with monitors map, library (thumbnails, drag and drop, new clock/widget), settings (behaviour, autostart, profiles, host control). Not yet: video thumbnails, categories, presets beyond the clock designs, live preview with the real engine (thumbnails use WARP). Deviations (eframe glow, WARP previews) are in ADR 0009. Hand checklist: `docs/manual-tests-m6.md`. Memory (release, 2026-12-10): host 200 MB private, unchanged with the studio open or closed; studio 101 MB while open.

## M7: Studio part 2, the editor
- **Builds:** canvas with drag/rotate/scale gizmos, layer hierarchy with drag-and-drop, properties panel generated from schemas, mask editing on canvas, widget browser, undo/redo via commands, import/export `.walrus` packages, templates.
- **Modules:** studio, scene.
- **Challenges:** editor UX quality; undo for every command; large asset imports.
- **Dependencies:** M3, M6.
- **Verified by:** command/undo property tests (apply then undo returns identical scene); usability checklist on real compositions.
- **Status (2026-12-10):** built: `walrus-editor` crate (Editor with undo gestures, geometry for gizmos and picking, property schema with keyframes, masks, `.walrus` packages, templates) and the studio editor page (canvas move/rotate/scale gizmos, layer tree with drag and drop, schema-driven properties, mask outlines with handles, widget browser, timeline with keyframes, import/export, templates, picture/video import). Verified by 29 crate tests including 12 seeded random edit sequences that undo to the start and redo to the end, plus 7 studio tests that play scripted pointer input into the real canvas code. Not yet: easing curves, editing several layers at once, snapping, hand editing of bindings. Preview uses WARP (decision in ADR 0010). Hand checklist: `docs/manual-tests-m7.md`. Host unchanged, so host memory is as at M6.

## M8: Effects, shaders and particles
- **Builds:** per-layer effects (blur, shadow, glow, colour), WGSL shader layers and effects with parameter schemas, GPU particle systems.
- **Modules:** render, scene, plugin (shader packages).
- **Challenges:** cost control per profile; validating user shaders.
- **Dependencies:** M2.
- **Verified by:** golden images; GPU timestamps against budgets; invalid shader packages rejected without crashing.

## M9: Plugin system
- **Builds:** WASM component host (WIT interfaces) for data providers and widget logic, permissions (network, file read), plugin SDK and docs.
- **Modules:** plugin, widgets.
- **Challenges:** API stability and versioning; memory per instance.
- **Dependencies:** M5.
- **Verified by:** sample plugins; a crashing or looping plugin is stopped without affecting the host; memory per plugin measured.

## M10: Release polish
- **Builds:** installer and updater, autostart, crash reports (local), localization, accessibility pass, documentation, performance tuning pass.
- **Verified by:** clean-machine install tests on Windows 10 and 11; full harness run against budgets.
- **Status (2026-12-10):** done except what depends on M8/M9 and what needs other machines (ADR 0011, checklist `docs/manual-tests-m10.md`): per-user install/uninstall scripts and packaging (`tools/package.ps1`, tested into a scratch folder), opt-in update check (never installs), local crash reports (`walrus-diag`), Dutch localization of the sidebar, Settings and tray menu (`walrus-i18n`; other pages still English), accessibility (accesskit, labels on hand-drawn editor widgets, interface size, high contrast), README, user guide and building notes, template cost numbers (all under 0.5 ms per frame). Not done: clean-machine install tests, signed installer/MSI, remaining translations, real screen-reader testing, docs for effects and plugins.
