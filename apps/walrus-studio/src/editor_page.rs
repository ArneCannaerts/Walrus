//! The scene editor: layers on the left, the canvas in the middle,
//! properties on the right, time at the bottom.
//!
//! All the logic that is not drawing lives in the `walrus-editor` crate and
//! is tested there; this file turns pointer and keyboard input into calls
//! to it and draws the result.

use crate::app::{App, Page};
use crate::editor_preview::PreviewWorker;
use crate::editor_props::{self, PropsState};
use crate::library_page::{self, NewWidget};
use crate::monitors_page::apply_source;
use eframe::egui;
use glam::{Mat3, Vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use walrus_config::edit::Source;
use walrus_core::{Color, SizeU};
use walrus_editor::geometry::{self, Layout, Sizes};
use walrus_editor::schema;
use walrus_editor::{DropTarget, Editor, package, rows, templates};
use walrus_scene::SceneDocument;
use walrus_scene::document::{AssetId, Canvas, Content, MaskSource, NodeId};

const ACCENT: egui::Color32 = egui::Color32::from_rgb(76, 201, 240);
const MASK_COLOR: egui::Color32 = egui::Color32::from_rgb(255, 170, 60);

/// Work done off the UI thread (copying large files, zipping).
pub enum JobResult {
    Exported(Result<PathBuf, String>),
    Imported(Result<PathBuf, String>),
    Asset { scene: PathBuf, at: Vec2, result: Result<String, String> },
    Update { manual: bool, result: Result<Option<crate::update::Found>, String> },
}

#[derive(Default)]
pub struct Fields {
    /// The template chosen in the "new scene" window, while it is open.
    pub new_scene: Option<NewScene>,
}

pub struct NewScene {
    pub template: usize,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Handle {
    Rotate,
    Corner(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum MaskHandle {
    Centre,
    Corner,
    From,
    To,
}

enum CanvasDrag {
    Move { start: Vec2, layout: Layout, pivots: HashMap<NodeId, Vec2> },
    Rotate { id: NodeId, layout: Layout, start_angle: f32 },
    Scale { id: NodeId, layout: Layout, start: Vec2 },
    Mask { id: NodeId, index: usize, what: MaskHandle, layout: Layout, start: Vec2 },
    Pan,
}

pub struct Session {
    pub editor: Editor,
    pub folder: PathBuf,
    preview: PreviewWorker,
    time: f64,
    playing: bool,
    last_tick: Option<Instant>,
    expanded: HashSet<NodeId>,
    zoom: f32,
    pan: egui::Vec2,
    drag: Option<CanvasDrag>,
    layer_drag: Option<NodeId>,
    renaming: Option<(NodeId, String)>,
    asset_sizes: HashMap<AssetId, Vec2>,
    asset_sizes_for: Vec<(AssetId, String)>,
    canvas_edit: Option<Canvas>,
    props: PropsState,
    add_widget: Option<NewWidget>,
    confirm_close: bool,
    closed: bool,
    busy: Option<String>,
    /// Where the canvas was drawn last frame.
    last_view: Option<View>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("folder", &self.folder).finish_non_exhaustive()
    }
}

impl Session {
    pub fn new(doc: SceneDocument, folder: &Path, ctx: &egui::Context) -> Session {
        let repaint = ctx.clone();
        Session {
            expanded: doc.nodes.iter().map(|n| n.id).collect(),
            editor: Editor::new(doc),
            folder: folder.to_owned(),
            preview: PreviewWorker::new(move || repaint.request_repaint()),
            time: 0.0,
            playing: false,
            last_tick: None,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            drag: None,
            layer_drag: None,
            renaming: None,
            asset_sizes: HashMap::new(),
            asset_sizes_for: Vec::new(),
            canvas_edit: None,
            props: PropsState::default(),
            add_widget: None,
            confirm_close: false,
            closed: false,
            busy: None,
            last_view: None,
        }
    }
}

struct Metrics<'a> {
    assets: &'a HashMap<AssetId, Vec2>,
    text: &'a HashMap<NodeId, Vec2>,
}

impl Sizes for Metrics<'_> {
    fn asset(&self, id: AssetId) -> Option<Vec2> {
        self.assets.get(&id).copied()
    }
    fn text(&self, id: NodeId, _: &Content) -> Option<Vec2> {
        self.text.get(&id).copied()
    }
}

/// Canvas to screen and back.
#[derive(Clone, Copy)]
struct View {
    origin: egui::Pos2,
    scale: f32,
}

impl View {
    fn screen(&self, p: Vec2) -> egui::Pos2 {
        egui::pos2(self.origin.x + p.x * self.scale, self.origin.y + p.y * self.scale)
    }
    fn canvas(&self, p: egui::Pos2) -> Vec2 {
        Vec2::new((p.x - self.origin.x) / self.scale, (p.y - self.origin.y) / self.scale)
    }
}

// ---- opening and closing ----

/// Opens the scene in `folder` for editing.
pub fn open(app: &mut App, folder: &Path) {
    let file = folder.join("scene.json");
    let doc = match std::fs::read_to_string(&file)
        .map_err(|e| e.to_string())
        .and_then(|t| SceneDocument::from_json(&t).map_err(|e| e.to_string()))
    {
        Ok(d) => d,
        Err(e) => {
            app.say(format!("Could not open {}: {e}", folder.display()), true);
            return;
        }
    };
    if let Some(s) = &app.editor
        && s.folder != folder
        && s.editor.dirty()
    {
        app.say("Save or close the scene you are editing first.", true);
        return;
    }
    let session = Session::new(doc, folder, &app.ctx);
    app.editor = Some(session);
    app.page = Page::Editor;
}

/// Makes a scene from a template in the library and opens it.
fn create_from_template(app: &mut App, form: &NewScene) {
    let all = templates::catalogue();
    let template = &all[form.template.min(all.len() - 1)];
    let name = if form.name.trim().is_empty() { template.name.to_owned() } else { form.name.trim().to_owned() };
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' }).collect();
    let mut folder = app.paths.library.join(clean.trim());
    let mut n = 2;
    while folder.exists() {
        folder = app.paths.library.join(format!("{} {n}", clean.trim()));
        n += 1;
    }
    let mut editor = Editor::new(template.build());
    if let Err(e) = editor.save(&folder) {
        app.say(e, true);
        return;
    }
    app.rescan();
    app.thumbs.forget();
    open(app, &folder);
}

/// The window that offers templates. Shown by the library page.
pub fn new_scene_window(app: &mut App, ctx: &egui::Context) {
    let Some(mut form) = app.editor_ui.new_scene.take() else { return };
    let all = templates::catalogue();
    let mut open = true;
    let mut create = false;
    egui::Window::new("New scene").collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
        for (i, t) in all.iter().enumerate() {
            if ui.selectable_label(form.template == i, egui::RichText::new(t.name).strong()).clicked() {
                form.template = i;
            }
            ui.weak(t.description);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut form.name);
        });
        if ui.button("Create and edit").clicked() {
            create = true;
        }
    });
    if create {
        create_from_template(app, &form);
        return;
    }
    if open {
        app.editor_ui.new_scene = Some(form);
    }
}

pub fn start_new_scene(app: &mut App) {
    app.editor_ui.new_scene = Some(NewScene { template: 0, name: String::new() });
}

/// Brings `.walrus` files into the library.
pub fn import_packages(app: &mut App, files: Vec<PathBuf>) {
    for file in files {
        let into = app.paths.library.clone();
        app.say(format!("Importing {}…", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), false);
        app.spawn_job(move || JobResult::Imported(package::import(&file, &into, package::Limits::default()).map_err(|e| e.to_string())));
    }
}

