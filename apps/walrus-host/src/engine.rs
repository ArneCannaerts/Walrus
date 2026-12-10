//! The host's main loop: reacts to platform events, keeps one output (window
//! plus swapchain) per monitor, and draws only when something changed.
//!
//! Everything here runs on one thread. It sleeps on a [`Waiter`] that the
//! platform thread, the image loader and video decoders wake, and, when
//! something animates, until the earliest time any visible output next
//! changes. A static wallpaper costs nothing between changes: no timers, no
//! polling.
//!
//! Content is fitted to a *target*: the output itself, or for a spanned
//! group the whole span, of which each output then draws its own part.

use crate::images::{ImageKind, ImageLoader, ImageRef, ImageSet, ImageState, Need};
use crate::scenes::{self, LoadedScene};
use crate::text::{TextNeeds, TextSystem};
use crate::videos::{VideoFrame, VideoSet};
use anyhow::Context;
use crossbeam_channel::{Receiver, Sender};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use walrus_config::{Config, Content, DEFAULT_FILE, Wallpaper, profiles};
use walrus_core::{Affine2, FitMode, MonitorInfo, NextChange, RectF, SizeU, fit_source};
use walrus_platform::wait::Waiter;
use walrus_platform::{
    Occlusion, OutputWindow, Platform, PlatformCommand, PlatformEvent, PlatformOptions, PowerEvent, SessionEvent, TrayAction, shell,
};
use walrus_render::{
    BlendMode, Compositor, DrawItem, FrameSnapshot, Gpu, OutputSurface, PresentOutcome, Quad, QuadSource, SURFACE_VIEW_FORMAT, TextEngine,
    TextureStore, Wrap, present_frames,
};
use walrus_scene::CompiledScene;
use walrus_scene::compiled::AssetKind;
use walrus_scene::eval::{CacheScope, Resources, Texture, View, evaluate};
use walrus_text::{TextLayout, TextStyle};
use walrus_widgets::{Providers, SceneInputs, SourceId};

/// Where the host keeps its files.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config_file: PathBuf,
    /// Compiled scene caches.
    pub scene_cache: PathBuf,
}

/// Start-up options.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Animate even where windows cover the wallpaper. For measuring
    /// animation cost on a desktop in use; never needed otherwise.
    pub ignore_occlusion: bool,
}

impl Paths {
    pub fn config_dir(&self) -> &Path {
        self.config_file.parent().unwrap_or(Path::new("."))
    }
}

/// GPU objects that are rebuilt together after a device loss.
#[derive(Debug)]
struct Renderer {
    gpu: Gpu,
    compositor: Compositor,
    textures: TextureStore,
}

impl Renderer {
    fn new(device_lost: &Arc<AtomicBool>, wake: walrus_platform::wait::Wake) -> anyhow::Result<Self> {
        let gpu = Gpu::new().context("could not start the GPU")?;
        let flag = device_lost.clone();
        gpu.device.set_device_lost_callback(move |reason, message| {
            tracing::error!("GPU device lost ({reason:?}): {message}");
            flag.store(true, Ordering::SeqCst);
            wake.wake();
        });
        let textures = TextureStore::new(&gpu.device);
        textures.init(&gpu.queue);
        let compositor = Compositor::new(&gpu.device, &textures);
        Ok(Self { gpu, compositor, textures })
    }
}

/// One monitor's wallpaper output.
#[derive(Debug)]
struct Output {
    monitor: MonitorInfo,
    wallpaper: Wallpaper,
    /// Window behind the icons, once the platform thread has made it.
    window: Option<OutputWindow>,
    surface: Option<OutputSurface>,
    occlusion: Occlusion,
    /// What covers the monitor, as the platform reports it; `occlusion` is
    /// what the settings make of it.
    raw_occlusion: Occlusion,
    /// Needs drawing (new window, new size, new image, ...).
    dirty: bool,
    /// When animated content needs the next frame.
    next_due: Option<Instant>,
    /// Identifies this output's cached layers in the compositor.
    cache_scope: u64,
}

/// A scene shown on at least one output, with its clock.
#[derive(Debug)]
struct SceneRuntime {
    loaded: LoadedScene,
    /// Scene time 0.
    start: Instant,
    /// The scene's live values (clocks, system load, weather).
    inputs: SceneInputs,
}

#[derive(Debug)]
pub struct Engine {
    platform: Option<Platform>,
    events: Receiver<PlatformEvent>,
    waiter: Waiter,
    device_lost: Arc<AtomicBool>,
    /// Declared before the renderer: players release their GPU objects first.
    videos: VideoSet,
    renderer: Option<Renderer>,
    loader: ImageLoader,
    images: ImageSet,
    /// Fonts and text layout, while a shown scene has text.
    text: TextSystem,
    /// Clocks and sampled values (CPU, memory, network, weather) that
    /// scenes read; sampling runs only while a scene that reads a value is
    /// visible.
    providers: Providers,
    /// The sampled sources running now, to notice when that has to change.
    sampling: HashSet<SourceId>,
    paths: Paths,
    options: Options,
    config: Config,
    /// The profile the settings come from, while one is in use.
    profile: Option<String>,
    /// The image Windows uses, shown where the config names none.
    windows_wallpaper: Option<PathBuf>,
    outputs: Vec<Output>,
    monitors: Vec<MonitorInfo>,
    /// Scenes by the path the settings name; `None` if it failed to load.
    scenes: HashMap<PathBuf, Option<SceneRuntime>>,
    /// Bumped whenever cached layers may be out of date (images, sizes,
    /// settings changed).
    cache_epoch: u64,
    next_cache_scope: u64,
    /// Whether the platform currently tracks window visibility.
    tracking_visibility: bool,
    /// Set when the monitors now hang off another GPU (e.g. a docked laptop).
    change_gpu: bool,
    user_paused: bool,
    tray_labels: walrus_platform::TrayLabels,
    on_battery: bool,
    battery_saver: bool,
    display_off: bool,
    session_inactive: bool,
    /// Requests from the studio, answered on this thread.
    requests: Receiver<(walrus_ipc::Request, Sender<walrus_ipc::Response>)>,
    /// Keeps the pipe open; dropped with the engine.
    _ipc: Option<walrus_ipc::Server>,
    /// Why the last reload failed, until one succeeds.
    config_error: Option<String>,
    quit: bool,
}

