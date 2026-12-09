//! The desk map and what each monitor (or group) shows and how.

use crate::app::{App, Page};
use crate::library::Kind;
use crate::thumbs::Thumb;
use crate::ui_util::{card, committed, from_color32, monitor_label, target_name, to_color32};
use eframe::egui;
use walrus_config::edit::{Source, Style, Target};
use walrus_config::{Content, GroupMode};
use walrus_core::span::SpanLayout;
use walrus_core::{FitMode, MonitorInfo};

#[derive(Default)]
pub struct Fields {
    /// Index into the monitor list; `None` edits what all monitors share.
    pub selected: Option<usize>,
    pub new_group: String,
    pub new_group_mode: Option<GroupMode>,
}

const FITS: [(FitMode, &str, &str); 5] = [
    (FitMode::Cover, "Fill", "Fills the screen and crops what does not fit, around the focus point."),
    (FitMode::Contain, "Fit", "Shows the whole picture and leaves bars."),
    (FitMode::Fill, "Stretch", "Stretches the picture to the screen. Distorts it."),
    (FitMode::Center, "Center", "Original size, centered on the focus point."),
    (FitMode::Tile, "Tile", "Original size, repeated from the top-left corner."),
];

/// The target the selection edits: a monitor's group when it has one.
pub fn target_of(app: &App, monitors: &[MonitorInfo]) -> Target {
    let Some(m) = app.mon.selected.and_then(|i| monitors.get(i)) else { return Target::Everywhere };
    match app.config.entry_of(m).and_then(|e| e.group.clone()) {
        Some(group) => Target::Group(group),
        None => Target::Monitor(m.clone()),
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let monitors = app.current_monitors();
    if app.mon.selected.is_some_and(|i| i >= monitors.len()) {
        app.mon.selected = None;
    }
    ui.heading("Monitors");
    desk_map(app, ui, &monitors);
    let target = target_of(app, &monitors);
    app.target = target.clone();
    ui.separator();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        details(app, ui, &monitors, &target);
    });
}

fn content_of(app: &App, monitors: &[MonitorInfo], i: usize) -> Content {
    let resolved = app.config.with_absolute_paths(app.paths.config_dir()).resolve(monitors);
    let mut c = resolved.get(i).map(|w| w.content.clone()).unwrap_or_default();
    if c == Content::WindowsWallpaper
        && let Some(p) = &app.windows_wallpaper
    {
        c = Content::Image(p.clone());
    }
    c
}

fn desk_map(app: &mut App, ui: &mut egui::Ui, monitors: &[MonitorInfo]) {
    let height = 230.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
    ui.painter().rect_filled(rect, 6.0, egui::Color32::from_gray(22));
    if monitors.is_empty() {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No monitors found",
            egui::FontId::proportional(16.0),
            egui::Color32::GRAY,
        );
        return;
    }
    let (min_x, min_y) =
        (monitors.iter().map(|m| m.desktop_rect.x).min().unwrap_or(0), monitors.iter().map(|m| m.desktop_rect.y).min().unwrap_or(0));
    let max_x = monitors.iter().map(|m| m.desktop_rect.x + m.desktop_rect.width as i32).max().unwrap_or(1);
    let max_y = monitors.iter().map(|m| m.desktop_rect.y + m.desktop_rect.height as i32).max().unwrap_or(1);
    let (w, h) = ((max_x - min_x).max(1) as f32, (max_y - min_y).max(1) as f32);
    let pad = 14.0;
    let scale = ((rect.width() - 2.0 * pad) / w).min((rect.height() - 2.0 * pad) / h);
    let origin = rect.center() - egui::vec2(w, h) * scale / 2.0;
    let status = match &app.host_state {
        crate::host::HostState::Running(s) => Some(s.clone()),
        _ => None,
    };
    for (i, m) in monitors.iter().enumerate() {
        let r = egui::Rect::from_min_size(
            origin + egui::vec2((m.desktop_rect.x - min_x) as f32, (m.desktop_rect.y - min_y) as f32) * scale,
            egui::vec2(m.desktop_rect.width as f32, m.desktop_rect.height as f32) * scale,
        )
        .shrink(2.0);
        let response = ui.interact(r, ui.scope_id().with(("monitor", i)), egui::Sense::click());
        let content = content_of(app, monitors, i);
        let kind = match &content {
            Content::Image(_) | Content::WindowsWallpaper => Some(Kind::Image),
            Content::Scene(_) => Some(Kind::Scene),
            Content::Video(_) => Some(Kind::Video),
        };
        ui.painter().rect_filled(r, 3.0, egui::Color32::from_gray(40));
        if let (Some(kind), Some(path)) = (kind, content_path(&content)) {
            let thumb = app.thumbs.get(ui.ctx(), &path, kind);
            if let Thumb::Ready(tex) = thumb {
                ui.painter().image(tex.id(), r, cover_uv(tex.resolution_vec2(), r.size()), egui::Color32::WHITE);
            } else {
                ui.painter().text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    content.describe(),
                    egui::FontId::proportional(12.0),
                    egui::Color32::GRAY,
                );
            }
        } else {
            ui.painter().text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                content.describe(),
                egui::FontId::proportional(12.0),
                egui::Color32::GRAY,
            );
        }
        let selected = app.mon.selected == Some(i);
        let stroke = if selected {
            egui::Stroke::new(3.0, egui::Color32::from_rgb(76, 201, 240))
        } else if response.hovered() {
            egui::Stroke::new(2.0, egui::Color32::from_gray(150))
        } else {
            egui::Stroke::new(1.0, egui::Color32::from_gray(80))
        };
        ui.painter().rect_stroke(r, 3.0, stroke, egui::StrokeKind::Inside);
        let group = app.config.entry_of(m).and_then(|e| e.group.clone());
        let label = match &group {
            Some(g) => format!("{}  ·  {g}", m.name),
            None => m.name.clone(),
        };
        let galley = ui.painter().layout_no_wrap(label, egui::FontId::proportional(12.0), egui::Color32::WHITE);
        let tag = egui::Rect::from_min_size(r.left_top() + egui::vec2(4.0, 4.0), galley.size() + egui::vec2(10.0, 4.0));
        ui.painter().rect_filled(tag, 3.0, egui::Color32::from_black_alpha(170));
        ui.painter().galley(tag.min + egui::vec2(5.0, 2.0), galley, egui::Color32::WHITE);
        if status.as_ref().is_some_and(|s| s.monitors.iter().any(|ms| ms.monitor.id == m.id && ms.covered)) {
            ui.painter().text(
                r.right_bottom() - egui::vec2(6.0, 6.0),
                egui::Align2::RIGHT_BOTTOM,
                "covered",
                egui::FontId::proportional(11.0),
                egui::Color32::from_rgb(240, 190, 110),
            );
        }
        if response.clicked() {
            app.mon.selected = Some(i);
        }
    }
}

