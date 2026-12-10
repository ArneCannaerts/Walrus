//! Little pictures of what each wallpaper looks like.
//!
//! Decoding and drawing happen on a thread of their own so the window never
//! waits. Scenes are drawn with the software rasterizer (WARP), which keeps
//! the studio off the graphics driver the wallpapers are running on, and
//! costs nothing while no scene needs a picture.

use crossbeam_channel::{Receiver, Sender};
use eframe::egui;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use walrus_core::{FitMode, FocalPoint, NextChange, SizeU};
use walrus_render::offscreen::render_to_rgba;
use walrus_render::{Compositor, Gpu, TextEngine, TextureKey, TextureStore};
use walrus_scene::compiled::AssetKind;
use walrus_scene::eval::{Resources, Texture, View, evaluate};
use walrus_scene::{CompiledScene, SceneDocument};
use walrus_text::{TextLayout, TextStyle};

use crate::library::Kind;

/// Largest thumbnail, in pixels (16:9).
pub const WIDTH: u32 = 480;
pub const HEIGHT: u32 = 270;

pub enum Thumb {
    Loading,
    Ready(egui::TextureHandle),
    /// No picture can be made (videos, damaged files); the reason is for a tooltip.
    Unavailable(String),
}

struct Job {
    path: PathBuf,
    kind: Kind,
}

struct Done {
    path: PathBuf,
    picture: Result<([usize; 2], Vec<u8>), String>,
}

pub struct Thumbs {
    pictures: HashMap<PathBuf, Thumb>,
    jobs: Sender<Job>,
    done: Receiver<Done>,
}

impl std::fmt::Debug for Thumbs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Thumbs").field("pictures", &self.pictures.len()).finish()
    }
}

impl Thumbs {
    pub fn new(repaint: impl Fn() + Send + 'static) -> Thumbs {
        let (jobs, job_rx) = crossbeam_channel::unbounded::<Job>();
        let (done_tx, done) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("walrus-thumbs".into())
            .spawn(move || {
                let mut scenes = None::<Previewer>;
                while let Ok(job) = job_rx.recv() {
                    let picture = match job.kind {
                        Kind::Image => image_thumb(&job.path),
                        Kind::Scene => scene_thumb(&mut scenes, &job.path),
                        Kind::Video => Err("Videos have no preview yet".to_owned()),
                    };
                    let _ = done_tx.send(Done { path: job.path, picture });
                    repaint();
                }
            })
            .expect("start the thumbnail thread");
        Thumbs { pictures: HashMap::new(), jobs, done }
    }

    /// The picture for `path`, asking for it the first time.
    pub fn get(&mut self, ctx: &egui::Context, path: &Path, kind: Kind) -> &Thumb {
        while let Ok(d) = self.done.try_recv() {
            let thumb = match d.picture {
                Ok((size, pixels)) => {
                    let image = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
                    Thumb::Ready(ctx.load_texture(d.path.to_string_lossy(), image, egui::TextureOptions::LINEAR))
                }
                Err(reason) => Thumb::Unavailable(reason),
            };
            self.pictures.insert(d.path, thumb);
        }
        self.pictures.entry(path.to_owned()).or_insert_with(|| {
            let _ = self.jobs.send(Job { path: path.to_owned(), kind });
            Thumb::Loading
        })
    }

    /// Forgets every picture, so edited files are drawn again.
    pub fn forget(&mut self) {
        self.pictures.clear();
    }
}

fn image_thumb(path: &Path) -> Result<([usize; 2], Vec<u8>), String> {
    let image = image::open(path).map_err(|e| e.to_string())?;
    let small = image.thumbnail(WIDTH, HEIGHT).into_rgba8();
    Ok(([small.width() as usize, small.height() as usize], small.into_raw()))
}

