//! The document being edited, with its history and selection.

use glam::Vec2;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use walrus_core::{Animatable, Color};
use walrus_scene::command::{Command, History};
use walrus_scene::document::{Asset, AssetId, Content, Node, NodeId, SceneDocument, TextAlign};
use walrus_widgets::designs::{Spec, insert};

/// One line of the layer panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: NodeId,
    pub depth: usize,
    pub parent: Option<NodeId>,
    pub is_group: bool,
}

/// Where a dragged layer is dropped, in terms of the layer panel (front
/// layers on top).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// In front of the layer (above it in the panel), in the same group.
    Above(NodeId),
    /// Behind the layer, in the same group.
    Below(NodeId),
    /// Inside a group, in front of its other layers.
    Into(NodeId),
}

#[derive(Debug)]
pub struct Editor {
    pub doc: SceneDocument,
    pub selection: Vec<NodeId>,
    history: History,
    saved: SceneDocument,
    /// While a gesture runs: the nodes as they were when it began.
    gesture: Vec<Node>,
    /// Goes up whenever the scene changes, for whoever must redraw it.
    revision: u64,
}

type Done<T = ()> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Editor {
    pub fn new(doc: SceneDocument) -> Editor {
        Editor { saved: doc.clone(), doc, selection: Vec::new(), history: History::default(), gesture: Vec::new(), revision: 0 }
    }

    /// Changes since the last save (or since opening).
    pub fn dirty(&self) -> bool {
        self.doc != self.saved
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.doc.clone();
    }

    /// A number that changes whenever the scene does (edits, undo, redo and
    /// every step of a gesture).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Runs one edit as one undo step.
    pub fn run(&mut self, cmd: Command) -> Done {
        self.cancel_gesture();
        self.revision += 1;
        self.history.apply_if_changed(&mut self.doc, cmd).map_err(err)?;
        self.prune_selection();
        Ok(())
    }

    pub fn undo(&mut self) -> Done<bool> {
        self.cancel_gesture();
        self.revision += 1;
        let done = self.history.undo(&mut self.doc).map_err(err)?;
        self.prune_selection();
        Ok(done)
    }

    pub fn redo(&mut self) -> Done<bool> {
        self.cancel_gesture();
        self.revision += 1;
        let done = self.history.redo(&mut self.doc).map_err(err)?;
        self.prune_selection();
        Ok(done)
    }

    fn prune_selection(&mut self) {
        let doc = &self.doc;
        self.selection.retain(|id| doc.node(*id).is_some());
    }

    pub fn select(&mut self, id: NodeId, extend: bool) {
        if extend {
            match self.selection.iter().position(|s| *s == id) {
                Some(i) => {
                    self.selection.remove(i);
                }
                None => self.selection.push(id),
            }
        } else {
            self.selection = vec![id];
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// The single selected node, if exactly one is.
    pub fn only_selected(&self) -> Option<NodeId> {
        (self.selection.len() == 1).then(|| self.selection[0])
    }

    // ---- editing one node ----

    /// Changes a node's properties as one undo step. Nothing happens (and no
    /// step is recorded) if `change` leaves it as it was.
    pub fn edit(&mut self, id: NodeId, change: impl FnOnce(&mut Node)) -> Done {
        let mut node = self.doc.node(id).ok_or_else(|| format!("{id} does not exist"))?.clone();
        let before = node.clone();
        change(&mut node);
        if node == before {
            return Ok(());
        }
        self.run(Command::Update { node })
    }

    /// Starts a drag or a slider move on these nodes: the changes made until
    /// [`end_gesture`](Self::end_gesture) become one undo step.
    pub fn begin_gesture(&mut self, ids: &[NodeId]) {
        self.cancel_gesture();
        self.gesture = ids.iter().filter_map(|id| self.doc.node(*id).cloned()).collect();
    }

    /// Changes the nodes of the running gesture without recording a step.
    /// `change` gets each node and a copy of it from when the gesture began,
    /// so a drag can be worked out from where it started.
    pub fn gesture_edit(&mut self, mut change: impl FnMut(&mut Node, &Node)) {
        self.revision += 1;
        for original in &self.gesture {
            if let Some(n) = self.doc.node_mut(original.id) {
                change(n, original);
            }
        }
    }

    /// Records the gesture as one step (nothing if it changed nothing).
    pub fn end_gesture(&mut self) -> Done {
        let originals = std::mem::take(&mut self.gesture);
        let mut changed = Vec::new();
        for before in originals {
            let Some(after) = self.doc.node(before.id).cloned() else { continue };
            if after != before {
                changed.push((before, after));
            }
        }
        if changed.is_empty() {
            return Ok(());
        }
        // Put the nodes back, then apply the change as a command so that it
        // is checked and has an inverse.
        for (before, _) in &changed {
            *self.doc.node_mut(before.id).expect("checked above") = before.clone();
        }
        let cmds: Vec<Command> = changed.into_iter().map(|(_, node)| Command::Update { node }).collect();
        if cmds.len() == 1 { self.run(cmds.into_iter().next().expect("one")) } else { self.run(Command::Batch(cmds)) }
    }

    /// Puts the nodes back as they were when the gesture began.
    pub fn cancel_gesture(&mut self) {
        let originals = std::mem::take(&mut self.gesture);
        if originals.is_empty() {
            return;
        }
        self.revision += 1;
        for before in originals {
            if let Some(n) = self.doc.node_mut(before.id) {
                *n = before;
            }
        }
    }

    pub fn gesture_running(&self) -> bool {
        !self.gesture.is_empty()
    }

    // ---- adding ----

    /// Where new nodes go: inside the selected group, else at the top level;
    /// in front of what is there.
    fn insertion_point(&self) -> (Option<NodeId>, usize) {
        if let Some(id) = self.only_selected()
            && let Some(Node { content: Content::Group { children }, .. }) = self.doc.node(id)
        {
            return (Some(id), children.len());
        }
        (None, self.doc.root.len())
    }

    fn add(&mut self, mut node: Node, name: &str) -> Done<NodeId> {
        let id = node.id;
        if node.name.is_empty() {
            node.name = name.to_owned();
        }
        let (parent, index) = self.insertion_point();
        self.run(Command::Insert { parent, index, nodes: vec![node] })?;
        self.selection = vec![id];
        Ok(id)
    }

    pub fn add_solid(&mut self, at: Vec2, color: Color) -> Done<NodeId> {
        let mut n =
            Node::new(self.doc.next_node_id(), Content::Solid { size: Vec2::new(400.0, 300.0), color: Animatable::Constant(color) });
        n.transform.position = Animatable::Constant(at);
        self.add(n, "Rectangle")
    }

    pub fn add_text(&mut self, at: Vec2, text: &str) -> Done<NodeId> {
        let mut n = Node::new(
            self.doc.next_node_id(),
            Content::Text {
                text: text.to_owned(),
                family: "sans-serif".into(),
                font: None,
                weight: 400,
                italic: false,
                size: 96.0,
                color: Animatable::Constant(Color::WHITE),
                align: TextAlign::Center,
                width: None,
                line_height: 1.2,
            },
        );
        n.transform.position = Animatable::Constant(at);
        self.add(n, "Text")
    }

    pub fn add_group(&mut self) -> Done<NodeId> {
        let n = Node::new(self.doc.next_node_id(), Content::Group { children: Vec::new() });
        self.add(n, "Group")
    }

    /// A node that shows `asset`. The kind of node follows the file.
    pub fn add_asset_node(&mut self, asset: AssetId, at: Vec2) -> Done<NodeId> {
        let path = self.doc.asset(asset).ok_or_else(|| format!("{asset} does not exist"))?.path.clone();
        let content = match asset_kind(&path) {
            AssetKind::Video => Content::Video { asset, size: None, crop: None },
            AssetKind::Image => Content::Image { asset, size: None, crop: None },
            AssetKind::Other => return Err(format!("{path} is not a picture or a video")),
        };
        let mut n = Node::new(self.doc.next_node_id(), content);
        n.transform.position = Animatable::Constant(at);
        let name = Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.add(n, &name)
    }

    /// Makes a file of the scene's folder known to the scene (reusing the
    /// entry if it is already there).
    pub fn register_asset(&mut self, relative_path: &str) -> Done<AssetId> {
        if let Some(a) = self.doc.assets.iter().find(|a| a.path.eq_ignore_ascii_case(relative_path)) {
            return Ok(a.id);
        }
        let id = AssetId(self.doc.assets.iter().map(|a| a.id.0 + 1).max().unwrap_or(0));
        self.run(Command::AddAsset(Asset { id, path: relative_path.to_owned() }))?;
        Ok(id)
    }

    /// Places a clock or other widget design at `at`.
    pub fn add_widget(&mut self, spec: &Spec, at: Vec2) -> Done<NodeId> {
        let cmd = insert(spec, &self.doc, at);
        // The widget's root is the first node it inserts.
        let root = first_inserted(&cmd).unwrap_or_else(|| self.doc.next_node_id());
        self.run(cmd)?;
        self.selection = vec![root];
        Ok(root)
    }

    // ---- arranging ----

    /// The selected nodes minus those inside another selected node.
    fn top_selected(&self) -> Vec<NodeId> {
        let selected: HashSet<NodeId> = self.selection.iter().copied().collect();
        self.selection
            .iter()
            .copied()
            .filter(|id| {
                let mut cur = self.doc.parent_of(*id).flatten();
                while let Some(p) = cur {
                    if selected.contains(&p) {
                        return false;
                    }
                    cur = self.doc.parent_of(p).flatten();
                }
                true
            })
            .collect()
    }

    /// The selected layers that can be moved together: not inside another
    /// selected layer, and not locked.
    pub fn movable(&self) -> Vec<NodeId> {
        self.top_selected().into_iter().filter(|id| self.doc.node(*id).is_some_and(|n| !n.locked)).collect()
    }

    pub fn delete_selection(&mut self) -> Done {
        let ids = self.top_selected();
        if ids.is_empty() {
            return Ok(());
        }
        let cmds: Vec<Command> = ids.into_iter().map(|id| Command::Remove { id }).collect();
        self.run(Command::Batch(cmds))?;
        self.selection.clear();
        Ok(())
    }

    pub fn duplicate_selection(&mut self) -> Done {
        let ids = self.top_selected();
        if ids.is_empty() {
            return Ok(());
        }
        // Each copy gets ids after the ones before it, so they are made one
        // after another and undone together.
        let mut doc = self.doc.clone();
        let mut cmds = Vec::new();
        let mut copies = Vec::new();
        for id in ids {
            let cmd = Command::duplicate(&doc, id).map_err(err)?;
            if let Command::Insert { nodes, .. } = &cmd {
                copies.push(nodes[0].id);
            }
            cmd.clone().apply(&mut doc).map_err(err)?;
            cmds.push(cmd);
        }
        self.run(Command::Batch(cmds))?;
        self.selection = copies;
        Ok(())
    }

    /// Puts the selected nodes (which must share a group) into a new group
    /// that takes their place.
    pub fn group_selection(&mut self) -> Done {
        let ids = self.top_selected();
        if ids.is_empty() {
            return Ok(());
        }
        let parent = self.doc.parent_of(ids[0]).ok_or("the selection is not in the scene")?;
        if ids.iter().any(|id| self.doc.parent_of(*id) != Some(parent)) {
            return Err("Select layers from the same group to group them.".into());
        }
        let list: &[NodeId] = match parent {
            None => &self.doc.root,
            Some(p) => self.doc.node(p).map(|n| n.content.children()).unwrap_or_default(),
        };
        // In the order they are drawn; the group goes where the frontmost was.
        let mut members: Vec<(usize, NodeId)> = ids.iter().map(|id| (list.iter().position(|c| c == id).unwrap_or(0), *id)).collect();
        members.sort();
        let frontmost = members.last().map_or(0, |m| m.0);
        let group_id = self.doc.next_node_id();
        let mut group = Node::new(group_id, Content::Group { children: Vec::new() });
        group.name = "Group".into();
        // Put the group in front of the frontmost member, then move the
        // members in; the group ends up where the frontmost member was.
        let mut cmds = vec![Command::Insert { parent, index: frontmost + 1, nodes: vec![group] }];
        for (i, (_, id)) in members.iter().enumerate() {
            cmds.push(Command::Move { id: *id, parent: Some(group_id), index: i });
        }
        self.run(Command::Batch(cmds))?;
        self.selection = vec![group_id];
        Ok(())
    }

    /// Dissolves a group whose own placement does nothing (no move, rotation,
    /// scale, opacity, blend or mask), so nothing changes on screen.
    pub fn ungroup(&mut self, id: NodeId) -> Done {
        let node = self.doc.node(id).ok_or_else(|| format!("{id} does not exist"))?;
        let Content::Group { children } = &node.content else { return Err("Only groups can be ungrouped.".into()) };
        let mut probe = node.clone();
        probe.name.clear();
        probe.locked = false;
        let plain = Node::new(id, probe.content.clone());
        if probe != plain {
            return Err("This group is moved, scaled, faded or masked, which ungrouping would lose. Reset those first.".into());
        }
        if self.doc.nodes.iter().any(|n| n.mask_layers().any(|m| m == id)) {
            return Err("A mask reads this group.".into());
        }
        let parent = self.doc.parent_of(id).ok_or("the group is not in the scene")?;
        let list: &[NodeId] = match parent {
            None => &self.doc.root,
            Some(p) => self.doc.node(p).map(|n| n.content.children()).unwrap_or_default(),
        };
        let at = list.iter().position(|c| *c == id).unwrap_or(0);
        let mut cmds: Vec<Command> =
            children.iter().enumerate().map(|(i, c)| Command::Move { id: *c, parent, index: at + 1 + i }).collect();
        cmds.push(Command::Remove { id });
        let kids = children.clone();
        self.run(Command::Batch(cmds))?;
        self.selection = kids;
        Ok(())
    }

    /// Moves a layer as dropped in the layer panel.
    pub fn move_to(&mut self, id: NodeId, target: DropTarget) -> Done {
        let (parent, index) = match target {
            DropTarget::Into(group) => {
                let Some(Node { content: Content::Group { children }, .. }) = self.doc.node(group) else {
                    return Err("Layers can only be dropped into groups.".into());
                };
                (Some(group), children.iter().filter(|c| **c != id).count())
            }
            DropTarget::Above(other) | DropTarget::Below(other) => {
                let parent = self.doc.parent_of(other).ok_or("the target is not in the scene")?;
                let list: Vec<NodeId> = match parent {
                    None => self.doc.root.clone(),
                    Some(p) => self.doc.node(p).map(|n| n.content.children().to_vec()).unwrap_or_default(),
                };
                let rest: Vec<NodeId> = list.into_iter().filter(|c| *c != id).collect();
                let at = rest.iter().position(|c| *c == other).ok_or("cannot drop a layer onto itself")?;
                // The panel lists front layers first, so "above" means later in the list.
                (parent, if matches!(target, DropTarget::Above(_)) { at + 1 } else { at })
            }
        };
        self.run(Command::Move { id, parent, index })
    }

    /// Brings a layer one step forward (`+1`) or back (`-1`) within its group.
    pub fn reorder(&mut self, id: NodeId, delta: i32) -> Done {
        let parent = self.doc.parent_of(id).ok_or("the layer is not in the scene")?;
        let list: &[NodeId] = match parent {
            None => &self.doc.root,
            Some(p) => self.doc.node(p).map(|n| n.content.children()).unwrap_or_default(),
        };
        let at = list.iter().position(|c| *c == id).unwrap_or(0) as i32;
        let new = (at + delta).clamp(0, list.len() as i32 - 1);
        if new == at {
            return Ok(());
        }
        self.run(Command::Move { id, parent, index: new as usize })
    }

    // ---- saving ----

    /// Changes the canvas (its size and background) as one step.
    pub fn set_canvas(&mut self, canvas: walrus_scene::document::Canvas) -> Done {
        self.run(Command::SetCanvas(canvas))
    }

    /// Writes `scene.json` to `folder` (made if needed), atomically.
    pub fn save(&mut self, folder: &Path) -> Done {
        self.doc.validate().map_err(err)?;
        std::fs::create_dir_all(folder).map_err(|e| format!("could not create {}: {e}", folder.display()))?;
        let file = folder.join("scene.json");
        let tmp = folder.join("scene.json.tmp");
        std::fs::write(&tmp, self.doc.to_json()).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &file).map_err(|e| format!("could not replace {}: {e}", file.display()))?;
        self.mark_saved();
        Ok(())
    }
}

fn first_inserted(cmd: &Command) -> Option<NodeId> {
    match cmd {
        Command::Insert { nodes, .. } => nodes.first().map(|n| n.id),
        Command::Batch(cmds) => cmds.iter().find_map(first_inserted),
        _ => None,
    }
}

/// The layer panel's lines, front layers first. Groups show their children
/// only when listed in `expanded`.
pub fn rows(doc: &SceneDocument, expanded: &HashSet<NodeId>) -> Vec<Row> {
    fn walk(doc: &SceneDocument, list: &[NodeId], parent: Option<NodeId>, depth: usize, expanded: &HashSet<NodeId>, out: &mut Vec<Row>) {
        for id in list.iter().rev() {
            let Some(n) = doc.node(*id) else { continue };
            let is_group = matches!(n.content, Content::Group { .. });
            out.push(Row { id: *id, depth, parent, is_group });
            if is_group && expanded.contains(id) {
                walk(doc, n.content.children(), Some(*id), depth + 1, expanded, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(doc, &doc.root, None, 0, expanded, &mut out);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    Image,
    Video,
    Other,
}

pub const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];
pub const VIDEO_EXTENSIONS: [&str; 7] = ["mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv"];

pub fn asset_kind(path: &str) -> AssetKind {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        AssetKind::Image
    } else if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        AssetKind::Video
    } else {
        AssetKind::Other
    }
}

/// Copies `source` into `scene_folder\assets\` under a name that is not
/// taken, and returns the path to put in the scene (`assets/name.ext`).
/// A file that is already in that folder is left where it is. Large files
/// are why this is a function of its own: callers can run it off the UI thread.
pub fn copy_asset(scene_folder: &Path, source: &Path) -> std::io::Result<String> {
    let assets = scene_folder.join("assets");
    std::fs::create_dir_all(&assets)?;
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) => (s.to_owned(), format!(".{e}")),
        None => (clean.clone(), String::new()),
    };
    let mut target: PathBuf = assets.join(&clean);
    let mut n = 2;
    while target.exists() {
        if same_file(&target, source) {
            return Ok(format!("assets/{}", target.file_name().expect("has a name").to_string_lossy()));
        }
        target = assets.join(format!("{stem}-{n}{ext}"));
        n += 1;
    }
    std::fs::copy(source, &target)?;
    Ok(format!("assets/{}", target.file_name().expect("has a name").to_string_lossy()))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_widgets::designs::Design;

    fn editor() -> Editor {
        Editor::new(SceneDocument::new(1920, 1080))
    }

    #[test]
    fn adding_selects_and_goes_in_front_and_into_a_selected_group() {
        let mut e = editor();
        let a = e.add_solid(Vec2::new(100.0, 100.0), Color::WHITE).unwrap();
        let g = e.add_group().unwrap();
        assert_eq!(e.selection, vec![g]);
        let t = e.add_text(Vec2::ZERO, "Hi").unwrap();
        // The group was selected, so the text went inside it.
        assert_eq!(e.doc.parent_of(t), Some(Some(g)));
        assert_eq!(e.doc.parent_of(a), Some(None));
        assert_eq!(e.doc.root, vec![a, g]);
        assert!(e.dirty());
        e.undo().unwrap();
        assert_eq!(e.doc.parent_of(t), None, "undo removes the text");
    }

    #[test]
    fn a_gesture_is_one_undo_step_and_cancelling_restores() {
        let mut e = editor();
        let a = e.add_solid(Vec2::ZERO, Color::WHITE).unwrap();
        e.mark_saved();
        e.begin_gesture(&[a]);
        for x in 1..=20 {
            e.gesture_edit(|n, _| n.transform.position = Animatable::Constant(Vec2::new(x as f32, 0.0)));
        }
        e.end_gesture().unwrap();
        assert_eq!(e.doc.node(a).unwrap().transform.position, Animatable::Constant(Vec2::new(20.0, 0.0)));
        e.undo().unwrap();
        assert_eq!(e.doc.node(a).unwrap().transform.position, Animatable::Constant(Vec2::ZERO));
        assert!(!e.dirty(), "one undo returned to the saved state");
        e.begin_gesture(&[a]);
        e.gesture_edit(|n, _| n.opacity = Animatable::Constant(0.2));
        e.cancel_gesture();
        assert_eq!(e.doc.node(a).unwrap().opacity, Animatable::Constant(1.0));
        // A gesture that changes nothing records nothing.
        e.undo().unwrap();
        assert!(!e.can_undo());
        e.begin_gesture(&[a]);
        e.end_gesture().unwrap();
        assert!(!e.can_undo());
    }

    #[test]
    fn a_gesture_on_several_nodes_is_one_step_and_the_revision_moves() {
        let mut e = editor();
        let a = e.add_solid(Vec2::new(10.0, 10.0), Color::WHITE).unwrap();
        let b = e.add_solid(Vec2::new(20.0, 20.0), Color::WHITE).unwrap();
        let start = e.revision();
        e.begin_gesture(&[a, b]);
        e.gesture_edit(|n, original| {
            n.transform.position = Animatable::Constant(original.transform.position.value_at(0.0) + Vec2::new(5.0, 0.0));
        });
        assert!(e.revision() > start);
        e.end_gesture().unwrap();
        assert_eq!(e.doc.node(b).unwrap().transform.position, Animatable::Constant(Vec2::new(25.0, 20.0)));
        e.undo().unwrap();
        assert_eq!(e.doc.node(a).unwrap().transform.position, Animatable::Constant(Vec2::new(10.0, 10.0)));
        assert_eq!(e.doc.node(b).unwrap().transform.position, Animatable::Constant(Vec2::new(20.0, 20.0)), "both nodes in one step");
    }

    #[test]
    fn group_ungroup_duplicate_delete_and_reorder() {
        let mut e = editor();
        let a = e.add_solid(Vec2::new(1.0, 0.0), Color::WHITE).unwrap();
        let b = e.add_solid(Vec2::new(2.0, 0.0), Color::WHITE).unwrap();
        let c = e.add_solid(Vec2::new(3.0, 0.0), Color::WHITE).unwrap();
        e.selection = vec![a, c];
        e.group_selection().unwrap();
        let g = e.only_selected().unwrap();
        assert_eq!(e.doc.root, vec![b, g]);
        assert_eq!(e.doc.node(g).unwrap().content.children(), &[a, c], "drawing order kept");
        e.ungroup(g).unwrap();
        assert_eq!(e.doc.root.len(), 3);
        assert_eq!(e.selection, vec![a, c]);
        e.undo().unwrap();
        e.undo().unwrap();
        assert_eq!(e.doc.root, vec![a, b, c]);

        e.selection = vec![b];
        e.duplicate_selection().unwrap();
        assert_eq!(e.doc.root.len(), 4);
        let copy = e.only_selected().unwrap();
        assert_ne!(copy, b);
        e.reorder(copy, -1).unwrap();
        assert_eq!(e.doc.root.iter().position(|n| *n == copy), Some(1));
        e.selection = vec![copy, b];
        e.delete_selection().unwrap();
        assert_eq!(e.doc.root, vec![a, c]);
        assert!(e.selection.is_empty());
        e.undo().unwrap();
        assert_eq!(e.doc.root.len(), 4);
    }

    #[test]
    fn ungrouping_a_moved_group_is_refused() {
        let mut e = editor();
        let g = e.add_group().unwrap();
        e.edit(g, |n| n.transform.position = Animatable::Constant(Vec2::new(5.0, 5.0))).unwrap();
        assert!(e.ungroup(g).unwrap_err().contains("moved"));
        assert!(e.ungroup(NodeId(999)).is_err());
    }

    #[test]
    fn drops_follow_the_panel_front_first() {
        let mut e = editor();
        let a = e.add_solid(Vec2::ZERO, Color::WHITE).unwrap();
        let b = e.add_solid(Vec2::ZERO, Color::WHITE).unwrap();
        let c = e.add_solid(Vec2::ZERO, Color::WHITE).unwrap();
        // Panel shows c, b, a. Drop a above c: it becomes the frontmost.
        e.move_to(a, DropTarget::Above(c)).unwrap();
        assert_eq!(e.doc.root, vec![b, c, a]);
        // Drop a below b: it becomes the backmost.
        e.move_to(a, DropTarget::Below(b)).unwrap();
        assert_eq!(e.doc.root, vec![a, b, c]);
        e.clear_selection();
        let g = e.add_group().unwrap();
        e.move_to(b, DropTarget::Into(g)).unwrap();
        assert_eq!(e.doc.node(g).unwrap().content.children(), &[b]);
        assert!(e.move_to(a, DropTarget::Into(b)).is_err(), "only groups take layers");
        assert!(e.move_to(g, DropTarget::Into(g)).is_err(), "a group cannot go into itself");
        e.undo().unwrap();
        assert_eq!(e.doc.parent_of(b), Some(None));
    }

    #[test]
    fn rows_list_front_first_and_open_groups_on_request() {
        let mut e = editor();
        let a = e.add_solid(Vec2::ZERO, Color::WHITE).unwrap();
        let g = e.add_group().unwrap();
        let inner = e.add_solid(Vec2::ZERO, Color::WHITE).unwrap();
        let closed = rows(&e.doc, &HashSet::new());
        assert_eq!(closed.iter().map(|r| r.id).collect::<Vec<_>>(), vec![g, a]);
        let open = rows(&e.doc, &HashSet::from([g]));
        assert_eq!(open.iter().map(|r| (r.id, r.depth)).collect::<Vec<_>>(), vec![(g, 0), (inner, 1), (a, 0)]);
    }

    #[test]
    fn widgets_arrive_with_their_sources_as_one_step() {
        let mut e = editor();
        let root = e.add_widget(&Spec::new(Design::Digital { seconds: true, date: true }), Vec2::new(960.0, 540.0)).unwrap();
        assert_eq!(e.selection, vec![root]);
        assert!(e.doc.nodes.len() > 1);
        e.undo().unwrap();
        assert!(e.doc.nodes.is_empty() && e.doc.sources.is_empty());
    }

    #[test]
    fn assets_are_copied_once_and_registered_once() {
        let dir = std::env::temp_dir().join(format!("walrus-editor-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/My Photo.PNG"), b"x").unwrap();
        let rel = copy_asset(&dir.join("scene"), &dir.join("src/My Photo.PNG")).unwrap();
        assert_eq!(rel, "assets/My_Photo.PNG");
        // Same file again: the same copy. A different file with the same name: a new name.
        assert_eq!(copy_asset(&dir.join("scene"), &dir.join("src/My Photo.PNG")).unwrap(), rel);
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::write(dir.join("other/My Photo.PNG"), b"y").unwrap();
        assert_eq!(copy_asset(&dir.join("scene"), &dir.join("other/My Photo.PNG")).unwrap(), "assets/My_Photo-2.PNG");

        let mut e = editor();
        let id = e.register_asset(&rel).unwrap();
        assert_eq!(e.register_asset(&rel).unwrap(), id);
        let n = e.add_asset_node(id, Vec2::new(10.0, 10.0)).unwrap();
        assert!(matches!(e.doc.node(n).unwrap().content, Content::Image { .. }));
        e.clear_selection();
        let v = e.register_asset("assets/clip.mp4").unwrap();
        let vn = e.add_asset_node(v, Vec2::ZERO).unwrap();
        assert!(matches!(e.doc.node(vn).unwrap().content, Content::Video { .. }));
        let other = e.register_asset("assets/readme.txt").unwrap();
        assert!(e.add_asset_node(other, Vec2::ZERO).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_writes_the_scene_and_resets_dirty() {
        let dir = std::env::temp_dir().join(format!("walrus-editor-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = editor();
        e.add_text(Vec2::new(960.0, 540.0), "Hello").unwrap();
        assert!(e.dirty());
        e.save(&dir.join("hello")).unwrap();
        assert!(!e.dirty());
        let back = SceneDocument::from_json(&std::fs::read_to_string(dir.join("hello/scene.json")).unwrap()).unwrap();
        assert_eq!(back, e.doc);
        assert!(!dir.join("hello/scene.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A small deterministic generator, so the random test is repeatable.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    #[test]
    fn any_sequence_of_edits_undoes_to_the_start_and_redoes_to_the_end() {
        for seed in 1..=12u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut e = editor();
            let start = e.doc.clone();
            let mut applied = 0;
            for _ in 0..60 {
                let ids: Vec<NodeId> = e.doc.nodes.iter().map(|n| n.id).collect();
                let pick = |rng: &mut Rng| ids.get(rng.below(ids.len())).copied();
                let before = e.doc.clone();
                let result = match rng.below(11) {
                    0 => e.add_solid(Vec2::new(rng.below(1900) as f32, rng.below(1000) as f32), Color::WHITE).map(drop),
                    1 => e.add_text(Vec2::ZERO, "x").map(drop),
                    2 => e.add_group().map(drop),
                    3 => {
                        pick(&mut rng).map_or(Ok(()), |id| e.edit(id, |n| n.opacity = Animatable::Constant(rng.below(100) as f32 / 100.0)))
                    }
                    4 => pick(&mut rng).map_or(Ok(()), |id| {
                        e.selection = vec![id];
                        e.duplicate_selection()
                    }),
                    5 => pick(&mut rng).map_or(Ok(()), |id| {
                        e.selection = vec![id];
                        e.delete_selection()
                    }),
                    6 => pick(&mut rng).map_or(Ok(()), |id| e.reorder(id, if rng.below(2) == 0 { 1 } else { -1 })),
                    7 => match (pick(&mut rng), pick(&mut rng)) {
                        (Some(a), Some(b)) => e.move_to(a, [DropTarget::Above(b), DropTarget::Below(b), DropTarget::Into(b)][rng.below(3)]),
                        _ => Ok(()),
                    },
                    8 => {
                        if let (Some(a), Some(b)) = (pick(&mut rng), pick(&mut rng)) {
                            e.selection = vec![a, b];
                            e.group_selection()
                        } else {
                            Ok(())
                        }
                    }
                    9 => pick(&mut rng).map_or(Ok(()), |id| e.ungroup(id)),
                    _ => pick(&mut rng).map_or(Ok(()), |id| {
                        e.begin_gesture(&[id]);
                        e.gesture_edit(|n, _| n.transform.rotation = Animatable::Constant(rng.below(360) as f32));
                        e.end_gesture()
                    }),
                };
                if result.is_err() {
                    assert_eq!(e.doc, before, "seed {seed}: a refused edit must leave the scene as it was");
                } else if e.doc != before {
                    applied += 1;
                }
                e.doc.validate().unwrap_or_else(|er| panic!("seed {seed}: {er}"));
            }
            let end = e.doc.clone();
            for _ in 0..applied {
                assert!(e.undo().unwrap(), "seed {seed}");
            }
            assert_eq!(e.doc, start, "seed {seed}: undoing everything gives the scene we started with");
            for _ in 0..applied {
                assert!(e.redo().unwrap(), "seed {seed}");
            }
            assert_eq!(e.doc, end, "seed {seed}: redoing everything gives the scene we ended with");
        }
    }
}
