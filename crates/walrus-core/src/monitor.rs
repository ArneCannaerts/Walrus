//! Monitor descriptions shared by the platform layer, the scene layer and the host.
//!
//! This is pure data: the Windows implementation that fills it lives in
//! `walrus-platform`. Monitors are identified by *identity*, not by index, so a
//! configuration survives reboots, re-plugging and port changes.

use crate::geom::RectI;
use glam::Vec2;
use serde::{Deserialize, Serialize};

/// Stable identity of a physical monitor.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MonitorId {
    /// EDID manufacturer id as a three letter PNP code, e.g. "IVM". Empty when unknown.
    pub manufacturer: String,
    /// EDID product code.
    pub product: u16,
    /// Connector instance on the adapter; tells identical monitors apart.
    pub connector: u32,
    /// Full OS device path of the monitor target (most specific, changes with port).
    pub device_path: String,
}

impl MonitorId {
    /// How well `other` matches this saved identity. 0 means no match.
    ///
    /// * 3: same device path (same monitor on the same port)
    /// * 2: same model on the same connector instance
    /// * 1: same model (moved to another port)
    pub fn match_score(&self, other: &MonitorId) -> u8 {
        if !self.device_path.is_empty() && self.device_path.eq_ignore_ascii_case(&other.device_path) {
            3
        } else if self.same_model(other) && self.connector == other.connector {
            2
        } else if self.same_model(other) {
            1
        } else {
            0
        }
    }

    fn same_model(&self, other: &MonitorId) -> bool {
        !self.manufacturer.is_empty() && self.manufacturer == other.manufacturer && self.product == other.product
    }

    /// Short human-readable key, e.g. `IVM5641#772`.
    pub fn short_key(&self) -> String {
        format!("{}{:04X}#{}", self.manufacturer, self.product, self.connector)
    }
}

/// Rotation as reported by the OS. The desktop rect is already rotated, so the
/// engine never special-cases this; it is informational.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    #[default]
    Identity,
    Rotate90,
    Rotate180,
    Rotate270,
}

/// Everything the engine needs to know about one connected monitor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: MonitorId,
    /// Friendly name from EDID, e.g. "PL2792Q".
    pub name: String,
    /// GDI device name, e.g. `\.\DISPLAY1`. Not stable; used only to talk to the OS.
    pub gdi_name: String,
    /// Position and size in desktop space (physical pixels, virtual-screen coordinates).
    pub desktop_rect: RectI,
    /// Work area (desktop minus taskbar) in desktop space.
    pub work_rect: RectI,
    /// Effective DPI (96 = 100 %).
    pub dpi: u32,
    pub refresh_hz: f64,
    pub rotation: Rotation,
    /// Physical size of the visible area in millimetres, if the monitor reports it.
    pub physical_mm: Option<Vec2>,
    pub primary: bool,
}

impl MonitorInfo {
    /// DPI scale factor (1.0 at 96 DPI).
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// Millimetres per pixel, from EDID size, falling back to the DPI setting.
    pub fn mm_per_pixel(&self) -> Vec2 {
        let size = self.desktop_rect.size().as_vec2();
        match self.physical_mm {
            Some(mm) if mm.x > 0.0 && mm.y > 0.0 => mm / size,
            _ => Vec2::splat(25.4 / self.dpi.max(1) as f32),
        }
    }
}

/// Greedily pairs saved identities with currently connected monitors.
///
/// Returns, for every entry in `saved`, the index into `current` it was matched
/// to (best scores first, each monitor used at most once).
pub fn match_monitors(saved: &[MonitorId], current: &[MonitorId]) -> Vec<Option<usize>> {
    let mut candidates: Vec<(u8, usize, usize)> = Vec::new();
    for (si, s) in saved.iter().enumerate() {
        for (ci, c) in current.iter().enumerate() {
            let score = s.match_score(c);
            if score > 0 {
                candidates.push((score, si, ci));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut result = vec![None; saved.len()];
    let mut used = vec![false; current.len()];
    for (_, si, ci) in candidates {
        if result[si].is_none() && !used[ci] {
            result[si] = Some(ci);
            used[ci] = true;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(m: &str, p: u16, c: u32, path: &str) -> MonitorId {
        MonitorId { manufacturer: m.into(), product: p, connector: c, device_path: path.into() }
    }

    #[test]
    fn exact_path_wins_over_model() {
        let saved = vec![id("IVM", 0x5641, 772, "path-a"), id("IVM", 0x5634, 780, "path-b")];
        let current = vec![id("IVM", 0x5634, 780, "path-b"), id("IVM", 0x5641, 772, "path-a")];
        assert_eq!(match_monitors(&saved, &current), vec![Some(1), Some(0)]);
    }

    #[test]
    fn identical_models_are_told_apart_by_connector() {
        let saved = vec![id("DEL", 1, 1, "x1"), id("DEL", 1, 2, "x2")];
        // both moved to new paths, connectors kept
        let current = vec![id("DEL", 1, 2, "y2"), id("DEL", 1, 1, "y1")];
        assert_eq!(match_monitors(&saved, &current), vec![Some(1), Some(0)]);
    }

    #[test]
    fn missing_monitor_stays_unmatched() {
        let saved = vec![id("IVM", 1, 1, "a"), id("SAM", 2, 2, "b")];
        let current = vec![id("IVM", 1, 9, "c")];
        assert_eq!(match_monitors(&saved, &current), vec![Some(0), None]);
    }

    #[test]
    fn mm_per_pixel_falls_back_to_dpi() {
        let mut m = MonitorInfo {
            id: id("X", 0, 0, ""),
            name: String::new(),
            gdi_name: String::new(),
            desktop_rect: RectI::new(0, 0, 1920, 1080),
            work_rect: RectI::new(0, 0, 1920, 1040),
            dpi: 96,
            refresh_hz: 60.0,
            rotation: Rotation::Identity,
            physical_mm: None,
            primary: true,
        };
        assert!((m.mm_per_pixel().x - 25.4 / 96.0).abs() < 1e-6);
        m.physical_mm = Some(Vec2::new(480.0, 270.0));
        assert!((m.mm_per_pixel().x - 0.25).abs() < 1e-6);
    }
}