fn scene_thumb(previewer: &mut Option<Previewer>, path: &Path) -> Result<([usize; 2], Vec<u8>), String> {
    if previewer.is_none() {
        *previewer = Some(Previewer::new().map_err(|e| format!("no software renderer: {e}"))?);
    }
    let file = if path.is_dir() { path.join("scene.json") } else { path.to_owned() };
    let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    let doc = SceneDocument::from_json(&text).map_err(|e| e.to_string())?;
    let dir = file.parent().unwrap_or(Path::new("."));
    let scene = CompiledScene::compile(&doc, dir).map_err(|e| e.to_string())?;
    let size = SizeU::new(WIDTH, HEIGHT);
    let pixels = previewer.as_mut().expect("made above").render(&scene, size)?;
    Ok(([size.width as usize, size.height as usize], pixels))
}

/// Draws scenes offscreen, once each.
pub struct Previewer {
    gpu: Gpu,
    compositor: Compositor,
    textures: TextureStore,
    fonts: Option<TextEngine>,
    /// Keeps the textures of different scenes apart.
    next_key: u64,
    /// With a cache, pictures stay on the GPU between drawings (for the
    /// editor, which redraws the same scene again and again); without,
    /// they are dropped after each drawing.
    cache: Option<HashMap<PathBuf, CachedPicture>>,
}

impl std::fmt::Debug for Previewer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Previewer").finish_non_exhaustive()
    }
}

/// A picture on the GPU: its texture, size and the file's time stamp when it was read.
type CachedPicture = (TextureKey, glam::Vec2, Option<std::time::SystemTime>);

struct Loaded<'a> {
    scene: &'a CompiledScene,
    textures: Vec<Option<(TextureKey, glam::Vec2)>>,
    text: Option<RefCell<&'a mut TextEngine>>,
    live: RefCell<walrus_widgets::Preview>,
    start: f64,
}

