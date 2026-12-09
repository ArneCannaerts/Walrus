//! Small helpers shared by the pages.

use eframe::egui;
use walrus_config::edit::Target;
use walrus_core::{Color, MonitorInfo};

/// Whether an edit control was finished: a click, a typed value left, or the
/// end of a drag. Dragging a slider changes it every frame; saving the file
/// that often would be wasteful.
pub fn committed(r: &egui::Response) -> bool {
    r.drag_stopped() || r.lost_focus() || (r.changed() && !r.dragged() && !r.has_focus())
}

pub fn to_color32(c: Color) -> egui::Color32 {
    let [r, g, b, a] = c.to_srgb8();
    egui::Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub fn from_color32(c: egui::Color32) -> Color {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    Color::from_srgb8(r, g, b, a)
}

pub fn target_name(target: &Target) -> String {
    match target {
        Target::Everywhere => "All monitors".to_owned(),
        Target::Monitor(m) => m.name.clone(),
        Target::Group(g) => format!("Group {g}"),
    }
}

pub fn monitor_label(m: &MonitorInfo) -> String {
    format!("{} ({}×{})", m.name, m.desktop_rect.width, m.desktop_rect.height)
}

/// A card-like frame.
pub fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}
