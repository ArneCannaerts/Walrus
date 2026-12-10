//! Behaviour, starting with Windows, profiles and the host.

use crate::app::App;
use crate::host::{Command, HostState};
use crate::ui_util::{card, committed};
use eframe::egui;
use walrus_config::profiles;
use walrus_config::{Behavior, FPS_RANGE};
use walrus_i18n::{Language, t, tf};

/// The name of the `Run` entry that starts the host at sign-in.
pub const AUTOSTART_NAME: &str = "Walrus";

#[derive(Default)]
pub struct Fields {
    pub profile_name: String,
    pub profile_auto: bool,
    pub max_fps: Option<u32>,
    /// The interface size being dragged to, applied when the slider is let go.
    pub pending_scale: Option<f32>,
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.heading(t("Settings"));
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        language_and_look(app, ui);
        behaviour(app, ui);
        startup(app, ui);
        profiles_card(app, ui);
        files_and_host(app, ui);
        updates(app, ui);
        problems(app, ui);
    });
}

fn language_and_look(app: &mut App, ui: &mut egui::Ui) {
    let before = app.config.ui.language;
    let mut language = before;
    let (scale_before, contrast_before) = (app.studio.ui_scale(), app.studio.high_contrast);
    let mut scale = app.ui.pending_scale.unwrap_or(scale_before);
    let mut contrast = contrast_before;
    card(ui, |ui| {
        ui.label(egui::RichText::new(t("Language and looks")).strong());
        ui.horizontal(|ui| {
            ui.label(t("Language"));
            egui::ComboBox::from_id_salt("language")
                .selected_text(if language == Language::Auto {
                    tf("Same as Windows ({})", &[&walrus_i18n::current().name()])
                } else {
                    language.own_name().to_owned()
                })
                .show_ui(ui, |ui| {
                    for l in Language::ALL {
                        let name = if l == Language::Auto { t("Same as Windows").to_owned() } else { l.own_name().to_owned() };
                        ui.selectable_value(&mut language, l, name);
                    }
                });
        });
        let r = ui.add(
            egui::Slider::new(&mut scale, crate::state::StudioState::SCALE)
                .text(t("Interface size"))
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
        );
        let scale_done = committed(&r);
        ui.checkbox(&mut contrast, t("High contrast"));
        ui.weak(t("Larger text and stronger outlines are easier to read. Ctrl+Z, Ctrl+S and the other shortcuts work whichever language is chosen."));
        if !scale_done {
            // Show the slider moving, but only resize the window when it is let go of.
            app.ui.pending_scale = Some(scale);
        } else {
            app.ui.pending_scale = None;
            app.studio.scale = Some(scale);
        }
    });
    if language != before {
        app.edit(|c| {
            c.set_language(language);
            Ok(())
        });
    }
    if contrast != contrast_before {
        app.studio.high_contrast = contrast;
    }
    if (app.studio.ui_scale() - scale_before).abs() > f32::EPSILON || contrast != contrast_before {
        app.studio.save(&app.paths.state);
    }
}

fn behaviour(app: &mut App, ui: &mut egui::Ui) {
    let mut b: Behavior = app.config.behavior;
    let before = b;
    card(ui, |ui| {
        ui.label(egui::RichText::new(t("When animated wallpapers pause")).strong());
        ui.checkbox(&mut b.pause_when_covered, t("While a window covers the wallpaper"))
            .on_hover_text(t("A maximized window or a game hides the wallpaper, so nothing is drawn."));
        ui.checkbox(&mut b.pause_on_battery_saver, t("While Windows' battery saver is on"));
        ui.checkbox(&mut b.pause_on_battery, t("Whenever the PC runs on battery"));
        let mut fps = app.ui.max_fps.unwrap_or(b.max_fps);
        let r = ui.add(egui::Slider::new(&mut fps, *FPS_RANGE.start()..=*FPS_RANGE.end()).text(t("Highest frame rate")));
        app.ui.max_fps = Some(fps);
        if committed(&r) {
            b.max_fps = fps;
        }
        ui.weak(t("Still pictures cost nothing either way; this only limits moving wallpapers. Monitors with a lower refresh rate stay below their own."));
    });
    if b != before {
        app.edit(|c| c.set_behavior(b));
        app.ui.max_fps = None;
    }
}

