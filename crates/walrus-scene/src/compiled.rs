//! The runtime form of a scene: what the host loads.
//!
//! Compiling flattens the node tree into a pre-order array (each node knows
//! where its subtree ends), drops hidden and disabled nodes, resolves asset
//! paths, converts units (degrees to radians) and precomputes which subtrees
//! can change over time. The result is stored as a small postcard file, so
//! the host never parses JSON and loading a scene is a single read.
//!
//! The binary cache is always rebuildable from `scene.json`; it is versioned
//! with [`CACHE_VERSION`] and stamped with the source file's identity, and a
//! mismatch simply means "compile again".

use crate::SceneError;
use crate::document::{Content, Node, NodeId, SceneDocument};
use crate::snapshot::BlendMode;
use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use walrus_core::{Animatable, Color, RectF};

/// Bump whenever the compiled types change shape.
pub const CACHE_VERSION: u32 = 2;
const MAGIC: [u8; 4] = *b"WLSC";
const HEADER_LEN: usize = 16;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledScene {
    pub canvas: Vec2,
    pub background: Color,
    pub assets: Vec<CompiledAsset>,
    /// Pre-order: a node is followed by its whole subtree. Top-level nodes are
    /// found by starting at 0 and jumping to each node's `end`.
    pub nodes: Vec<CompiledNode>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledAsset {
    /// Absolute path.
    pub path: String,
    pub kind: AssetKind,
    /// Largest size, in canvas units, at which any node shows this asset
    /// (including the largest scale its animations reach). `None` when some
    /// node shows it at its own pixel size, which is only known after decoding.
    pub max_extent: Option<Vec2>,
}

/// How an asset file is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AssetKind {
    Image,
    AnimatedImage,
    Video,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledNode {
    /// Index one past the last node of this subtree.
    pub end: u32,
    pub position: Animatable<Vec2>,
    pub anchor: Vec2,
    /// Radians.
    pub rotation: Animatable<f32>,
    pub scale: Animatable<Vec2>,
    /// Radians.
    pub skew: Animatable<Vec2>,
    pub opacity: Animatable<f32>,
    pub blend: BlendMode,
    pub kind: Kind,
    /// Whether anything in this subtree can change over time.
    pub animated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Group,
    Solid { size: Vec2, color: Animatable<Color> },
    Image { asset: u32, size: Option<Vec2>, crop: Option<RectF> },
    AnimatedImage { asset: u32, size: Option<Vec2>, crop: Option<RectF>, speed: f32 },
    Video { asset: u32, size: Option<Vec2>, crop: Option<RectF> },
}

impl CompiledScene {
    /// Compiles a validated document. Asset paths are resolved against
    /// `scene_dir`, the folder that holds `scene.json`.
    pub fn compile(doc: &SceneDocument, scene_dir: &Path) -> Result<Self, SceneError> {
        doc.validate()?;
        let by_id: HashMap<NodeId, &Node> = doc.nodes.iter().map(|n| (n.id, n)).collect();
        let mut c = Compiler { doc, by_id, scene_dir, assets: Vec::new(), asset_index: HashMap::new(), nodes: Vec::new() };
        for id in &doc.root {
            c.node(*id, 1.0);
        }
        Ok(CompiledScene {
            canvas: Vec2::new(doc.canvas.width as f32, doc.canvas.height as f32),
            background: doc.canvas.background,
            assets: c.assets,
            nodes: c.nodes,
        })
    }

    /// Indices of the top-level nodes.
    pub fn top_level(&self) -> impl Iterator<Item = usize> + '_ {
        let mut i = 0;
        std::iter::from_fn(move || {
            let here = i;
            i = *self.nodes.get(here).map(|n| &n.end)? as usize;
            Some(here)
        })
    }

    /// Whether anything in the scene can change over time.
    pub fn is_animated(&self) -> bool {
        self.top_level().any(|i| self.nodes[i].animated)
    }

    /// Serializes for the cache file. `stamp` identifies the source (for
    /// example its modification time and length) so a stale cache is detected.
    pub fn to_bytes(&self, stamp: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(4096);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&CACHE_VERSION.to_le_bytes());
        out.extend_from_slice(&stamp.to_le_bytes());
        // Serializing plain data into a Vec cannot fail.
        postcard::to_io(self, &mut out).expect("compiled scene serializes");
        out
    }

    /// Reads a cache file. `None` if it is from another build, for another
    /// version of the source, or damaged: the caller compiles again.
    pub fn from_bytes(bytes: &[u8], stamp: u64) -> Option<Self> {
        let (header, body) = bytes.split_at_checked(HEADER_LEN)?;
        let ok = header[..4] == MAGIC && header[4..8] == CACHE_VERSION.to_le_bytes() && header[8..16] == stamp.to_le_bytes();
        if !ok {
            return None;
        }
        postcard::from_bytes(body).ok()
    }
}

