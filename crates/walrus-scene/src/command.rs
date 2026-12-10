//! Edits to a scene document, with undo and redo.
//!
//! Every change goes through a [`Command`]. Applying one returns its inverse,
//! so the same type drives undo/redo, the studio-to-host IPC and autosave.
//! A command either applies completely and leaves a valid document, or fails
//! and leaves the document unchanged.

use crate::SceneError;
use crate::bind::SourceDecl;
use crate::document::{Asset, AssetId, Canvas, Content, MaskSource, Node, NodeId, SceneDocument};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// One edit.
// `Update` carries a whole node; boxing it would only add an allocation to
// the most common edit.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    /// Inserts a subtree at `index` in `parent`'s list (`None` = top level).
    /// `nodes[0]` is the subtree's root; the rest are its descendants.
    Insert {
        parent: Option<NodeId>,
        index: usize,
        nodes: Vec<Node>,
    },
    /// Removes a node and its subtree.
    Remove {
        id: NodeId,
    },
    /// Moves a node (with its subtree) to `index` in `parent`'s list, counted
    /// after the node has been taken out of its current list.
    Move {
        id: NodeId,
        parent: Option<NodeId>,
        index: usize,
    },
    /// Replaces a node's properties. The node keeps its place, and a group
    /// keeps its children (the children listed in `node` are ignored).
    Update {
        node: Node,
    },
    SetCanvas(Canvas),
    AddAsset(Asset),
    /// Removes an asset no node uses.
    RemoveAsset {
        id: AssetId,
    },
    /// Replaces the scene's declared data sources (see [`crate::bind`]).
    SetSources(Vec<SourceDecl>),
    /// Several edits that count as one step: they apply in order, or none
    /// does. Intermediate states need not be valid, only the end result (so a
    /// widget can bring its sources and its nodes together).
    Batch(Vec<Command>),
}

impl Command {
    /// Applies the command and returns the command that undoes it.
    pub fn apply(self, doc: &mut SceneDocument) -> Result<Command, SceneError> {
        let mut edited = doc.clone();
        let inverse = self.apply_unchecked(&mut edited)?;
        edited.validate()?;
        *doc = edited;
        Ok(inverse)
    }

    fn apply_unchecked(self, doc: &mut SceneDocument) -> Result<Command, SceneError> {
        let invalid = |msg: String| SceneError::Invalid(msg);
        match self {
            Command::Insert { parent, index, nodes } => {
                let root = nodes.first().ok_or_else(|| invalid("nothing to insert".into()))?.id;
                let list = child_list(doc, parent)?;
                if index > list.len() {
                    return Err(invalid(format!("index {index} is past the end of the list")));
                }
                list.insert(index, root);
                // Nodes are kept sorted by id, so files diff well and undo
                // restores the exact document.
                for n in nodes {
                    let at = doc.nodes.partition_point(|m| m.id < n.id);
                    doc.nodes.insert(at, n);
                }
                Ok(Command::Remove { id: root })
            }
            Command::Remove { id } => {
                let (parent, index) = take_from_parent(doc, id)?;
                let subtree = subtree_ids(doc, id);
                // Keep the subtree root first, the rest in document order.
                let mut nodes = Vec::with_capacity(subtree.len());
                let mut rest = Vec::new();
                for n in std::mem::take(&mut doc.nodes) {
                    if n.id == id {
                        nodes.push(n);
                    } else if subtree.contains(&n.id) {
                        rest.push(n);
                    } else {
                        doc.nodes.push(n);
                    }
                }
                nodes.extend(rest);
                Ok(Command::Insert { parent, index, nodes })
            }
            Command::Move { id, parent, index } => {
                if let Some(p) = parent
                    && subtree_ids(doc, id).contains(&p)
                {
                    return Err(invalid(format!("cannot move {id} into itself")));
                }
                let (old_parent, old_index) = take_from_parent(doc, id)?;
                let list = child_list(doc, parent)?;
                if index > list.len() {
                    return Err(invalid(format!("index {index} is past the end of the list")));
                }
                list.insert(index, id);
                Ok(Command::Move { id, parent: old_parent, index: old_index })
            }
            Command::Update { mut node } => {
                let current = doc.node_mut(node.id).ok_or_else(|| invalid(format!("{} does not exist", node.id)))?;
                match (&current.content, &mut node.content) {
                    (Content::Group { children: old }, Content::Group { children: new }) => *new = old.clone(),
                    (Content::Group { children }, _) if !children.is_empty() => {
                        return Err(invalid(format!("{} still has children; move or remove them first", node.id)));
                    }
                    (_, Content::Group { children }) => children.clear(),
                    _ => {}
                }
                Ok(Command::Update { node: std::mem::replace(current, node) })
            }
            Command::SetCanvas(canvas) => Ok(Command::SetCanvas(std::mem::replace(&mut doc.canvas, canvas))),
            Command::AddAsset(asset) => {
                let id = asset.id;
                doc.assets.push(asset);
                Ok(Command::RemoveAsset { id })
            }
            Command::SetSources(sources) => Ok(Command::SetSources(std::mem::replace(&mut doc.sources, sources))),
            Command::Batch(cmds) => {
                let mut inverses = Vec::with_capacity(cmds.len());
                for c in cmds {
                    inverses.push(c.apply_unchecked(doc)?);
                }
                inverses.reverse();
                Ok(Command::Batch(inverses))
            }
            Command::RemoveAsset { id } => {
                if let Some(user) = doc.nodes.iter().find(|n| n.assets().any(|a| a == id)) {
                    return Err(invalid(format!("{id} is still used by {}", user.id)));
                }
                let i = doc.assets.iter().position(|a| a.id == id).ok_or_else(|| invalid(format!("{id} does not exist")))?;
                Ok(Command::AddAsset(doc.assets.remove(i)))
            }
        }
    }

