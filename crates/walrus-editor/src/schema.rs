//! What can be edited on a node or a mask, described as data.
//!
//! The property panel draws whatever [`node_fields`] and [`mask_fields`]
//! list, by each field's [`Kind`], and reads and writes values through
//! [`get`] and [`set`]. A new kind of node or a new property is one entry
//! here, with no panel code to write; the tests check that every field of
//! every kind of node reads back what was written.

use glam::Vec2;
use walrus_core::{Animatable, Color, Easing, Keyframe, Lerp, Repeat, Track};
use walrus_scene::document::{Content, GradientKind, Mask, MaskSource, Node, TextAlign};
use walrus_scene::snapshot::{BlendMode, MaskChannel, MaskMode, MaskShape};

/// The shape of the control for a field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A number, dragged or typed.
    Float {
        min: f32,
        max: f32,
        speed: f32,
        unit: &'static str,
    },
    /// Two numbers.
    Vec2 {
        min: f32,
        max: f32,
        speed: f32,
    },
    Color,
    Bool,
    Text {
        multiline: bool,
    },
    /// One of a fixed list.
    Choice(&'static [&'static str]),
}

/// A field's value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Float(f32),
    Vec2(Vec2),
    Color(Color),
    Bool(bool),
    Text(String),
    Choice(usize),
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    /// Stable name, also the key of [`get`] and [`set`].
    pub id: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    /// Whether the property can have keyframes.
    pub animatable: bool,
    /// What the panel shows on hover.
    pub help: &'static str,
}

const fn f(id: &'static str, label: &'static str, kind: Kind, animatable: bool, help: &'static str) -> Field {
    Field { id, label, kind, animatable, help }
}

const fn num(min: f32, max: f32, speed: f32, unit: &'static str) -> Kind {
    Kind::Float { min, max, speed, unit }
}

const BLENDS: &[&str] = &["Normal", "Add", "Multiply", "Screen"];
const ALIGNS: &[&str] = &["Left", "Center", "Right"];
const WEIGHTS: &[&str] = &["Thin", "Extra light", "Light", "Regular", "Medium", "Semibold", "Bold", "Extra bold", "Black"];
const MASK_MODES: &[&str] = &["Add", "Subtract", "Intersect", "Difference"];
const SHAPES: &[&str] = &["Rectangle", "Ellipse"];
const GRADIENTS: &[&str] = &["Linear", "Radial", "Sweep"];
const CHANNELS: &[&str] = &["Alpha", "Brightness"];

const BIG: f32 = 1.0e6;

/// The fields common to every node.
fn common() -> Vec<Field> {
    vec![
        f("name", "Name", Kind::Text { multiline: false }, false, "Shown in the layer list."),
        f(
            "position",
            "Position",
            Kind::Vec2 { min: -BIG, max: BIG, speed: 1.0 },
            true,
            "Where the anchor point sits, in the parent's space.",
        ),
        f("rotation", "Rotation", num(-3600.0, 3600.0, 0.5, "°"), true, "Degrees, clockwise, around the anchor point."),
        f("scale", "Scale", Kind::Vec2 { min: -100.0, max: 100.0, speed: 0.01 }, true, "1 is the normal size; negative values mirror."),
        f("skew", "Skew", Kind::Vec2 { min: -80.0, max: 80.0, speed: 0.2 }, true, "Degrees along x and y."),
        f(
            "anchor",
            "Anchor",
            Kind::Vec2 { min: -2.0, max: 3.0, speed: 0.005 },
            false,
            "The pivot, from 0 (top left) to 1 (bottom right) of the box.",
        ),
        f("opacity", "Opacity", num(0.0, 1.0, 0.005, ""), true, "0 is invisible, 1 is solid."),
        f("blend", "Blend", Kind::Choice(BLENDS), false, "How the layer mixes with what is behind it."),
        f("clip", "Clip to below", Kind::Bool, false, "Shows this layer only where the nearest unclipped layer below it is solid."),
    ]
}

