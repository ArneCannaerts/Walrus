//! The host's main loop: reacts to platform events, keeps one output (window
//! plus swapchain) per monitor, and draws only when something changed.
//!
//! Everything here runs on one thread. It sleeps on a [`Waiter`] that the
//! platform thread and the image loader wake, so a static wallpaper costs
//! nothing between changes: no timers, no polling.

use crate::config::{Config, DEFAULT_FILE, Wallpaper};
use crate::images::{ImageLoader, ImageSet, ImageState, Need};
use anyhow::Context;
use crossbeam_channel::Receiver;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use walrus_core::{Affine2, FitMode, MonitorInfo, RectF, fit_source};
use walrus_platform::wait::Waiter;
use walrus_platform::{
    Occlusion, OutputWindow, Platform, PlatformCommand, PlatformEvent, PlatformOptions, PowerEvent, SessionEvent, TrayAction, shell,
};
use walrus_render::{
    BlendMode, Compositor, DrawItem, FrameSnapshot, Gpu, OutputSurface, PresentOutcome, Quad, QuadSource, SURFACE_VIEW_FORMAT,
    TextureStore, Wrap, present_frames,
};

/// Where the host keeps its files.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config_file: PathBuf,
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
    /// Needs drawing (new window, new size, new image, ...).
    dirty: bool,
}

#[derive(Debug)]
pub struct Engine {
    platform: Option<Platform>,
    events: Receiver<PlatformEvent>,
    waiter: Waiter,
    device_lost: Arc<AtomicBool>,
    renderer: Option<Renderer>,
    loader: ImageLoader,
    images: ImageSet,
    paths: Paths,
    config: Config,
    /// The image Windows uses, shown where the config names none.
    windows_wallpaper: Option<PathBuf>,
    outputs: Vec<Output>,
    monitors: Vec<MonitorInfo>,
    user_paused: bool,
    display_off: bool,
    session_inactive: bool,
    quit: bool,
}