    /// A copy of `id`'s subtree with fresh ids, placed just above the original.
    pub fn duplicate(doc: &SceneDocument, id: NodeId) -> Result<Command, SceneError> {
        let parent = doc.parent_of(id).ok_or_else(|| SceneError::Invalid(format!("{id} does not exist")))?;
        let list = match parent {
            None => &doc.root,
            Some(p) => doc.node(p).map(|n| n.content.children()).unwrap_or_default(),
        };
        let index = list.iter().position(|c| *c == id).map_or(list.len(), |i| i + 1);

        let order = subtree_order(doc, id);
        let renamed: std::collections::HashMap<NodeId, NodeId> =
            order.iter().zip(doc.next_node_id().0..).map(|(old, new)| (*old, NodeId(new))).collect();
        let nodes = order
            .iter()
            .map(|old| {
                let mut n = doc.node(*old).expect("subtree node exists").clone();
                n.id = renamed[old];
                if let Content::Group { children } = &mut n.content {
                    for c in children.iter_mut() {
                        *c = renamed[c];
                    }
                }
                // Masks that read a node inside the copy read its copy;
                // masks that read a node outside keep reading it.
                for m in &mut n.masks {
                    if let MaskSource::Layer { node, .. } = &mut m.source
                        && let Some(new) = renamed.get(node)
                    {
                        *node = *new;
                    }
                }
                n
            })
            .collect();
        Ok(Command::Insert { parent, index, nodes })
    }
}

/// The list `parent` keeps its children in (`None` = the top level).
fn child_list(doc: &mut SceneDocument, parent: Option<NodeId>) -> Result<&mut Vec<NodeId>, SceneError> {
    match parent {
        None => Ok(&mut doc.root),
        Some(p) => match doc.node_mut(p) {
            Some(Node { content: Content::Group { children }, .. }) => Ok(children),
            Some(_) => Err(SceneError::Invalid(format!("{p} is not a group"))),
            None => Err(SceneError::Invalid(format!("{p} does not exist"))),
        },
    }
}