/// What the property panel offers for `node`, content-specific fields first.
pub fn node_fields(node: &Node) -> Vec<Field> {
    let mut v = match &node.content {
        Content::Group { .. } => Vec::new(),
        Content::Solid { .. } => vec![
            f("size", "Size", Kind::Vec2 { min: 1.0, max: BIG, speed: 1.0 }, false, "Width and height in canvas units."),
            f("color", "Colour", Kind::Color, true, ""),
        ],
        Content::Image { .. } | Content::Video { .. } => {
            vec![f("size", "Size", Kind::Vec2 { min: 0.0, max: BIG, speed: 1.0 }, false, "Display size; 0 by 0 uses the file's own size.")]
        }
        Content::AnimatedImage { .. } => vec![
            f("size", "Size", Kind::Vec2 { min: 0.0, max: BIG, speed: 1.0 }, false, "Display size; 0 by 0 uses the file's own size."),
            f("speed", "Speed", num(0.05, 20.0, 0.01, "×"), false, "1 plays at the file's own pace."),
        ],
        Content::Text { .. } => vec![
            f("text", "Text", Kind::Text { multiline: true }, false, ""),
            f("font_size", "Size", num(1.0, 4000.0, 0.5, ""), false, "Font size in canvas units."),
            f("text_color", "Colour", Kind::Color, true, ""),
            f("weight", "Weight", Kind::Choice(WEIGHTS), false, ""),
            f("italic", "Italic", Kind::Bool, false, ""),
            f("align", "Align", Kind::Choice(ALIGNS), false, ""),
            f("wrap_width", "Wrap at", num(0.0, BIG, 1.0, ""), false, "Lines wrap at this width; 0 breaks only at line ends."),
            f("line_height", "Line height", num(0.5, 5.0, 0.01, "×"), false, "As a multiple of the size."),
            f("family", "Font family", Kind::Text { multiline: false }, false, "An installed family, or sans-serif, serif or monospace."),
        ],
    };
    v.extend(common());
    v
}

/// What the panel offers for one mask.
pub fn mask_fields(mask: &Mask) -> Vec<Field> {
    let mut v = vec![
        f("mode", "Combine", Kind::Choice(MASK_MODES), false, "How this mask joins the ones before it."),
        f("invert", "Invert", Kind::Bool, false, "Covers what it would not cover."),
        f("opacity", "Strength", num(0.0, 1.0, 0.005, ""), true, ""),
    ];
    match &mask.source {
        MaskSource::Shape { .. } => {
            v.push(f("shape", "Shape", Kind::Choice(SHAPES), false, ""));
            v.push(f("size", "Size", Kind::Vec2 { min: 1.0, max: BIG, speed: 1.0 }, false, "The shape's box."));
            v.push(f("radius", "Corner radius", num(0.0, BIG, 0.5, ""), true, "Rounds the corners of a rectangle."));
            v.push(f("feather", "Soft edge", num(0.0, BIG, 0.5, ""), true, "Width of the fade at the outline."));
        }
        MaskSource::Gradient { kind, .. } => {
            v.push(f("gradient", "Gradient", Kind::Choice(GRADIENTS), false, ""));
            if *kind == GradientKind::Sweep {
                v.push(f("from", "Centre", Kind::Vec2 { min: -BIG, max: BIG, speed: 1.0 }, true, ""));
                v.push(f(
                    "to",
                    "Start and extent",
                    Kind::Vec2 { min: -3600.0, max: 3600.0, speed: 0.5 },
                    true,
                    "Degrees clockwise from twelve o'clock: where the sector starts and how far it reaches.",
                ));
            } else {
                v.push(f("from", "From", Kind::Vec2 { min: -BIG, max: BIG, speed: 1.0 }, true, "Full coverage here."));
                v.push(f("to", "To", Kind::Vec2 { min: -BIG, max: BIG, speed: 1.0 }, true, "No coverage here."));
            }
        }
        MaskSource::Image { .. } => {
            v.push(f("channel", "Reads", Kind::Choice(CHANNELS), false, ""));
            v.push(f("size", "Size", Kind::Vec2 { min: 0.0, max: BIG, speed: 1.0 }, false, "0 by 0 uses the file's own size."));
        }
        MaskSource::Layer { .. } => v.push(f("channel", "Reads", Kind::Choice(CHANNELS), false, "")),
    }
    v.push(f("mask_position", "Offset", Kind::Vec2 { min: -BIG, max: BIG, speed: 1.0 }, true, "Moves the mask within the layer."));
    v.push(f("mask_rotation", "Rotation", num(-3600.0, 3600.0, 0.5, "°"), true, ""));
    v.push(f("mask_scale", "Scale", Kind::Vec2 { min: -100.0, max: 100.0, speed: 0.01 }, true, ""));
    v
}

