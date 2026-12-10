//! The platform thread: Win32 message loop, output windows, OS notifications.
//!
//! Window procedures never touch the service state directly. They push
//! [`Internal`] notes onto a thread-local queue and return; the loop drains the
//! queue between messages with full `&mut` access. This sidesteps re-entrancy
//! (Win32 sends messages synchronously from inside many calls, e.g.
//! `DestroyWindow`).

use crate::desktop::DesktopHost;
use crate::visibility::{self, Occlusion};
use crate::{OutputWindow, PlatformError, RawHwnd, Result, monitors, wide};
use crossbeam_channel::{Receiver, Sender};
use std::cell::RefCell;
use std::num::NonZeroIsize;
use std::thread::JoinHandle;
use walrus_core::{MonitorId, MonitorInfo};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification, UnregisterPowerSettingNotification,
};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification};
use windows::Win32::System::SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_CONSOLE_DISPLAY_STATE, GUID_POWER_SAVING_STATUS};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

/// The words in the tray menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayLabels {
    pub pause: String,
    pub resume: String,
    pub reload: String,
    pub open_config: String,
    pub quit: String,
}

impl Default for TrayLabels {
    fn default() -> Self {
        Self {
            pause: "Pause".into(),
            resume: "Resume".into(),
            reload: "Reload configuration".into(),
            open_config: "Open configuration folder".into(),
            quit: "Quit Walrus".into(),
        }
    }
}

/// Requests from the engine to the platform thread.
#[derive(Debug)]
pub enum PlatformCommand {
    /// Change the words in the tray menu (the language was changed).
    SetTrayLabels(TrayLabels),
    /// Make the set of output windows match these monitors (create, move, destroy).
    /// Answered with [`PlatformEvent::OutputsReady`] or [`PlatformEvent::DesktopUnavailable`].
    SyncOutputs(Vec<MonitorInfo>),
    /// Update the tray menu to show the paused state.
    SetPaused(bool),
    /// Start or stop reporting [`PlatformEvent::Visibility`]. Tracking costs
    /// wakeups while the user works (window events), so it should only be on
    /// while something animates; a static wallpaper does not need it. When
    /// turned off, every monitor is reported visible once.
    TrackVisibility(bool),
    /// Destroy every window, restore the stock wallpaper and end the thread.
    Shutdown,
}

/// Notifications from the platform thread.
#[derive(Debug)]
pub enum PlatformEvent {
    /// The set of monitors or any of their properties changed (also sent once at start).
    MonitorsChanged(Vec<MonitorInfo>),
    /// Output windows exist for exactly these monitors, ready for swapchains.
    OutputsReady(Vec<OutputWindow>),
    /// The desktop window tree disappeared (Explorer restarted) or could not be found.
    /// Drop every surface, then send [`PlatformCommand::SyncOutputs`] again.
    DesktopLost,
    /// The desktop could not be found; the platform thread retries by itself.
    DesktopUnavailable(String),
    /// Per-monitor visibility after a change.
    Visibility(Vec<(MonitorId, Occlusion)>),
    Power(PowerEvent),
    Session(SessionEvent),
    Tray(TrayAction),
    /// Windows is logging off or shutting down.
    EndSession,
    /// Another process asked us to exit (see [`crate::shell::request_quit`]).
    QuitRequested,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerEvent {
    DisplayOn,
    DisplayOff,
    DisplayDimmed,
    OnBattery(bool),
    BatterySaver(bool),
    Suspending,
    Resumed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    Locked,
    Unlocked,
    /// The console is not attached to this session (remote desktop elsewhere, fast user switching).
    Inactive,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    TogglePause,
    Reload,
    OpenConfigFolder,
    Quit,
}

/// Callback run on the platform thread after every event it sends, so a
/// consumer that sleeps on something other than the channel (a waitable
/// timer, for example) can be woken.
pub type EventNotify = Box<dyn Fn() + Send + 'static>;

/// How to start the platform thread.
#[derive(Default)]
pub struct PlatformOptions {
    /// Show the tray icon and menu.
    pub tray: bool,
    /// Called after each [`PlatformEvent`] is queued.
    pub notify: Option<EventNotify>,
    /// Start with visibility tracking on (see [`PlatformCommand::TrackVisibility`]).
    pub track_visibility: bool,
}

impl std::fmt::Debug for PlatformOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformOptions")
            .field("tray", &self.tray)
            .field("notify", &self.notify.is_some())
            .field("track_visibility", &self.track_visibility)
            .finish()
    }
}

