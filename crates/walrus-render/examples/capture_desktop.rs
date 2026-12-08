//! Saves what the wallpaper output windows currently show, composed at their
//! desktop positions and scaled to a quarter, using PrintWindow. Verifies
//! wallpapers without needing the desktop to be uncovered.
//!
//! Captures the host's `WalrusOutput` windows when a host is running, and the
//! desktop host window behind the icons otherwise.
//!
//! `cargo run -p walrus-render --example capture_desktop -- out.png`

fn main() {
    tracing_subscriber::fmt().init();
    let path = std::env::args().nth(1).unwrap_or_else(|| "target/desktop.png".into());
    capture_desktop(&path);
}

fn capture_desktop(path: &str) {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowRect};
    use windows::core::w;
    let host = match walrus_platform::desktop::DesktopHost::find() {
        Ok(h) => h,
        Err(e) => return tracing::warn!("capture: {e}"),
    };
    // SAFETY: plain window lookups.
    let (windows, bounds) = unsafe {
        let mut outputs = Vec::new();
        // Our outputs are children of a WorkerW (or of Progman); look in all of them.
        let mut top: Option<HWND> = None;
        loop {
            top = FindWindowExW(None, top, w!("WorkerW"), None).ok();
            let Some(parent) = top else { break };
            let mut child: Option<HWND> = None;
            while let Ok(c) = FindWindowExW(Some(parent), child, w!("WalrusOutput"), None) {
                outputs.push(c);
                child = Some(c);
            }
        }
        if let Ok(progman) = FindWindowExW(None, None, w!("Progman"), None) {
            let mut child: Option<HWND> = None;
            while let Ok(c) = FindWindowExW(Some(progman), child, w!("WalrusOutput"), None) {
                outputs.push(c);
                child = Some(c);
            }
        }
        if outputs.is_empty() {
            outputs.push(host.parent);
        }
        let rects: Vec<(HWND, RECT)> = outputs
            .into_iter()
            .map(|h| {
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                (h, r)
            })
            .collect();
        let bounds = rects.iter().fold(None::<RECT>, |acc, (_, r)| {
            Some(match acc {
                None => *r,
                Some(a) => {
                    RECT { left: a.left.min(r.left), top: a.top.min(r.top), right: a.right.max(r.right), bottom: a.bottom.max(r.bottom) }
                }
            })
        });
        (rects, bounds.unwrap_or_default())
    };
    let (w, h) = ((bounds.right - bounds.left).max(1), (bounds.bottom - bounds.top).max(1));
    let mut canvas = image::RgbaImage::new(w as u32, h as u32);
    for (hwnd, r) in &windows {
        let img = print_window(*hwnd, r.right - r.left, r.bottom - r.top);
        image::imageops::replace(&mut canvas, &img, (r.left - bounds.left) as i64, (r.top - bounds.top) as i64);
    }
    let small = image::imageops::thumbnail(&canvas, (w / 4) as u32, (h / 4) as u32);
    match small.save(path) {
        Ok(()) => tracing::info!("captured {} window(s) ({w}x{h}) to {path}", windows.len()),
        Err(e) => tracing::warn!("capture save: {e}"),
    }
}

/// One window's content, as DWM composes it (`PW_RENDERFULLCONTENT`, so
/// flip-model swapchains are included).
fn print_window(hwnd: windows::Win32::Foundation::HWND, w: i32, h: i32) -> image::RgbaImage {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    let (w, h) = (w.max(1), h.max(1));
    let mut px = vec![0u8; (w * h * 4) as usize];
    // SAFETY: GDI objects are created and released here; `px` holds w*h pixels.
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let ok = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(2)).as_bool();
        if !ok {
            tracing::warn!("PrintWindow failed for {hwnd:?}");
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
    image::RgbaImage::from_raw(w as u32, h as u32, px).expect("buffer sized above")
}
