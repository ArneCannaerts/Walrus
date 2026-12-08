//! Decides, per monitor, whether the wallpaper can be seen.
//!
//! Driven by WinEvent hooks (no polling): foreground changes, minimize and
//! restore, window moves, show/hide and cloaking all schedule one
//! re-evaluation, rate-limited by the service.

use walrus_core::{MonitorInfo, RectI};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::UI::Shell::{QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

/// What covers a monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Occlusion {
    /// At least part of the wallpaper is visible.
    #[default]
    Visible,
    /// A maximized window covers the work area (the taskbar may still show).
    Maximized,
    /// A window covers the whole monitor (games, video players, presentations).
    Fullscreen,
}

struct Candidate {
    rect: RectI,
    maximized: bool,
}

fn ignored_class(name: &str) -> bool {
    matches!(name, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "WalrusMessageWindow" | "WalrusOutput")
}

fn window_candidates() -> Vec<Candidate> {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Vec below, alive for the enumeration.
        let out = unsafe { &mut *(data.0 as *mut Vec<Candidate>) };
        // SAFETY: plain queries on a window handle supplied by EnumWindows.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return true.into();
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TRANSPARENT.0 != 0 || (ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_NOACTIVATE.0 != 0) {
                return true.into();
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4).is_ok() && cloaked != 0 {
                return true.into();
            }
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, &mut buf) as usize;
            if ignored_class(&crate::wide_to_string(&buf[..n])) {
                return true.into();
            }
            let mut r = RECT::default();
            if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32).is_err()
                && GetWindowRect(hwnd, &mut r).is_err()
            {
                return true.into();
            }
            let rect = RectI::from_ltrb(r.left, r.top, r.right, r.bottom);
            if !rect.is_empty() {
                out.push(Candidate { rect, maximized: IsZoomed(hwnd).as_bool() });
            }
        }
        true.into()
    }
    let mut out = Vec::new();
    // SAFETY: callback only touches `out` during the call.
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Evaluates occlusion for every monitor, in the order given.
pub(crate) fn evaluate(monitors: &[MonitorInfo]) -> Vec<Occlusion> {
    let candidates = window_candidates();
    // SAFETY: no arguments besides the out-value.
    let quns = unsafe { SHQueryUserNotificationState() }.ok();
    let exclusive = matches!(quns, Some(s) if s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE);
    let foreground_rect = if exclusive {
        // SAFETY: plain query.
        let fg = unsafe { GetForegroundWindow() };
        let mut r = RECT::default();
        // SAFETY: out-pointer is a local.
        (unsafe { GetWindowRect(fg, &mut r) }.is_ok()).then(|| RectI::from_ltrb(r.left, r.top, r.right, r.bottom))
    } else {
        None
    };

    monitors
        .iter()
        .map(|m| {
            if let Some(fr) = foreground_rect
                && fr.intersection(&m.desktop_rect).map(|i| i.area()).unwrap_or(0) * 2 >= m.desktop_rect.area()
            {
                return Occlusion::Fullscreen;
            }
            classify(&candidates, m)
        })
        .collect()
}

fn classify(candidates: &[Candidate], m: &MonitorInfo) -> Occlusion {
    let mut result = Occlusion::Visible;
    for c in candidates {
        if c.rect.contains_rect(&m.desktop_rect) {
            return Occlusion::Fullscreen;
        }
        if c.maximized && c.rect.contains_rect(&m.work_rect) {
            result = Occlusion::Maximized;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use walrus_core::{MonitorId, Rotation};

    fn mon(x: i32, y: i32, w: i32, h: i32) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId { manufacturer: String::new(), product: 0, connector: 0, device_path: String::new() },
            name: String::new(),
            gdi_name: String::new(),
            desktop_rect: RectI::new(x, y, w, h),
            work_rect: RectI::new(x, y, w, h - 40),
            dpi: 96,
            refresh_hz: 60.0,
            rotation: Rotation::Identity,
            physical_mm: None,
            primary: false,
        }
    }

    #[test]
    fn classify_cases() {
        let m = mon(-1920, 836, 1920, 1080);
        let full = Candidate { rect: RectI::new(-1920, 836, 1920, 1080), maximized: false };
        let maxed = Candidate { rect: RectI::new(-1920, 836, 1920, 1040), maximized: true };
        let other = Candidate { rect: RectI::new(0, 0, 1080, 1920), maximized: true };
        let small = Candidate { rect: RectI::new(-1800, 900, 800, 600), maximized: false };
        assert_eq!(classify(&[small], &m), Occlusion::Visible);
        assert_eq!(classify(&[other, maxed], &m), Occlusion::Maximized);
        assert_eq!(classify(&[full], &m), Occlusion::Fullscreen);
    }
}
