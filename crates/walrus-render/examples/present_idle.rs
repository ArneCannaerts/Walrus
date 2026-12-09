//! Investigates the AMD driver thread that spins after presenting stops.
//!
//! Presents `frames` frames on desktop output windows, then idles. Run it
//! under walrus-bench to see whether the process keeps burning CPU.
//!
//! ```text
//! cargo run --release -p walrus-render --example present_idle -- [frames] [idle_s] [clear|compositor] [outputs]
//! ```

use std::time::{Duration, Instant};
use walrus_core::{Affine2, Color, RectF};
use walrus_platform::{Platform, PlatformCommand, PlatformEvent};
use walrus_render::{
    BlendMode, Compositor, DrawItem, FrameSnapshot, Gpu, OutputSurface, Quad, QuadSource, SURFACE_VIEW_FORMAT, TextureStore, present_frames,
};

fn main() {
    tracing_subscriber::fmt().with_env_filter("info,wgpu_core=warn,wgpu_hal=warn").init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let frames: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(10);
    let idle: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20);
    let compositor_mode = args.get(2).is_some_and(|m| m == "compositor");
    let draw_mode = args.get(2).is_some_and(|m| m.starts_with("draw"));
    // The last frame only clears.
    let last_clear = args.get(2).is_some_and(|m| m == "drawlastclear");
    let write_mode = args.get(2).is_some_and(|m| m == "write");
    let max_outputs: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);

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
            _ => {}
        }
    };

    let gpu = Gpu::new().expect("gpu");
    let textures = TextureStore::new(&gpu.device);
    textures.init(&gpu.queue);
    let mut compositor = Compositor::new(&gpu.device, &textures);
    let mut surfaces: Vec<OutputSurface> = outputs
        .iter()
        .take(max_outputs)
        .map(|o| OutputSurface::new(&gpu, o.hwnd, o.monitor.desktop_rect.size()).expect("surface"))
        .collect();

    let shader = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(
            "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                let p = array(vec2(-0.5, -0.5), vec2(0.5, -0.5), vec2(0.0, 0.5));
                return vec4(p[i], 0.0, 1.0);
            }
            @fragment fn fs() -> @location(0) vec4<f32> { return vec4(1.0, 0.5, 0.0, 1.0); }"
                .into(),
        ),
    });
    let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(SURFACE_VIEW_FORMAT.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for f in 0..frames {
        compositor.begin_frame();
        let (mut commands, mut acquired) = (Vec::new(), Vec::new());
        for s in &mut surfaces {
            let Ok(frame) = s.acquire(&gpu) else { continue };
            let shade = (f % 10) as f32 / 10.0;
            if compositor_mode {
                let size = s.size();
                let snap = FrameSnapshot {
                    size,
                    clear: Color::from_srgb8(20, 30, 60, 255),
                    items: vec![DrawItem::Quad(Quad {
                        source: QuadSource::Solid(Color::linear(shade, 0.6, 0.2, 1.0)),
                        transform: Affine2::from_rect(&RectF::new(100.0 + 10.0 * f as f32, 100.0, 200.0, 200.0)),
                        uv: RectF::UNIT,
                        opacity: 1.0,
                        blend: BlendMode::Normal,
                    })],
                    cache_scope: None,
                };
                commands.push(compositor.encode(&gpu.device, &gpu.queue, &textures, &snap, frame.view(), SURFACE_VIEW_FORMAT));
            } else {
                if write_mode {
                    gpu.queue.write_buffer(&buffer, 0, &[f as u8; 16]);
                }
                let mut enc = gpu.device.create_command_encoder(&Default::default());
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: frame.view(),
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.1, g: shade as f64, b: 0.3, a: 1.0 }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                if draw_mode && !(last_clear && f + 1 == frames) {
                    pass.set_pipeline(&pipeline);
                    pass.draw(0..3, 0..1);
                }
                drop(pass);
                commands.push(enc.finish());
            }
            acquired.push(frame);
        }
        present_frames(&gpu, commands, acquired);
        std::thread::sleep(Duration::from_millis(16));
    }
    tracing::info!("{frames} frames presented; idling {idle} s");
    let until = Instant::now() + Duration::from_secs(idle);
    while Instant::now() < until {
        let _ = events.recv_timeout(Duration::from_millis(100));
    }
    drop(surfaces);
    platform.shutdown();
}
