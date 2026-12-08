//! Monitor enumeration through the DisplayConfig API.
//!
//! `QueryDisplayConfig` gives stable target ids, device paths, EDID ids,
//! rotation and refresh rate; `EnumDisplayMonitors` gives the `HMONITOR`, work
//! area and DPI. The two are joined through the GDI device name.

use crate::{PlatformError, Result, wide_to_string};
use glam::Vec2;
use walrus_core::{MonitorId, MonitorInfo, RectI, Rotation};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::core::{BOOL, PCWSTR, w};

/// One `HMONITOR` as seen by GDI.
struct GdiMonitor {
    device: String,
    monitor: RectI,
    work: RectI,
    primary: bool,
    dpi: u32,
}

fn rect(r: RECT) -> RectI {
    RectI::from_ltrb(r.left, r.top, r.right, r.bottom)
}

fn gdi_monitors() -> Vec<GdiMonitor> {
    unsafe extern "system" fn callback(hmon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mut Vec<GdiMonitor>` passed below and outlives the enumeration.
        let out = unsafe { &mut *(data.0 as *mut Vec<GdiMonitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `info` is a properly sized MONITORINFOEXW.
        if unsafe { GetMonitorInfoW(hmon, &mut info.monitorInfo) }.as_bool() {
            let (mut dx, mut dy) = (96, 96);
            // SAFETY: valid HMONITOR from the enumeration, out-pointers are locals.
            let _ = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
            out.push(GdiMonitor {
                device: wide_to_string(&info.szDevice),
                monitor: rect(info.monitorInfo.rcMonitor),
                work: rect(info.monitorInfo.rcWork),
                primary: info.monitorInfo.dwFlags & 1 != 0, // MONITORINFOF_PRIMARY,
                dpi: dx,
            });
        }
        true.into()
    }
    let mut out: Vec<GdiMonitor> = Vec::new();
    // SAFETY: the callback only runs during this call and only touches `out`.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(callback), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Physical size in millimetres from the driver (EDID), if reported.
fn physical_size_mm(gdi_name: &str, pixels: RectI) -> Option<Vec2> {
    let name: Vec<u16> = gdi_name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: both strings are NUL-terminated and live for the call; the DC is deleted below.
    unsafe {
        let dc = CreateDCW(w!("DISPLAY"), PCWSTR(name.as_ptr()), PCWSTR::null(), None);
        if dc.is_invalid() {
            return None;
        }
        let w = GetDeviceCaps(Some(dc), HORZSIZE) as f32;
        let h = GetDeviceCaps(Some(dc), VERTSIZE) as f32;
        let _ = DeleteDC(dc);
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        // Some drivers report the unrotated size for portrait monitors.
        let px = pixels.size().as_vec2();
        let mm = if (w > h) != (px.x > px.y) { Vec2::new(h, w) } else { Vec2::new(w, h) };
        Some(mm)
    }
}

fn pnp_manufacturer(edid_id: u16) -> String {
    // EDID stores three 5-bit letters, big-endian; DisplayConfig hands it over byte-swapped.
    let v = edid_id.swap_bytes();
    let c = |shift: u16| (((v >> shift) & 0x1f) as u8 + b'A' - 1) as char;
    let s: String = [c(10), c(5), c(0)].into_iter().collect();
    if s.chars().all(|ch| ch.is_ascii_uppercase()) { s } else { String::new() }
}

fn rotation(r: DISPLAYCONFIG_ROTATION) -> Rotation {
    match r {
        DISPLAYCONFIG_ROTATION_ROTATE90 => Rotation::Rotate90,
        DISPLAYCONFIG_ROTATION_ROTATE180 => Rotation::Rotate180,
        DISPLAYCONFIG_ROTATION_ROTATE270 => Rotation::Rotate270,
        _ => Rotation::Identity,
    }
}

/// Lists every active monitor.
pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>> {
    let paths = query_display_config()?;
    let gdi = gdi_monitors();
    let mut out = Vec::with_capacity(paths.len());

    for path in &paths {
        // Source: the GDI name and the desktop position.
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        source.header.adapterId = path.sourceInfo.adapterId;
        source.header.id = path.sourceInfo.id;
        // SAFETY: header describes a correctly sized, initialized request packet.
        if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != ERROR_SUCCESS.0 as i32 {
            continue;
        }
        let gdi_name = wide_to_string(&source.viewGdiDeviceName);

        let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        target.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        target.header.adapterId = path.targetInfo.adapterId;
        target.header.id = path.targetInfo.id;
        // SAFETY: as above.
        let has_target = unsafe { DisplayConfigGetDeviceInfo(&mut target.header) } == ERROR_SUCCESS.0 as i32;

        let Some(g) = gdi.iter().find(|g| g.device.eq_ignore_ascii_case(&gdi_name)) else {
            continue;
        };

        // GDI's monitor rect is authoritative: the DisplayConfig source mode
        // reports rotated (portrait) monitors with their unrotated size.
        let desktop_rect = g.monitor;

        let refresh = path.targetInfo.refreshRate;
        let refresh_hz = if refresh.Denominator != 0 { refresh.Numerator as f64 / refresh.Denominator as f64 } else { 60.0 };

        let (id, name) = if has_target {
            // SAFETY: `value` is the plain u32 view of the flags union.
            let edid_valid = unsafe { target.flags.Anonymous.value } & 0x1 != 0; // edidIdsValid
            let manufacturer = if edid_valid { pnp_manufacturer(target.edidManufactureId) } else { String::new() };
            (
                MonitorId {
                    manufacturer,
                    product: if edid_valid { target.edidProductCodeId } else { 0 },
                    connector: target.connectorInstance,
                    device_path: wide_to_string(&target.monitorDevicePath),
                },
                wide_to_string(&target.monitorFriendlyDeviceName),
            )
        } else {
            (
                MonitorId { manufacturer: String::new(), product: 0, connector: path.targetInfo.id, device_path: gdi_name.clone() },
                String::new(),
            )
        };

        out.push(MonitorInfo {
            name: if name.is_empty() { gdi_name.clone() } else { name },
            physical_mm: physical_size_mm(&gdi_name, desktop_rect),
            id,
            gdi_name,
            desktop_rect,
            work_rect: g.work,
            dpi: g.dpi,
            refresh_hz,
            rotation: rotation(path.targetInfo.rotation),
            primary: g.primary,
        });
    }

    // Stable order: left to right, then top to bottom.
    out.sort_by_key(|m| (m.desktop_rect.x, m.desktop_rect.y));
    if out.is_empty() {
        return Err(PlatformError::NoMonitors);
    }
    Ok(out)
}

fn query_display_config() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>> {
    // The configuration can change between the two calls; retry on that race.
    for _ in 0..5 {
        let (mut np, mut nm) = (0u32, 0u32);
        // SAFETY: out-pointers are locals.
        let r = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) };
        if r != ERROR_SUCCESS {
            return Err(PlatformError::Win32("GetDisplayConfigBufferSizes", r.0));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        // SAFETY: buffers are sized as the API asked.
        let r = unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None) };
        if r == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if r != ERROR_SUCCESS {
            return Err(PlatformError::Win32("QueryDisplayConfig", r.0));
        }
        paths.truncate(np as usize);
        return Ok(paths);
    }
    Err(PlatformError::Win32("QueryDisplayConfig", ERROR_INSUFFICIENT_BUFFER.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pnp_id_decoding() {
        // "IVM" = I(9) V(22) M(13) -> 0b0_01001_10110_01101 = 0x26CD, byte-swapped by DisplayConfig.
        assert_eq!(pnp_manufacturer(0xCD26), "IVM");
    }
}
