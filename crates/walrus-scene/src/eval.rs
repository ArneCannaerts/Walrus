//! Turns a compiled scene at time `t` into a frame snapshot for one output,
//! and says when that output next needs a frame.
//!
//! Evaluation is a pure function of the scene, the time, the view and the
//! textures the host has ready; it allocates only the snapshot itself.
//!
//! Groups are isolated (drawn into their own layer) only when the result
//! would differ otherwise: opacity below 1 over more than one item, or a
//! blend mode other than normal. Masked nodes are always isolated
//! ([`DrawItem::Masked`]); their masks are resolved to output pixels here, and
//! layer masks carry the draw items of the node they read. Runs of top-level nodes that never change
//! are wrapped in [`DrawItem::Cached`] when the rest of the scene animates,
//! so a "static background + animated clock" frame costs one textured quad
//! plus the clock.

use crate::bind::{Target, Value};
use crate::compiled::{
    AssetKind, CompiledBinding, CompiledMask, CompiledMaskSource, CompiledNode, CompiledScene, CompiledText, Kind, TextPart,
};
use crate::document::TextAlign;
use crate::snapshot::{BlendMode, CacheKey, DrawItem, FrameSnapshot, GlyphRun, GradientKind, Mask, MaskSource, Quad, QuadSource, TextureKey, Wrap};
use glam::{Mat3, Vec2, Vec3};
use std::sync::Arc;
use walrus_core::Animatable;
use walrus_core::{Affine2, Color, FitMode, FocalPoint, NextChange, RectF, SizeU, fit_source};
use walrus_text::{TextLayout, TextStyle};

/// A texture the host has ready for an asset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Texture {
    pub key: TextureKey,
    /// Size of the original file in pixels (the texture itself may be
    /// smaller); crops are expressed in these pixels.
    pub source_size: Vec2,
}

/// The host's side of evaluation: which textures are ready.
pub trait Resources {
    /// A still image, or `None` while it is still loading.
    fn image(&self, asset: u32) -> Option<Texture>;
    /// The frame of an animated image shown at `time` (seconds on the
    /// animation's own clock), and when the next frame is due on that clock.
    fn animated_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)>;
    /// The current frame of a video and when the next one is due (on the
    /// scene clock passed as `time`). Videos play on their own clock, shared
    /// by every output that shows them, so `time` only anchors the answer.
    fn video_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)>;
    /// `text` laid out in `style` (pixels), or `None` while fonts are still
    /// loading. The default has no text engine.
    fn text_layout(&self, text: &str, style: &TextStyle) -> Option<Arc<TextLayout>> {
        let _ = (text, style);
        None
    }
    /// The live value of input `input` (an index into
    /// [`CompiledScene::inputs`]) at scene time `time`, and when it next
    /// changes by itself (a clock knows; a sampled value is `Never`, because
    /// the host redraws when a new sample arrives). `None` while the value
    /// is not available (weather not fetched yet): text shows `--` and
    /// bound properties keep their own value.
    fn input(&self, input: u32, time: f64) -> Option<(Value, NextChange)> {
        let _ = (input, time);
        None
    }
}

/// Where and how a scene is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Canvas units to output pixels.
    pub canvas_to_output: Affine2,
    pub size: SizeU,
    /// Enables layer caching for this output.
    pub cache: Option<CacheScope>,
}

/// Identifies one output's caches; see [`CacheKey`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheScope {
    pub scope: u64,
    /// Bump whenever textures or the view change.
    pub epoch: u64,
}

impl View {
    /// Shows a `canvas`-sized scene on an output of `size`, fitted like a
    /// wallpaper image. `Tile` is treated as `Center`.
    pub fn fit(canvas: Vec2, size: SizeU, mode: FitMode, focal: FocalPoint) -> View {
        let mode = if mode == FitMode::Tile { FitMode::Center } else { mode };
        let target = RectF::new(0.0, 0.0, size.width as f32, size.height as f32);
        let fitted = fit_source(canvas, target, mode, focal, 1.0);
        // `fitted.uv` is the visible part of the canvas (normalized), drawn
        // into `fitted.dest`.
        let src_min = fitted.uv.min() * canvas;
        let src_size = fitted.uv.size() * canvas;
        let scale = fitted.dest.size() / src_size.max(Vec2::splat(f32::EPSILON));
        let m = Mat3::from_translation(fitted.dest.min()) * Mat3::from_scale(scale) * Mat3::from_translation(-src_min);
        View { canvas_to_output: Affine2(m), size, cache: None }
    }
}

/// The result of evaluating one output.
#[derive(Clone, Debug, PartialEq)]
pub struct Evaluated {
    pub snapshot: FrameSnapshot,
    /// When this output needs its next frame (scene time).
    pub next_change: NextChange,
    /// Some content was left out because its texture is not ready yet.
    pub incomplete: bool,
}

/// Evaluates `scene` at scene time `t` for one output.
pub fn evaluate(scene: &CompiledScene, t: f64, view: &View, resources: &dyn Resources) -> Evaluated {
    let mut ev = Evaluator {
        scene,
        t,
        root: view.canvas_to_output.0,
        resources,
        bounds: RectF::new(0.0, 0.0, view.size.width as f32, view.size.height as f32),
        next: NextChange::Never,
        incomplete: false,
    };
    let root = view.canvas_to_output.0;
    let cache = view.cache.filter(|_| scene.is_animated());

    let mut items = Vec::new();
    let mut run = Run::default();
    for i in scene.top_level() {
        let node = &scene.nodes[i];
        let was_incomplete = ev.incomplete;
        let mut out = Vec::new();
        ev.node(i, root, &mut out);
        match cache {
            Some(_) if !node.animated => {
                if run.items.is_empty() {
                    run.start = i as u32;
                    run.at_bottom = items.is_empty();
                    run.complete = true;
                }
                run.complete &= ev.incomplete == was_incomplete;
                run.items.extend(out);
            }
            _ => {
                run.flush(cache, scene.background, &mut items);
                items.extend(out);
            }
        }
    }
    run.flush(cache, scene.background, &mut items);

    Evaluated {
        snapshot: FrameSnapshot { size: view.size, clear: scene.background, items, cache_scope: view.cache.map(|c| c.scope) },
        next_change: ev.next,
        incomplete: ev.incomplete,
    }
}

/// Consecutive top-level items that never change.
#[derive(Default)]
struct Run {
    items: Vec<DrawItem>,
    start: u32,
    /// Nothing is drawn below the run (only the clear colour).
    at_bottom: bool,
    /// Every texture the run needs was ready.
    complete: bool,
}

impl Run {
    fn flush(&mut self, cache: Option<CacheScope>, background: Color, out: &mut Vec<DrawItem>) {
        let items = std::mem::take(&mut self.items);
        // Caching a single quad saves nothing. A cached run is composited
        // with normal blending onto what is below it, which only equals
        // drawing the items there if every item blends normally, or if the
        // run is the bottom of the frame and is cached on top of the clear
        // colour.
        let worth_it = items.len() > 1 || items.iter().any(|i| !matches!(i, DrawItem::Quad(_)));
        let exact = self.at_bottom || items.iter().all(|i| i.blend() == BlendMode::Normal);
        match cache {
            Some(scope) if self.complete && worth_it && exact => out.push(DrawItem::Cached {
                key: CacheKey { scope: scope.scope, id: self.start, epoch: scope.epoch },
                clear: if self.at_bottom { background } else { Color::TRANSPARENT },
                items,
            }),
            _ => out.extend(items),
        }
    }
}

