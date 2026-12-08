# ADR 0005: M3 masks and clipping masks

Status: accepted, 2026-12-08

## Context

M3 lets a scene show part of a layer: a picture inside a rounded frame, a
spotlight that moves over a dimmed background, text-like shapes filled with
an image (a clipping mask, as in image editors), a layer whose alpha or
brightness drives another (a matte). Masks must animate like everything else,
combine predictably, cost nothing when unused, and keep the scene file easy
to edit by hand and in the studio.

## Decisions

### Scene format (`scene.json`, still format 1: everything new is optional)

A node gets `masks` (a list, applied in order) and `clip`:

```json
{ "id": 7, "content": { "type": "image", "asset": 1 },
  "masks": [
    { "source": { "shape": { "kind": "rectangle", "size": [400, 300], "radius": 24, "feather": 4 } },
      "transform": { "position": [200, 150] } },
    { "source": { "gradient": { "kind": "radial", "from": [200, 150], "to": [200, 0] } },
      "mode": "intersect", "opacity": 0.8 },
    { "source": { "image": { "asset": 3, "size": [400, 300], "channel": "luminance" } }, "invert": true },
    { "source": { "layer": { "node": 12, "channel": "alpha" } }, "mode": "subtract" }
  ] },
{ "id": 8, "clip": true, "content": { "type": "solid", "size": [100, 20], "color": "#ffffff" } }
```

- **Sources**: a `shape` (rectangle with corner radius, or ellipse; optional
  soft edge `feather`), a linear or radial `gradient` (full coverage at
  `from`, none at `to`), an `image`'s alpha or brightness (outside the image
  nothing is covered), or a `layer`: another node as it is drawn, alpha or
  brightness. A node read by a layer mask may be hidden (`"visible": false`);
  it then only drives masks.
- **Modes** fold each mask into the coverage so far: `add` (union, the
  default), `subtract`, `intersect`, `difference` (exclusive or). If the
  first mask subtracts or intersects, coverage starts full, otherwise empty,
  so a single "subtract" mask cuts a hole as expected.
