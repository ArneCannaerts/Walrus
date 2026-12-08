//! Text for Walrus: finding fonts, shaping and laying out lines
//! (cosmic-text), and rasterizing glyphs (swash).
//!
//! A [`TextEngine`] owns the font database and caches layouts. Layouts are
//! made at the pixel size the text will be shown at, so glyphs are
//! rasterized for that size and stay sharp on every monitor. A
//! [`TextLayout`] turns into [`PlacedGlyph`]s (a glyph key and a whole-pixel
//! pen position) for a given origin; the renderer rasterizes each key once
//! into its glyph atlas with [`TextEngine::rasterize`].
//!
//! Loading the system font list takes a while (it reads every font file's
//! header, about a quarter of a second on a typical machine), so hosts create
//! the engine only for scenes that show text.

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent, Weight};
use glam::Vec2;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Identifies one rasterized glyph: font, glyph, pixel size and subpixel
/// offset.
pub type GlyphKey = cosmic_text::CacheKey;

/// Horizontal alignment of lines within the text box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// What to lay out, in pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// A font family name, or `sans-serif`, `serif` or `monospace`.
    pub family: String,
    /// 100 (thin) to 900 (black); 400 is regular, 700 bold.
    pub weight: u16,
    pub italic: bool,
    /// Font size in pixels.
    pub size: f32,
    /// Line height as a multiple of the font size.
    pub line_height: f32,
    pub align: Align,
    /// Lines wrap at this width (pixels); `None` breaks only at newlines.
    pub wrap_width: Option<f32>,
}

impl TextStyle {
    fn key(&self, text: &str) -> LayoutKey {
        LayoutKey {
            text: text.to_owned(),
            family: self.family.clone(),
            weight: self.weight,
            italic: self.italic,
            size: self.size.to_bits(),
            line_height: self.line_height.to_bits(),
            align: self.align,
            wrap_width: self.wrap_width.map(f32::to_bits),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LayoutKey {
    text: String,
    family: String,
    weight: u16,
    italic: bool,
    size: u32,
    line_height: u32,
    align: Align,
    wrap_width: Option<u32>,
}

/// Shaped and broken lines, in pixels, with the box's top-left at the origin.
#[derive(Debug)]
pub struct TextLayout {
    /// Width (the wrap width when wrapping, else the widest line) and the
    /// height of all lines.
    pub size: Vec2,
    glyphs: Vec<LaidGlyph>,
}

#[derive(Debug)]
struct LaidGlyph {
    glyph: cosmic_text::LayoutGlyph,
    /// Baseline of the glyph's line.
    baseline: f32,
}

/// A glyph to draw: its key and where its pen position (on the baseline)
/// lands, in whole pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedGlyph {
    pub key: GlyphKey,
    pub x: i32,
    pub y: i32,
}

impl TextLayout {
    /// The glyphs, with the layout's top-left corner at `origin` (pixels,
    /// fractions allowed: they select subpixel-shifted glyph images).
    pub fn place(&self, origin: Vec2) -> impl Iterator<Item = PlacedGlyph> + '_ {
        self.glyphs.iter().map(move |g| {
            let p = g.glyph.physical((origin.x, origin.y + g.baseline), 1.0);
            PlacedGlyph { key: p.cache_key, x: p.x, y: p.y }
        })
    }

    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }
}

/// A rasterized glyph.
#[derive(Clone, Debug)]
pub struct GlyphImage {
    /// Offset of the image's left edge from the pen position.
    pub left: i32,
    /// Offset of the image's top edge above the baseline.
    pub top: i32,
    pub width: u32,
    pub height: u32,
    /// `true`: RGBA, sRGB with straight alpha (colour emoji); `false`: one
    /// coverage byte per pixel.
    pub color: bool,
    pub data: Vec<u8>,
}

/// Fonts, layout cache and rasterizer.
pub struct TextEngine {
    fonts: FontSystem,
    raster: SwashCache,
    layouts: HashMap<LayoutKey, (Arc<TextLayout>, u64)>,
    /// Counts [`next_frame`](Self::next_frame) calls; layouts remember when
    /// they were last used.
    frame: u64,
    loaded: HashSet<PathBuf>,
}

impl std::fmt::Debug for TextEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextEngine").field("faces", &self.fonts.db().len()).field("layouts", &self.layouts.len()).finish()
    }
}

/// Layouts unused for this many frames are dropped.
const LAYOUT_IDLE_FRAMES: u64 = 600;

impl TextEngine {
    /// An engine with the system's fonts.
    pub fn with_system_fonts() -> Self {
        let start = std::time::Instant::now();
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        tracing::info!("text: {} font faces found in {} ms", db.len(), start.elapsed().as_millis());
        Self::with_database(db)
    }

    /// An engine with only the given font files (tests, previews).
    pub fn with_font_files(files: &[&Path]) -> std::io::Result<Self> {
        let mut db = fontdb::Database::new();
        for f in files {
            db.load_font_file(f)?;
        }
        Ok(Self::with_database(db))
    }