/// Takes `id` out of its parent's list; returns where it was.
fn take_from_parent(doc: &mut SceneDocument, id: NodeId) -> Result<(Option<NodeId>, usize), SceneError> {
    let parent = doc.parent_of(id).ok_or_else(|| SceneError::Invalid(format!("{id} does not exist")))?;
    let list = child_list(doc, parent)?;
    let index = list.iter().position(|c| *c == id).expect("parent lists the node");
    list.remove(index);
    Ok((parent, index))
}

/// `id` and everything below it, in pre-order.
fn subtree_order(doc: &SceneDocument, id: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        out.push(n);
        if let Some(node) = doc.node(n) {
            stack.extend(node.content.children().iter().rev());
        }
    }
    out
}

fn subtree_ids(doc: &SceneDocument, id: NodeId) -> HashSet<NodeId> {
    subtree_order(doc, id).into_iter().collect()
}

/// Undo and redo stacks.
#[derive(Debug, Default)]
pub struct History {
    undo: Vec<Command>,
    redo: Vec<Command>,
}

/// How many steps are kept.
const HISTORY_LIMIT: usize = 500;

impl History {
    /// Applies `cmd` and records it. Clears the redo stack.
    pub fn apply(&mut self, doc: &mut SceneDocument, cmd: Command) -> Result<(), SceneError> {
        let inverse = cmd.apply(doc)?;
        self.undo.push(inverse);
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        Ok(())
    }

    /// Like [`apply`](Self::apply), but records nothing when the command
    /// leaves the document exactly as it was (dropping a layer where it
    /// already is), so undo never has a step that does nothing. Returns
    /// whether anything changed.
    pub fn apply_if_changed(&mut self, doc: &mut SceneDocument, cmd: Command) -> Result<bool, SceneError> {
        let before = doc.clone();
        let inverse = cmd.apply(doc)?;
        if *doc == before {
            return Ok(false);
        }
        self.undo.push(inverse);
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        Ok(true)
    }

    /// Returns false when there is nothing to undo.
    pub fn undo(&mut self, doc: &mut SceneDocument) -> Result<bool, SceneError> {
        let Some(cmd) = self.undo.pop() else { return Ok(false) };
        match cmd.clone().apply(doc) {
            Ok(redo) => {
                self.redo.push(redo);
                Ok(true)
            }
            Err(e) => {
                self.undo.push(cmd);
                Err(e)
            }
        }
    }

