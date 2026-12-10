use crate::host::{Command, Event, HostLink, HostState};
use crate::library::{self, Item};
use crate::state::{Paths, StudioState};
use crate::thumbs::Thumbs;
use eframe::egui;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use walrus_config::Config;
use walrus_config::edit::Target;
use walrus_config::profiles::{self, Profile};
use walrus_core::MonitorInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Monitors,
    Library,
    Settings,
    /// The scene editor; only reachable while a scene is open.
    Editor,
}

pub struct App {
    pub page: Page,
    pub paths: Paths,
    pub studio: StudioState,
    /// The settings being edited; paths are as written in the file.
    pub config: Config,
    /// Why the settings file could not be read, if so (nothing is saved over it then).
    pub config_problem: Option<String>,
    config_stamp: Option<std::time::SystemTime>,
    pub monitors: Vec<MonitorInfo>,
    pub host: HostLink,
    pub host_state: HostState,
    pub toast: Option<(String, bool, Instant)>,
    pub items: Vec<Item>,
    pub thumbs: Thumbs,
    pub profiles: Vec<Profile>,
    /// What a click on a library item sets.
    pub target: Target,
    pub search: String,
    pub autostart: bool,
    pub ui: crate::settings_page::Fields,
    pub library_ui: crate::library_page::Fields,
    pub mon: crate::monitors_page::Fields,
    /// The scene being edited, if any.
    pub editor: Option<crate::editor_page::Session>,
    pub editor_ui: crate::editor_page::Fields,
    pub ctx: egui::Context,
    jobs: (crossbeam_channel::Sender<crate::editor_page::JobResult>, crossbeam_channel::Receiver<crate::editor_page::JobResult>),
    /// The picture Windows shows as its own wallpaper, for monitors that have not been given one.
    pub windows_wallpaper: Option<PathBuf>,
    screenshot: Option<PathBuf>,
    frames: u32,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: Option<PathBuf>,
        sandbox: Option<PathBuf>,
        page: Page,
        edit: Option<(PathBuf, Vec<u32>)>,
        screenshot: Option<PathBuf>,
    ) -> App {
        let paths = match sandbox {
            Some(dir) => Paths::in_folder(&dir),
            None => Paths::new(config),
        };
        let ctx = cc.egui_ctx.clone();
        let repaint = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let studio = StudioState::load(&paths.state);
        let mut app = App {
            page,
            studio,
            config: Config::default(),
            config_problem: None,
            config_stamp: None,
            monitors: walrus_platform::monitors::enumerate_monitors().unwrap_or_default(),
            host: HostLink::start(repaint.clone()),
            host_state: HostState::Unknown,
            toast: None,
            items: Vec::new(),
            thumbs: Thumbs::new(repaint),
            profiles: Vec::new(),
            target: Target::Everywhere,
            search: String::new(),
            autostart: walrus_platform::shell::autostart::command(crate::settings_page::AUTOSTART_NAME).is_some(),
            ui: Default::default(),
            library_ui: Default::default(),
            mon: Default::default(),
            editor: None,
            editor_ui: Default::default(),
            ctx: ctx.clone(),
            jobs: crossbeam_channel::unbounded(),
            windows_wallpaper: walrus_platform::shell::current_wallpaper(),
            paths,
            screenshot,
            frames: 0,
        };
        app.reload_config();
        app.rescan();
        style(&ctx);
        if let Some((folder, select)) = edit {
            crate::editor_page::open(&mut app, &folder);
            if let Some(s) = &mut app.editor {
                s.editor.selection =
                    select.into_iter().map(walrus_scene::document::NodeId).filter(|id| s.editor.doc.node(*id).is_some()).collect();
            }
        }
        app
    }

    /// Reads the settings file (a missing file is an empty configuration).
    pub fn reload_config(&mut self) {
        self.config_stamp = std::fs::metadata(&self.paths.settings).and_then(|m| m.modified()).ok();
        if !self.paths.settings.exists() {
            self.config = Config::default();
            self.config_problem = None;
        } else {
            match Config::load_for_editing(&self.paths.settings) {
                Ok(c) => {
                    self.config = c;
                    self.config_problem = None;
                }
                Err(e) => self.config_problem = Some(e.to_string()),
            }
        }
        self.profiles = profiles::list(&profiles::dir_of(&self.paths.settings));
    }

    pub fn rescan(&mut self) {
        self.items = library::scan(&self.studio, &self.paths.library);
    }

    /// Runs `work` on a thread of its own; its result comes back to the
    /// window thread, which handles it on the next frame.
    pub fn spawn_job(&self, work: impl FnOnce() -> crate::editor_page::JobResult + Send + 'static) {
        let (tx, ctx) = (self.jobs.0.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = work();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    pub fn save_studio(&self) {
        self.studio.save(&self.paths.state);
    }

    pub fn say(&mut self, message: impl Into<String>, error: bool) {
        self.toast = Some((message.into(), error, Instant::now()));
    }

    /// Changes the settings, saves them and tells the host. Nothing is
    /// written over a file the studio could not read.
    pub fn edit(&mut self, change: impl FnOnce(&mut Config) -> Result<(), String>) {
        if let Some(problem) = &self.config_problem {
            let message = format!("The settings file has an error, fix it first: {problem}");
            self.say(message, true);
            return;
        }
        let mut candidate = self.config.clone();
        if let Err(e) = change(&mut candidate) {
            self.say(e, true);
            return;
        }
        if candidate == self.config {
            return;
        }
        match candidate.save(&self.paths.settings) {
            Ok(()) => {
                self.config = candidate;
                self.config_stamp = std::fs::metadata(&self.paths.settings).and_then(|m| m.modified()).ok();
                self.host.send(Command::Reload);
            }
            Err(e) => self.say(format!("Could not save the settings: {e}"), true),
        }
    }

    /// The monitors to show: the host's list while it runs (it knows which
    /// ones it draws on), otherwise what Windows reports.
    pub fn current_monitors(&self) -> Vec<MonitorInfo> {
        match &self.host_state {
            HostState::Running(s) if !s.monitors.is_empty() => s.monitors.iter().map(|m| m.monitor.clone()).collect(),
            _ => self.monitors.clone(),
        }
    }

    fn drain_host(&mut self) {
        while let Some(event) = self.host.poll() {
            match event {
                Event::State(state) => {
                    if let HostState::Running(s) = &state
                        && !s.monitors.is_empty()
                    {
                        self.monitors = s.monitors.iter().map(|m| m.monitor.clone()).collect();
                    }
                    self.host_state = state;
                    // The file may have been changed by hand or by another program.
                    let stamp = std::fs::metadata(&self.paths.settings).and_then(|m| m.modified()).ok();
                    if stamp != self.config_stamp {
                        self.reload_config();
                    }
                }
                Event::Outcome(Ok(message)) => self.say(message, false),
                Event::Outcome(Err(message)) => self.say(message, true),
            }
        }
    }
}

fn style(ctx: &egui::Context) {
    ctx.set_visuals(egui::Visuals::dark());
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
    });
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_host();
        while let Ok(job) = self.jobs.1.try_recv() {
            crate::editor_page::handle_job(self, job);
        }
        if let Some((_, _, at)) = &self.toast
            && at.elapsed() > Duration::from_secs(6)
        {
            self.toast = None;
        }
        // Files dropped on the window join the library.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect());
        if !dropped.is_empty() {
            if self.page == Page::Editor {
                crate::editor_page::drop_files(self, dropped);
            } else {
                crate::library_page::add_paths(self, dropped);
            }
        }
        // A minimized window has nothing to read back (and the read panics), so wait for it to be shown.
        let shown = ctx
            .input(|i| i.viewport().minimized != Some(true) && i.viewport().inner_rect.is_none_or(|r| r.width() > 1.0 && r.height() > 1.0));
        if let Some(path) = self.screenshot.clone() {
            if shown {
                self.frames += 1;
            }
            // The editor's picture is drawn on a thread of its own and takes a moment the first time.
            if self.frames == if self.editor.is_some() { 160 } else { 40 } {
                let closer = ctx.clone();
                ctx.request_screenshot(move |image| {
                    let [w, h] = image.resolution();
                    let _ = image::save_buffer(&path, image.as_raw(), w as u32, h as u32, image::ColorType::Rgba8);
                    closer.send_viewport_cmd(egui::ViewportCommand::Close);
                });
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::left("nav").exact_size(150.0).resizable(false).show(ui, |ui| {
            ui.add_space(8.0);
            ui.heading("Walrus");
            ui.add_space(8.0);
            for (page, label) in [(Page::Monitors, "Monitors"), (Page::Library, "Library"), (Page::Settings, "Settings")] {
                if ui.selectable_label(self.page == page, label).clicked() {
                    self.page = page;
                }
            }
            if self.editor.is_some() && ui.selectable_label(self.page == Page::Editor, "Editor").clicked() {
                self.page = Page::Editor;
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.add_space(8.0);
                host_summary(self, ui);
            });
        });
        egui::Panel::bottom("toast").show_separator_line(false).show(ui, |ui| {
            if let Some((message, error, _)) = &self.toast {
                let color = if *error { egui::Color32::from_rgb(240, 120, 110) } else { egui::Color32::from_rgb(130, 210, 140) };
                ui.colored_label(color, message);
            } else {
                ui.label("");
            }
        });
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(problem) = self.config_problem.clone() {
                ui.colored_label(egui::Color32::from_rgb(240, 120, 110), format!("The settings file could not be read: {problem}"));
                ui.label("The studio will not change it until it is fixed. You can open it from Settings.");
                ui.separator();
            }
            match self.page {
                Page::Monitors => crate::monitors_page::show(self, ui),
                Page::Library => crate::library_page::show(self, ui),
                Page::Settings => crate::settings_page::show(self, ui),
                Page::Editor => crate::editor_page::show(self, ui),
            }
        });
    }
}

