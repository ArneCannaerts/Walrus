//! Draws frame snapshots.
//!
//! Every quad becomes one instance of a unit quad. Groups that need isolation
//! are rendered into a pooled offscreen layer first and then composited as a
//! single quad, so only subtrees that need it pay for an extra target.

use crate::textures::{SampleFlags, TextureStore};
use crate::{BlendMode, DrawItem, FrameSnapshot, LAYER_FORMAT, Quad, QuadSource, Wrap};
use bytemuck::{Pod, Zeroable};
use std::collections::HashMap;
use walrus_core::{Affine2, Color, RectF, SizeU};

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

/// Which bind group a draw uses.
#[derive(Clone, Copy, Debug)]
enum Binding {
    White,
    Image(crate::TextureKey, Wrap),
    Layer(usize),
}

#[derive(Clone, Copy, Debug)]
struct Draw {
    binding: Binding,
    blend: BlendMode,
    instance: u32,
}

/// One render pass: a target (output or a pooled layer) and its draws.
#[derive(Debug)]
struct Pass {
    target: Option<usize>, // None = the frame target
    clear: Color,
    draws: Vec<Draw>,
}

#[derive(Debug)]
struct Layer {
    size: SizeU,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

#[derive(Debug)]
pub struct Compositor {
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    pipelines: HashMap<(BlendMode, wgpu::TextureFormat), wgpu::RenderPipeline>,
    instances: wgpu::Buffer,
    instance_capacity: u64,
    /// Instances already written to `instances` for the current submission.
    instance_cursor: u64,
    layer_sampler: wgpu::Sampler,
    layers: Vec<Layer>,
}

fn blend_state(mode: BlendMode) -> wgpu::BlendState {
    use wgpu::{BlendComponent, BlendFactor as F, BlendOperation as Op};
    let alpha = BlendComponent { src_factor: F::One, dst_factor: F::OneMinusSrcAlpha, operation: Op::Add };
    let color = match mode {
        BlendMode::Normal => alpha,
        BlendMode::Add => BlendComponent { src_factor: F::One, dst_factor: F::One, operation: Op::Add },
        // Cs*Cd + Cd*(1-as): exact for an opaque backdrop.
        BlendMode::Multiply => BlendComponent { src_factor: F::Dst, dst_factor: F::OneMinusSrcAlpha, operation: Op::Add },
        // Cs + Cd*(1-Cs)
        BlendMode::Screen => BlendComponent { src_factor: F::One, dst_factor: F::OneMinusSrc, operation: Op::Add },
    };
    wgpu::BlendState { color, alpha }
}

impl Compositor {
    pub fn new(device: &wgpu::Device, textures: &TextureStore) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("quad"),
            source: wgpu::ShaderSource::Wgsl(include_str!("quad.wgsl").into()),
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
            layout,
            pipelines: HashMap::new(),
            layer_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            layers: Vec::new(),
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

