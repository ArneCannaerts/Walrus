//! Turns decoded video frames into a texture the compositor can draw.
//!
//! A video decoder writes each frame into one of a few *slots* (textures it
//! shares with the render device). When a new frame is due, [`FrameConverter`]
//! converts that slot into the player's single *target* texture on the GPU,
//! and the slot can be reused by the decoder right after that submission.
//! The compositor only ever samples the target, so it never waits on the
//! decoder and every output showing the video samples the same frame.
//!
//! Slots hold either NV12 (the decoder's native output: we convert Y'CbCr to
//! R'G'B' ourselves, which avoids Media Foundation's video processor and its
//! surface pool) or BGRA (when the decoder cannot output NV12, e.g. 10-bit
//! video, and Media Foundation converts; then the slot is drawn as is).
//! Slots are only ever read by a shader, never copied, because that is the
//! one access the shared-texture import in [`crate::interop`] supports.

use walrus_core::SizeU;

/// Y'CbCr to R'G'B' conversion matrix (the `Kr`/`Kb` constants of a standard).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvMatrix {
    /// ITU-R BT.601 (standard definition).
    Bt601,
    /// ITU-R BT.709 (HD).
    Bt709,
    /// ITU-R BT.2020 (non-constant luminance).
    Bt2020,
    /// SMPTE 240M (early HD).
    Smpte240m,
}

impl YuvMatrix {
    /// The usual matrix when a file does not say: BT.709 from 720 lines up,
    /// BT.601 below, as Windows and browsers assume.
    pub fn default_for(size: SizeU) -> Self {
        if size.height >= 720 { Self::Bt709 } else { Self::Bt601 }
    }

    fn kr_kb(self) -> (f32, f32) {
        match self {
            Self::Bt601 => (0.299, 0.114),
            Self::Bt709 => (0.2126, 0.0722),
            Self::Bt2020 => (0.2627, 0.0593),
            Self::Smpte240m => (0.212, 0.087),
        }
    }
}

/// How the frames in a converter's slots are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameFormat {
    /// 8-bit 4:2:0 Y'CbCr. `full_range` is true for 0-255 levels, false for
    /// the usual studio range (Y' 16-235, Cb/Cr 16-240).
    Nv12 { matrix: YuvMatrix, full_range: bool },
    /// Already converted, sRGB-encoded BGRA.
    Bgra,
}

impl FrameFormat {
    /// Format of the slot textures.
    pub fn slot_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Nv12 { .. } => wgpu::TextureFormat::NV12,
            Self::Bgra => wgpu::TextureFormat::Bgra8Unorm,
        }
    }
}

/// Format of the converted target texture. It holds sRGB-encoded values in a
/// UNORM format, like decoded images, so the compositor samples it with
/// [`crate::SampleFlags::decode_srgb`].
pub const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Rows of the affine map from (Y', Cb, Cr, 1), as sampled from UNORM
/// textures, to R'G'B'.
pub fn yuv_to_rgb_rows(matrix: YuvMatrix, full_range: bool) -> [[f32; 4]; 3] {
    let (kr, kb) = matrix.kr_kb();
    let kg = 1.0 - kr - kb;
    // Scale and offset from stored levels to Y' in [0, 1] and Cb, Cr in [-0.5, 0.5].
    let (ys, yo, cs) = if full_range { (1.0, 0.0, 1.0) } else { (255.0 / 219.0, 16.0 / 255.0, 255.0 / 224.0) };
    let co = 128.0 / 255.0;
    // R' = Y' + 2(1-Kr) Cr; B' = Y' + 2(1-Kb) Cb; G' from the luma equation.
    let rv = 2.0 * (1.0 - kr);
    let bu = 2.0 * (1.0 - kb);
    let gu = -bu * kb / kg;
    let gv = -rv * kr / kg;
    let row = |u: f32, v: f32| [ys, u * cs, v * cs, -ys * yo - (u + v) * cs * co];
    [row(0.0, rv), row(gu, gv), row(bu, 0.0)]
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    rows: [[f32; 4]; 3],
    /// Picture size over slot size (slots are rounded up to even sizes).
    uv_scale: [f32; 2],
    _pad: [f32; 2],
}

impl Params {
    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        for v in self.rows.iter().flatten().chain(&self.uv_scale).chain(&self._pad) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }
}

/// Converts frames from a video's slots into its target texture.
#[derive(Debug)]
pub struct FrameConverter {
    target: wgpu::Texture,
    view: wgpu::TextureView,
    size: SizeU,
    pipeline: wgpu::RenderPipeline,
    /// One per slot.
    bind_groups: Vec<wgpu::BindGroup>,
}

const SHADER: &str = r#"
struct Params { r: vec4f, g: vec4f, b: vec4f, uv_scale: vec2f, pad: vec2f }
@group(0) @binding(0) var luma: texture_2d<f32>;
@group(0) @binding(1) var chroma: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var<uniform> p: Params;

struct VsOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f }

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    // One triangle covering the target.
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.pos = vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv * p.uv_scale;
    return out;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    let y = textureSample(luma, samp, in.uv).r;
    let c = textureSample(chroma, samp, in.uv).rg;
    let v = vec4f(y, c, 1.0);
    return vec4f(clamp(vec3f(dot(p.r, v), dot(p.g, v), dot(p.b, v)), vec3f(0.0), vec3f(1.0)), 1.0);
}

// BGRA slots: `luma` is the whole frame.
@fragment
fn fs_rgb(in: VsOut) -> @location(0) vec4f {
    return vec4f(textureSample(luma, samp, in.uv).rgb, 1.0);
}
"#;