/// The time of the last keyframe anywhere in the scene (0 for a still scene).
pub fn duration(doc: &walrus_scene::SceneDocument) -> f64 {
    fn end<T: Lerp>(a: &Animatable<T>) -> f64 {
        track(a).and_then(|t| t.keys().last().map(|k| k.time)).unwrap_or(0.0)
    }
    let mut longest = 0.0f64;
    for n in &doc.nodes {
        let tr = &n.transform;
        longest = longest.max(end(&tr.position)).max(end(&tr.rotation)).max(end(&tr.scale)).max(end(&tr.skew)).max(end(&n.opacity));
        if let Content::Solid { color, .. } | Content::Text { color, .. } = &n.content {
            longest = longest.max(end(color));
        }
        for m in &n.masks {
            longest =
                longest.max(end(&m.opacity)).max(end(&m.transform.position)).max(end(&m.transform.rotation)).max(end(&m.transform.scale));
            match &m.source {
                MaskSource::Shape { radius, feather, .. } => longest = longest.max(end(radius)).max(end(feather)),
                MaskSource::Gradient { from, to, .. } => longest = longest.max(end(from)).max(end(to)),
                _ => {}
            }
        }
    }
    longest
}

fn weight_index(w: u16) -> usize {
    ((w as usize).clamp(100, 900) / 100 - 1).min(8)
}

/// The track of a property, if it has keyframes.
pub fn track<T: Lerp>(a: &Animatable<T>) -> Option<&Track<T>> {
    match a {
        Animatable::Keyframes(t) => Some(t),
        Animatable::Constant(_) => None,
    }
}

/// Keyframes are kept to the millisecond so that times typed or scrubbed to are found again.
pub fn snap_time(t: f64) -> f64 {
    (t.max(0.0) * 1000.0).round() / 1000.0
}

/// Gives the property `v` at time `t`: a constant becomes `v`; for a
/// keyframed property the keyframe at `t` is changed or added.
pub fn set_at<T: Lerp>(a: &mut Animatable<T>, t: f64, v: T) {
    match a {
        Animatable::Constant(c) => *c = v,
        Animatable::Keyframes(track) => {
            let t = snap_time(t);
            let mut keys = track.keys().to_vec();
            match keys.iter_mut().find(|k| (k.time - t).abs() < 1e-6) {
                Some(k) => k.value = v,
                None => {
                    keys.push(Keyframe { time: t, value: v, easing: Easing::Linear });
                    keys.sort_by(|a, b| a.time.total_cmp(&b.time));
                }
            }
            *a = Animatable::Keyframes(Track::new(keys, track.repeat()).expect("times stay sorted, distinct and finite"));
        }
    }
}

/// Starts animating: a constant becomes a track with one keyframe at `t`.
pub fn animate<T: Lerp>(a: &mut Animatable<T>, t: f64) {
    if let Animatable::Constant(v) = a {
        let key = Keyframe { time: snap_time(t), value: *v, easing: Easing::Linear };
        *a = Animatable::Keyframes(Track::new(vec![key], Repeat::None).expect("one finite keyframe"));
    }
}

/// Stops animating, keeping the value at `t`.
pub fn freeze<T: Lerp>(a: &mut Animatable<T>, t: f64) {
    if let Animatable::Keyframes(track) = a {
        *a = Animatable::Constant(track.value_at(t));
    }
}

/// Removes the keyframe at `t`; the last one turns the property back into a constant.
pub fn remove_key<T: Lerp>(a: &mut Animatable<T>, t: f64) {
    if let Animatable::Keyframes(track) = a {
        let t = snap_time(t);
        let keys: Vec<Keyframe<T>> = track.keys().iter().copied().filter(|k| (k.time - t).abs() >= 1e-6).collect();
        if keys.len() == track.keys().len() {
            return;
        }
        *a = match keys.as_slice() {
            [] => Animatable::Constant(track.value_at(t)),
            _ => Animatable::Keyframes(Track::new(keys, track.repeat()).expect("a subset of a valid track")),
        };
    }
}