struct Evaluator<'a> {
    scene: &'a CompiledScene,
    t: f64,
    /// Canvas to output pixels.
    root: Mat3,
    resources: &'a dyn Resources,
    /// The output in pixels, for culling.
    bounds: RectF,
    next: NextChange,
    incomplete: bool,
}

impl Evaluator<'_> {
    fn watch(&mut self, c: NextChange) {
        self.next = self.next.min(c);
    }

    /// Appends what node `i` draws, in the space given by `parent`.
    fn node(&mut self, i: usize, parent: Mat3, out: &mut Vec<DrawItem>) {
        if !self.scene.nodes[i].hidden {
            self.draw_node(i, parent, out);
        }
    }

    /// Like [`Self::node`], also for a hidden node (when a mask reads it).
    fn draw_node(&mut self, i: usize, parent: Mat3, out: &mut Vec<DrawItem>) {
        let n = &self.scene.nodes[i];
        let t = self.t;
        let p = self.placed(n);
        let opacity = p.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            // Invisible right now; the opacity track says when that ends.
            return;
        }
        // A masked node draws its content plainly into an isolated layer;
        // its opacity and blend mode apply when that layer is composited.
        let masked = !n.masks.is_empty();
        let (opacity_inside, blend_inside) = if masked { (1.0, BlendMode::Normal) } else { (opacity, n.blend) };
        let mut content = Vec::new();
        let target = if masked { &mut content } else { &mut *out };
        let local = |size| parent * local_matrix(&p, n.anchor, size);
        let node_space = match &n.kind {
            Kind::Group => {
                let m = local(Vec2::ZERO);
                self.group(i, n, m, opacity_inside, blend_inside, target);
                m
            }
            Kind::Solid { size, color } => {
                self.watch(color.next_change(t));
                let source = QuadSource::Solid(color.value_at(t));
                let m = local(*size);
                self.quad(m, *size, source, RectF::UNIT, opacity_inside, blend_inside, target);
                m
            }
            Kind::Image { asset, size, crop } => {
                let Some(tex) = self.resources.image(*asset) else {
                    self.incomplete = true;
                    return;
                };
                self.texture(n, &p, parent, tex, *size, *crop, opacity_inside, blend_inside, target)
            }
            Kind::AnimatedImage { asset, size, crop, speed } => {
                let rate = *speed as f64;
                let Some((tex, next)) = self.resources.animated_frame(*asset, t * rate) else {
                    self.incomplete = true;
                    return;
                };
                self.watch(next.from_local(0.0, rate));
                self.texture(n, &p, parent, tex, *size, *crop, opacity_inside, blend_inside, target)
            }
            Kind::Video { asset, size, crop } => {
                let Some((tex, next)) = self.resources.video_frame(*asset, t) else {
                    self.incomplete = true;
                    return;
                };
                self.watch(next);
                self.texture(n, &p, parent, tex, *size, *crop, opacity_inside, blend_inside, target)
            }
            Kind::Text(text) => match self.text(n, &p, parent, text, opacity_inside, blend_inside, target) {
                Some(m) => m,
                None => return,
            },
        };
        if !masked || content.is_empty() {
            return;
        }
        // Without all of its masks the node would show where it should not;
        // it waits for them like for its own textures.
        if let Some(masks) = self.masks(n, node_space) {
            out.push(DrawItem::Masked { items: content, masks, opacity, blend: n.blend });
        }
    }

    /// The value input `input` has now, noting when it next changes.
    fn read(&mut self, input: u32) -> Option<Value> {
        let (value, next) = self.resources.input(input, self.t)?;
        self.watch(next);
        Some(value)
    }

    /// What binding `b` makes of its input, if there is one.
    fn bound(&mut self, b: &CompiledBinding) -> Option<f32> {
        let v = self.read(b.input)?.as_number()?;
        let v = b.map.map_or(v, |m| m.apply(v));
        v.is_finite().then_some(v as f32)
    }

    /// Node `n`'s placement and opacity now, with its bindings applied. A
    /// property a binding drives is not watched for its own animation.
    fn placed(&mut self, n: &CompiledNode) -> Placed {
        let t = self.t;
        let mut p = Placed {
            position: n.position.value_at(t),
            rotation: n.rotation.value_at(t),
            scale: n.scale.value_at(t),
            skew: n.skew.value_at(t),
            opacity: n.opacity.value_at(t),
        };
        let mut driven = [false; 7];
        for b in n.bindings.iter().filter(|b| b.mask.is_none()) {
            let Some(v) = self.bound(b) else { continue };
            let slot = match b.target {
                Target::Opacity => {
                    p.opacity = v;
                    0
                }
                Target::Rotation => {
                    p.rotation = v.to_radians();
                    1
                }
                Target::Scale => {
                    p.scale = Vec2::splat(v);
                    2
                }
                Target::ScaleX => {
                    p.scale.x = v;
                    3
                }
                Target::ScaleY => {
                    p.scale.y = v;
                    4
                }
                Target::X => {
                    p.position.x = v;
                    5
                }
                Target::Y => {
                    p.position.y = v;
                    6
                }
                Target::Sweep | Target::MaskOpacity => continue,
            };
            driven[slot] = true;
        }
        if !driven[0] {
            self.watch(n.opacity.next_change(t));
        }
        if !driven[1] {
            self.watch(n.rotation.next_change(t));
        }
        if !(driven[2] || (driven[3] && driven[4])) {
            self.watch(n.scale.next_change(t));
        }
        if !(driven[5] && driven[6]) {
            self.watch(n.position.next_change(t));
        }
        self.watch(n.skew.next_change(t));
        p
    }

    /// The value of mask `k`'s property `target` when a binding drives it.
    fn mask_bound(&mut self, n: &CompiledNode, k: usize, target: Target) -> Option<f32> {
        let b = n.bindings.iter().find(|b| b.target == target && b.mask == Some(k as u32))?;
        self.bound(b)
    }

    fn watch_placement(
        &mut self,
        position: &Animatable<Vec2>,
        rotation: &Animatable<f32>,
        scale: &Animatable<Vec2>,
        skew: &Animatable<Vec2>,
    ) {
        let t = self.t;
        for c in [position.next_change(t), rotation.next_change(t), scale.next_change(t), skew.next_change(t)] {
            self.watch(c);
        }
    }

    /// Resolves `n`'s masks; `node_space` maps the node's space to output
    /// pixels. `None` (and `incomplete`) if a texture a mask needs is not ready.
    fn masks(&mut self, n: &CompiledNode, node_space: Mat3) -> Option<Vec<Mask>> {
        let t = self.t;
        let mut masks = Vec::with_capacity(n.masks.len());
        for (k, m) in n.masks.iter().enumerate() {
            self.watch_placement(&m.position, &m.rotation, &m.scale, &m.skew);
            self.watch(m.opacity.next_change(t));
            let place = |size| Affine2(node_space * mask_matrix(m, t, size));
            let source = match &m.source {
                CompiledMaskSource::Shape { kind, size, radius, feather } => {
                    self.watch(radius.next_change(t));
                    self.watch(feather.next_change(t));
                    MaskSource::Shape {
                        shape: *kind,
                        to_output: place(*size),
                        size: *size,
                        radius: radius.value_at(t).max(0.0),
                        feather: feather.value_at(t).max(0.0),
                    }
                }
                CompiledMaskSource::Gradient { kind, from, to } => {
                    self.watch(from.next_change(t));
                    self.watch(to.next_change(t));
                    let mut to = to.value_at(t);
                    if *kind == GradientKind::Sweep {
                        let extent = self.mask_bound(n, k, Target::Sweep).unwrap_or(to.y);
                        to = Vec2::new(to.x.to_radians(), extent.clamp(0.0, 360.0).to_radians());
                    }
                    MaskSource::Gradient { kind: *kind, to_output: place(Vec2::ZERO), from: from.value_at(t), to }
                }
                CompiledMaskSource::Image { asset, size, channel } => {
                    let tex = self.mask_texture(*asset)?;
                    let size = size.unwrap_or(tex.source_size);
                    let to_output = Affine2(place(size).0 * Mat3::from_scale(size));
                    MaskSource::Image { key: tex.key, to_output, uv: RectF::UNIT, channel: *channel }
                }
                CompiledMaskSource::Layer { node, channel } => {
                    let node = *node as usize;
                    let parent = self.parent_space(node);
                    let earlier = std::mem::replace(&mut self.incomplete, false);
                    let mut items = Vec::new();
                    self.draw_node(node, parent, &mut items);
                    let missing = self.incomplete;
                    self.incomplete |= earlier;
                    if missing {
                        return None;
                    }
                    MaskSource::Layer { items, channel: *channel }
                }
            };
            let opacity = self.mask_bound(n, k, Target::MaskOpacity).unwrap_or_else(|| m.opacity.value_at(t));
            masks.push(Mask { source, mode: m.mode, opacity: opacity.clamp(0.0, 1.0), invert: m.invert });
        }
        Some(masks)
    }

    /// The texture of an image mask, on whatever clock the asset runs.
    fn mask_texture(&mut self, asset: u32) -> Option<Texture> {
        let t = self.t;
        let frame = match self.scene.assets.get(asset as usize)?.kind {
            AssetKind::Image => self.resources.image(asset).map(|tex| (tex, NextChange::Never)),
            AssetKind::AnimatedImage => self.resources.animated_frame(asset, t),
            AssetKind::Video => self.resources.video_frame(asset, t),
            // Validation keeps fonts out of masks.
            AssetKind::Font => return None,
        };
        match frame {
            Some((tex, next)) => {
                self.watch(next);
                Some(tex)
            }
            None => {
                self.incomplete = true;
                None
            }
        }
    }

    /// Maps the space of node `i`'s parent to output pixels (through every
    /// enclosing group's transform).
    fn parent_space(&mut self, i: usize) -> Mat3 {
        let mut chain = Vec::new();
        let mut at = self.scene.nodes[i].parent;
        while let Some(p) = at {
            chain.push(p as usize);
            at = self.scene.nodes[p as usize].parent;
        }
        let mut m = self.root;
        for &g in chain.iter().rev() {
            let n = &self.scene.nodes[g];
            let p = self.placed(n);
            m *= local_matrix(&p, n.anchor, Vec2::ZERO);
        }
        m
    }

    /// Draws a texture node and returns its content box's space.
    #[allow(clippy::too_many_arguments)]
    fn texture(
        &mut self,
        n: &CompiledNode,
        p: &Placed,
        parent: Mat3,
        tex: Texture,
        size: Option<Vec2>,
        crop: Option<RectF>,
        opacity: f32,
        blend: BlendMode,
        out: &mut Vec<DrawItem>,
    ) -> Mat3 {
        let src = tex.source_size.max(Vec2::ONE);
        let (uv, natural) = match crop {
            Some(c) => (RectF::new(c.x / src.x, c.y / src.y, c.width / src.x, c.height / src.y), c.size()),
            None => (RectF::UNIT, src),
        };
        let size = size.unwrap_or(natural);
        let source = QuadSource::Texture { key: tex.key, wrap: Wrap::Clamp };
        let m = parent * local_matrix(p, n.anchor, size);
        self.quad(m, size, source, uv, opacity, blend, out);
        m
    }

    #[allow(clippy::too_many_arguments)]
    fn quad(&mut self, m: Mat3, size: Vec2, source: QuadSource, uv: RectF, opacity: f32, blend: BlendMode, out: &mut Vec<DrawItem>) {
        let transform = Affine2(m * Mat3::from_scale(size));
        if transform.unit_bounds().intersection(&self.bounds).is_none() {
            return;
        }
        out.push(DrawItem::Quad(Quad { source, transform, uv, opacity, blend }));
    }

    /// Lays out and places a text node; returns its box matrix, or `None`
    /// (and `incomplete`) while the text engine is not ready.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        n: &CompiledNode,
        p: &Placed,
        parent: Mat3,
        text: &CompiledText,
        opacity: f32,
        blend: BlendMode,
        out: &mut Vec<DrawItem>,
    ) -> Option<Mat3> {
        let t = self.t;
        self.watch(text.color.next_change(t));
        // Pixels per canvas unit the glyphs are made for: the output's scale
        // times the most the node is ever scaled.
        let view_scale = self.root.x_axis.truncate().length().max(self.root.y_axis.truncate().length());
        let k = (view_scale * text.raster_scale).max(1e-3);
        let style = TextStyle {
            family: text.family.clone(),
            weight: text.weight,
            italic: text.italic,
            size: text.size * k,
            line_height: text.line_height,
            align: match text.align {
                TextAlign::Left => walrus_text::Align::Left,
                TextAlign::Center => walrus_text::Align::Center,
                TextAlign::Right => walrus_text::Align::Right,
            },
            wrap_width: text.width.map(|w| w * k),
        };
        let filled;
        let content: &str = if text.parts.is_empty() {
            &text.text
        } else {
            filled = self.fill(&text.parts);
            &filled
        };
        let Some(layout) = self.resources.text_layout(content, &style) else {
            self.incomplete = true;
            return None;
        };
        let box_size = layout.size / k;
        let m = parent * local_matrix(p, n.anchor, box_size);
        if layout.is_empty() {
            return Some(m);
        }
        // Layout pixels to output pixels.
        let run = m * Mat3::from_scale(Vec2::splat(1.0 / k));
        // Room for glyphs that reach outside the box (italics, accents).
        let margin = style.size * 0.5;
        let area = RectF::new(-margin, -margin, layout.size.x + 2.0 * margin, layout.size.y + 2.0 * margin);
        let bounds = Affine2(run * Affine2::from_rect(&area).0).unit_bounds();
        if bounds.intersection(&self.bounds).is_none() {
            return Some(m);
        }
        let linear = Mat3::from_cols(run.x_axis, run.y_axis, Vec3::Z);
        let (glyphs, transform) = if linear.abs_diff_eq(Mat3::IDENTITY, 1e-4) {
            // Shown at the size it was made for: place the glyphs on whole
            // output pixels (subpixel offsets pick shifted glyph images).
            (layout.place(run.z_axis.truncate()).collect(), Affine2::IDENTITY)
        } else {
            (layout.place(Vec2::ZERO).collect(), Affine2(run))
        };
        let color = text.color.value_at(t);
        out.push(DrawItem::Glyphs(GlyphRun { glyphs, transform, color, opacity, blend, bounds }));
        Some(m)
    }

    /// A text template with its values filled in; `--` where one is missing.
    fn fill(&mut self, parts: &[TextPart]) -> String {
        let mut s = String::new();
        for part in parts {
            match part {
                TextPart::Literal(l) => s.push_str(l),
                TextPart::Input { input, format } => match self.read(*input) {
                    Some(v) => s.push_str(&format.apply(&v)),
                    None => s.push_str("--"),
                },
            }
        }
        s
    }

    fn group(&mut self, i: usize, n: &CompiledNode, m: Mat3, opacity: f32, blend: BlendMode, out: &mut Vec<DrawItem>) {
        let mut children = Vec::new();
        let mut c = i + 1;
        while c < n.end as usize {
            self.node(c, m, &mut children);
            c = self.scene.nodes[c].end as usize;
        }
        if children.is_empty() {
            return;
        }
        if blend == BlendMode::Normal && opacity >= 1.0 {
            // Nothing to isolate: the children draw straight into the parent.
            out.extend(children);
            return;
        }
        if blend == BlendMode::Normal && children.len() == 1 {
            // One normally blended item: the group's opacity can be applied
            // to it directly instead of through a layer.
            match &mut children[0] {
                DrawItem::Quad(q) if q.blend == BlendMode::Normal => q.opacity *= opacity,
                DrawItem::Glyphs(g) if g.blend == BlendMode::Normal => g.opacity *= opacity,
                DrawItem::Group { opacity: o, blend: BlendMode::Normal, .. }
                | DrawItem::Masked { opacity: o, blend: BlendMode::Normal, .. } => *o *= opacity,
                _ => {
                    out.push(DrawItem::Group { items: children, opacity, blend });
                    return;
                }
            }
            out.extend(children);
            return;
        }
        out.push(DrawItem::Group { items: children, opacity, blend });
    }
}

