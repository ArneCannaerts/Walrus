//! Saves what the desktop host window (behind the icons) currently shows,
//! scaled to a quarter, using PrintWindow. Verifies wallpapers without
//! needing the desktop to be uncovered.
//!
//! `cargo run -p walrus-render --example capture_desktop -- out.png`

fn main() {
    tracing_subscriber::fmt().init();
    let path = std::env::args().nth(1).unwrap_or_else(|| "target/desktop.png".into());
    capture_desktop(&path);
}

fn capture_desktop(path: &str) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let host = match walrus_platform::desktop::DesktopHost::find() {
        Ok(h) => h,
        Err(e) => return tracing::warn!("capture: {e}"),
    };
    // SAFETY: GDI objects are created and released here.
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(host.parent, &mut r);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let ok = PrintWindow(host.parent, mem, PRINT_WINDOW_FLAGS(2)).as_bool();
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut px = vec![0u8; (w * h * 4) as usize];
        GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        let img = image::RgbaImage::from_raw(w as u32, h as u32, px).unwrap();
        let small = image::imageops::thumbnail(&img, (w / 4) as u32, (h / 4) as u32);
        match small.save(path) {
            Ok(()) => tracing::info!("captured desktop window ({w}x{h}, PrintWindow ok={ok}) to {path}"),
            Err(e) => tracing::warn!("capture save: {e}"),
        }
    }
}