impl Engine {
    pub fn new(paths: Paths, options: Options) -> anyhow::Result<Self> {
        let waiter = Waiter::new().context("could not create the wait timer")?;
        let config = load_or_create_config(&paths.config_file);
        let device_lost = Arc::new(AtomicBool::new(false));
        let renderer = Renderer::new(&device_lost, waiter.waker())?;
        let loader = ImageLoader::new(waiter.waker()).context("could not start the image thread")?;
        let wake = waiter.waker();
        let providers = Providers::new(
            Arc::new({
                let wake = waiter.waker();
                move || wake.wake()
            }),
            paths.scene_cache.parent().map(|p| p.join("weather")),
        );
        // Visibility tracking stays off: static wallpapers do not need it and
        // it costs wakeups while the user works. Animated content turns it on.
        let platform_options = PlatformOptions { tray: true, notify: Some(Box::new(move || wake.wake())), track_visibility: false };
        let (platform, events) = Platform::start(platform_options).context("could not start the platform thread")?;
        let (request_tx, requests) = crossbeam_channel::unbounded();
        let ipc = {
            let wake = waiter.waker();
            walrus_ipc::Server::start(move |request| {
                let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
                if request_tx.send((request, reply_tx)).is_err() {
                    return walrus_ipc::Response::Error("the host is shutting down".into());
                }
                wake.wake();
                reply_rx
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_else(|_| walrus_ipc::Response::Error("the host did not answer in time".into()))
            })
            .map_err(|e| tracing::warn!("the studio cannot connect to this host: {e}"))
            .ok()
        };
        Ok(Self {
            platform: Some(platform),
            events,
            waiter,
            device_lost,
            videos: VideoSet::default(),
            renderer: Some(renderer),
            loader,
            images: ImageSet::default(),
            text: TextSystem::default(),
            providers,
            sampling: HashSet::new(),
            paths,
            options,
            config,
            profile: None,
            windows_wallpaper: shell::current_wallpaper(),
            outputs: Vec::new(),
            monitors: Vec::new(),
            scenes: HashMap::new(),
            cache_epoch: 0,
            next_cache_scope: 0,
            tracking_visibility: false,
            change_gpu: false,
            user_paused: false,
            tray_labels: walrus_platform::TrayLabels::default(),
            on_battery: false,
            battery_saver: false,
            display_off: false,
            session_inactive: false,
            requests,
            _ipc: ipc,
            config_error: None,
            quit: false,
        })
    }

    /// Runs until Quit is chosen in the tray menu or Windows ends the session.
    pub fn run(mut self) -> anyhow::Result<()> {
        while !self.quit {
            while let Ok(event) = self.events.try_recv() {
                self.handle(event);
            }
            if self.device_lost.swap(false, Ordering::SeqCst) {
                self.rebuild_renderer("after device loss")?;
            } else if std::mem::take(&mut self.change_gpu) {
                self.rebuild_renderer("on the GPU that now drives the most monitors")?;
            }
            while let Some(loaded) = self.loader.try_recv() {
                let Some(r) = &mut self.renderer else { break };
                if self.images.finish(loaded, &r.gpu, &mut r.textures) {
                    // Cheap: only outputs that can draw now actually render.
                    self.invalidate_all();
                }
            }
            if self.text.poll() {
                self.invalidate_all();
            }
            self.apply_samples();
            while let Ok((request, reply)) = self.requests.try_recv() {
                let _ = reply.send(self.answer(request));
            }
            if self.quit {
                break;
            }
            let invisible = self.display_off || self.session_inactive;
            if let Some(r) = &mut self.renderer
                && self.videos.set_suspended(invisible, &r.gpu, &mut r.textures, &self.waiter.waker())
            {
                self.cache_epoch += 1;
            }
            let now = Instant::now();
            self.sync_providers();
            self.sync_videos(now);
            for o in &mut self.outputs {
                // Covered outputs skip animation frames; they catch up when uncovered.
                if o.occlusion == Occlusion::Visible && o.next_due.is_some_and(|due| due <= now) {
                    o.next_due = None;
                    o.dirty = true;
                }
            }
            self.render();
            // Sleeps until the next event, or the next animation frame.
            self.waiter.wait_until(self.next_deadline());
        }
        tracing::info!("shutting down");
        self.outputs.clear(); // swapchains go before their windows
        if let Some(p) = self.platform.take() {
            p.shutdown();
        }
        Ok(())
    }

    fn platform(&self) -> &Platform {
        self.platform.as_ref().expect("platform runs until shutdown")
    }

    /// Redraw everything, and drop cached layers (images or sizes changed).
    fn invalidate_all(&mut self) {
        self.cache_epoch += 1;
        self.outputs.iter_mut().for_each(|o| o.dirty = true);
    }

