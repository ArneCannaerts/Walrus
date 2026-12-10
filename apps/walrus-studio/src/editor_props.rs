//! The property panel of the editor. It draws whatever the schema lists for
//! the selected layer (see `walrus_editor::schema`), so a new property
//! needs no code here.
//!
//! Edits go to the layer while a control is being used (a drag, typing) as
//! one gesture, and become a single undo step when the control is let go.

use crate::ui_util::{from_color32, to_color32};
use eframe::egui;
use glam::Vec2;
use walrus_editor::Editor;
use walrus_editor::masks::{self, NewMask};
use walrus_editor::schema::{self, Field, Kind, Value};
use walrus_scene::document::{AssetId, Content, MaskSource, Node, NodeId};

/// What the panel remembers between frames.
#[derive(Debug, Default)]
pub struct PropsState {
    /// The panel started the running gesture (rather than a drag on the canvas).
    gesture: bool,
    gesture_node: Option<NodeId>,
    /// The mask whose section is open, so the canvas can outline it.
    pub open_mask: Option<usize>,
}

#[derive(Default)]
struct Flags {
    changed: bool,
    done: bool,
}

enum Action {
    Add(NewMask),
    Remove(usize),
    Shift(usize, i32),
}

/// Ends the panel's gesture, if it has one running.
pub fn finish(editor: &mut Editor, state: &mut PropsState) -> Option<String> {
    let running = state.gesture && editor.gesture_running();
    state.gesture = false;
    state.gesture_node = None;
    if running { editor.end_gesture().err() } else { None }
}

/// Draws the panel for `id`. Returns the problems to tell the user about.
pub fn show(ui: &mut egui::Ui, editor: &mut Editor, id: NodeId, time: f64, box_size: Vec2, state: &mut PropsState) -> Vec<String> {
    let mut problems = Vec::new();
    if state.gesture && (state.gesture_node != Some(id) || !editor.gesture_running()) {
        problems.extend(finish(editor, state));
    }
    let Some(node) = editor.doc.node(id).cloned() else { return problems };
    let mut work = node.clone();
    let mut flags = Flags::default();
    let mut actions = Vec::new();

    ui.horizontal(|ui| {
        ui.strong(kind_name(&node));
        ui.weak(format!("({})", node.id));
    });
    if let Some(path) = node.content.asset().and_then(|a| editor.doc.asset(a)).map(|a| a.path.clone()) {
        ui.weak(path);
    }
    if !node.bindings.is_empty() {
        ui.colored_label(
            egui::Color32::from_rgb(240, 190, 110),
            format!("{} live-data binding(s) drive this layer; the values they set cannot be edited here.", node.bindings.len()),
        );
    }
    ui.add_space(4.0);

    egui::Grid::new(("props", id)).num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
        for field in schema::node_fields(&work) {
            let Some(value) = schema::get(&work, field.id, time) else { continue };
            ui.add_sized([96.0, 18.0], egui::Label::new(field.label).truncate()).on_hover_text(field.help);
            let (changed, done, value) = control(ui, (id, field.id, 0usize), &field, value);
            if changed {
                schema::set(&mut work, field.id, value, time);
                flags.changed = true;
            }
            flags.done |= done;
            if field.animatable {
                key_button(ui, &mut work, field.id, time, &mut flags);
            } else {
                ui.label("");
            }
            ui.end_row();
        }
    });

    ui.add_space(8.0);
    ui.separator();
    ui.strong("Masks");
    ui.weak("Limit where this layer shows. Masks combine in order, top to bottom.");
    let assets: Vec<(AssetId, String)> = editor
        .doc
        .assets
        .iter()
        .filter(|a| walrus_editor::asset_kind(&a.path) == walrus_editor::AssetKind::Image)
        .map(|a| (a.id, a.path.clone()))
        .collect();
    let others: Vec<(NodeId, String)> = editor.doc.nodes.iter().filter(|n| n.id != id).map(|n| (n.id, label_of(n))).collect();
    state.open_mask = None;
    for i in 0..work.masks.len() {
        let title = format!("{}. {}", i + 1, mask_name(&work.masks[i].source));
        let open = egui::CollapsingHeader::new(title).id_salt(("mask", id, i)).default_open(true).show(ui, |ui| {
            mask_body(ui, id, i, &mut work, time, &assets, &others, &mut flags, &mut actions);
        });
        if open.body_response.is_some() {
            state.open_mask = Some(i);
        }
    }
    ui.menu_button("Add mask", |ui| {
        for kind in [NewMask::Rectangle, NewMask::Ellipse, NewMask::LinearFade, NewMask::RadialFade, NewMask::Sweep] {
            if ui.button(kind.label()).clicked() {
                actions.push(Action::Add(kind));
                ui.close();
            }
        }
        ui.menu_button("Picture", |ui| {
            if assets.is_empty() {
                ui.weak("Add a picture to the scene first.");
            }
            for (asset, path) in &assets {
                if ui.button(path).clicked() {
                    actions.push(Action::Add(NewMask::Image(*asset)));
                    ui.close();
                }
            }
        });
        ui.menu_button("Another layer", |ui| {
            if others.is_empty() {
                ui.weak("There are no other layers.");
            }
            for (other, label) in &others {
                if ui.button(label).clicked() {
                    actions.push(Action::Add(NewMask::Layer(*other)));
                    ui.close();
                }
            }
        });
    });

    // Property edits: into the gesture while a control is in use.
    if flags.changed {
        if !editor.gesture_running() {
            editor.begin_gesture(&[id]);
            state.gesture = true;
            state.gesture_node = Some(id);
        }
        let new = work;
        editor.gesture_edit(|n, _| *n = new.clone());
    }
    let idle = !ui.input(|i| i.pointer.any_down()) && ui.memory(|m| m.focused().is_none());
    if state.gesture && (flags.done || idle) {
        problems.extend(finish(editor, state));
    }

    for action in actions {
        problems.extend(finish(editor, state));
        let result = match action {
            Action::Add(kind) => editor.edit(id, |n| n.masks.push(masks::make(kind, box_size))),
            Action::Remove(i) => editor.edit(id, |n| {
                masks::remove(n, i);
            }),
            Action::Shift(i, d) => editor.edit(id, |n| {
                masks::shift(n, i, d);
            }),
        };
        problems.extend(result.err());
    }
    problems
}

