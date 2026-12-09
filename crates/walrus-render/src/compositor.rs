//! Draws frame snapshots.
//!
//! Every quad becomes one instance of a unit quad. Groups that need isolation
//! are rendered into a pooled offscreen layer first and then composited as a
//! single quad, so only subtrees that need it pay for an extra target. A layer
//! only covers the part of the output its group can draw on (its *region*),
//! and pooled layers that go unused for a while are freed.
//!
//! [`DrawItem::Cached`] runs are kept in their own textures across frames and
//! re-rendered only when their key changes.
//!
//! A [`DrawItem::Masked`] node is drawn into a layer, its masks are folded
//! into a coverage layer (one pass over the region per mask, combined by
//! fixed-function blending, see `mask.wgsl`), the layer is multiplied by the
//! coverage, and then composited like a group. Coverage layers and the layers
//! that layer masks read go back to the pool as soon as they have been used.

use crate::textures::{SampleFlags, TextureStore};
use crate::{BlendMode, CacheKey, DrawItem, FrameSnapshot, GlyphRun, LAYER_FORMAT, Quad, QuadSource, Wrap};
use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Vec2};
use std::collections::{HashMap, HashSet};
use walrus_core::{Affine2, Color, RectF, SizeU};
use walrus_scene::snapshot::{GradientKind, Mask, MaskChannel, MaskMode, MaskShape, MaskSource};

/// Pooled layers are sized in steps of this many pixels, so regions that
/// move or grow a little keep reusing the same layer.
const LAYER_STEP: u32 = 128;
/// A pooled layer no frame has used for this many frames is freed.
const LAYER_IDLE_FRAMES: u64 = 120;
/// Mask coverage is one value per pixel; 16-bit float keeps soft edges and
/// gradients free of banding.
const COVERAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Instance {
    xform: [f32; 4],
    offset: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
}

const FLAG_DECODE_SRGB: u32 = 1;
const FLAG_OPAQUE: u32 = 2;
/// Keep bilinear filtering inside the quad's uv rectangle, so a crop does
/// not bleed in the neighbouring source pixels at its edges.
const FLAG_CLAMP_UV: u32 = 4;
/// The texture holds glyph coverage in its first channel.
const FLAG_GLYPH: u32 = 8;

/// Which bind group a draw uses.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Binding {
    White,
    Image(crate::TextureKey, Wrap),
    Layer(usize),
    Cache(CacheSlot),
    /// A glyph atlas page: colour glyphs or coverage.
    Glyphs {
        color: bool,
    },
}

/// Where cached layers live: one slot per (scope, id); the epoch says which
/// version of the content the slot holds.
type CacheSlot = (u64, u32);

/// Where a pass draws.
#[derive(Clone, Copy, Debug)]
enum Target {
    Frame,
    Pool(usize),
    Cache(CacheSlot),
}

/// Which shader and blending a draw uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Pipe {
    /// A quad blended onto the target.
    Quad(BlendMode),
    /// Multiplies the target by a coverage layer of the same region.
    ApplyMask,
    /// One mask's coverage, folded into a coverage layer.
    Coverage(MaskMode),
}

#[derive(Clone, Copy, Debug)]
struct Draw {
    binding: Binding,
    pipe: Pipe,
    instance: u32,
}

/// One render pass: a target and its draws.
#[derive(Debug)]
struct Pass {
    target: Target,
    /// Clear to this colour first; `None` keeps the target's contents.
    clear: Option<Color>,
    /// Draws only touch this part of the target (the rest is cleared).
    scissor: Option<Region>,
    draws: Vec<Draw>,
}

/// A rectangle of pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Region {
    fn of_size(size: SizeU) -> Region {
        Region { x: 0, y: 0, width: size.width, height: size.height }
    }

    /// The pixels `r` touches, with a pixel of margin for soft edges and
    /// filtering, inside `within`. `None` when that is nothing.
    fn covering(r: RectF, within: Region) -> Option<Region> {
        // `max`/`min` skip NaN, so a degenerate rectangle covers everything.
        let x0 = (r.x.floor() - 1.0).max(within.x as f32);
        let y0 = (r.y.floor() - 1.0).max(within.y as f32);
        let x1 = ((r.x + r.width).ceil() + 1.0).min((within.x + within.width) as f32);
        let y1 = ((r.y + r.height).ceil() + 1.0).min((within.y + within.height) as f32);
        (x1 > x0 && y1 > y0).then_some(Region { x: x0 as u32, y: y0 as u32, width: (x1 - x0) as u32, height: (y1 - y0) as u32 })
    }

    fn rect(&self) -> RectF {
        RectF::new(self.x as f32, self.y as f32, self.width as f32, self.height as f32)
    }

    fn size(&self) -> SizeU {
        SizeU::new(self.width, self.height)
    }
}

