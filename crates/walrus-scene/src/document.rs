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
use crate::snapshot::BlendMode;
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
}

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

    pub fn asset(&self) -> Option<AssetId> {
        match self {
            Content::Image { asset, .. } | Content::AnimatedImage { asset, .. } | Content::Video { asset, .. } => Some(*asset),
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
            validate_node(n, &assets).map_err(|why| SceneError::Invalid(format!("{}: {why}", n.id)))?;
        }
        // A file is either a video or a picture: they are decoded differently.
        let videos: HashSet<AssetId> =
            self.nodes.iter().filter_map(|n| matches!(n.content, Content::Video { .. }).then(|| n.content.asset()).flatten()).collect();
        if let Some(n) = self
            .nodes
            .iter()
            .find(|n| !matches!(n.content, Content::Video { .. }) && n.content.asset().is_some_and(|a| videos.contains(&a)))
        {
            return invalid(format!("{} shows a video asset as an image", n.id));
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

fn validate_node(n: &Node, assets: &HashSet<AssetId>) -> Result<(), String> {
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
    }
    if let Content::AnimatedImage { speed, .. } = n.content
        && !(speed.is_finite() && speed > 0.0)
    {
        return Err(format!("speed must be positive, got {speed}"));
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
}