fn startup(app: &mut App, ui: &mut egui::Ui) {
    card(ui, |ui| {
        ui.label(egui::RichText::new(t("Start with Windows")).strong());
        let mut on = app.autostart;
        if ui.checkbox(&mut on, t("Start the Walrus host when I sign in")).changed() {
            let command = if on { crate::host::host_exe().map(|p| format!("\"{}\"", p.display())) } else { None };
            if on && command.is_none() {
                app.say(t("walrus-host.exe was not found next to the studio."), true);
            } else {
                match walrus_platform::shell::autostart::set(AUTOSTART_NAME, command.as_deref()) {
                    Ok(()) => app.autostart = on,
                    Err(e) => app.say(tf("Could not change it: {}", &[&e]), true),
                }
            }
        }
        ui.weak(t("Only the small host starts; the studio opens when you ask for it."));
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
        ui.label(egui::RichText::new(t("Profiles")).strong());
        ui.weak(t("A profile is a saved set of settings. One made for exactly the monitors that are connected (for example, with the laptop docked) switches in by itself."));
        if app.profiles.is_empty() {
            ui.label(t("No profiles yet."));
        }
        let mut apply = None;
        let mut delete = None;
        for p in &app.profiles {
            ui.horizontal(|ui| {
                ui.label(&p.name);
                if active.as_deref() == Some(p.name.as_str()) {
                    ui.colored_label(egui::Color32::from_rgb(130, 210, 140), t("in use"));
                }
                if !p.monitors().is_empty() {
                    ui.weak(tf("for {} monitor(s)", &[&p.monitors().len()]));
                }
                if ui.small_button(t("Use these settings")).on_hover_text(t("Replaces the current settings with this profile's.")).clicked()
                {
                    apply = Some(p.clone());
                }
                if ui.small_button(t("Delete")).clicked() {
                    delete = Some(p.file.clone());
                }
            });
        }
        if let Some(p) = apply {
            if app.config_problem.is_some() {
                app.say(t("Fix the settings file first."), true);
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
            ui.add(egui::TextEdit::singleline(&mut app.ui.profile_name).hint_text(t("Profile name")).desired_width(160.0));
            ui.checkbox(&mut app.ui.profile_auto, t("Switch in when exactly the monitors connected now are connected"));
        });
        if ui.button(t("Save the current settings as a profile")).clicked() {
            let monitors = app.ui.profile_auto.then_some(connected.as_slice());
            match profiles::save(&dir, &app.ui.profile_name, &app.config, monitors) {
                Ok(_) => {
                    app.ui.profile_name.clear();
                    app.reload_config();
                    app.host.send(Command::Reload);
                    app.say(t("Profile saved."), false);
                }
                Err(e) => app.say(e.to_string(), true),
            }
        }
    });
}

fn updates(app: &mut App, ui: &mut egui::Ui) {
    let mut on = app.studio.check_updates;
    let mut url = app.studio.update_url.clone();
    let mut check_now = false;
    card(ui, |ui| {
        ui.label(egui::RichText::new(t("Updates")).strong());
        ui.checkbox(&mut on, t("Look for a newer version when the studio starts"));
        ui.horizontal(|ui| {
            ui.label(t("Address"));
            ui.add(egui::TextEdit::singleline(&mut url).hint_text("https://…").desired_width(360.0));
            check_now = ui.add_enabled(!url.trim().is_empty(), egui::Button::new(t("Check now"))).clicked();
        });
        ui.weak(t("Off until you turn it on and give an address. A check downloads one small file and compares version numbers; nothing is installed by itself."));
    });
    if on != app.studio.check_updates || url != app.studio.update_url {
        app.studio.check_updates = on;
        app.studio.update_url = url;
        app.studio.save(&app.paths.state);
    }
    if check_now {
        app.check_for_updates(true);
    }
}