/// How a pass's target relates to the output: target pixel (0, 0) shows
/// output pixel `origin`, and only `visible` (in output pixels) is drawn.
#[derive(Clone, Copy, Debug)]
struct Space {
    origin: Vec2,
    /// The target texture's size.
    size: SizeU,
    visible: Region,
}

impl Space {
    /// A target that is the whole output.
    fn output(size: SizeU) -> Space {
        Space { origin: Vec2::ZERO, size, visible: Region::of_size(size) }
    }

    /// A layer of `size` showing `region` of the output.
    fn layer(region: Region, size: SizeU) -> Space {
        Space { origin: Vec2::new(region.x as f32, region.y as f32), size, visible: region }
    }

    /// The part of the target that is drawn on.
    fn scissor(&self) -> Region {
        Region { x: 0, y: 0, ..self.visible }
    }

    /// Output pixels to target pixels.
    fn place(&self, t: &Affine2) -> Affine2 {
        Affine2(Mat3::from_translation(-self.origin) * t.0)
    }
}

/// Where something can be non-transparent.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Extent {
    Nothing,
    Within(RectF),
    Anywhere,
}

impl Extent {
    fn union(self, other: Extent) -> Extent {
        match (self, other) {
            (Extent::Nothing, e) | (e, Extent::Nothing) => e,
            (Extent::Anywhere, _) | (_, Extent::Anywhere) => Extent::Anywhere,
            (Extent::Within(a), Extent::Within(b)) => Extent::Within(a.union(&b)),
        }
    }

    fn intersection(self, other: Extent) -> Extent {
        match (self, other) {
            (Extent::Nothing, _) | (_, Extent::Nothing) => Extent::Nothing,
            (Extent::Anywhere, e) | (e, Extent::Anywhere) => e,
            (Extent::Within(a), Extent::Within(b)) => a.intersection(&b).map_or(Extent::Nothing, Extent::Within),
        }
    }

    /// The part of `visible` to draw, if any.
    fn region(self, visible: Region) -> Option<Region> {
        match self {
            Extent::Nothing => None,
            Extent::Within(r) => Region::covering(r, visible),
            Extent::Anywhere => Some(visible),
        }
    }

    /// Where `items` draw.
    fn of_items(items: &[DrawItem]) -> Extent {
        items.iter().fold(Extent::Nothing, |e, item| {
            e.union(match item {
                DrawItem::Quad(q) if q.opacity > 0.0 => Extent::Within(q.transform.unit_bounds()),
                DrawItem::Glyphs(g) if g.opacity > 0.0 => Extent::Within(g.bounds),
                DrawItem::Quad(_) | DrawItem::Glyphs(_) => Extent::Nothing,
                DrawItem::Group { items, .. } => Extent::of_items(items),
                DrawItem::Masked { items, masks, .. } => Extent::of_items(items).intersection(Extent::of_coverage(masks)),
                DrawItem::Cached { .. } => Extent::Anywhere,
            })
        })
    }

    /// Where `masks` leave any coverage.
    fn of_coverage(masks: &[Mask]) -> Extent {
        let start = if Mask::initial_coverage(masks) > 0.0 { Extent::Anywhere } else { Extent::Nothing };
        masks.iter().fold(start, |cov, m| {
            let support = if m.invert { Extent::Anywhere } else { Extent::of_mask(m) };
            match m.mode {
                MaskMode::Add | MaskMode::Difference => cov.union(support),
                MaskMode::Intersect => cov.intersection(support),
                MaskMode::Subtract => cov,
            }
        })
    }

    /// Where a mask (not inverted) covers anything.
    fn of_mask(m: &Mask) -> Extent {
        match &m.source {
            MaskSource::Shape { to_output, size, feather, .. } => {
                let local = RectF::new(-feather / 2.0, -feather / 2.0, size.x + feather, size.y + feather);
                Extent::Within(Affine2(to_output.0 * Affine2::from_rect(&local).0).unit_bounds())
            }
            MaskSource::Image { to_output, .. } => Extent::Within(to_output.unit_bounds()),
            MaskSource::Layer { items, .. } => Extent::of_items(items),
            MaskSource::Gradient { .. } => Extent::Anywhere,
        }
    }
}