    /// Redraws what animated or read live values while it was held back.
    fn catch_up(&mut self) {
        let scenes = &self.scenes;
        self.outputs.iter_mut().filter(|o| o.next_due.is_some() || reads_live_values(scenes, &o.wallpaper)).for_each(|o| o.dirty = true);
    }

    /// Whether animated content may advance at all.
    fn animation_allowed(&self) -> bool {
        let b = &self.config.behavior;
        !(self.user_paused
            || self.display_off
            || self.session_inactive
            || (b.pause_on_battery && self.on_battery)
            || (b.pause_on_battery_saver && self.battery_saver))
    }

    /// What covers a monitor, given what the platform reports and the settings.
    fn effective_occlusion(&self, reported: Occlusion) -> Occlusion {
        if self.options.ignore_occlusion || !self.config.behavior.pause_when_covered { Occlusion::Visible } else { reported }
    }

    /// The earliest time a visible output needs a frame, if any.
    fn next_deadline(&self) -> Option<Instant> {
        if !self.animation_allowed() {
            return None;
        }
        self.outputs.iter().filter(|o| o.occlusion == Occlusion::Visible).filter_map(|o| o.next_due).min()
    }

    /// Runs the sampled sources the visible outputs' scenes read, and no
    /// others: a covered or paused wallpaper costs nothing.
    fn sync_providers(&mut self) {
        let allowed = self.animation_allowed();
        let mut wanted: HashSet<SourceId> = HashSet::new();
        for o in self.outputs.iter().filter(|o| allowed && o.occlusion == Occlusion::Visible) {
            if let Some(rt) = scene_runtime(&self.scenes, &o.wallpaper) {
                wanted.extend(rt.inputs.sources());
            }
        }
        if wanted != self.sampling {
            self.providers.set_active(&wanted);
            self.sampling = wanted;
        }
    }

    /// Redraws the visible outputs whose scenes read a source that has a new
    /// sample. Covered outputs catch up when they are uncovered.
    fn apply_samples(&mut self) {
        let updated = self.providers.take_updated();
        if updated.is_empty() {
            return;
        }
        let allowed = self.animation_allowed();
        for o in &mut self.outputs {
            if !(allowed && o.occlusion == Occlusion::Visible) {
                continue;
            }
            if scene_runtime(&self.scenes, &o.wallpaper).is_some_and(|rt| updated.iter().any(|s| rt.inputs.sources().contains(s))) {
                o.dirty = true;
            }
        }
    }

    /// Plays the videos some visible output shows, pauses the others, and
    /// schedules outputs for frames that have been decoded since they last
    /// drew.
    fn sync_videos(&mut self, now: Instant) {
        let allowed = self.animation_allowed();
        let mut playing: HashSet<&Path> = HashSet::new();
        for o in &mut self.outputs {
            let visible = allowed && o.occlusion == Occlusion::Visible;
            for path in videos_of(&self.scenes, &o.wallpaper) {
                if visible {
                    playing.insert(path);
                    if let Some(t) = self.videos.next_frame_at(path) {
                        o.next_due = Some(o.next_due.map_or(t, |d| d.min(t)));
                    }
                }
            }
        }
        self.videos.set_playing(&playing, now);
    }

    fn handle(&mut self, event: PlatformEvent) {
        match event {
            PlatformEvent::MonitorsChanged(list) => self.monitors_changed(list),
            PlatformEvent::OutputsReady(windows) => self.outputs_ready(windows),
            PlatformEvent::DesktopLost => {
                tracing::warn!("desktop window lost; recreating outputs");
                self.cache_epoch += 1;
                for o in &mut self.outputs {
                    o.surface = None;
                    o.window = None;
                }
                let _ = self.platform().send(PlatformCommand::SyncOutputs(self.monitors.clone()));
            }
            PlatformEvent::DesktopUnavailable(reason) => tracing::warn!("desktop not available yet: {reason}"),
            PlatformEvent::Visibility(states) => {
                for (id, reported) in states {
                    let occlusion = self.effective_occlusion(reported);
                    if let Some(o) = self.outputs.iter_mut().find(|o| o.monitor.id == id) {
                        o.raw_occlusion = reported;
                        if o.occlusion != occlusion {
                            tracing::debug!("{}: {occlusion:?}", o.monitor.name);
                            // Uncovered: animated content has not been drawn
                            // while hidden, so catch up now.
                            if occlusion == Occlusion::Visible && (o.next_due.is_some() || reads_live_values(&self.scenes, &o.wallpaper)) {
                                o.dirty = true;
                            }
                        }
                        o.occlusion = occlusion;
                    }
                }
            }
            PlatformEvent::Power(p) => {
                tracing::debug!("power event: {p:?}");
                let was_allowed = self.animation_allowed();
                match p {
                    PowerEvent::DisplayOff => self.display_off = true,
                    PowerEvent::DisplayOn | PowerEvent::DisplayDimmed => self.display_off = false,
                    PowerEvent::Resumed => self.invalidate_all(),
                    PowerEvent::OnBattery(b) => self.on_battery = b,
                    PowerEvent::BatterySaver(b) => self.battery_saver = b,
                    PowerEvent::Suspending => {}
                }
                if !was_allowed && self.animation_allowed() {
                    self.catch_up();
                }
            }
            PlatformEvent::Session(s) => {
                tracing::debug!("session event: {s:?}");
                self.session_inactive = matches!(s, SessionEvent::Locked | SessionEvent::Inactive);
                if !self.session_inactive {
                    // Cheap insurance: content can be lost across session switches.
                    self.invalidate_all();
                }
            }
            PlatformEvent::Tray(action) => match action {
                TrayAction::TogglePause => self.toggle_pause(),
                TrayAction::Reload => {
                    let _ = self.reload_config();
                }
                TrayAction::OpenConfigFolder => {
                    if let Err(e) = shell::open(self.paths.config_dir()) {
                        tracing::error!("could not open {}: {e}", self.paths.config_dir().display());
                    }
                }
                TrayAction::Quit => self.quit = true,
            },
            PlatformEvent::EndSession | PlatformEvent::QuitRequested => self.quit = true,
        }
    }