/// Handle to the platform thread.
#[derive(Debug)]
pub struct Platform {
    commands: Sender<PlatformCommand>,
    message_hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl Platform {
    /// Starts the platform thread. The first event is always
    /// [`PlatformEvent::MonitorsChanged`].
    pub fn start(options: PlatformOptions) -> Result<(Platform, Receiver<PlatformEvent>)> {
        let PlatformOptions { tray, notify, track_visibility } = options;
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (evt_tx, evt_rx) = crossbeam_channel::unbounded();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<isize>>(1);
        let thread = std::thread::Builder::new()
            .name("walrus-platform".into())
            .spawn(move || {
                let mut service = match Service::new(cmd_rx, evt_tx, notify, tray, track_visibility) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(service.message_hwnd.0 as isize));
                service.run();
            })
            .map_err(|_| PlatformError::Disconnected)?;
        let message_hwnd = ready_rx.recv().map_err(|_| PlatformError::Disconnected)??;
        Ok((Platform { commands: cmd_tx, message_hwnd, thread: Some(thread) }, evt_rx))
    }

    pub fn send(&self, command: PlatformCommand) -> Result<()> {
        self.commands.send(command).map_err(|_| PlatformError::Disconnected)?;
        // SAFETY: posting to a window owned by the platform thread; harmless if it is gone.
        unsafe {
            PostMessageW(Some(HWND(self.message_hwnd as *mut _)), WM_APP_COMMAND, WPARAM(0), LPARAM(0))
                .map_err(|_| PlatformError::Disconnected)
        }
    }