/// An offscreen texture the compositor draws into and then samples.
#[derive(Debug)]
struct Layer {
    size: SizeU,
    format: wgpu::TextureFormat,
    /// The last frame (see [`Compositor::begin_frame`]) that drew with it.
    last_used: u64,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

#[derive(Debug)]
struct CachedLayer {
    epoch: u64,
    layer: Layer,
}

#[derive(Debug)]
pub struct Compositor {
    shader: wgpu::ShaderModule,
    mask_shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    pipelines: HashMap<(Pipe, wgpu::TextureFormat), wgpu::RenderPipeline>,
    instances: wgpu::Buffer,
    instance_capacity: u64,
    /// Instances already written to `instances` for the current submission.
    instance_cursor: u64,
    layer_sampler: wgpu::Sampler,
    /// Pool for isolated groups and masks, reused every frame.
    layers: Vec<Layer>,
    /// Counts [`begin_frame`](Self::begin_frame) calls.
    frame: u64,
    caches: HashMap<CacheSlot, CachedLayer>,
}

fn blend_state(pipe: Pipe) -> wgpu::BlendState {
    use wgpu::{BlendComponent, BlendFactor as F, BlendOperation as Op};
    let c = |src_factor, dst_factor| BlendComponent { src_factor, dst_factor, operation: Op::Add };
    let alpha = c(F::One, F::OneMinusSrcAlpha);
    match pipe {
        Pipe::Quad(mode) => {
            let color = match mode {
                BlendMode::Normal => alpha,
                BlendMode::Add => c(F::One, F::One),
                // Cs*Cd + Cd*(1-as): exact for an opaque backdrop.
                BlendMode::Multiply => c(F::Dst, F::OneMinusSrcAlpha),
                // Cs + Cd*(1-Cs)
                BlendMode::Screen => c(F::One, F::OneMinusSrc),
            };
            wgpu::BlendState { color, alpha }
        }
        // Target * coverage (the coverage is in every channel).
        Pipe::ApplyMask => wgpu::BlendState { color: c(F::Zero, F::Src), alpha: c(F::Zero, F::SrcAlpha) },
        // Coverage m folded into coverage c (the same value in every channel).
        Pipe::Coverage(mode) => {
            let (color, alpha) = match mode {
                // m + c(1-m)
                MaskMode::Add => (c(F::One, F::OneMinusSrc), c(F::One, F::OneMinusSrcAlpha)),
                // c(1-m)
                MaskMode::Subtract => (c(F::Zero, F::OneMinusSrc), c(F::Zero, F::OneMinusSrcAlpha)),
                // c*m
                MaskMode::Intersect => (c(F::Zero, F::Src), c(F::Zero, F::SrcAlpha)),
                // m(1-c) + c(1-m)
                MaskMode::Difference => (c(F::OneMinusDst, F::OneMinusSrc), c(F::OneMinusDstAlpha, F::OneMinusSrcAlpha)),
            };
            wgpu::BlendState { color, alpha }
        }
    }
}

impl Compositor {
    pub fn new(device: &wgpu::Device, textures: &TextureStore) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("quad"),
            source: wgpu::ShaderSource::Wgsl(include_str!("quad.wgsl").into()),
        });
        let mask_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mask"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mask.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("quad"),
            bind_group_layouts: &[Some(&textures.layout)],
            immediate_size: 0,
        });
        let instance_capacity = 256;
        Self {
            instances: Self::make_instance_buffer(device, instance_capacity),
            instance_capacity,
            instance_cursor: 0,
            shader,
            mask_shader,
            layout,
            pipelines: HashMap::new(),
            layer_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            layers: Vec::new(),
            frame: 0,
            caches: HashMap::new(),
        }
    }

    fn make_instance_buffer(device: &wgpu::Device, count: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("quad instances"),
            size: count * size_of::<Instance>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn pipeline(&mut self, device: &wgpu::Device, pipe: Pipe, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        let (shader, fragment) = match pipe {
            Pipe::Quad(_) => (&self.shader, "fs_main"),
            Pipe::Coverage(_) => (&self.mask_shader, "fs_main"),
            Pipe::ApplyMask => (&self.mask_shader, "fs_apply"),
        };
        let layout = &self.layout;
        self.pipelines.entry((pipe, format)).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("quad"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Instance>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4],
                    })],
                },
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend_state(pipe)), write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    /// Takes the smallest free layer of `format` and at least `size` from
    /// the pool, creating one if needed.
    fn acquire_layer(
        &mut self,
        device: &wgpu::Device,
        textures: &TextureStore,
        size: SizeU,
        format: wgpu::TextureFormat,
        in_use: &mut Vec<bool>,
    ) -> usize {
        let fits = |l: &Layer| l.format == format && l.size.width >= size.width && l.size.height >= size.height;
        let free = self.layers.iter().enumerate().filter(|(i, l)| !in_use[*i] && fits(l));
        let i = match free.min_by_key(|(_, l)| l.size.width as u64 * l.size.height as u64) {
            Some((i, _)) => i,
            None => {
                let step = SizeU::new(size.width.next_multiple_of(LAYER_STEP), size.height.next_multiple_of(LAYER_STEP));
                self.layers.push(self.make_layer(device, textures, step, format, "pooled layer"));
                in_use.push(false);
                self.layers.len() - 1
            }
        };
        in_use[i] = true;
        self.layers[i].last_used = self.frame;
        i
    }

    fn make_layer(&self, device: &wgpu::Device, textures: &TextureStore, size: SizeU, format: wgpu::TextureFormat, label: &str) -> Layer {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &textures.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.layer_sampler) },
            ],
        });
        Layer { size, format, last_used: self.frame, _texture: texture, view, bind_group }
    }

    /// Frees the pooled group layers (they are recreated on demand). Cached
    /// layers are kept.
    pub fn trim(&mut self) {
        self.layers.clear();
    }

    /// Frees every cached layer of `scope` (for example when an output goes away).
    pub fn drop_cache_scope(&mut self, scope: u64) {
        self.caches.retain(|(s, _), _| *s != scope);
    }

    /// Approximate GPU memory held by pooled and cached layers.
    pub fn layer_memory_bytes(&self) -> u64 {
        let bytes = |l: &Layer| {
            let texel = l.format.block_copy_size(None).unwrap_or(8) as u64;
            l.size.width as u64 * l.size.height as u64 * texel
        };
        self.layers.iter().map(bytes).sum::<u64>() + self.caches.values().map(|c| bytes(&c.layer)).sum::<u64>()
    }

    /// Starts a new submission. Call before encoding the first target of each
    /// `queue.submit`; every [`encode`](Self::encode) until the next call
    /// gets its own region of the instance buffer, so several outputs can be
    /// encoded and then submitted together.
    ///
    /// Also frees pooled layers that no frame has needed for a while.
    pub fn begin_frame(&mut self) {
        self.instance_cursor = 0;
        self.frame += 1;
        let frame = self.frame;
        self.layers.retain(|l| frame - l.last_used <= LAYER_IDLE_FRAMES);
    }

    /// Records commands that draw `snapshot` into `target` (a view in `format`).
    ///
    /// Instance data is uploaded with `queue.write_buffer`, which takes effect
    /// at the next submit; see [`begin_frame`](Self::begin_frame).
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        textures: &TextureStore,
        snapshot: &FrameSnapshot,
        target: &wgpu::TextureView,
        format: wgpu::TextureFormat,
    ) -> wgpu::CommandBuffer {
        let size = snapshot.size;
        let mut b = Builder {
            output: size,
            instances: Vec::new(),
            passes: Vec::new(),
            in_use: vec![false; self.layers.len()],
            caches_used: HashSet::new(),
        };
        let root =
            self.build_pass(device, textures, Space::output(size), &snapshot.items, Target::Frame, Some(snapshot.clear), None, &mut b);
        debug_assert_eq!(root, b.passes.len() - 1);
        if let Some(scope) = snapshot.cache_scope {
            self.caches.retain(|slot, _| slot.0 != scope || b.caches_used.contains(slot));
        }
        let Builder { instances, passes, .. } = b;

        let count = instances.len() as u64;
        if self.instance_cursor + count > self.instance_capacity {
            // Command buffers encoded earlier in this submission keep the old
            // buffer alive and read their own region of it; continue in a
            // fresh, larger buffer.
            self.instance_capacity = self.instance_capacity.max(count.next_power_of_two()) * 2;
            self.instances = Self::make_instance_buffer(device, self.instance_capacity);
            self.instance_cursor = 0;
        }
        let base = self.instance_cursor;
        if count > 0 {
            let stride = size_of::<Instance>() as u64;
            queue.write_buffer(&self.instances, base * stride, bytemuck::cast_slice(&instances));
        }
        self.instance_cursor += count;
        let base = base as u32;

        // Make sure every pipeline exists before borrowing them immutably.
        for p in &passes {
            let fmt = match p.target {
                Target::Frame => format,
                Target::Pool(i) => self.layers[i].format,
                Target::Cache(_) => LAYER_FORMAT,
            };
            for d in &p.draws {
                self.pipeline(device, d.pipe, fmt);
            }
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        for p in &passes {
            let (view, fmt) = match p.target {
                Target::Pool(i) => (&self.layers[i].view, self.layers[i].format),
                Target::Cache(slot) => (&self.caches[&slot].layer.view, LAYER_FORMAT),
                Target::Frame => (target, format),
            };
            let load = match p.clear {
                Some(color) => {
                    let c = color.premultiplied();
                    wgpu::LoadOp::Clear(wgpu::Color { r: c[0] as f64, g: c[1] as f64, b: c[2] as f64, a: c[3] as f64 })
                }
                None => wgpu::LoadOp::Load,
            };
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_vertex_buffer(0, self.instances.slice(..));
            if let Some(r) = p.scissor {
                rp.set_scissor_rect(r.x, r.y, r.width, r.height);
            }
            // Consecutive draws with the same texture and pipeline (glyphs,
            // mostly) go out as one instanced draw.
            let mut at = 0;
            while at < p.draws.len() {
                let d = p.draws[at];
                let mut end = at + 1;
                while p
                    .draws
                    .get(end)
                    .is_some_and(|n| n.binding == d.binding && n.pipe == d.pipe && n.instance == d.instance + (end - at) as u32)
                {
                    end += 1;
                }
                let count = (end - at) as u32;
                at = end;
                let bg = match d.binding {
                    Binding::White => &textures.white.clamp,
                    Binding::Image(key, wrap) => match textures.get(key) {
                        Some(img) if wrap == Wrap::Repeat => &img.repeat,
                        Some(img) => &img.clamp,
                        None => continue,
                    },
                    Binding::Layer(i) => &self.layers[i].bind_group,
                    Binding::Cache(slot) => &self.caches[&slot].layer.bind_group,
                    Binding::Glyphs { color } => match textures.glyphs.page(color) {
                        Some(page) => &page.bind_group,
                        None => continue,
                    },
                };
                rp.set_pipeline(&self.pipelines[&(d.pipe, fmt)]);
                rp.set_bind_group(0, bg, &[]);
                rp.draw(0..4, base + d.instance..base + d.instance + count);
            }
        }
        encoder.finish()
    }

    /// Builds the pass for `items` (after the passes of any nested groups and
    /// stale caches) and returns its index.
    #[allow(clippy::too_many_arguments)]
    fn build_pass(
        &mut self,
        device: &wgpu::Device,
        textures: &TextureStore,
        space: Space,
        items: &[DrawItem],
        target: Target,
        clear: Option<Color>,
        scissor: Option<Region>,
        b: &mut Builder,
    ) -> usize {
        let mut draws = Vec::with_capacity(items.len());
        for item in items {
            match item {
                DrawItem::Quad(q) => {
                    if let Some(d) = push_quad(textures, &space, q, &mut b.instances) {
                        draws.push(d);
                    }
                }
                DrawItem::Glyphs(run) => push_glyphs(textures, &space, run, &mut b.instances, &mut draws),
                DrawItem::Group { items: children, opacity, blend } => {
                    let Some(region) = Extent::of_items(children).region(space.visible).filter(|_| *opacity > 0.0) else {
                        continue;
                    };
                    let layer = self.acquire_layer(device, textures, region.size(), LAYER_FORMAT, &mut b.in_use);
                    let inner = Space::layer(region, self.layers[layer].size);
                    self.build_pass(
                        device,
                        textures,
                        inner,
                        children,
                        Target::Pool(layer),
                        Some(Color::TRANSPARENT),
                        Some(inner.scissor()),
                        b,
                    );
                    let size = self.layers[layer].size;
                    draws.push(layer_draw(&space, region, size, Binding::Layer(layer), *opacity, Pipe::Quad(*blend), &mut b.instances));
                }
                DrawItem::Masked { items: children, masks, opacity, blend } => {
                    let extent = Extent::of_items(std::slice::from_ref(item));
                    let Some(region) = extent.region(space.visible).filter(|_| *opacity > 0.0) else {
                        continue;
                    };
                    let layer = self.build_masked(device, textures, region, children, masks, b);
                    let size = self.layers[layer].size;
                    draws.push(layer_draw(&space, region, size, Binding::Layer(layer), *opacity, Pipe::Quad(*blend), &mut b.instances));
                }
                DrawItem::Cached { key, clear, items: children } => {
                    // Cached layers always cover the whole output.
                    let size = space.visible.size();
                    let slot = (key.scope, key.id);
                    b.caches_used.insert(slot);
                    let fresh = self.caches.get(&slot).is_some_and(|c| c.epoch == key.epoch && c.layer.size == b.output);
                    if !fresh {
                        self.refresh_cache(device, textures, b.output, *key);
                        self.build_pass(device, textures, Space::output(b.output), children, Target::Cache(slot), Some(*clear), None, b);
                    }
                    debug_assert_eq!(size, b.output, "cached runs are only made at the top of a frame");
                    let full = Region::of_size(b.output);
                    draws.push(layer_draw(
                        &space,
                        full,
                        b.output,
                        Binding::Cache(slot),
                        1.0,
                        Pipe::Quad(BlendMode::Normal),
                        &mut b.instances,
                    ));
                }
            }
        }
        b.passes.push(Pass { target, clear, scissor, draws });
        b.passes.len() - 1
    }

    /// Draws `items` into a pool layer and multiplies it by the coverage of
    /// `masks`, both only within `region` (output pixels); returns the layer,
    /// which shows `region` from its top-left corner.
    fn build_masked(
        &mut self,
        device: &wgpu::Device,
        textures: &TextureStore,
        region: Region,
        items: &[DrawItem],
        masks: &[Mask],
        b: &mut Builder,
    ) -> usize {
        let layer = |this: &mut Self, b: &mut Builder, format| {
            let i = this.acquire_layer(device, textures, region.size(), format, &mut b.in_use);
            (i, Space::layer(region, this.layers[i].size))
        };
        let (content, content_space) = layer(self, b, LAYER_FORMAT);
        let scissor = Some(content_space.scissor());
        self.build_pass(device, textures, content_space, items, Target::Pool(content), Some(Color::TRANSPARENT), scissor, b);

        // What layer masks read, each in its own layer.
        let mut sources = Vec::new();
        for m in masks {
            if let MaskSource::Layer { items, .. } = &m.source {
                let (l, space) = layer(self, b, LAYER_FORMAT);
                self.build_pass(device, textures, space, items, Target::Pool(l), Some(Color::TRANSPARENT), scissor, b);
                sources.push(l);
            }
        }

        let (coverage, coverage_space) = layer(self, b, COVERAGE_FORMAT);
        let start = Mask::initial_coverage(masks);
        let mut draws = Vec::with_capacity(masks.len());
        let mut next_source = sources.iter();
        for m in masks {
            let found = match &m.source {
                MaskSource::Shape { .. } | MaskSource::Gradient { .. } => Some((Binding::White, SampleFlags::default(), None)),
                MaskSource::Image { key, .. } => textures.get(*key).map(|img| (Binding::Image(*key, Wrap::Clamp), img.flags, None)),
                MaskSource::Layer { .. } => {
                    next_source.next().map(|l| (Binding::Layer(*l), SampleFlags::default(), Some(self.layers[*l].size)))
                }
            };
            // A texture that went away covers nothing.
            let instance = match found {
                Some((binding, flags, source_size)) => {
                    b.instances.push(mask_instance(&coverage_space, m, flags, source_size));
                    binding
                }
                None => {
                    b.instances.push(Instance { xform: [0.0; 4], offset: [0.0; 4], uv: [0.0; 4], color: [0.0; 4] });
                    Binding::White
                }
            };
            draws.push(Draw { binding: instance, pipe: Pipe::Coverage(m.mode), instance: b.instances.len() as u32 - 1 });
        }
        let clear = Some(Color::linear(start, start, start, start));
        b.passes.push(Pass { target: Target::Pool(coverage), clear, scissor, draws });
        for l in sources {
            b.in_use[l] = false;
        }

        // `fs_apply` reads the coverage texel under each pixel (both layers
        // show the region from their corner); the instance is unused.
        b.instances.push(Instance { xform: [0.0; 4], offset: [0.0; 4], uv: [0.0; 4], color: [0.0; 4] });
        let apply = Draw { binding: Binding::Layer(coverage), pipe: Pipe::ApplyMask, instance: b.instances.len() as u32 - 1 };
        b.passes.push(Pass { target: Target::Pool(content), clear: None, scissor, draws: vec![apply] });
        b.in_use[coverage] = false;
        content
    }

    /// Makes the slot for `key` hold a texture of `size` marked with the
    /// key's epoch; its contents are redrawn by the caller.
    fn refresh_cache(&mut self, device: &wgpu::Device, textures: &TextureStore, size: SizeU, key: CacheKey) {
        let slot = (key.scope, key.id);
        match self.caches.get_mut(&slot) {
            Some(c) if c.layer.size == size => c.epoch = key.epoch,
            _ => {
                let layer = self.make_layer(device, textures, size, LAYER_FORMAT, "cached layer");
                self.caches.insert(slot, CachedLayer { epoch: key.epoch, layer });
            }
        }
    }
}

