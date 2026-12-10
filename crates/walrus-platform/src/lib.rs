//! Windows integration for Walrus.
//!
//! Everything that talks to Win32 lives here (plus the Media Foundation module
//! in `walrus-media` and the D3D12 interop module in `walrus-render`). The rest
//! of the engine sees plain data: [`MonitorInfo`], [`OutputWindow`] and
//! [`PlatformEvent`].
//!
//! # Threads
//! [`Platform::start`] spawns one *platform thread* that owns every window we
//! create and runs the Win32 message loop. It reports OS changes as
//! [`PlatformEvent`]s on a channel and accepts [`PlatformCommand`]s. Windows are
//! only created or destroyed on request, so the render thread can drop its
//! swapchains first and never presents into a dead window.

#![cfg(windows)]

pub mod desktop;
pub mod http;
pub mod locale;
pub mod monitors;
pub mod pipe;
mod service;
pub mod shell;
pub mod sysinfo;
mod visibility;
pub mod wait;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    WindowsDisplayHandle,
};
pub use service::{EventNotify, Platform, PlatformCommand, PlatformEvent, PlatformOptions, PowerEvent, SessionEvent, TrayAction, TrayLabels};
use std::num::NonZeroIsize;
pub use visibility::Occlusion;
pub use walrus_core::{MonitorId, MonitorInfo};

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("Windows API call failed: {0}")]
    Windows(#[from] windows::core::Error),
    #[error("{0} failed with error {1}")]
    Win32(&'static str, u32),
    #[error("no active monitors were reported")]
    NoMonitors,
    #[error("desktop window behind the icons is unavailable: {0}")]
    NoDesktop(&'static str),
    #[error("platform thread has stopped")]
    Disconnected,
}

pub type Result<T> = std::result::Result<T, PlatformError>;

/// Makes the process Per-Monitor-DPI-Aware v2, so every coordinate we see is
/// in physical pixels. Must run before any window is created. Harmless to call
/// twice; also set in the application manifest when one is embedded.
pub fn enable_per_monitor_dpi_awareness() {
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    // SAFETY: process-wide setting with a constant argument.
    if let Err(e) = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        tracing::debug!("SetProcessDpiAwarenessContext: {e} (already set?)");
    }
}

/// A window behind the desktop icons that shows one monitor's wallpaper.
#[derive(Clone, Debug)]
pub struct OutputWindow {
    pub monitor: MonitorInfo,
    pub hwnd: RawHwnd,
}

/// A window handle that can cross threads and be handed to wgpu.
///
/// The platform thread owns the window; whoever holds a `RawHwnd` must stop
/// using it (drop the surface) before asking the platform thread to destroy it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RawHwnd(pub NonZeroIsize);

impl HasWindowHandle for RawHwnd {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
        // SAFETY: the platform thread keeps the window alive until the renderer
        // releases it (see the type docs).
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for RawHwnd {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: Windows has no display connection object.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Windows(WindowsDisplayHandle::new())) })
    }
}

pub(crate) fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