impl Engine {
    pub fn new(paths: Paths) -> anyhow::Result<Self> {
        let waiter = Waiter::new().context("could not create the wait timer")?;
        let config = load_or_create_config(&paths.config_file);
        let device_lost = Arc::new(AtomicBool::new(false));
        let renderer = Renderer::new(&device_lost, waiter.waker())?;
        let loader = ImageLoader::new(waiter.waker()).context("could not start the image thread")?;
        let wake = waiter.waker();
        // Visibility tracking stays off: static wallpapers do not need it and
        // it costs wakeups while the user works. Animated content turns it on.
        let options = PlatformOptions { tray: true, notify: Some(Box::new(move || wake.wake())), track_visibility: false };
        let (platform, events) = Platform::start(options).context("could not start the platform thread")?;
        Ok(Self {
            platform: Some(platform),
            events,
            waiter,
            device_lost,
            renderer: Some(renderer),
            loader,
            images: ImageSet::default(),
            paths,
            config,
            windows_wallpaper: shell::current_wallpaper(),
            outputs: Vec::new(),
            monitors: Vec::new(),
            user_paused: false,
            display_off: false,
            session_inactive: false,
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
                self.rebuild_renderer()?;
            }
            while let Some(loaded) = self.loader.try_recv() {
                let Some(r) = &mut self.renderer else { break };
                if self.images.finish(loaded, &r.gpu, &mut r.textures) {
                    // Cheap: only outputs that can draw now actually render.
                    self.outputs.iter_mut().for_each(|o| o.dirty = true);
                }
            }
            if self.quit {
                break;
            }
            self.render();
            // Static content: nothing to do until the next event.
            self.waiter.wait_until(None);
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

    fn handle(&mut self, event: PlatformEvent) {
        match event {
            PlatformEvent::MonitorsChanged(list) => self.monitors_changed(list),
            PlatformEvent::OutputsReady(windows) => self.outputs_ready(windows),
            PlatformEvent::DesktopLost => {
                tracing::warn!("desktop window lost; recreating outputs");
                for o in &mut self.outputs {
                    o.surface = None;
                    o.window = None;
                }
                let _ = self.platform().send(PlatformCommand::SyncOutputs(self.monitors.clone()));
            }
            PlatformEvent::DesktopUnavailable(reason) => tracing::warn!("desktop not available yet: {reason}"),
            PlatformEvent::Visibility(states) => {
                for (id, occlusion) in states {
                    if let Some(o) = self.outputs.iter_mut().find(|o| o.monitor.id == id) {
                        if o.occlusion != occlusion {
                            tracing::debug!("{}: {occlusion:?}", o.monitor.name);
                        }
                        o.occlusion = occlusion;
                    }
                }
            }
            PlatformEvent::Power(p) => match p {
                PowerEvent::DisplayOff => self.display_off = true,
                PowerEvent::DisplayOn | PowerEvent::DisplayDimmed => self.display_off = false,
                PowerEvent::Resumed => self.outputs.iter_mut().for_each(|o| o.dirty = true),
                PowerEvent::Suspending | PowerEvent::OnBattery(_) | PowerEvent::BatterySaver(_) => {}
            },
            PlatformEvent::Session(s) => {
                self.session_inactive = matches!(s, SessionEvent::Locked | SessionEvent::Inactive);
                if !self.session_inactive {
                    // Cheap insurance: content can be lost across session switches.
                    self.outputs.iter_mut().for_each(|o| o.dirty = true);
                }
            }
            PlatformEvent::Tray(action) => match action {
                TrayAction::TogglePause => {
                    self.user_paused = !self.user_paused;
                    tracing::info!("{}", if self.user_paused { "paused" } else { "resumed" });
                    let _ = self.platform().send(PlatformCommand::SetPaused(self.user_paused));
                }
                TrayAction::Reload => self.reload_config(),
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
        self.outputs.retain(|o| {
            let keep = list.iter().any(|m| m.id == o.monitor.id);
            if !keep {
                tracing::info!("monitor removed: {} ({})", o.monitor.name, o.monitor.id.short_key());
            }
            keep
        });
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
                    self.outputs.push(Output {
                        monitor: m.clone(),
                        wallpaper: Wallpaper {
                            image: None,
                            fit: FitMode::Cover,
                            focal: Default::default(),
                            scale: 1.0,
                            background: Default::default(),
                        },
                        window: None,
                        surface: None,
                        occlusion: Occlusion::Visible,
                        dirty: true,
                    });
                }
            }
        }
        self.monitors = list;
        self.apply_config();
        let _ = self.platform().send(PlatformCommand::SyncOutputs(self.monitors.clone()));
    }

    fn outputs_ready(&mut self, windows: Vec<OutputWindow>) {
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

    fn reload_config(&mut self) {
        match Config::load(&self.paths.config_file) {
            Ok(c) => {
                tracing::info!("configuration reloaded");
                self.config = c;
            }
            Err(e) => {
                tracing::error!("{e}; keeping the previous configuration");
                return;
            }
        }
        self.windows_wallpaper = shell::current_wallpaper();
        self.apply_config();
    }

    /// Resolves each output's wallpaper and loads the images they need.
    fn apply_config(&mut self) {
        let monitors: Vec<MonitorInfo> = self.outputs.iter().map(|o| o.monitor.clone()).collect();
        for (o, w) in self.outputs.iter_mut().zip(self.config.resolve(&monitors)) {
            if o.wallpaper != w {
                o.wallpaper = w;
                o.dirty = true;
            }
        }
        let mut needs: HashMap<PathBuf, Need> = HashMap::new();
        for o in &self.outputs {
            if let Some(path) = image_path(&o.wallpaper, &self.windows_wallpaper) {
                let need = match o.wallpaper.fit {
                    FitMode::Cover | FitMode::Contain | FitMode::Fill => Need(Some(o.monitor.desktop_rect.size())),
                    FitMode::Center | FitMode::Tile => Need(None),
                };
                let entry = needs.entry(path.to_owned()).or_insert(need);
                *entry = entry.union(need);
            }
        }
        if let Some(r) = &mut self.renderer {
            self.images.plan(&needs, &self.loader, &mut r.textures);
        }
    }

    /// Draws every output that changed and can be seen.
    fn render(&mut self) {
        if self.display_off || self.session_inactive {
            return;
        }
        let Some(r) = &mut self.renderer else { return };
        r.compositor.begin_frame();
        let mut commands = Vec::new();
        let mut frames = Vec::new();
        let mut drawn = Vec::new();
        for (i, o) in self.outputs.iter_mut().enumerate() {
            if !o.dirty || o.occlusion != Occlusion::Visible {
                continue;
            }
            let image = match image_path(&o.wallpaper, &self.windows_wallpaper) {
                Some(p) => match self.images.state(p) {
                    ImageState::Loading => continue, // draw once it arrives, no flash of background
                    state => Some(state),
                },
                None => None,
            };
            let Some(surface) = &mut o.surface else { continue };
            let frame = match surface.acquire(&r.gpu) {
                Ok(f) => f,
                Err(PresentOutcome::Lost) => {
                    tracing::warn!("{}: swapchain lost; recreating", o.monitor.name);
                    o.surface = None;
                    o.surface = o.window.as_ref().and_then(|w| create_surface(&r.gpu, w, o.monitor.desktop_rect.size()));
                    continue; // stays dirty; drawn on the next pass
                }
                Err(_) => continue,
            };
            let snapshot = snapshot(surface.size(), &o.wallpaper, image);
            commands.push(r.compositor.encode(&r.gpu.device, &r.gpu.queue, &r.textures, &snapshot, frame.view(), SURFACE_VIEW_FORMAT));
            frames.push(frame);
            drawn.push(i);
        }
        if frames.is_empty() {
            return;
        }
        present_frames(&r.gpu, commands, frames);
        for i in drawn {
            let o = &mut self.outputs[i];
            o.dirty = false;
            tracing::debug!("drew {}", o.monitor.name);
        }
        // A lost surface recreated above needs another pass right away.
        if self.outputs.iter().any(|o| o.dirty && o.surface.is_some() && o.occlusion == Occlusion::Visible) {
            self.waiter.waker().wake();
        }
    }

    fn rebuild_renderer(&mut self) -> anyhow::Result<()> {
        tracing::warn!("rebuilding the renderer after device loss");
        for o in &mut self.outputs {
            o.surface = None;
        }
        self.renderer = None;
        self.images = ImageSet::default();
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

fn image_path<'a>(w: &'a Wallpaper, windows_wallpaper: &'a Option<PathBuf>) -> Option<&'a Path> {
    w.image.as_deref().or(windows_wallpaper.as_deref())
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
    FrameSnapshot { size, clear: w.background, items }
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
        Wallpaper { image: None, fit, focal: FocalPoint::CENTER, scale: 1.0, background: Color::WHITE }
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
