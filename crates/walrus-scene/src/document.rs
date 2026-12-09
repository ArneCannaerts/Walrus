//! The editable scene document: what `scene.json` contains.
//!
//! This is the shareable, versioned source format. It is read and written by
//! the studio and by tools; the host loads the compiled form
//! ([`crate::compiled::CompiledScene`]) instead.
//!
//! Rules for the format:
//! * every file has `format_version`; older versions are upgraded by
//!   [`crate::migrate`] before they are parsed into these types;
//! * unknown fields are an error, so typos in hand-edited files are reported
//!   instead of silently ignored;
//! * colours are sRGB hex strings, angles are degrees, times are seconds,
//!   lengths are canvas units (canvas pixels at 100% scale).

use crate::SceneError;
use crate::bind::{self, Binding, Provider, SourceDecl, Target, Template};
pub use crate::snapshot::GradientKind;
use crate::snapshot::{BlendMode, MaskChannel, MaskMode, MaskShape};
use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use walrus_core::{Animatable, Color, RectF};

/// The document format this build writes.
pub const FORMAT_VERSION: u32 = 1;

/// Largest canvas side we accept (also the largest texture wgpu guarantees).
pub const MAX_CANVAS_SIDE: u32 = 16384;

/// Identifies a node within one scene. Stable across edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub u32);

/// Identifies an asset within one scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssetId(pub u32);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "node {}", self.0)
    }
}

impl std::fmt::Display for AssetId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "asset {}", self.0)
    }
}

/// A whole wallpaper.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneDocument {
    pub format_version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub canvas: Canvas,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assets: Vec<Asset>,
    /// Data sources the scene's bindings and templates read, besides the
    /// built-in default of each provider (`time`, `cpu`, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceDecl>,
    /// Top-level nodes, back to front.
    #[serde(default)]
    pub root: Vec<NodeId>,
    #[serde(default)]
    pub nodes: Vec<Node>,
}

/// The design space of a scene. Each monitor shows the canvas fitted to it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    /// Shown behind everything, and around the canvas when it does not fill a monitor.
    #[serde(default = "black")]
    pub background: Color,
}

fn black() -> Color {
    Color::BLACK
}

/// A file the scene uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub id: AssetId,
    /// Relative to the scene file's folder, with `/` separators, e.g.
    /// `assets/sky.jpg`. Absolute paths and `..` are rejected so a shared
    /// scene cannot reach outside its package.
    pub path: String,
}

/// One layer or group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: NodeId,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Disabled nodes are ignored entirely (also by masks, from M3 on).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Hidden nodes are not drawn.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub visible: bool,
    /// Editor only: locked nodes cannot be selected on the canvas.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Transform::is_identity")]
    pub transform: Transform,
    /// 0 (transparent) to 1 (opaque).
    #[serde(default = "opaque", skip_serializing_if = "is_opaque")]
    pub opacity: Animatable<f32>,
    #[serde(default, skip_serializing_if = "is_normal")]
    pub blend: BlendMode,
    pub content: Content,
    /// Properties driven by live values (see [`crate::bind`]). They replace
    /// the property's own value, and its animation, while the value exists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<Binding>,
    /// Limits where the node shows; folded in order (see [`Mask`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub masks: Vec<Mask>,
    /// Clipping mask: the node shows only where the nearest node below it in
    /// the same list that is not clipped itself (its *base*) is opaque.
    #[serde(default, skip_serializing_if = "is_false")]
    pub clip: bool,
}

impl Node {
    /// A visible, unmasked node with the default transform.
    pub fn new(id: NodeId, content: Content) -> Self {
        Self {
            id,
            name: String::new(),
            enabled: true,
            visible: true,
            locked: false,
            transform: Transform::default(),
            opacity: opaque(),
            blend: BlendMode::Normal,
            content,
            bindings: Vec::new(),
            masks: Vec::new(),
            clip: false,
        }
    }

    /// Every asset the node uses: its content's and its masks'.
    pub fn assets(&self) -> impl Iterator<Item = AssetId> + '_ {
        self.content.asset().into_iter().chain(self.content.font()).chain(self.mask_images())
    }

    /// Assets the node's image masks use.
    pub fn mask_images(&self) -> impl Iterator<Item = AssetId> + '_ {
        self.masks.iter().filter_map(|m| match m.source {
            MaskSource::Image { asset, .. } => Some(asset),
            _ => None,
        })
    }

    /// Nodes this node's masks read.
    pub fn mask_layers(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.masks.iter().filter_map(|m| match m.source {
            MaskSource::Layer { node, .. } => Some(node),
            _ => None,
        })
    }
}

/// Limits where a node shows.
///
/// Each mask gives a coverage between 0 and 1 for every point, which is
/// inverted if asked, scaled by `opacity`, and combined with the coverage of
/// the masks before it by `mode`. The stack starts from no coverage, or from
/// full coverage when the first mask subtracts or intersects. The node is
/// then drawn with its alpha multiplied by the result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mask {
    pub source: MaskSource,
    #[serde(default, skip_serializing_if = "is_add")]
    pub mode: MaskMode,
    #[serde(default = "opaque", skip_serializing_if = "is_opaque")]
    pub opacity: Animatable<f32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
    /// Places the mask's box (shapes and images) or its space (gradients) in
    /// the node's space: the content box, with `(0, 0)` at its top-left
    /// corner, or a group's own origin. Layer masks ignore it.
    #[serde(default, skip_serializing_if = "Transform::is_identity")]
    pub transform: Transform,
}

fn is_add(m: &MaskMode) -> bool {
    *m == MaskMode::Add
}

