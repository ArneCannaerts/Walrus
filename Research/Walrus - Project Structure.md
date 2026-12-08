---
tags: [walrus, architecture, structure]
created: 2026-12-08
---
# Project structure (section D)
Back to [[Walrus - Research Index]]

A Cargo workspace with 8 library crates and 2 apps. Enough separation that Windows code, GPU code and data code are independent, without a crate per feature.

```text
Walrus/
├─ Cargo.toml                 # workspace, shared dependency versions, lints
├─ crates/
│  ├─ walrus-core/            # ids, math (glam), colour, time, errors, Animatable<T>, easing
│  ├─ walrus-scene/           # scene data model, serde, JSON schema, versioning + migrations,
│  │                          # validation (mask cycles), commands + undo, animation evaluation
│  ├─ walrus-render/          # wgpu device, per-output surfaces, render graph, compositor,
│  │                          # blend modes, masks, SDF shapes, text atlas, effects, particles,
│  │                          # layer caches, offscreen pool
│  ├─ walrus-media/           # image decode/resize, texture cache, animated images,
│  │                          # video (Media Foundation) + interop, asset store
│  ├─ walrus-widgets/         # DataProvider trait, built-in providers, scheduler,
│  │                          # binding/format engine, clock designs, widget templates
│  ├─ walrus-platform/        # Platform trait + Windows impl: desktop host windows (WorkerW),
│  │                          # monitor enumeration/identity/events, visibility, power, tray
│  ├─ walrus-plugin/          # plugin manifests, shader packages, WASM host (later milestone)
│  └─ walrus-ipc/             # host<->studio message types, named pipe transport
├─ apps/
│  ├─ walrus-host/            # background engine: wires crates, scheduler, perf manager
│  └─ walrus-studio/          # egui app: library, editor, widget browser, monitor manager, settings
├─ assets/                    # built-in clock designs, widget templates, shaders, sample wallpapers
├─ docs/                      # architecture, ADRs (decision records), file format spec
├─ tools/bench/               # performance harness and reference scenes
└─ tests/                     # golden-image tests, multi-monitor layout fixtures
```

## Responsibilities
| Crate | Responsibility | Depends on |
| --- | --- | --- |
| walrus-core | Shared primitives, no IO | — |
| walrus-scene | What a wallpaper *is*; pure data and pure functions, fully unit-testable | core |
| walrus-render | How a frame is drawn; receives snapshots, knows nothing about Windows | core, scene (snapshot types) |
| walrus-media | Turning files into GPU textures efficiently | core, render (texture types) |
| walrus-widgets | Turning the world (time, CPU, weather) into values | core, scene (binding types) |
| walrus-platform | Everything Windows-specific behind a trait | core |
| walrus-plugin | Loading and sandboxing third-party content | core, scene, widgets |
| walrus-ipc | Wire protocol | core, scene |
| walrus-host | Composition root of the background process | all |
| walrus-studio | Composition root of the editor | all except platform host windows |

Rules: only `walrus-platform` and the Media Foundation module in `walrus-media` may use `windows`; `unsafe` is confined to those plus the wgpu-hal interop module, each with documented invariants. Architecture decisions are recorded as ADRs in `docs/` so approved decisions are never changed silently.