    fn with_database(mut db: fontdb::Database) -> Self {
        // Windows' standard families stand in for the generic names.
        db.set_sans_serif_family("Segoe UI");
        db.set_serif_family("Times New Roman");
        db.set_monospace_family("Consolas");
        let locale = std::env::var("WALRUS_LOCALE").unwrap_or_else(|_| "en-US".into());
        let mut fonts = FontSystem::new_with_locale_and_db(locale, db);
        // Every layout first shapes with the default attributes: rank the
        // faces for them now rather than in the first frame with text.
        fonts.get_font_matches(&Attrs::new());
        Self { fonts, raster: SwashCache::new(), layouts: HashMap::new(), frame: 0, loaded: HashSet::new() }
    }

    /// Adds the fonts in a file (a scene's own font), once per path.
    /// Returns the family names it holds.
    pub fn load_font_file(&mut self, path: &Path) -> std::io::Result<Vec<String>> {
        if !self.loaded.contains(path) {
            // Changing the database drops cosmic-text's font matching cache,
            // so only do it for files not loaded yet.
            self.fonts.db_mut().load_font_file(path)?;
            self.loaded.insert(path.to_owned());
        }
        let mut families: Vec<String> = self
            .fonts
            .db()
            .faces()
            .filter(|f| matches!(&f.source, fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) if p == path))
            .flat_map(|f| f.families.iter().map(|(name, _)| name.clone()))
            .collect();
        families.dedup();
        Ok(families)
    }

    /// Whether a family by this name is installed or loaded (generic names
    /// always are).
    pub fn has_family(&self, family: &str) -> bool {
        matches!(family, "sans-serif" | "serif" | "monospace")
            || self.fonts.db().faces().any(|f| f.families.iter().any(|(name, _)| name.eq_ignore_ascii_case(family)))
    }

    /// Ranks the installed faces for a family, weight and style ahead of
    /// the first layout that uses them. Ranking reads every font file's
    /// header (about 7 ms for 560 faces), and is then cached, so this lets a
    /// background thread pay for it instead of the first frame.
    pub fn prepare_style(&mut self, family: &str, weight: u16, italic: bool) {
        self.fonts.get_font_matches(&attrs(family, weight, italic));
    }

    /// Lays out `text`, or returns the cached layout.
    pub fn layout(&mut self, text: &str, style: &TextStyle) -> Arc<TextLayout> {
        let key = style.key(text);
        let frame = self.frame;
        if let Some((layout, used)) = self.layouts.get_mut(&key) {
            *used = frame;
            return layout.clone();
        }
        let layout = Arc::new(self.shape(text, style));
        self.layouts.insert(key, (layout.clone(), frame));
        layout
    }

    fn shape(&mut self, text: &str, style: &TextStyle) -> TextLayout {
        let size = style.size.max(0.01);
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::relative(size, style.line_height.max(0.01)));
        let attrs = attrs(&style.family, style.weight, style.italic);
        let align = match style.align {
            Align::Left => cosmic_text::Align::Left,
            Align::Center => cosmic_text::Align::Center,
            Align::Right => cosmic_text::Align::Right,
        };
        buffer.set_size(style.wrap_width, None);
        buffer.set_text(text, &attrs, Shaping::Advanced, Some(align));
        buffer.shape_until_scroll(&mut self.fonts, false);

        let mut glyphs = Vec::new();
        let mut lines = Vec::new(); // (first glyph, glyph count, width)
        let (mut width, mut height) = (0.0f32, 0.0f32);
        for run in buffer.layout_runs() {
            width = width.max(run.line_w);
            height = height.max(run.line_top + run.line_height);
            lines.push((glyphs.len(), run.glyphs.len(), run.line_w));
            glyphs.extend(run.glyphs.iter().map(|g| LaidGlyph { glyph: g.clone(), baseline: run.line_y }));
        }
        let width = style.wrap_width.unwrap_or(width);
        // Without a wrap width each line is its own width, so align the
        // lines within the widest one here.
        if style.wrap_width.is_none() && style.align != Align::Left {
            for (start, count, w) in lines {
                let shift = if style.align == Align::Center { (width - w) / 2.0 } else { width - w };
                glyphs[start..start + count].iter_mut().for_each(|g| g.glyph.x += shift);
            }
        }
        TextLayout { size: Vec2::new(width, height), glyphs }
    }

    /// Rasterizes one glyph; `None` for glyphs with nothing to draw (spaces)
    /// or fonts that went missing.
    pub fn rasterize(&mut self, key: GlyphKey) -> Option<GlyphImage> {
        let image = self.raster.get_image_uncached(&mut self.fonts, key)?;
        let p = image.placement;
        if p.width == 0 || p.height == 0 {
            return None;
        }
        let color = match image.content {
            SwashContent::Mask => false,
            SwashContent::Color => true,
            // Not requested: treat as grey coverage.
            SwashContent::SubpixelMask => {
                let data =
                    image.data.as_chunks::<4>().0.iter().map(|[r, g, b, _]| ((*r as u16 + *g as u16 + *b as u16) / 3) as u8).collect();
                return Some(GlyphImage { left: p.left, top: p.top, width: p.width, height: p.height, color: false, data });
            }
        };
        Some(GlyphImage { left: p.left, top: p.top, width: p.width, height: p.height, color, data: image.data })
    }

    /// Marks a frame boundary and drops layouts not used for a while.
    pub fn next_frame(&mut self) {
        self.frame += 1;
        let frame = self.frame;
        self.layouts.retain(|_, (_, used)| frame - *used <= LAYOUT_IDLE_FRAMES);
    }
}

