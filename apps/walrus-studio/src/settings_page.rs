//! Behaviour, starting with Windows, profiles and the host.

use crate::app::App;
use crate::host::{Command, HostState};
use crate::ui_util::{card, committed};
use eframe::egui;
use walrus_config::profiles;
use walrus_config::{Behavior, FPS_RANGE};

/// The name of the `Run` entry that starts the host at sign-in.
pub const AUTOSTART_NAME: &str = "Walrus";

#[derive(Default)]
pub struct Fields {
    pub profile_name: String,
    pub profile_auto: bool,
    pub max_fps: Option<u32>,
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Settings");
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        behaviour(app, ui);
        startup(app, ui);
        profiles_card(app, ui);
        files_and_host(app, ui);
    });
}

fn behaviour(app: &mut App, ui: &mut egui::Ui) {
    let mut b: Behavior = app.config.behavior.clone();
    let before = b.clone();
    card(ui, |ui| {
        ui.label(egui::RichText::new("When animated wallpapers pause").strong());
        ui.checkbox(&mut b.pause_when_covered, "While a window covers the wallpaper")
            .on_hover_text("A maximized window or a game hides the wallpaper, so nothing is drawn.");
        ui.checkbox(&mut b.pause_on_battery_saver, "While Windows' battery saver is on");
        ui.checkbox(&mut b.pause_on_battery, "Whenever the PC runs on battery");
        let mut fps = app.ui.max_fps.unwrap_or(b.max_fps);
        let r = ui.add(egui::Slider::new(&mut fps, *FPS_RANGE.start()..=*FPS_RANGE.end()).text("Highest frame rate"));
        app.ui.max_fps = Some(fps);
        if committed(&r) {
            b.max_fps = fps;
        }
        ui.weak("Still pictures cost nothing either way; this only limits moving wallpapers. Monitors with a lower refresh rate stay below their own.");
    });
    if b != before {
        app.edit(|c| c.set_behavior(b));
        app.ui.max_fps = None;
    }
}

fn startup(app: &mut App, ui: &mut egui::Ui) {
    card(ui, |ui| {
        ui.label(egui::RichText::new("Start with Windows").strong());
        let mut on = app.autostart;
        if ui.checkbox(&mut on, "Start the Walrus host when I sign in").changed() {
            let command = if on { crate::host::host_exe().map(|p| format!("\"{}\"", p.display())) } else { None };
            if on && command.is_none() {
                app.say("walrus-host.exe was not found next to the studio.", true);
            } else {
                match walrus_platform::shell::autostart::set(AUTOSTART_NAME, command.as_deref()) {
                    Ok(()) => app.autostart = on,
                    Err(e) => app.say(format!("Could not change it: {e}"), true),
                }
            }
        }
        ui.weak("Only the small host starts; the studio opens when you ask for it.");
    });
}

fn profiles_card(app: &mut App, ui: &mut egui::Ui) {
    let connected = app.current_monitors();
    let active = match &app.host_state {
        HostState::Running(s) => s.profile.clone(),
        _ => None,
    };
    let dir = profiles::dir_of(&app.paths.settings);
    card(ui, |ui| {
        ui.label(egui::RichText::new("Profiles").strong());
        ui.weak("A profile is a saved set of settings. One made for exactly the monitors that are connected (for example, with the laptop docked) switches in by itself.");
        if app.profiles.is_empty() {
            ui.label("No profiles yet.");
        }
        let mut apply = None;
        let mut delete = None;
        for p in &app.profiles {
            ui.horizontal(|ui| {
                ui.label(&p.name);
                if active.as_deref() == Some(p.name.as_str()) {
                    ui.colored_label(egui::Color32::from_rgb(130, 210, 140), "in use");
                }
                if !p.monitors().is_empty() {
                    ui.weak(format!("for {} monitor(s)", p.monitors().len()));
                }
                if ui.small_button("Use these settings").on_hover_text("Replaces the current settings with this profile's.").clicked() {
                    apply = Some(p.clone());
                }
                if ui.small_button("Delete").clicked() {
                    delete = Some(p.file.clone());
                }
            });
        }
        if let Some(p) = apply {
            if app.config_problem.is_some() {
                app.say("Fix the settings file first.", true);
            } else {
                match profiles::apply(&p, &app.paths.settings) {
                    Ok(()) => {
                        app.reload_config();
                        app.host.send(Command::Reload);
                    }
                    Err(e) => app.say(e.to_string(), true),
                }
            }
        }
        if let Some(file) = delete {
            let _ = std::fs::remove_file(file);
            app.reload_config();
            app.host.send(Command::Reload);
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut app.ui.profile_name).hint_text("Profile name").desired_width(160.0));
            ui.checkbox(&mut app.ui.profile_auto, "Switch in when exactly the monitors connected now are connected");
        });
        if ui.button("Save the current settings as a profile").clicked() {
            let monitors = app.ui.profile_auto.then_some(connected.as_slice());
            match profiles::save(&dir, &app.ui.profile_name, &app.config, monitors) {
                Ok(_) => {
                    app.ui.profile_name.clear();
                    app.reload_config();
                    app.host.send(Command::Reload);
                    app.say("Profile saved.", false);
                }
                Err(e) => app.say(e.to_string(), true),
            }
        }
    });
}

fn files_and_host(app: &mut App, ui: &mut egui::Ui) {
    card(ui, |ui| {
        ui.label(egui::RichText::new("Files").strong());
        ui.label(format!("Settings: {}", app.paths.settings.display()));
        ui.label(format!("Library: {}", app.paths.library.display()));
        ui.horizontal(|ui| {
            if ui.button("Open the settings folder").clicked() {
                let _ = walrus_platform::shell::open(app.paths.config_dir());
            }
            if ui.button("Open the library folder").clicked() {
                let _ = std::fs::create_dir_all(&app.paths.library);
                let _ = walrus_platform::shell::open(&app.paths.library);
            }
        });
    });
    card(ui, |ui| {
        ui.label(egui::RichText::new("The host").strong());
        match app.host_state.clone() {
            HostState::Running(s) => {
                ui.label(format!(
                    "Walrus {} is running (process {}), using {:.0} MB of memory.",
                    s.host_version,
                    s.pid,
                    s.private_bytes as f64 / 1e6
                ));
                ui.horizontal(|ui| {
                    if ui.button("Read the settings again").clicked() {
                        app.host.send(Command::Reload);
                    }
                    if ui.button("Close the host").on_hover_text("Wallpapers stop until the host is started again.").clicked() {
                        app.host.send(Command::Quit);
                    }
                });
            }
            HostState::NotRunning => {
                ui.label("The host is not running.");
                if ui.button("Start the host").clicked() {
                    app.host.send(Command::Start);
                }
            }
            HostState::Trouble(m) => {
                ui.colored_label(egui::Color32::from_rgb(240, 120, 110), m);
            }
            HostState::Unknown => {
                ui.weak("Looking for the host…");
            }
        }
        ui.weak(format!("Walrus Studio {}", env!("CARGO_PKG_VERSION")));
    });
}