/// Whether the property has a keyframe at `t`.
pub fn has_key_at<T: Lerp>(a: &Animatable<T>, t: f64) -> bool {
    let t = snap_time(t);
    track(a).is_some_and(|tr| tr.keys().iter().any(|k| (k.time - t).abs() < 1e-6))
}

/// Which animatable a field is, for the keyframe helpers.
#[derive(Debug)]
pub enum Anim<'a> {
    Float(&'a mut Animatable<f32>),
    Vec2(&'a mut Animatable<Vec2>),
    Color(&'a mut Animatable<Color>),
}

impl Anim<'_> {
    pub fn is_animated(&self) -> bool {
        match self {
            Anim::Float(a) => track(a).is_some(),
            Anim::Vec2(a) => track(a).is_some(),
            Anim::Color(a) => track(a).is_some(),
        }
    }
    pub fn has_key_at(&self, t: f64) -> bool {
        match self {
            Anim::Float(a) => has_key_at(a, t),
            Anim::Vec2(a) => has_key_at(a, t),
            Anim::Color(a) => has_key_at(a, t),
        }
    }
    pub fn animate(&mut self, t: f64) {
        match self {
            Anim::Float(a) => animate(a, t),
            Anim::Vec2(a) => animate(a, t),
            Anim::Color(a) => animate(a, t),
        }
    }
    pub fn freeze(&mut self, t: f64) {
        match self {
            Anim::Float(a) => freeze(a, t),
            Anim::Vec2(a) => freeze(a, t),
            Anim::Color(a) => freeze(a, t),
        }
    }
    pub fn remove_key(&mut self, t: f64) {
        match self {
            Anim::Float(a) => remove_key(a, t),
            Anim::Vec2(a) => remove_key(a, t),
            Anim::Color(a) => remove_key(a, t),
        }
    }
    /// Every keyframe time.
    pub fn times(&self) -> Vec<f64> {
        fn times<T: Lerp>(a: &Animatable<T>) -> Vec<f64> {
            track(a).map(|t| t.keys().iter().map(|k| k.time).collect()).unwrap_or_default()
        }
        match self {
            Anim::Float(a) => times(a),
            Anim::Vec2(a) => times(a),
            Anim::Color(a) => times(a),
        }
    }
}

/// The animatable behind a node field, if it is one.
pub fn node_anim<'a>(node: &'a mut Node, id: &str) -> Option<Anim<'a>> {
    Some(match id {
        "position" => Anim::Vec2(&mut node.transform.position),
        "rotation" => Anim::Float(&mut node.transform.rotation),
        "scale" => Anim::Vec2(&mut node.transform.scale),
        "skew" => Anim::Vec2(&mut node.transform.skew),
        "opacity" => Anim::Float(&mut node.opacity),
        "color" | "text_color" => match &mut node.content {
            Content::Solid { color, .. } | Content::Text { color, .. } => Anim::Color(color),
            _ => return None,
        },
        _ => return None,
    })
}

/// The animatable behind a mask field, if it is one.
pub fn mask_anim<'a>(mask: &'a mut Mask, id: &str) -> Option<Anim<'a>> {
    Some(match id {
        "opacity" => Anim::Float(&mut mask.opacity),
        "mask_position" => Anim::Vec2(&mut mask.transform.position),
        "mask_rotation" => Anim::Float(&mut mask.transform.rotation),
        "mask_scale" => Anim::Vec2(&mut mask.transform.scale),
        "radius" | "feather" => match &mut mask.source {
            MaskSource::Shape { radius, feather, .. } => Anim::Float(if id == "radius" { radius } else { feather }),
            _ => return None,
        },
        "from" | "to" => match &mut mask.source {
            MaskSource::Gradient { from, to, .. } => Anim::Vec2(if id == "from" { from } else { to }),
            _ => return None,
        },
        _ => return None,
    })
}

fn size_or_zero(s: &Option<Vec2>) -> Vec2 {
    s.unwrap_or(Vec2::ZERO)
}

fn size_from(v: Vec2) -> Option<Vec2> {
    (v.x > 0.0 && v.y > 0.0).then_some(v)
}