    fn monitors_changed(&mut self, list: Vec<MonitorInfo>) {
        // Release swapchains of vanished monitors before their windows are destroyed.
        let mut dropped_scopes = Vec::new();
        self.outputs.retain(|o| {
            let keep = list.iter().any(|m| m.id == o.monitor.id);
            if !keep {
                tracing::info!("monitor removed: {} ({})", o.monitor.name, o.monitor.id.short_key());
                dropped_scopes.push(o.cache_scope);
            }
            keep
        });
        if let Some(r) = &mut self.renderer {
            dropped_scopes.into_iter().for_each(|s| r.compositor.drop_cache_scope(s));
        }
        self.cache_epoch += 1;
        for m in &list {
            match self.outputs.iter_mut().find(|o| o.monitor.id == m.id) {
                Some(o) => {
                    if o.monitor != *m {
                        o.monitor = m.clone();
                        o.dirty = true;
                    }
                }
                None => {
                    tracing::info!("monitor added: {} ({})", m.name, m.id.short_key());
                    self.next_cache_scope += 1;
                    self.outputs.push(Output {
                        monitor: m.clone(),
                        wallpaper: Wallpaper::default(),
                        window: None,
                        surface: None,
                        occlusion: Occlusion::Visible,
                        raw_occlusion: Occlusion::Visible,
                        dirty: true,
                        next_due: None,
                        cache_scope: self.next_cache_scope,
                    });
                }
            }
        }
        self.monitors = list;
        self.select_config();
        // Monitors may now hang off another GPU (docking a laptop, a new cable).
        if let Some(r) = &self.renderer
            && let (Some(current), Some(best)) = (r.gpu.adapter_id, walrus_render::display_adapter())
            && current != best
        {
            self.change_gpu = true;
        }
        self.apply_config();
        let _ = self.platform().send(PlatformCommand::SyncOutputs(self.monitors.clone()));
    }

    fn outputs_ready(&mut self, windows: Vec<OutputWindow>) {
        self.cache_epoch += 1;
        let Some(r) = &self.renderer else { return };
        for o in &mut self.outputs {
            let window = windows.iter().find(|w| w.monitor.id == o.monitor.id);
            let size = o.monitor.desktop_rect.size();
            match window {
                None => {
                    o.surface = None;
                    o.window = None;
                }
                Some(w) if o.window.as_ref().map(|old| old.hwnd) == Some(w.hwnd) && o.surface.is_some() => {
                    if let Some(s) = &mut o.surface
                        && s.size() != size
                    {
                        s.resize(&r.gpu, size);
                        o.dirty = true;
                    }
                }
                Some(w) => {
                    o.surface = None; // never keep a swapchain on a window we replaced
                    o.window = Some(w.clone());
                    o.surface = create_surface(&r.gpu, w, size);
                    o.dirty = true;
                }
            }
        }
    }

    /// The settings that apply to the monitors connected now: those of the
    /// profile made for exactly them, or else the settings file.
    fn load_config(&self) -> Result<(Config, Option<String>), walrus_config::ConfigError> {
        let all = profiles::list(&profiles::dir_of(&self.paths.config_file));
        if let Some(p) = profiles::matching(&all, &self.monitors) {
            return Ok((p.config.clone(), Some(p.name.clone())));
        }
        Config::load(&self.paths.config_file).map(|c| (c, None))
    }

    /// Switches profile when the connected monitors call for another one.
    /// Returns whether the settings changed.
    fn select_config(&mut self) -> bool {
        match self.load_config() {
            Ok((config, profile)) if config != self.config || profile != self.profile => {
                match &profile {
                    Some(p) => tracing::info!("using profile {p:?} for the connected monitors"),
                    None => tracing::info!("using the settings file"),
                }
                self.config = config;
                self.profile = profile;
                true
            }
            Ok(_) => false,
            Err(e) => {
                tracing::error!("{e}; keeping the previous configuration");
                false
            }
        }
    }

    /// What the studio asks for.
    fn answer(&mut self, request: walrus_ipc::Request) -> walrus_ipc::Response {
        use walrus_ipc::{Request, Response};
        match request {
            Request::Status => Response::Status(Box::new(self.status())),
            Request::Reload => match self.reload_config() {
                Ok(()) => Response::Done,
                Err(message) => Response::Error(message),
            },
            Request::SetPaused(paused) => {
                if self.user_paused != paused {
                    self.toggle_pause();
                }
                Response::Done
            }
            Request::Quit => {
                self.quit = true;
                Response::Done
            }
        }
    }