fn content_path(content: &Content) -> Option<std::path::PathBuf> {
    match content {
        Content::Image(p) | Content::Scene(p) | Content::Video(p) => Some(p.clone()),
        Content::WindowsWallpaper => None,
    }
}

/// Texture coordinates that show `source` covering a box of `target` size.
pub fn cover_uv(source: egui::Vec2, target: egui::Vec2) -> egui::Rect {
    let (sa, ta) = (source.x / source.y.max(1.0), target.x / target.y.max(1.0));
    if sa > ta {
        let w = ta / sa;
        egui::Rect::from_min_max(egui::pos2((1.0 - w) / 2.0, 0.0), egui::pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = sa / ta;
        egui::Rect::from_min_max(egui::pos2(0.0, (1.0 - h) / 2.0), egui::pos2(1.0, (1.0 + h) / 2.0))
    }
}

fn details(app: &mut App, ui: &mut egui::Ui, monitors: &[MonitorInfo], target: &Target) {
    let monitor = app.mon.selected.and_then(|i| monitors.get(i)).cloned();
    ui.horizontal(|ui| {
        ui.heading(match &monitor {
            Some(m) => monitor_label(m),
            None => "All monitors".to_owned(),
        });
        if monitor.is_some() && ui.button("Edit what all monitors share").clicked() {
            app.mon.selected = None;
        }
    });
    if let Some(m) = &monitor {
        group_membership(app, ui, m);
    } else {
        ui.weak("What you set here applies to every monitor that does not say otherwise.");
    }
    ui.add_space(4.0);
    let editing = target.clone();
    if monitor.is_some() && matches!(editing, Target::Group(_)) {
        ui.label(format!("This monitor shows what {} shows. Changes below apply to the whole group.", target_name(&editing)));
    }
    wallpaper_card(app, ui, &editing);
    fit_card(app, ui, &editing);
    if let Target::Group(name) = &editing {
        group_card(app, ui, monitors, name);
    }
    if let Some(m) = &monitor {
        size_card(app, ui, m);
    }
}

fn group_membership(app: &mut App, ui: &mut egui::Ui, m: &MonitorInfo) {
    let current = app.config.entry_of(m).and_then(|e| e.group.clone());
    let groups: Vec<String> = app.config.groups.iter().map(|g| g.name.clone()).collect();
    card(ui, |ui| {
        ui.label(egui::RichText::new("Group").strong());
        ui.horizontal_wrapped(|ui| {
            ui.label("This monitor belongs to");
            let mut choice = current.clone();
            egui::ComboBox::from_id_salt("group").selected_text(choice.clone().unwrap_or_else(|| "no group".to_owned())).show_ui(
                ui,
                |ui| {
                    ui.selectable_value(&mut choice, None, "no group");
                    for g in &groups {
                        ui.selectable_value(&mut choice, Some(g.clone()), g);
                    }
                },
            );
            if choice != current {
                let m = m.clone();
                app.edit(|c| c.set_group(&m, choice.as_deref()));
            }
        });
        ui.horizontal(|ui| {
            ui.label("New group");
            ui.add(egui::TextEdit::singleline(&mut app.mon.new_group).desired_width(140.0).hint_text("name"));
            let mode = app.mon.new_group_mode.unwrap_or(GroupMode::Span);
            let mut mode_now = mode;
            egui::ComboBox::from_id_salt("new_group_mode").selected_text(mode_name(mode)).show_ui(ui, |ui| {
                ui.selectable_value(&mut mode_now, GroupMode::Span, mode_name(GroupMode::Span));
                ui.selectable_value(&mut mode_now, GroupMode::Mirror, mode_name(GroupMode::Mirror));
            });
            app.mon.new_group_mode = Some(mode_now);
            if ui.button("Create and join").clicked() {
                let (name, m) = (app.mon.new_group.clone(), m.clone());
                app.edit(|c| {
                    c.add_group(&name, mode_now)?;
                    c.set_group(&m, Some(name.trim()))
                });
                if app.config.groups.iter().any(|g| g.name == app.mon.new_group.trim()) {
                    app.mon.new_group.clear();
                }
            }
        });
        ui.weak("Spanned groups show one picture across their monitors; mirrored groups show the same picture on each.");
    });
}

fn mode_name(mode: GroupMode) -> &'static str {
    match mode {
        GroupMode::Span => "Span one picture across",
        GroupMode::Mirror => "Mirror the same picture",
    }
}