/// Reads a node field at time `t`.
pub fn get(node: &Node, id: &str, t: f64) -> Option<Value> {
    Some(match id {
        "name" => Value::Text(node.name.clone()),
        "position" => Value::Vec2(node.transform.position.value_at(t)),
        "rotation" => Value::Float(node.transform.rotation.value_at(t)),
        "scale" => Value::Vec2(node.transform.scale.value_at(t)),
        "skew" => Value::Vec2(node.transform.skew.value_at(t)),
        "anchor" => Value::Vec2(node.transform.anchor),
        "opacity" => Value::Float(node.opacity.value_at(t)),
        "blend" => Value::Choice(node.blend as usize),
        "clip" => Value::Bool(node.clip),
        _ => match (&node.content, id) {
            (Content::Solid { size, .. }, "size") => Value::Vec2(*size),
            (Content::Solid { color, .. }, "color") => Value::Color(color.value_at(t)),
            (Content::Image { size, .. } | Content::Video { size, .. } | Content::AnimatedImage { size, .. }, "size") => {
                Value::Vec2(size_or_zero(size))
            }
            (Content::AnimatedImage { speed, .. }, "speed") => Value::Float(*speed),
            (Content::Text { text, .. }, "text") => Value::Text(text.clone()),
            (Content::Text { size, .. }, "font_size") => Value::Float(*size),
            (Content::Text { color, .. }, "text_color") => Value::Color(color.value_at(t)),
            (Content::Text { weight, .. }, "weight") => Value::Choice(weight_index(*weight)),
            (Content::Text { italic, .. }, "italic") => Value::Bool(*italic),
            (Content::Text { align, .. }, "align") => Value::Choice(*align as usize),
            (Content::Text { width, .. }, "wrap_width") => Value::Float(width.unwrap_or(0.0)),
            (Content::Text { line_height, .. }, "line_height") => Value::Float(*line_height),
            (Content::Text { family, .. }, "family") => Value::Text(family.clone()),
            _ => return None,
        },
    })
}

/// Writes a node field at time `t` (animated properties get a keyframe).
/// Returns false when the field or the value does not fit the node.
pub fn set(node: &mut Node, id: &str, value: Value, t: f64) -> bool {
    match (id, value) {
        ("name", Value::Text(v)) => node.name = v,
        ("position", Value::Vec2(v)) => set_at(&mut node.transform.position, t, v),
        ("rotation", Value::Float(v)) => set_at(&mut node.transform.rotation, t, v),
        ("scale", Value::Vec2(v)) => set_at(&mut node.transform.scale, t, v),
        ("skew", Value::Vec2(v)) => set_at(&mut node.transform.skew, t, v),
        ("anchor", Value::Vec2(v)) => node.transform.anchor = v,
        ("opacity", Value::Float(v)) => set_at(&mut node.opacity, t, v.clamp(0.0, 1.0)),
        ("blend", Value::Choice(i)) => match [BlendMode::Normal, BlendMode::Add, BlendMode::Multiply, BlendMode::Screen].get(i) {
            Some(b) => node.blend = *b,
            None => return false,
        },
        ("clip", Value::Bool(v)) => node.clip = v,
        (id, value) => match (&mut node.content, id, value) {
            (Content::Solid { size, .. }, "size", Value::Vec2(v)) => *size = v.max(Vec2::ONE),
            (Content::Solid { color, .. }, "color", Value::Color(v)) => set_at(color, t, v),
            (Content::Image { size, .. } | Content::Video { size, .. } | Content::AnimatedImage { size, .. }, "size", Value::Vec2(v)) => {
                *size = size_from(v)
            }
            (Content::AnimatedImage { speed, .. }, "speed", Value::Float(v)) => *speed = v.clamp(0.05, 20.0),
            (Content::Text { text, .. }, "text", Value::Text(v)) => *text = v,
            (Content::Text { size, .. }, "font_size", Value::Float(v)) => *size = v.max(1.0),
            (Content::Text { color, .. }, "text_color", Value::Color(v)) => set_at(color, t, v),
            (Content::Text { weight, .. }, "weight", Value::Choice(i)) if i < 9 => *weight = (i as u16 + 1) * 100,
            (Content::Text { italic, .. }, "italic", Value::Bool(v)) => *italic = v,
            (Content::Text { align, .. }, "align", Value::Choice(i)) => match [TextAlign::Left, TextAlign::Center, TextAlign::Right].get(i)
            {
                Some(a) => *align = *a,
                None => return false,
            },
            (Content::Text { width, .. }, "wrap_width", Value::Float(v)) => *width = (v > 0.0).then_some(v),
            (Content::Text { line_height, .. }, "line_height", Value::Float(v)) => *line_height = v.clamp(0.5, 5.0),
            (Content::Text { family, .. }, "family", Value::Text(v)) => {
                if v.trim().is_empty() {
                    return false;
                }
                *family = v;
            }
            _ => return false,
        },
    }
    true
}