/// Where a mask's coverage comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MaskSource {
    /// Inside the outline covers, outside does not.
    Shape {
        kind: MaskShape,
        /// The shape's box, in canvas units.
        size: Vec2,
        /// Corner radius of a rectangle.
        #[serde(default = "zero", skip_serializing_if = "is_zero")]
        radius: Animatable<f32>,
        /// Width of the soft edge, centred on the outline.
        #[serde(default = "zero", skip_serializing_if = "is_zero")]
        feather: Animatable<f32>,
    },
    /// Full coverage at `from`, fading to none at `to`; or, for a sweep, the
    /// sector given by `to` around `from`.
    Gradient { kind: GradientKind, from: Animatable<Vec2>, to: Animatable<Vec2> },
    /// An image's alpha or brightness. Outside the image nothing is covered.
    Image {
        asset: AssetId,
        /// Display size; the image's own pixel size when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<Vec2>,
        #[serde(default, skip_serializing_if = "is_alpha")]
        channel: MaskChannel,
    },
    /// Another node's alpha or brightness, as it is drawn (a matte). The
    /// node may be hidden: it then only drives masks.
    Layer {
        node: NodeId,
        #[serde(default, skip_serializing_if = "is_alpha")]
        channel: MaskChannel,
    },
}

fn zero() -> Animatable<f32> {
    Animatable::Constant(0.0)
}
fn is_alpha(c: &MaskChannel) -> bool {
    *c == MaskChannel::Alpha
}

fn yes() -> bool {
    true
}
fn is_true(v: &bool) -> bool {
    *v
}
fn is_false(v: &bool) -> bool {
    !*v
}
fn opaque() -> Animatable<f32> {
    Animatable::Constant(1.0)
}
fn is_opaque(v: &Animatable<f32>) -> bool {
    v.is_constant_value(1.0)
}
fn is_normal(v: &BlendMode) -> bool {
    *v == BlendMode::Normal
}

/// Places a node in its parent's space.
///
/// The node's local matrix is `translate(position) * rotate(rotation) *
/// skew(skew) * scale(scale) * translate(-anchor * size)`: the anchor point of
/// the content box sits at `position`, and rotation and scale pivot around
/// it. Groups have no box of their own; their origin sits at `position`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Transform {
    #[serde(skip_serializing_if = "is_zero2")]
    pub position: Animatable<Vec2>,
    /// Normalized point of the content box (0..1); `[0.5, 0.5]` is the centre.
    #[serde(skip_serializing_if = "is_centre")]
    pub anchor: Vec2,
    /// Degrees, clockwise (y points down).
    #[serde(skip_serializing_if = "is_zero")]
    pub rotation: Animatable<f32>,
    #[serde(skip_serializing_if = "is_one2")]
    pub scale: Animatable<Vec2>,
    /// Degrees along x and y.
    #[serde(skip_serializing_if = "is_zero2")]
    pub skew: Animatable<Vec2>,
}

fn is_zero(v: &Animatable<f32>) -> bool {
    v.is_constant_value(0.0)
}
fn is_zero2(v: &Animatable<Vec2>) -> bool {
    v.is_constant_value(Vec2::ZERO)
}
fn is_one2(v: &Animatable<Vec2>) -> bool {
    v.is_constant_value(Vec2::ONE)
}
fn is_centre(v: &Vec2) -> bool {
    *v == Vec2::splat(0.5)
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            position: Animatable::Constant(Vec2::ZERO),
            anchor: Vec2::splat(0.5),
            rotation: Animatable::Constant(0.0),
            scale: Animatable::Constant(Vec2::ONE),
            skew: Animatable::Constant(Vec2::ZERO),
        }
    }
}

impl Transform {
    /// Places the content's top-left corner at `pos`.
    pub fn at_top_left(pos: Vec2) -> Self {
        Self { position: pos.into(), anchor: Vec2::ZERO, ..Default::default() }
    }

    fn is_identity(&self) -> bool {
        *self == Self::default()
    }
}

/// What a node draws.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Content {
    /// Holds other nodes. Its opacity and blend mode apply to the children
    /// as one flattened layer.
    Group {
        /// Back to front.
        #[serde(default)]
        children: Vec<NodeId>,
    },
    /// A filled rectangle.
    Solid { size: Vec2, color: Animatable<Color> },
    /// A still image.
    Image {
        asset: AssetId,
        /// Display size in canvas units; the image's own pixel size when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<Vec2>,
        /// Part of the image to show, in source pixels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crop: Option<RectF>,
    },
    /// An animated GIF, APNG or WebP.
    AnimatedImage {
        asset: AssetId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<Vec2>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crop: Option<RectF>,
        /// Playback speed; 1 is the file's own timing.
        #[serde(default = "one", skip_serializing_if = "is_one")]
        speed: f32,
    },
    /// A video file (hardware decoded, looping, no sound). Every node and
    /// every monitor that shows the same file shows the same frame.
    Video {
        asset: AssetId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<Vec2>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crop: Option<RectF>,
    },
    /// Lines of text. The box is `width` wide (or as wide as the longest
    /// line) and as tall as the lines.
    Text {
        text: String,
        /// An installed family, `sans-serif`, `serif` or `monospace`; with
        /// `font`, a family in that file.
        #[serde(default = "sans_serif", skip_serializing_if = "is_sans_serif")]
        family: String,
        /// A font file in the scene's folder (`.ttf`, `.otf`, `.ttc`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font: Option<AssetId>,
        /// 100 (thin) to 900 (black); 400 regular, 700 bold.
        #[serde(default = "regular", skip_serializing_if = "is_regular")]
        weight: u16,
        #[serde(default, skip_serializing_if = "is_false")]
        italic: bool,
        /// Font size in canvas units.
        size: f32,
        #[serde(default = "white")]
        color: Animatable<Color>,
        #[serde(default, skip_serializing_if = "is_left")]
        align: TextAlign,
        /// Lines wrap at this width (canvas units); without it they break
        /// only at newlines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        /// Distance between baselines as a multiple of `size`.
        #[serde(default = "line_height", skip_serializing_if = "is_line_height")]
        line_height: f32,
    },
}

