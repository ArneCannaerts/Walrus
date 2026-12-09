//! Golden-image tests: scenes from `tests/golden/*.json` are evaluated and
//! rendered offscreen on the software rasterizer (WARP), and compared with
//! the reference PNGs next to them.
//!
//! To accept new output as the reference after an intended change, run
//! `WALRUS_BLESS=1 cargo test -p walrus-render --test golden` and review the
//! changed PNGs before committing them. On a mismatch, the actual image and a
//! difference image are written to `target/golden-failures/`.

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
use walrus_core::{Affine2, FitMode, FocalPoint, NextChange, SizeU};
use walrus_render::offscreen::render_to_rgba;
use walrus_render::{Compositor, Gpu, TextEngine, TextureKey, TextureStore};
use walrus_scene::eval::{CacheScope, Resources, Texture, View, evaluate};
use walrus_scene::{CompiledScene, SceneDocument};
use walrus_text::{TextLayout, TextStyle};

/// Allowed difference per 8-bit channel before a pixel counts as different.
const CHANNEL_TOLERANCE: u8 = 2;
/// Share of pixels that may differ (edge coverage can vary slightly).
const PIXEL_TOLERANCE: f64 = 0.001;

struct Renderer {
    gpu: Gpu,
    compositor: Compositor,
    textures: TextureStore,
}

/// The fonts text scenes may use: a fixed set of Windows fonts, so results
/// do not depend on what else is installed.
fn text_engine() -> &'static Mutex<TextEngine> {
    static E: OnceLock<Mutex<TextEngine>> = OnceLock::new();
    E.get_or_init(|| {
        let dir = PathBuf::from(std::env::var("WINDIR").expect("WINDIR")).join("Fonts");
        let files = ["arial.ttf", "arialbd.ttf", "times.ttf", "seguiemj.ttf"].map(|f| dir.join(f));
        let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
        Mutex::new(TextEngine::with_font_files(&files).expect("Windows fonts"))
    })
}

/// One software device for all tests (creating WARP devices is slow).
fn renderer() -> &'static Mutex<Renderer> {
    static R: OnceLock<Mutex<Renderer>> = OnceLock::new();
    R.get_or_init(|| {
        let gpu = Gpu::new_software().expect("WARP adapter");
        let mut textures = TextureStore::new(&gpu.device);
        textures.init(&gpu.queue);
        let compositor = Compositor::new(&gpu.device, &textures);
        for (i, img) in test_images().into_iter().enumerate() {
            textures.upload_rgba8(&gpu.device, &gpu.queue, TextureKey(i as u64), img.0, &img.1);
        }
        Mutex::new(Renderer { gpu, compositor, textures })
    })
}

/// Procedural test images, by asset index (in the order the scene lists them):
/// 0: an opaque 64x64 checkerboard of four colours,
/// 1: a 64x32 white-to-red ramp whose alpha fades from opaque to clear
///    (premultiplied, sRGB-encoded, like decoded files).
fn test_images() -> Vec<(SizeU, Vec<u8>)> {
    let mut checker = Vec::with_capacity(64 * 64 * 4);
    let colours = [[230, 60, 60, 255], [60, 200, 90, 255], [60, 90, 230, 255], [240, 220, 70, 255]];
    for y in 0..64 {
        for x in 0..64 {
            checker.extend_from_slice(&colours[(x / 16 + y / 16) % 2 + 2 * (y / 32)]);
        }
    }
    let mut ramp = Vec::with_capacity(64 * 32 * 4);
    for _ in 0..32 {
        for x in 0..64u32 {
            let a = 1.0 - x as f32 / 63.0;
            let lin = |srgb: f32| walrus_core::color::srgb_to_linear(srgb) * a;
            let enc = |lin: f32| (walrus_core::color::linear_to_srgb(lin) * 255.0 + 0.5) as u8;
            let g = x as f32 / 63.0;
            ramp.extend_from_slice(&[enc(lin(1.0)), enc(lin(1.0 - g)), enc(lin(1.0 - g)), (a * 255.0 + 0.5) as u8]);
        }
    }
    vec![(SizeU::new(64, 64), checker), (SizeU::new(64, 32), ramp)]
}

