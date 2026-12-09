//! Immutable per-output frame descriptions handed to the renderer.
//!
//! A snapshot is fully resolved: transforms are in output pixels, animations
//! are evaluated, colours are linear. The renderer only has to draw it.

use glam::Vec2;
use serde::{Deserialize, Serialize};
use walrus_core::{Affine2, Color, RectF, SizeU};
pub use walrus_text::{GlyphKey, PlacedGlyph};

/// Identifies a GPU texture the renderer holds (decoded image, video stream, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TextureKey(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    #[default]
    Normal,
    Add,
    Multiply,
    Screen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Wrap {
    #[default]
    Clamp,
    Repeat,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QuadSource {
    Solid(Color),
    Texture { key: TextureKey, wrap: Wrap },
}

/// One textured or solid quad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub source: QuadSource,
    /// Maps the unit square to output pixels.
    pub transform: Affine2,
    /// Source region in normalized texture coordinates.
    pub uv: RectF,
    pub opacity: f32,
    pub blend: BlendMode,
}

/// How a mask's coverage combines with the coverage of the masks before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskMode {
    /// Union: covered where either covers.
    #[default]
    Add,
    /// Removes this mask's coverage.
    Subtract,
    /// Keeps only what both cover.
    Intersect,
    /// Covered where exactly one covers.
    Difference,
}

/// Which part of an image or layer becomes coverage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskChannel {
    #[default]
    Alpha,
    /// Brightness (as seen on screen, over black): white covers, black does not.
    Luminance,
}

/// The outline of a shape mask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskShape {
    /// A rectangle, with rounded corners when it has a radius.
    #[default]
    Rectangle,
    Ellipse,
}

/// The shape of a gradient mask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GradientKind {
    /// Along the line from `from` to `to`.
    #[default]
    Linear,
    /// By distance from `from`; `to` lies on the outer circle.
    Radial,
    /// Around `from`: covers an angular sector. `to.x` is the angle the
    /// sector starts at and `to.y` its extent, both in degrees; angles run
    /// clockwise from twelve o'clock. Together with a ring-shaped shape mask
    /// this draws progress arcs and clock rings.
    Sweep,
}

/// Where a mask's coverage comes from, resolved to output pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum MaskSource {
    /// A shape filling the box `[0, size]` of its local space.
    Shape {
        shape: MaskShape,
        /// Local units to output pixels.
        to_output: Affine2,
        size: Vec2,
        /// Corner radius (rectangles), local units.
        radius: f32,
        /// Width of the soft edge, centred on the outline, local units.
        feather: f32,
    },
    /// See [`GradientKind`]. For `Sweep`, `to` is the sector's start angle
    /// and extent in *radians* here.
    Gradient { kind: GradientKind, to_output: Affine2, from: Vec2, to: Vec2 },
    /// A texture covering the unit square mapped by `to_output`; nothing
    /// outside it.
    Image { key: TextureKey, to_output: Affine2, uv: RectF, channel: MaskChannel },
    /// What `items` draw (in output pixels).
    Layer { items: Vec<DrawItem>, channel: MaskChannel },
}

/// One mask of a [`DrawItem::Masked`].
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub source: MaskSource,
    pub mode: MaskMode,
    /// Scales this mask's coverage (after `invert`).
    pub opacity: f32,
    pub invert: bool,
}

impl Mask {
    /// The coverage the stack starts from: nothing, unless the first mask
    /// removes from or intersects with everything.
    pub fn initial_coverage(masks: &[Mask]) -> f32 {
        match masks.first().map(|m| m.mode) {
            Some(MaskMode::Subtract | MaskMode::Intersect) => 1.0,
            _ => 0.0,
        }
    }
}

/// Glyphs of one text node, each drawn from the renderer's glyph atlas.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRun {
    /// Pen positions in run pixels (glyph images are placed around them).
    pub glyphs: Vec<PlacedGlyph>,
    /// Run pixels to output pixels; the identity when the text is drawn at
    /// the size it was rasterized for, so glyphs land on whole pixels.
    pub transform: Affine2,
    /// Linear, straight alpha (colour glyphs ignore all but its alpha).
    pub color: Color,
    pub opacity: f32,
    pub blend: BlendMode,
    /// Where the glyphs can draw, in output pixels.
    pub bounds: RectF,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DrawItem {
    Quad(Quad),
    Glyphs(GlyphRun),
    /// Children are composited in isolation, then drawn as one layer.
    Group {
        items: Vec<DrawItem>,
        opacity: f32,
        blend: BlendMode,
    },
    /// Children are composited in isolation, multiplied by the coverage of
    /// `masks` (folded in order), then drawn as one layer.
    Masked {
        items: Vec<DrawItem>,
        masks: Vec<Mask>,
        opacity: f32,
        blend: BlendMode,
    },
    /// Items that do not change between frames. The renderer keeps them
    /// composited in a texture and redraws them only when `key` changes;
    /// `items` are only read then. The layer is drawn with normal blending.
    Cached {
        key: CacheKey,
        /// What the cached layer starts as: transparent, or the frame's
        /// clear colour when the run is the bottom of the frame.
        clear: Color,
        items: Vec<DrawItem>,
    },
}

/// Identifies a cached layer. A cache is valid while `scope`, `id` and
/// `epoch` stay the same; the producer bumps `epoch` whenever what the items
/// depend on (textures, view, size) changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CacheKey {
    /// Groups the caches of one target (an output), so the renderer can free
    /// the ones a frame no longer uses.
    pub scope: u64,
    pub id: u32,
    pub epoch: u64,
}

impl DrawItem {
    /// The blend mode this item is composited onto its backdrop with.
    pub fn blend(&self) -> BlendMode {
        match self {
            DrawItem::Quad(q) => q.blend,
            DrawItem::Glyphs(g) => g.blend,
            DrawItem::Group { blend, .. } | DrawItem::Masked { blend, .. } => *blend,
            DrawItem::Cached { .. } => BlendMode::Normal,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FrameSnapshot {
    pub size: SizeU,
    pub clear: Color,
    /// Back to front.
    pub items: Vec<DrawItem>,
    /// The cache scope this frame owns: cached layers of this scope that the
    /// frame does not use are released after drawing it.
    pub cache_scope: Option<u64>,
}

impl FrameSnapshot {
    pub fn solid(size: SizeU, color: Color) -> Self {
        Self { size, clear: color, items: Vec::new(), cache_scope: None }
    }
}