    /// Asks the thread to shut down and waits for it.
    pub fn shutdown(mut self) {
        let _ = self.send(PlatformCommand::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Platform {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.send(PlatformCommand::Shutdown);
            let _ = t.join();
        }
    }
}

/// Window class of the hidden message window (also used to find a running host).
pub(crate) const MESSAGE_CLASS: PCWSTR = w!("WalrusMessageWindow");
const WM_APP_COMMAND: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const TIMER_DISPLAY: usize = 1;
const TIMER_VISIBILITY: usize = 2;
const TIMER_DESKTOP_RETRY: usize = 3;
const TIMER_LOCATION_REHOOK: usize = 4;
/// See `Service::location_changed`.
const LOCATION_REHOOK_MS: u32 = 500;
const DISPLAY_DEBOUNCE_MS: u32 = 500;
const VISIBILITY_DELAY_MS: u32 = 150;
const DESKTOP_RETRY_MS: u32 = 2000;

const MENU_PAUSE: usize = 1;
const MENU_RELOAD: usize = 2;
const MENU_CONFIG: usize = 3;
const MENU_QUIT: usize = 4;

/// Notes left by window procedures and hooks for the loop to handle.
#[derive(Debug)]
enum Internal {
    DisplayMaybeChanged,
    VisibilityMaybeChanged,
    ForegroundChanged,
    LocationChanged { window_moved: bool },
    Timer(usize),
    Command,
    TaskbarCreated,
    OutputDestroyed(isize),
    Power(PowerEvent),
    Session(SessionEvent),
    TrayMenu,
    EndSession,
    QuitRequested,
}

thread_local! {
    static QUEUE: RefCell<Vec<Internal>> = const { RefCell::new(Vec::new()) };
    static TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static DESTROYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn push(note: Internal) {
    QUEUE.with(|q| q.borrow_mut().push(note));
}

struct Output {
    monitor: MonitorInfo,
    hwnd: HWND,
}

struct Service {
    commands: Receiver<PlatformCommand>,
    events: Sender<PlatformEvent>,
    notify: Option<EventNotify>,
    message_hwnd: HWND,
    instance: HINSTANCE,
    monitors: Vec<MonitorInfo>,
    desktop: Option<DesktopHost>,
    outputs: Vec<Output>,
    /// Monitors the engine last asked for, re-applied after Explorer restarts.
    wanted: Option<Vec<MonitorInfo>>,
    last_visibility: Vec<(MonitorId, Occlusion)>,
    visibility_pending: bool,
    hooks: Vec<HWINEVENTHOOK>,
    /// LOCATIONCHANGE hook for the foreground window's thread, and that thread.
    location_hook: Option<(HWINEVENTHOOK, u32)>,
    /// Whether visibility is being tracked (hooks installed).
    tracking: bool,
    power_notifications: Vec<HPOWERNOTIFY>,
    tray: bool,
    labels: TrayLabels,
    paused: bool,
    running: bool,
}

impl Service {
    fn new(
        commands: Receiver<PlatformCommand>,
        events: Sender<PlatformEvent>,
        notify: Option<EventNotify>,
        tray: bool,
        track_visibility: bool,
    ) -> Result<Self> {
        crate::enable_per_monitor_dpi_awareness();
        // SAFETY: registering classes and creating our own hidden window on this thread.
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            let cursor = LoadCursorW(None, IDC_ARROW).ok();
            let message_class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(message_wndproc),
                hInstance: instance,
                lpszClassName: MESSAGE_CLASS,
                hCursor: cursor.unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassExW(&message_class);
            let output_class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(output_wndproc),
                hInstance: instance,
                lpszClassName: w!("WalrusOutput"),
                hCursor: cursor.unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassExW(&output_class);

            // A hidden top-level window (not message-only: those miss broadcasts
            // such as WM_DISPLAYCHANGE and WM_SETTINGCHANGE).
            let message_hwnd =
                CreateWindowExW(WS_EX_TOOLWINDOW, MESSAGE_CLASS, w!("Walrus"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None)?;

            TASKBAR_CREATED.with(|c| c.set(RegisterWindowMessageW(w!("TaskbarCreated"))));

            let mut power_notifications = Vec::new();
            for guid in [GUID_CONSOLE_DISPLAY_STATE, GUID_ACDC_POWER_SOURCE, GUID_POWER_SAVING_STATUS] {
                match RegisterPowerSettingNotification(HANDLE(message_hwnd.0), &guid, DEVICE_NOTIFY_WINDOW_HANDLE) {
                    Ok(h) => power_notifications.push(h),
                    Err(e) => tracing::warn!("power notification {guid:?}: {e}"),
                }
            }
            if let Err(e) = WTSRegisterSessionNotification(message_hwnd, NOTIFY_FOR_THIS_SESSION) {
                tracing::warn!("session notifications unavailable: {e}");
            }

            let mut service = Service {
                commands,
                notify,
                events,
                message_hwnd,
                instance,
                monitors: Vec::new(),
                desktop: None,
                outputs: Vec::new(),
                wanted: None,
                last_visibility: Vec::new(),
                visibility_pending: false,
                hooks: Vec::new(),
                location_hook: None,
                tracking: false,
                power_notifications,
                tray,
                labels: TrayLabels::default(),
                paused: false,
                running: true,
            };
            if tray {
                service.add_tray_icon();
            }
            service.refresh_monitors(true);
            if track_visibility {
                service.set_tracking(true);
            }
            tracing::debug!("platform thread {} ready", GetCurrentThreadId());
            Ok(service)
        }
    }

    fn emit(&self, event: PlatformEvent) {
        if self.events.send(event).is_err() {
            tracing::debug!("platform event dropped: engine gone");
        } else if let Some(n) = &self.notify {
            n();
        }
    }

    fn run(&mut self) {
        let mut msg = MSG::default();
        while self.running {
            // SAFETY: standard message loop on the thread that owns the windows.
            let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if r.0 <= 0 {
                break;
            }
            // SAFETY: as above.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            self.drain();
        }
        self.teardown();
    }

    fn drain(&mut self) {
        loop {
            let notes = QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()));
            if notes.is_empty() {
                break;
            }
            for note in notes {
                self.handle(note);
            }
        }
    }