/// State collected while building the passes of one frame.
struct Builder {
    /// Size of the output being drawn.
    output: SizeU,
    instances: Vec<Instance>,
    passes: Vec<Pass>,
    /// Pool layers taken this frame.
    in_use: Vec<bool>,
    caches_used: HashSet<CacheSlot>,
}

/// A quad over `region` (output pixels) that samples a layer of `size`
/// showing that region from its top-left corner.
fn layer_draw(
    space: &Space,
    region: Region,
    size: SizeU,
    binding: Binding,
    opacity: f32,
    pipe: Pipe,
    instances: &mut Vec<Instance>,
) -> Draw {
    let uv = RectF::new(0.0, 0.0, region.width as f32 / size.width as f32, region.height as f32 / size.height as f32);
    let quad = Affine2::from_rect(&region.rect());
    instances.push(make_instance(space, &quad, uv, [1.0; 4], opacity, SampleFlags::default(), false));
    Draw { binding, pipe, instance: instances.len() as u32 - 1 }
}

const MASK_INVERT: u32 = 8;
const MASK_LUMINANCE: u32 = 16;
const MASK_DECODE_SRGB: u32 = 32;
const MASK_OPAQUE: u32 = 64;

/// The instance `mask.wgsl` draws for `m` into a coverage layer in `space`.
/// `source_size` is the size of the layer a layer mask reads, which shows
/// the same region.
fn mask_instance(space: &Space, m: &Mask, flags: SampleFlags, source_size: Option<SizeU>) -> Instance {
    // Coverage-layer pixels to output pixels.
    let to_output = Affine2(Mat3::from_translation(space.origin));
    // `to_local` maps coverage-layer pixels to the mask's own space.
    let (to_local, kind, c, d, channel) = match &m.source {
        MaskSource::Shape { shape, to_output: placed, size, radius, feather } => {
            let inv = Affine2(placed.inverse().0 * to_output.0);
            // Local units per output pixel, for a one-pixel soft edge.
            let per_pixel = 0.5 * (inv.0.x_axis.truncate().length() + inv.0.y_axis.truncate().length());
            let kind = match shape {
                MaskShape::Rectangle => 0,
                MaskShape::Ellipse => 1,
            };
            (inv, kind, [size.x, size.y, *radius, *feather], [per_pixel, 0.0, 0.0, 0.0], MaskChannel::Alpha)
        }
        MaskSource::Gradient { kind, to_output: placed, from, to } => {
            let inv = Affine2(placed.inverse().0 * to_output.0);
            let per_pixel = 0.5 * (inv.0.x_axis.truncate().length() + inv.0.y_axis.truncate().length());
            let kind = match kind {
                GradientKind::Linear => 2,
                GradientKind::Radial => 3,
                GradientKind::Sweep => 6,
            };
            (inv, kind, [from.x, from.y, to.x, to.y], [per_pixel, 0.0, 0.0, 0.0], MaskChannel::Alpha)
        }
        MaskSource::Image { to_output: placed, uv, channel, .. } => {
            (Affine2(placed.inverse().0 * to_output.0), 4, [uv.x, uv.y, uv.width, uv.height], [0.0; 4], *channel)
        }
        MaskSource::Layer { channel, .. } => {
            let s = source_size.unwrap_or(space.size);
            (Affine2::scale(Vec2::new(1.0 / s.width as f32, 1.0 / s.height as f32)), 5, [0.0; 4], [0.0; 4], *channel)
        }
    };
    let bits = kind
        | if m.invert { MASK_INVERT } else { 0 }
        | if channel == MaskChannel::Luminance { MASK_LUMINANCE } else { 0 }
        | if flags.decode_srgb { MASK_DECODE_SRGB } else { 0 }
        | if flags.force_opaque { MASK_OPAQUE } else { 0 };
    let l = to_local.0;
    Instance {
        xform: [l.x_axis.x, l.x_axis.y, l.y_axis.x, l.y_axis.y],
        offset: [l.z_axis.x, l.z_axis.y, m.opacity.clamp(0.0, 1.0), bits as f32],
        uv: c,
        color: d,
    }
}