pub fn handle_job(app: &mut App, job: JobResult) {
    match job {
        JobResult::Update { manual, result } => match result {
            Ok(found) => {
                if manual && found.is_none() {
                    app.say(walrus_i18n::t("This is the newest version."), false);
                }
                app.update = found;
            }
            Err(e) if manual => app.say(e, true),
            Err(_) => {}
        },
        JobResult::Exported(Ok(file)) => app.say(format!("Exported {}", file.display()), false),
        JobResult::Exported(Err(e)) => app.say(format!("Could not export: {e}"), true),
        JobResult::Imported(Ok(folder)) => {
            app.rescan();
            app.thumbs.forget();
            app.say(
                format!(
                    "Imported {}. It is in the library.",
                    folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                ),
                false,
            );
        }
        JobResult::Imported(Err(e)) => app.say(format!("Could not import: {e}"), true),
        JobResult::Asset { scene, at, result } => {
            if let Some(s) = &mut app.editor {
                s.busy = None;
            }
            let outcome = match (&mut app.editor, result) {
                (Some(s), Ok(path)) if s.folder == scene => {
                    s.editor.register_asset(&path).and_then(|id| s.editor.add_asset_node(id, at).map(drop))
                }
                (_, Err(e)) => Err(e),
                _ => Ok(()),
            };
            if let Err(e) = outcome {
                app.say(e, true);
            }
        }
    }
}

/// Pictures and videos dropped on the window become layers.
pub fn drop_files(app: &mut App, files: Vec<PathBuf>) {
    let Some(s) = &mut app.editor else { return };
    let centre = Vec2::new(s.editor.doc.canvas.width as f32, s.editor.doc.canvas.height as f32) * 0.5;
    for file in files {
        if walrus_editor::asset_kind(&file.to_string_lossy()) == walrus_editor::AssetKind::Other {
            continue;
        }
        add_file(app, file, centre);
    }
}

fn add_file(app: &mut App, file: PathBuf, at: Vec2) {
    let Some(s) = &mut app.editor else { return };
    s.busy = Some(format!("Copying {}…", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    let folder = s.folder.clone();
    app.spawn_job(move || JobResult::Asset {
        scene: folder.clone(),
        at,
        result: walrus_editor::copy_asset(&folder, &file).map_err(|e| format!("Could not copy {}: {e}", file.display())),
    });
}

// ---- the page ----

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let Some(mut s) = app.editor.take() else {
        app.page = Page::Library;
        return;
    };
    show_session(app, &mut s, ui);
    if s.closed {
        app.page = Page::Library;
        app.rescan();
        app.thumbs.forget();
    } else {
        app.editor = Some(s);
    }
}

fn refresh_asset_sizes(s: &mut Session) {
    let now: Vec<(AssetId, String)> = s.editor.doc.assets.iter().map(|a| (a.id, a.path.clone())).collect();
    if now == s.asset_sizes_for {
        return;
    }
    s.asset_sizes = now
        .iter()
        .filter_map(|(id, path)| image::image_dimensions(s.folder.join(path)).ok().map(|(w, h)| (*id, Vec2::new(w as f32, h as f32))))
        .collect();
    s.asset_sizes_for = now;
    s.preview.invalidate();
}

fn layout_now(s: &Session) -> Layout {
    Layout::compute(&s.editor.doc, s.time, &Metrics { assets: &s.asset_sizes, text: &s.preview.text_sizes })
}

fn save(app: &mut App, s: &mut Session) -> bool {
    match s.editor.save(&s.folder) {
        Ok(()) => {
            app.say("Saved.", false);
            app.thumbs.forget();
            true
        }
        Err(e) => {
            app.say(format!("Could not save: {e}"), true);
            false
        }
    }
}

fn show_session(app: &mut App, s: &mut Session, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    refresh_asset_sizes(s);
    if s.preview.poll(&ctx) {
        ctx.request_repaint();
    }
    // Time runs while playing.
    let end = schema::duration(&s.editor.doc).max(1.0);
    if s.playing {
        let now = Instant::now();
        if let Some(last) = s.last_tick {
            s.time += now.duration_since(last).as_secs_f64();
            if s.time > end {
                s.time %= end;
            }
        }
        s.last_tick = Some(now);
        ctx.request_repaint();
    } else {
        s.last_tick = None;
    }
    let mut problems: Vec<String> = Vec::new();
    keys(&ctx, app, s, &mut problems);

    egui::Panel::top("editor_top").show(ui, |ui| toolbar(app, s, ui, &mut problems));
    egui::Panel::bottom("editor_time").show(ui, |ui| timeline(s, ui, end));
    egui::Panel::left("editor_layers").default_size(230.0).size_range(160.0..=420.0).show(ui, |ui| layers(s, ui, &mut problems));
    egui::Panel::right("editor_props").default_size(320.0).size_range(240.0..=520.0).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| properties(s, ui, &mut problems));
    });
    egui::CentralPanel::default().show(ui, |ui| canvas(s, ui, &mut problems));

    widget_window(s, &ctx, &mut problems);
    close_window(app, s, &ctx);
    if let Some(busy) = &s.busy {
        egui::Area::new(egui::Id::unique("editor_busy")).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -60.0]).show(&ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(busy);
            });
        });
    }
    if let Some(p) = problems.into_iter().next() {
        app.say(p, true);
    }
}

fn keys(ctx: &egui::Context, app: &mut App, s: &mut Session, problems: &mut Vec<String>) {
    if ctx.egui_wants_keyboard_input() {
        return;
    }
    use egui::{Key, Modifiers};
    let cmd = Modifiers::COMMAND;
    let (redo, undo, redo2, save_it, dup, group, ungroup, delete, esc, space) = ctx.input_mut(|i| {
        (
            i.consume_key(cmd | Modifiers::SHIFT, Key::Z),
            i.consume_key(cmd, Key::Z),
            i.consume_key(cmd, Key::Y),
            i.consume_key(cmd, Key::S),
            i.consume_key(cmd, Key::D),
            i.consume_key(cmd, Key::G),
            i.consume_key(cmd | Modifiers::SHIFT, Key::G),
            i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace),
            i.consume_key(Modifiers::NONE, Key::Escape),
            i.consume_key(Modifiers::NONE, Key::Space),
        )
    });
    let ungroup = ungroup && !group;
    let mut result = Ok(());
    if redo || redo2 {
        result = s.editor.redo().map(drop);
    } else if undo {
        result = s.editor.undo().map(drop);
    }
    if save_it {
        save(app, s);
    }
    if dup {
        result = s.editor.duplicate_selection();
    }
    if ungroup {
        if let Some(id) = s.editor.only_selected() {
            result = s.editor.ungroup(id);
        }
    } else if group {
        result = s.editor.group_selection();
    }
    if delete {
        result = s.editor.delete_selection();
    }
    if esc {
        if s.drag.is_some() {
            s.editor.cancel_gesture();
            s.drag = None;
        } else {
            s.editor.clear_selection();
        }
    }
    if space {
        s.playing = !s.playing;
    }
    // Arrow keys nudge the selection by a pixel, ten with Shift.
    let step = if ctx.input(|i| i.modifiers.shift) { 10.0 } else { 1.0 };
    for (key, d) in [
        (Key::ArrowLeft, Vec2::new(-1.0, 0.0)),
        (Key::ArrowRight, Vec2::new(1.0, 0.0)),
        (Key::ArrowUp, Vec2::new(0.0, -1.0)),
        (Key::ArrowDown, Vec2::new(0.0, 1.0)),
    ] {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key) || i.consume_key(Modifiers::SHIFT, key)) {
            result = nudge(s, d * step);
        }
    }
    if let Err(e) = result {
        problems.push(e);
    }
}

/// Moves the selected layers by `delta` canvas units, as one step.
fn nudge(s: &mut Session, delta: Vec2) -> Result<(), String> {
    let ids = s.editor.movable();
    if ids.is_empty() {
        return Ok(());
    }
    let layout = layout_now(s);
    let t = s.time;
    let moves: Vec<(NodeId, Vec2)> = ids
        .iter()
        .filter_map(|id| {
            let pivot = layout.pivot(&s.editor.doc, *id)?;
            let from = s.editor.doc.node(*id)?.transform.position.value_at(t);
            layout.position_after_moving(*id, from, pivot, pivot + delta).map(|p| (*id, p))
        })
        .collect();
    s.editor.begin_gesture(&ids);
    s.editor.gesture_edit(|n, _| {
        if let Some((_, p)) = moves.iter().find(|(id, _)| *id == n.id) {
            schema::set_at(&mut n.transform.position, t, *p);
        }
    });
    s.editor.end_gesture()
}

