//! Making, removing and ordering the masks of a node.

use glam::Vec2;
use walrus_core::Animatable;
use walrus_scene::document::{AssetId, GradientKind, Mask, MaskSource, Node, NodeId};
use walrus_scene::snapshot::{MaskChannel, MaskMode, MaskShape};

/// A kind of mask to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewMask {
    Rectangle,
    Ellipse,
    LinearFade,
    RadialFade,
    Sweep,
    Image(AssetId),
    Layer(NodeId),
}

impl NewMask {
    pub fn label(self) -> &'static str {
        match self {
            NewMask::Rectangle => "Rectangle",
            NewMask::Ellipse => "Ellipse",
            NewMask::LinearFade => "Linear fade",
            NewMask::RadialFade => "Radial fade",
            NewMask::Sweep => "Sweep (progress arc)",
            NewMask::Image(_) => "Picture",
            NewMask::Layer(_) => "Layer",
        }
    }
}

/// A new mask sized to a box of `size` (the node's own box, or a guess for groups).
pub fn make(kind: NewMask, size: Vec2) -> Mask {
    let centre = size * 0.5;
    let source = match kind {
        NewMask::Rectangle | NewMask::Ellipse => MaskSource::Shape {
            kind: if kind == NewMask::Ellipse { MaskShape::Ellipse } else { MaskShape::Rectangle },
            size: (size * 0.8).max(Vec2::splat(10.0)),
            radius: Animatable::Constant(0.0),
            feather: Animatable::Constant(0.0),
        },
        NewMask::LinearFade => MaskSource::Gradient {
            kind: GradientKind::Linear,
            from: Animatable::Constant(Vec2::new(centre.x, 0.0)),
            to: Animatable::Constant(Vec2::new(centre.x, size.y)),
        },
        NewMask::RadialFade => MaskSource::Gradient {
            kind: GradientKind::Radial,
            from: Animatable::Constant(centre),
            to: Animatable::Constant(centre + Vec2::new(size.x * 0.5, 0.0)),
        },
        NewMask::Sweep => MaskSource::Gradient {
            kind: GradientKind::Sweep,
            from: Animatable::Constant(centre),
            to: Animatable::Constant(Vec2::new(0.0, 270.0)),
        },
        NewMask::Image(asset) => MaskSource::Image { asset, size: None, channel: MaskChannel::Alpha },
        NewMask::Layer(node) => MaskSource::Layer { node, channel: MaskChannel::Alpha },
    };
    let mut mask = Mask { source, mode: MaskMode::Add, opacity: Animatable::Constant(1.0), invert: false, transform: Default::default() };
    // A shape's anchor is its middle, so putting its position at the middle of the node's box centres it.
    if matches!(mask.source, MaskSource::Shape { .. }) {
        mask.transform.position = Animatable::Constant(centre);
    }
    mask
}

/// Takes mask `index` away, with the bindings that drove it; bindings of
/// the masks after it follow them to their new places.
pub fn remove(node: &mut Node, index: usize) -> bool {
    if index >= node.masks.len() {
        return false;
    }
    node.masks.remove(index);
    node.bindings.retain(|b| b.mask != Some(index));
    for b in &mut node.bindings {
        if let Some(m) = &mut b.mask
            && *m > index
        {
            *m -= 1;
        }
    }
    true
}