    fn handle(&mut self, note: Internal) {
        match note {
            Internal::DisplayMaybeChanged => self.set_timer(TIMER_DISPLAY, DISPLAY_DEBOUNCE_MS),
            Internal::VisibilityMaybeChanged => {
                if self.tracking {
                    self.schedule_visibility();
                }
            }
            Internal::ForegroundChanged => {
                if self.tracking {
                    self.kill_timer(TIMER_LOCATION_REHOOK);
                    self.follow_foreground();
                    self.schedule_visibility();
                }
            }
            Internal::LocationChanged { window_moved } => {
                if self.tracking {
                    self.location_changed(window_moved);
                }
            }
            Internal::Timer(TIMER_LOCATION_REHOOK) => {
                self.kill_timer(TIMER_LOCATION_REHOOK);
                if self.tracking {
                    self.follow_foreground();
                    self.schedule_visibility();
                }
            }
            Internal::Timer(TIMER_DISPLAY) => {
                self.kill_timer(TIMER_DISPLAY);
                self.refresh_monitors(false);
                if self.tracking {
                    self.schedule_visibility();
                }
            }
            Internal::Timer(TIMER_VISIBILITY) => {
                self.kill_timer(TIMER_VISIBILITY);
                self.visibility_pending = false;
                self.update_visibility();
            }
            Internal::Timer(TIMER_DESKTOP_RETRY) => {
                self.kill_timer(TIMER_DESKTOP_RETRY);
                if let Some(wanted) = self.wanted.clone() {
                    self.sync_outputs(wanted);
                }
            }
            Internal::Timer(_) => {}
            Internal::Command => {
                while let Ok(cmd) = self.commands.try_recv() {
                    self.command(cmd);
                }
            }
            Internal::TaskbarCreated => {
                tracing::info!("Explorer restarted; desktop windows must be recreated");
                self.lose_desktop();
            }
            Internal::OutputDestroyed(hwnd) => {
                if self.outputs.iter().any(|o| o.hwnd.0 as isize == hwnd) {
                    tracing::warn!("output window destroyed by someone else (Explorer?)");
                    self.lose_desktop();
                }
            }
            Internal::Power(p) => self.emit(PlatformEvent::Power(p)),
            Internal::Session(s) => self.emit(PlatformEvent::Session(s)),
            Internal::TrayMenu => self.show_tray_menu(),
            Internal::EndSession => self.emit(PlatformEvent::EndSession),
            Internal::QuitRequested => self.emit(PlatformEvent::QuitRequested),
        }
    }

    fn command(&mut self, cmd: PlatformCommand) {
        match cmd {
            PlatformCommand::SyncOutputs(monitors) => {
                self.wanted = Some(monitors.clone());
                self.sync_outputs(monitors);
            }
            PlatformCommand::SetPaused(p) => self.paused = p,
            PlatformCommand::SetTrayLabels(labels) => self.labels = labels,
            PlatformCommand::TrackVisibility(on) => self.set_tracking(on),
            PlatformCommand::Shutdown => {
                self.running = false;
                // SAFETY: ends GetMessageW on this thread.
                unsafe { PostQuitMessage(0) };
            }
        }
    }

    fn set_timer(&self, id: usize, ms: u32) {
        // SAFETY: timer on our own window; re-setting an id restarts it.
        unsafe { SetTimer(Some(self.message_hwnd), id, ms, None) };
    }

    fn kill_timer(&self, id: usize) {
        // SAFETY: as above.
        let _ = unsafe { KillTimer(Some(self.message_hwnd), id) };
    }