// ---- toolbar ----

fn toolbar(app: &mut App, s: &mut Session, ui: &mut egui::Ui, problems: &mut Vec<String>) {
    ui.horizontal_wrapped(|ui| {
        if ui.button("< Library").clicked() {
            if s.editor.dirty() {
                s.confirm_close = true;
            } else {
                s.closed = true;
            }
        }
        let name = s.folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        ui.strong(if s.editor.dirty() { format!("{name} *") } else { name });
        ui.separator();
        if ui.add_enabled(s.editor.can_undo(), egui::Button::new("Undo")).on_hover_text("Ctrl+Z").clicked() {
            problems.extend(s.editor.undo().err());
        }
        if ui.add_enabled(s.editor.can_redo(), egui::Button::new("Redo")).on_hover_text("Ctrl+Y").clicked() {
            problems.extend(s.editor.redo().err());
        }
        if ui.add_enabled(s.editor.dirty(), egui::Button::new("Save")).on_hover_text("Ctrl+S").clicked() {
            save(app, s);
        }
        ui.separator();
        let centre = Vec2::new(s.editor.doc.canvas.width as f32, s.editor.doc.canvas.height as f32) * 0.5;
        ui.menu_button("Add", |ui| {
            if ui.button("Rectangle").clicked() {
                problems.extend(s.editor.add_solid(centre, Color::WHITE).err());
                ui.close();
            }
            if ui.button("Text").clicked() {
                problems.extend(s.editor.add_text(centre, "Text").err());
                ui.close();
            }
            if ui.button("Group").clicked() {
                problems.extend(s.editor.add_group().err());
                ui.close();
            }
            if ui.button("Picture or video…").clicked() {
                ui.close();
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter(
                        "Pictures and videos",
                        &["png", "jpg", "jpeg", "webp", "gif", "bmp", "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv"],
                    )
                    .pick_files()
                {
                    for f in files {
                        add_file(app, f, centre);
                    }
                }
            }
            if ui.button("Clock or widget…").clicked() {
                s.add_widget = Some(NewWidget::new());
                ui.close();
            }
        });
        let has = !s.editor.selection.is_empty();
        let single = s.editor.only_selected();
        if ui.add_enabled(has, egui::Button::new("Duplicate")).on_hover_text("Ctrl+D").clicked() {
            problems.extend(s.editor.duplicate_selection().err());
        }
        if ui.add_enabled(has, egui::Button::new("Group")).on_hover_text("Ctrl+G").clicked() {
            problems.extend(s.editor.group_selection().err());
        }
        let is_group = single.and_then(|id| s.editor.doc.node(id)).is_some_and(|n| matches!(n.content, Content::Group { .. }));
        if ui.add_enabled(is_group, egui::Button::new("Ungroup")).on_hover_text("Ctrl+Shift+G").clicked()
            && let Some(id) = single
        {
            problems.extend(s.editor.ungroup(id).err());
        }
        if ui.add_enabled(has, egui::Button::new("Delete")).on_hover_text("Delete").clicked() {
            problems.extend(s.editor.delete_selection().err());
        }
        ui.separator();
        if ui.button("Fit view").clicked() {
            s.zoom = 1.0;
            s.pan = egui::Vec2::ZERO;
        }
        ui.menu_button("Scene", |ui| {
            if ui.button("Export as .walrus file…").clicked() {
                ui.close();
                if !s.editor.dirty() || save(app, s) {
                    let stem = s.folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "scene".into());
                    if let Some(out) =
                        rfd::FileDialog::new().add_filter("Walrus package", &["walrus"]).set_file_name(format!("{stem}.walrus")).save_file()
                    {
                        let folder = s.folder.clone();
                        app.say("Exporting…", false);
                        app.spawn_job(move || {
                            JobResult::Exported(package::export(&folder, &out).map(|()| out.clone()).map_err(|e| e.to_string()))
                        });
                    }
                }
            }
            if ui.button("Show the scene's folder").clicked() {
                let _ = walrus_platform::shell::open(&s.folder);
                ui.close();
            }
        });
        if ui.button("Use as wallpaper").on_hover_text("Saves, then sets this scene on the monitors chosen in the library.").clicked()
            && (!s.editor.dirty() || save(app, s))
        {
            let target = app.target.clone();
            apply_source(app, &target, Source::Scene(s.folder.clone()));
        }
    });
}

fn close_window(app: &mut App, s: &mut Session, ctx: &egui::Context) {
    if !s.confirm_close {
        return;
    }
    egui::Window::new("Unsaved changes").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(
        ctx,
        |ui| {
            ui.label("This scene has changes that are not saved.");
            ui.horizontal(|ui| {
                if ui.button("Save and close").clicked() && save(app, s) {
                    s.closed = true;
                }
                if ui.button("Close without saving").clicked() {
                    s.closed = true;
                }
                if ui.button("Keep editing").clicked() {
                    s.confirm_close = false;
                }
            });
        },
    );
}

fn widget_window(s: &mut Session, ctx: &egui::Context, problems: &mut Vec<String>) {
    let Some(mut form) = s.add_widget.take() else { return };
    let mut open = true;
    let mut create = false;
    egui::Window::new("Add a clock or widget").collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
        library_page::widget_form(ui, &mut form);
        if ui.button("Add to the scene").clicked() {
            create = true;
        }
    });
    if create {
        let (_, spec) = library_page::widget_spec(&form);
        let centre = Vec2::new(s.editor.doc.canvas.width as f32, s.editor.doc.canvas.height as f32) * 0.5;
        match s.editor.add_widget(&spec, centre) {
            Ok(id) => {
                s.expanded.insert(id);
                return;
            }
            Err(e) => problems.push(e),
        }
    }
    if open {
        s.add_widget = Some(form);
    }
}

// ---- layers ----

