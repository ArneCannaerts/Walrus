//! M0 spike 2 (desktop): plays a video behind the desktop icons on every
//! monitor (Cover fit), paced by presentation timestamps and sleeping on a
//! high-resolution timer in between. Used with `walrus-bench` to measure CPU.
//!
//! `cargo run --release -p walrus-media --example video_desktop -- target/test_2160p30.mp4 [seconds]`
//!
//! Diagnostics (environment variables):
//! * `WALRUS_SAMPLE=1` prints a CPU profile of the render thread at exit.
//! * `WALRUS_NOVIDEO=1` draws a solid colour instead of the video (isolates
//!   swapchain cost from video cost; decoding still runs for pacing).
//! * `WALRUS_TRACK=1` turns on visibility tracking (to measure its wakeups;
//!   this spike does not pause on occlusion).

#[path = "common/sampler.rs"]
mod sampler;

use std::time::Instant;
use walrus_core::{Affine2, Color, FitMode, FocalPoint, RectF, fit_source};
use walrus_media::video::{SLOTS, VideoPlayer};
use walrus_platform::wait::Waiter;
use walrus_platform::{Platform, PlatformCommand, PlatformEvent};
use walrus_render::interop::VideoInterop;
use walrus_render::{
    BlendMode, Compositor, DrawItem, FrameSnapshot, Gpu, OutputSurface, Quad, QuadSource, SURFACE_VIEW_FORMAT, TextureKey, TextureStore,
    Wrap, present_frames,
};

fn main() {
    tracing_subscriber::fmt().with_env_filter("info,wgpu_core=warn,wgpu_hal=warn").init();
    let path = std::env::args().nth(1).unwrap_or_else(|| "target/test_2160p30.mp4".into());
    let seconds: f64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(3600.0);
    let novideo = std::env::var_os("WALRUS_NOVIDEO").is_some();

    let track_visibility = std::env::var_os("WALRUS_TRACK").is_some();
    let (platform, events) =
        Platform::start(walrus_platform::PlatformOptions { track_visibility, ..Default::default() }).expect("platform");
    let PlatformEvent::MonitorsChanged(monitors) = events.recv().unwrap() else { panic!("first event") };
    platform.send(PlatformCommand::SyncOutputs(monitors)).unwrap();
    let outputs = loop {
        if let PlatformEvent::OutputsReady(o) = events.recv().unwrap() {
            break o;
        }
    };

    let gpu = Gpu::new().expect("gpu");
    let interop = VideoInterop::new(&gpu).expect("interop");
    let mut textures = TextureStore::new(&gpu.device);
    textures.init(&gpu.queue);
    let mut compositor = Compositor::new(&gpu.device, &textures);
    let waiter = Waiter::new().unwrap();
    let wake = waiter.waker();
    let keys: [TextureKey; SLOTS] = std::array::from_fn(|i| TextureKey(1 + i as u64));
    let mut player =
        VideoPlayer::open(std::path::Path::new(&path), &gpu, &interop, &mut textures, keys, move || wake.wake()).expect("video");
    let vsize = player.info().size.as_vec2();
    let mut surfaces: Vec<OutputSurface> =
        outputs.iter().map(|o| OutputSurface::new(&gpu, o.hwnd, o.monitor.desktop_rect.size()).unwrap()).collect();

    let sampler = std::env::var_os("WALRUS_SAMPLE").map(|_| sampler::Sampler::start());
    let start = Instant::now();
    let mut shown = None;
    let mut frames_drawn = 0u64;
    while start.elapsed().as_secs_f64() < seconds {
        let key = player.update(Instant::now());
        if let Some(key) = key.filter(|k| Some(*k) != shown) {
            shown = Some(key);
            let mut commands = Vec::new();
            let mut frames = Vec::new();
            compositor.begin_frame();
            for s in &mut surfaces {
                let Ok(frame) = s.acquire(&gpu) else { continue };
                let size = s.size();
                let target = RectF::new(0.0, 0.0, size.width as f32, size.height as f32);
                let fit = fit_source(vsize, target, FitMode::Cover, FocalPoint::CENTER, 1.0);
                let source = if novideo {
                    QuadSource::Solid(Color::from_srgb8(frames_drawn as u8, 80, 120, 255))
                } else {
                    QuadSource::Texture { key, wrap: Wrap::Clamp }
                };
                let snap = FrameSnapshot {
                    size,
                    clear: Color::BLACK,
                    items: vec![DrawItem::Quad(Quad {
                        source,
                        transform: Affine2::from_rect(&fit.dest),
                        uv: fit.uv,
                        opacity: 1.0,
                        blend: BlendMode::Normal,
                    })],
                    cache_scope: None,
                };
                commands.push(compositor.encode(&gpu.device, &gpu.queue, &textures, &snap, frame.view(), SURFACE_VIEW_FORMAT));
                frames.push(frame);
            }
            if !novideo {
                player.before_submit(&interop);
            }
            present_frames(&gpu, commands, frames);
            if !novideo {
                player.after_submit(&interop);
            }
            frames_drawn += 1;
        }
        while events.try_recv().is_ok() {}
        waiter.wait_until(player.next_frame_at());
    }
    if let Some(s) = sampler {
        s.report();
    }
    tracing::info!("{frames_drawn} frames drawn in {:.1}s", start.elapsed().as_secs_f64());
    drop(surfaces);
    drop(player);
    platform.shutdown();
}