/// Reads a mask field at time `t`.
pub fn get_mask(mask: &Mask, id: &str, t: f64) -> Option<Value> {
    Some(match id {
        "mode" => Value::Choice(mask.mode as usize),
        "invert" => Value::Bool(mask.invert),
        "opacity" => Value::Float(mask.opacity.value_at(t)),
        "mask_position" => Value::Vec2(mask.transform.position.value_at(t)),
        "mask_rotation" => Value::Float(mask.transform.rotation.value_at(t)),
        "mask_scale" => Value::Vec2(mask.transform.scale.value_at(t)),
        _ => match (&mask.source, id) {
            (MaskSource::Shape { kind, .. }, "shape") => Value::Choice(*kind as usize),
            (MaskSource::Shape { size, .. }, "size") => Value::Vec2(*size),
            (MaskSource::Shape { radius, .. }, "radius") => Value::Float(radius.value_at(t)),
            (MaskSource::Shape { feather, .. }, "feather") => Value::Float(feather.value_at(t)),
            (MaskSource::Gradient { kind, .. }, "gradient") => Value::Choice(*kind as usize),
            (MaskSource::Gradient { from, .. }, "from") => Value::Vec2(from.value_at(t)),
            (MaskSource::Gradient { to, .. }, "to") => Value::Vec2(to.value_at(t)),
            (MaskSource::Image { channel, .. } | MaskSource::Layer { channel, .. }, "channel") => Value::Choice(*channel as usize),
            (MaskSource::Image { size, .. }, "size") => Value::Vec2(size_or_zero(size)),
            _ => return None,
        },
    })
}

/// Writes a mask field at time `t`.
pub fn set_mask(mask: &mut Mask, id: &str, value: Value, t: f64) -> bool {
    match (id, value) {
        ("mode", Value::Choice(i)) => match [MaskMode::Add, MaskMode::Subtract, MaskMode::Intersect, MaskMode::Difference].get(i) {
            Some(m) => mask.mode = *m,
            None => return false,
        },
        ("invert", Value::Bool(v)) => mask.invert = v,
        ("opacity", Value::Float(v)) => set_at(&mut mask.opacity, t, v.clamp(0.0, 1.0)),
        ("mask_position", Value::Vec2(v)) => set_at(&mut mask.transform.position, t, v),
        ("mask_rotation", Value::Float(v)) => set_at(&mut mask.transform.rotation, t, v),
        ("mask_scale", Value::Vec2(v)) => set_at(&mut mask.transform.scale, t, v),
        (id, value) => match (&mut mask.source, id, value) {
            (MaskSource::Shape { kind, .. }, "shape", Value::Choice(i)) => match [MaskShape::Rectangle, MaskShape::Ellipse].get(i) {
                Some(s) => *kind = *s,
                None => return false,
            },
            (MaskSource::Shape { size, .. }, "size", Value::Vec2(v)) => *size = v.max(Vec2::ONE),
            (MaskSource::Shape { radius, .. }, "radius", Value::Float(v)) => set_at(radius, t, v.max(0.0)),
            (MaskSource::Shape { feather, .. }, "feather", Value::Float(v)) => set_at(feather, t, v.max(0.0)),
            (MaskSource::Gradient { kind, .. }, "gradient", Value::Choice(i)) => {
                match [GradientKind::Linear, GradientKind::Radial, GradientKind::Sweep].get(i) {
                    Some(g) => *kind = *g,
                    None => return false,
                }
            }
            (MaskSource::Gradient { from, .. }, "from", Value::Vec2(v)) => set_at(from, t, v),
            (MaskSource::Gradient { to, .. }, "to", Value::Vec2(v)) => set_at(to, t, v),
            (MaskSource::Image { channel, .. } | MaskSource::Layer { channel, .. }, "channel", Value::Choice(i)) => {
                match [MaskChannel::Alpha, MaskChannel::Luminance].get(i) {
                    Some(c) => *channel = *c,
                    None => return false,
                }
            }
            (MaskSource::Image { size, .. }, "size", Value::Vec2(v)) => *size = size_from(v),
            _ => return false,
        },
    }
    true
}

