//! Lists the top-level windows that would count as covering each monitor.
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;
fn main() {
    walrus_platform::enable_per_monitor_dpi_awareness();
    let mons = walrus_platform::monitors::enumerate_monitors().unwrap();
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mons` passed to EnumWindows below, alive for the call.
        let mons = unsafe { &*(data.0 as *const Vec<walrus_core::MonitorInfo>) };
        // SAFETY: plain window queries on the handle EnumWindows gave us.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return true.into();
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
            let mut r = RECT::default();
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, 16);
            let rect = walrus_core::RectI::from_ltrb(r.left, r.top, r.right, r.bottom);
            let mut buf = [0u16; 128];
            let n = GetClassNameW(hwnd, &mut buf) as usize;
            let mut t = [0u16; 128];
            let tn = GetWindowTextW(hwnd, &mut t) as usize;
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            for m in mons {
                if rect.contains_rect(&m.desktop_rect) || (IsZoomed(hwnd).as_bool() && rect.contains_rect(&m.work_rect)) {
                    println!(
                        "covers {}: class={} title={:?} cloaked={} ex={:#x} zoomed={} rect={:?}",
                        m.name,
                        String::from_utf16_lossy(&buf[..n]),
                        String::from_utf16_lossy(&t[..tn]),
                        cloaked,
                        ex,
                        IsZoomed(hwnd).as_bool(),
                        rect
                    );
                }
            }
        }
        true.into()
    }
    // SAFETY: `mons` outlives the synchronous enumeration.
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mons as *const _ as isize));
    }
}
