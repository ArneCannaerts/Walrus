---
tags: [walrus, architecture, rendering, masking]
created: 2026-12-08
---
# Scene, layers and masking
Back to [[Walrus - Research Index]] · related: [[Walrus - Architecture]], [[Walrus - Widgets and Clocks]]

## Scene model (pure data, serializable)
A wallpaper is a **Scene**: a canvas size plus a tree of **Nodes**, stored in an arena (stable IDs, cheap reordering, no pointer cycles).

```text
Scene
├─ canvas: { width, height, background }       // design space in canvas units
├─ assets: [AssetRef]                          // images, videos, fonts, shaders
├─ nodes: Arena<Node>
└─ root: NodeId

Node
├─ id, name, enabled, visible, locked          // locked = editor only
├─ transform: { position, anchor, rotation, scale, skew }   // relative to parent
├─ crop: Rect (in source pixels)
├─ opacity, blend_mode
├─ masks: [Mask]                               // see below
├─ effects: [EffectInstance]                   // blur, glow, color grade, shader
├─ content: Content                            // one of the kinds below
├─ children: [NodeId]                          // groups are nodes with children
└─ every numeric/colour property is Animatable<T>
```

**Content kinds** (each is an implementation of a `ContentSource` trait, so new formats are new implementations, not engine changes):
Image, AnimatedImage (GIF, APNG, animated WebP), Video, Solid/Gradient, Shape (SDF), Text, Shader (WGSL with a parameter schema), Particles (GPU compute), WidgetInstance, Group.

**Animatable<T>** = constant | keyframes with easing | binding to a data value (for example `time.seconds`, `cpu.total`) | expression. Animation evaluation is a pure function `(scene, time, data) -> resolved values`, which makes it testable and lets the scheduler ask "when does this next change?".

## How scene, renderer and widgets interact
1. Scene manager evaluates animations and bindings for time *t* and produces a `FrameSnapshot` per output.
2. The **render graph compiler** turns the snapshot into passes. It only creates an offscreen target when a subtree actually needs isolation (group opacity below 1, non-trivial blend mode, masks, effects). Everything else draws straight into the output.
3. Widgets never draw themselves. A widget is a template subtree of ordinary nodes whose properties are bound to data providers (see [[Walrus - Widgets and Clocks]]). The renderer sees only nodes.

## Compositing
- Linear colour, premultiplied alpha, sRGB output (HDR output is a later option).
- Blend modes: Normal, Add, Multiply, Screen use fixed-function blending (no extra cost). Overlay, Soft light, Hard light, Color dodge/burn, Difference, Hue/Saturation/Color/Luminosity need the backdrop, so the compositor copies the backdrop region and blends in a shader. This costs one extra pass per such layer; the editor shows it in the layer's cost hint.
- **Layer caching:** subtrees that do not change (static images, a masked composition that is not animated) are rendered once into a cached texture per output and re-used until a property changes. A typical "static background + animated clock" scene then costs one textured quad plus the clock per frame.

## Masking (core rendering feature)
Every node has a list of masks. Each mask produces a single-channel coverage texture (R8 or R16F) in the node's space, and the list is folded together.

| Mask type | Source of coverage |
| --- | --- |
| Image mask | Luminance or alpha of an image asset |
| Alpha mask | Alpha of the node's own content (with threshold/feather) |
| Shape mask | SDF shape: rect, rounded rect, ellipse, polygon, star, ring, path (lyon) |
| Layer mask | Rendered coverage of **another node** (live, animated) |
| Clipping mask | Coverage of the node directly below in its group (Photoshop-style clip) |
| Gradient mask | Linear/radial/angular gradient |

Per mask: `mode` (add, subtract, intersect, difference), `opacity`, `invert`, `feather` (blur radius), its own `transform`, and all of it `Animatable`. A shader-defined mask is possible through the shader package system.

**Layer-referencing masks** create dependencies between nodes. The render graph compiler sorts these dependencies and rejects cycles at validation time with a clear editor error. A referenced node can be hidden from the final image while still driving a mask ("matte" layer).

**Cost model:** shape and gradient masks are computed analytically in the draw shader (no extra texture) when they are the only mask. Multiple or image/layer masks combine in a small mask pass at the node's on-screen size only, not the full screen.

## Effects
Effects are a list of passes on a node's isolated result: Gaussian blur (separable, downsampled), drop shadow, glow, colour adjustments, chromatic aberration, user WGSL effects. Each effect declares whether it needs neighbours (blur) so the compiler can pad the offscreen target.

## Particles and procedural content
- Particles: GPU compute simulation in wgpu, emitter parameters animatable, particle count capped per performance profile.
- Procedural/shader wallpapers: a WGSL fragment shader with uniforms (time, resolution, mouse if enabled, audio level later), parameter schema for the properties panel. Shaders are validated by naga before use; a failing shader shows an error in the editor and is skipped by the host.