fn kind_name(n: &Node) -> &'static str {
    match n.content {
        Content::Group { .. } => "Group",
        Content::Solid { .. } => "Rectangle",
        Content::Image { .. } => "Picture",
        Content::AnimatedImage { .. } => "Animated picture",
        Content::Video { .. } => "Video",
        Content::Text { .. } => "Text",
    }
}

pub fn label_of(n: &Node) -> String {
    if n.name.trim().is_empty() { format!("{} {}", kind_name(n), n.id.0) } else { n.name.clone() }
}

fn mask_name(s: &MaskSource) -> &'static str {
    match s {
        MaskSource::Shape { .. } => "Shape mask",
        MaskSource::Gradient { .. } => "Gradient mask",
        MaskSource::Image { .. } => "Picture mask",
        MaskSource::Layer { .. } => "Layer mask",
    }
}

#[allow(clippy::too_many_arguments)]
fn mask_body(
    ui: &mut egui::Ui,
    id: NodeId,
    i: usize,
    work: &mut Node,
    time: f64,
    assets: &[(AssetId, String)],
    others: &[(NodeId, String)],
    flags: &mut Flags,
    actions: &mut Vec<Action>,
) {
    let count = work.masks.len();
    ui.horizontal(|ui| {
        if ui.add_enabled(i > 0, egui::Button::new("Up").small()).clicked() {
            actions.push(Action::Shift(i, -1));
        }
        if ui.add_enabled(i + 1 < count, egui::Button::new("Down").small()).clicked() {
            actions.push(Action::Shift(i, 1));
        }
        if ui.add(egui::Button::new("Remove").small()).clicked() {
            actions.push(Action::Remove(i));
        }
    });
    // Which picture or layer a mask reads.
    match &mut work.masks[i].source {
        MaskSource::Image { asset, .. } => {
            let current = assets.iter().find(|(a, _)| a == asset).map_or("(missing)".to_owned(), |(_, p)| p.clone());
            egui::ComboBox::from_id_salt(("mask-asset", id, i)).selected_text(current).show_ui(ui, |ui| {
                for (a, path) in assets {
                    if ui.selectable_value(asset, *a, path).clicked() {
                        flags.changed = true;
                        flags.done = true;
                    }
                }
            });
        }
        MaskSource::Layer { node, .. } => {
            let current = others.iter().find(|(n, _)| n == node).map_or("(missing)".to_owned(), |(_, l)| l.clone());
            egui::ComboBox::from_id_salt(("mask-layer", id, i)).selected_text(current).show_ui(ui, |ui| {
                for (n, label) in others {
                    if ui.selectable_value(node, *n, label).clicked() {
                        flags.changed = true;
                        flags.done = true;
                    }
                }
            });
        }
        _ => {}
    }
    egui::Grid::new(("mask-props", id, i)).num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
        for field in schema::mask_fields(&work.masks[i]) {
            let Some(value) = schema::get_mask(&work.masks[i], field.id, time) else { continue };
            ui.add_sized([96.0, 18.0], egui::Label::new(field.label).truncate()).on_hover_text(field.help);
            let (changed, done, value) = control(ui, (id, field.id, i + 1), &field, value);
            if changed {
                schema::set_mask(&mut work.masks[i], field.id, value, time);
                flags.changed = true;
            }
            flags.done |= done;
            if field.animatable {
                // The keyframe helpers work on the mask itself.
                let mut holder = work.masks[i].clone();
                let mut dummy = Flags::default();
                key_button_mask(ui, &mut holder, field.id, time, &mut dummy);
                if dummy.changed {
                    work.masks[i] = holder;
                    flags.changed = true;
                    flags.done = true;
                }
            } else {
                ui.label("");
            }
            ui.end_row();
        }
    });
}