fn wallpaper_card(app: &mut App, ui: &mut egui::Ui, target: &Target) {
    let spec = app.config.spec_of(target);
    let own = [spec.image.as_ref(), spec.scene.as_ref(), spec.video.as_ref()].into_iter().flatten().next().cloned();
    card(ui, |ui| {
        ui.label(egui::RichText::new("Wallpaper").strong());
        match &own {
            Some(p) => {
                let kind = if spec.scene.is_some() {
                    "Scene"
                } else if spec.video.is_some() {
                    "Video"
                } else {
                    "Picture"
                };
                ui.label(format!("{kind}: {}", p.display()));
            }
            None => {
                ui.label(if matches!(target, Target::Everywhere) { "Windows' own wallpaper" } else { "Same as the shared setting" });
            }
        }
        ui.horizontal(|ui| {
            if ui.button("Choose from the library").clicked() {
                app.page = Page::Library;
            }
            if own.is_some() && ui.button("Clear").clicked() {
                let t = target.clone();
                app.edit(|c| c.set_source(&t, None));
            }
        });
    });
}

fn fit_card(app: &mut App, ui: &mut egui::Ui, target: &Target) {
    let spec = app.config.spec_of(target);
    let (mut fit, mut focal, mut scale, mut bg) = (
        spec.fit.unwrap_or_default(),
        spec.focal.unwrap_or([0.5, 0.5]),
        spec.scale.unwrap_or(1.0),
        to_color32(spec.background.unwrap_or(walrus_core::Color::BLACK)),
    );
    card(ui, |ui| {
        ui.label(egui::RichText::new("How it is fitted").strong());
        ui.horizontal_wrapped(|ui| {
            for (mode, label, hint) in FITS {
                if ui.selectable_label(fit == mode, label).on_hover_text(hint).clicked() && fit != mode {
                    fit = mode;
                    let t = target.clone();
                    app.edit(|c| c.set_style(&t, Style { fit: Some(mode), ..Default::default() }));
                }
            }
        });
        if matches!(fit, FitMode::Cover | FitMode::Center) {
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label("Focus point");
                for (axis, name) in [(0, "x"), (1, "y")] {
                    let r = ui.add(egui::Slider::new(&mut focal[axis], 0.0..=1.0).text(name).fixed_decimals(2));
                    changed |= committed(&r);
                }
            });
            if changed {
                let t = target.clone();
                app.edit(|c| c.set_style(&t, Style { focal: Some(focal), ..Default::default() }));
            }
        }
        if matches!(fit, FitMode::Center | FitMode::Tile) {
            let r = ui.add(egui::Slider::new(&mut scale, 0.1..=4.0).text("Scale").logarithmic(true));
            if committed(&r) {
                let t = target.clone();
                app.edit(|c| c.set_style(&t, Style { scale: Some(scale), ..Default::default() }));
            }
        }
        ui.horizontal(|ui| {
            ui.label("Background");
            let r = ui.color_edit_button_srgba(&mut bg);
            if r.changed() && !ui.input(|i| i.pointer.any_down()) {
                let t = target.clone();
                app.edit(|c| c.set_style(&t, Style { background: Some(from_color32(bg)), ..Default::default() }));
            }
            if ui.button("Reset fit").clicked() {
                let t = target.clone();
                app.edit(|c| c.clear_style(&t));
            }
        });
    });
}