    /// Installs or removes the window-event hooks behind visibility tracking.
    ///
    /// Out-of-context hooks are delivered through this thread's message loop,
    /// one wakeup per event. The global ones below fire on user actions
    /// only. `EVENT_OBJECT_LOCATIONCHANGE` is different: the system raises it
    /// for every cursor movement (measured 180 to 500 per second while the
    /// mouse moves), so it is hooked for the foreground window's thread only
    /// and throttled (see [`Self::location_changed`]).
    fn set_tracking(&mut self, on: bool) {
        if on == self.tracking {
            return;
        }
        self.tracking = on;
        // SAFETY: hooks are created and removed on this thread.
        unsafe {
            if on {
                let ranges = [
                    (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
                    (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
                    (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
                    (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE),
                    (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
                ];
                self.hooks = ranges
                    .iter()
                    .map(|&(min, max)| {
                        SetWinEventHook(min, max, None, Some(win_event_proc), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
                    })
                    .filter(|h| !h.is_invalid())
                    .collect();
                self.follow_foreground();
                self.schedule_visibility();
                tracing::debug!("visibility tracking on");
            } else {
                for h in self.hooks.drain(..) {
                    let _ = UnhookWinEvent(h);
                }
                if let Some((h, _)) = self.location_hook.take() {
                    let _ = UnhookWinEvent(h);
                }
                self.kill_timer(TIMER_VISIBILITY);
                self.kill_timer(TIMER_LOCATION_REHOOK);
                self.visibility_pending = false;
                let all_visible: Vec<_> = self.monitors.iter().map(|m| (m.id.clone(), Occlusion::Visible)).collect();
                if all_visible != self.last_visibility {
                    self.last_visibility = all_visible.clone();
                    self.emit(PlatformEvent::Visibility(all_visible));
                }
                tracing::debug!("visibility tracking off");
            }
        }
    }

    /// A LOCATIONCHANGE arrived from the foreground thread. Most are cursor
    /// movements, so the hook is removed at once and re-installed after
    /// [`LOCATION_REHOOK_MS`], followed by a visibility check that catches
    /// anything that moved meanwhile. This bounds the cost to a few wakeups
    /// per second however fast the mouse moves, at the price of noticing a
    /// maximize up to that much later.
    fn location_changed(&mut self, window_moved: bool) {
        if let Some((h, _)) = self.location_hook.take() {
            // SAFETY: our hook, removed on the thread that made it.
            let _ = unsafe { UnhookWinEvent(h) };
            self.set_timer(TIMER_LOCATION_REHOOK, LOCATION_REHOOK_MS);
        }
        if window_moved {
            self.schedule_visibility();
        }
    }

    /// Moves the LOCATIONCHANGE hook to the thread of the current foreground
    /// window, so maximizing, restoring or resizing it is noticed without
    /// receiving every cursor movement on the system. A window that changes
    /// size while it is not in the foreground is picked up at the next
    /// foreground, show/hide or minimize event.
    fn follow_foreground(&mut self) {
        if !self.tracking {
            return;
        }
        // SAFETY: plain queries; the hook is owned by this thread and released here or in teardown.
        unsafe {
            let fg = GetForegroundWindow();
            let mut pid = 0u32;
            let tid = if fg.is_invalid() { 0 } else { GetWindowThreadProcessId(fg, Some(&mut pid)) };
            if self.location_hook.is_some_and(|(_, t)| t == tid) {
                return;
            }
            if let Some((h, _)) = self.location_hook.take() {
                let _ = UnhookWinEvent(h);
            }
            if tid == 0 || pid == std::process::id() {
                return;
            }
            let h = SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(win_event_proc),
                pid,
                tid,
                WINEVENT_OUTOFCONTEXT,
            );
            if !h.is_invalid() {
                self.location_hook = Some((h, tid));
            }
        }
    }

    /// Rate-limits visibility work: the first event arms a short timer, later
    /// ones are absorbed until it fires.
    fn schedule_visibility(&mut self) {
        if !self.visibility_pending {
            self.visibility_pending = true;
            self.set_timer(TIMER_VISIBILITY, VISIBILITY_DELAY_MS);
        }
    }

    fn update_visibility(&mut self) {
        let occl = visibility::evaluate(&self.monitors);
        let state: Vec<(MonitorId, Occlusion)> = self.monitors.iter().map(|m| m.id.clone()).zip(occl).collect();
        if state != self.last_visibility {
            self.last_visibility = state.clone();
            self.emit(PlatformEvent::Visibility(state));
        }
    }

    fn refresh_monitors(&mut self, force: bool) {
        match monitors::enumerate_monitors() {
            Ok(list) => {
                if force || list != self.monitors {
                    for m in &list {
                        tracing::info!(
                            "monitor {} ({}) at {:?}, {} dpi, {:.2} Hz, {:?}, {:?} mm",
                            m.name,
                            m.id.short_key(),
                            m.desktop_rect,
                            m.dpi,
                            m.refresh_hz,
                            m.rotation,
                            m.physical_mm
                        );
                    }
                    self.monitors = list.clone();
                    self.emit(PlatformEvent::MonitorsChanged(list));
                }
            }
            Err(e) => tracing::warn!("monitor enumeration failed: {e}"),
        }
    }

    fn lose_desktop(&mut self) {
        // Our children of the old WorkerW are gone or about to be; forget them
        // without touching them, and let the engine release its swapchains.
        self.destroy_outputs();
        self.desktop = None;
        self.emit(PlatformEvent::DesktopLost);
    }

    fn sync_outputs(&mut self, wanted: Vec<MonitorInfo>) {
        let desktop = match self.desktop.filter(|d| d.is_alive()) {
            Some(d) => d,
            None => {
                if !self.outputs.is_empty() {
                    self.destroy_outputs();
                }
                match DesktopHost::find() {
                    Ok(d) => {
                        tracing::info!("desktop host: {}", d.describe());
                        self.desktop = Some(d);
                        d
                    }
                    Err(e) => {
                        tracing::warn!("{e}; retrying");
                        self.emit(PlatformEvent::DesktopUnavailable(e.to_string()));
                        self.set_timer(TIMER_DESKTOP_RETRY, DESKTOP_RETRY_MS);
                        return;
                    }
                }
            }
        };

        // Destroy windows for monitors that are no longer wanted.
        let mut keep = Vec::new();
        for o in std::mem::take(&mut self.outputs) {
            if wanted.iter().any(|m| m.id == o.monitor.id) {
                keep.push(o);
            } else {
                self.destroy_window(o.hwnd);
            }
        }
        self.outputs = keep;

        for m in &wanted {
            let r = desktop.to_parent(m.desktop_rect);
            if let Some(o) = self.outputs.iter_mut().find(|o| o.monitor.id == m.id) {
                // SAFETY: our own window.
                unsafe {
                    let _ = SetWindowPos(o.hwnd, None, r.x, r.y, r.width, r.height, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                o.monitor = m.clone();
                continue;
            }
            match self.create_output(&desktop, r) {
                Ok(hwnd) => self.outputs.push(Output { monitor: m.clone(), hwnd }),
                Err(e) => tracing::error!("could not create output window for {}: {e}", m.name),
            }
        }

        let ready = self
            .outputs
            .iter()
            .filter_map(|o| NonZeroIsize::new(o.hwnd.0 as isize).map(|h| OutputWindow { monitor: o.monitor.clone(), hwnd: RawHwnd(h) }))
            .collect();
        self.emit(PlatformEvent::OutputsReady(ready));
    }

    fn create_output(&self, desktop: &DesktopHost, r: walrus_core::RectI) -> Result<HWND> {
        // SAFETY: creating a child window of Explorer's desktop window on our thread.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("WalrusOutput"),
                w!("Walrus output"),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WS_DISABLED,
                r.x,
                r.y,
                r.width,
                r.height,
                Some(desktop.parent),
                None,
                Some(self.instance),
                None,
            )?;
            if desktop.layout == crate::desktop::DesktopLayout::RaisedDesktop {
                // Directly below the icon view, above Explorer's own wallpaper.
                let _ = SetWindowPos(hwnd, Some(desktop.defview), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            Ok(hwnd)
        }
    }

    fn destroy_window(&self, hwnd: HWND) {
        DESTROYING.with(|d| d.set(true));
        // SAFETY: one of our windows (DestroyWindow on a dead handle just fails).
        let _ = unsafe { DestroyWindow(hwnd) };
        DESTROYING.with(|d| d.set(false));
    }

    fn destroy_outputs(&mut self) {
        for o in std::mem::take(&mut self.outputs) {
            self.destroy_window(o.hwnd);
        }
    }

    fn add_tray_icon(&self) {
        let mut nid = self.tray_data();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        // SAFETY: stock icon, plain data struct.
        nid.hIcon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();
        let tip = wide("Walrus");
        nid.szTip[..tip.len()].copy_from_slice(&tip);
        // SAFETY: fully initialized NOTIFYICONDATAW.
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            tracing::warn!("could not add tray icon");
        }
    }

    fn tray_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.message_hwnd, uID: 1, ..Default::default() }
    }

    fn show_tray_menu(&mut self) {
        // SAFETY: popup menu owned and destroyed here; TPM_RETURNCMD returns the choice directly.
        let choice = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let pause = wide(if self.paused { &self.labels.resume } else { &self.labels.pause });
            let (reload, config, quit) = (wide(&self.labels.reload), wide(&self.labels.open_config), wide(&self.labels.quit));
            let _ = AppendMenuW(menu, MF_STRING, MENU_PAUSE, PCWSTR(pause.as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, MENU_RELOAD, PCWSTR(reload.as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, MENU_CONFIG, PCWSTR(config.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(quit.as_ptr()));
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // Required so the menu closes when clicking elsewhere.
            let _ = SetForegroundWindow(self.message_hwnd);
            let r = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, None, self.message_hwnd, None);
            let _ = DestroyMenu(menu);
            r.0 as usize
        };
        let action = match choice {
            MENU_PAUSE => Some(TrayAction::TogglePause),
            MENU_RELOAD => Some(TrayAction::Reload),
            MENU_CONFIG => Some(TrayAction::OpenConfigFolder),
            MENU_QUIT => Some(TrayAction::Quit),
            _ => None,
        };
        if let Some(a) = action {
            self.emit(PlatformEvent::Tray(a));
        }
    }

    fn teardown(&mut self) {
        self.destroy_outputs();
        // SAFETY: releasing registrations made in `new`, on the same thread.
        unsafe {
            if let Some((h, _)) = self.location_hook.take() {
                let _ = UnhookWinEvent(h);
            }
            for h in self.hooks.drain(..) {
                let _ = UnhookWinEvent(h);
            }
            for h in self.power_notifications.drain(..) {
                let _ = UnregisterPowerSettingNotification(h);
            }
            let _ = WTSUnRegisterSessionNotification(self.message_hwnd);
            if self.tray {
                let nid = self.tray_data();
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            let _ = DestroyWindow(self.message_hwnd);
        }
        restore_stock_wallpaper();
    }
}

/// Makes Explorer repaint its own wallpaper over whatever we last presented.
/// Re-applies the current wallpaper path without saving or broadcasting.
fn restore_stock_wallpaper() {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut path = [0u16; 1024];
    // SAFETY: buffer size is passed in characters as the API expects.
    unsafe {
        if SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            Some(path.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            let _ = SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, Some(path.as_mut_ptr().cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        }
    }
}

unsafe extern "system" fn message_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_DEVICECHANGE => push(Internal::DisplayMaybeChanged),
        WM_SETTINGCHANGE => {
            // Work area, DPI and display settings all arrive here.
            push(Internal::DisplayMaybeChanged);
        }
        WM_TIMER => push(Internal::Timer(wparam.0)),
        WM_APP_COMMAND => push(Internal::Command),
        WM_APP_TRAY => {
            let event = (lparam.0 & 0xffff) as u32;
            if event == WM_RBUTTONUP || event == WM_LBUTTONUP || event == WM_CONTEXTMENU {
                push(Internal::TrayMenu);
            }
        }
        WM_POWERBROADCAST => {
            match wparam.0 as u32 {
                PBT_APMSUSPEND => push(Internal::Power(PowerEvent::Suspending)),
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => push(Internal::Power(PowerEvent::Resumed)),
                PBT_POWERSETTINGCHANGE if lparam.0 != 0 => {
                    // SAFETY: for PBT_POWERSETTINGCHANGE lparam points at a POWERBROADCAST_SETTING
                    // followed by `DataLength` bytes, valid for the duration of the message.
                    let setting = unsafe { &*(lparam.0 as *const POWERBROADCAST_SETTING) };
                    let value = if setting.DataLength >= 4 {
                        // SAFETY: at least four data bytes follow the header.
                        unsafe { std::ptr::read_unaligned(setting.Data.as_ptr() as *const u32) }
                    } else {
                        0
                    };
                    if setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE {
                        push(Internal::Power(match value {
                            0 => PowerEvent::DisplayOff,
                            2 => PowerEvent::DisplayDimmed,
                            _ => PowerEvent::DisplayOn,
                        }));
                    } else if setting.PowerSetting == GUID_ACDC_POWER_SOURCE {
                        push(Internal::Power(PowerEvent::OnBattery(value != 0)));
                    } else if setting.PowerSetting == GUID_POWER_SAVING_STATUS {
                        push(Internal::Power(PowerEvent::BatterySaver(value != 0)));
                    }
                }
                _ => {}
            }
            return LRESULT(1);
        }
        WM_WTSSESSION_CHANGE => {
            const WTS_CONSOLE_CONNECT: usize = 0x1;
            const WTS_CONSOLE_DISCONNECT: usize = 0x2;
            const WTS_SESSION_LOCK: usize = 0x7;
            const WTS_SESSION_UNLOCK: usize = 0x8;
            match wparam.0 {
                WTS_SESSION_LOCK => push(Internal::Session(SessionEvent::Locked)),
                WTS_SESSION_UNLOCK => push(Internal::Session(SessionEvent::Unlocked)),
                WTS_CONSOLE_DISCONNECT => push(Internal::Session(SessionEvent::Inactive)),
                WTS_CONSOLE_CONNECT => push(Internal::Session(SessionEvent::Active)),
                _ => {}
            }
        }
        WM_QUERYENDSESSION => return LRESULT(1),
        // A polite request to exit; never let DefWindowProc destroy this window.
        WM_CLOSE => {
            push(Internal::QuitRequested);
            return LRESULT(0);
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                push(Internal::EndSession);
            }
        }
        _ => {
            let taskbar_created = TASKBAR_CREATED.with(|c| c.get());
            if taskbar_created != 0 && msg == taskbar_created {
                push(Internal::TaskbarCreated);
            }
        }
    }
    // SAFETY: default handling for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn output_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // The swapchain covers the whole client area; GDI must never paint over it.
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: validates the update region without drawing.
            unsafe {
                BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
            }
            return LRESULT(0);
        }
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_DESTROY if !DESTROYING.with(|d| d.get()) => {
            push(Internal::OutputDestroyed(hwnd.0 as isize));
        }
        _ => {}
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let is_window = !hwnd.is_invalid() && id_object == OBJID_WINDOW.0 && id_child == CHILDID_SELF as i32;
    if event == EVENT_OBJECT_LOCATIONCHANGE {
        // Any location event (cursor ones included) throttles the hook.
        // SAFETY: plain query on the handle we were given.
        let window_moved = is_window && unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd;
        push(Internal::LocationChanged { window_moved });
        return;
    }
    // Only whole top-level windows matter; carets, cursors and child controls do not.
    if !is_window {
        return;
    }
    if event == EVENT_OBJECT_SHOW || event == EVENT_OBJECT_HIDE {
        // SAFETY: plain query on the handle we were given.
        if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
            return;
        }
    }
    push(if event == EVENT_SYSTEM_FOREGROUND { Internal::ForegroundChanged } else { Internal::VisibilityMaybeChanged });
}