struct Compiler<'a> {
    doc: &'a SceneDocument,
    by_id: HashMap<NodeId, &'a Node>,
    scene_dir: &'a Path,
    assets: Vec<CompiledAsset>,
    asset_index: HashMap<crate::document::AssetId, u32>,
    nodes: Vec<CompiledNode>,
}

impl Compiler<'_> {
    /// Appends `id` and its subtree unless it can never be seen.
    /// `scale_bound` is the largest scale the ancestors can apply.
    fn node(&mut self, id: NodeId, scale_bound: f32) {
        let n = self.by_id[&id];
        if !n.enabled || !n.visible || n.opacity.max_by(|v| v) <= 0.0 {
            return;
        }
        let t = &n.transform;
        let scale_bound = scale_bound * t.scale.max_by(|v| v.abs().max_element());
        let kind = match &n.content {
            Content::Group { .. } => Kind::Group,
            Content::Solid { size, color } => Kind::Solid { size: *size, color: color.clone() },
            Content::Image { asset, size, crop } => {
                Kind::Image { asset: self.asset(*asset, AssetKind::Image, *size, scale_bound), size: *size, crop: *crop }
            }
            Content::AnimatedImage { asset, size, crop, speed } => Kind::AnimatedImage {
                asset: self.asset(*asset, AssetKind::AnimatedImage, *size, scale_bound),
                size: *size,
                crop: *crop,
                speed: *speed,
            },
            Content::Video { asset, size, crop } => {
                Kind::Video { asset: self.asset(*asset, AssetKind::Video, *size, scale_bound), size: *size, crop: *crop }
            }
        };
        let own_animated = !(t.position.is_constant()
            && t.rotation.is_constant()
            && t.scale.is_constant()
            && t.skew.is_constant()
            && n.opacity.is_constant())
            || match &kind {
                Kind::Solid { color, .. } => !color.is_constant(),
                Kind::AnimatedImage { .. } | Kind::Video { .. } => true,
                Kind::Group | Kind::Image { .. } => false,
            };

        let index = self.nodes.len();
        self.nodes.push(CompiledNode {
            end: 0,
            position: t.position.clone(),
            anchor: t.anchor,
            rotation: t.rotation.map(f32::to_radians),
            scale: t.scale.clone(),
            skew: t.skew.map(|v| Vec2::new(v.x.to_radians(), v.y.to_radians())),
            opacity: n.opacity.clone(),
            blend: n.blend,
            kind,
            animated: own_animated,
        });
        for child in n.content.children() {
            self.node(*child, scale_bound);
        }
        let end = self.nodes.len();
        let subtree_animated = self.nodes[index + 1..end].iter().any(|c| c.animated);
        let me = &mut self.nodes[index];
        me.end = end as u32;
        me.animated |= subtree_animated;
    }

    /// The index of asset `id`. Validation guarantees that a video asset is
    /// used only as video; a file shown both as still and animated image is
    /// decoded as animated.
    fn asset(&mut self, id: crate::document::AssetId, kind: AssetKind, size: Option<Vec2>, scale_bound: f32) -> u32 {
        let extent = size.map(|s| s * scale_bound);
        if let Some(&i) = self.asset_index.get(&id) {
            let a = &mut self.assets[i as usize];
            if kind == AssetKind::AnimatedImage {
                a.kind = kind;
            }
            a.max_extent = match (a.max_extent, extent) {
                (Some(a), Some(b)) => Some(a.max(b)),
                _ => None,
            };
            return i;
        }
        // Validation guarantees the asset exists and its path is relative.
        let rel = &self.doc.asset(id).expect("validated asset").path;
        let path = self.scene_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let i = self.assets.len() as u32;
        self.assets.push(CompiledAsset { path: path.to_string_lossy().into_owned(), kind, max_extent: extent });
        self.asset_index.insert(id, i);
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::tests::sample;
    use crate::document::{Asset, AssetId, Transform};
    use walrus_core::{Keyframe, Repeat, Track};

    #[test]
    fn flattens_in_pre_order_with_subtree_ends() {
        let doc = sample();
        let c = CompiledScene::compile(&doc, Path::new("C:/scenes/a")).unwrap();
        assert_eq!(c.nodes.len(), 3);
        assert_eq!(c.nodes.iter().map(|n| n.end).collect::<Vec<_>>(), vec![1, 3, 3]);
        assert_eq!(c.top_level().collect::<Vec<_>>(), vec![0, 1]);
        assert!(matches!(c.nodes[1].kind, Kind::Group));
        // The badge group fades, so it and the scene are animated; the sky is not.
        assert!(!c.nodes[0].animated && c.nodes[1].animated && !c.nodes[2].animated);
        assert!(c.is_animated());
        assert!(c.assets[0].path.ends_with("sky.jpg") && c.assets[0].path.starts_with("C:"));
    }

    #[test]
    fn hidden_disabled_and_transparent_nodes_are_dropped() {
        let mut doc = sample();
        doc.node_mut(NodeId(1)).unwrap().visible = false;
        doc.node_mut(NodeId(3)).unwrap().opacity = 0.0.into();
        let c = CompiledScene::compile(&doc, Path::new(".")).unwrap();
        assert_eq!(c.nodes.len(), 1);
        assert!(c.assets.is_empty());
    }

    #[test]
    fn asset_extent_covers_the_largest_animated_scale() {
        let mut doc = sample();
        let grow = Track::new(
            vec![
                Keyframe { time: 0.0, value: Vec2::ONE, easing: Default::default() },
                Keyframe { time: 1.0, value: Vec2::splat(1.5), easing: Default::default() },
            ],
            Repeat::Loop,
        )
        .unwrap();
        doc.node_mut(NodeId(1)).unwrap().transform = Transform { scale: Animatable::Keyframes(grow), ..Default::default() };
        // A second, smaller use of the same image.
        doc.nodes.push(crate::document::Node {
            id: NodeId(4),
            name: String::new(),
            enabled: true,
            visible: true,
            locked: false,
            transform: Transform::default(),
            opacity: 1.0.into(),
            blend: BlendMode::Normal,
            content: Content::Image { asset: AssetId(1), size: Some(Vec2::new(100.0, 2000.0)), crop: None },
        });
        doc.root.push(NodeId(4));
        let c = CompiledScene::compile(&doc, Path::new(".")).unwrap();
        assert_eq!(c.assets.len(), 1);
        assert_eq!(c.assets[0].max_extent, Some(Vec2::new(2880.0, 2000.0)));

        doc.assets.push(Asset { id: AssetId(2), path: "b.png".into() });
        doc.node_mut(NodeId(4)).unwrap().content = Content::Image { asset: AssetId(1), size: None, crop: None };
        let c = CompiledScene::compile(&doc, Path::new(".")).unwrap();
        assert_eq!(c.assets[0].max_extent, None);
    }

    #[test]
    fn cache_round_trip_and_staleness() {
        let c = CompiledScene::compile(&sample(), Path::new(".")).unwrap();
        let bytes = c.to_bytes(42);
        assert_eq!(CompiledScene::from_bytes(&bytes, 42), Some(c));
        assert_eq!(CompiledScene::from_bytes(&bytes, 43), None);
        assert_eq!(CompiledScene::from_bytes(&bytes[..10], 42), None);
        let mut damaged = bytes.clone();
        damaged.truncate(bytes.len() - 3);
        assert_eq!(CompiledScene::from_bytes(&damaged, 42), None);
    }
}