fn group_card(app: &mut App, ui: &mut egui::Ui, monitors: &[MonitorInfo], name: &str) {
    let Some(group) = app.config.groups.iter().find(|g| g.name == name).cloned() else { return };
    card(ui, |ui| {
        ui.label(egui::RichText::new(format!("Group {name}")).strong());
        let mut mode = group.mode;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("mode").selected_text(mode_name(mode)).show_ui(ui, |ui| {
                ui.selectable_value(&mut mode, GroupMode::Span, mode_name(GroupMode::Span));
                ui.selectable_value(&mut mode, GroupMode::Mirror, mode_name(GroupMode::Mirror));
            });
            if ui.button("Remove the group").clicked() {
                let n = name.to_owned();
                app.edit(|c| {
                    c.remove_group(&n);
                    Ok(())
                });
                app.mon.selected = None;
            }
        });
        if mode != group.mode {
            let n = name.to_owned();
            app.edit(|c| c.set_group_mode(&n, mode));
        }
        if group.mode == GroupMode::Span {
            let layout = group.layout.unwrap_or_default();
            let mut layout_now = layout;
            ui.horizontal(|ui| {
                ui.label("Line the monitors up by");
                ui.selectable_value(&mut layout_now, SpanLayout::Desktop, "Windows' arrangement");
                ui.selectable_value(&mut layout_now, SpanLayout::Physical, "their real size");
            });
            if layout_now != layout {
                let n = name.to_owned();
                app.edit(|c| c.set_group_layout(&n, layout_now));
            }
            if layout_now == SpanLayout::Physical {
                ui.weak("Real positions in millimetres, of each monitor's top-left corner (leave at 0 to use their order).");
                let members: Vec<&MonitorInfo> =
                    monitors.iter().filter(|m| app.config.entry_of(m).and_then(|e| e.group.as_deref()) == Some(name)).collect();
                for m in members {
                    let mut pos = app.config.entry_of(m).and_then(|e| e.position_mm).unwrap_or([0.0, 0.0]);
                    let mut done = false;
                    ui.horizontal(|ui| {
                        ui.label(&m.name);
                        for (axis, label) in [(0, "x"), (1, "y")] {
                            let r = ui.add(egui::DragValue::new(&mut pos[axis]).speed(1.0).suffix(" mm").prefix(format!("{label} ")));
                            done |= committed(&r);
                        }
                    });
                    if done {
                        let m = m.clone();
                        app.edit(|c| {
                            c.set_position_mm(&m, Some(pos));
                            Ok(())
                        });
                    }
                }
            }
        }
    });
}

fn size_card(app: &mut App, ui: &mut egui::Ui, m: &MonitorInfo) {
    let own = app.config.entry_of(m).and_then(|e| e.size_mm);
    let reported = m.physical_mm.map(|v| [v.x, v.y]);
    ui.collapsing("Physical size", |ui| {
        ui.weak("Used to line up spanned monitors by their real size. Change it when the monitor reports a wrong size.");
        let mut size = own.or(reported).unwrap_or([0.0, 0.0]);
        let mut done = false;
        ui.horizontal(|ui| {
            for (axis, label) in [(0, "width"), (1, "height")] {
                let r = ui.add(egui::DragValue::new(&mut size[axis]).speed(1.0).suffix(" mm").prefix(format!("{label} ")));
                done |= committed(&r);
            }
            if own.is_some() && ui.button("Use what the monitor reports").clicked() {
                let m = m.clone();
                app.edit(|c| {
                    c.set_size_mm(&m, None);
                    Ok(())
                });
            }
        });
        if done && size[0] > 0.0 && size[1] > 0.0 {
            let m = m.clone();
            app.edit(|c| {
                c.set_size_mm(&m, Some(size));
                Ok(())
            });
        }
        match reported {
            Some([w, h]) => ui.weak(format!("The monitor reports {w:.0} × {h:.0} mm.")),
            None => ui.weak("The monitor does not report its size."),
        };
    });
}

/// Sets what `target` shows, from the library.
pub fn apply_source(app: &mut App, target: &Target, source: Source) {
    let t = target.clone();
    app.edit(|c| c.set_source(&t, Some(source)));
}