/// Scenes name the test images `checker.png` and `ramp.png`.
struct Fixtures<'a>(&'a CompiledScene);
impl Resources for Fixtures<'_> {
    fn image(&self, asset: u32) -> Option<Texture> {
        let path = Path::new(&self.0.assets.get(asset as usize)?.path);
        let index = match path.file_name()?.to_str()? {
            "checker.png" => 0,
            "ramp.png" => 1,
            other => panic!("unknown test image {other}"),
        };
        let size = test_images()[index].0;
        Some(Texture { key: TextureKey(index as u64), source_size: size.as_vec2() })
    }
    fn animated_frame(&self, asset: u32, _time: f64) -> Option<(Texture, NextChange)> {
        self.image(asset).map(|t| (t, NextChange::Never))
    }
    fn video_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
        self.animated_frame(asset, time)
    }
    fn text_layout(&self, text: &str, style: &TextStyle) -> Option<Arc<TextLayout>> {
        Some(text_engine().lock().unwrap_or_else(|e| e.into_inner()).layout(text, style))
    }
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("golden")
}

fn load_scene(name: &str) -> CompiledScene {
    let path = golden_dir().join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let doc = SceneDocument::from_json(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
    CompiledScene::compile(&doc, &golden_dir()).unwrap()
}

fn render(scene: &CompiledScene, t: f64, view: &View) -> Vec<u8> {
    render_with(scene, t, view, &Fixtures(scene))
}

fn render_with(scene: &CompiledScene, t: f64, view: &View, resources: &dyn Resources) -> Vec<u8> {
    let mut r = renderer().lock().unwrap_or_else(|e| e.into_inner());
    let snap = evaluate(scene, t, view, resources).snapshot;
    let Renderer { gpu, compositor, textures } = &mut *r;
    let mut engine = text_engine().lock().unwrap_or_else(|e| e.into_inner());
    textures.prepare_glyphs(&gpu.device, &gpu.queue, &mut engine, &snap.items);
    render_to_rgba(gpu, compositor, textures, &snap)
}

fn canvas_view(scene: &CompiledScene) -> View {
    let size = SizeU::new(scene.canvas.x as u32, scene.canvas.y as u32);
    View { canvas_to_output: Affine2::IDENTITY, size, cache: None }
}

/// Compares with (or, when blessing, writes) `tests/golden/<name>.png`.
fn check(name: &str, size: SizeU, pixels: &[u8]) {
    let reference = golden_dir().join(format!("{name}.png"));
    if std::env::var_os("WALRUS_BLESS").is_some() {
        image::save_buffer(&reference, pixels, size.width, size.height, image::ColorType::Rgba8).unwrap();
        return;
    }
    let expected = image::open(&reference)
        .unwrap_or_else(|e| panic!("{}: {e} (run with WALRUS_BLESS=1 to create it)", reference.display()))
        .into_rgba8();
    assert_eq!((expected.width(), expected.height()), (size.width, size.height), "{name}: size differs from the reference");

    let mut diff = vec![0u8; pixels.len()];
    let mut bad = 0usize;
    let mut worst = 0u8;
    for (i, (a, b)) in pixels.as_chunks::<4>().0.iter().zip(expected.as_raw().as_chunks::<4>().0).enumerate() {
        let d = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        worst = worst.max(d);
        if d > CHANNEL_TOLERANCE {
            bad += 1;
            diff[i * 4..i * 4 + 4].copy_from_slice(&[255, 0, 255, 255]);
        } else {
            diff[i * 4..i * 4 + 3].copy_from_slice(&[a[0] / 3, a[1] / 3, a[2] / 3]);
            diff[i * 4 + 3] = 255;
        }
    }
    let share = bad as f64 / (size.width * size.height) as f64;
    if share > PIXEL_TOLERANCE {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/golden-failures");
        std::fs::create_dir_all(&out).unwrap();
        image::save_buffer(out.join(format!("{name}.actual.png")), pixels, size.width, size.height, image::ColorType::Rgba8).unwrap();
        image::save_buffer(out.join(format!("{name}.diff.png")), &diff, size.width, size.height, image::ColorType::Rgba8).unwrap();
        panic!("{name}: {bad} pixels ({:.2}%) differ, worst channel difference {worst}; see {}", share * 100.0, out.display());
    }
}

fn golden(name: &str, t: f64) {
    let scene = load_scene(name);
    let view = canvas_view(&scene);
    check(name, view.size, &render(&scene, t, &view));
}

#[test]
fn transforms() {
    golden("transforms", 0.0);
}

#[test]
fn blend_modes() {
    golden("blend_modes", 0.0);
}

#[test]
fn group_isolation() {
    golden("groups", 0.0);
}

#[test]
fn premultiplied_alpha() {
    golden("alpha", 0.0);
}

#[test]
fn keyframes_at_mid_animation() {
    golden("animation", 0.75);
}

#[test]
fn canvas_fitted_to_a_portrait_output() {
    let scene = load_scene("transforms");
    let view = View::fit(scene.canvas, SizeU::new(96, 160), FitMode::Cover, FocalPoint { x: 0.25, y: 0.5 });
    check("transforms_portrait_cover", view.size, &render(&scene, 0.0, &view));
}

/// Cached layers must look exactly like drawing the items directly, on the
/// frame that fills the cache and on later frames that reuse it.
#[test]
fn cached_layers_match_direct_drawing() {
    let scene = load_scene("animation");
    assert!(scene.is_animated());
    let plain = canvas_view(&scene);
    let cached = View { cache: Some(CacheScope { scope: 1, epoch: 1 }), ..plain };
    for t in [0.25, 0.75, 1.5] {
        let snap = evaluate(&scene, t, &cached, &Fixtures(&scene)).snapshot;
        assert!(snap.items.iter().any(|i| matches!(i, walrus_render::DrawItem::Cached { .. })), "the static background should be cached");
        let direct = render(&scene, t, &plain);
        let via_cache = render(&scene, t, &cached);
        let worst = direct.iter().zip(&via_cache).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 1, "t = {t}: cached frame differs by up to {worst}");
    }
    let r = renderer().lock().unwrap_or_else(|e| e.into_inner());
    assert!(r.compositor.layer_memory_bytes() > 0, "the cache is kept between frames");
}