    /// Returns false when there is nothing to redo.
    pub fn redo(&mut self, doc: &mut SceneDocument) -> Result<bool, SceneError> {
        let Some(cmd) = self.redo.pop() else { return Ok(false) };
        match cmd.clone().apply(doc) {
            Ok(undo) => {
                self.undo.push(undo);
                Ok(true)
            }
            Err(e) => {
                self.redo.push(cmd);
                Err(e)
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Transform;
    use crate::document::tests::sample;
    use crate::snapshot::BlendMode;
    use glam::Vec2;
    use walrus_core::Color;

    fn solid(id: u32) -> Node {
        Node {
            id: NodeId(id),
            name: format!("solid {id}"),
            enabled: true,
            visible: true,
            locked: false,
            transform: Transform::default(),
            opacity: 1.0.into(),
            blend: BlendMode::Normal,
            content: Content::Solid { size: Vec2::ONE, color: Color::WHITE.into() },
            bindings: Vec::new(),
            masks: Vec::new(),
            clip: false,
        }
    }

    /// Applies each command, then undoes everything and checks the document
    /// is back to where it started, then redoes and checks the end state.
    fn round_trip(cmds: Vec<Command>) -> SceneDocument {
        let start = sample();
        let mut doc = start.clone();
        let mut h = History::default();
        for c in cmds {
            h.apply(&mut doc, c).unwrap();
        }
        let end = doc.clone();
        while h.undo(&mut doc).unwrap() {}
        assert_eq!(doc, start);
        while h.redo(&mut doc).unwrap() {}
        assert_eq!(doc, end);
        end
    }

    #[test]
    fn insert_move_update_remove_undo_cleanly() {
        let end = round_trip(vec![
            Command::Insert { parent: Some(NodeId(2)), index: 0, nodes: vec![solid(10)] },
            Command::Move { id: NodeId(1), parent: Some(NodeId(2)), index: 2 },
            Command::Update { node: Node { name: "renamed".into(), ..solid(3) } },
            Command::Remove { id: NodeId(2) },
        ]);
        assert!(end.root.is_empty() && end.nodes.is_empty());
    }

    #[test]
    fn duplicate_copies_a_subtree_with_new_ids() {
        let doc = sample();
        let dup = Command::duplicate(&doc, NodeId(2)).unwrap();
        match &dup {
            Command::Insert { parent: None, index: 2, nodes } => {
                assert_eq!(nodes.iter().map(|n| n.id).collect::<Vec<_>>(), vec![NodeId(4), NodeId(5)]);
                assert_eq!(nodes[0].content.children(), &[NodeId(5)]);
            }
            other => panic!("{other:?}"),
        }
        let end = round_trip(vec![dup]);
        assert_eq!(end.root, vec![NodeId(1), NodeId(2), NodeId(4)]);
    }

    #[test]
    fn invalid_edits_leave_the_document_untouched() {
        let mut doc = sample();
        let before = doc.clone();
        let bad = [
            Command::Move { id: NodeId(2), parent: Some(NodeId(3)), index: 0 }, // 3 is not a group
            Command::Move { id: NodeId(2), parent: Some(NodeId(2)), index: 0 }, // into itself
            Command::Insert { parent: None, index: 0, nodes: vec![solid(1)] },  // duplicate id
            Command::Insert { parent: None, index: 9, nodes: vec![solid(10)] }, // past the end
            Command::Update { node: solid(2) },                                 // group with children -> solid
            Command::RemoveAsset { id: AssetId(1) },                            // still used
            Command::Remove { id: NodeId(42) },
        ];
        for cmd in bad {
            assert!(cmd.clone().apply(&mut doc).is_err(), "{cmd:?}");
            assert_eq!(doc, before);
        }
    }

    #[test]
    fn sources_and_batches_undo_as_one_step() {
        use crate::bind::{Provider, SourceDecl};
        let tokyo = SourceDecl { name: "tokyo".into(), provider: Provider::Time, zone: Some("Asia/Tokyo".into()), ..Default::default() };
        let mut label = solid(10);
        label.content = Content::Text {
            text: "{tokyo:%H:%M}".into(),
            family: "sans-serif".into(),
            font: None,
            weight: 400,
            italic: false,
            size: 20.0,
            color: Color::WHITE.into(),
            align: Default::default(),
            width: None,
            line_height: 1.2,
        };
        // The text alone is invalid, the sources alone are fine; together
        // they are one step.
        let mut doc = sample();
        let before = doc.clone();
        assert!(Command::Insert { parent: None, index: 0, nodes: vec![label.clone()] }.apply(&mut doc).is_err());
        let mut h = History::default();
        let batch = Command::Batch(vec![
            Command::SetSources(vec![tokyo.clone()]),
            Command::Insert { parent: None, index: 0, nodes: vec![label.clone()] },
        ]);
        h.apply(&mut doc, batch).unwrap();
        assert_eq!(doc.sources, vec![tokyo]);
        assert_eq!(doc.root[0], NodeId(10));
        assert!(h.undo(&mut doc).unwrap());
        assert_eq!(doc, before);
        assert!(h.redo(&mut doc).unwrap());
        assert_eq!(doc.sources.len(), 1);
        // A batch that fails midway changes nothing.
        let before = doc.clone();
        let bad = Command::Batch(vec![Command::Remove { id: NodeId(10) }, Command::Remove { id: NodeId(10) }]);
        assert!(bad.apply(&mut doc).is_err());
        assert_eq!(doc, before);
    }

    #[test]
    fn group_children_survive_updates() {
        let mut doc = sample();
        let mut g = doc.node(NodeId(2)).unwrap().clone();
        g.name = "Renamed".into();
        g.content = Content::Group { children: vec![] };
        Command::Update { node: g }.apply(&mut doc).unwrap();
        assert_eq!(doc.node(NodeId(2)).unwrap().content.children(), &[NodeId(3)]);
    }
}