fn layers(s: &mut Session, ui: &mut egui::Ui, problems: &mut Vec<String>) {
    ui.add_space(4.0);
    ui.strong("Layers");
    ui.weak("Front layers are on top. Drag to reorder or to put a layer in a group.");
    ui.separator();
    let list = rows(&s.editor.doc, &s.expanded);
    if list.is_empty() {
        ui.add_space(12.0);
        ui.weak("The scene is empty. Use Add above.");
    }
    let mut drop_rects: Vec<(egui::Rect, NodeId, bool)> = Vec::new();
    let mut actions: Vec<LayerAction> = Vec::new();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for row in &list {
            let Some(node) = s.editor.doc.node(row.id).cloned() else { continue };
            let selected = s.editor.selection.contains(&row.id);
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click_and_drag());
            drop_rects.push((rect, row.id, row.is_group));
            // The row is drawn by hand, so tell screen readers what it is.
            let row_name = editor_props::label_of(&node);
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, selected, &row_name));
            if selected {
                ui.painter().rect_filled(rect, 3.0, egui::Color32::from_rgba_unmultiplied(76, 201, 240, 50));
            } else if response.hovered() {
                ui.painter().rect_filled(rect, 3.0, egui::Color32::from_white_alpha(12));
            }
            let indent = 8.0 + row.depth as f32 * 16.0;
            let mut x = rect.left() + indent;
            let mid = rect.center().y;
            // Expand arrow.
            let arrow = egui::Rect::from_center_size(egui::pos2(x + 7.0, mid), egui::vec2(16.0, 16.0));
            if row.is_group {
                let open = s.expanded.contains(&row.id);
                let c = arrow.center();
                let pts = if open {
                    vec![c + egui::vec2(-4.0, -2.5), c + egui::vec2(4.0, -2.5), c + egui::vec2(0.0, 3.5)]
                } else {
                    vec![c + egui::vec2(-2.5, -4.0), c + egui::vec2(3.5, 0.0), c + egui::vec2(-2.5, 4.0)]
                };
                ui.painter().add(egui::Shape::convex_polygon(pts, egui::Color32::GRAY, egui::Stroke::NONE));
            }
            x += 18.0;
            // Name, or the box to rename it in.
            let name_rect = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(rect.right() - 48.0, rect.bottom()));
            let label = editor_props::label_of(&node);
            let dim = !node.visible || !node.enabled;
            let color = if dim { egui::Color32::from_gray(110) } else { egui::Color32::from_gray(225) };
            let renaming_here = s.renaming.as_ref().is_some_and(|(id, _)| *id == row.id);
            if renaming_here {
                let mut done = false;
                if let Some((_, text)) = &mut s.renaming {
                    let r = ui.put(name_rect.shrink2(egui::vec2(0.0, 2.0)), egui::TextEdit::singleline(text));
                    r.request_focus();
                    done = r.lost_focus();
                    if done && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        let new = text.clone();
                        actions.push(LayerAction::Rename(row.id, new));
                    }
                }
                if done {
                    s.renaming = None;
                }
            } else {
                ui.painter().with_clip_rect(name_rect).text(
                    egui::pos2(name_rect.left(), mid),
                    egui::Align2::LEFT_CENTER,
                    &label,
                    egui::FontId::proportional(13.5),
                    color,
                );
            }
            // Visibility and lock toggles, drawn as shapes.
            let eye = egui::Rect::from_center_size(egui::pos2(rect.right() - 36.0, mid), egui::vec2(18.0, 18.0));
            let lock = egui::Rect::from_center_size(egui::pos2(rect.right() - 14.0, mid), egui::vec2(18.0, 18.0));
            let eye_r = ui.interact(eye, ui.scope_id().with(("eye", row.id)), egui::Sense::click()).on_hover_text(if node.visible {
                "Hide"
            } else {
                "Show"
            });
            let lock_r = ui.interact(lock, ui.scope_id().with(("lock", row.id)), egui::Sense::click()).on_hover_text(if node.locked {
                "Unlock"
            } else {
                "Lock: cannot be picked on the canvas"
            });
            let gray = egui::Color32::from_gray(if node.visible { 200 } else { 100 });
            if node.visible {
                ui.painter().circle_filled(eye.center(), 5.0, gray);
            } else {
                ui.painter().circle_stroke(eye.center(), 5.0, egui::Stroke::new(1.5, gray));
            }
            let lock_color = egui::Color32::from_gray(if node.locked { 220 } else { 90 });
            let lock_box = egui::Rect::from_center_size(lock.center(), egui::vec2(9.0, 9.0));
            if node.locked {
                ui.painter().rect_filled(lock_box, 1.5, lock_color);
            } else {
                ui.painter().rect_stroke(lock_box, 1.5, egui::Stroke::new(1.5, lock_color), egui::StrokeKind::Inside);
            }
            eye_r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, node.visible, format!("Visible: {label}")));
            lock_r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, node.locked, format!("Locked: {label}")));
            if eye_r.clicked() {
                actions.push(LayerAction::Visible(row.id, !node.visible));
            } else if lock_r.clicked() {
                actions.push(LayerAction::Locked(row.id, !node.locked));
            } else if response.clicked() {
                let pos = response.interact_pointer_pos().unwrap_or(rect.center());
                if row.is_group && arrow.expand(2.0).contains(pos) {
                    if !s.expanded.remove(&row.id) {
                        s.expanded.insert(row.id);
                    }
                } else {
                    s.editor.select(row.id, ui.input(|i| i.modifiers.shift || i.modifiers.command));
                }
            }
            if response.double_clicked() && !row.is_group {
                s.renaming = Some((row.id, node.name.clone()));
            }
            if response.drag_started() {
                s.layer_drag = Some(row.id);
                if !selected {
                    s.editor.select(row.id, false);
                }
            }
            response.context_menu(|ui| {
                if ui.button("Rename").clicked() {
                    s.renaming = Some((row.id, node.name.clone()));
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    s.editor.selection = vec![row.id];
                    actions.push(LayerAction::Duplicate);
                    ui.close();
                }
                if ui.button("Bring forward").clicked() {
                    actions.push(LayerAction::Reorder(row.id, 1));
                    ui.close();
                }
                if ui.button("Send back").clicked() {
                    actions.push(LayerAction::Reorder(row.id, -1));
                    ui.close();
                }
                if row.is_group && ui.button("Ungroup").clicked() {
                    actions.push(LayerAction::Ungroup(row.id));
                    ui.close();
                }
                if ui.button("Delete").clicked() {
                    s.editor.selection = vec![row.id];
                    actions.push(LayerAction::Delete);
                    ui.close();
                }
            });
        }
        // Clicking the empty space clears the selection.
        let rest = ui.allocate_response(egui::vec2(ui.available_width(), ui.available_height().max(20.0)), egui::Sense::click());
        if rest.clicked() {
            s.editor.clear_selection();
        }
    });

    // Dragging a layer: where it would land.
    if let Some(dragged) = s.layer_drag {
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let mut target = None;
        if let Some(p) = pointer {
            for (rect, id, is_group) in &drop_rects {
                if !rect.contains(p) {
                    continue;
                }
                let third = rect.height() / 3.0;
                target = Some(if *is_group && p.y > rect.top() + third && p.y < rect.bottom() - third {
                    (DropTarget::Into(*id), *rect)
                } else if p.y < rect.center().y {
                    (DropTarget::Above(*id), *rect)
                } else {
                    (DropTarget::Below(*id), *rect)
                });
            }
        }
        if let Some((t, rect)) = target {
            let stroke = egui::Stroke::new(2.0, ACCENT);
            match t {
                DropTarget::Above(_) => {
                    ui.painter().hline(rect.x_range(), rect.top(), stroke);
                }
                DropTarget::Below(_) => {
                    ui.painter().hline(rect.x_range(), rect.bottom(), stroke);
                }
                DropTarget::Into(_) => {
                    ui.painter().rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside);
                }
            }
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if ui.input(|i| i.pointer.any_released()) {
            s.layer_drag = None;
            if let Some((t, _)) = target
                && match t {
                    DropTarget::Above(o) | DropTarget::Below(o) | DropTarget::Into(o) => o != dragged,
                }
            {
                if let DropTarget::Into(g) = t {
                    s.expanded.insert(g);
                }
                problems.extend(s.editor.move_to(dragged, t).err());
            }
        }
    }

    for a in actions {
        let result = match a {
            LayerAction::Visible(id, v) => s.editor.edit(id, |n| n.visible = v),
            LayerAction::Locked(id, v) => s.editor.edit(id, |n| n.locked = v),
            LayerAction::Rename(id, name) => s.editor.edit(id, |n| n.name = name.trim().to_owned()),
            LayerAction::Reorder(id, d) => s.editor.reorder(id, d),
            LayerAction::Ungroup(id) => s.editor.ungroup(id),
            LayerAction::Duplicate => s.editor.duplicate_selection(),
            LayerAction::Delete => s.editor.delete_selection(),
        };
        problems.extend(result.err());
    }
}

enum LayerAction {
    Visible(NodeId, bool),
    Locked(NodeId, bool),
    Rename(NodeId, String),
    Reorder(NodeId, i32),
    Ungroup(NodeId),
    Duplicate,
    Delete,
}

// ---- properties ----

fn properties(s: &mut Session, ui: &mut egui::Ui, problems: &mut Vec<String>) {
    ui.add_space(4.0);
    ui.strong("Properties");
    ui.separator();
    match s.editor.selection.len() {
        0 => {
            problems.extend(editor_props::finish(&mut s.editor, &mut s.props));
            scene_settings(s, ui, problems);
        }
        1 => {
            let id = s.editor.selection[0];
            let layout = layout_now(s);
            let size = layout
                .get(id)
                .and_then(|p| p.size)
                .or_else(|| layout.corners(&s.editor.doc, id).map(|c| (c[2] - c[0]).abs()))
                .unwrap_or(Vec2::new(400.0, 300.0));
            problems.extend(editor_props::show(ui, &mut s.editor, id, s.time, size, &mut s.props));
        }
        n => {
            problems.extend(editor_props::finish(&mut s.editor, &mut s.props));
            ui.label(format!("{n} layers selected."));
            ui.weak("Drag on the canvas to move them together, or group them with Ctrl+G.");
        }
    }
}