impl FrameConverter {
    /// Size of a slot texture for a picture of `size`: NV12 needs even sizes.
    pub fn slot_size(size: SizeU, format: FrameFormat) -> SizeU {
        match format {
            FrameFormat::Nv12 { .. } => SizeU::new(size.width.next_multiple_of(2), size.height.next_multiple_of(2)),
            FrameFormat::Bgra => size,
        }
    }

    /// `slots` are textures of [`FrameFormat::slot_format`] and
    /// [`Self::slot_size`] with `TEXTURE_BINDING` usage. `size` is the picture
    /// size, which the target gets.
    pub fn new(device: &wgpu::Device, slots: &[wgpu::Texture], size: SizeU, format: FrameFormat) -> Self {
        use wgpu::util::DeviceExt;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("video frame"),
            size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TARGET_FORMAT,
            // COPY_SRC: thumbnails and tests read frames back.
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let slot_size = Self::slot_size(size, format);
        let params = Params {
            rows: match format {
                FrameFormat::Nv12 { matrix, full_range } => yuv_to_rgb_rows(matrix, full_range),
                FrameFormat::Bgra => [[0.0; 4]; 3],
            },
            uv_scale: [size.width as f32 / slot_size.width as f32, size.height as f32 / slot_size.height as f32],
            _pad: [0.0; 2],
        };
        let module = device
            .create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("yuv"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("yuv"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("yuv"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("yuv"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(if format == FrameFormat::Bgra { "fs_rgb" } else { "fs" }),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: TARGET_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Bilinear: upsamples chroma; luma is sampled at texel centres.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("yuv"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("yuv params"),
            contents: &params.bytes(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let plane = |slot: &wgpu::Texture, aspect, format| {
            slot.create_view(&wgpu::TextureViewDescriptor { format: Some(format), aspect, ..Default::default() })
        };
        let bind_groups = slots
            .iter()
            .map(|slot| {
                let (luma, chroma) = match format {
                    FrameFormat::Nv12 { .. } => (
                        plane(slot, wgpu::TextureAspect::Plane0, wgpu::TextureFormat::R8Unorm),
                        plane(slot, wgpu::TextureAspect::Plane1, wgpu::TextureFormat::Rg8Unorm),
                    ),
                    FrameFormat::Bgra => (slot.create_view(&Default::default()), slot.create_view(&Default::default())),
                };
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("yuv slot"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&luma) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&chroma) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
                        wgpu::BindGroupEntry { binding: 3, resource: buffer.as_entire_binding() },
                    ],
                })
            })
            .collect();
        let view = target.create_view(&Default::default());
        Self { target, view, size, pipeline, bind_groups }
    }

    /// The texture holding the latest converted frame. Register it in the
    /// [`crate::TextureStore`] with `decode_srgb` and `force_opaque`.
    pub fn target(&self) -> &wgpu::Texture {
        &self.target
    }

    pub fn size(&self) -> SizeU {
        self.size
    }

    /// Records the conversion of `slot` into the target.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, slot: usize) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("video frame"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_groups[slot], &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(rows: &[[f32; 4]; 3], y: u8, cb: u8, cr: u8) -> [f32; 3] {
        let v = [y as f32 / 255.0, cb as f32 / 255.0, cr as f32 / 255.0, 1.0];
        rows.map(|r| r.iter().zip(v).map(|(a, b)| a * b).sum())
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01)
    }

    #[test]
    fn studio_range_bt709_primaries() {
        let m = yuv_to_rgb_rows(YuvMatrix::Bt709, false);
        assert!(close(apply(&m, 16, 128, 128), [0.0, 0.0, 0.0]));
        assert!(close(apply(&m, 235, 128, 128), [1.0, 1.0, 1.0]));
        // 100% red, green and blue in BT.709 studio range.
        assert!(close(apply(&m, 63, 102, 240), [1.0, 0.0, 0.0]), "{:?}", apply(&m, 63, 102, 240));
        assert!(close(apply(&m, 173, 42, 26), [0.0, 1.0, 0.0]), "{:?}", apply(&m, 173, 42, 26));
        assert!(close(apply(&m, 32, 240, 118), [0.0, 0.0, 1.0]), "{:?}", apply(&m, 32, 240, 118));
    }

    #[test]
    fn full_range_bt601_primaries() {
        let m = yuv_to_rgb_rows(YuvMatrix::Bt601, true);
        assert!(close(apply(&m, 0, 128, 128), [0.0, 0.0, 0.0]));
        assert!(close(apply(&m, 255, 128, 128), [1.0, 1.0, 1.0]));
        // JPEG (full range BT.601) red: Y 76, Cb 85, Cr 255.
        assert!(close(apply(&m, 76, 85, 255), [1.0, 0.0, 0.0]), "{:?}", apply(&m, 76, 85, 255));
    }

    #[test]
    fn default_matrix_follows_height() {
        assert_eq!(YuvMatrix::default_for(SizeU::new(720, 576)), YuvMatrix::Bt601);
        assert_eq!(YuvMatrix::default_for(SizeU::new(1280, 720)), YuvMatrix::Bt709);
    }

    #[test]
    fn slots_round_up_to_even_for_nv12() {
        let nv12 = FrameFormat::Nv12 { matrix: YuvMatrix::Bt709, full_range: false };
        assert_eq!(FrameConverter::slot_size(SizeU::new(1919, 1081), nv12), SizeU::new(1920, 1082));
        assert_eq!(FrameConverter::slot_size(SizeU::new(1919, 1081), FrameFormat::Bgra), SizeU::new(1919, 1081));
    }
}
