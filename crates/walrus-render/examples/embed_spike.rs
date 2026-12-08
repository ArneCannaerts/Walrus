//! M0 spike 1: a wgpu DX12 swapchain inside the desktop window behind the icons.
//!
//! Creates one output window per monitor, draws a distinct gradient-ish test
//! pattern on each for a few seconds, captures the desktop window with
//! `PrintWindow` into `target/embed_spike.png` for inspection, then restores
//! the normal wallpaper.
//!
//! Run: `cargo run -p walrus-render --example embed_spike -- [seconds]`

use std::time::{Duration, Instant};
use walrus_core::{Affine2, Color, RectF, SizeU};
use walrus_platform::{Platform, PlatformCommand, PlatformEvent};
use walrus_render::{
    BlendMode, Compositor, DrawItem, FrameSnapshot, Gpu, OutputSurface, Quad, QuadSource, SURFACE_VIEW_FORMAT, TextureStore, present_frames,
};

fn pattern(size: SizeU, hue: usize, t: f32) -> FrameSnapshot {
    let base = [Color::from_srgb8(30, 60, 160, 255), Color::from_srgb8(150, 40, 90, 255), Color::from_srgb8(20, 130, 80, 255)][hue % 3];
    let w = size.width as f32;
    let h = size.height as f32;
    let mut items = Vec::new();
    // Bands so orientation and extent are obvious.
    for i in 0..8 {
        let f = i as f32 / 8.0;
        items.push(DrawItem::Quad(Quad {
            source: QuadSource::Solid(base.lerp(Color::WHITE, f * 0.6)),
            transform: Affine2::from_rect(&RectF::new(0.0, f * h, w, h / 8.0)),
            uv: RectF::UNIT,
            opacity: 1.0,
            blend: BlendMode::Normal,
        }));
    }
    // A moving square proves presentation keeps working.
    let s = w.min(h) * 0.15;
    let x = (w - s) * (0.5 + 0.5 * (t * 1.5).sin());
    items.push(DrawItem::Quad(Quad {
        source: QuadSource::Solid(Color::from_srgb8(255, 200, 0, 255)),
        transform: Affine2::from_rect(&RectF::new(x, h * 0.5 - s * 0.5, s, s)),
        uv: RectF::UNIT,
        opacity: 0.9,
        blend: BlendMode::Normal,
    }));
    FrameSnapshot { size, clear: Color::BLACK, items, cache_scope: None }
}

fn main() {
    tracing_subscriber::fmt().with_env_filter("info,wgpu_core=warn,wgpu_hal=warn").init();
    let seconds: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(6);

    let (platform, events) = Platform::start(Default::default()).expect("platform");
    let monitors = match events.recv().expect("event") {
        PlatformEvent::MonitorsChanged(m) => m,
        other => panic!("unexpected first event {other:?}"),
    };
    platform.send(PlatformCommand::SyncOutputs(monitors)).unwrap();
    let outputs = loop {
        match events.recv_timeout(Duration::from_secs(10)).expect("outputs") {
            PlatformEvent::OutputsReady(o) => break o,
            PlatformEvent::DesktopUnavailable(e) => panic!("desktop unavailable: {e}"),
            other => tracing::info!("event: {other:?}"),
        }
    };

    let gpu = Gpu::new().expect("gpu");
    let textures = TextureStore::new(&gpu.device);
    textures.init(&gpu.queue);
    let mut compositor = Compositor::new(&gpu.device, &textures);
    let mut surfaces: Vec<OutputSurface> =
        outputs.iter().map(|o| OutputSurface::new(&gpu, o.hwnd, o.monitor.desktop_rect.size()).expect("surface")).collect();

    let start = Instant::now();
    let mut frames = 0u64;
    while start.elapsed() < Duration::from_secs(seconds) {
        let t = start.elapsed().as_secs_f32();
        compositor.begin_frame();
        let (mut commands, mut acquired) = (Vec::new(), Vec::new());
        for (i, s) in surfaces.iter_mut().enumerate() {
            let Ok(frame) = s.acquire(&gpu) else { continue };
            let snap = pattern(s.size(), i, t);
            commands.push(compositor.encode(&gpu.device, &gpu.queue, &textures, &snap, frame.view(), SURFACE_VIEW_FORMAT));
            acquired.push(frame);
        }
        present_frames(&gpu, commands, acquired);
        frames += 1;
        while let Ok(e) = events.try_recv() {
            tracing::info!("event: {e:?}");
        }
        if frames == 30 {
            capture_desktop("target/embed_spike.png");
        }
    }
    tracing::info!(
        "{frames} frames in {:.1}s ({:.1} fps per output)",
        start.elapsed().as_secs_f32(),
        frames as f32 / start.elapsed().as_secs_f32()
    );
    drop(surfaces);
    platform.shutdown();
}

/// Captures the whole virtual screen the way DWM composes the desktop window
/// (PrintWindow with PW_RENDERFULLCONTENT on the WorkerW).
fn capture_desktop(path: &str) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let host = match walrus_platform::desktop::DesktopHost::find() {
        Ok(h) => h,
        Err(e) => return tracing::warn!("capture: {e}"),
    };
    // SAFETY: GDI objects are created and released here.
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(host.parent, &mut r);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let ok = PrintWindow(host.parent, mem, PRINT_WINDOW_FLAGS(2)).as_bool();
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut px = vec![0u8; (w * h * 4) as usize];
        GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        let img = image::RgbaImage::from_raw(w as u32, h as u32, px).unwrap();
        let small = image::imageops::thumbnail(&img, (w / 4) as u32, (h / 4) as u32);
        match small.save(path) {
            Ok(()) => tracing::info!("captured desktop window ({w}x{h}, PrintWindow ok={ok}) to {path}"),
            Err(e) => tracing::warn!("capture save: {e}"),
        }
    }
}