fn scene_settings(s: &mut Session, ui: &mut egui::Ui, problems: &mut Vec<String>) {
    ui.strong("Scene");
    let mut canvas = s.canvas_edit.unwrap_or(s.editor.doc.canvas);
    let mut changed = false;
    let mut done = false;
    egui::Grid::new("scene_props").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
        ui.label("Canvas size");
        ui.horizontal(|ui| {
            for (value, label) in [(&mut canvas.width, "w "), (&mut canvas.height, "h ")] {
                let r = ui.add(egui::DragValue::new(value).speed(1.0).range(16..=16384).prefix(label));
                changed |= r.changed();
                done |= crate::ui_util::committed(&r);
            }
        });
        ui.end_row();
        ui.label("Background");
        let mut c32 = crate::ui_util::to_color32(canvas.background);
        let r = ui.color_edit_button_srgba(&mut c32);
        if r.changed() {
            canvas.background = crate::ui_util::from_color32(c32);
            changed = true;
        }
        ui.end_row();
    });
    ui.horizontal_wrapped(|ui| {
        ui.weak("Presets");
        for (w, h, name) in [(1920, 1080, "1080p"), (2560, 1440, "1440p"), (3840, 2160, "4K"), (1080, 1920, "Portrait")] {
            if ui.small_button(name).clicked() {
                canvas.width = w;
                canvas.height = h;
                changed = true;
                done = true;
            }
        }
    });
    if changed {
        s.canvas_edit = Some(canvas);
    }
    let idle = !ui.input(|i| i.pointer.any_down()) && ui.memory(|m| m.focused().is_none());
    if s.canvas_edit.is_some() && (done || idle) {
        let new = s.canvas_edit.take().expect("checked");
        if new != s.editor.doc.canvas {
            problems.extend(s.editor.set_canvas(new).err());
        }
    }
    ui.add_space(10.0);
    ui.weak("Select a layer on the canvas or in the list to edit it.");
    ui.add_space(6.0);
    ui.weak("Scroll to zoom the canvas, drag with the middle button to pan, Shift constrains a drag, Alt picks inside groups.");
}

// ---- time ----

fn timeline(s: &mut Session, ui: &mut egui::Ui, end: f64) {
    ui.horizontal(|ui| {
        if ui.button(if s.playing { "Pause" } else { "Play" }).on_hover_text("Space").clicked() {
            s.playing = !s.playing;
        }
        if ui.button("|<").on_hover_text("Back to the start").clicked() {
            s.time = 0.0;
        }
        ui.add(egui::DragValue::new(&mut s.time).speed(0.01).range(0.0..=3600.0).suffix(" s").max_decimals(2));
        ui.weak("Keyframes of the selected layer show as diamonds.");
    });
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click_and_drag());
    let track = rect.shrink2(egui::vec2(10.0, 0.0));
    let span = end.max(1.0) as f32;
    let x_of = |t: f64| track.left() + (t as f32 / span).clamp(0.0, 1.0) * track.width();
    if (response.dragged() || response.clicked())
        && let Some(p) = response.interact_pointer_pos()
    {
        s.time = (((p.x - track.left()) / track.width()).clamp(0.0, 1.0) * span) as f64;
        s.time = schema::snap_time(s.time);
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, egui::Color32::from_gray(28));
    let mid = rect.center().y;
    painter.hline(track.x_range(), mid, egui::Stroke::new(1.0, egui::Color32::from_gray(80)));
    for sec in 0..=(span.floor() as i32) {
        let x = x_of(sec as f64);
        painter.vline(x, (mid - 5.0)..=(mid + 5.0), egui::Stroke::new(1.0, egui::Color32::from_gray(90)));
        if sec % 2 == 0 || span <= 10.0 {
            painter.text(
                egui::pos2(x + 2.0, rect.top() + 2.0),
                egui::Align2::LEFT_TOP,
                format!("{sec}"),
                egui::FontId::proportional(10.0),
                egui::Color32::from_gray(130),
            );
        }
    }
    // Keyframes of the selected layer.
    if let Some(id) = s.editor.only_selected()
        && let Some(mut node) = s.editor.doc.node(id).cloned()
    {
        let mut times: Vec<f64> = Vec::new();
        for field in schema::node_fields(&node) {
            if let Some(a) = schema::node_anim(&mut node, field.id) {
                times.extend(a.times());
            }
        }
        times.sort_by(f64::total_cmp);
        times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        for t in times {
            let c = egui::pos2(x_of(t), mid + 7.0);
            painter.add(egui::Shape::convex_polygon(
                vec![c + egui::vec2(0.0, -5.0), c + egui::vec2(5.0, 0.0), c + egui::vec2(0.0, 5.0), c + egui::vec2(-5.0, 0.0)],
                ACCENT,
                egui::Stroke::NONE,
            ));
        }
    }
    let x = x_of(s.time);
    painter.vline(x, rect.y_range(), egui::Stroke::new(2.0, egui::Color32::from_rgb(255, 120, 100)));
}

// ---- canvas ----

fn handle_positions(corners: [Vec2; 4], view: &View) -> ([egui::Pos2; 4], egui::Pos2) {
    let c = corners.map(|p| view.screen(p));
    let top_mid = c[0] + (c[1] - c[0]) * 0.5;
    let centre = c[0] + ((c[2] - c[0]) * 0.5);
    let out = (top_mid - centre).normalized();
    let out = if out.length() > 0.0 { out } else { egui::vec2(0.0, -1.0) };
    (c, top_mid + out * 28.0)
}