/// cosmic-text attributes for a family, weight and style (the key of its
/// font matching cache, so layout and [`TextEngine::prepare_style`] must
/// build them alike).
fn attrs(family: &str, weight: u16, italic: bool) -> Attrs<'_> {
    let family = match family {
        "sans-serif" | "" => Family::SansSerif,
        "serif" => Family::Serif,
        "monospace" => Family::Monospace,
        name => Family::Name(name),
    };
    Attrs::new().family(family).weight(Weight(weight.clamp(1, 1000))).style(if italic { Style::Italic } else { Style::Normal })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn engine() -> TextEngine {
        let fonts = std::env::var("WINDIR").map(|w| PathBuf::from(w).join("Fonts")).unwrap();
        TextEngine::with_font_files(&[&fonts.join("arial.ttf"), &fonts.join("arialbd.ttf")]).unwrap()
    }

    fn style(size: f32) -> TextStyle {
        TextStyle { family: "Arial".into(), weight: 400, italic: false, size, line_height: 1.25, align: Align::Left, wrap_width: None }
    }

    #[test]
    fn lays_out_lines_and_caches() {
        let mut e = engine();
        let one = e.layout("Hello", &style(20.0));
        assert!(one.size.x > 30.0 && one.size.x < 70.0, "{:?}", one.size);
        assert_eq!(one.size.y, 25.0);
        assert!(Arc::ptr_eq(&one, &e.layout("Hello", &style(20.0))));

        let two = e.layout("Hello\nworld", &style(20.0));
        assert_eq!(two.size.y, 50.0);
        // Twice the size, twice the width.
        let big = e.layout("Hello", &style(40.0));
        assert!((big.size.x / one.size.x - 2.0).abs() < 0.05);

        let wrapped = e.layout("one two three four", &TextStyle { wrap_width: Some(60.0), ..style(20.0) });
        assert_eq!(wrapped.size.x, 60.0);
        assert!(wrapped.size.y >= 50.0);
    }

    #[test]
    fn alignment_without_wrapping_uses_the_widest_line() {
        let mut e = engine();
        let left = e.layout("a\nwide line", &style(20.0));
        let right = e.layout("a\nwide line", &TextStyle { align: Align::Right, ..style(20.0) });
        let first = |l: &TextLayout| l.place(Vec2::ZERO).next().unwrap().x;
        assert_eq!(left.size, right.size);
        assert!(first(&right) > first(&left) + 50, "the short line moves right");
    }

    #[test]
    fn glyphs_rasterize_at_their_pixel_size() {
        let mut e = engine();
        let layout = e.layout("H", &style(32.0));
        let g = layout.place(Vec2::new(10.0, 5.0)).next().unwrap();
        assert_eq!(g.x, 10);
        let img = e.rasterize(g.key).unwrap();
        assert!(!img.color);
        assert_eq!(img.data.len(), (img.width * img.height) as usize);
        // A capital H at 32 px is about 23 px tall, sitting on the baseline.
        assert!((20..=26).contains(&img.top), "{}", img.top);
        assert!(img.data.contains(&255));
        // Spaces have no image.
        let space = e.layout(" ", &style(32.0));
        assert!(space.place(Vec2::ZERO).all(|g| e.rasterize(g.key).is_none()));
    }

    #[test]
    fn scene_fonts_load_once() {
        let fonts = std::env::var("WINDIR").map(|w| PathBuf::from(w).join("Fonts")).unwrap();
        let mut e = TextEngine::with_font_files(&[]).unwrap();
        assert!(!e.has_family("Arial"));
        let families = e.load_font_file(&fonts.join("arial.ttf")).unwrap();
        assert_eq!(families, vec!["Arial".to_string()]);
        e.load_font_file(&fonts.join("arial.ttf")).unwrap();
        assert_eq!(e.fonts.db().len(), 1);
        assert!(e.has_family("arial"));
    }

    #[test]
    fn unused_layouts_are_dropped() {
        let mut e = engine();
        e.layout("x", &style(10.0));
        for _ in 0..=LAYOUT_IDLE_FRAMES {
            e.next_frame();
        }
        assert_eq!(e.layouts.len(), 0);
    }
}
