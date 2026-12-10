//! The wallpapers on offer, and making a clock or other widget.

use crate::app::App;
use crate::library::{self, Item, Kind};
use crate::monitors_page::{apply_source, cover_uv};
use crate::thumbs::Thumb;
use crate::ui_util::{from_color32, target_name, to_color32};
use eframe::egui;
use std::path::{Path, PathBuf};
use walrus_config::edit::{Source, Target};
use walrus_scene::SceneDocument;
use walrus_widgets::designs::{Design, Spec, insert};

#[derive(Default)]
pub struct Fields {
    pub new_widget: Option<NewWidget>,
}

pub struct NewWidget {
    pub design: usize,
    pub name: String,
    pub color: egui::Color32,
    pub accent: egui::Color32,
    pub hour12: bool,
    pub city: String,
}

impl NewWidget {
    pub fn new() -> NewWidget {
        let style = walrus_widgets::designs::Style::default();
        NewWidget {
            design: 0,
            name: String::new(),
            color: to_color32(style.color),
            accent: to_color32(style.accent),
            hour12: false,
            city: "Brussels".into(),
        }
    }
}

/// Adds dropped or chosen files and folders to the library.
pub fn add_paths(app: &mut App, paths: Vec<PathBuf>) {
    let mut added = 0;
    for path in paths {
        if path.is_dir() && !path.join("scene.json").is_file() {
            app.studio.add_folder(path);
            added += 1;
        } else if library::classify(&path).is_some() {
            app.studio.add_file(path);
            added += 1;
        }
    }
    if added == 0 {
        app.say("Nothing that Walrus can show: use pictures, videos or scene folders.", true);
        return;
    }
    app.save_studio();
    app.rescan();
    app.thumbs.forget();
    app.say(format!("Added {added} to the library."), false);
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Library");
    toolbar(app, ui);
    ui.separator();
    let query = app.search.to_lowercase();
    let items: Vec<Item> = app.items.iter().filter(|i| query.is_empty() || i.name.to_lowercase().contains(&query)).cloned().collect();
    if app.items.is_empty() {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            ui.label("Nothing here yet.");
            ui.weak("Add pictures, videos or folders, drop files onto this window, or make a clock below.");
        });
    }
    let current = app.config.with_absolute_paths(app.paths.config_dir()).spec_of(&app.target);
    let shown = [current.image.clone(), current.scene.clone(), current.video.clone()].into_iter().flatten().next();
    let card_width = 230.0;
    let columns = ((ui.available_width() / (card_width + 12.0)).floor() as usize).max(1);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Grid::new("library_grid").spacing([12.0, 12.0]).show(ui, |ui| {
            for (n, item) in items.iter().enumerate() {
                let is_current = shown.as_deref().is_some_and(|p| same_path(p, &item.path));
                ui.vertical(|ui| item_card(app, ui, item, card_width, is_current));
                if (n + 1) % columns == 0 {
                    ui.end_row();
                }
            }
        });
    });
    new_widget_window(app, ui.ctx());
    crate::editor_page::new_scene_window(app, ui.ctx());
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
        s.strip_suffix("\\scene.json").map(str::to_owned).unwrap_or(s)
    };
    norm(a) == norm(b)
}

