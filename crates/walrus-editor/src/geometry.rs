//! Where nodes are on the canvas.
//!
//! The same placement the evaluator uses, `translate(position) * rotate *
//! skew * scale * translate(-anchor * size)`, worked out for the editor's
//! needs: which node is under the pointer, the corners to draw handles on,
//! and how a pointer movement turns into a change of position, rotation or
//! scale.

use glam::{Mat3, Vec2};
use std::collections::HashMap;
use walrus_scene::document::{AssetId, Content, Node, NodeId, SceneDocument};

/// What the editor cannot work out from the document alone.
pub trait Sizes {
    /// Pixel size of an image or video asset.
    fn asset(&self, id: AssetId) -> Option<Vec2>;
    /// Size of the box a text node draws (needs fonts).
    fn text(&self, id: NodeId, content: &Content) -> Option<Vec2>;
}

/// Guesses: images 640x360, text by character count. Good enough to find
/// things on the canvas before the real sizes are known.
#[derive(Clone, Copy, Debug, Default)]
pub struct Estimate;

impl Sizes for Estimate {
    fn asset(&self, _: AssetId) -> Option<Vec2> {
        None
    }
    fn text(&self, _: NodeId, content: &Content) -> Option<Vec2> {
        estimate_text(content)
    }
}

fn estimate_text(content: &Content) -> Option<Vec2> {
    let Content::Text { text, size, width, line_height, .. } = content else { return None };
    let glyph = size * 0.55;
    let mut lines = 0.0f32;
    let mut widest = 0.0f32;
    for line in text.split('\n') {
        let w = line.chars().count() as f32 * glyph;
        match width {
            Some(max) if *max > 0.0 => {
                lines += (w / max).ceil().max(1.0);
                widest = widest.max(w.min(*max));
            }
            _ => {
                lines += 1.0;
                widest = widest.max(w);
            }
        }
    }
    Some(Vec2::new(width.unwrap_or(widest).max(1.0), (lines * size * line_height).max(1.0)))
}

/// The box a node draws, in its own space (top-left at the origin).
pub fn content_size(id: NodeId, content: &Content, sizes: &dyn Sizes) -> Option<Vec2> {
    match content {
        Content::Group { .. } => None,
        Content::Solid { size, .. } => Some(*size),
        Content::Image { asset, size, crop } | Content::AnimatedImage { asset, size, crop, .. } | Content::Video { asset, size, crop } => {
            Some(
                size.or_else(|| crop.map(|c| Vec2::new(c.width, c.height)))
                    .or_else(|| sizes.asset(*asset))
                    .unwrap_or(Vec2::new(640.0, 360.0)),
            )
        }
        Content::Text { .. } => Some(sizes.text(id, content).or_else(|| estimate_text(content)).unwrap_or(Vec2::new(100.0, 40.0))),
    }
}

/// `translate(position) * rotate * skew * scale * translate(-anchor * size)`
/// with `rotation` and `skew` in radians.
pub fn placement(position: Vec2, rotation: f32, scale: Vec2, skew: Vec2, anchor: Vec2, size: Vec2) -> Mat3 {
    let skew = Mat3::from_cols(glam::Vec3::new(1.0, skew.y.tan(), 0.0), glam::Vec3::new(skew.x.tan(), 1.0, 0.0), glam::Vec3::Z);
    Mat3::from_translation(position) * Mat3::from_angle(rotation) * skew * Mat3::from_scale(scale) * Mat3::from_translation(-anchor * size)
}

fn local_matrix(n: &Node, t: f64, size: Vec2) -> Mat3 {
    let tr = &n.transform;
    placement(
        tr.position.value_at(t),
        tr.rotation.value_at(t).to_radians(),
        tr.scale.value_at(t),
        tr.skew.value_at(t).map(f32::to_radians),
        tr.anchor,
        size,
    )
}

/// A mask's box of `size` in its node's space (see [`placement`]).
pub fn mask_matrix(m: &walrus_scene::document::Mask, t: f64, size: Vec2) -> Mat3 {
    let tr = &m.transform;
    placement(
        tr.position.value_at(t),
        tr.rotation.value_at(t).to_radians(),
        tr.scale.value_at(t),
        tr.skew.value_at(t).map(f32::to_radians),
        tr.anchor,
        size,
    )
}