/// One control for `value`. Returns whether it changed, whether the change
/// is finished (a click, a typed value left, the end of a drag), and the new value.
fn control(ui: &mut egui::Ui, salt: (NodeId, &'static str, usize), field: &Field, mut value: Value) -> (bool, bool, Value) {
    let mut changed = false;
    let mut done = false;
    let note = |r: &egui::Response, changed: &mut bool, done: &mut bool| {
        if r.changed() {
            *changed = true;
        }
        if crate::ui_util::committed(r) {
            *done = true;
        }
    };
    match (&mut value, field.kind) {
        (Value::Float(v), Kind::Float { min, max, speed, unit }) => {
            let r = ui.add(egui::DragValue::new(v).speed(speed).range(min..=max).suffix(unit).max_decimals(3));
            note(&r, &mut changed, &mut done);
        }
        (Value::Vec2(v), Kind::Vec2 { min, max, speed }) => {
            ui.horizontal(|ui| {
                for (axis, label) in [(0, "x "), (1, "y ")] {
                    let r = ui.add(egui::DragValue::new(&mut v[axis]).speed(speed).range(min..=max).prefix(label).max_decimals(3));
                    note(&r, &mut changed, &mut done);
                }
            });
        }
        (Value::Color(c), Kind::Color) => {
            let mut c32 = to_color32(*c);
            let r = ui.color_edit_button_srgba(&mut c32);
            if r.changed() {
                *c = from_color32(c32);
                changed = true;
            }
        }
        (Value::Bool(b), Kind::Bool) => {
            let r = ui.checkbox(b, "");
            if r.changed() {
                changed = true;
                done = true;
            }
        }
        (Value::Text(s), Kind::Text { multiline }) => {
            let r = if multiline {
                ui.add(egui::TextEdit::multiline(s).desired_rows(3).desired_width(150.0))
            } else {
                ui.add(egui::TextEdit::singleline(s).desired_width(150.0))
            };
            note(&r, &mut changed, &mut done);
        }
        (Value::Choice(i), Kind::Choice(list)) => {
            egui::ComboBox::from_id_salt(salt).selected_text(list[*i.min(&mut (list.len() - 1))]).show_ui(ui, |ui| {
                for (n, name) in list.iter().enumerate() {
                    if ui.selectable_value(i, n, *name).clicked() {
                        changed = true;
                        done = true;
                    }
                }
            });
        }
        _ => {
            ui.weak("?");
        }
    }
    (changed, done, value)
}

/// The diamond that starts, adds to and removes from an animation.
fn diamond(ui: &mut egui::Ui, animated: bool, keyed: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    let c = rect.center();
    let r = 6.0;
    let points = vec![c + egui::vec2(0.0, -r), c + egui::vec2(r, 0.0), c + egui::vec2(0.0, r), c + egui::vec2(-r, 0.0)];
    let accent = egui::Color32::from_rgb(76, 201, 240);
    let (fill, stroke) = match (animated, keyed) {
        (_, true) => (accent, egui::Stroke::new(1.0, accent)),
        (true, false) => (egui::Color32::TRANSPARENT, egui::Stroke::new(1.5, accent)),
        (false, _) => (egui::Color32::TRANSPARENT, egui::Stroke::new(1.0, egui::Color32::from_gray(110))),
    };
    ui.painter().add(egui::Shape::convex_polygon(points, fill, stroke));
    response
}

/// Keyframe control for a node property.
fn key_button(ui: &mut egui::Ui, node: &mut Node, id: &str, time: f64, flags: &mut Flags) {
    let (animated, keyed) = match schema::node_anim(node, id) {
        Some(a) => (a.is_animated(), a.has_key_at(time)),
        None => {
            ui.label("");
            return;
        }
    };
    let hint = match (animated, keyed) {
        (false, _) => "Animate: add a keyframe at the current time. Properties with keyframes follow them over time.",
        (true, true) => "Keyframe at this time. Click to remove it. Right-click to stop animating.",
        (true, false) => "Click to add a keyframe at this time with the value shown.",
    };
    let r = diamond(ui, animated, keyed).on_hover_text(hint);
    if r.clicked() {
        match (animated, keyed) {
            (false, _) => {
                if let Some(mut a) = schema::node_anim(node, id) {
                    a.animate(time);
                }
            }
            (true, true) => {
                if let Some(mut a) = schema::node_anim(node, id) {
                    a.remove_key(time);
                }
            }
            (true, false) => {
                if let Some(v) = schema::get(node, id, time) {
                    schema::set(node, id, v, time);
                }
            }
        }
        flags.changed = true;
        flags.done = true;
    }
    r.context_menu(|ui| {
        if animated && ui.button("Stop animating (keep this value)").clicked() {
            if let Some(mut a) = schema::node_anim(node, id) {
                a.freeze(time);
            }
            flags.changed = true;
            flags.done = true;
            ui.close();
        }
    });
}

/// The same, for a mask property.
fn key_button_mask(ui: &mut egui::Ui, mask: &mut walrus_scene::document::Mask, id: &str, time: f64, flags: &mut Flags) {
    let (animated, keyed) = match schema::mask_anim(mask, id) {
        Some(a) => (a.is_animated(), a.has_key_at(time)),
        None => {
            ui.label("");
            return;
        }
    };
    let r = diamond(ui, animated, keyed).on_hover_text(
        "Animate this property with keyframes. Click to add or remove a keyframe at the current time; right-click to stop animating.",
    );
    if r.clicked() {
        match (animated, keyed) {
            (false, _) => {
                if let Some(mut a) = schema::mask_anim(mask, id) {
                    a.animate(time);
                }
            }
            (true, true) => {
                if let Some(mut a) = schema::mask_anim(mask, id) {
                    a.remove_key(time);
                }
            }
            (true, false) => {
                if let Some(v) = schema::get_mask(mask, id, time) {
                    schema::set_mask(mask, id, v, time);
                }
            }
        }
        flags.changed = true;
    }
    r.context_menu(|ui| {
        if animated && ui.button("Stop animating (keep this value)").clicked() {
            if let Some(mut a) = schema::mask_anim(mask, id) {
                a.freeze(time);
            }
            flags.changed = true;
            ui.close();
        }
    });
}
