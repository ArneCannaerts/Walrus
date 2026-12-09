//! The runtime form of a scene: what the host loads.
//!
//! Compiling flattens the node tree into a pre-order array (each node knows
//! where its subtree ends), drops disabled nodes and hidden ones that no mask
//! reads, resolves asset paths and mask references, converts units (degrees
//! to radians) and precomputes which subtrees can change over time. The result is stored as a small postcard file, so
//! the host never parses JSON and loading a scene is a single read.
//!
//! The binary cache is always rebuildable from `scene.json`; it is versioned
//! with [`CACHE_VERSION`] and stamped with the source file's identity, and a
//! mismatch simply means "compile again".

use crate::SceneError;
use crate::bind::{Field, Format, Mapping, Part, Provider, Reference, SourceDecl, Target, Template, Units};
use crate::document::{Content, Mask, MaskSource, Node, NodeId, SceneDocument, TextAlign, Transform};
use crate::snapshot::{BlendMode, GradientKind, MaskChannel, MaskMode, MaskShape};
use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use walrus_core::{Animatable, Color, RectF};

/// Bump whenever the compiled types change shape.
pub const CACHE_VERSION: u32 = 5;
const MAGIC: [u8; 4] = *b"WLSC";
const HEADER_LEN: usize = 16;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledScene {
    pub canvas: Vec2,
    pub background: Color,
    pub assets: Vec<CompiledAsset>,
    /// The sources the visible nodes read.
    pub sources: Vec<CompiledSource>,
    /// Every value the visible nodes read, once each.
    pub inputs: Vec<CompiledInput>,
    /// Pre-order: a node is followed by its whole subtree. Top-level nodes are
    /// found by starting at 0 and jumping to each node's `end`.
    pub nodes: Vec<CompiledNode>,
}

/// A [`SourceDecl`] in the binary cache, which (unlike JSON) cannot leave
/// fields out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledSource {
    pub name: String,
    pub provider: Provider,
    pub zone: Option<String>,
    pub locale: Option<String>,
    pub interval: Option<f32>,
    pub city: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub units: Option<Units>,
}

impl From<SourceDecl> for CompiledSource {
    fn from(s: SourceDecl) -> Self {
        CompiledSource {
            name: s.name,
            provider: s.provider,
            zone: s.zone,
            locale: s.locale,
            interval: s.interval,
            city: s.city,
            latitude: s.latitude,
            longitude: s.longitude,
            units: s.units,
        }
    }
}

impl CompiledSource {
    pub fn decl(&self) -> SourceDecl {
        SourceDecl {
            name: self.name.clone(),
            provider: self.provider,
            zone: self.zone.clone(),
            locale: self.locale.clone(),
            interval: self.interval,
            city: self.city.clone(),
            latitude: self.latitude,
            longitude: self.longitude,
            units: self.units,
        }
    }
}

/// A linear mapping in the binary cache.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledMapping {
    pub from: [f64; 2],
    pub to: [f64; 2],
    pub clamp: bool,
}

impl CompiledMapping {
    pub fn apply(&self, v: f64) -> f64 {
        Mapping { from: self.from, to: self.to, clamp: self.clamp }.apply(v)
    }
}

/// A value read from a source's field.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CompiledInput {
    /// Index into [`CompiledScene::sources`].
    pub source: u32,
    pub field: Field,
}

/// A numeric property driven by an input.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledBinding {
    pub target: Target,
    /// Index of the mask driven, for mask targets.
    pub mask: Option<u32>,
    /// Index into [`CompiledScene::inputs`].
    pub input: u32,
    pub map: Option<CompiledMapping>,
}

/// A piece of a text node with placeholders.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TextPart {
    Literal(String),
    Input { input: u32, format: Format },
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
    /// A font file, loaded into the text engine.
    Font,
}