/// The size of the box a mask is placed by: a shape's size, nothing for gradients.
pub fn mask_box(m: &walrus_scene::document::Mask) -> Vec2 {
    match &m.source {
        walrus_scene::document::MaskSource::Shape { size, .. } => *size,
        walrus_scene::document::MaskSource::Image { size, .. } => size.unwrap_or(Vec2::ZERO),
        _ => Vec2::ZERO,
    }
}

/// Where one node is.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    /// Box space to canvas.
    pub world: Mat3,
    /// The enclosing group's space to canvas.
    pub parent_world: Mat3,
    pub size: Option<Vec2>,
    pub parent: Option<NodeId>,
    /// Hidden, disabled or locked by itself or an ancestor.
    pub pickable: bool,
}

/// Every node's place at one moment.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    placed: HashMap<NodeId, Placed>,
    /// Back to front.
    order: Vec<NodeId>,
}

impl Layout {
    pub fn compute(doc: &SceneDocument, t: f64, sizes: &dyn Sizes) -> Layout {
        let mut layout = Layout::default();
        for id in &doc.root {
            layout.visit(doc, *id, None, Mat3::IDENTITY, true, t, sizes);
        }
        layout
    }

    #[allow(clippy::too_many_arguments)]
    fn visit(
        &mut self,
        doc: &SceneDocument,
        id: NodeId,
        parent: Option<NodeId>,
        parent_world: Mat3,
        parent_ok: bool,
        t: f64,
        sizes: &dyn Sizes,
    ) {
        let Some(n) = doc.node(id) else { return };
        let size = content_size(id, &n.content, sizes);
        let world = parent_world * local_matrix(n, t, size.unwrap_or(Vec2::ZERO));
        let pickable = parent_ok && n.enabled && n.visible && !n.locked;
        self.placed.insert(id, Placed { world, parent_world, size, parent, pickable });
        self.order.push(id);
        for c in n.content.children() {
            self.visit(doc, *c, Some(id), world, pickable, t, sizes);
        }
    }

    pub fn get(&self, id: NodeId) -> Option<&Placed> {
        self.placed.get(&id)
    }

    /// The corners of the node's box on the canvas, clockwise from the
    /// top-left; for a group, the box around everything inside it.
    pub fn corners(&self, doc: &SceneDocument, id: NodeId) -> Option<[Vec2; 4]> {
        let p = self.placed.get(&id)?;
        if let Some(size) = p.size {
            return Some([Vec2::ZERO, Vec2::new(size.x, 0.0), size, Vec2::new(0.0, size.y)].map(|c| p.world.transform_point2(c)));
        }
        let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        let mut stack: Vec<NodeId> = doc.node(id)?.content.children().to_vec();
        while let Some(c) = stack.pop() {
            if let Some(cs) = self.corners(doc, c) {
                for q in cs {
                    lo = lo.min(q);
                    hi = hi.max(q);
                }
            }
        }
        if lo.x > hi.x {
            // An empty group: a point at its origin.
            let o = p.world.transform_point2(Vec2::ZERO);
            return Some([o; 4]);
        }
        Some([lo, Vec2::new(hi.x, lo.y), hi, Vec2::new(lo.x, hi.y)])
    }

    /// The topmost node under `point` that can be picked. With `deep` false
    /// a hit inside a group selects the top-level ancestor, the way
    /// clicking a grouped drawing selects the whole group.
    pub fn hit(&self, doc: &SceneDocument, point: Vec2, deep: bool) -> Option<NodeId> {
        for id in self.order.iter().rev() {
            let p = &self.placed[id];
            let Some(size) = p.size else { continue };
            if !p.pickable || p.world.determinant().abs() < 1e-9 {
                continue;
            }
            let local = p.world.inverse().transform_point2(point);
            if local.x >= 0.0 && local.y >= 0.0 && local.x <= size.x && local.y <= size.y {
                return Some(if deep { *id } else { self.root_ancestor(doc, *id) });
            }
        }
        None
    }

    /// `id`, or the group at the top level that holds it.
    pub fn root_ancestor(&self, doc: &SceneDocument, id: NodeId) -> NodeId {
        let mut cur = id;
        while let Some(Some(parent)) = self.placed.get(&cur).map(|p| p.parent) {
            cur = parent;
        }
        let _ = doc;
        cur
    }