/// How lines line up in a text box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

fn sans_serif() -> String {
    "sans-serif".into()
}
fn is_sans_serif(v: &String) -> bool {
    v == "sans-serif"
}
fn regular() -> u16 {
    400
}
fn is_regular(v: &u16) -> bool {
    *v == 400
}
fn white() -> Animatable<Color> {
    Animatable::Constant(Color::WHITE)
}
fn is_left(v: &TextAlign) -> bool {
    *v == TextAlign::Left
}
fn line_height() -> f32 {
    1.2
}
fn is_line_height(v: &f32) -> bool {
    *v == 1.2
}

/// File extensions of font assets.
pub const FONT_EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

fn one() -> f32 {
    1.0
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
}

impl Content {
    pub fn children(&self) -> &[NodeId] {
        match self {
            Content::Group { children } => children,
            _ => &[],
        }
    }

    /// The picture or video this content shows.
    pub fn asset(&self) -> Option<AssetId> {
        match self {
            Content::Image { asset, .. } | Content::AnimatedImage { asset, .. } | Content::Video { asset, .. } => Some(*asset),
            _ => None,
        }
    }

    /// The font file this content uses.
    pub fn font(&self) -> Option<AssetId> {
        match self {
            Content::Text { font, .. } => *font,
            _ => None,
        }
    }
}

impl SceneDocument {
    /// An empty scene.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            name: String::new(),
            canvas: Canvas { width, height, background: Color::BLACK },
            assets: Vec::new(),
            sources: Vec::new(),
            root: Vec::new(),
            nodes: Vec::new(),
        }
    }

    /// Parses `scene.json` text, upgrading older format versions first, and
    /// validates the result.
    pub fn from_json(text: &str) -> Result<Self, SceneError> {
        let mut value: serde_json::Value = serde_json::from_str(text)?;
        crate::migrate::upgrade(&mut value)?;
        let doc: SceneDocument = serde_json::from_value(value)?;
        doc.validate()?;
        Ok(doc)
    }

    /// Pretty JSON, stable field order, for saving and diffing.
    pub fn to_json(&self) -> String {
        // Serializing plain data into a String cannot fail.
        serde_json::to_string_pretty(self).expect("scene serializes")
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn asset(&self, id: AssetId) -> Option<&Asset> {
        self.assets.iter().find(|a| a.id == id)
    }

    /// The smallest id not used by any node.
    pub fn next_node_id(&self) -> NodeId {
        NodeId(self.nodes.iter().map(|n| n.id.0 + 1).max().unwrap_or(1))
    }

    /// The list that holds `id`: the root list or its group's children,
    /// with the group's id (`None` for the root).
    pub fn parent_of(&self, id: NodeId) -> Option<Option<NodeId>> {
        if self.root.contains(&id) {
            return Some(None);
        }
        self.nodes.iter().find(|n| n.content.children().contains(&id)).map(|n| Some(n.id))
    }

    /// Checks everything the types cannot: ids, references, the tree shape,
    /// and value ranges.
    pub fn validate(&self) -> Result<(), SceneError> {
        let invalid = |msg: String| Err(SceneError::Invalid(msg));
        if self.format_version != FORMAT_VERSION {
            return invalid(format!("format_version {} after upgrade, expected {FORMAT_VERSION}", self.format_version));
        }
        let c = &self.canvas;
        if c.width == 0 || c.height == 0 || c.width > MAX_CANVAS_SIDE || c.height > MAX_CANVAS_SIDE {
            return invalid(format!("canvas size {}x{} must be between 1 and {MAX_CANVAS_SIDE}", c.width, c.height));
        }

        let mut assets = HashSet::new();
        for a in &self.assets {
            if !assets.insert(a.id) {
                return invalid(format!("{} is defined twice", a.id));
            }
            check_asset_path(&a.path).map_err(|why| SceneError::Invalid(format!("{} path {:?}: {why}", a.id, a.path)))?;
        }

        let mut nodes: HashMap<NodeId, &Node> = HashMap::with_capacity(self.nodes.len());
        for n in &self.nodes {
            if nodes.insert(n.id, n).is_some() {
                return invalid(format!("{} is defined twice", n.id));
            }
        }

        // Every node must be listed exactly once, under the root or one group,
        // and be reachable from the root. With unique parents, reachability
        // also rules out cycles.
        let mut parent_seen = HashSet::with_capacity(self.nodes.len());
        let lists = std::iter::once(&self.root[..]).chain(self.nodes.iter().map(|n| n.content.children()));
        for list in lists {
            for id in list {
                if !nodes.contains_key(id) {
                    return invalid(format!("{id} is listed but not defined"));
                }
                if !parent_seen.insert(*id) {
                    return invalid(format!("{id} is listed more than once"));
                }
            }
        }
        let mut reached = HashSet::with_capacity(self.nodes.len());
        let mut stack: Vec<NodeId> = self.root.clone();
        while let Some(id) = stack.pop() {
            if reached.insert(id) {
                stack.extend_from_slice(nodes[&id].content.children());
            }
        }
        if let Some(n) = self.nodes.iter().find(|n| !reached.contains(&n.id)) {
            return invalid(format!("{} is not reachable from the root (a loop of groups, or not listed anywhere)", n.id));
        }

        for n in &self.nodes {
            validate_node(n, &assets, &nodes).map_err(|why| SceneError::Invalid(format!("{}: {why}", n.id)))?;
        }
        self.check_clips()?;
        self.check_mask_cycles(&nodes)?;
        self.check_data()?;
        // A file is either a video or a picture: they are decoded differently.
        let videos: HashSet<AssetId> =
            self.nodes.iter().filter_map(|n| matches!(n.content, Content::Video { .. }).then(|| n.content.asset()).flatten()).collect();
        let shows_as_picture = |n: &Node, a: AssetId| {
            (n.content.asset() == Some(a) && !matches!(n.content, Content::Video { .. })) || n.mask_images().any(|m| m == a)
        };
        if let Some(n) = self.nodes.iter().find(|n| videos.iter().any(|v| shows_as_picture(n, *v))) {
            return invalid(format!("{} shows a video asset as an image", n.id));
        }
        // Fonts are font files, and nothing shows them as pictures.
        let is_font = |id: AssetId| {
            self.assets.iter().find(|a| a.id == id).is_some_and(|a| {
                let ext = a.path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
                FONT_EXTENSIONS.contains(&ext.as_str())
            })
        };
        for n in &self.nodes {
            if let Some(f) = n.content.font()
                && !is_font(f)
            {
                return invalid(format!("{}: {f} is not a font file (.ttf, .otf, .ttc)", n.id));
            }
            if let Some(a) = n.content.asset().into_iter().chain(n.mask_images()).find(|a| is_font(*a)) {
                return invalid(format!("{} shows the font {a} as an image", n.id));
            }
        }
        Ok(())
    }
}

