//! Offscreen rendering with CPU readback, for golden-image tests, thumbnails
//! and the benchmark harness.

use crate::{Compositor, FrameSnapshot, Gpu, TextureStore};

/// Format of offscreen targets: same colour handling as output surfaces.
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Renders `snapshot` and returns tightly packed sRGB RGBA8 rows.
///
/// `before_submit` / `after_submit` let callers bracket the submit (video
/// fences, timing).
pub fn render_to_rgba(
    gpu: &Gpu,
    compositor: &mut Compositor,
    textures: &TextureStore,
    snapshot: &FrameSnapshot,
    before_submit: impl FnOnce(),
    after_submit: impl FnOnce(),
) -> Vec<u8> {
    let size = snapshot.size;
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen"),
        size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OFFSCREEN_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    compositor.begin_frame();
    let draw = compositor.encode(&gpu.device, &gpu.queue, textures, snapshot, &view, OFFSCREEN_FORMAT);

    let row = size.width * 4;
    let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: padded as u64 * size.height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: None },
        },
        wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
    );
    before_submit();
    gpu.queue.submit([draw, enc.finish()]);
    after_submit();

    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().expect("map callback").expect("map readback buffer");
    let data = slice.get_mapped_range().expect("mapped range");
    let mut out = Vec::with_capacity((row * size.height) as usize);
    for y in 0..size.height as usize {
        let start = y * padded as usize;
        out.extend_from_slice(&data[start..start + row as usize]);
    }
    drop(data);
    buffer.unmap();
    out
}