impl AssetKind {
    fn rank(self) -> u8 {
        match self {
            AssetKind::Font => 0,
            AssetKind::Image => 1,
            AssetKind::AnimatedImage => 2,
            AssetKind::Video => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledNode {
    /// Index one past the last node of this subtree.
    pub end: u32,
    /// Index of the enclosing group.
    pub parent: Option<u32>,
    /// Not drawn itself (hidden, or clipped to a hidden base); kept because a
    /// layer mask reads it or something in its subtree.
    pub hidden: bool,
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
    pub masks: Vec<CompiledMask>,
    /// Properties driven by live values; they replace the values above.
    pub bindings: Vec<CompiledBinding>,
    /// Whether anything in this subtree, or in what its masks read, can
    /// change over time.
    pub animated: bool,
}

/// A mask with its transform split out like a node's (radians).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledMask {
    pub source: CompiledMaskSource,
    pub mode: MaskMode,
    pub opacity: Animatable<f32>,
    pub invert: bool,
    pub position: Animatable<Vec2>,
    pub anchor: Vec2,
    pub rotation: Animatable<f32>,
    pub scale: Animatable<Vec2>,
    pub skew: Animatable<Vec2>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum CompiledMaskSource {
    Shape {
        kind: MaskShape,
        size: Vec2,
        radius: Animatable<f32>,
        feather: Animatable<f32>,
    },
    Gradient {
        kind: GradientKind,
        from: Animatable<Vec2>,
        to: Animatable<Vec2>,
    },
    Image {
        asset: u32,
        size: Option<Vec2>,
        channel: MaskChannel,
    },
    /// `node` is the index of the node read.
    Layer {
        node: u32,
        channel: MaskChannel,
    },
}

impl CompiledMask {
    fn is_animated(&self) -> bool {
        let own = [self.opacity.is_constant(), self.position.is_constant(), self.rotation.is_constant()];
        let more = [self.scale.is_constant(), self.skew.is_constant()];
        let source = match &self.source {
            CompiledMaskSource::Shape { radius, feather, .. } => radius.is_constant() && feather.is_constant(),
            CompiledMaskSource::Gradient { from, to, .. } => from.is_constant() && to.is_constant(),
            CompiledMaskSource::Image { .. } | CompiledMaskSource::Layer { .. } => true,
        };
        !(own.iter().chain(&more).all(|c| *c) && source)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Group,
    Solid { size: Vec2, color: Animatable<Color> },
    Image { asset: u32, size: Option<Vec2>, crop: Option<RectF> },
    AnimatedImage { asset: u32, size: Option<Vec2>, crop: Option<RectF>, speed: f32 },
    Video { asset: u32, size: Option<Vec2>, crop: Option<RectF> },
    Text(Box<CompiledText>),
}

/// A text node's content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledText {
    /// The text as written (with its `{placeholders}`).
    pub text: String,
    /// What is drawn when `text` has placeholders: literal pieces and
    /// values, in order. Empty for plain text.
    pub parts: Vec<TextPart>,
    pub family: String,
    /// Font asset the family comes from, if the scene ships one.
    pub font: Option<u32>,
    pub weight: u16,
    pub italic: bool,
    /// Canvas units.
    pub size: f32,
    pub color: Animatable<Color>,
    pub align: TextAlign,
    /// Wrap width, canvas units.
    pub width: Option<f32>,
    pub line_height: f32,
    /// The largest scale the node is shown at relative to the canvas
    /// (through every enclosing group, over all animation); glyphs are made
    /// for that size so scaling up never blurs them.
    pub raster_scale: f32,
}

impl CompiledScene {
    /// Compiles a validated document. Asset paths are resolved against
    /// `scene_dir`, the folder that holds `scene.json`.
    pub fn compile(doc: &SceneDocument, scene_dir: &Path) -> Result<Self, SceneError> {
        doc.validate()?;
        let by_id: HashMap<NodeId, &Node> = doc.nodes.iter().map(|n| (n.id, n)).collect();
        // Nodes that layer masks read must be compiled even when hidden.
        let read: HashSet<NodeId> =
            doc.nodes.iter().filter(|n| n.enabled).flat_map(Node::mask_layers).filter(|id| by_id[id].enabled).collect();
        let mut c = Compiler {
            doc,
            by_id,
            scene_dir,
            read,
            leads_to_read: HashMap::new(),
            assets: Vec::new(),
            asset_index: HashMap::new(),
            sources: Vec::new(),
            input_index: HashMap::new(),
            inputs: Vec::new(),
            nodes: Vec::new(),
            ids: Vec::new(),
            pending: Vec::new(),
            clipped: Vec::new(),
        };
        c.list(&doc.root, None, 1.0, false);
        c.resolve();
        Ok(CompiledScene {
            canvas: Vec2::new(doc.canvas.width as f32, doc.canvas.height as f32),
            background: doc.canvas.background,
            assets: c.assets,
            sources: c.sources,
            inputs: c.inputs,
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

    /// Whether the scene reads live values from any source.
    pub fn uses_sources(&self) -> bool {
        !self.inputs.is_empty()
    }

    /// Whether drawing the scene needs the text engine: it has text, or
    /// fonts of its own.
    pub fn uses_text(&self) -> bool {
        self.assets.iter().any(|a| a.kind == AssetKind::Font) || self.nodes.iter().any(|n| matches!(n.kind, Kind::Text(_)))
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
    /// Nodes some enabled layer mask reads.
    read: HashSet<NodeId>,
    /// Memo: whether a node's subtree contains a node in `read`.
    leads_to_read: HashMap<NodeId, bool>,
    assets: Vec<CompiledAsset>,
    asset_index: HashMap<crate::document::AssetId, u32>,
    sources: Vec<CompiledSource>,
    inputs: Vec<CompiledInput>,
    input_index: HashMap<CompiledInput, u32>,
    nodes: Vec<CompiledNode>,
    /// The document id of each compiled node.
    ids: Vec<NodeId>,
    /// Masks to resolve once every node has an index: (node index, mask
    /// index in the node, node read).
    pending: Vec<(usize, usize, NodeId)>,
    /// Clipped nodes and their bases.
    clipped: Vec<(usize, NodeId)>,
}

/// A literal template's text, with `{{` and `}}` written as braces.
fn literal_of(t: &Template) -> String {
    t.parts
        .iter()
        .map(|p| match p {
            Part::Literal(s) => s.as_str(),
            Part::Value { .. } => "",
        })
        .collect()
}

/// The layer mask that makes a clipped node show only where its base does.
fn clip_mask(base: NodeId) -> Mask {
    Mask {
        source: MaskSource::Layer { node: base, channel: MaskChannel::Alpha },
        mode: MaskMode::Intersect,
        opacity: Animatable::Constant(1.0),
        invert: false,
        transform: Transform::default(),
    }
}

impl Compiler<'_> {
    fn subtree_is_read(&mut self, id: NodeId) -> bool {
        if let Some(&known) = self.leads_to_read.get(&id) {
            return known;
        }
        let n = self.by_id[&id];
        let found = self.read.contains(&id) || n.content.children().iter().any(|c| self.subtree_is_read(*c));
        self.leads_to_read.insert(id, found);
        found
    }

    /// Compiles the nodes of one list (the root or a group's children).
    fn list(&mut self, list: &[NodeId], parent: Option<u32>, scale_bound: f32, prune: bool) {
        for (i, id) in list.iter().enumerate() {
            let base = if self.by_id[id].clip { self.doc.clip_base(list, i) } else { None };
            self.node(*id, parent, scale_bound, prune, base);
        }
    }

    /// Appends `id` and its subtree unless it can never be seen or read.
    /// `scale_bound` is the largest scale the ancestors can apply. With
    /// `prune`, only subtrees a layer mask reads are kept (inside a hidden
    /// group, the rest can never show). `base` is what a clipped node clips to.
    fn node(&mut self, id: NodeId, parent: Option<u32>, scale_bound: f32, prune: bool, base: Option<NodeId>) {
        let n = self.by_id[&id];
        if !n.enabled {
            return;
        }
        let invisible = !n.visible || n.opacity.max_by(|v| v) <= 0.0;
        if (invisible || prune) && !self.subtree_is_read(id) {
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
            Content::Text { text, family, font, weight, italic, size, color, align, width, line_height } => {
                let template = Template::parse(text).expect("validated template");
                let parts = if template.is_literal() { Vec::new() } else { self.template(&template) };
                // `{{` and `}}` in a plain text are single braces.
                let shown = if parts.is_empty() { literal_of(&template) } else { text.clone() };
                Kind::Text(Box::new(CompiledText {
                    text: shown,
                    parts,
                    family: family.clone(),
                    font: font.map(|f| self.asset(f, AssetKind::Font, None, 1.0)),
                    weight: *weight,
                    italic: *italic,
                    size: *size,
                    color: color.clone(),
                    align: *align,
                    width: *width,
                    line_height: *line_height,
                    raster_scale: scale_bound.max(1e-3),
                }))
            }
        };
        let index = self.nodes.len();
        if let Some(b) = base {
            self.clipped.push((index, b));
        }
        let bindings: Vec<CompiledBinding> = n.bindings.iter().map(|b| self.binding(b)).collect();
        let clip = base.map(clip_mask);
        let masks: Vec<CompiledMask> =
            n.masks.iter().chain(clip.as_ref()).enumerate().map(|(k, m)| self.mask(index, k, m, scale_bound)).collect();
        let own_animated = !(t.position.is_constant()
            && t.rotation.is_constant()
            && t.scale.is_constant()
            && t.skew.is_constant()
            && n.opacity.is_constant())
            || !bindings.is_empty()
            || match &kind {
                Kind::Solid { color, .. } => !color.is_constant(),
                Kind::Text(text) => !text.color.is_constant() || !text.parts.is_empty(),
                Kind::AnimatedImage { .. } | Kind::Video { .. } => true,
                Kind::Group | Kind::Image { .. } => false,
            }
            || masks.iter().any(CompiledMask::is_animated);

        self.nodes.push(CompiledNode {
            end: 0,
            parent,
            hidden: invisible,
            position: t.position.clone(),
            anchor: t.anchor,
            rotation: t.rotation.map(f32::to_radians),
            scale: t.scale.clone(),
            skew: t.skew.map(|v| Vec2::new(v.x.to_radians(), v.y.to_radians())),
            opacity: n.opacity.clone(),
            blend: n.blend,
            kind,
            masks,
            bindings,
            animated: own_animated,
        });
        self.ids.push(id);
        // A node a mask reads is drawn whole when it is read.
        let prune_children = !self.read.contains(&id) && (prune || invisible);
        self.list(n.content.children(), Some(index as u32), scale_bound, prune_children);
        let end = self.nodes.len();
        let subtree_animated = self.nodes[index + 1..end].iter().any(|c| c.animated);
        let me = &mut self.nodes[index];
        me.end = end as u32;
        me.animated |= subtree_animated;
    }

    /// The index of the source `name` (declared, or the provider's default).
    fn source(&mut self, name: &str) -> u32 {
        if let Some(i) = self.sources.iter().position(|s| s.name == name) {
            return i as u32;
        }
        // Validation guarantees the name resolves.
        let decl = self.doc.source(name).expect("validated source");
        self.sources.push(decl.into());
        (self.sources.len() - 1) as u32
    }

    fn input(&mut self, r: &Reference) -> u32 {
        let input = CompiledInput { source: self.source(&r.source), field: r.field.clone() };
        if let Some(&i) = self.input_index.get(&input) {
            return i;
        }
        let i = self.inputs.len() as u32;
        self.inputs.push(input.clone());
        self.input_index.insert(input, i);
        i
    }

    fn template(&mut self, t: &Template) -> Vec<TextPart> {
        t.parts
            .iter()
            .map(|p| match p {
                Part::Literal(s) => TextPart::Literal(s.clone()),
                Part::Value { reference, format } => TextPart::Input { input: self.input(reference), format: *format },
            })
            .collect()
    }

    fn binding(&mut self, b: &crate::bind::Binding) -> CompiledBinding {
        let reference = b.reference().expect("validated binding");
        let map = b.map.map(|m| CompiledMapping { from: m.from, to: m.to, clamp: m.clamp });
        CompiledBinding { target: b.target, mask: b.mask.map(|m| m as u32), input: self.input(&reference), map }
    }

    fn mask(&mut self, node: usize, k: usize, m: &Mask, scale_bound: f32) -> CompiledMask {
        let t = &m.transform;
        let source = match &m.source {
            MaskSource::Shape { kind, size, radius, feather } => {
                CompiledMaskSource::Shape { kind: *kind, size: *size, radius: radius.clone(), feather: feather.clone() }
            }
            MaskSource::Gradient { kind, from, to } => {
                CompiledMaskSource::Gradient { kind: *kind, from: from.clone(), to: to.clone() }
            }
            MaskSource::Image { asset, size, channel } => {
                let bound = scale_bound * t.scale.max_by(|v| v.abs().max_element());
                CompiledMaskSource::Image { asset: self.asset(*asset, AssetKind::Image, *size, bound), size: *size, channel: *channel }
            }
            MaskSource::Layer { node: read, channel } => {
                self.pending.push((node, k, *read));
                CompiledMaskSource::Layer { node: u32::MAX, channel: *channel }
            }
        };
        CompiledMask {
            source,
            mode: m.mode,
            opacity: m.opacity.clone(),
            invert: m.invert,
            position: t.position.clone(),
            anchor: t.anchor,
            rotation: t.rotation.map(f32::to_radians),
            scale: t.scale.clone(),
            skew: t.skew.map(|v| Vec2::new(v.x.to_radians(), v.y.to_radians())),
        }
    }

    /// Points layer masks at node indices, drops masks that read disabled
    /// nodes (those are ignored entirely), hides nodes clipped to a hidden
    /// base, and marks nodes animated when what they read is.
    fn resolve(&mut self) {
        let index: HashMap<NodeId, u32> = self.ids.iter().enumerate().map(|(i, id)| (*id, i as u32)).collect();
        let mut dropped: Vec<(usize, usize)> = Vec::new();
        for &(node, k, read) in &self.pending {
            match index.get(&read) {
                Some(&i) => {
                    if let CompiledMaskSource::Layer { node: target, .. } = &mut self.nodes[node].masks[k].source {
                        *target = i;
                    }
                }
                None => dropped.push((node, k)),
            }
        }
        // Remove from the back so earlier indices stay valid.
        dropped.sort_unstable();
        for (node, k) in dropped.into_iter().rev() {
            self.nodes[node].masks.remove(k);
        }
        // A clipped node shows only through its base: none, if the base
        // does not show.
        for &(node, base) in &self.clipped {
            if index.get(&base).is_none_or(|&b| self.nodes[b as usize].hidden) {
                self.nodes[node].hidden = true;
            }
        }
        // What a node reads may animate; propagate until nothing changes
        // (validation guarantees there are no loops).
        loop {
            let mut changed = false;
            for i in 0..self.nodes.len() {
                if self.nodes[i].animated {
                    continue;
                }
                let reads_animated = self.nodes[i].masks.iter().any(|m| match m.source {
                    CompiledMaskSource::Layer { node, .. } => self.nodes[node as usize].animated,
                    _ => false,
                });
                if reads_animated {
                    let mut at = Some(i as u32);
                    while let Some(a) = at {
                        self.nodes[a as usize].animated = true;
                        at = self.nodes[a as usize].parent;
                    }
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// The index of asset `id`. Validation guarantees that a video asset is
    /// used only as video; a file shown both as still and animated image is
    /// decoded as animated.
    fn asset(&mut self, id: crate::document::AssetId, kind: AssetKind, size: Option<Vec2>, scale_bound: f32) -> u32 {
        let extent = size.map(|s| s * scale_bound);
        if let Some(&i) = self.asset_index.get(&id) {
            let a = &mut self.assets[i as usize];
            // Video beats animated image beats still image: a mask that uses
            // a file shown as animation elsewhere samples the animation.
            if kind.rank() > a.kind.rank() {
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
            bindings: Vec::new(),
            masks: Vec::new(),
            clip: false,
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

    use crate::document::tests::from_nodes;

    const BOX: &str = r##""content": { "type": "solid", "size": [10, 10], "color": "#ffffff" }"##;

    fn compile(root: &str, nodes: &str) -> CompiledScene {
        CompiledScene::compile(&from_nodes(root, nodes).unwrap(), Path::new(".")).unwrap()
    }

    #[test]
    fn hidden_mattes_are_kept_and_referenced_by_index() {
        let c = compile(
            "[1, 2, 3]",
            &format!(
                r#"{{ "id": 1, "visible": false, {BOX} }},
                   {{ "id": 2, "visible": false, "content": {{ "type": "image", "asset": 1 }} }},
                   {{ "id": 3, {BOX}, "masks": [{{ "source": {{ "layer": {{ "node": 1 }} }} }}] }}"#
            ),
        );
        // Node 2 is hidden and nothing reads it: dropped with its asset.
        assert_eq!(c.nodes.len(), 2);
        assert!(c.assets.is_empty());
        assert!(c.nodes[0].hidden && !c.nodes[1].hidden);
        assert!(matches!(c.nodes[1].masks[..], [CompiledMask { source: CompiledMaskSource::Layer { node: 0, .. }, .. }]));
    }

    #[test]
    fn clips_become_intersect_masks_on_their_base() {
        let c = compile(
            "[1, 2, 3]",
            &format!(r#"{{ "id": 1, {BOX} }}, {{ "id": 2, "clip": true, {BOX} }}, {{ "id": 3, "clip": true, {BOX} }}"#),
        );
        assert_eq!(c.nodes.len(), 3);
        for n in &c.nodes[1..] {
            assert!(matches!(
                n.masks[..],
                [CompiledMask {
                    source: CompiledMaskSource::Layer { node: 0, channel: MaskChannel::Alpha },
                    mode: MaskMode::Intersect,
                    invert: false,
                    ..
                }]
            ));
        }

        // Clipped to a hidden base: nothing to show, so nothing is drawn.
        let c = compile("[1, 2]", &format!(r#"{{ "id": 1, "visible": false, {BOX} }}, {{ "id": 2, "clip": true, {BOX} }}"#));
        assert!(c.nodes.iter().all(|n| n.hidden));
    }

    #[test]
    fn masks_on_disabled_nodes_are_dropped() {
        let c = compile(
            "[1, 2]",
            &format!(
                r#"{{ "id": 1, "enabled": false, {BOX} }}, {{ "id": 2, {BOX}, "masks": [{{ "source": {{ "layer": {{ "node": 1 }} }} }}] }}"#
            ),
        );
        assert_eq!(c.nodes.len(), 1);
        assert!(c.nodes[0].masks.is_empty());
    }

    #[test]
    fn animated_mattes_animate_what_they_mask() {
        let fading = r#""opacity": { "keyframes": [{ "time": 0, "value": 0 }, { "time": 1, "value": 1 }] }"#;
        let c = compile(
            "[1, 2, 3]",
            &format!(
                r#"{{ "id": 1, "content": {{ "type": "group", "children": [4] }} }},
                   {{ "id": 2, "visible": false, {BOX}, {fading} }},
                   {{ "id": 3, {BOX} }},
                   {{ "id": 4, {BOX}, "masks": [{{ "source": {{ "layer": {{ "node": 2 }} }} }}] }}"#
            ),
        );
        // Pre-order: 1, 4, 2, 3.
        assert!(c.nodes[0].animated && c.nodes[1].animated && c.nodes[2].animated && !c.nodes[3].animated);
        assert!(c.is_animated());
    }

    #[test]
    fn text_is_made_for_the_largest_scale_it_is_shown_at() {
        let doc = crate::document::tests::with_font(
            "[1]",
            r#"{ "id": 1, "transform": { "scale": [2, 0.5] }, "content": { "type": "group", "children": [2] } },
               { "id": 2, "transform": { "scale": { "keyframes": [{ "time": 0, "value": [1, 1] }, { "time": 1, "value": [3, 3] }] } },
                 "content": { "type": "text", "text": "Hi", "size": 10, "font": 3, "family": "Title" } }"#,
        )
        .unwrap();
        let c = CompiledScene::compile(&doc, Path::new(".")).unwrap();
        let Kind::Text(text) = &c.nodes[1].kind else { panic!("{:?}", c.nodes[1].kind) };
        assert_eq!(text.raster_scale, 6.0);
        assert_eq!(text.font, Some(0));
        assert_eq!(c.assets[0].kind, AssetKind::Font);
        assert!(c.uses_text());
        // Text is not drawn from pictures: the font has no size to decode at.
        assert_eq!(c.assets[0].max_extent, None);
        assert!(c.nodes[1].animated);
    }

    #[test]
    fn text_colour_animation_animates_the_node() {
        let doc = crate::document::tests::from_nodes(
            "[1, 2]",
            r##"{ "id": 1, "content": { "type": "text", "text": "a", "size": 10,
                   "color": { "keyframes": [{ "time": 0, "value": "#000000" }, { "time": 1, "value": "#ffffff" }] } } },
               { "id": 2, "content": { "type": "text", "text": "b", "size": 10 } }"##,
        )
        .unwrap();
        let c = CompiledScene::compile(&doc, Path::new(".")).unwrap();
        assert!(c.nodes[0].animated && !c.nodes[1].animated);
        assert!(c.uses_text() && !sample_compiled().uses_text());
    }

    fn sample_compiled() -> CompiledScene {
        CompiledScene::compile(&sample(), Path::new(".")).unwrap()
    }


    #[test]
    fn inputs_are_shared_and_only_visible_nodes_read_them() {
        let doc = crate::document::tests::from_nodes(
            "[1, 2, 3]",
            r##"{ "id": 1, "content": { "type": "text", "size": 10, "text": "{cpu.total:.0} {time:%H:%M}" } },
               { "id": 2, "bindings": [{ "target": "opacity", "source": "cpu.total" }, { "target": "rotation", "source": "time.minute_f" }],
                 "content": { "type": "solid", "size": [1, 1], "color": "#ffffff" } },
               { "id": 3, "visible": false, "content": { "type": "text", "size": 10, "text": "{ram.percent}" } }"##,
        )
        .unwrap();
        let c = CompiledScene::compile(&doc, Path::new(".")).unwrap();
        assert_eq!(c.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["cpu", "time"]);
        // cpu.total is read twice but listed once; the hidden node's ram is not read at all.
        assert_eq!(c.inputs.len(), 3);
        assert!(c.uses_sources());
        assert!(c.nodes.iter().all(|n| n.animated), "values change, so every reader is animated");
        let Kind::Text(t) = &c.nodes[0].kind else { panic!() };
        assert_eq!(t.parts.len(), 3);
        assert_eq!(c.nodes[1].bindings.len(), 2);
        assert_eq!(c.nodes[1].bindings[0].input, 0);
        // The compiled form survives the cache.
        assert_eq!(CompiledScene::from_bytes(&c.to_bytes(7), 7), Some(c));
    }

    #[test]
    fn plain_text_with_doubled_braces_is_compiled_to_its_literal() {
        let doc = crate::document::tests::from_nodes("[1]", r##"{ "id": 1, "content": { "type": "text", "size": 10, "text": "a {{b}}" } }"##).unwrap();
        let c = CompiledScene::compile(&doc, Path::new(".")).unwrap();
        let Kind::Text(t) = &c.nodes[0].kind else { panic!() };
        assert!(t.parts.is_empty());
        assert_eq!(t.text, "a {b}");
        assert!(!c.uses_sources() && !c.nodes[0].animated);
    }
}