/// The host's state in a few words, with the button that fits it.
fn host_summary(app: &mut App, ui: &mut egui::Ui) {
    match app.host_state.clone() {
        HostState::Unknown => {
            ui.weak("Looking for the host…");
        }
        HostState::NotRunning => {
            ui.colored_label(egui::Color32::from_rgb(240, 190, 110), "The host is not running");
            ui.weak("Wallpapers are not shown.");
            if ui.button("Start the host").clicked() {
                app.host.send(Command::Start);
            }
        }
        HostState::Trouble(message) => {
            ui.colored_label(egui::Color32::from_rgb(240, 120, 110), "Trouble talking to the host");
            ui.weak(message);
            if ui.button("Try again").clicked() {
                app.host.send(Command::Refresh);
            }
        }
        HostState::Running(status) => {
            if let Some(why) = &status.held_back {
                ui.colored_label(egui::Color32::from_rgb(240, 190, 110), format!("Paused: {why}"));
            } else if status.paused {
                ui.colored_label(egui::Color32::from_rgb(240, 190, 110), "Paused");
            } else {
                ui.colored_label(egui::Color32::from_rgb(130, 210, 140), "The host is running");
            }
            if let Some(profile) = &status.profile {
                ui.weak(format!("Profile: {profile}"));
            }
            if let Some(error) = &status.config_error {
                ui.colored_label(egui::Color32::from_rgb(240, 120, 110), format!("Settings not applied: {error}"));
            }
            let label = if status.paused { "Resume" } else { "Pause" };
            if ui.button(label).clicked() {
                app.host.send(Command::SetPaused(!status.paused));
            }
        }
    }
}