/// An instance drawing the unit quad mapped by `transform` (to output pixels).
fn make_instance(
    space: &Space,
    transform: &Affine2,
    uv: RectF,
    color: [f32; 4],
    opacity: f32,
    flags: SampleFlags,
    clamp_uv: bool,
) -> Instance {
    let bits = if flags.decode_srgb { FLAG_DECODE_SRGB } else { 0 }
        | if flags.force_opaque { FLAG_OPAQUE } else { 0 }
        | if clamp_uv { FLAG_CLAMP_UV } else { 0 };
    // Target pixels -> clip space: x' = 2x/w - 1, y' = 1 - 2y/h.
    let m = space.place(transform).0;
    let sx = 2.0 / space.size.width as f32;
    let sy = -2.0 / space.size.height as f32;
    Instance {
        xform: [m.x_axis.x * sx, m.x_axis.y * sy, m.y_axis.x * sx, m.y_axis.y * sy],
        offset: [m.z_axis.x * sx - 1.0, m.z_axis.y * sy + 1.0, opacity.clamp(0.0, 1.0), bits as f32],
        uv: [uv.x, uv.y, uv.width, uv.height],
        color,
    }
}

/// One instance per glyph the atlas holds.
fn push_glyphs(textures: &TextureStore, space: &Space, run: &GlyphRun, instances: &mut Vec<Instance>, draws: &mut Vec<Draw>) {
    if run.opacity <= 0.0 {
        return;
    }
    let tint = run.color.premultiplied();
    let alpha = run.color.a;
    for g in &run.glyphs {
        let Some(e) = textures.glyphs.get(&g.key) else { continue };
        let Some(page) = textures.glyphs.page(e.color) else { continue };
        let rect = RectF::new((g.x + e.left) as f32, (g.y - e.top) as f32, e.size.width as f32, e.size.height as f32);
        let transform = Affine2(run.transform.0 * Affine2::from_rect(&rect).0);
        let p = page.size as f32;
        let uv = RectF::new(e.x as f32 / p, e.y as f32 / p, e.size.width as f32 / p, e.size.height as f32 / p);
        let mut inst = if e.color {
            // Colour glyphs keep their colours; the text colour's alpha fades them.
            let flags = SampleFlags { decode_srgb: true, force_opaque: false };
            make_instance(space, &transform, uv, [alpha; 4], run.opacity, flags, false)
        } else {
            make_instance(space, &transform, uv, tint, run.opacity, SampleFlags::default(), false)
        };
        if !e.color {
            inst.offset[3] = (inst.offset[3] as u32 | FLAG_GLYPH) as f32;
        }
        instances.push(inst);
        draws.push(Draw { binding: Binding::Glyphs { color: e.color }, pipe: Pipe::Quad(run.blend), instance: instances.len() as u32 - 1 });
    }
}

fn push_quad(textures: &TextureStore, space: &Space, q: &Quad, instances: &mut Vec<Instance>) -> Option<Draw> {
    if q.opacity <= 0.0 {
        return None;
    }
    let (binding, color, decode) = match q.source {
        QuadSource::Solid(c) => (Binding::White, c.premultiplied(), SampleFlags::default()),
        QuadSource::Texture { key, wrap } => {
            let img = textures.get(key)?;
            (Binding::Image(key, wrap), [1.0; 4], img.flags)
        }
    };
    // Crops need clamping; full images and repeating tiles do not.
    let clamp_uv = matches!(q.source, QuadSource::Texture { wrap: Wrap::Clamp, .. }) && q.uv != RectF::UNIT;
    instances.push(make_instance(space, &q.transform, q.uv, color, q.opacity, decode, clamp_uv));
    Some(Draw { binding, pipe: Pipe::Quad(q.blend), instance: instances.len() as u32 - 1 })
}