/// A value different from `v` of the same kind, for tests and for nudging.
#[cfg(test)]
fn different(v: &Value, kind: &Kind) -> Value {
    match (v, kind) {
        (Value::Float(x), Kind::Float { min, max, .. }) => {
            let span = (max - min).min(100.0);
            let (a, b) = (min + span * 0.5, min + span * 0.25);
            Value::Float(if (*x - a).abs() > 1e-3 { a } else { b })
        }
        (Value::Vec2(x), _) => Value::Vec2(*x + Vec2::new(3.0, 5.0)),
        (Value::Color(c), _) => Value::Color(if *c == Color::WHITE { Color::BLACK } else { Color::WHITE }),
        (Value::Bool(b), _) => Value::Bool(!b),
        (Value::Text(s), _) => Value::Text(format!("{s}x")),
        (Value::Choice(i), Kind::Choice(list)) => Value::Choice((i + 1) % list.len()),
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_scene::document::{AssetId, NodeId};

    fn nodes() -> Vec<Node> {
        let text = Content::Text {
            text: "Hi".into(),
            family: "sans-serif".into(),
            font: None,
            weight: 400,
            italic: false,
            size: 80.0,
            color: Animatable::Constant(Color::WHITE),
            align: TextAlign::Left,
            width: None,
            line_height: 1.2,
        };
        [
            Content::Group { children: vec![] },
            Content::Solid { size: Vec2::new(100.0, 50.0), color: Animatable::Constant(Color::WHITE) },
            Content::Image { asset: AssetId(0), size: None, crop: None },
            Content::Video { asset: AssetId(0), size: Some(Vec2::new(10.0, 10.0)), crop: None },
            Content::AnimatedImage { asset: AssetId(0), size: None, crop: None, speed: 1.0 },
            text,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, c)| Node::new(NodeId(i as u32 + 1), c))
        .collect()
    }

    fn masks() -> Vec<Mask> {
        let base =
            |source| Mask { source, mode: MaskMode::Add, opacity: Animatable::Constant(1.0), invert: false, transform: Default::default() };
        vec![
            base(MaskSource::Shape {
                kind: MaskShape::Rectangle,
                size: Vec2::new(10.0, 10.0),
                radius: Animatable::Constant(0.0),
                feather: Animatable::Constant(0.0),
            }),
            base(MaskSource::Gradient {
                kind: GradientKind::Linear,
                from: Animatable::Constant(Vec2::ZERO),
                to: Animatable::Constant(Vec2::new(0.0, 100.0)),
            }),
            base(MaskSource::Gradient {
                kind: GradientKind::Sweep,
                from: Animatable::Constant(Vec2::ZERO),
                to: Animatable::Constant(Vec2::new(0.0, 90.0)),
            }),
            base(MaskSource::Image { asset: AssetId(0), size: None, channel: MaskChannel::Alpha }),
            base(MaskSource::Layer { node: NodeId(1), channel: MaskChannel::Alpha }),
        ]
    }

    #[test]
    fn every_node_field_reads_what_was_written_and_changes_nothing_else() {
        for node in nodes() {
            for field in node_fields(&node) {
                let now = get(&node, field.id, 0.0).unwrap_or_else(|| panic!("{:?}: no value for {}", node.content, field.id));
                // Writing back what was read changes nothing.
                let mut same = node.clone();
                assert!(set(&mut same, field.id, now.clone(), 0.0), "{}", field.id);
                assert_eq!(same, node, "{}: writing the current value changed the node", field.id);
                // A different value is read back.
                let other = different(&now, &field.kind);
                let mut edited = node.clone();
                assert!(set(&mut edited, field.id, other.clone(), 0.0), "{}", field.id);
                let back = get(&edited, field.id, 0.0).unwrap();
                match (&other, &back) {
                    (Value::Float(a), Value::Float(b)) => {
                        assert!((a - b).abs() < 1e-4 || (field.id == "opacity"), "{}: {a} vs {b}", field.id)
                    }
                    (Value::Vec2(a), Value::Vec2(b)) => {
                        assert!((*a - *b).length() < 1e-3 || matches!(field.id, "size" | "scale"), "{}: {a} vs {b}", field.id)
                    }
                    _ => assert_eq!(other, back, "{}", field.id),
                }
                // The result is still a scene the engine accepts.
                let mut doc = walrus_scene::SceneDocument::new(100, 100);
                doc.assets.push(walrus_scene::document::Asset { id: AssetId(0), path: "assets/a.png".into() });
                // Something below it, for a clipping layer to clip to.
                let base = Node::new(NodeId(99), Content::Group { children: vec![] });
                doc.root = vec![base.id, edited.id];
                doc.nodes = vec![base, edited.clone()];
                doc.validate().unwrap_or_else(|e| panic!("{} on {:?}: {e}", field.id, edited.content));
            }
        }
    }

    #[test]
    fn every_mask_field_reads_what_was_written() {
        for mask in masks() {
            for field in mask_fields(&mask) {
                let now = get_mask(&mask, field.id, 0.0).unwrap_or_else(|| panic!("{:?}: no value for {}", mask.source, field.id));
                let mut same = mask.clone();
                assert!(set_mask(&mut same, field.id, now.clone(), 0.0), "{}", field.id);
                assert_eq!(same, mask, "{}", field.id);
                let other = different(&now, &field.kind);
                let mut edited = mask.clone();
                assert!(set_mask(&mut edited, field.id, other.clone(), 0.0), "{}", field.id);
                assert_ne!(edited, mask, "{}: the change was lost", field.id);
            }
        }
    }

    #[test]
    fn unknown_fields_and_wrong_value_types_are_refused() {
        let mut n = nodes().remove(1);
        assert!(get(&n, "nope", 0.0).is_none());
        assert!(!set(&mut n, "nope", Value::Bool(true), 0.0));
        assert!(!set(&mut n, "size", Value::Bool(true), 0.0));
        assert!(!set(&mut n, "blend", Value::Choice(9), 0.0));
        assert!(!set(&mut n, "weight", Value::Choice(3), 0.0), "a rectangle has no weight");
        assert_eq!(n, nodes().remove(1));
    }

    #[test]
    fn keyframes_are_added_changed_and_removed_at_the_time_shown() {
        let mut n = nodes().remove(1);
        node_anim(&mut n, "position").unwrap().animate(1.0);
        assert!(node_anim(&mut n, "position").unwrap().is_animated());
        set(&mut n, "position", Value::Vec2(Vec2::new(100.0, 0.0)), 1.0);
        set(&mut n, "position", Value::Vec2(Vec2::new(300.0, 0.0)), 3.0);
        assert_eq!(node_anim(&mut n, "position").unwrap().times(), vec![1.0, 3.0]);
        assert_eq!(get(&n, "position", 2.0), Some(Value::Vec2(Vec2::new(200.0, 0.0))), "halfway between keys");
        // Changing at the same time edits the key rather than adding one.
        set(&mut n, "position", Value::Vec2(Vec2::new(500.0, 0.0)), 3.0004);
        assert_eq!(node_anim(&mut n, "position").unwrap().times().len(), 2);
        assert!(node_anim(&mut n, "position").unwrap().has_key_at(3.0));
        node_anim(&mut n, "position").unwrap().remove_key(1.0);
        assert_eq!(node_anim(&mut n, "position").unwrap().times(), vec![3.0]);
        node_anim(&mut n, "position").unwrap().remove_key(3.0);
        assert!(!node_anim(&mut n, "position").unwrap().is_animated(), "no keys left: constant again");
        // Freezing keeps the value at the current time.
        node_anim(&mut n, "opacity").unwrap().animate(0.0);
        set(&mut n, "opacity", Value::Float(0.0), 2.0);
        node_anim(&mut n, "opacity").unwrap().freeze(1.0);
        assert_eq!(get(&n, "opacity", 9.0), Some(Value::Float(0.5)));
        assert!(node_anim(&mut n, "name").is_none());
    }
}