impl Resources for Loaded<'_> {
    fn image(&self, asset: u32) -> Option<Texture> {
        let (key, size) = (*self.textures.get(asset as usize)?)?;
        Some(Texture { key, source_size: size })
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

impl Previewer {
    pub fn new() -> Result<Previewer, walrus_render::GpuError> {
        let gpu = Gpu::new_software()?;
        let textures = TextureStore::new(&gpu.device);
        textures.init(&gpu.queue);
        let compositor = Compositor::new(&gpu.device, &textures);
        Ok(Previewer { gpu, compositor, textures, fonts: None, next_key: 0, cache: None })
    }

    /// A previewer that keeps pictures on the GPU between drawings.
    pub fn with_cache() -> Result<Previewer, walrus_render::GpuError> {
        let mut p = Previewer::new()?;
        p.cache = Some(HashMap::new());
        Ok(p)
    }

    /// The scene at about one second in, fitted to `size` as the host would
    /// (cover, centred), as sRGB RGBA8.
    pub fn render(&mut self, scene: &CompiledScene, size: SizeU) -> Result<Vec<u8>, String> {
        self.render_at(scene, size, 1.0)
    }

    /// The size of the box each text node of `doc` draws, from the fonts
    /// the previewer has (the system's, plus the scene's own once drawn).
    pub fn text_sizes(&mut self, doc: &SceneDocument) -> HashMap<walrus_scene::document::NodeId, glam::Vec2> {
        use walrus_scene::document::{Content, TextAlign};
        let mut out = HashMap::new();
        for n in &doc.nodes {
            let Content::Text { text, family, weight, italic, size, align, width, line_height, .. } = &n.content else { continue };
            let engine = self.fonts.get_or_insert_with(TextEngine::with_system_fonts);
            let style = TextStyle {
                family: family.clone(),
                weight: *weight,
                italic: *italic,
                size: *size,
                line_height: *line_height,
                align: match align {
                    TextAlign::Left => walrus_text::Align::Left,
                    TextAlign::Center => walrus_text::Align::Center,
                    TextAlign::Right => walrus_text::Align::Right,
                },
                wrap_width: *width,
            };
            out.insert(n.id, engine.layout(text, &style).size);
        }
        if let Some(engine) = &mut self.fonts {
            engine.next_frame();
        }
        out
    }

    /// The scene at `time` seconds.
    pub fn render_at(&mut self, scene: &CompiledScene, size: SizeU, time: f64) -> Result<Vec<u8>, String> {
        let mut keys = Vec::new();
        let mut textures = Vec::with_capacity(scene.assets.len());
        if scene.uses_text() && self.fonts.is_none() {
            self.fonts = Some(TextEngine::with_system_fonts());
        }
        for a in &scene.assets {
            if a.kind == AssetKind::Font {
                if let Some(engine) = &mut self.fonts {
                    let _ = engine.load_font_file(Path::new(&a.path));
                }
                textures.push(None);
                continue;
            }
            let path = PathBuf::from(&a.path);
            let stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if let Some((key, size, at)) = self.cache.as_ref().and_then(|c| c.get(&path)).copied()
                && at == stamp
            {
                textures.push(Some((key, size)));
                continue;
            }
            // A picture that cannot be read leaves its spot empty rather than failing the preview.
            let Ok(img) = image::open(&a.path) else {
                textures.push(None);
                continue;
            };
            let img = img.into_rgba8();
            let s = SizeU::new(img.width(), img.height());
            let key = TextureKey(self.next_key);
            self.next_key += 1;
            self.textures.upload_rgba8(&self.gpu.device, &self.gpu.queue, key, s, img.as_raw());
            match &mut self.cache {
                Some(cache) => {
                    if let Some((old, _, _)) = cache.insert(path, (key, s.as_vec2(), stamp)) {
                        self.textures.remove(old);
                    }
                }
                None => keys.push(key),
            }
            textures.push(Some((key, s.as_vec2())));
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        let text = if scene.uses_text() { self.fonts.as_mut() } else { None }.map(RefCell::new);
        let resources = Loaded { scene, textures, text, live: RefCell::new(walrus_widgets::Preview::at(now as i64)), start: now - time };
        let view = View::fit(scene.canvas, size, FitMode::Cover, FocalPoint::CENTER);
        let mut snapshot = evaluate(scene, time, &view, &resources).snapshot;
        snapshot.size = size;
        if let Some(engine) = &resources.text {
            let mut engine = engine.borrow_mut();
            self.textures.prepare_glyphs(&self.gpu.device, &self.gpu.queue, &mut engine, &snapshot.items);
            engine.next_frame();
        }
        let pixels = render_to_rgba(&self.gpu, &mut self.compositor, &self.textures, &snapshot);
        for key in keys {
            self.textures.remove(key);
        }
        Ok(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_widgets::designs::{Design, Spec, insert};

    #[test]
    fn a_widget_scene_is_drawn_not_left_blank() {
        let mut doc = SceneDocument::new(1920, 1080);
        doc.canvas.background = walrus_core::Color::parse_hex("#102030").unwrap();
        insert(&Spec::new(Design::Analog { smooth: false, numerals: true }), &doc, glam::Vec2::new(960.0, 540.0)).apply(&mut doc).unwrap();
        let scene = CompiledScene::compile(&doc, Path::new(".")).unwrap();
        let mut previewer = Previewer::new().expect("software renderer");
        let size = SizeU::new(WIDTH, HEIGHT);
        let pixels = previewer.render(&scene, size).unwrap();
        assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);
        let background = [pixels[0], pixels[1], pixels[2]];
        let different = pixels.as_chunks::<4>().0.iter().filter(|p| [p[0], p[1], p[2]] != background).count();
        assert!(different > 2000, "only {different} pixels differ from the background: the clock was not drawn");
        // A second scene reuses the same renderer.
        assert!(previewer.render(&scene, size).is_ok());
    }

    #[test]
    fn pictures_shrink_to_fit_and_broken_files_say_why() {
        let dir = std::env::temp_dir().join(format!("walrus-studio-thumbs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big.png");
        image::RgbaImage::from_pixel(1920, 1080, image::Rgba([200, 10, 10, 255])).save(&big).unwrap();
        let (size, pixels) = image_thumb(&big).unwrap();
        assert_eq!(size, [WIDTH as usize, HEIGHT as usize]);
        assert_eq!(pixels.len(), size[0] * size[1] * 4);
        let broken = dir.join("broken.png");
        std::fs::write(&broken, "not a picture").unwrap();
        assert!(image_thumb(&broken).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
