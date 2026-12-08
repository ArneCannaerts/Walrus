//! The glyph atlas: rasterized glyphs packed into two textures, one of
//! coverage bytes for ordinary glyphs and one of RGBA for colour glyphs
//! (emoji).
//!
//! Glyphs are rasterized on the CPU (swash, through the text engine) the
//! first time a frame needs them and stay until the atlas is full. A full
//! page first doubles (up to 4096 pixels square, copying what it holds);
//! after that it is emptied and refilled with what the current frame needs.
//! Glyphs are packed on shelves of similar height with a pixel of space
//! around each, so filtering never reads a neighbour.

use crate::DrawItem;
use crate::textures::TextureStore;
use std::collections::HashMap;
use walrus_core::SizeU;
use walrus_scene::snapshot::{GlyphKey, MaskSource};
use walrus_text::TextEngine;

const FIRST_SIZE: u32 = 512;
const MAX_SIZE: u32 = 4096;
/// Space between glyphs.
const GAP: u32 = 1;

/// Where a glyph's image is and how it sits on its pen position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AtlasEntry {
    /// In the colour page (RGBA, sRGB straight alpha) or the coverage page.
    pub color: bool,
    /// Pixel position of the image in its page.
    pub x: u32,
    pub y: u32,
    pub size: SizeU,
    /// Image offset from the pen position: `left` to the right, `top` up.
    pub left: i32,
    pub top: i32,
}

#[derive(Debug)]
struct Shelf {
    y: u32,
    height: u32,
    /// Next free x.
    x: u32,
}

/// One atlas texture and its packing.
#[derive(Debug)]
pub(crate) struct Page {
    format: wgpu::TextureFormat,
    texture: wgpu::Texture,
    pub bind_group: wgpu::BindGroup,
    pub size: u32,
    shelves: Vec<Shelf>,
    next_y: u32,
}

impl Page {
    fn new(device: &wgpu::Device, store: &TextureStore, format: wgpu::TextureFormat, size: u32) -> Page {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glyph atlas"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let bind_group = store.clamp_bind_group(device, &texture.create_view(&Default::default()));
        Page { format, texture, bind_group, size, shelves: Vec::new(), next_y: 0 }
    }

    /// Finds room for a `w` x `h` image (plus gaps).
    fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let (w, h) = (w + GAP, h + GAP);
        // The lowest shelf that fits without wasting more than half its height.
        let size = self.size;
        if let Some(s) =
            self.shelves.iter_mut().filter(|s| s.height >= h && s.height <= h + h / 2 && s.x + w <= size).min_by_key(|s| s.height)
        {
            let x = s.x;
            s.x += w;
            return Some((x, s.y));
        }
        if self.next_y + h > size || w > size {
            return None;
        }
        let y = self.next_y;
        self.shelves.push(Shelf { y, height: h, x: w });
        self.next_y += h;
        Some((0, y))
    }

    /// Doubles the page, keeping its contents; `false` at the size limit.
    fn grow(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, store: &TextureStore) -> bool {
        let limit = MAX_SIZE.min(device.limits().max_texture_dimension_2d);
        if self.size * 2 > limit {
            return false;
        }
        let mut bigger = Page::new(device, store, self.format, self.size * 2);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("grow glyph atlas") });
        encoder.copy_texture_to_texture(
            self.texture.as_image_copy(),
            bigger.texture.as_image_copy(),
            wgpu::Extent3d { width: self.size, height: self.size, depth_or_array_layers: 1 },
        );
        queue.submit([encoder.finish()]);
        bigger.shelves = std::mem::take(&mut self.shelves);
        bigger.next_y = self.next_y;
        *self = bigger;
        true
    }

    fn clear(&mut self) {
        self.shelves.clear();
        self.next_y = 0;
    }

    fn upload(&self, queue: &wgpu::Queue, x: u32, y: u32, w: u32, h: u32, data: &[u8]) {
        let texel = self.format.block_copy_size(None).unwrap_or(1);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: Default::default(),
            },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * texel), rows_per_image: None },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
}

