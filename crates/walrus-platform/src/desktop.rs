//! Finding the desktop window that sits behind the icons, and placing one
//! output window per monitor inside it.
//!
//! This relies on undocumented Explorer behaviour, so it is isolated here and
//! has two strategies:
//!
//! * **Classic** (Windows 10, Windows 11 before 24H2): sending Progman message
//!   `0x052C` makes Explorer split the desktop into a top-level `WorkerW` that
//!   holds the icons (`SHELLDLL_DefView`) and a second top-level `WorkerW`
//!   behind it. Output windows become children of that second `WorkerW`.
//! * **Raised desktop** (Windows 11 24H2 and later): `Progman` itself holds
//!   `SHELLDLL_DefView` and a child `WorkerW`. Output windows become children of
//!   `Progman`, ordered directly below `SHELLDLL_DefView`.
//!
//! If neither is found the caller gets an error and nothing is drawn behind the
//! icons (no fallback to a normal window that would cover the user's apps).

use crate::{PlatformError, Result, wide_to_string};
use walrus_core::RectI;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopLayout {
    Classic,
    RaisedDesktop,
}

/// Where output windows are parented.
#[derive(Clone, Copy, Debug)]
pub struct DesktopHost {
    pub layout: DesktopLayout,
    /// Parent for our output windows.
    pub parent: HWND,
    /// `SHELLDLL_DefView`; in raised-desktop layout our windows go right below it.
    pub defview: HWND,
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: buffer is valid for its length.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    wide_to_string(&buf[..n.min(buf.len())])
}

fn find_child(parent: HWND, class: PCWSTR) -> Option<HWND> {
    // SAFETY: plain lookup, no pointers retained.
    unsafe { FindWindowExW(Some(parent), None, class, PCWSTR::null()) }.ok()
}

impl DesktopHost {
    /// Locates (and if needed asks Explorer to create) the window behind the icons.
    pub fn find() -> Result<DesktopHost> {
        // SAFETY: plain window lookups and a message with a timeout to Explorer.
        unsafe {
            let progman = FindWindowW(w!("Progman"), PCWSTR::null()).map_err(|_| PlatformError::NoDesktop("Progman not found"))?;
            // Ask Explorer to create the WorkerW behind the icons. Harmless when it already exists.
            let mut result = 0usize;
            let _ = SendMessageTimeoutW(progman, 0x052C, WPARAM(0xD), LPARAM(0x1), SMTO_NORMAL, 1000, Some(&mut result));

            // Raised desktop (24H2+): Progman has the icons and a child WorkerW.
            if let (Some(defview), Some(_worker)) = (find_child(progman, w!("SHELLDLL_DefView")), find_child(progman, w!("WorkerW"))) {
                return Ok(DesktopHost { layout: DesktopLayout::RaisedDesktop, parent: progman, defview });
            }

            // Classic: find the top-level window holding SHELLDLL_DefView; the WorkerW we want is the next one.
            struct Search {
                defview: Option<HWND>,
                worker: Option<HWND>,
            }
            unsafe extern "system" fn enum_cb(top: HWND, data: LPARAM) -> BOOL {
                // SAFETY: `data` points at the `Search` below, alive for EnumWindows.
                let s = unsafe { &mut *(data.0 as *mut Search) };
                if let Some(defview) = find_child(top, w!("SHELLDLL_DefView")) {
                    s.defview = Some(defview);
                    // SAFETY: lookup of the WorkerW that follows `top` in z-order.
                    s.worker = unsafe { FindWindowExW(None, Some(top), w!("WorkerW"), PCWSTR::null()) }.ok();
                    return false.into();
                }
                true.into()
            }
            let mut search = Search { defview: None, worker: None };
            let _ = EnumWindows(Some(enum_cb), LPARAM(&mut search as *mut _ as isize));
            match (search.defview, search.worker) {
                (Some(defview), Some(worker)) => Ok(DesktopHost { layout: DesktopLayout::Classic, parent: worker, defview }),
                (Some(_), None) => Err(PlatformError::NoDesktop("WorkerW behind the icons was not created")),
                _ => Err(PlatformError::NoDesktop("SHELLDLL_DefView not found")),
            }
        }
    }

    /// True while the windows this host refers to still exist.
    pub fn is_alive(&self) -> bool {
        // SAFETY: IsWindow accepts any value.
        unsafe { IsWindow(Some(self.parent)).as_bool() && IsWindow(Some(self.defview)).as_bool() }
    }

    /// Converts a desktop-space rect to the parent's client coordinates.
    pub fn to_parent(&self, r: RectI) -> RectI {
        let mut pts = [POINT { x: r.x, y: r.y }, POINT { x: r.right(), y: r.bottom() }];
        // SAFETY: two points, valid parent window.
        unsafe { MapWindowPoints(None, Some(self.parent), &mut pts) };
        RectI::from_ltrb(pts[0].x, pts[0].y, pts[1].x, pts[1].y)
    }

    /// Describes the window tree for logs and bug reports.
    pub fn describe(&self) -> String {
        let mut r = RECT::default();
        // SAFETY: valid window, out-pointer is a local.
        let _ = unsafe { GetWindowRect(self.parent, &mut r) };
        format!(
            "{:?}: parent {:?} class {} rect ({}, {})-({}, {})",
            self.layout,
            self.parent.0,
            class_name(self.parent),
            r.left,
            r.top,
            r.right,
            r.bottom
        )
    }
}