    fn status(&self) -> walrus_ipc::Status {
        let held_back = if self.display_off {
            Some("the displays are off")
        } else if self.session_inactive {
            Some("the session is locked or switched away")
        } else if self.config.behavior.pause_on_battery && self.on_battery {
            Some("the PC runs on battery")
        } else if self.config.behavior.pause_on_battery_saver && self.battery_saver {
            Some("battery saver is on")
        } else {
            None
        };
        walrus_ipc::Status {
            host_version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: std::process::id(),
            config_file: self.paths.config_file.clone(),
            profile: self.profile.clone(),
            config_error: self.config_error.clone(),
            paused: self.user_paused,
            held_back: held_back.map(str::to_owned),
            monitors: self
                .outputs
                .iter()
                .map(|o| walrus_ipc::MonitorStatus {
                    monitor: o.monitor.clone(),
                    showing: o.wallpaper.content.describe(),
                    group: self.config.entry_of(&o.monitor).and_then(|e| e.group.clone()),
                    covered: o.raw_occlusion != Occlusion::Visible,
                    animated: o.next_due.is_some() || reads_live_values(&self.scenes, &o.wallpaper),
                })
                .collect(),
            private_bytes: walrus_platform::sysinfo::process_private_bytes().unwrap_or(0),
        }
    }

    fn toggle_pause(&mut self) {
        self.user_paused = !self.user_paused;
        tracing::info!("{}", if self.user_paused { "paused" } else { "resumed" });
        let _ = self.platform().send(PlatformCommand::SetPaused(self.user_paused));
        if !self.user_paused {
            self.catch_up();
        }
    }

    fn reload_config(&mut self) -> Result<(), String> {
        match self.load_config() {
            Ok((c, profile)) => {
                tracing::info!("configuration reloaded");
                self.config = c;
                self.profile = profile;
                self.config_error = None;
            }
            Err(e) => {
                tracing::error!("{e}; keeping the previous configuration");
                self.config_error = Some(e.to_string());
                return Err(format!("{e}; the host keeps the previous settings"));
            }
        }
        self.windows_wallpaper = shell::current_wallpaper();
        // Scenes edited on disk are compiled again; unchanged ones are kept.
        self.scenes.retain(|_, rt| match rt {
            Some(rt) => scenes::stamp(&rt.loaded.file).is_ok_and(|s| s == rt.loaded.stamp),
            None => false,
        });
        self.apply_config();
        self.invalidate_all();
        Ok(())
    }

    /// Resolves each output's wallpaper, loads the scenes and images they
    /// need, and turns window tracking on while anything animates.
    /// Sets the language from the settings and puts it in the tray menu.
    fn apply_language(&mut self) {
        use walrus_i18n::t;
        walrus_i18n::set(self.config.ui.language.resolve(walrus_platform::locale::user_locale_tag().as_deref()));
        let labels = walrus_platform::TrayLabels {
            pause: t("Pause").into(),
            resume: t("Resume").into(),
            reload: t("Reload configuration").into(),
            open_config: t("Open configuration folder").into(),
            quit: t("Quit Walrus").into(),
        };
        if labels != self.tray_labels {
            let _ = self.platform().send(PlatformCommand::SetTrayLabels(labels.clone()));
            self.tray_labels = labels;
        }
    }

    fn apply_config(&mut self) {
        self.apply_language();
        // Settings may change what counts as covered.
        let covered_pauses = !self.options.ignore_occlusion && self.config.behavior.pause_when_covered;
        for o in &mut self.outputs {
            let effective = if covered_pauses { o.raw_occlusion } else { Occlusion::Visible };
            if effective != o.occlusion {
                o.occlusion = effective;
                o.dirty |= effective == Occlusion::Visible;
            }
        }
        let monitors: Vec<MonitorInfo> = self.outputs.iter().map(|o| o.monitor.clone()).collect();
        for (o, w) in self.outputs.iter_mut().zip(self.config.resolve(&monitors)) {
            if o.wallpaper != w {
                o.wallpaper = w;
                o.dirty = true;
                o.next_due = None;
            }
        }
        self.cache_epoch += 1;

        // Scenes: keep the ones still shown, load new ones.
        self.scenes.retain(|path, _| self.outputs.iter().any(|o| o.wallpaper.scene() == Some(path.as_path())));
        for o in &self.outputs {
            let Some(path) = o.wallpaper.scene() else { continue };
            if self.scenes.contains_key(path) {
                continue;
            }
            let rt = match scenes::load(path, &self.paths.scene_cache) {
                Ok(loaded) => {
                    let inputs = SceneInputs::bind(&mut self.providers, &loaded.scene);
                    Some(SceneRuntime { loaded, start: Instant::now(), inputs })
                }
                Err(e) => {
                    tracing::error!("{e:#}");
                    None
                }
            };
            self.scenes.insert(path.to_owned(), rt);
        }

        let mut needs: HashMap<ImageRef, Need> = HashMap::new();
        let mut add = |image: ImageRef, need: Need| {
            let entry = needs.entry(image).or_insert(need);
            *entry = entry.union(need);
        };
        for o in &self.outputs {
            // Images are decoded for the target they are fitted to (for a
            // span, the whole span).
            let size = fit_target(o).0;
            if let Some(scene) = scene_of(&self.scenes, &o.wallpaper) {
                let view = scene_view(scene, size, &o.wallpaper);
                let m = view.canvas_to_output.0;
                let scale = (m.x_axis.x * m.y_axis.y - m.x_axis.y * m.y_axis.x).abs().sqrt();
                for a in scene.assets.iter().filter(|a| !matches!(a.kind, AssetKind::Video | AssetKind::Font)) {
                    let need = a.max_extent.map(|e| SizeU::new((e.x * scale).ceil() as u32, (e.y * scale).ceil() as u32));
                    add(asset_ref(a), Need(need));
                }
            } else if let Some(path) = image_path(&o.wallpaper, &self.windows_wallpaper) {
                let need = match o.wallpaper.fit {
                    FitMode::Cover | FitMode::Contain | FitMode::Fill => Need(Some(size)),
                    FitMode::Center | FitMode::Tile => Need(None),
                };
                add((path.to_owned(), ImageKind::Still), need);
            }
        }
        let shown_scenes = || self.outputs.iter().filter_map(|o| scene_of(&self.scenes, &o.wallpaper));
        let mut text_needs = TextNeeds::default();
        shown_scenes().for_each(|s| text_needs.add(s));
        self.text.plan(shown_scenes().any(CompiledScene::uses_text), text_needs, self.waiter.waker());
        let wanted_videos: HashSet<PathBuf> =
            self.outputs.iter().flat_map(|o| videos_of(&self.scenes, &o.wallpaper)).map(Path::to_owned).collect();
        if let Some(r) = &mut self.renderer {
            self.images.plan(&needs, &self.loader, &mut r.textures);
            if self.videos.plan(&wanted_videos, &r.gpu, &mut r.textures, &self.waiter.waker()) {
                self.cache_epoch += 1;
            }
        }

        let animating = self
            .outputs
            .iter()
            .any(|o| o.wallpaper.video().is_some() || scene_of(&self.scenes, &o.wallpaper).is_some_and(CompiledScene::is_animated));
        if animating != self.tracking_visibility {
            self.tracking_visibility = animating;
            tracing::debug!("window visibility tracking {}", if animating { "on" } else { "off" });
            let _ = self.platform().send(PlatformCommand::TrackVisibility(animating));
        }
    }