    /// Where the node's anchor (the pivot of rotation and scale) is on the canvas.
    pub fn pivot(&self, doc: &SceneDocument, id: NodeId) -> Option<Vec2> {
        let p = self.placed.get(&id)?;
        let n = doc.node(id)?;
        Some(p.world.transform_point2(n.transform.anchor * p.size.unwrap_or(Vec2::ZERO)))
    }

    /// The node's `position` that puts its pivot at canvas point `to`,
    /// given its current `position` and where the pivot is now.
    pub fn position_after_moving(&self, id: NodeId, from_position: Vec2, pivot_now: Vec2, to: Vec2) -> Option<Vec2> {
        let p = self.placed.get(&id)?;
        let inverse = p.parent_world.inverse();
        let delta = inverse.transform_point2(to) - inverse.transform_point2(pivot_now);
        Some(from_position + delta)
    }

    /// The angle in degrees of `point` seen from the node's pivot.
    pub fn angle_of(&self, doc: &SceneDocument, id: NodeId, point: Vec2) -> Option<f32> {
        let pivot = self.pivot(doc, id)?;
        let d = point - pivot;
        Some(d.y.atan2(d.x).to_degrees())
    }

    /// How much `point` has stretched the node compared with `start`, along
    /// its own axes, seen from the pivot. `None` when the start was on the pivot.
    pub fn stretch(&self, doc: &SceneDocument, id: NodeId, start: Vec2, point: Vec2) -> Option<Vec2> {
        let p = self.placed.get(&id)?;
        let pivot = self.pivot(doc, id)?;
        // Directions along the node's axes, with the node's own scale and rotation but not its anchor offset.
        let linear = Mat3::from_cols(p.world.x_axis, p.world.y_axis, glam::Vec3::Z);
        if linear.determinant().abs() < 1e-9 {
            return None;
        }
        let inv = linear.inverse();
        let a = inv.transform_vector2(start - pivot);
        let b = inv.transform_vector2(point - pivot);
        let ratio = |s: f32, e: f32| if s.abs() < 1e-3 { 1.0 } else { e / s };
        Some(Vec2::new(ratio(a.x, b.x), ratio(a.y, b.y)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_core::{Animatable, Color};
    use walrus_scene::document::{Node, NodeId};

    fn solid(id: u32, at: Vec2, size: Vec2) -> Node {
        let mut n = Node::new(NodeId(id), Content::Solid { size, color: Animatable::Constant(Color::WHITE) });
        n.transform.position = Animatable::Constant(at);
        n
    }

    fn doc_with(nodes: Vec<Node>, root: &[u32]) -> SceneDocument {
        let mut d = SceneDocument::new(1000, 1000);
        d.root = root.iter().map(|i| NodeId(*i)).collect();
        d.nodes = nodes;
        d.validate().unwrap();
        d
    }

    #[test]
    fn a_box_is_centred_on_its_position_and_hits_stay_inside_it() {
        let d = doc_with(vec![solid(1, Vec2::new(500.0, 500.0), Vec2::new(200.0, 100.0))], &[1]);
        let l = Layout::compute(&d, 0.0, &Estimate);
        let c = l.corners(&d, NodeId(1)).unwrap();
        assert!((c[0] - Vec2::new(400.0, 450.0)).length() < 1e-3 && (c[2] - Vec2::new(600.0, 550.0)).length() < 1e-3, "{c:?}");
        assert_eq!(l.hit(&d, Vec2::new(599.0, 549.0), true), Some(NodeId(1)));
        assert_eq!(l.hit(&d, Vec2::new(601.0, 500.0), true), None);
    }

    #[test]
    fn rotation_scale_and_parents_move_the_corners() {
        let mut a = solid(1, Vec2::new(500.0, 500.0), Vec2::new(200.0, 100.0));
        a.transform.rotation = Animatable::Constant(90.0);
        let mut g = Node::new(NodeId(2), Content::Group { children: vec![NodeId(1)] });
        g.transform.position = Animatable::Constant(Vec2::new(100.0, 0.0));
        g.transform.scale = Animatable::Constant(Vec2::splat(2.0));
        let d = doc_with(vec![a, g], &[2]);
        let l = Layout::compute(&d, 0.0, &Estimate);
        // Child centre: parent translate(100,0) * scale 2 * (500,500) = (1100, 1000).
        let pivot = l.pivot(&d, NodeId(1)).unwrap();
        assert!((pivot - Vec2::new(1100.0, 1000.0)).length() < 1e-2, "{pivot}");
        // Rotated by 90 degrees and doubled: the 200x100 box becomes 200 wide, 400 tall.
        let c = l.corners(&d, NodeId(1)).unwrap();
        let (lo, hi) = (c.iter().fold(Vec2::MAX, |a, b| a.min(*b)), c.iter().fold(Vec2::MIN, |a, b| a.max(*b)));
        assert!(((hi - lo) - Vec2::new(200.0, 400.0)).length() < 1e-2, "{lo} {hi}");
        // The group's box wraps its child; a click selects the group unless asked for the child.
        assert_eq!(l.hit(&d, pivot, false), Some(NodeId(2)));
        assert_eq!(l.hit(&d, pivot, true), Some(NodeId(1)));
        assert_eq!(l.corners(&d, NodeId(2)).unwrap()[0].round(), lo.round());
    }

    #[test]
    fn hidden_locked_and_covered_nodes_are_not_picked() {
        let back = solid(1, Vec2::new(500.0, 500.0), Vec2::new(300.0, 300.0));
        let mut front = solid(2, Vec2::new(500.0, 500.0), Vec2::new(100.0, 100.0));
        let mut d = doc_with(vec![back, front.clone()], &[1, 2]);
        let p = Vec2::new(500.0, 500.0);
        assert_eq!(Layout::compute(&d, 0.0, &Estimate).hit(&d, p, true), Some(NodeId(2)), "the front one is on top");
        front.locked = true;
        d.nodes[1] = front.clone();
        assert_eq!(Layout::compute(&d, 0.0, &Estimate).hit(&d, p, true), Some(NodeId(1)), "locked nodes cannot be picked");
        front.locked = false;
        front.visible = false;
        d.nodes[1] = front;
        assert_eq!(Layout::compute(&d, 0.0, &Estimate).hit(&d, p, true), Some(NodeId(1)), "hidden nodes cannot be picked");
    }

    #[test]
    fn moving_the_pivot_inside_a_scaled_parent_changes_position_by_the_scaled_amount() {
        let a = solid(1, Vec2::new(100.0, 100.0), Vec2::new(50.0, 50.0));
        let mut g = Node::new(NodeId(2), Content::Group { children: vec![NodeId(1)] });
        g.transform.scale = Animatable::Constant(Vec2::splat(2.0));
        let d = doc_with(vec![a, g], &[2]);
        let l = Layout::compute(&d, 0.0, &Estimate);
        let pivot = l.pivot(&d, NodeId(1)).unwrap();
        assert_eq!(pivot, Vec2::new(200.0, 200.0));
        let moved = l.position_after_moving(NodeId(1), Vec2::new(100.0, 100.0), pivot, pivot + Vec2::new(40.0, -20.0)).unwrap();
        assert!((moved - Vec2::new(120.0, 90.0)).length() < 1e-3, "{moved}");
    }

    #[test]
    fn angle_and_stretch_follow_the_pointer() {
        let d = doc_with(vec![solid(1, Vec2::new(500.0, 500.0), Vec2::new(200.0, 100.0))], &[1]);
        let l = Layout::compute(&d, 0.0, &Estimate);
        assert!((l.angle_of(&d, NodeId(1), Vec2::new(500.0, 600.0)).unwrap() - 90.0).abs() < 1e-3);
        let s = l.stretch(&d, NodeId(1), Vec2::new(600.0, 550.0), Vec2::new(700.0, 600.0)).unwrap();
        assert!((s - Vec2::new(2.0, 2.0)).length() < 1e-3, "{s}");
    }

    #[test]
    fn text_boxes_are_estimated_until_real_sizes_are_known() {
        let c = Content::Text {
            text: "Hello\nWorld!!".into(),
            family: "sans-serif".into(),
            font: None,
            weight: 400,
            italic: false,
            size: 100.0,
            color: Animatable::Constant(Color::WHITE),
            align: Default::default(),
            width: None,
            line_height: 1.2,
        };
        let s = content_size(NodeId(1), &c, &Estimate).unwrap();
        assert!((s.y - 240.0).abs() < 1e-3, "{s}");
        assert!((s.x - 7.0 * 55.0).abs() < 1e-3, "{s}");
    }
}
