//! GPU textures addressed by [`TextureKey`].

use crate::TextureKey;
use crate::glyphs::GlyphAtlas;
use std::collections::HashMap;
use walrus_core::SizeU;

/// A sampled texture plus its bind groups (clamped and repeating).
#[derive(Debug)]
pub struct GpuImage {
    pub texture: wgpu::Texture,
    pub size: SizeU,
    pub(crate) clamp: wgpu::BindGroup,
    pub(crate) repeat: wgpu::BindGroup,
    pub(crate) flags: SampleFlags,
}

/// How the shader treats texels of an externally produced texture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SampleFlags {
    /// Texels hold sRGB-encoded, straight-alpha colour in a UNORM format; the
    /// shader linearizes and premultiplies.
    pub decode_srgb: bool,
    /// Ignore the alpha channel (video decoders leave it undefined).
    pub force_opaque: bool,
}

/// Holds every texture the compositor can draw.
#[derive(Debug)]
pub struct TextureStore {
    pub(crate) layout: wgpu::BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
    repeat_sampler: wgpu::Sampler,
    images: HashMap<TextureKey, GpuImage>,
    pub(crate) white: GpuImage,
    pub(crate) glyphs: GlyphAtlas,
}

impl TextureStore {
    pub fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = |mode: wgpu::AddressMode| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: mode,
                address_mode_v: mode,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        let clamp_sampler = sampler(wgpu::AddressMode::ClampToEdge);
        let repeat_sampler = sampler(wgpu::AddressMode::Repeat);
        let white_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("white"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let mut store = Self {
            white: Self::make_image(device, &layout, &clamp_sampler, &repeat_sampler, white_tex, None, SampleFlags::default()),
            layout,
            clamp_sampler,
            repeat_sampler,
            images: HashMap::new(),
            glyphs: GlyphAtlas::new(),
        };
        store.white.size = SizeU::new(1, 1);
        store
    }

    /// Fills the 1x1 white texture used for solid colours. Call once after creation.
    pub fn init(&self, queue: &wgpu::Queue) {
        queue.write_texture(
            self.white.texture.as_image_copy(),
            &[255, 255, 255, 255],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: None },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
    }

    /// A bind group sampling `view` with clamping and filtering.
    pub(crate) fn clamp_bind_group(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.clamp_sampler) },
            ],
        })
    }

    fn make_image(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        clamp: &wgpu::Sampler,
        repeat: &wgpu::Sampler,
        texture: wgpu::Texture,
        view_format: Option<wgpu::TextureFormat>,
        flags: SampleFlags,
    ) -> GpuImage {
        let view = texture.create_view(&wgpu::TextureViewDescriptor { format: view_format, ..Default::default() });
        let bg = |s: &wgpu::Sampler| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(s) },
                ],
            })
        };
        let size = SizeU::new(texture.width(), texture.height());
        GpuImage { clamp: bg(clamp), repeat: bg(repeat), texture, size, flags }
    }

    /// Uploads premultiplied, sRGB-encoded RGBA8 pixels (tightly packed rows).
    pub fn upload_rgba8(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, key: TextureKey, size: SizeU, pixels: &[u8]) {
        assert_eq!(pixels.len(), size.width as usize * size.height as usize * 4, "pixel buffer size");
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("image"),
            size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.width * 4), rows_per_image: None },
            wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
        );
        self.insert_texture(device, key, texture, None, SampleFlags::default());
    }

    /// Registers an existing texture (e.g. an imported video frame).
    ///
    pub fn insert_texture(
        &mut self,
        device: &wgpu::Device,
        key: TextureKey,
        texture: wgpu::Texture,
        view_format: Option<wgpu::TextureFormat>,
        flags: SampleFlags,
    ) {
        let img = Self::make_image(device, &self.layout, &self.clamp_sampler, &self.repeat_sampler, texture, view_format, flags);
        self.images.insert(key, img);
    }

    pub fn get(&self, key: TextureKey) -> Option<&GpuImage> {
        self.images.get(&key)
    }

    pub fn remove(&mut self, key: TextureKey) -> Option<GpuImage> {
        self.images.remove(&key)
    }

    pub fn contains(&self, key: TextureKey) -> bool {
        self.images.contains_key(&key)
    }

    /// Approximate GPU memory held by all textures, in bytes.
    pub fn memory_bytes(&self) -> u64 {
        self.images.values().map(|i| i.size.width as u64 * i.size.height as u64 * 4).sum::<u64>() + self.glyphs.memory_bytes()
    }

    /// GPU memory held by the glyph atlas, in bytes (part of
    /// [`memory_bytes`](Self::memory_bytes)).
    pub fn glyph_memory_bytes(&self) -> u64 {
        self.glyphs.memory_bytes()
    }

    pub fn keys(&self) -> impl Iterator<Item = TextureKey> + '_ {
        self.images.keys().copied()
    }
}