    /// Draws every output that changed. Covered outputs are drawn too (once
    /// per change, so they are right when uncovered); they just do not
    /// animate.
    fn render(&mut self) {
        if self.display_off || self.session_inactive {
            return;
        }
        let max_fps = self.config.behavior.max_fps;
        let Some(r) = &mut self.renderer else { return };
        if !self.outputs.iter().any(|o| o.dirty) {
            return;
        }
        r.compositor.begin_frame();
        let now = Instant::now();
        self.videos.update(now);
        let mut commands = Vec::new();
        let mut frames = Vec::new();
        let mut drawn = Vec::new();
        let mut retry = false;
        for (i, o) in self.outputs.iter_mut().enumerate() {
            if !o.dirty {
                continue;
            }
            let scene = scene_runtime(&self.scenes, &o.wallpaper);
            // What to draw. Waits (`continue`) until the content is decoded,
            // so nothing appears piece by piece or flashes the background.
            let flat = match (&o.wallpaper.content, scene) {
                (Content::Scene(_), Some(rt)) => {
                    let scene = &rt.loaded.scene;
                    let loading = (self.text.is_loading() && scene.uses_text())
                        || scene.assets.iter().any(|a| match a.kind {
                            AssetKind::Video => self.videos.frame(Path::new(&a.path)).is_none() && !self.videos.failed(Path::new(&a.path)),
                            AssetKind::Font => false, // loaded with the text engine
                            _ => self.images.is_loading(&asset_ref(a)),
                        });
                    if loading {
                        continue;
                    }
                    Flat::Nothing
                }
                (Content::Scene(_), None) => Flat::Nothing, // failed to load: background only
                (Content::Video(p), _) => match self.videos.frame(p) {
                    Some(f) => Flat::Video(f),
                    None if self.videos.failed(p) => Flat::Nothing,
                    None => continue, // drawn when the first frame is decoded
                },
                (Content::Image(_) | Content::WindowsWallpaper, _) => match image_path(&o.wallpaper, &self.windows_wallpaper) {
                    Some(p) => match self.images.state(p) {
                        ImageState::Loading => continue,
                        state => Flat::Image(state),
                    },
                    None => Flat::Nothing,
                },
            };
            let Some(surface) = &mut o.surface else { continue };
            let frame = match surface.acquire(&r.gpu) {
                Ok(f) => f,
                Err(PresentOutcome::Lost) => {
                    tracing::warn!("{}: swapchain lost; recreating", o.monitor.name);
                    o.surface = None;
                    o.surface = o.window.as_ref().and_then(|w| create_surface(&r.gpu, w, o.monitor.desktop_rect.size()));
                    retry = o.surface.is_some();
                    continue; // stays dirty; drawn on the next pass
                }
                Err(_) => continue,
            };
            let output_size = surface.size();
            let (target, to_output) = fit_target(o);
            let snapshot = match scene {
                Some(rt) => {
                    let mut view = scene_view(&rt.loaded.scene, target, &o.wallpaper);
                    view.canvas_to_output = view.canvas_to_output.then(&to_output);
                    view.size = output_size;
                    view.cache = Some(CacheScope { scope: o.cache_scope, epoch: self.cache_epoch });
                    let t = now.saturating_duration_since(rt.start).as_secs_f64();
                    let text = self.text.engine();
                    let resources = HostResources {
                        scene: &rt.loaded.scene,
                        images: &self.images,
                        videos: &self.videos,
                        text,
                        live: Live { providers: &self.providers, inputs: &rt.inputs },
                        now,
                    };
                    let ev = evaluate(&rt.loaded.scene, t, &view, &resources);
                    if let Some(engine) = text {
                        r.textures.prepare_glyphs(&r.gpu.device, &r.gpu.queue, &mut engine.borrow_mut(), &ev.snapshot.items);
                    }
                    o.next_due = match ev.next_change {
                        NextChange::Never => None,
                        NextChange::At(t) => Some(rt.start + Duration::from_secs_f64(t.max(0.0))),
                        NextChange::Continuous => Some(now + frame_interval(&o.monitor, max_fps)),
                    };
                    ev.snapshot
                }
                None => {
                    let (image, next) = match flat {
                        Flat::Image(state) => (Some(state), None),
                        Flat::Video(f) => (
                            Some(ImageState::Ready { key: f.key, size: f.size }),
                            o.wallpaper.video().and_then(|p| self.videos.next_frame_at(p)),
                        ),
                        Flat::Nothing => (None, None),
                    };
                    o.next_due = next;
                    placed(snapshot(target, &o.wallpaper, image), &to_output, output_size)
                }
            };
            commands.push(r.compositor.encode(&r.gpu.device, &r.gpu.queue, &r.textures, &snapshot, frame.view(), SURFACE_VIEW_FORMAT));
            frames.push(frame);
            drawn.push(i);
        }
        if retry {
            // A recreated surface needs another pass right away.
            self.waiter.waker().wake();
        }
        if let Some(engine) = self.text.engine() {
            engine.borrow_mut().next_frame();
        }
        if frames.is_empty() {
            return;
        }
        present_frames(&r.gpu, commands, frames);
        if r.gpu.presentation_lost() {
            self.device_lost.store(true, Ordering::SeqCst);
            self.waiter.waker().wake();
        }
        // Nothing will be drawn until something changes: free the layers
        // groups and masks used instead of keeping them for the next frame.
        if self.outputs.iter().all(|o| o.next_due.is_none()) {
            r.compositor.trim();
        }
        for i in drawn {
            let o = &mut self.outputs[i];
            o.dirty = false;
            tracing::trace!("drew {}", o.monitor.name);
        }
    }