#[test]
fn scene_next_change_matches_the_animation() {
    let scene = load_scene("animation");
    let view = canvas_view(&scene);
    // The square slides for 1 s, rests until 2 s, then the loop restarts.
    assert_eq!(evaluate(&scene, 0.5, &view, &Fixtures(&scene)).next_change, NextChange::Continuous);
    assert_eq!(evaluate(&scene, 1.5, &view, &Fixtures(&scene)).next_change, NextChange::At(2.0));
}

#[test]
fn shape_and_gradient_masks() {
    golden("mask_shapes", 0.0);
}

#[test]
fn mask_modes() {
    golden("mask_modes", 0.0);
}

#[test]
fn image_and_layer_masks_and_clipping() {
    golden("mask_sources", 0.0);
}

#[test]
fn text() {
    golden("text", 0.0);
}

#[test]
fn sweep_masks() {
    golden("sweep", 0.0);
}

/// Test images plus a frozen clock and sample readings for live data.
struct Live<'a> {
    fixtures: Fixtures<'a>,
    preview: std::cell::RefCell<walrus_widgets::Preview>,
}

impl Resources for Live<'_> {
    fn image(&self, asset: u32) -> Option<Texture> {
        self.fixtures.image(asset)
    }
    fn animated_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
        self.fixtures.animated_frame(asset, time)
    }
    fn video_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
        self.fixtures.video_frame(asset, time)
    }
    fn text_layout(&self, text: &str, style: &TextStyle) -> Option<Arc<TextLayout>> {
        self.fixtures.text_layout(text, style)
    }
    fn input(&self, input: u32, _time: f64) -> Option<(walrus_scene::bind::Value, NextChange)> {
        let v = self.preview.borrow_mut().value(self.fixtures.0, input)?;
        Some((v, NextChange::Never))
    }
}

/// Every widget design on one sheet, at Wednesday 9 December 2026, 14:07:23
/// in Brussels.
#[test]
fn widget_designs() {
    use glam::Vec2;
    use walrus_widgets::designs::{Design, Spec, Style, insert};

    let mut doc = SceneDocument::new(1280, 720);
    doc.canvas.background = walrus_core::Color::parse_hex("#14171d").unwrap();
    // Arial, one of the fonts the test engine has, rather than the system's default sans-serif.
    let style = Style { zone: Some("Europe/Brussels".into()), family: "Arial".into(), ..Style::default() };
    let designs = [
        Design::Digital { seconds: true, date: true },
        Design::Analog { smooth: false, numerals: false },
        Design::Analog { smooth: false, numerals: true },
        Design::Stacked,
        Design::Rings { smooth: false },
        Design::DateTile,
        Design::Weather { city: "Brussels".into(), units: walrus_scene::bind::Units::Metric },
        Design::System,
    ];
    for (i, design) in designs.into_iter().enumerate() {
        let spec = Spec { size: 270.0, style: style.clone(), ..Spec::new(design) };
        let at = Vec2::new(160.0 + 320.0 * (i % 4) as f32, 180.0 + 360.0 * (i / 4) as f32);
        insert(&spec, &doc, at).apply(&mut doc).unwrap();
    }
    let scene = CompiledScene::compile(&doc, &golden_dir()).unwrap();
    let live = Live { fixtures: Fixtures(&scene), preview: std::cell::RefCell::new(walrus_widgets::Preview::at(1_796_821_643)) };
    let view = canvas_view(&scene);
    check("widgets", view.size, &render_with(&scene, 0.0, &view, &live));
}