impl SceneDocument {
    /// Checks the declared sources, the templates in text and the bindings.
    fn check_data(&self) -> Result<(), SceneError> {
        let mut names = HashSet::new();
        for s in &self.sources {
            if !names.insert(s.name.as_str()) {
                return Err(SceneError::Invalid(format!("source {:?} is declared twice", s.name)));
            }
            s.validate().map_err(|why| SceneError::Invalid(format!("source {:?}: {why}", s.name)))?;
        }
        for n in &self.nodes {
            let fail = |why: String| Err(SceneError::Invalid(format!("{}: {why}", n.id)));
            if let Content::Text { text, .. } = &n.content {
                let template = match Template::parse(text) {
                    Ok(t) => t,
                    Err(why) => return fail(format!("text: {why}")),
                };
                for r in template.references() {
                    if let Err(why) = bind::check_reference(&self.sources, r) {
                        return fail(format!("text: {why}"));
                    }
                }
            }
            for (i, b) in n.bindings.iter().enumerate() {
                if let Err(why) = self.check_binding(n, b) {
                    return fail(format!("binding {i} ({:?}): {why}", b.source));
                }
            }
        }
        Ok(())
    }

    fn check_binding(&self, n: &Node, b: &Binding) -> Result<(), String> {
        let reference = b.reference()?;
        match bind::check_reference(&self.sources, &reference)? {
            Some(field) if field.text => return Err(format!("{} is text, not a number", b.source)),
            Some(_) => {}
            None => return Err("a formatted time is text, not a number".into()),
        }
        if let Some(m) = &b.map
            && !m.is_valid()
        {
            return Err("map needs finite numbers and two different `from` values".into());
        }
        match (b.target.is_mask(), b.mask) {
            (false, Some(_)) => return Err(format!("{:?} is a node property and takes no `mask`", b.target)),
            (true, None) => return Err(format!("{:?} needs `mask`, the index of the mask it drives", b.target)),
            _ => {}
        }
        if let Some(i) = b.mask {
            let Some(mask) = n.masks.get(i) else { return Err(format!("the node has no mask {i}")) };
            let sweep = matches!(mask.source, MaskSource::Gradient { kind: GradientKind::Sweep, .. });
            if b.target == Target::Sweep && !sweep {
                return Err(format!("mask {i} is not a sweep gradient"));
            }
        }
        let driven = n.bindings.iter().filter(|o| o.target == b.target && o.mask == b.mask).count();
        if driven > 1 {
            return Err(format!("{:?} is driven by more than one binding", b.target));
        }
        Ok(())
    }

    /// The source a reference names: a declared one, or the built-in default
    /// of the provider of that name.
    pub fn source(&self, name: &str) -> Option<SourceDecl> {
        self.sources.iter().find(|s| s.name == name).cloned().or_else(|| Provider::from_name(name).map(SourceDecl::default_for))
    }

    /// The base a clipped node in `list` at `index` clips to: the nearest
    /// node below it that is not clipped itself.
    pub fn clip_base(&self, list: &[NodeId], index: usize) -> Option<NodeId> {
        list[..index].iter().rev().copied().find(|id| self.node(*id).is_some_and(|n| !n.clip))
    }

    fn check_clips(&self) -> Result<(), SceneError> {
        let lists = std::iter::once(&self.root[..]).chain(self.nodes.iter().map(|n| n.content.children()));
        for list in lists {
            for (i, id) in list.iter().enumerate() {
                if self.node(*id).is_some_and(|n| n.clip) && self.clip_base(list, i).is_none() {
                    return Err(SceneError::Invalid(format!("{id} is a clipping mask but has no layer below it to clip to")));
                }
            }
        }
        Ok(())
    }

    /// Drawing a node needs its children, the nodes its masks read and the
    /// base it clips to. Those needs must not loop back to the node.
    fn check_mask_cycles(&self, nodes: &HashMap<NodeId, &Node>) -> Result<(), SceneError> {
        let mut needs: HashMap<NodeId, Vec<NodeId>> = HashMap::with_capacity(nodes.len());
        let lists = std::iter::once(&self.root[..]).chain(self.nodes.iter().map(|n| n.content.children()));
        for list in lists {
            for (i, id) in list.iter().enumerate() {
                let n = nodes[id];
                let e = needs.entry(*id).or_default();
                e.extend_from_slice(n.content.children());
                e.extend(n.mask_layers());
                if n.clip
                    && let Some(base) = self.clip_base(list, i)
                {
                    e.push(base);
                }
            }
        }
        // Depth-first search; a node met again while on the stack closes a loop.
        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            Active,
            Done,
        }
        let mut marks: HashMap<NodeId, Mark> = HashMap::with_capacity(nodes.len());
        for start in self.nodes.iter().map(|n| n.id) {
            if marks.contains_key(&start) {
                continue;
            }
            let mut stack = vec![(start, 0usize)];
            marks.insert(start, Mark::Active);
            while let Some((id, next)) = stack.last_mut() {
                let deps = needs.get(id).map(Vec::as_slice).unwrap_or_default();
                if let Some(&dep) = deps.get(*next) {
                    *next += 1;
                    match marks.get(&dep) {
                        Some(Mark::Active) => {
                            return Err(SceneError::Invalid(format!("{dep} is masked by itself (a loop of layer or clipping masks)")));
                        }
                        Some(Mark::Done) => {}
                        None => {
                            marks.insert(dep, Mark::Active);
                            stack.push((dep, 0));
                        }
                    }
                } else {
                    marks.insert(*id, Mark::Done);
                    stack.pop();
                }
            }
        }
        Ok(())
    }
}