    fn rebuild_renderer(&mut self, why: &str) -> anyhow::Result<()> {
        tracing::warn!("rebuilding the renderer {why}");
        for o in &mut self.outputs {
            o.surface = None;
        }
        self.videos.clear();
        self.renderer = None;
        self.images = ImageSet::default();
        self.cache_epoch += 1;
        let renderer = Renderer::new(&self.device_lost, self.waiter.waker())?;
        for o in &mut self.outputs {
            if let Some(w) = &o.window {
                o.surface = create_surface(&renderer.gpu, w, o.monitor.desktop_rect.size());
            }
            o.dirty = true;
        }
        self.renderer = Some(renderer);
        self.apply_config();
        Ok(())
    }
}

fn create_surface(gpu: &Gpu, window: &OutputWindow, size: walrus_core::SizeU) -> Option<OutputSurface> {
    match OutputSurface::new(gpu, window.hwnd, size) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::error!("could not create a swapchain for {}: {e}", window.monitor.name);
            None
        }
    }
}

/// What a plain (non-scene) wallpaper draws.
#[derive(Clone, Copy, Debug)]
enum Flat {
    Image(ImageState),
    Video(VideoFrame),
    Nothing,
}

/// The image a plain image wallpaper shows.
fn image_path<'a>(w: &'a Wallpaper, windows_wallpaper: &'a Option<PathBuf>) -> Option<&'a Path> {
    match &w.content {
        Content::Image(p) => Some(p),
        Content::WindowsWallpaper => windows_wallpaper.as_deref(),
        Content::Scene(_) | Content::Video(_) => None,
    }
}

/// Every video an output shows: its own, or those in its scene.
fn videos_of<'a>(scenes: &'a HashMap<PathBuf, Option<SceneRuntime>>, w: &'a Wallpaper) -> Vec<&'a Path> {
    match (w.video(), scene_of(scenes, w)) {
        (Some(p), _) => vec![p],
        (None, Some(scene)) => scene.assets.iter().filter(|a| a.kind == AssetKind::Video).map(|a| Path::new(&a.path)).collect(),
        (None, None) => Vec::new(),
    }
}

/// The size content is fitted to, and how that target maps onto the
/// output: the output itself, or for a spanned group the whole span.
fn fit_target(o: &Output) -> (SizeU, Affine2) {
    let size = o.monitor.desktop_rect.size();
    match &o.wallpaper.span {
        Some(span) => (span.span_size(), span.span_to_output(size)),
        None => (size, Affine2::IDENTITY),
    }
}

/// `snapshot`, drawn for its fitting target, moved onto an output.
fn placed(mut snapshot: FrameSnapshot, to_output: &Affine2, output: SizeU) -> FrameSnapshot {
    for item in &mut snapshot.items {
        if let DrawItem::Quad(q) = item {
            q.transform = q.transform.then(to_output);
        }
    }
    snapshot.size = output;
    snapshot
}

fn scene_runtime<'a>(scenes: &'a HashMap<PathBuf, Option<SceneRuntime>>, w: &Wallpaper) -> Option<&'a SceneRuntime> {
    scenes.get(w.scene()?)?.as_ref()
}

/// Whether the wallpaper is a scene that reads live values.
fn reads_live_values(scenes: &HashMap<PathBuf, Option<SceneRuntime>>, w: &Wallpaper) -> bool {
    scene_of(scenes, w).is_some_and(CompiledScene::uses_sources)
}

fn scene_of<'a>(scenes: &'a HashMap<PathBuf, Option<SceneRuntime>>, w: &Wallpaper) -> Option<&'a CompiledScene> {
    scene_runtime(scenes, w).map(|rt| &rt.loaded.scene)
}