/// Rasterized glyphs, keyed by [`GlyphKey`].
#[derive(Debug)]
pub struct GlyphAtlas {
    /// Coverage (R8) and colour (RGBA8) pages, created on first use.
    pages: [Option<Page>; 2],
    /// `None` entries are glyphs with nothing to draw (spaces).
    entries: HashMap<GlyphKey, Option<AtlasEntry>>,
}

impl GlyphAtlas {
    pub(crate) fn new() -> Self {
        Self { pages: [None, None], entries: HashMap::new() }
    }

    pub(crate) fn get(&self, key: &GlyphKey) -> Option<AtlasEntry> {
        self.entries.get(key).copied().flatten()
    }

    pub(crate) fn page(&self, color: bool) -> Option<&Page> {
        self.pages[color as usize].as_ref()
    }

    pub(crate) fn memory_bytes(&self) -> u64 {
        self.pages.iter().flatten().map(|p| p.size as u64 * p.size as u64 * p.format.block_copy_size(None).unwrap_or(1) as u64).sum()
    }

    /// Adds every glyph `items` draw that is not in the atlas yet.
    fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, store: &TextureStore, engine: &mut TextEngine, items: &[DrawItem]) {
        let mut keys = Vec::new();
        collect(items, &mut keys);
        let mut refilled = false;
        let mut i = 0;
        while i < keys.len() {
            let key = keys[i];
            i += 1;
            if self.entries.contains_key(&key) {
                continue;
            }
            let Some(img) = engine.rasterize(key) else {
                self.entries.insert(key, None);
                continue;
            };
            let format = if img.color { wgpu::TextureFormat::Rgba8Unorm } else { wgpu::TextureFormat::R8Unorm };
            let page = self.pages[img.color as usize].get_or_insert_with(|| Page::new(device, store, format, FIRST_SIZE));
            let spot = loop {
                if let Some(spot) = page.allocate(img.width, img.height) {
                    break Some(spot);
                }
                if !page.grow(device, queue, store) {
                    break None;
                }
            };
            let Some((x, y)) = spot else {
                if refilled {
                    // Even this frame's glyphs alone do not fit.
                    tracing::warn!("glyph atlas full; some text is not drawn");
                    self.entries.insert(key, None);
                    continue;
                }
                // Full at the largest size: start over with what this frame needs.
                tracing::debug!("glyph atlas full; refilling");
                page.clear();
                let color = img.color;
                self.entries.retain(|_, e| e.is_some_and(|e| e.color != color));
                refilled = true;
                i = 0;
                continue;
            };
            page.upload(queue, x, y, img.width, img.height, &img.data);
            let entry = AtlasEntry { color: img.color, x, y, size: SizeU::new(img.width, img.height), left: img.left, top: img.top };
            self.entries.insert(key, Some(entry));
        }
    }
}

/// Glyph keys in `items`, including what masks and caches draw.
fn collect(items: &[DrawItem], keys: &mut Vec<GlyphKey>) {
    for item in items {
        match item {
            DrawItem::Quad(_) => {}
            DrawItem::Glyphs(g) => keys.extend(g.glyphs.iter().map(|g| g.key)),
            DrawItem::Group { items, .. } | DrawItem::Cached { items, .. } => collect(items, keys),
            DrawItem::Masked { items, masks, .. } => {
                collect(items, keys);
                for m in masks {
                    if let MaskSource::Layer { items, .. } = &m.source {
                        collect(items, keys);
                    }
                }
            }
        }
    }
}

impl TextureStore {
    /// Rasterizes and uploads the glyphs `items` need that the atlas does
    /// not hold yet. Call before encoding a snapshot with text.
    pub fn prepare_glyphs(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, engine: &mut TextEngine, items: &[DrawItem]) {
        let mut atlas = std::mem::replace(&mut self.glyphs, GlyphAtlas::new());
        atlas.prepare(device, queue, self, engine, items);
        self.glyphs = atlas;
    }
}
