//! Video frame conversion on WARP: NV12 in, sRGB-encoded RGBA out.

use walrus_core::SizeU;
use walrus_render::Gpu;
use walrus_render::video::{FrameConverter, FrameFormat, TARGET_FORMAT, YuvMatrix};

fn write_plane(
    gpu: &Gpu,
    texture: &wgpu::Texture,
    aspect: wgpu::TextureAspect,
    data: &[u8],
    width: u32,
    height: u32,
    bytes_per_texel: u32,
) {
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * bytes_per_texel), rows_per_image: None },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
}

fn read_back(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<u8> {
    let (w, h) = (texture.width(), texture.height());
    let padded = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (padded * h) as u64,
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
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
    let data = slice.get_mapped_range().expect("mapped");
    (0..h).flat_map(|y| data[(y * padded) as usize..(y * padded + w * 4) as usize].to_vec()).collect()
}

fn near(px: &[u8], want: [u8; 3]) -> bool {
    px.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3)
}

#[test]
fn nv12_frames_convert_to_rgb() {
    let gpu = Gpu::new_software().expect("WARP adapter");
    if !gpu.device.features().contains(wgpu::Features::TEXTURE_FORMAT_NV12) {
        eprintln!("NV12 not supported here; skipped");
        return;
    }
    // 4x2 frame, odd picture height to check the even-size rounding: left
    // half BT.709 studio-range red, right half green. The picture is 4x1.
    let format = FrameFormat::Nv12 { matrix: YuvMatrix::Bt709, full_range: false };
    let picture = SizeU::new(4, 1);
    let slot_size = FrameConverter::slot_size(picture, format);
    assert_eq!(slot_size, SizeU::new(4, 2));
    let slot = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("nv12"),
        size: wgpu::Extent3d { width: slot_size.width, height: slot_size.height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: format.slot_format(),
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    write_plane(&gpu, &slot, wgpu::TextureAspect::Plane0, &[63, 63, 173, 173, 63, 63, 173, 173], 4, 2, 1);
    write_plane(&gpu, &slot, wgpu::TextureAspect::Plane1, &[102, 240, 42, 26], 2, 1, 2);
    let converter = FrameConverter::new(&gpu.device, std::slice::from_ref(&slot), picture, format);
    assert_eq!(converter.target().format(), TARGET_FORMAT);
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    converter.encode(&mut enc, 0);
    gpu.queue.submit([enc.finish()]);
    let px = read_back(&gpu, converter.target());
    assert_eq!(px.len(), 4 * 4);
    // Chroma is shared by 2x2 pixels, so the outer pixels are exact and the
    // inner ones blend across the edge (bilinear upsampling).
    assert!(near(&px[0..4], [255, 0, 0]), "{:?}", &px[0..4]);
    assert!(near(&px[12..16], [0, 255, 0]), "{:?}", &px[12..16]);
    assert!(px.chunks(4).all(|p| p[3] == 255));
}