fn check_asset_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("is empty");
    }
    if path.contains('\\') {
        return Err("must use / as separator");
    }
    if path.starts_with('/') || path.contains(':') {
        return Err("must be relative to the scene folder");
    }
    if path.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err("must not contain empty, . or .. parts");
    }
    Ok(())
}

fn validate_node(n: &Node, assets: &HashSet<AssetId>, nodes: &HashMap<NodeId, &Node>) -> Result<(), String> {
    let positive = |v: Vec2, what: &str| {
        if v.is_finite() && v.x > 0.0 && v.y > 0.0 { Ok(()) } else { Err(format!("{what} must be positive, got {v}")) }
    };
    let crop_ok = |crop: &Option<RectF>| match crop {
        Some(r) if !(r.x >= 0.0 && r.y >= 0.0 && r.width > 0.0 && r.height > 0.0 && r.width.is_finite() && r.height.is_finite()) => {
            Err(format!("crop {r:?} must have a positive size inside the image"))
        }
        _ => Ok(()),
    };
    if !n.transform.anchor.is_finite() {
        return Err("anchor must be finite".into());
    }
    match &n.content {
        Content::Group { .. } => {}
        Content::Solid { size, .. } => positive(*size, "size")?,
        Content::Image { asset, size, crop } | Content::AnimatedImage { asset, size, crop, .. } | Content::Video { asset, size, crop } => {
            if !assets.contains(asset) {
                return Err(format!("uses {asset}, which is not defined"));
            }
            if let Some(s) = size {
                positive(*s, "size")?;
            }
            crop_ok(crop)?;
        }
        Content::Text { font, weight, size, width, line_height, .. } => {
            if let Some(f) = font
                && !assets.contains(f)
            {
                return Err(format!("uses {f}, which is not defined"));
            }
            if !(size.is_finite() && *size > 0.0) {
                return Err(format!("text size must be positive, got {size}"));
            }
            if !(1..=1000).contains(weight) {
                return Err(format!("font weight must be 1 to 1000, got {weight}"));
            }
            if let Some(w) = width
                && !(w.is_finite() && *w > 0.0)
            {
                return Err(format!("text width must be positive, got {w}"));
            }
            if !(line_height.is_finite() && *line_height > 0.0) {
                return Err(format!("line height must be positive, got {line_height}"));
            }
        }
    }
    if let Content::AnimatedImage { speed, .. } = n.content
        && !(speed.is_finite() && speed > 0.0)
    {
        return Err(format!("speed must be positive, got {speed}"));
    }
    let not_negative = |v: &Animatable<f32>, what: &str| {
        if v.max_by(|x| if x.is_finite() { -x } else { f32::INFINITY }) <= 0.0 {
            Ok(())
        } else {
            Err(format!("mask {what} must not be negative"))
        }
    };
    for m in &n.masks {
        if !m.transform.anchor.is_finite() {
            return Err("mask anchor must be finite".into());
        }
        match &m.source {
            MaskSource::Shape { size, radius, feather, .. } => {
                positive(*size, "mask size")?;
                not_negative(radius, "radius")?;
                not_negative(feather, "feather")?;
            }
            MaskSource::Gradient { .. } => {}
            MaskSource::Image { asset, size, .. } => {
                if !assets.contains(asset) {
                    return Err(format!("a mask uses {asset}, which is not defined"));
                }
                if let Some(s) = size {
                    positive(*s, "mask size")?;
                }
            }
            MaskSource::Layer { node, .. } => {
                if !nodes.contains_key(node) {
                    return Err(format!("a mask reads {node}, which is not defined"));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use walrus_core::{Easing, Keyframe, Repeat, Track};

    pub(crate) fn sample() -> SceneDocument {
        let mut doc = SceneDocument::new(1920, 1080);
        doc.assets.push(Asset { id: AssetId(1), path: "assets/sky.jpg".into() });
        doc.root = vec![NodeId(1), NodeId(2)];
        doc.nodes = vec![
            Node {
                id: NodeId(1),
                name: "Sky".into(),
                enabled: true,
                visible: true,
                locked: true,
                transform: Transform::at_top_left(Vec2::ZERO),
                opacity: 1.0.into(),
                blend: BlendMode::Normal,
                content: Content::Image { asset: AssetId(1), size: Some(Vec2::new(1920.0, 1080.0)), crop: None },
                bindings: Vec::new(),
                masks: Vec::new(),
                clip: false,
            },
            Node {
                id: NodeId(2),
                name: "Badge".into(),
                enabled: true,
                visible: true,
                locked: false,
                transform: Transform { position: Vec2::new(960.0, 540.0).into(), ..Default::default() },
                opacity: Animatable::Keyframes(
                    Track::new(
                        vec![
                            Keyframe { time: 0.0, value: 0.0, easing: Easing::EaseInOut },
                            Keyframe { time: 2.0, value: 1.0, easing: Easing::Linear },
                        ],
                        Repeat::PingPong,
                    )
                    .unwrap(),
                ),
                blend: BlendMode::Screen,
                content: Content::Group { children: vec![NodeId(3)] },
                bindings: Vec::new(),
                masks: Vec::new(),
                clip: false,
            },
            Node {
                id: NodeId(3),
                name: String::new(),
                enabled: true,
                visible: true,
                locked: false,
                transform: Transform::default(),
                opacity: 1.0.into(),
                blend: BlendMode::Normal,
                content: Content::Solid { size: Vec2::new(200.0, 100.0), color: Color::parse_hex("#ff8800").unwrap().into() },
                bindings: Vec::new(),
                masks: Vec::new(),
                clip: false,
            },
        ];
        doc
    }

    #[test]
    fn json_round_trip_is_lossless_and_compact() {
        let doc = sample();
        doc.validate().unwrap();
        let text = doc.to_json();
        assert_eq!(SceneDocument::from_json(&text).unwrap(), doc);
        // Defaults are left out of the file.
        assert!(!text.contains("\"enabled\""));
        assert!(!text.contains("\"skew\""));
        assert!(text.contains("\"locked\": true"));
    }

    #[test]
    fn unknown_fields_and_bad_values_are_reported() {
        let text = sample().to_json().replace("\"name\": \"Sky\"", "\"nmae\": \"Sky\"");
        assert!(SceneDocument::from_json(&text).unwrap_err().to_string().contains("nmae"));

        let mut doc = sample();
        doc.canvas.width = 0;
        assert!(doc.validate().is_err());
    }

    #[test]
    fn tree_shape_is_checked() {
        let mut doc = sample();
        doc.root.push(NodeId(3)); // listed twice
        assert!(doc.validate().unwrap_err().to_string().contains("more than once"));

        let mut doc = sample();
        doc.root.push(NodeId(9));
        assert!(doc.validate().unwrap_err().to_string().contains("not defined"));

        // A group that contains itself is unreachable from the root.
        let mut doc = sample();
        doc.root.retain(|id| *id != NodeId(2));
        doc.node_mut(NodeId(3)).unwrap().content = Content::Group { children: vec![NodeId(2)] };
        assert!(doc.validate().unwrap_err().to_string().contains("not reachable"));
    }

    #[test]
    fn asset_paths_stay_inside_the_package() {
        for bad in ["", "/abs.png", "C:/x.png", "a/../../x.png", "a\\b.png", "./a.png", "a//b.png"] {
            assert!(check_asset_path(bad).is_err(), "accepted {bad:?}");
        }
        assert!(check_asset_path("assets/sky.jpg").is_ok());
        let mut doc = sample();
        doc.assets[0].path = "../secret.png".into();
        assert!(doc.validate().is_err());
    }

    #[test]
    fn helpers() {
        let doc = sample();
        assert_eq!(doc.next_node_id(), NodeId(4));
        assert_eq!(doc.parent_of(NodeId(3)), Some(Some(NodeId(2))));
        assert_eq!(doc.parent_of(NodeId(1)), Some(None));
        assert_eq!(doc.parent_of(NodeId(9)), None);
    }

    /// A 100x100 scene with `a.png` (asset 1) and `v.mp4` (asset 2) from
    /// JSON fragments, validated.
    pub(crate) fn from_nodes(root: &str, nodes: &str) -> Result<SceneDocument, SceneError> {
        SceneDocument::from_json(&format!(
            r#"{{ "format_version": 1, "canvas": {{ "width": 100, "height": 100 }},
                 "assets": [{{ "id": 1, "path": "a.png" }}, {{ "id": 2, "path": "v.mp4" }}],
                 "root": {root}, "nodes": [{nodes}] }}"#
        ))
    }

    const BOX: &str = r##""content": { "type": "solid", "size": [10, 10], "color": "#ffffff" }"##;

    fn error(root: &str, nodes: &str) -> String {
        from_nodes(root, nodes).unwrap_err().to_string()
    }

    #[test]
    fn masks_round_trip() {
        let doc = from_nodes(
            "[1, 2, 3]",
            &format!(
                r#"{{ "id": 1, {BOX}, "masks": [
                     {{ "source": {{ "shape": {{ "kind": "ellipse", "size": [10, 5], "feather": 2 }} }}, "mode": "subtract", "invert": true }},
                     {{ "source": {{ "gradient": {{ "kind": "radial", "from": [0, 0], "to": [5, 0] }} }}, "opacity": 0.5 }},
                     {{ "source": {{ "image": {{ "asset": 1, "channel": "luminance" }} }}, "transform": {{ "rotation": 10 }} }},
                     {{ "source": {{ "layer": {{ "node": 3 }} }}, "mode": "intersect" }} ] }},
                   {{ "id": 2, "clip": true, {BOX} }},
                   {{ "id": 3, "visible": false, {BOX} }}"#
            ),
        )
        .unwrap();
        let text = doc.to_json();
        assert_eq!(SceneDocument::from_json(&text).unwrap(), doc);
        assert!(!text.contains("\"radius\"") && !text.contains("\"channel\": \"alpha\""), "defaults are left out");
        let n = doc.node(NodeId(1)).unwrap();
        assert_eq!(n.mask_images().collect::<Vec<_>>(), vec![AssetId(1)]);
        assert_eq!(n.mask_layers().collect::<Vec<_>>(), vec![NodeId(3)]);
        assert_eq!(doc.clip_base(&doc.root, 1), Some(NodeId(1)));
    }

    #[test]
    fn mask_references_and_values_are_checked() {
        let mask = |source: &str| format!(r#"{{ "id": 1, {BOX}, "masks": [{{ "source": {source} }}] }}"#);
        assert!(error("[1]", &mask(r#"{ "layer": { "node": 9 } }"#)).contains("not defined"));
        assert!(error("[1]", &mask(r#"{ "image": { "asset": 7 } }"#)).contains("not defined"));
        assert!(error("[1]", &mask(r#"{ "shape": { "kind": "rectangle", "size": [0, 5] } }"#)).contains("positive"));
        assert!(error("[1]", &mask(r#"{ "shape": { "kind": "ellipse", "size": [5, 5], "feather": -1 } }"#)).contains("negative"));
        let video = r#"{ "id": 5, "content": { "type": "video", "asset": 2 } }"#;
        assert!(error("[1, 5]", &format!("{}, {video}", mask(r#"{ "image": { "asset": 2 } }"#))).contains("video"));
        let typo = r#"{ "shape": { "kind": "ellipse", "size": [5, 5], "fether": 1 } }"#;
        assert!(error("[1]", &mask(typo)).contains("fether"));
    }

    #[test]
    fn clips_need_a_layer_below() {
        assert!(error("[1, 2]", &format!(r#"{{ "id": 1, "clip": true, {BOX} }}, {{ "id": 2, {BOX} }}"#)).contains("no layer below"));
        // Several clipped layers share the base below them.
        let doc = from_nodes(
            "[1, 2, 3]",
            &format!(r#"{{ "id": 1, {BOX} }}, {{ "id": 2, "clip": true, {BOX} }}, {{ "id": 3, "clip": true, {BOX} }}"#),
        )
        .unwrap();
        assert_eq!(doc.clip_base(&doc.root, 2), Some(NodeId(1)));
    }

    #[test]
    fn mask_loops_are_rejected() {
        let layer = |node: u32| format!(r#""masks": [{{ "source": {{ "layer": {{ "node": {node} }} }} }}]"#);
        // Masked by itself.
        assert!(error("[1]", &format!(r#"{{ "id": 1, {BOX}, {} }}"#, layer(1))).contains("loop"));
        // A child masked by its own group.
        let nested = format!(r#"{{ "id": 1, "content": {{ "type": "group", "children": [2] }} }}, {{ "id": 2, {BOX}, {} }}"#, layer(1));
        assert!(error("[1]", &nested).contains("loop"));
        // Two nodes masking each other.
        let mutual = format!(r#"{{ "id": 1, {BOX}, {} }}, {{ "id": 2, {BOX}, {} }}"#, layer(2), layer(1));
        assert!(error("[1, 2]", &mutual).contains("loop"));
        // A clip base masked by the layer clipped to it.
        let clipped = format!(r#"{{ "id": 1, {BOX}, {} }}, {{ "id": 2, "clip": true, {BOX} }}"#, layer(2));
        assert!(error("[1, 2]", &clipped).contains("loop"));
        // A group masked by one of its children is fine: the child does not need the group.
        let fine = format!(r#"{{ "id": 1, "content": {{ "type": "group", "children": [2] }}, {} }}, {{ "id": 2, {BOX} }}"#, layer(2));
        from_nodes("[1]", &fine).unwrap();
    }

    /// A scene with a font asset (3) besides the picture (1) and video (2).
    pub(crate) fn with_font(root: &str, nodes: &str) -> Result<SceneDocument, SceneError> {
        SceneDocument::from_json(&format!(
            r#"{{ "format_version": 1, "canvas": {{ "width": 100, "height": 100 }},
                 "assets": [{{ "id": 1, "path": "a.png" }}, {{ "id": 2, "path": "v.mp4" }}, {{ "id": 3, "path": "fonts/Title.OTF" }}],
                 "root": {root}, "nodes": [{nodes}] }}"#
        ))
    }

    #[test]
    fn text_round_trips_with_defaults_left_out() {
        let doc = with_font("[1]", r#"{ "id": 1, "content": { "type": "text", "text": "Hi", "font": 3, "family": "Title", "size": 32, "align": "center", "width": 80 } }"#)
            .unwrap();
        let json = doc.to_json();
        assert_eq!(SceneDocument::from_json(&json).unwrap(), doc);
        for default in ["\"weight\"", "\"italic\"", "\"line_height\""] {
            assert!(!json.contains(default), "{default} is left out: {json}");
        }
        // The colour is always written, so it is easy to find and change by hand.
        assert!(json.contains("\"color\""));
        let n = doc.node(NodeId(1)).unwrap();
        assert_eq!(n.content.font(), Some(AssetId(3)));
        assert_eq!(n.assets().collect::<Vec<_>>(), vec![AssetId(3)]);
        let Content::Text { family, weight, color, line_height, .. } = &n.content else { panic!() };
        assert_eq!((family.as_str(), *weight, *line_height), ("Title", 400, 1.2));
        assert_eq!(*color, Color::WHITE.into());
        // Without a family, the system's sans-serif face is used.
        let plain = from_nodes("[1]", r#"{ "id": 1, "content": { "type": "text", "text": "Hi", "size": 10 } }"#).unwrap();
        assert!(matches!(&plain.node(NodeId(1)).unwrap().content, Content::Text { family, .. } if family == "sans-serif"));
    }

    #[test]
    fn text_values_and_fonts_are_checked() {
        let text = |extra: &str| format!(r#"{{ "id": 1, "content": {{ "type": "text", "text": "Hi"{extra} }} }}"#);
        let error = |nodes: &str| with_font("[1]", nodes).unwrap_err().to_string();
        assert!(error(&text(r#", "size": 0"#)).contains("text size"));
        assert!(error(&text(r#", "size": 10, "weight": 0"#)).contains("weight"));
        assert!(error(&text(r#", "size": 10, "weight": 1001"#)).contains("weight"));
        assert!(error(&text(r#", "size": 10, "width": -5"#)).contains("width"));
        assert!(error(&text(r#", "size": 10, "line_height": 0"#)).contains("line height"));
        assert!(error(&text(r#", "size": 10, "font": 9"#)).contains("not defined"));
        assert!(error(&text(r#", "size": 10, "font": 1"#)).contains("not a font file"));
        // A font is not a picture.
        assert!(error(r#"{ "id": 1, "content": { "type": "image", "asset": 3 } }"#).contains("shows the font"));
        let mask = r##"{ "id": 1, "content": { "type": "solid", "size": [5, 5], "color": "#ffffff" }, "masks": [{ "source": { "image": { "asset": 3 } } }] }"##;
        assert!(error(mask).contains("shows the font"));
        with_font("[1]", &text(r#", "size": 10, "font": 3, "weight": 700, "italic": true"#)).unwrap();
    }


    fn with_sources(sources: &str, root: &str, nodes: &str) -> Result<SceneDocument, SceneError> {
        SceneDocument::from_json(&format!(
            r#"{{ "format_version": 1, "canvas": {{ "width": 100, "height": 100 }},
                 "sources": {sources}, "root": {root}, "nodes": [{nodes}] }}"#
        ))
    }

    const TOKYO: &str = r#"[{ "name": "tokyo", "provider": "time", "zone": "Asia/Tokyo" }]"#;

    #[test]
    fn sources_templates_and_bindings_round_trip() {
        let doc = with_sources(
            TOKYO,
            "[1, 2]",
            r##"{ "id": 1, "content": { "type": "text", "text": "{tokyo:%H:%M} {cpu.total:.0}% {{x}}", "size": 20 } },
               { "id": 2, "bindings": [
                    { "target": "rotation", "source": "tokyo.minute_f", "map": { "from": [0, 60], "to": [0, 360], "clamp": false } },
                    { "target": "sweep", "mask": 0, "source": "cpu.total", "map": { "from": [0, 100], "to": [0, 360] } }
                 ],
                 "content": { "type": "solid", "size": [10, 10], "color": "#ffffff" },
                 "masks": [{ "source": { "gradient": { "kind": "sweep", "from": [5, 5], "to": [0, 90] } } }] }"##,
        )
        .unwrap();
        assert_eq!(doc.sources.len(), 1);
        assert_eq!(doc.node(NodeId(2)).unwrap().bindings.len(), 2);
        assert_eq!(SceneDocument::from_json(&doc.to_json()).unwrap(), doc);
        // A document without data does not mention it.
        let plain = from_nodes("[1]", &format!(r#"{{ "id": 1, {BOX} }}"#)).unwrap().to_json();
        assert!(!plain.contains("sources") && !plain.contains("bindings"), "{plain}");
        assert_eq!(doc.source("tokyo").unwrap().zone.as_deref(), Some("Asia/Tokyo"));
        assert_eq!(doc.source("cpu").unwrap().provider, Provider::Cpu);
        assert!(doc.source("paris").is_none());
    }

    #[test]
    fn data_mistakes_are_reported_where_they_are() {
        let text = |t: &str| {
            with_sources("[]", "[1]", &format!(r#"{{ "id": 1, "content": {{ "type": "text", "text": "{t}", "size": 20 }} }}"#))
                .unwrap_err()
                .to_string()
        };
        assert!(text("{cpu.nope}").contains("no field"), "{}", text("{cpu.nope}"));
        assert!(text("{paris.hour}").contains("not a source"));
        assert!(text("{cpu.total").contains("closing"));
        assert!(text("{time:%Q}").contains("not supported"));

        let binding = |b: &str, masks: &str| {
            with_sources(
                TOKYO,
                "[1]",
                &format!(r#"{{ "id": 1, {BOX}, "bindings": [{b}], "masks": [{masks}] }}"#),
            )
            .unwrap_err()
            .to_string()
        };
        let sweep = r#"{ "source": { "gradient": { "kind": "sweep", "from": [5, 5], "to": [0, 90] } } }"#;
        assert!(binding(r#"{ "target": "opacity", "source": "time.weekday_name" }"#, "").contains("text"));
        assert!(binding(r#"{ "target": "opacity", "source": "cpu" }"#, "").contains("source.field"));
        assert!(binding(r#"{ "target": "opacity", "mask": 0, "source": "cpu.total" }"#, sweep).contains("takes no"));
        assert!(binding(r#"{ "target": "sweep", "source": "cpu.total" }"#, sweep).contains("needs `mask`"));
        assert!(binding(r#"{ "target": "sweep", "mask": 3, "source": "cpu.total" }"#, sweep).contains("no mask 3"));
        let linear = r#"{ "source": { "gradient": { "kind": "linear", "from": [0, 0], "to": [5, 0] } } }"#;
        assert!(binding(r#"{ "target": "sweep", "mask": 0, "source": "cpu.total" }"#, linear).contains("not a sweep"));
        assert!(
            binding(r#"{ "target": "opacity", "source": "cpu.total", "map": { "from": [1, 1], "to": [0, 1] } }"#, "").contains("different")
        );
        let twice = r#"{ "target": "rotation", "source": "cpu.total" }, { "target": "rotation", "source": "ram.percent" }"#;
        assert!(binding(twice, "").contains("more than one"));

        let sources = |s: &str| with_sources(s, "[]", "").unwrap_err().to_string();
        assert!(sources(r#"[{ "name": "a", "provider": "time" }, { "name": "a", "provider": "cpu" }]"#).contains("twice"));
        assert!(sources(r#"[{ "name": "a b", "provider": "time" }]"#).contains("letters"));
        assert!(sources(r#"[{ "name": "home", "provider": "weather" }]"#).contains("city"));
        assert!(sources(r#"[{ "name": "a", "provider": "time", "bogus": 1 }]"#).contains("unknown field"));
    }

    #[test]
    fn braces_in_plain_text_must_be_doubled() {
        let doc = with_sources("[]", "[1]", r#"{ "id": 1, "content": { "type": "text", "text": "a {{b}} c", "size": 20 } }"#).unwrap();
        assert!(doc.validate().is_ok());
        assert!(with_sources("[]", "[1]", r#"{ "id": 1, "content": { "type": "text", "text": "a {b} c", "size": 20 } }"#).is_err());
    }
}