- `opacity` (animatable) scales a mask's coverage; `invert` flips it.
- A mask's `transform` places it in the node's own space (the content box,
  `(0, 0)` at its top-left; a group's origin), exactly like a node transform,
  and every part of it can be keyframed, as can radius, feather and gradient
  end points. Layer masks ignore it: the matte node has its own transform.
- **Clipping** (`"clip": true`): the node shows only where the nearest
  earlier sibling that is not clipped itself (its *base*) is drawn, using the
  base's alpha. Several clipped siblings share one base. It is compiled into
  one more mask: an intersecting alpha layer mask on the base.
- The node's opacity and blend mode apply after masking, to the masked
  result.

Validation rejects: masks on nodes or assets that do not exist, non-positive
shape sizes, negative radius or feather, a clipped node with nothing below it,
a video used as an image mask, and loops (a node that needs itself to be
drawn, through children, layer masks or clip bases: a node masked by its own
group, two nodes masking each other, a base masked by what clips to it).

### Compiling and evaluating

- The compiled scene keeps hidden nodes only when some mask reads them; they
  are marked `hidden` and drawn only into masks. Masks that read disabled
  nodes are dropped; nodes clipped to a hidden base are hidden.
- A node is animated when anything its masks read is animated (computed to a
  fixed point, since mattes can be masked too). The compiled-scene cache
  version went to 3.
- Evaluation turns a masked node into `DrawItem::Masked { items, masks,
  opacity, blend }`: its content drawn plainly, plus each mask resolved to
  output pixels (shape and image boxes and gradient spaces as matrices; layer
  masks as the matte's own draw items, placed through all its enclosing
  groups).

### Rendering (`walrus-render`)

1. The content is drawn into a pooled layer.
2. Each layer mask's matte is drawn into its own layer.
3. A single-channel coverage layer (16-bit float, so feathered edges and
   gradients do not band) is cleared to the starting coverage, then each mask
   is drawn over it by `mask.wgsl`. Shapes are signed distance fields
   (anti-aliased over one output pixel, or the feather), gradients are
   computed, images and mattes are sampled. Fixed-function blending folds
   each mask in, so all four modes cost the same and need no extra passes.
4. The content layer is multiplied by the coverage (`fs_apply`, which reads
   the coverage texel under each pixel), and composited like a group, with
   the node's opacity and blend mode.

Mattes and coverage layers go back to the pool as soon as they are used.

### Layers cover only their region

While adding masks it showed that every isolated group and every mask
allocated a layer the size of the whole output, and the pool never shrank. A
scene with a few masks held 133 MB of layers at 1080p and 530 MB at 4K. Now:

- Each group and masked node is drawn only within its *region*: the
  bounding box of what it can draw, cut down by what its masks can cover
  (an intersecting or clipping mask limits it to the mask's bounds), plus one
  pixel of margin. Layers are allocated at that size, rounded up to 128-pixel
  steps so moving content keeps reusing them, and passes are scissored to it.
- Pooled layers unused for 120 frames are freed, and the host frees all of
  them once nothing animates (`Compositor::trim`), so a scene that comes to
  rest keeps no layers.

The golden images were unchanged by this, pixel for pixel.

## Tests

- Unit tests: format round trip, every validation error, clip bases, mask
  loops, compiling hidden mattes and clips, animation propagation through
  mattes, evaluation of masked, matted and clipped nodes.
- Golden images (WARP): `mask_shapes` (rounded, feathered, rotated and
  inverted shapes, linear and radial gradients, a translucent mask, a masked
  screen-blended translucent group), `mask_modes` (the four modes on two
  circles, each mode on its own, two translucent masks added) and
  `mask_sources` (image alpha and brightness, a hidden matte, a hidden group
  as a brightness matte, clipping to an image and to a masked base, nested
  masks). `mask_modes` drawn on the RX 5700 XT differs from WARP by at most
  1 in 255, and the measurement scene below was checked by eye on it.

## Measurements

`walrus-render/examples/scene_cost.rs` draws a scene offscreen on the real
GPU (so it works with the displays off), 60 frames per submission. Test
scene: a full-screen picture with a dimmed overlay cut by a moving feathered
ellipse, a rounded picture badge fading in and out, a picture behind a
rotating matte and a bar clipped to it, all moving at 60 fps; compared with
the same scene without masks.

| Output | Without masks | With masks | Layers held |
| --- | --- | --- | --- |
| 1920x1080 | 0.25 ms GPU, 0.02 ms CPU | 0.65 ms GPU, 0.28 ms CPU | 34 MB (133 MB before regions) |
| 3840x2160 | 0.37 ms GPU, 0.02 ms CPU | 1.13 ms GPU, 0.30 ms CPU | 152 MB (530 MB before) |

Per frame at 60 fps that is about 4% of this GPU at 1080p. The CPU time was
not profiled; it most likely is the fixed cost of the roughly 20 render
passes this scene needs. A masked node that does not animate is drawn once
into the scene's static cache and costs nothing per frame. A full-screen inverted mask (the
spotlight) needs a full-screen content layer and coverage layer, which is
most of the memory above.

## Not covered

- Image masks are still images: an animated GIF used only as a mask shows
  its first frame. Videos cannot be masks.
- No path or text shapes yet (text arrives with widgets), no mask blur
  beyond the shape feather, no per-mask blend of RGB (masks are coverage
  only).
- Each mask is one pass over its region. Many masks on one large node cost
  one full pass each; folding several analytic masks into one pass would be
  possible later.

## Consequences

- `DrawItem::Masked` and the mask types are part of the snapshot the
  renderer consumes; the compiled cache version is 3.
- The studio (later) edits masks as a list on a node, with the same
  transform gizmo as nodes.