fn problems(app: &mut App, ui: &mut egui::Ui) {
    let reports = walrus_diag::list(&app.paths.crashes);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    card(ui, |ui| {
        ui.label(egui::RichText::new(t("Problems")).strong());
        if reports.is_empty() {
            ui.label(t("No crashes recorded."));
        } else {
            ui.label(tf("{} crash report(s) on this PC:", &[&reports.len()]));
            for r in reports.iter().take(5) {
                ui.horizontal(|ui| {
                    ui.weak(walrus_diag::ago(now, r.when));
                    let name = r.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    ui.label(if name.contains("host") { t("host") } else { t("studio") });
                    ui.label(&r.summary);
                    if ui.small_button(t("Open")).clicked() {
                        let _ = walrus_platform::shell::open(&r.file);
                    }
                });
            }
        }
        ui.horizontal(|ui| {
            if ui.button(t("Open the reports folder")).clicked() {
                let _ = std::fs::create_dir_all(&app.paths.crashes);
                let _ = walrus_platform::shell::open(&app.paths.crashes);
            }
            if !reports.is_empty() && ui.button(t("Delete the reports")).clicked() {
                walrus_diag::clear(&app.paths.crashes);
            }
            if ui.button(t("Copy a summary for a bug report")).clicked() {
                let text = summary(app);
                ui.ctx().copy_text(text);
                app.say(t("Copied."), false);
            }
        });
        ui.weak(t("Reports stay on this PC; nothing is sent anywhere. They hold the error, the code location and the last lines of the log, and no wallpapers or personal files."));
    });
}

/// What to paste into a bug report.
fn summary(app: &App) -> String {
    let host = match &app.host_state {
        HostState::Running(s) => format!("running, version {}, {:.0} MB", s.host_version, s.private_bytes as f64 / 1e6),
        HostState::NotRunning => "not running".to_owned(),
        HostState::Trouble(m) => format!("trouble: {m}"),
        HostState::Unknown => "unknown".to_owned(),
    };
    format!(
        "Walrus Studio {}
host: {host}
monitors connected: {}
settings problem: {}
crash reports: {}
",
        env!("CARGO_PKG_VERSION"),
        app.current_monitors().len(),
        app.config_problem.as_deref().unwrap_or("none"),
        walrus_diag::list(&app.paths.crashes).len()
    )
}

fn files_and_host(app: &mut App, ui: &mut egui::Ui) {
    card(ui, |ui| {
        ui.label(egui::RichText::new(t("Files")).strong());
        ui.label(tf("Settings: {}", &[&app.paths.settings.display()]));
        ui.label(tf("Library: {}", &[&app.paths.library.display()]));
        ui.horizontal(|ui| {
            if ui.button(t("Open the settings folder")).clicked() {
                let _ = walrus_platform::shell::open(app.paths.config_dir());
            }
            if ui.button(t("Open the library folder")).clicked() {
                let _ = std::fs::create_dir_all(&app.paths.library);
                let _ = walrus_platform::shell::open(&app.paths.library);
            }
        });
    });
    card(ui, |ui| {
        ui.label(egui::RichText::new(t("The host")).strong());
        match app.host_state.clone() {
            HostState::Running(s) => {
                ui.label(tf(
                    "Walrus {} is running (process {}), using {} MB of memory.",
                    &[&s.host_version, &s.pid, &format!("{:.0}", s.private_bytes as f64 / 1e6)],
                ));
                ui.horizontal(|ui| {
                    if ui.button(t("Read the settings again")).clicked() {
                        app.host.send(Command::Reload);
                    }
                    if ui.button(t("Close the host")).on_hover_text(t("Wallpapers stop until the host is started again.")).clicked() {
                        app.host.send(Command::Quit);
                    }
                });
            }
            HostState::NotRunning => {
                ui.label(t("The host is not running."));
                if ui.button(t("Start the host")).clicked() {
                    app.host.send(Command::Start);
                }
            }
            HostState::Trouble(m) => {
                ui.colored_label(egui::Color32::from_rgb(240, 120, 110), m);
            }
            HostState::Unknown => {
                ui.weak(t("Looking for the host…"));
            }
        }
        ui.weak(tf("Walrus Studio {}", &[&env!("CARGO_PKG_VERSION")]));
    });
}