fn toolbar(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(&mut app.search).hint_text("Search").desired_width(160.0));
        if ui.button("Add files…").clicked()
            && let Some(files) = rfd::FileDialog::new()
                .add_filter(
                    "Pictures and videos",
                    &["png", "jpg", "jpeg", "webp", "gif", "bmp", "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv"],
                )
                .pick_files()
        {
            add_paths(app, files);
        }
        if ui.button("Add folder…").clicked()
            && let Some(folder) = rfd::FileDialog::new().pick_folder()
        {
            add_paths(app, vec![folder]);
        }
        if ui.button("New scene…").clicked() {
            crate::editor_page::start_new_scene(app);
        }
        if ui.button("New clock or widget…").clicked() {
            app.library_ui.new_widget = Some(NewWidget::new());
        }
        if ui.button("Import .walrus…").clicked()
            && let Some(files) = rfd::FileDialog::new().add_filter("Walrus package", &["walrus"]).pick_files()
        {
            crate::editor_page::import_packages(app, files);
        }
        if ui.button("Refresh").clicked() {
            app.rescan();
            app.thumbs.forget();
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Clicking Set changes:");
        let monitors = app.current_monitors();
        let mut targets = vec![Target::Everywhere];
        targets.extend(monitors.iter().map(|m| Target::Monitor(m.clone())));
        targets.extend(app.config.groups.iter().map(|g| Target::Group(g.name.clone())));
        // Monitors in a group are changed through the group.
        targets.retain(|t| match t {
            Target::Monitor(m) => app.config.entry_of(m).and_then(|e| e.group.as_ref()).is_none(),
            _ => true,
        });
        let mut choice = app.target.clone();
        egui::ComboBox::from_id_salt("target").selected_text(target_name(&choice)).show_ui(ui, |ui| {
            for t in targets {
                let name = target_name(&t);
                ui.selectable_value(&mut choice, t, name);
            }
        });
        if choice != app.target {
            // Selecting on the monitors page keeps this in step.
            app.mon.selected = match &choice {
                Target::Monitor(m) => monitors.iter().position(|x| x.id == m.id),
                _ => None,
            };
            app.target = choice;
        }
    });
}

fn item_card(app: &mut App, ui: &mut egui::Ui, item: &Item, width: f32, is_current: bool) {
    let size = egui::vec2(width, width * 9.0 / 16.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    ui.painter().rect_filled(rect, 4.0, egui::Color32::from_gray(30));
    match app.thumbs.get(ui.ctx(), &item.path, item.kind) {
        Thumb::Ready(tex) => {
            ui.painter().image(tex.id(), rect, cover_uv(tex.resolution_vec2(), rect.size()), egui::Color32::WHITE);
        }
        Thumb::Loading => {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "…", egui::FontId::proportional(20.0), egui::Color32::GRAY);
        }
        Thumb::Unavailable(why) => {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                item.kind.label(),
                egui::FontId::proportional(16.0),
                egui::Color32::GRAY,
            );
            response.clone().on_hover_text(why.as_str());
        }
    }
    let stroke = if is_current {
        egui::Stroke::new(3.0, egui::Color32::from_rgb(76, 201, 240))
    } else if response.hovered() {
        egui::Stroke::new(2.0, egui::Color32::from_gray(150))
    } else {
        egui::Stroke::new(1.0, egui::Color32::from_gray(70))
    };
    ui.painter().rect_stroke(rect, 4.0, stroke, egui::StrokeKind::Inside);
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(&item.name).strong()).truncate());
    });
    ui.horizontal(|ui| {
        ui.weak(item.kind.label());
        if ui.small_button("Set").clicked() || response.double_clicked() {
            set(app, item);
        }
        if item.kind == Kind::Scene && ui.small_button("Edit").clicked() {
            crate::editor_page::open(app, &item.path);
        }
        ui.menu_button("...", |ui| {
            if ui.button("Show in folder").clicked() {
                let folder =
                    if item.kind == Kind::Scene { item.path.clone() } else { item.path.parent().unwrap_or(Path::new(".")).to_owned() };
                let _ = walrus_platform::shell::open(&folder);
                ui.close();
            }
            if app.studio.files.contains(&item.path)
                && ui.button("Remove from the library").on_hover_text("The file itself is not deleted.").clicked()
            {
                app.studio.files.retain(|f| f != &item.path);
                app.save_studio();
                app.rescan();
                ui.close();
            }
        });
    });
}

fn set(app: &mut App, item: &Item) {
    let source = match item.kind {
        Kind::Image => Source::Image(item.path.clone()),
        Kind::Video => Source::Video(item.path.clone()),
        Kind::Scene => Source::Scene(item.path.clone()),
    };
    let target = app.target.clone();
    apply_source(app, &target, source);
}