    fn pipeline(&mut self, device: &wgpu::Device, blend: BlendMode, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        let (shader, layout) = (&self.shader, &self.layout);
        self.pipelines.entry((blend, format)).or_insert_with(|| {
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
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend_state(blend)),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    /// Takes a free layer of `size` from the pool, creating one if needed.
    fn acquire_layer(&mut self, device: &wgpu::Device, textures: &TextureStore, size: SizeU, in_use: &mut Vec<bool>) -> usize {
        for (i, l) in self.layers.iter().enumerate() {
            if l.size == size && !in_use[i] {
                in_use[i] = true;
                return i;
            }
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("group layer"),
            size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: LAYER_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("group layer"),
            layout: &textures.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.layer_sampler) },
            ],
        });
        self.layers.push(Layer { size, _texture: texture, view, bind_group });
        in_use.push(true);
        self.layers.len() - 1
    }

    /// Frees pooled layers that were not used in the last frame.
    pub fn trim(&mut self) {
        self.layers.clear();
    }

    /// Approximate GPU memory held by pooled layers.
    pub fn layer_memory_bytes(&self) -> u64 {
        self.layers.iter().map(|l| l.size.width as u64 * l.size.height as u64 * 8).sum()
    }

    /// Starts a new submission. Call before encoding the first target of each
    /// `queue.submit`; every [`encode`](Self::encode) until the next call
    /// gets its own region of the instance buffer, so several outputs can be
    /// encoded and then submitted together.
    pub fn begin_frame(&mut self) {
        self.instance_cursor = 0;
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
        let mut instances = Vec::new();
        let mut passes = Vec::new();
        let mut in_use = vec![false; self.layers.len()];
        let root = self.build_pass(device, textures, size, &snapshot.items, None, snapshot.clear, &mut instances, &mut passes, &mut in_use);
        debug_assert_eq!(root, passes.len() - 1);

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
            let fmt = if p.target.is_some() { LAYER_FORMAT } else { format };
            for d in &p.draws {
                self.pipeline(device, d.blend, fmt);
            }
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        for p in &passes {
            let (view, fmt) = match p.target {
                Some(i) => (&self.layers[i].view, LAYER_FORMAT),
                None => (target, format),
            };
            let c = p.clear.premultiplied();
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: c[0] as f64, g: c[1] as f64, b: c[2] as f64, a: c[3] as f64 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_vertex_buffer(0, self.instances.slice(..));
            for d in &p.draws {
                let bg = match d.binding {
                    Binding::White => &textures.white.clamp,
                    Binding::Image(key, wrap) => match textures.get(key) {
                        Some(img) if wrap == Wrap::Repeat => &img.repeat,
                        Some(img) => &img.clamp,
                        None => continue,
                    },
                    Binding::Layer(i) => &self.layers[i].bind_group,
                };
                rp.set_pipeline(&self.pipelines[&(d.blend, fmt)]);
                rp.set_bind_group(0, bg, &[]);
                rp.draw(0..4, base + d.instance..base + d.instance + 1);
            }
        }
        encoder.finish()
    }

    /// Builds the pass for `items` (after the passes of any nested groups) and
    /// returns its index.
    #[allow(clippy::too_many_arguments)]
    fn build_pass(
        &mut self,
        device: &wgpu::Device,
        textures: &TextureStore,
        size: SizeU,
        items: &[DrawItem],
        target: Option<usize>,
        clear: Color,
        instances: &mut Vec<Instance>,
        passes: &mut Vec<Pass>,
        in_use: &mut Vec<bool>,
    ) -> usize {
        let mut draws = Vec::with_capacity(items.len());
        for item in items {
            match item {
                DrawItem::Quad(q) => {
                    if let Some(d) = push_quad(textures, size, q, instances) {
                        draws.push(d);
                    }
                }
                DrawItem::Group { items: children, opacity, blend } => {
                    if *opacity <= 0.0 || children.is_empty() {
                        continue;
                    }
                    let layer = self.acquire_layer(device, textures, size, in_use);
                    self.build_pass(device, textures, size, children, Some(layer), Color::TRANSPARENT, instances, passes, in_use);
                    let full = RectF::new(0.0, 0.0, size.width as f32, size.height as f32);
                    instances.push(make_instance(
                        size,
                        &Affine2::from_rect(&full),
                        RectF::UNIT,
                        [1.0; 4],
                        *opacity,
                        SampleFlags::default(),
                    ));
                    draws.push(Draw { binding: Binding::Layer(layer), blend: *blend, instance: instances.len() as u32 - 1 });
                }
            }
        }
        passes.push(Pass { target, clear, draws });
        passes.len() - 1
    }
}

fn make_instance(size: SizeU, transform: &Affine2, uv: RectF, color: [f32; 4], opacity: f32, flags: SampleFlags) -> Instance {
    let bits = if flags.decode_srgb { FLAG_DECODE_SRGB } else { 0 } | if flags.force_opaque { FLAG_OPAQUE } else { 0 };
    // Output pixels -> clip space: x' = 2x/w - 1, y' = 1 - 2y/h.
    let m = transform.0;
    let sx = 2.0 / size.width as f32;
    let sy = -2.0 / size.height as f32;
    Instance {
        xform: [m.x_axis.x * sx, m.x_axis.y * sy, m.y_axis.x * sx, m.y_axis.y * sy],
        offset: [m.z_axis.x * sx - 1.0, m.z_axis.y * sy + 1.0, opacity.clamp(0.0, 1.0), bits as f32],
        uv: [uv.x, uv.y, uv.width, uv.height],
        color,
    }
}

fn push_quad(textures: &TextureStore, size: SizeU, q: &Quad, instances: &mut Vec<Instance>) -> Option<Draw> {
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
    instances.push(make_instance(size, &q.transform, q.uv, color, q.opacity, decode));
    Some(Draw { binding, blend: q.blend, instance: instances.len() as u32 - 1 })
}