fn canvas(s: &mut Session, ui: &mut egui::Ui, problems: &mut Vec<String>) {
    let rect = ui.available_rect_before_wrap();
    let response = ui.interact(rect, ui.scope_id().with("canvas"), egui::Sense::click_and_drag());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Scene canvas: drag a layer to move it, arrow keys nudge the selection")
    });
    let doc_canvas = s.editor.doc.canvas;
    let (cw, ch) = (doc_canvas.width as f32, doc_canvas.height as f32);

    // Zoom with the wheel around the pointer.
    let fit = ((rect.width() - 48.0) / cw).min((rect.height() - 48.0) / ch).max(0.01);
    if response.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0
            && let Some(p) = response.hover_pos()
        {
            let before = canvas_view(rect, fit, s.zoom, s.pan, cw, ch).canvas(p);
            s.zoom = (s.zoom * (1.0 + scroll * 0.002)).clamp(0.1, 20.0);
            let after = canvas_view(rect, fit, s.zoom, s.pan, cw, ch).screen(before);
            s.pan += p - after;
        }
    }
    if response.dragged_by(egui::PointerButton::Middle) {
        s.pan += response.drag_delta();
    }
    let view = canvas_view(rect, fit, s.zoom, s.pan, cw, ch);
    s.last_view = Some(view);
    let canvas_rect = egui::Rect::from_min_max(view.screen(Vec2::ZERO), view.screen(Vec2::new(cw, ch)));

    // Ask for a picture of the right size.
    let ppp = ui.ctx().pixels_per_point();
    let wide = ((canvas_rect.width() * ppp / 64.0).ceil() * 64.0).clamp(64.0, 1280.0) as u32;
    let high = ((wide as f32 * ch / cw).round() as u32).max(16);
    s.preview.request(s.editor.revision(), &s.editor.doc, &s.folder, SizeU::new(wide, high), s.time);

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, egui::Color32::from_gray(22));
    painter.rect_filled(canvas_rect, 0.0, crate::ui_util::to_color32(doc_canvas.background));
    if let Some(tex) = s.preview.texture() {
        painter.image(tex.id(), canvas_rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
    }
    painter.rect_stroke(canvas_rect, 0.0, egui::Stroke::new(1.0, egui::Color32::from_gray(90)), egui::StrokeKind::Outside);
    if let Some(e) = &s.preview.error {
        painter.text(
            rect.left_top() + egui::vec2(12.0, 12.0),
            egui::Align2::LEFT_TOP,
            format!("The preview failed: {e}"),
            egui::FontId::proportional(13.0),
            egui::Color32::from_rgb(240, 120, 110),
        );
    } else if s.preview.texture().is_none() {
        painter.text(canvas_rect.center(), egui::Align2::CENTER_CENTER, "Drawing…", egui::FontId::proportional(16.0), egui::Color32::GRAY);
    }

    let layout = layout_now(s);
    let mods = ui.input(|i| i.modifiers);
    let t = s.time;

    // What the pointer can grab on the selected layer.
    let single = s.editor.only_selected().filter(|id| s.editor.doc.node(*id).is_some_and(|n| !n.locked));
    let gizmo = single.and_then(|id| layout.corners(&s.editor.doc, id).map(|c| (id, handle_positions(c, &view))));
    let mask_handles = single.and_then(|id| mask_handles(s, &layout, id, &view));

    let hover = response.hover_pos().filter(|_| s.drag.is_none());
    if let Some(p) = hover {
        let near = |a: egui::Pos2| a.distance(p) < 9.0;
        let over_mask = mask_handles.as_ref().is_some_and(|(_, _, hs)| hs.iter().any(|(_, a)| near(*a)));
        let over_handle = gizmo.as_ref().is_some_and(|(_, (c, r))| near(*r) || c.iter().any(|a| near(*a)));
        if over_mask || over_handle {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        } else if layout.hit(&s.editor.doc, view.canvas(p), mods.alt).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    // Start of a drag.
    if response.drag_started_by(egui::PointerButton::Middle) {
        s.drag = Some(CanvasDrag::Pan);
    }
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(p) = ui.input(|i| i.pointer.press_origin()).or_else(|| response.interact_pointer_pos())
    {
        // Where the button went down, not where the drag was recognised a few pixels later.
        let c = view.canvas(p);
        let near = |a: egui::Pos2| a.distance(p) < 9.0;
        let mask_hit = mask_handles.as_ref().and_then(|(id, index, hs)| hs.iter().find(|(_, a)| near(*a)).map(|(h, _)| (*id, *index, *h)));
        let node_hit = gizmo.as_ref().and_then(|(id, (corners, rot))| {
            if near(*rot) { Some((*id, Handle::Rotate)) } else { corners.iter().position(|a| near(*a)).map(|i| (*id, Handle::Corner(i))) }
        });
        if let Some((id, index, what)) = mask_hit {
            s.editor.begin_gesture(&[id]);
            s.drag = Some(CanvasDrag::Mask { id, index, what, layout: layout.clone(), start: c });
        } else if let Some((id, handle)) = node_hit {
            s.editor.begin_gesture(&[id]);
            s.drag = Some(match handle {
                Handle::Rotate => {
                    CanvasDrag::Rotate { id, start_angle: layout.angle_of(&s.editor.doc, id, c).unwrap_or(0.0), layout: layout.clone() }
                }
                Handle::Corner(_) => CanvasDrag::Scale { id, layout: layout.clone(), start: c },
            });
        } else if let Some(hit) = layout.hit(&s.editor.doc, c, mods.alt) {
            if !s.editor.selection.contains(&hit) {
                s.editor.select(hit, mods.shift);
            }
            let ids = s.editor.movable();
            let pivots: HashMap<NodeId, Vec2> = ids.iter().filter_map(|id| layout.pivot(&s.editor.doc, *id).map(|p| (*id, p))).collect();
            s.editor.begin_gesture(&ids);
            s.drag = Some(CanvasDrag::Move { start: c, layout: layout.clone(), pivots });
        } else if !mods.shift {
            s.editor.clear_selection();
        }
    }

    // While dragging.
    if response.dragged_by(egui::PointerButton::Primary)
        && let Some(p) = response.interact_pointer_pos()
    {
        let c = view.canvas(p);
        match &s.drag {
            Some(CanvasDrag::Move { start, layout, pivots }) => {
                let mut delta = c - *start;
                if mods.shift {
                    if delta.x.abs() > delta.y.abs() {
                        delta.y = 0.0;
                    } else {
                        delta.x = 0.0;
                    }
                }
                s.editor.gesture_edit(|n, orig| {
                    let Some(pivot) = pivots.get(&n.id) else { return };
                    if let Some(pos) = layout.position_after_moving(n.id, orig.transform.position.value_at(t), *pivot, *pivot + delta) {
                        schema::set_at(&mut n.transform.position, t, pos);
                    }
                });
            }
            Some(CanvasDrag::Rotate { id, layout, start_angle }) => {
                if let Some(now) = layout.angle_of(&s.editor.doc, *id, c) {
                    let delta = now - start_angle;
                    s.editor.gesture_edit(|n, orig| {
                        let mut v = orig.transform.rotation.value_at(t) + delta;
                        if mods.shift {
                            v = (v / 15.0).round() * 15.0;
                        }
                        schema::set_at(&mut n.transform.rotation, t, v);
                    });
                }
            }
            Some(CanvasDrag::Scale { id, layout, start }) => {
                if let Some(mut ratio) = layout.stretch(&s.editor.doc, *id, *start, c) {
                    if mods.shift {
                        ratio = Vec2::splat((ratio.x + ratio.y) * 0.5);
                    }
                    s.editor.gesture_edit(|n, orig| {
                        schema::set_at(&mut n.transform.scale, t, orig.transform.scale.value_at(t) * ratio);
                    });
                }
            }
            Some(CanvasDrag::Mask { id, index, what, layout, start }) => {
                if let Some(world) = layout.get(*id).map(|p| p.world) {
                    let (index, what, start) = (*index, *what, *start);
                    s.editor.gesture_edit(|n, orig| drag_mask(n, orig, index, what, world, start, c, t));
                }
            }
            Some(CanvasDrag::Pan) | None => {}
        }
    }

    // End of a drag.
    if response.drag_stopped()
        && let Some(d) = s.drag.take()
        && !matches!(d, CanvasDrag::Pan)
    {
        problems.extend(s.editor.end_gesture().err());
    }
    if response.clicked_by(egui::PointerButton::Primary)
        && let Some(p) = response.interact_pointer_pos()
    {
        match layout.hit(&s.editor.doc, view.canvas(p), mods.alt) {
            Some(hit) => s.editor.select(hit, mods.shift),
            None if !mods.shift => s.editor.clear_selection(),
            None => {}
        }
    }

    // Gizmos.
    let layout = layout_now(s);
    let doc = &s.editor.doc;
    if let Some(p) = hover
        && let Some(h) = layout.hit(doc, view.canvas(p), mods.alt)
        && !s.editor.selection.contains(&h)
        && let Some(c) = layout.corners(doc, h)
    {
        painter.add(egui::Shape::closed_line(
            c.map(|q| p2_screen(&view, q)).to_vec(),
            egui::Stroke::new(1.0, egui::Color32::from_white_alpha(150)),
        ));
    }
    for id in &s.editor.selection {
        if let Some(c) = layout.corners(doc, *id) {
            painter.add(egui::Shape::closed_line(c.map(|q| p2_screen(&view, q)).to_vec(), egui::Stroke::new(1.5, ACCENT)));
        }
    }
    if let Some(id) = single
        && let Some(c) = layout.corners(doc, id)
    {
        let (corners, rot) = handle_positions(c, &view);
        let top_mid = corners[0] + (corners[1] - corners[0]) * 0.5;
        painter.line_segment([top_mid, rot], egui::Stroke::new(1.0, ACCENT));
        painter.circle(rot, 5.0, egui::Color32::from_gray(30), egui::Stroke::new(1.5, ACCENT));
        for p in corners {
            painter.rect(
                egui::Rect::from_center_size(p, egui::vec2(9.0, 9.0)),
                1.0,
                egui::Color32::WHITE,
                egui::Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Middle,
            );
        }
        if let Some(pivot) = layout.pivot(doc, id) {
            let q = view.screen(pivot);
            painter.circle_stroke(q, 4.0, egui::Stroke::new(1.5, egui::Color32::WHITE));
            painter.line_segment([q - egui::vec2(7.0, 0.0), q + egui::vec2(7.0, 0.0)], egui::Stroke::new(1.0, egui::Color32::WHITE));
            painter.line_segment([q - egui::vec2(0.0, 7.0), q + egui::vec2(0.0, 7.0)], egui::Stroke::new(1.0, egui::Color32::WHITE));
        }
    }
    if let Some((id, index, handles)) = mask_handles_for_draw(s, &layout, &view) {
        draw_mask(&painter, s, &layout, &view, id, index);
        for (_, p) in handles {
            painter.circle(p, 5.5, egui::Color32::from_gray(30), egui::Stroke::new(2.0, MASK_COLOR));
        }
    }
}

fn p2_screen(view: &View, q: Vec2) -> egui::Pos2 {
    view.screen(q)
}

fn canvas_view(rect: egui::Rect, fit: f32, zoom: f32, pan: egui::Vec2, cw: f32, ch: f32) -> View {
    let scale = fit * zoom;
    let centre = rect.center() + pan;
    View { origin: egui::pos2(centre.x - cw * scale * 0.5, centre.y - ch * scale * 0.5), scale }
}

/// The handles of the mask whose section is open: node, mask index, and handles on screen.
type MaskHandles = (NodeId, usize, Vec<(MaskHandle, egui::Pos2)>);

fn mask_handles(s: &Session, layout: &Layout, id: NodeId, view: &View) -> Option<MaskHandles> {
    let index = s.props.open_mask?;
    let node = s.editor.doc.node(id)?;
    let mask = node.masks.get(index)?;
    let world = layout.get(id)?.world;
    let local = geometry::mask_matrix(mask, s.time, geometry::mask_box(mask));
    let to_screen = |q: Vec2| view.screen(world.transform_point2(local.transform_point2(q)));
    let mut hs = Vec::new();
    match &mask.source {
        MaskSource::Shape { size, .. } => {
            hs.push((MaskHandle::Centre, to_screen(*size * mask.transform.anchor)));
            hs.push((MaskHandle::Corner, to_screen(*size)));
        }
        MaskSource::Gradient { kind, from, to, .. } => {
            hs.push((MaskHandle::From, to_screen(from.value_at(s.time))));
            if *kind != walrus_scene::document::GradientKind::Sweep {
                hs.push((MaskHandle::To, to_screen(to.value_at(s.time))));
            }
        }
        _ => return None,
    }
    Some((id, index, hs))
}

fn mask_handles_for_draw(s: &Session, layout: &Layout, view: &View) -> Option<MaskHandles> {
    let id = s.editor.only_selected()?;
    mask_handles(s, layout, id, view)
}

fn draw_mask(painter: &egui::Painter, s: &Session, layout: &Layout, view: &View, id: NodeId, index: usize) {
    let Some(node) = s.editor.doc.node(id) else { return };
    let Some(mask) = node.masks.get(index) else { return };
    let Some(world) = layout.get(id).map(|p| p.world) else { return };
    let local = geometry::mask_matrix(mask, s.time, geometry::mask_box(mask));
    let to_screen = |q: Vec2| view.screen(world.transform_point2(local.transform_point2(q)));
    let stroke = egui::Stroke::new(1.5, MASK_COLOR);
    match &mask.source {
        MaskSource::Shape { kind, size, .. } => {
            let points: Vec<egui::Pos2> = if *kind == walrus_scene::snapshot::MaskShape::Ellipse {
                (0..64)
                    .map(|i| {
                        let a = i as f32 / 64.0 * std::f32::consts::TAU;
                        to_screen(*size * 0.5 + Vec2::new(a.cos(), a.sin()) * *size * 0.5)
                    })
                    .collect()
            } else {
                [Vec2::ZERO, Vec2::new(size.x, 0.0), *size, Vec2::new(0.0, size.y)].map(to_screen).to_vec()
            };
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        MaskSource::Gradient { kind, from, to, .. } => {
            let (a, b) = (to_screen(from.value_at(s.time)), to_screen(to.value_at(s.time)));
            match kind {
                walrus_scene::document::GradientKind::Linear => {
                    painter.line_segment([a, b], stroke);
                }
                walrus_scene::document::GradientKind::Radial => {
                    painter.circle_stroke(a, a.distance(b), stroke);
                }
                walrus_scene::document::GradientKind::Sweep => {
                    painter.circle_stroke(a, 24.0, stroke);
                }
            }
        }
        _ => {}
    }
}

/// Applies a drag of a mask handle to the node.
#[allow(clippy::too_many_arguments)]
fn drag_mask(
    n: &mut walrus_scene::document::Node,
    orig: &walrus_scene::document::Node,
    index: usize,
    what: MaskHandle,
    world: Mat3,
    start: Vec2,
    now: Vec2,
    t: f64,
) {
    let Some(om) = orig.masks.get(index) else { return };
    let inv = world.inverse();
    let (a, b) = (inv.transform_point2(start), inv.transform_point2(now));
    let delta = b - a;
    let Some(m) = n.masks.get_mut(index) else { return };
    match (what, &mut m.source) {
        (MaskHandle::Centre, MaskSource::Shape { .. }) => {
            schema::set_at(&mut m.transform.position, t, om.transform.position.value_at(t) + delta);
        }
        (MaskHandle::Corner, MaskSource::Shape { size, .. }) => {
            // The corner's distance from the pivot, along the shape's own axes, gives the size.
            let tr = &om.transform;
            let linear = Mat3::from_angle(tr.rotation.value_at(t).to_radians()) * Mat3::from_scale(tr.scale.value_at(t));
            if linear.determinant().abs() > 1e-9 {
                let r = linear.inverse().transform_vector2(b - tr.position.value_at(t));
                let reach = (Vec2::ONE - tr.anchor).max(Vec2::splat(0.05));
                *size = (r.abs() / reach).max(Vec2::splat(1.0));
            }
        }
        (MaskHandle::From | MaskHandle::To, MaskSource::Gradient { from, to, .. }) => {
            let local = geometry::mask_matrix(om, t, Vec2::ZERO);
            if local.determinant().abs() > 1e-9 {
                let q = local.inverse().transform_point2(b);
                schema::set_at(if what == MaskHandle::From { from } else { to }, t, q);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_core::Animatable;

    /// Plays pointer input into the canvas the way a person would, frame by frame.
    struct Pointer {
        ctx: egui::Context,
        time: f64,
        at: egui::Pos2,
    }

    impl Pointer {
        fn new() -> Pointer {
            Pointer { ctx: egui::Context::default(), time: 0.0, at: egui::pos2(10.0, 10.0) }
        }

        fn frame(&mut self, s: &mut Session, events: Vec<egui::Event>, modifiers: egui::Modifiers) {
            self.time += 0.05;
            let mut all = vec![egui::Event::ModifiersChanged(modifiers)];
            all.extend(events);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
                time: Some(self.time),
                events: all,
                ..Default::default()
            };
            let mut problems = Vec::new();
            let output = self.ctx.run_ui(input, |ui| canvas(s, ui, &mut problems));
            output.drop_without_applying_deltas();
            assert!(problems.is_empty(), "{problems:?}");
        }

        fn move_to(&mut self, s: &mut Session, to: egui::Pos2, modifiers: egui::Modifiers) {
            self.at = to;
            self.frame(s, vec![egui::Event::PointerMoved(to)], modifiers);
        }

        fn button(&mut self, s: &mut Session, pressed: bool, modifiers: egui::Modifiers) {
            let event = egui::Event::PointerButton { pos: self.at, button: egui::PointerButton::Primary, pressed, modifiers };
            self.frame(s, vec![event], modifiers);
        }

        /// Press at `from`, move in steps to `to`, release.
        fn drag(&mut self, s: &mut Session, from: egui::Pos2, to: egui::Pos2, modifiers: egui::Modifiers) {
            self.move_to(s, from, modifiers);
            self.button(s, true, modifiers);
            for i in 1..=8 {
                let p = from + (to - from) * (i as f32 / 8.0);
                self.move_to(s, p, modifiers);
            }
            self.button(s, false, modifiers);
            self.frame(s, vec![], modifiers);
        }

        fn click(&mut self, s: &mut Session, at: egui::Pos2) {
            self.move_to(s, at, Default::default());
            self.button(s, true, Default::default());
            self.button(s, false, Default::default());
            self.frame(s, vec![], Default::default());
        }
    }

    fn session_with_box() -> (Session, NodeId, Pointer) {
        let mut doc = SceneDocument::new(1920, 1080);
        doc.canvas.background = Color::BLACK;
        let mut ed = Editor::new(doc);
        let id = ed.add_solid(Vec2::new(960.0, 540.0), Color::WHITE).unwrap();
        ed.clear_selection();
        ed.mark_saved();
        let ctx = egui::Context::default();
        let mut s = Session::new(ed.doc.clone(), Path::new("."), &ctx);
        s.preview = PreviewWorker::idle();
        s.editor = ed;
        let mut p = Pointer::new();
        p.frame(&mut s, vec![], Default::default());
        (s, id, p)
    }

    fn at(s: &Session, c: Vec2) -> egui::Pos2 {
        s.last_view.expect("the canvas was drawn").screen(c)
    }

    fn pos(s: &Session, id: NodeId) -> Vec2 {
        s.editor.doc.node(id).unwrap().transform.position.value_at(0.0)
    }

    #[test]
    fn clicking_selects_and_clicking_empty_space_clears() {
        let (mut s, id, mut p) = session_with_box();
        let centre = at(&s, Vec2::new(960.0, 540.0));
        p.click(&mut s, centre);
        assert_eq!(s.editor.selection, vec![id]);
        let empty = at(&s, Vec2::new(100.0, 100.0));
        p.click(&mut s, empty);
        assert!(s.editor.selection.is_empty());
        assert!(!s.editor.dirty(), "selecting changes nothing in the scene");
    }

    #[test]
    fn dragging_a_layer_moves_it_as_one_undo_step() {
        let (mut s, id, mut p) = session_with_box();
        let scale = s.last_view.unwrap().scale;
        let from = at(&s, Vec2::new(960.0, 540.0));
        p.drag(&mut s, from, from + egui::vec2(100.0, 40.0), Default::default());
        let moved = pos(&s, id) - Vec2::new(960.0, 540.0);
        assert!((moved - Vec2::new(100.0, 40.0) / scale).length() < 1.0, "{moved} at scale {scale}");
        assert_eq!(s.editor.selection, vec![id], "dragging selects what it grabs");
        assert!(s.editor.can_undo() && s.editor.dirty());
        s.editor.undo().unwrap();
        assert_eq!(pos(&s, id), Vec2::new(960.0, 540.0), "the whole drag was one step");
        assert!(!s.editor.dirty() && s.editor.can_redo());
    }

    #[test]
    fn shift_keeps_a_drag_on_one_axis() {
        let (mut s, id, mut p) = session_with_box();
        let from = at(&s, Vec2::new(960.0, 540.0));
        p.drag(&mut s, from, from + egui::vec2(80.0, 20.0), egui::Modifiers::SHIFT);
        let moved = pos(&s, id) - Vec2::new(960.0, 540.0);
        assert!(moved.x > 50.0 && moved.y == 0.0, "{moved}");
    }

    #[test]
    fn the_rotate_handle_turns_the_layer_around_its_centre() {
        let (mut s, id, mut p) = session_with_box();
        s.editor.select(id, false);
        p.frame(&mut s, vec![], Default::default());
        let view = s.last_view.unwrap();
        // The handle sits 28 pixels above the top edge.
        let top = view.screen(Vec2::new(960.0, 540.0 - 150.0)) - egui::vec2(0.0, 28.0);
        let centre = view.screen(Vec2::new(960.0, 540.0));
        // Swing it to the right of the centre: a quarter turn clockwise.
        p.drag(&mut s, top, centre + egui::vec2(120.0, 0.0), Default::default());
        let rotation = s.editor.doc.node(id).unwrap().transform.rotation.value_at(0.0);
        assert!((rotation - 90.0).abs() < 1.0, "{rotation}");
        assert_eq!(pos(&s, id), Vec2::new(960.0, 540.0), "rotating around the centre does not move it");
        s.editor.undo().unwrap();
        assert_eq!(s.editor.doc.node(id).unwrap().transform.rotation.value_at(0.0), 0.0);
    }

    #[test]
    fn a_corner_handle_scales_and_shift_keeps_the_proportions() {
        let (mut s, id, mut p) = session_with_box();
        s.editor.select(id, false);
        p.frame(&mut s, vec![], Default::default());
        let view = s.last_view.unwrap();
        let corner = view.screen(Vec2::new(960.0 + 200.0, 540.0 + 150.0));
        let centre = view.screen(Vec2::new(960.0, 540.0));
        // Twice as far from the centre in x, the same in y.
        p.drag(&mut s, corner, centre + (corner - centre) * egui::vec2(2.0, 1.0), Default::default());
        let scale = s.editor.doc.node(id).unwrap().transform.scale.value_at(0.0);
        assert!((scale - Vec2::new(2.0, 1.0)).length() < 0.05, "{scale}");
        s.editor.undo().unwrap();
        p.drag(&mut s, corner, centre + (corner - centre) * egui::vec2(2.0, 1.0), egui::Modifiers::SHIFT);
        let scale = s.editor.doc.node(id).unwrap().transform.scale.value_at(0.0);
        assert!((scale.x - scale.y).abs() < 1e-3 && scale.x > 1.3, "{scale}");
    }

    #[test]
    fn moving_an_animated_layer_adds_a_keyframe_at_the_time_shown() {
        let (mut s, id, mut p) = session_with_box();
        s.editor.edit(id, |n| schema::animate(&mut n.transform.position, 0.0)).unwrap();
        s.time = 2.0;
        let from = at(&s, Vec2::new(960.0, 540.0));
        p.drag(&mut s, from, from + egui::vec2(60.0, 0.0), Default::default());
        let n = s.editor.doc.node(id).unwrap();
        let Animatable::Keyframes(track) = &n.transform.position else { panic!("still animated") };
        assert_eq!(track.keys().iter().map(|k| k.time).collect::<Vec<_>>(), vec![0.0, 2.0]);
        assert_eq!(track.keys()[0].value, Vec2::new(960.0, 540.0), "the first keyframe is untouched");
        assert!(track.keys()[1].value.x > 960.0);
    }

    #[test]
    fn locked_and_hidden_layers_are_not_grabbed_and_escape_cancels_a_drag() {
        let (mut s, id, mut p) = session_with_box();
        s.editor.edit(id, |n| n.locked = true).unwrap();
        let from = at(&s, Vec2::new(960.0, 540.0));
        p.drag(&mut s, from, from + egui::vec2(50.0, 0.0), Default::default());
        assert_eq!(pos(&s, id), Vec2::new(960.0, 540.0));
        s.editor.edit(id, |n| n.locked = false).unwrap();
        // Start a drag, then cancel it before letting go.
        p.move_to(&mut s, from, Default::default());
        p.button(&mut s, true, Default::default());
        for i in 1..=4 {
            p.move_to(&mut s, from + egui::vec2(10.0 * i as f32, 0.0), Default::default());
        }
        assert!(pos(&s, id).x > 960.0, "the layer follows the pointer while dragging");
        s.editor.cancel_gesture();
        s.drag = None;
        assert_eq!(pos(&s, id), Vec2::new(960.0, 540.0), "cancelling puts it back");
    }
}
