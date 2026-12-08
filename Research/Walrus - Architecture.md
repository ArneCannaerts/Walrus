---
tags: [walrus, architecture]
created: 2026-12-08
---
# Architecture (section B)
Back to [[Walrus - Research Index]]

## Process model
Two processes, both built from the same engine crates.

- **walrus-host**: always running, no visible UI except a tray icon. Owns the desktop windows, the GPU device, the scene runtime and widget data. Target: a few tens of MB RAM and ~0% CPU when nothing animates.
- **walrus-studio**: library, editor, monitor manager and settings. Starts on demand, exits when closed. It links the engine crates and renders its **own** live preview in-process, so no textures cross processes. Committed changes go to the host over IPC.

Why two processes: the editor's UI toolkit, fonts and caches never sit in memory while you are just using the desktop, a UI crash cannot take the wallpaper down, and the host stays small enough to profile precisely.

## Module map
```mermaid
flowchart LR
  subgraph Studio["walrus-studio (on demand)"]
    UI["UI: library, editor,\nmonitor manager, settings"]
    PREV["Preview engine\n(same crates)"]
  end
  subgraph Host["walrus-host (always on)"]
    CFG["Config & persistence\npackages, settings, migrations"]
    SCN["Scene manager\nscenes, assignments, animation"]
    WID["Widget runtime\nproviders, bindings, clocks"]
    PLG["Plugin host\nWASM, shader packages"]
    MED["Media\nimages, video, texture cache"]
    REN["Render engine (wgpu)\ncompositor, masks, text, effects"]
    SCH["Frame scheduler +\nperformance manager"]
    PLT["Windows platform\nmonitors, visibility, power,\ndesktop host windows"]
  end
  UI -- "IPC: commands, scene edits" --> SCN
  SCN -- "status, monitor list" --> UI
  CFG <--> SCN
  PLG --> WID
  WID -- "bound values" --> SCN
  SCN -- "frame snapshot" --> REN
  SCN -- "asset requests" --> MED
  MED -- "GPU textures" --> REN
  PLT -- "monitor + visibility events" --> SCH
  PLT -- "HWND per output" --> REN
  SCH -- "render output N at time t" --> REN
  SCH -- "pause / throttle" --> WID
  SCH -- "pause / throttle" --> MED
```

## Responsibilities and boundaries
| Module | Owns | Talks to | Does not know about |
| --- | --- | --- | --- |
| Platform (Windows) | Desktop host windows in WorkerW, monitor enumeration and identity, visibility/power/session events, tray | Scheduler (events), Render (HWNDs) | Scenes, widgets |
| Monitor manager (in platform + scene) | Output list, identities, physical layout, assignment of scenes to outputs | Scene manager | GPU |
| Scene manager | Loaded scenes, node tree, animation evaluation, assignment of scenes to outputs, edit commands and undo history (studio side) | Config, Widgets, Media, Render | Win32, wgpu |
| Render engine | wgpu device, per-output surfaces, render graph, compositor, masks, blend, text, shapes, effects, layer caches | Receives immutable frame snapshots | Where values came from |
| Media | Decoders, texture cache with budgets, video clocks | Render (textures), Scheduler (next frame time) | Layers, masks |
| Widget runtime | Data providers (time, CPU, GPU, RAM, net, weather, media, calendar), subscription and interval management, binding evaluation, clock designs as templates | Scene manager (values), Plugin host | GPU |
| Plugin host | WASM instances, shader packages, manifests, permissions | Widget runtime, Render (validated WGSL) | Win32 |
| Config & persistence | Settings, scene packages, asset store, migrations, autosave | Scene manager | Rendering |
| Frame scheduler + performance manager | Per-output deadlines, profiles (High, Balanced, Power saving, Paused), visibility rules | Platform, Render, Media, Widgets | Scene contents |
| IPC | Typed messages over a named pipe (postcard) | Host and studio | Everything else |

## Communication rules
1. **Data flows one way into the renderer.** Each frame the scene manager produces an immutable `FrameSnapshot` per output (resolved transforms, opacities, mask parameters, text runs, texture handles). The render thread never reads mutable scene state, so there are no locks in the hot path.
2. **Commands, not shared state.** Editors and IPC send `SceneCommand`s (add layer, set property, reorder, ...). The same command type drives undo/redo, IPC and autosave.
3. **Channels between threads** (crossbeam). The platform thread posts events; the scheduler decides; the render thread executes.
4. **Traits at boundaries** (`Platform`, `ContentSource`, `DataProvider`, `Effect`) so Windows-specific code sits in one crate and other OS backends can be added later without touching the engine.

## Performance manager (summary)
Detailed in [[Walrus - Performance and Profiling]]. Every content source reports when it next changes; the scheduler sleeps until the earliest deadline among visible outputs. Static scenes render once and then cost nothing.
