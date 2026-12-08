//! Immutable per-output frame descriptions handed to the renderer.
//!
//! A snapshot is fully resolved: transforms are in output pixels, animations
//! are evaluated, colours are linear. The renderer only has to draw it.

use serde::{Deserialize, Serialize};
use walrus_core::{Affine2, Color, RectF, SizeU};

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

#[derive(Clone, Debug, PartialEq)]
pub enum DrawItem {
    Quad(Quad),
    /// Children are composited in isolation, then drawn as one layer.
    Group {
        items: Vec<DrawItem>,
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
            DrawItem::Group { blend, .. } => *blend,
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