fn new_widget_window(app: &mut App, ctx: &egui::Context) {
    let Some(mut form) = app.library_ui.new_widget.take() else { return };
    let catalogue = Design::catalogue();
    let mut open = true;
    let mut create = false;
    egui::Window::new("New clock or widget").collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
        widget_form(ui, &mut form);
        ui.weak("It is made as a scene in the library, drawn on a dark background that you can change in the editor later.");
        if ui.button("Create").clicked() {
            create = true;
        }
    });
    if create {
        match make_widget(app, &catalogue[form.design], &form) {
            Ok(folder) => {
                app.rescan();
                app.thumbs.forget();
                app.say(format!("Created {}.", folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), false);
                return;
            }
            Err(e) => app.say(e, true),
        }
    }
    if open {
        app.library_ui.new_widget = Some(form);
    }
}

/// The design, name and style fields, shared by the library's and the editor's windows.
pub fn widget_form(ui: &mut egui::Ui, form: &mut NewWidget) {
    let catalogue = Design::catalogue();
    egui::ComboBox::from_label("Design").selected_text(catalogue[form.design].name()).show_ui(ui, |ui| {
        for (i, d) in catalogue.iter().enumerate() {
            ui.selectable_value(&mut form.design, i, d.name());
        }
    });
    ui.horizontal(|ui| {
        ui.label("Name");
        ui.text_edit_singleline(&mut form.name);
    });
    ui.horizontal(|ui| {
        ui.label("Text and hands");
        ui.color_edit_button_srgba(&mut form.color);
        ui.label("Accent");
        ui.color_edit_button_srgba(&mut form.accent);
    });
    if matches!(catalogue[form.design], Design::Digital { .. } | Design::Stacked | Design::DateTile | Design::World { .. }) {
        ui.checkbox(&mut form.hour12, "12-hour clock");
    }
    if matches!(catalogue[form.design], Design::Weather { .. }) {
        ui.horizontal(|ui| {
            ui.label("City");
            ui.text_edit_singleline(&mut form.city);
        });
        ui.weak("The weather comes from Open-Meteo once every ten minutes, only while it is shown.");
    }
}

/// What the form describes.
pub fn widget_spec(form: &NewWidget) -> (Design, Spec) {
    let design = match Design::catalogue()[form.design].clone() {
        Design::Weather { units, .. } => Design::Weather { city: form.city.trim().to_owned(), units },
        other => other,
    };
    let mut spec = Spec::new(design.clone());
    spec.style.color = from_color32(form.color);
    spec.style.accent = from_color32(form.accent);
    spec.style.hour12 = form.hour12;
    (design, spec)
}

fn make_widget(app: &mut App, design: &Design, form: &NewWidget) -> Result<PathBuf, String> {
    let name = form.name.trim();
    let name = if name.is_empty() { design.name().to_owned() } else { name.to_owned() };
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' }).collect();
    let mut folder = app.paths.library.join(clean.trim());
    let mut n = 2;
    while folder.exists() {
        folder = app.paths.library.join(format!("{} {n}", clean.trim()));
        n += 1;
    }
    let (_, spec) = widget_spec(form);
    let mut doc = SceneDocument::new(1920, 1080);
    doc.canvas.background = walrus_core::Color::parse_hex("#101319").expect("a valid colour");
    insert(&spec, &doc, glam::Vec2::new(960.0, 540.0)).apply(&mut doc).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("Could not create {}: {e}", folder.display()))?;
    std::fs::write(folder.join("scene.json"), doc.to_json()).map_err(|e| format!("Could not write the scene: {e}"))?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_compare_without_regard_to_slashes_case_or_the_scene_file() {
        assert!(same_path(Path::new("C:/Lib/Clock"), Path::new(r"c:\lib\clock\")));
        assert!(same_path(Path::new(r"C:\lib\clock\scene.json"), Path::new(r"C:\lib\clock")));
        assert!(!same_path(Path::new("C:/lib/a"), Path::new("C:/lib/b")));
    }
}
