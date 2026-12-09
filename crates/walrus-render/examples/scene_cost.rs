//! Measures what a scene costs to draw, offscreen on the real GPU, so it
//! works whether or not the displays are on.
//!
//! ```text
//! cargo run --release -p walrus-render --example scene_cost -- <scene.json> [width height] [frames] [frame.png]
//! ```
//!
//! Frames are evaluated at 60 fps scene time and drawn in batches of 60 per
//! submission, so the GPU time per frame is the batch's wall time divided by
//! 60 (submission latency is spread over the batch). CPU time covers
//! evaluation, glyph preparation and command encoding. Assets must be still
//! images or fonts; scenes with text use the system's fonts plus their own.
//! With a PNG path, the frame at 1 s is also saved there, to check what the
//! GPU drew.

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use walrus_core::{FitMode, FocalPoint, NextChange, SizeU};
use walrus_render::offscreen::{OFFSCREEN_FORMAT, render_to_rgba};
use walrus_render::{Compositor, Gpu, TextEngine, TextureKey, TextureStore};
use walrus_scene::compiled::AssetKind;
use walrus_scene::eval::{Resources, Texture, View, evaluate};
use walrus_scene::{CompiledScene, SceneDocument};
use walrus_text::{TextLayout, TextStyle};

const BATCH: usize = 60;

struct Loaded<'a> {
    scene: &'a CompiledScene,
    sizes: Vec<Option<glam::Vec2>>,
    text: Option<RefCell<TextEngine>>,
    /// Live values: the clock runs with scene time, the rest are samples.
    live: RefCell<walrus_widgets::Preview>,
    start: f64,
}

impl Resources for Loaded<'_> {
    fn image(&self, asset: u32) -> Option<Texture> {
        let size = (*self.sizes.get(asset as usize)?)?;
        Some(Texture { key: TextureKey(asset as u64), source_size: size })
    }
    fn animated_frame(&self, asset: u32, _time: f64) -> Option<(Texture, NextChange)> {
        self.image(asset).map(|t| (t, NextChange::Never))
    }
    fn video_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
        self.animated_frame(asset, time)
    }
    fn text_layout(&self, text: &str, style: &TextStyle) -> Option<Arc<TextLayout>> {
        Some(self.text.as_ref()?.borrow_mut().layout(text, style))
    }
    fn input(&self, input: u32, time: f64) -> Option<(walrus_scene::bind::Value, NextChange)> {
        let mut live = self.live.borrow_mut();
        live.set_time(self.start + time);
        live.value(self.scene, input).map(|v| (v, NextChange::Never))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        eprintln!("usage: scene_cost <scene.json> [width height] [frames] [frame.png]");
        std::process::exit(2);
    };
    let size = match (args.get(1), args.get(2)) {
        (Some(w), Some(h)) => SizeU::new(w.parse().expect("width"), h.parse().expect("height")),
        _ => SizeU::new(1920, 1080),
    };
    let frames: usize = args.get(3).map_or(600usize, |f| f.parse().expect("frames")).div_ceil(BATCH) * BATCH;

    let path = Path::new(path);
    let doc = SceneDocument::from_json(&std::fs::read_to_string(path).expect("read scene")).expect("scene");
    let scene = CompiledScene::compile(&doc, path.parent().unwrap()).expect("compile");

    let gpu = Gpu::new().expect("GPU");
    let mut textures = TextureStore::new(&gpu.device);
    textures.init(&gpu.queue);
    let mut compositor = Compositor::new(&gpu.device, &textures);
    let mut text = scene.uses_text().then(TextEngine::with_system_fonts);
    let mut sizes = Vec::new();
    for (i, a) in scene.assets.iter().enumerate() {
        if a.kind == AssetKind::Font {
            let families = text.as_mut().expect("text engine").load_font_file(Path::new(&a.path)).expect("font");
            println!("{}: {}", a.path, families.join(", "));
            sizes.push(None);
            continue;
        }
        let img = image::open(&a.path).unwrap_or_else(|e| panic!("{}: {e}", a.path)).into_rgba8();
        let s = SizeU::new(img.width(), img.height());
        textures.upload_rgba8(&gpu.device, &gpu.queue, TextureKey(i as u64), s, img.as_raw());
        sizes.push(Some(s.as_vec2()));
    }
    if let Some(engine) = &mut text {
        // What the host's font thread does before the first frame.
        let start = Instant::now();
        for n in &scene.nodes {
            if let walrus_scene::compiled::Kind::Text(t) = &n.kind {
                engine.prepare_style(&t.family, t.weight, t.italic);
            }
        }
        println!("font styles ranked in {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    }
    let start = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let resources =
        Loaded { scene: &scene, sizes, text: text.map(RefCell::new), live: RefCell::new(walrus_widgets::Preview::at(0)), start };
    // Prepares the glyphs a frame needs (the host does this before encoding).
    let prepare = |textures: &mut TextureStore, items: &[walrus_render::DrawItem]| {
        if let Some(engine) = &resources.text {
            let mut engine = engine.borrow_mut();
            textures.prepare_glyphs(&gpu.device, &gpu.queue, &mut engine, items);
            engine.next_frame();
        }
    };
    let view = View::fit(scene.canvas, size, FitMode::Cover, FocalPoint::CENTER);

    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
        size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OFFSCREEN_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let target = target.create_view(&Default::default());

    // The first frame shapes every text and rasterizes every glyph.
    let start = Instant::now();
    let first = evaluate(&scene, 0.0, &view, &resources).snapshot;
    prepare(&mut textures, &first.items);
    println!("first frame: evaluated and glyphs prepared in {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    let mut run = |frames: usize| {
        let (mut cpu, mut gpu_time) = (Duration::ZERO, Duration::ZERO);
        for batch in 0..frames / BATCH {
            let start = Instant::now();
            compositor.begin_frame();
            let buffers: Vec<_> = (0..BATCH)
                .map(|i| {
                    let t = (batch * BATCH + i) as f64 / 60.0;
                    let snap = evaluate(&scene, t, &view, &resources).snapshot;
                    prepare(&mut textures, &snap.items);
                    compositor.encode(&gpu.device, &gpu.queue, &textures, &snap, &target, OFFSCREEN_FORMAT)
                })
                .collect();
            cpu += start.elapsed();
            let submitted = Instant::now();
            gpu.queue.submit(buffers);
            gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
            gpu_time += submitted.elapsed();
        }
        (cpu / frames as u32, gpu_time / frames as u32)
    };
    run(BATCH * 2); // warm up: pipelines, layers
    let (cpu, gpu_time) = run(frames);
    println!(
        "{}: {}x{}, {frames} frames: CPU {:.3} ms/frame, GPU {:.3} ms/frame, layer memory {:.1} MB, textures {:.1} MB (glyphs {:.1} MB)",
        path.display(),
        size.width,
        size.height,
        cpu.as_secs_f64() * 1e3,
        gpu_time.as_secs_f64() * 1e3,
        compositor.layer_memory_bytes() as f64 / 1e6,
        textures.memory_bytes() as f64 / 1e6,
        textures.glyph_memory_bytes() as f64 / 1e6
    );
    if let Some(out) = args.get(4) {
        let snap = evaluate(&scene, 1.0, &view, &resources).snapshot;
        prepare(&mut textures, &snap.items);
        let pixels = render_to_rgba(&gpu, &mut compositor, &textures, &snap);
        image::save_buffer(out, &pixels, size.width, size.height, image::ColorType::Rgba8).expect("save frame");
    }
}