/// A node's placement and opacity at the time being evaluated: its own
/// animation, replaced by bound values where there are any.
#[derive(Clone, Copy, Debug)]
struct Placed {
    position: Vec2,
    /// Radians.
    rotation: f32,
    scale: Vec2,
    /// Radians.
    skew: Vec2,
    opacity: f32,
}

/// A node's box of `size` in its parent's space.
fn local_matrix(p: &Placed, anchor: Vec2, size: Vec2) -> Mat3 {
    placement(p.position, p.rotation, p.scale, p.skew, anchor, size)
}

/// A mask's box of `size` in its node's space.
fn mask_matrix(m: &CompiledMask, t: f64, size: Vec2) -> Mat3 {
    placement(m.position.value_at(t), m.rotation.value_at(t), m.scale.value_at(t), m.skew.value_at(t), m.anchor, size)
}

/// `translate(position) * rotate * skew * scale * translate(-anchor * size)`.
fn placement(position: Vec2, rotation: f32, scale: Vec2, skew: Vec2, anchor: Vec2, size: Vec2) -> Mat3 {
    let skew = Mat3::from_cols(Vec3::new(1.0, skew.y.tan(), 0.0), Vec3::new(skew.x.tan(), 1.0, 0.0), Vec3::Z);
    Mat3::from_translation(position) * Mat3::from_angle(rotation) * skew * Mat3::from_scale(scale) * Mat3::from_translation(-anchor * size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Asset, AssetId, Content, Node, NodeId, SceneDocument, Transform};
    use std::path::Path;
    use walrus_core::{Animatable, Easing, Keyframe, Repeat, Track};

    struct Ready;
    impl Resources for Ready {
        fn image(&self, asset: u32) -> Option<Texture> {
            Some(Texture { key: TextureKey(asset as u64 + 100), source_size: Vec2::new(400.0, 200.0) })
        }
        fn animated_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
            // 10 frames per second.
            let next = ((time * 10.0).floor() + 1.0) / 10.0;
            Some((Texture { key: TextureKey(asset as u64 + 200), source_size: Vec2::new(100.0, 100.0) }, NextChange::At(next)))
        }
        fn video_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
            // 25 frames per second.
            Some((Texture { key: TextureKey(asset as u64 + 300), source_size: Vec2::new(1920.0, 1080.0) }, NextChange::At(time + 0.04)))
        }
    }

    struct Loading;
    impl Resources for Loading {
        fn image(&self, _: u32) -> Option<Texture> {
            None
        }
        fn animated_frame(&self, _: u32, _: f64) -> Option<(Texture, NextChange)> {
            None
        }
        fn video_frame(&self, _: u32, _: f64) -> Option<(Texture, NextChange)> {
            None
        }
    }

    fn node(id: u32, transform: Transform, content: Content) -> Node {
        Node { transform, ..Node::new(NodeId(id), content) }
    }

    fn solid(id: u32, pos: Vec2, size: Vec2) -> Node {
        node(id, Transform::at_top_left(pos), Content::Solid { size, color: Color::WHITE.into() })
    }

    fn fade() -> Animatable<f32> {
        Animatable::Keyframes(
            Track::new(
                vec![
                    Keyframe { time: 0.0, value: 0.0, easing: Easing::Linear },
                    Keyframe { time: 1.0, value: 1.0, easing: Easing::Hold },
                    Keyframe { time: 3.0, value: 1.0, easing: Easing::Linear },
                ],
                Repeat::Loop,
            )
            .unwrap(),
        )
    }

    fn scene(nodes: Vec<Node>, root: &[u32]) -> CompiledScene {
        let mut doc = SceneDocument::new(1000, 500);
        doc.assets = vec![Asset { id: AssetId(1), path: "a.png".into() }, Asset { id: AssetId(2), path: "b.gif".into() }];
        doc.nodes = nodes;
        doc.root = root.iter().map(|i| NodeId(*i)).collect();
        CompiledScene::compile(&doc, Path::new(".")).unwrap()
    }

    fn identity_view() -> View {
        View { canvas_to_output: Affine2::IDENTITY, size: SizeU::new(1000, 500), cache: None }
    }

    fn quads(items: &[DrawItem]) -> Vec<&Quad> {
        items.iter().filter_map(|i| if let DrawItem::Quad(q) = i { Some(q) } else { None }).collect()
    }

    #[test]
    fn transforms_place_content_boxes() {
        let mut n = node(
            1,
            Transform { position: Vec2::new(500.0, 250.0).into(), rotation: 90.0.into(), ..Default::default() },
            Content::Solid { size: Vec2::new(200.0, 100.0), color: Color::WHITE.into() },
        );
        n.transform.anchor = Vec2::splat(0.5);
        let s = scene(vec![n], &[1]);
        let e = evaluate(&s, 0.0, &identity_view(), &Ready);
        let q = quads(&e.snapshot.items)[0];
        // Rotated 90 degrees about its centre: 100 wide, 200 tall around (500, 250).
        assert!(q.transform.unit_bounds().approx_eq(&RectF::new(450.0, 150.0, 100.0, 200.0), 1e-3));
        assert_eq!(e.next_change, NextChange::Never);
        assert!(!e.incomplete);
    }

    #[test]
    fn images_use_their_pixel_size_and_crop() {
        let mut n = node(
            1,
            Transform::at_top_left(Vec2::ZERO),
            Content::Image { asset: AssetId(1), size: None, crop: Some(RectF::new(100.0, 50.0, 200.0, 100.0)) },
        );
        n.transform.scale = Vec2::splat(2.0).into();
        let s = scene(vec![n], &[1]);
        let e = evaluate(&s, 0.0, &identity_view(), &Ready);
        let q = quads(&e.snapshot.items)[0];
        assert!(q.transform.unit_bounds().approx_eq(&RectF::new(0.0, 0.0, 400.0, 200.0), 1e-3));
        assert!(q.uv.approx_eq(&RectF::new(0.25, 0.25, 0.5, 0.5), 1e-6));
        assert_eq!(q.source, QuadSource::Texture { key: TextureKey(100), wrap: Wrap::Clamp });

        let e = evaluate(&s, 0.0, &identity_view(), &Loading);
        assert!(e.incomplete && e.snapshot.items.is_empty());
    }

    #[test]
    fn groups_isolate_only_when_needed() {
        let group = |opacity: f32, blend: BlendMode, children: Vec<u32>| {
            let mut g = node(
                1,
                Transform::at_top_left(Vec2::new(10.0, 0.0)),
                Content::Group { children: children.into_iter().map(NodeId).collect() },
            );
            g.opacity = opacity.into();
            g.blend = blend;
            g
        };
        let kids = || vec![solid(2, Vec2::ZERO, Vec2::splat(10.0)), solid(3, Vec2::new(5.0, 0.0), Vec2::splat(10.0))];
        let eval = |g: Node, nodes: Vec<Node>| {
            let listed = g.content.children().to_vec();
            let mut all = vec![g];
            all.extend(nodes.into_iter().filter(|n| listed.contains(&n.id)));
            evaluate(&scene(all, &[1]), 0.0, &identity_view(), &Ready).snapshot.items
        };

        // Opaque, normal: flattened, children offset by the group's position.
        let items = eval(group(1.0, BlendMode::Normal, vec![2, 3]), kids());
        assert_eq!(quads(&items).len(), 2);
        assert!(quads(&items)[0].transform.unit_bounds().approx_eq(&RectF::new(10.0, 0.0, 10.0, 10.0), 1e-4));

        // Translucent with overlapping children: isolated.
        let items = eval(group(0.5, BlendMode::Normal, vec![2, 3]), kids());
        assert!(matches!(&items[..], [DrawItem::Group { opacity, items, .. }] if *opacity == 0.5 && items.len() == 2));

        // Translucent with one child: opacity folded into the child.
        let items = eval(group(0.5, BlendMode::Normal, vec![2]), kids());
        assert!(matches!(&items[..], [DrawItem::Quad(q)] if q.opacity == 0.5));

        // Non-normal blend: isolated even when opaque.
        let items = eval(group(1.0, BlendMode::Screen, vec![2]), kids());
        assert!(matches!(&items[..], [DrawItem::Group { blend: BlendMode::Screen, .. }]));
    }

    #[test]
    fn next_change_follows_animations_and_frames() {
        let mut faded = solid(1, Vec2::ZERO, Vec2::splat(10.0));
        faded.opacity = fade();
        let gif = node(2, Transform::default(), Content::AnimatedImage { asset: AssetId(2), size: None, crop: None, speed: 2.0 });
        let s = scene(vec![faded.clone()], &[1]);
        assert_eq!(evaluate(&s, 0.5, &identity_view(), &Ready).next_change, NextChange::Continuous);
        assert_eq!(evaluate(&s, 1.5, &identity_view(), &Ready).next_change, NextChange::At(3.0));
        // Invisible at t = 0 exactly, but the fade starts right away.
        let e = evaluate(&s, 0.0, &identity_view(), &Ready);
        assert!(e.snapshot.items.is_empty() && e.next_change == NextChange::Continuous);

        // At speed 2, local time 2.5 shows frame 25; frame 26 is due at local
        // 2.6, i.e. scene time 1.3.
        let s = scene(vec![gif], &[2]);
        match evaluate(&s, 1.25, &identity_view(), &Ready).next_change {
            NextChange::At(t) => assert!((t - 1.3).abs() < 1e-9, "{t}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn video_frames_are_drawn_and_scheduled() {
        let video = node(
            3,
            Transform::at_top_left(Vec2::ZERO),
            Content::Video { asset: AssetId(1), size: Some(Vec2::new(1000.0, 500.0)), crop: None },
        );
        let s = scene(vec![video.clone()], &[3]);
        assert!(s.is_animated());
        assert_eq!(s.assets[0].kind, crate::compiled::AssetKind::Video);
        let e = evaluate(&s, 2.0, &identity_view(), &Ready);
        assert_eq!(e.next_change, NextChange::At(2.04));
        let q = quads(&e.snapshot.items);
        assert_eq!(q[0].source, QuadSource::Texture { key: TextureKey(300), wrap: Wrap::Clamp });
        // Not decoded yet: drawn later, nothing scheduled.
        assert!(evaluate(&s, 2.0, &identity_view(), &Loading).incomplete);

        // The same file cannot also be shown as a picture.
        let mut doc = SceneDocument::new(100, 100);
        doc.assets = vec![Asset { id: AssetId(1), path: "clip.mp4".into() }];
        doc.nodes = vec![video, node(4, Transform::default(), Content::Image { asset: AssetId(1), size: None, crop: None })];
        doc.root = vec![NodeId(3), NodeId(4)];
        assert!(doc.validate().is_err());
    }

    #[test]
    fn off_screen_content_is_culled_but_still_scheduled() {
        let mut n = solid(1, Vec2::new(5000.0, 0.0), Vec2::splat(10.0));
        n.transform.position = Animatable::Keyframes(
            Track::new(
                vec![
                    Keyframe { time: 0.0, value: Vec2::new(5000.0, 0.0), easing: Easing::Hold },
                    Keyframe { time: 2.0, value: Vec2::ZERO, easing: Easing::Linear },
                ],
                Repeat::None,
            )
            .unwrap(),
        );
        let e = evaluate(&scene(vec![n], &[1]), 1.0, &identity_view(), &Ready);
        assert!(e.snapshot.items.is_empty());
        assert_eq!(e.next_change, NextChange::At(2.0));
    }

    #[test]
    fn static_runs_are_cached_when_something_animates() {
        let bg = node(
            1,
            Transform::at_top_left(Vec2::ZERO),
            Content::Image { asset: AssetId(1), size: Some(Vec2::new(1000.0, 500.0)), crop: None },
        );
        let deco = solid(2, Vec2::ZERO, Vec2::splat(50.0));
        let mut clock = solid(3, Vec2::new(100.0, 100.0), Vec2::splat(10.0));
        clock.opacity = fade();
        let mut top = solid(4, Vec2::new(200.0, 0.0), Vec2::splat(10.0));
        top.blend = BlendMode::Multiply;
        let top2 = solid(5, Vec2::new(300.0, 0.0), Vec2::splat(10.0));
        let s = scene(vec![bg, deco, clock, top, top2], &[1, 2, 3, 4, 5]);
        let mut view = identity_view();
        view.cache = Some(CacheScope { scope: 7, epoch: 3 });

        let items = evaluate(&s, 0.5, &view, &Ready).snapshot.items;
        // [cached bg + deco on the background colour] [clock] [multiply quad, plain] [quad]
        assert_eq!(items.len(), 4, "{items:#?}");
        match &items[0] {
            DrawItem::Cached { key, clear, items } => {
                assert_eq!(*key, CacheKey { scope: 7, id: 0, epoch: 3 });
                assert_eq!(*clear, Color::BLACK);
                assert_eq!(items.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        // The run above the clock contains a multiply, which would blend
        // against the wrong backdrop inside a cache, so it is drawn directly.
        assert!(matches!(items[2], DrawItem::Quad(ref q) if q.blend == BlendMode::Multiply));

        // Nothing is cached when a texture is missing, or when nothing animates.
        assert!(!evaluate(&s, 0.5, &view, &Loading).snapshot.items.iter().any(|i| matches!(i, DrawItem::Cached { .. })));
        let still = scene(vec![solid(1, Vec2::ZERO, Vec2::ONE), solid(2, Vec2::ONE, Vec2::ONE)], &[1, 2]);
        assert!(!evaluate(&still, 0.0, &view, &Ready).snapshot.items.iter().any(|i| matches!(i, DrawItem::Cached { .. })));
    }

    #[test]
    fn fit_view_maps_the_canvas_like_a_wallpaper() {
        let canvas = Vec2::new(1920.0, 1080.0);
        // Portrait output, cover, centred: the canvas is scaled to the height
        // and its middle third shows.
        let v = View::fit(canvas, SizeU::new(1080, 1920), FitMode::Cover, FocalPoint::CENTER);
        let p = v.canvas_to_output.transform_point(Vec2::new(960.0, 540.0));
        assert!((p - Vec2::new(540.0, 960.0)).length() < 1e-3);
        let s = 1920.0 / 1080.0;
        assert!((v.canvas_to_output.transform_point(Vec2::new(961.0, 540.0)).x - p.x - s).abs() < 1e-3);
        // Contain: letterboxed, whole canvas visible.
        let v = View::fit(canvas, SizeU::new(1080, 1920), FitMode::Contain, FocalPoint::CENTER);
        let top_left = v.canvas_to_output.transform_point(Vec2::ZERO);
        assert!((top_left - Vec2::new(0.0, (1920.0 - 607.5) / 2.0)).length() < 1e-2);
    }

    fn masked_scene(root: &str, nodes: &str) -> CompiledScene {
        CompiledScene::compile(&crate::document::tests::from_nodes(root, nodes).unwrap(), Path::new(".")).unwrap()
    }

    const BOX: &str = r##""transform": { "position": [10, 20], "anchor": [0, 0] }, "content": { "type": "solid", "size": [10, 10], "color": "#ffffff" }"##;

    #[test]
    fn masked_nodes_draw_their_content_inside_a_masked_item() {
        let scene = masked_scene(
            "[1]",
            &format!(
                r#"{{ "id": 1, {BOX}, "opacity": 0.5, "blend": "screen", "masks": [
                     {{ "source": {{ "shape": {{ "kind": "ellipse", "size": [4, 2] }} }}, "transform": {{ "position": [5, 5] }}, "mode": "subtract" }}] }}"#
            ),
        );
        let items = evaluate(&scene, 0.0, &identity_view(), &Ready).snapshot.items;
        let [DrawItem::Masked { items, masks, opacity, blend }] = &items[..] else { panic!("{items:?}") };
        assert_eq!((*opacity, *blend), (0.5, BlendMode::Screen));
        // The content itself is drawn plainly; opacity and blend apply to the result.
        assert!(matches!(&items[..], [DrawItem::Quad(q)] if q.opacity == 1.0 && q.blend == BlendMode::Normal));
        let [Mask { source: MaskSource::Shape { to_output, size, .. }, mode: crate::snapshot::MaskMode::Subtract, .. }] = &masks[..] else {
            panic!("{masks:?}")
        };
        assert_eq!(*size, Vec2::new(4.0, 2.0));
        // Centred on (5, 5) of the box at (10, 20).
        assert!((to_output.transform_point(Vec2::ZERO) - Vec2::new(13.0, 24.0)).length() < 1e-4);
        assert!((to_output.transform_point(*size) - Vec2::new(17.0, 26.0)).length() < 1e-4);
    }

    #[test]
    fn hidden_mattes_only_show_through_masks() {
        let scene = masked_scene(
            "[1, 2]",
            &format!(
                r#"{{ "id": 1, "visible": false, {BOX} }}, {{ "id": 2, {BOX}, "masks": [{{ "source": {{ "layer": {{ "node": 1, "channel": "luminance" }} }} }}] }}"#
            ),
        );
        let items = evaluate(&scene, 0.0, &identity_view(), &Ready).snapshot.items;
        let [DrawItem::Masked { masks, .. }] = &items[..] else { panic!("{items:?}") };
        assert!(matches!(
            &masks[..],
            [Mask { source: MaskSource::Layer { items, channel: crate::snapshot::MaskChannel::Luminance }, .. }] if quads(items).len() == 1
        ));
    }

    #[test]
    fn clipped_layers_are_masked_by_their_base() {
        let scene = masked_scene("[1, 2]", &format!(r#"{{ "id": 1, {BOX} }}, {{ "id": 2, "clip": true, {BOX} }}"#));
        let items = evaluate(&scene, 0.0, &identity_view(), &Ready).snapshot.items;
        let [DrawItem::Quad(_), DrawItem::Masked { masks, .. }] = &items[..] else { panic!("{items:?}") };
        assert!(matches!(
            &masks[..],
            [Mask { source: MaskSource::Layer { items, .. }, mode: crate::snapshot::MaskMode::Intersect, .. }] if quads(items).len() == 1
        ));
    }

    #[test]
    fn animated_mattes_schedule_the_masked_node() {
        let scene = masked_scene(
            "[1, 2]",
            &format!(
                r#"{{ "id": 1, "visible": false, {BOX}, "opacity": {{ "keyframes": [{{ "time": 0, "value": 0 }}, {{ "time": 1, "value": 1 }}] }} }},
                   {{ "id": 2, {BOX}, "masks": [{{ "source": {{ "layer": {{ "node": 1 }} }} }}] }}"#
            ),
        );
        assert_eq!(evaluate(&scene, 0.5, &identity_view(), &Ready).next_change, NextChange::Continuous);
    }

    /// Arial from the Windows fonts folder, behind the `Ready` textures.
    #[cfg(windows)]
    struct WithText(std::cell::RefCell<walrus_text::TextEngine>);

    #[cfg(windows)]
    impl WithText {
        fn new() -> Self {
            let fonts = std::path::PathBuf::from(std::env::var("WINDIR").unwrap()).join("Fonts");
            let engine = walrus_text::TextEngine::with_font_files(&[&fonts.join("arial.ttf")]).unwrap();
            assert!(engine.has_family("Arial"));
            Self(std::cell::RefCell::new(engine))
        }
    }

    #[cfg(windows)]
    impl Resources for WithText {
        fn image(&self, asset: u32) -> Option<Texture> {
            Ready.image(asset)
        }
        fn animated_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
            Ready.animated_frame(asset, time)
        }
        fn video_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
            Ready.video_frame(asset, time)
        }
        fn text_layout(&self, text: &str, style: &TextStyle) -> Option<Arc<TextLayout>> {
            Some(self.0.borrow_mut().layout(text, style))
        }
    }

    fn text_scene(transform: &str, group_opacity: Option<f32>) -> CompiledScene {
        let text = format!(
            r##"{{ "id": 2, "transform": {transform}, "content": {{ "type": "text", "text": "Hi", "family": "Arial", "size": 20, "color": "#ff0000" }} }}"##
        );
        match group_opacity {
            None => masked_scene("[2]", &text),
            Some(o) => {
                masked_scene("[1]", &format!(r#"{{ "id": 1, "opacity": {o}, "content": {{ "type": "group", "children": [2] }} }}, {text}"#))
            }
        }
    }

    fn glyph_runs(items: &[DrawItem]) -> Vec<&GlyphRun> {
        items.iter().filter_map(|i| if let DrawItem::Glyphs(g) = i { Some(g) } else { None }).collect()
    }

    #[cfg(windows)]
    #[test]
    fn text_at_its_own_size_lands_on_whole_pixels() {
        let res = WithText::new();
        let scene = text_scene(r#"{ "position": [10.25, 20], "anchor": [0, 0] }"#, None);
        let e = evaluate(&scene, 0.0, &identity_view(), &res);
        assert!(!e.incomplete);
        assert_eq!(e.next_change, NextChange::Never);
        let [run] = glyph_runs(&e.snapshot.items)[..] else { panic!("{:?}", e.snapshot.items) };
        assert_eq!(run.transform, Affine2::IDENTITY, "drawn unscaled, so snapped");
        assert_eq!(run.glyphs.len(), 2);
        assert_eq!((run.color, run.opacity, run.blend), (Color::from_srgb8(255, 0, 0, 255), 1.0, BlendMode::Normal));
        // Pen positions are output pixels near the box's top-left corner; the
        // quarter pixel goes into the glyph key's subpixel bin.
        assert!(run.glyphs.iter().all(|g| (10..40).contains(&g.x) && (20..45).contains(&g.y)), "{:?}", run.glyphs);
        assert!(run.bounds.intersection(&RectF::new(15.0, 30.0, 1.0, 1.0)).is_some(), "{:?}", run.bounds);

        // The same text on an output at twice the size is laid out at 40 px,
        // still on whole pixels, and spaced twice as far.
        let mut view = identity_view();
        view.canvas_to_output = Affine2(Mat3::from_scale(Vec2::splat(2.0)));
        let e2 = evaluate(&scene, 0.0, &view, &res);
        let [run2] = glyph_runs(&e2.snapshot.items)[..] else { panic!() };
        assert_eq!(run2.transform, Affine2::IDENTITY);
        let advance = |r: &GlyphRun| (r.glyphs[1].x - r.glyphs[0].x) as f32;
        assert!((advance(run2) / advance(run) - 2.0).abs() < 0.2, "{} vs {}", advance(run2), advance(run));
        assert_ne!(run2.glyphs[0].key, run.glyphs[0].key, "rasterized at the larger size");
    }

    #[cfg(windows)]
    #[test]
    fn transformed_text_keeps_its_layout_and_carries_the_transform() {
        let res = WithText::new();
        let straight = evaluate(&text_scene(r#"{ "position": [100, 100] }"#, None), 0.0, &identity_view(), &res);
        let rotated = evaluate(&text_scene(r#"{ "position": [100, 100], "rotation": 30 }"#, None), 0.0, &identity_view(), &res);
        let ([a], [b]) = (&glyph_runs(&straight.snapshot.items)[..], &glyph_runs(&rotated.snapshot.items)[..]) else { panic!() };
        assert_ne!(b.transform, Affine2::IDENTITY);
        // Unsnapped runs are placed at the layout origin, in layout pixels.
        assert!(b.glyphs.iter().all(|g| (0..40).contains(&g.x)), "{:?}", b.glyphs);
        assert_eq!(a.glyphs.len(), b.glyphs.len());
        // Bounds follow the rotation: taller than the straight run.
        assert!(b.bounds.height > a.bounds.height);
    }

    #[cfg(windows)]
    #[test]
    fn group_opacity_folds_into_a_lone_text_run() {
        let res = WithText::new();
        let e = evaluate(&text_scene(r#"{ "position": [100, 100] }"#, Some(0.5)), 0.0, &identity_view(), &res);
        let [DrawItem::Glyphs(run)] = &e.snapshot.items[..] else { panic!("{:?}", e.snapshot.items) };
        assert_eq!(run.opacity, 0.5);
    }

    #[test]
    fn text_waits_for_the_text_engine() {
        let e = evaluate(&text_scene(r#"{ "position": [100, 100] }"#, None), 0.0, &identity_view(), &Ready);
        assert!(e.incomplete);
        assert!(glyph_runs(&e.snapshot.items).is_empty());
    }


    // ---- live values -----------------------------------------------------

    /// Hands out fixed values by `source.field` name and records the text
    /// it is asked to lay out (there is no text engine).
    struct Live<'a> {
        scene: &'a CompiledScene,
        values: Vec<(&'static str, Value, NextChange)>,
        laid_out: std::cell::RefCell<Vec<String>>,
    }

    impl<'a> Live<'a> {
        fn new(scene: &'a CompiledScene, values: Vec<(&'static str, Value, NextChange)>) -> Self {
            Live { scene, values, laid_out: Default::default() }
        }
    }

    impl Resources for Live<'_> {
        fn image(&self, _: u32) -> Option<Texture> {
            None
        }
        fn animated_frame(&self, _: u32, _: f64) -> Option<(Texture, NextChange)> {
            None
        }
        fn video_frame(&self, _: u32, _: f64) -> Option<(Texture, NextChange)> {
            None
        }
        fn text_layout(&self, text: &str, _: &TextStyle) -> Option<Arc<TextLayout>> {
            self.laid_out.borrow_mut().push(text.to_owned());
            None
        }
        fn input(&self, input: u32, _: f64) -> Option<(Value, NextChange)> {
            let i = &self.scene.inputs[input as usize];
            let source = &self.scene.sources[i.source as usize].name;
            let field = match &i.field {
                crate::bind::Field::Named(n) => n.clone(),
                crate::bind::Field::Strftime(f) => f.clone(),
            };
            let name = format!("{source}.{field}");
            self.values.iter().find(|(n, ..)| *n == name).map(|(_, v, c)| (v.clone(), *c))
        }
    }

    fn data_scene(nodes: &str, root: &str) -> CompiledScene {
        masked_scene(root, nodes)
    }

    #[test]
    fn bound_properties_replace_their_animation() {
        let scene = data_scene(
            r##"{ "id": 1, "transform": { "position": [50, 50], "anchor": [0, 0], "rotation": 10 },
                  "opacity": { "keyframes": [{ "time": 0, "value": 0 }, { "time": 1, "value": 1 }] },
                  "bindings": [
                    { "target": "rotation", "source": "time.minute_f", "map": { "from": [0, 60], "to": [0, 360] } },
                    { "target": "opacity", "source": "cpu.total", "map": { "from": [0, 100], "to": [0.2, 1] } },
                    { "target": "x", "source": "ram.percent" },
                    { "target": "scale_x", "source": "net.down_mbit" }
                  ],
                  "content": { "type": "solid", "size": [10, 0.5], "color": "#ffffff" } }"##,
            "[1]",
        );
        let live = Live::new(
            &scene,
            vec![
                ("time.minute_f", Value::Number(15.0), NextChange::At(2.5)),
                ("cpu.total", Value::Number(50.0), NextChange::Never),
                ("ram.percent", Value::Number(20.0), NextChange::Never),
                ("net.down_mbit", Value::Number(3.0), NextChange::Never),
            ],
        );
        let e = evaluate(&scene, 0.0, &identity_view(), &live);
        let [q] = quads(&e.snapshot.items)[..] else { panic!("{:?}", e.snapshot.items) };
        // A quarter of a turn, 60% opacity (not the fade's 0), 20 px right.
        assert!((q.opacity - 0.6).abs() < 1e-6, "{}", q.opacity);
        let m = q.transform.0;
        assert!((m.z_axis.x - 20.0).abs() < 1e-4 && (m.z_axis.y - 50.0).abs() < 1e-4, "{m:?}");
        // x axis points down after a quarter turn, scaled by 3 and the box width 10.
        assert!(m.x_axis.x.abs() < 1e-4 && (m.x_axis.y - 30.0).abs() < 1e-3, "{m:?}");
        // The clock input says when it changes next; the other inputs wait for new samples.
        assert_eq!(e.next_change, NextChange::At(2.5));
    }

    #[test]
    fn missing_values_leave_the_property_as_it_is() {
        let scene = data_scene(
            r##"{ "id": 1, "transform": { "rotation": 90 }, "bindings": [{ "target": "rotation", "source": "weather.temperature" }],
                  "content": { "type": "solid", "size": [10, 10], "color": "#ffffff" } }"##,
            "[1]",
        );
        let e = evaluate(&scene, 0.0, &identity_view(), &Live::new(&scene, vec![]));
        let [q] = quads(&e.snapshot.items)[..] else { panic!() };
        assert!((q.transform.0.x_axis.y - 10.0).abs() < 1e-3, "still rotated by its own 90 degrees");
        assert_eq!(e.next_change, NextChange::Never);
        assert!(!e.incomplete, "a missing value does not hold the frame back");
    }

    #[test]
    fn bound_groups_move_what_masks_read_too() {
        let scene = data_scene(
            r##"{ "id": 1, "transform": { "position": [0, 0] }, "bindings": [{ "target": "x", "source": "ram.percent" }],
                  "content": { "type": "group", "children": [2] } },
               { "id": 2, "visible": false, "transform": { "anchor": [0, 0] }, "content": { "type": "solid", "size": [10, 10], "color": "#ffffff" } },
               { "id": 3, "content": { "type": "solid", "size": [10, 10], "color": "#ffffff" },
                 "masks": [{ "source": { "layer": { "node": 2 } } }] }"##,
            "[1, 3]",
        );
        let live = Live::new(&scene, vec![("ram.percent", Value::Number(40.0), NextChange::Never)]);
        let e = evaluate(&scene, 0.0, &identity_view(), &live);
        let masked = e.snapshot.items.iter().find_map(|i| if let DrawItem::Masked { masks, .. } = i { Some(masks) } else { None }).unwrap();
        let MaskSource::Layer { items, .. } = &masked[0].source else { panic!() };
        let [DrawItem::Quad(q)] = &items[..] else { panic!("{items:?}") };
        assert!((q.transform.0.z_axis.x - 40.0).abs() < 1e-4, "the matte follows its bound group: {:?}", q.transform);
    }

    #[test]
    fn templates_fill_text_and_show_dashes_for_missing_values() {
        let scene = data_scene(
            r##"{ "id": 1, "content": { "type": "text", "size": 20,
                  "text": "{time.hour:02}:{time.minute:02} {cpu.total:.0}% {weather.condition:upper} {weather.temperature:.1} {{ok}}" } },
               { "id": 2, "content": { "type": "text", "size": 20, "text": "plain {{braces}}" } },
               { "id": 3, "content": { "type": "text", "size": 20, "text": "{time:%H:%M}" } }"##,
            "[1, 2, 3]",
        );
        let live = Live::new(
            &scene,
            vec![
                ("time.hour", Value::Number(7.0), NextChange::At(60.0)),
                ("time.minute", Value::Number(5.0), NextChange::At(60.0)),
                ("cpu.total", Value::Number(37.4), NextChange::Never),
                ("weather.condition", Value::text("Partly cloudy"), NextChange::Never),
                ("time.%H:%M", Value::text("07:05"), NextChange::At(60.0)),
            ],
        );
        let e = evaluate(&scene, 0.0, &identity_view(), &live);
        assert!(e.incomplete, "there is no text engine here");
        assert_eq!(*live.laid_out.borrow(), vec!["07:05 37% PARTLY CLOUDY -- {ok}", "plain {braces}", "07:05"]);
        assert_eq!(e.next_change, NextChange::At(60.0));
    }

    #[test]
    fn sweep_masks_follow_their_bindings_in_radians() {
        let scene = data_scene(
            r##"{ "id": 1, "content": { "type": "solid", "size": [10, 10], "color": "#ffffff" },
                  "bindings": [{ "target": "sweep", "mask": 0, "source": "cpu.total", "map": { "from": [0, 100], "to": [0, 360] } },
                               { "target": "mask_opacity", "mask": 0, "source": "ram.percent", "map": { "from": [0, 100], "to": [0, 1] } }],
                  "masks": [{ "source": { "gradient": { "kind": "sweep", "from": [5, 5], "to": [90, 10] } } }] }"##,
            "[1]",
        );
        let live = Live::new(
            &scene,
            vec![("cpu.total", Value::Number(25.0), NextChange::Never), ("ram.percent", Value::Number(50.0), NextChange::Never)],
        );
        let e = evaluate(&scene, 0.0, &identity_view(), &live);
        let [DrawItem::Masked { masks, .. }] = &e.snapshot.items[..] else { panic!("{:?}", e.snapshot.items) };
        let MaskSource::Gradient { kind, to, .. } = &masks[0].source else { panic!() };
        assert_eq!(*kind, GradientKind::Sweep);
        assert!((to.x - std::f32::consts::FRAC_PI_2).abs() < 1e-5, "start 90 degrees: {to}");
        assert!((to.y - std::f32::consts::FRAC_PI_2).abs() < 1e-5, "25% of a turn: {to}");
        assert_eq!(masks[0].opacity, 0.5);

        // Out of range values stay on the dial.
        let live = Live::new(&scene, vec![("cpu.total", Value::Number(400.0), NextChange::Never)]);
        let e = evaluate(&scene, 0.0, &identity_view(), &live);
        let [DrawItem::Masked { masks, .. }] = &e.snapshot.items[..] else { panic!() };
        let MaskSource::Gradient { to, .. } = &masks[0].source else { panic!() };
        assert!((to.y - std::f32::consts::TAU).abs() < 1e-5);
    }
}
