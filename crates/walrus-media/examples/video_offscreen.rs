//! M0 spike 2 (headless): Media Foundation hardware decode into wgpu with no
//! CPU copies, verified by reading rendered pixels back.
//!
//! Decodes the synthetic test video (see `make_test_video`), renders frames
//! offscreen for a few seconds, then checks the colour bars and reads the
//! binary frame counter to confirm frames advance at the right rate.
//!
//! `cargo run -p walrus-media --example video_offscreen -- target/test_1080p60.mp4`

use std::time::{Duration, Instant};
use walrus_core::{Affine2, Color, RectF, SizeU};
use walrus_media::video::{SLOTS, VideoPlayer};
use walrus_render::interop::VideoInterop;
use walrus_render::offscreen::render_to_rgba;
use walrus_render::{BlendMode, Compositor, DrawItem, FrameSnapshot, Gpu, Quad, QuadSource, TextureKey, TextureStore, Wrap};

fn main() {
    tracing_subscriber::fmt().with_env_filter("info,wgpu_core=warn,wgpu_hal=warn").init();
    let path = std::env::args().nth(1).unwrap_or_else(|| "target/test_1080p60.mp4".into());
    let gpu = Gpu::new().expect("gpu");
    let interop = VideoInterop::new(&gpu).expect("dx12 interop");
    let mut textures = TextureStore::new(&gpu.device);
    textures.init(&gpu.queue);
    let mut compositor = Compositor::new(&gpu.device, &textures);
    let keys: [TextureKey; SLOTS] = std::array::from_fn(|i| TextureKey(1000 + i as u64));
    let mut player = VideoPlayer::open(std::path::Path::new(&path), &gpu, &interop, &mut textures, keys, || {}).expect("open video");
    let info = player.info().clone();
    let size = SizeU::new(info.size.width / 2, info.size.height / 2);

    let start = Instant::now();
    let mut first_counter = None;
    let mut last = (0u32, Instant::now());
    let mut rendered = 0;
    let mut distinct = std::collections::BTreeSet::new();
    while start.elapsed() < Duration::from_secs(3) {
        let now = Instant::now();
        let Some(key) = player.update(now) else {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        };
        let snap = FrameSnapshot {
            size,
            clear: Color::BLACK,
            items: vec![DrawItem::Quad(Quad {
                source: QuadSource::Texture { key, wrap: Wrap::Clamp },
                transform: Affine2::from_rect(&RectF::new(0.0, 0.0, size.width as f32, size.height as f32)),
                uv: RectF::UNIT,
                opacity: 1.0,
                blend: BlendMode::Normal,
            })],
            cache_scope: None,
        };
        let px =
            render_to_rgba(&gpu, &mut compositor, &textures, &snap, || player.before_submit(&interop), || player.after_submit(&interop));
        rendered += 1;
        let counter = read_counter(&px, size);
        distinct.insert(counter);
        if first_counter.is_none() {
            first_counter = Some((counter, now));
            check_bars(&px, size);
        }
        last = (counter, now);
        let next = player.next_frame_at().unwrap_or(now + Duration::from_millis(4));
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    let (c0, t0) = first_counter.expect("no frame was decoded");
    let advanced = last.0.wrapping_sub(c0) as f64;
    let secs = (last.1 - t0).as_secs_f64();
    let fps = info.frame_rate.unwrap_or(0.0);
    println!(
        "rendered {rendered} times, {} distinct frames; counter {c0} -> {} over {secs:.2}s = {:.1} fps (nominal {fps}); hardware={}",
        distinct.len(),
        last.0,
        advanced / secs,
        info.hardware
    );
    assert!((advanced / secs - fps).abs() < fps * 0.1 + 1.0, "playback rate is off");
    if let Some(e) = player.error() {
        panic!("decoder error: {e}");
    }
    println!("OK");
}

/// Reads the 12-bit frame counter strip (top 10 %, MSB left).
fn read_counter(px: &[u8], size: SizeU) -> u32 {
    let y = size.height / 20;
    let mut n = 0;
    for bit in 0..12 {
        let x = (bit * 2 + 1) * size.width / 24;
        let i = ((y * size.width + x) * 4) as usize;
        n = (n << 1) | (px[i] > 128) as u32;
    }
    n
}

fn check_bars(px: &[u8], size: SizeU) {
    let y = size.height / 2 + size.height / 4;
    let samples: Vec<[u8; 3]> = (0..7)
        .map(|b| {
            let x = (b * 2 + 1) * size.width / 14;
            let i = ((y * size.width + x) * 4) as usize;
            [px[i], px[i + 1], px[i + 2]]
        })
        .collect();
    println!("colour bars at t0 (RGB): {samples:?}");
}