/// Moves mask `index` by `delta` places (masks are folded in order), taking its bindings along.
pub fn shift(node: &mut Node, index: usize, delta: i32) -> bool {
    let to = index as i32 + delta;
    if index >= node.masks.len() || to < 0 || to as usize >= node.masks.len() || delta == 0 {
        return false;
    }
    let to = to as usize;
    let mask = node.masks.remove(index);
    node.masks.insert(to, mask);
    for b in &mut node.bindings {
        if let Some(m) = &mut b.mask {
            *m = if *m == index {
                to
            } else if index < to && *m > index && *m <= to {
                *m - 1
            } else if to < index && *m >= to && *m < index {
                *m + 1
            } else {
                *m
            };
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Editor;
    use walrus_core::Color;
    use walrus_scene::SceneDocument;
    use walrus_scene::bind::Binding;
    use walrus_scene::document::Content;

    fn editor_with_solid() -> (Editor, NodeId) {
        let mut e = Editor::new(SceneDocument::new(1000, 1000));
        let id = e.add_solid(Vec2::new(500.0, 500.0), Color::WHITE).unwrap();
        (e, id)
    }

    #[test]
    fn every_kind_of_mask_is_accepted_by_the_scene_and_undone_as_one_step() {
        let (mut e, id) = editor_with_solid();
        let other = e.add_solid(Vec2::new(0.0, 0.0), Color::BLACK).unwrap();
        e.doc.assets.push(walrus_scene::document::Asset { id: AssetId(0), path: "assets/m.png".into() });
        let kinds = [
            NewMask::Rectangle,
            NewMask::Ellipse,
            NewMask::LinearFade,
            NewMask::RadialFade,
            NewMask::Sweep,
            NewMask::Image(AssetId(0)),
            NewMask::Layer(other),
        ];
        for k in kinds {
            e.edit(id, |n| n.masks.push(make(k, Vec2::new(400.0, 300.0)))).unwrap_or_else(|er| panic!("{k:?}: {er}"));
        }
        assert_eq!(e.doc.node(id).unwrap().masks.len(), 7);
        // Each addition is one step.
        e.undo().unwrap();
        assert_eq!(e.doc.node(id).unwrap().masks.len(), 6);
        // A layer mask that would read itself is refused, and nothing changes.
        let before = e.doc.clone();
        assert!(e.edit(id, |n| n.masks.push(make(NewMask::Layer(id), Vec2::ONE))).is_err());
        assert_eq!(e.doc, before);
        assert!(matches!(e.doc.node(id).unwrap().content, Content::Solid { .. }));
    }

    #[test]
    fn removing_and_moving_masks_keep_their_bindings_attached() {
        let (mut e, id) = editor_with_solid();
        e.edit(id, |n| {
            n.masks = vec![
                make(NewMask::Rectangle, Vec2::splat(100.0)),
                make(NewMask::Sweep, Vec2::splat(100.0)),
                make(NewMask::Ellipse, Vec2::splat(100.0)),
            ];
        })
        .unwrap();
        let bind = |mask: usize| {
            let json = format!(r#"{{"target":"sweep","source":"time.second","mask":{mask}}}"#);
            serde_json::from_str::<Binding>(&json).unwrap()
        };
        // A binding that drives the sweep mask (index 1).
        let mut n = e.doc.node(id).unwrap().clone();
        n.bindings = vec![bind(1)];
        assert!(!remove(&mut n.clone(), 9));
        let mut moved = n.clone();
        assert!(shift(&mut moved, 1, 1));
        assert_eq!(moved.bindings[0].mask, Some(2), "the binding went with its mask");
        assert!(matches!(moved.masks[2].source, MaskSource::Gradient { kind: GradientKind::Sweep, .. }));
        let mut back = moved.clone();
        shift(&mut back, 2, -2);
        assert_eq!(back.bindings[0].mask, Some(0));
        // Removing an earlier mask shifts it down; removing its own drops it.
        let mut earlier = n.clone();
        remove(&mut earlier, 0);
        assert_eq!(earlier.bindings[0].mask, Some(0));
        let mut own = n.clone();
        remove(&mut own, 1);
        assert!(own.bindings.is_empty());
        // The edits that went through the editor are valid scenes.
        e.edit(id, |x| *x = moved.clone()).unwrap();
        e.edit(id, |x| *x = earlier.clone()).unwrap();
        e.doc.validate().unwrap();
    }

    #[test]
    fn a_shape_mask_is_centred_in_the_box() {
        let m = make(NewMask::Rectangle, Vec2::new(200.0, 100.0));
        let MaskSource::Shape { size, .. } = m.source else { panic!() };
        assert_eq!(size, Vec2::new(160.0, 80.0));
        assert_eq!(m.transform.position, Animatable::Constant(Vec2::new(100.0, 50.0)));
    }
}