/// The scene's canvas fitted to an output like a wallpaper image.
fn scene_view(scene: &CompiledScene, size: SizeU, w: &Wallpaper) -> View {
    View::fit(scene.canvas, size, w.fit, w.focal)
}

/// The image file an asset loads, and how.
fn asset_ref(a: &walrus_scene::compiled::CompiledAsset) -> ImageRef {
    (PathBuf::from(&a.path), if a.kind == AssetKind::AnimatedImage { ImageKind::Animated } else { ImageKind::Still })
}

/// Time between frames of continuous animation on `monitor`.
fn frame_interval(monitor: &MonitorInfo, max_fps: u32) -> Duration {
    let max = f64::from(max_fps);
    let hz = if monitor.refresh_hz.is_finite() && monitor.refresh_hz >= 1.0 { monitor.refresh_hz } else { max };
    Duration::from_secs_f64(1.0 / hz.min(max))
}

/// Gives scene evaluation the textures the image and video sets hold.
struct HostResources<'a> {
    scene: &'a CompiledScene,
    images: &'a ImageSet,
    videos: &'a VideoSet,
    /// `None` while fonts are loading (or no shown scene has text).
    text: Option<&'a RefCell<TextEngine>>,
    live: Live<'a>,
    now: Instant,
}

/// The scene's live values.
struct Live<'a> {
    providers: &'a Providers,
    inputs: &'a SceneInputs,
}

impl Resources for HostResources<'_> {
    fn image(&self, asset: u32) -> Option<Texture> {
        let a = self.scene.assets.get(asset as usize)?;
        let (key, size) = self.images.still(Path::new(&a.path))?;
        Some(Texture { key, source_size: size.as_vec2() })
    }

    fn animated_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
        let a = self.scene.assets.get(asset as usize)?;
        let (key, size, next) = self.images.frame(Path::new(&a.path), time)?;
        Some((Texture { key, source_size: size.as_vec2() }, next))
    }

    fn video_frame(&self, asset: u32, time: f64) -> Option<(Texture, NextChange)> {
        let path = Path::new(&self.scene.assets.get(asset as usize)?.path);
        let frame = self.videos.frame(path)?;
        // Frames not decoded yet wake the engine when they are.
        let next = self
            .videos
            .next_frame_at(path)
            .map_or(NextChange::Never, |at| NextChange::At(time + at.saturating_duration_since(self.now).as_secs_f64()));
        Some((Texture { key: frame.key, source_size: frame.size.as_vec2() }, next))
    }

    fn text_layout(&self, text: &str, style: &TextStyle) -> Option<Arc<TextLayout>> {
        Some(self.text?.borrow_mut().layout(text, style))
    }

    fn input(&self, input: u32, time: f64) -> Option<(walrus_scene::bind::Value, NextChange)> {
        self.live.inputs.read(self.live.providers, input, time)
    }
}

/// The frame for one output: background colour plus the fitted image.
fn snapshot(size: walrus_core::SizeU, w: &Wallpaper, image: Option<ImageState>) -> FrameSnapshot {
    let mut items = Vec::new();
    if let Some(ImageState::Ready { key, size: image_size }) = image {
        let target = RectF::new(0.0, 0.0, size.width as f32, size.height as f32);
        let fit = fit_source(image_size.as_vec2(), target, w.fit, w.focal, w.scale);
        items.push(DrawItem::Quad(Quad {
            source: QuadSource::Texture { key, wrap: if w.fit == FitMode::Tile { Wrap::Repeat } else { Wrap::Clamp } },
            transform: Affine2::from_rect(&fit.dest),
            uv: fit.uv,
            opacity: 1.0,
            blend: BlendMode::Normal,
        }));
    }
    FrameSnapshot { size, clear: w.background, items, cache_scope: None }
}

/// Loads the config file, writing the commented default on first start.
/// A broken file is reported and replaced by defaults for this run (the
/// file itself is left alone so nothing the user wrote is lost).
fn load_or_create_config(path: &Path) -> Config {
    if !path.exists() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match std::fs::write(path, DEFAULT_FILE) {
            Ok(()) => tracing::info!("wrote default configuration to {}", path.display()),
            Err(e) => tracing::warn!("could not write {}: {e}", path.display()),
        }
    }
    match Config::load(path) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("{e}; using defaults");
            Config::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_core::{Color, FocalPoint, SizeU};
    use walrus_render::TextureKey;

    fn wallpaper(fit: FitMode) -> Wallpaper {
        Wallpaper { fit, focal: FocalPoint::CENTER, scale: 1.0, background: Color::WHITE, ..Default::default() }
    }

    #[test]
    fn snapshot_without_image_is_background_only() {
        let s = snapshot(SizeU::new(100, 50), &wallpaper(FitMode::Cover), Some(ImageState::Failed));
        assert!(s.items.is_empty());
        assert_eq!(s.clear, Color::WHITE);
    }

    #[test]
    fn tile_repeats_and_cover_clamps() {
        let ready = Some(ImageState::Ready { key: TextureKey(1), size: SizeU::new(10, 10) });
        for (fit, wrap) in [(FitMode::Tile, Wrap::Repeat), (FitMode::Cover, Wrap::Clamp)] {
            let s = snapshot(SizeU::new(100, 50), &wallpaper(fit), ready);
            let DrawItem::Quad(q) = &s.items[0] else { panic!() };
            assert_eq!(q.source, QuadSource::Texture { key: TextureKey(1), wrap });
        }
    }
}
