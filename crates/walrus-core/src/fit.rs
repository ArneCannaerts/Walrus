//! How a source image is fitted into a destination rectangle.
//!
//! The result is expressed as a destination rectangle (where the quad is drawn,
//! may extend past the target for Cover) plus the visible source region, so the
//! renderer can draw exactly the pixels that are seen. Stretching only happens
//! with [`FitMode::Fill`], which the user has to pick explicitly.

use crate::geom::RectF;
use glam::Vec2;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    /// Fill the target, keep aspect ratio, crop the overflow around the focal point.
    #[default]
    Cover,
    /// Show the whole source, keep aspect ratio, leave bars.
    Contain,
    /// Stretch to the target. Distorts; opt-in only.
    Fill,
    /// Original pixel size, centred on the focal point.
    Center,
    /// Repeat at original pixel size from the top-left corner.
    Tile,
}

/// Point of interest in normalized source coordinates (0..1). Cropping keeps it in view.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FocalPoint {
    pub x: f32,
    pub y: f32,
}

impl Default for FocalPoint {
    fn default() -> Self {
        Self::CENTER
    }
}

impl FocalPoint {
    pub const CENTER: FocalPoint = FocalPoint { x: 0.5, y: 0.5 };
    pub fn as_vec2(self) -> Vec2 {
        Vec2::new(self.x.clamp(0.0, 1.0), self.y.clamp(0.0, 1.0))
    }
}

/// Result of fitting a source into a target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fitted {
    /// Where to draw, in target space. Always inside the target.
    pub dest: RectF,
    /// Which part of the source to sample, normalized (0..1). For `Tile` the
    /// range exceeds 1 and the sampler must repeat.
    pub uv: RectF,
}

/// Fits a `src` sized image into `target` using `mode`.
///
/// `scale` is the pixel scale for `Center`/`Tile` (1.0 = one source pixel per
/// target unit).
pub fn fit_source(src: Vec2, target: RectF, mode: FitMode, focal: FocalPoint, scale: f32) -> Fitted {
    let focal = focal.as_vec2();
    if src.x <= 0.0 || src.y <= 0.0 || target.width <= 0.0 || target.height <= 0.0 {
        return Fitted { dest: target, uv: RectF::UNIT };
    }
    match mode {
        FitMode::Fill => Fitted { dest: target, uv: RectF::UNIT },
        FitMode::Cover => {
            let s = (target.width / src.x).max(target.height / src.y);
            crop_around_focal(src * s, target, focal)
        }
        FitMode::Contain => {
            let s = (target.width / src.x).min(target.height / src.y);
            let size = src * s;
            let min = target.min() + (target.size() - size) * 0.5;
            Fitted { dest: RectF::from_min_max(min, min + size), uv: RectF::UNIT }
        }
        FitMode::Center => {
            let size = src * scale;
            if size.x <= target.width && size.y <= target.height {
                let min = target.min() + (target.size() - size) * 0.5;
                Fitted { dest: RectF::from_min_max(min, min + size), uv: RectF::UNIT }
            } else {
                // Larger than the target in at least one axis: crop that axis
                // around the focal point, centre the other one.
                let mut f = crop_around_focal(size, target, focal);
                for axis in 0..2 {
                    if size[axis] <= target.size()[axis] {
                        let off = (target.size()[axis] - size[axis]) * 0.5;
                        let (pos, len) = (target.min()[axis] + off, size[axis]);
                        if axis == 0 {
                            f.dest.x = pos;
                            f.dest.width = len;
                            f.uv.x = 0.0;
                            f.uv.width = 1.0;
                        } else {
                            f.dest.y = pos;
                            f.dest.height = len;
                            f.uv.y = 0.0;
                            f.uv.height = 1.0;
                        }
                    }
                }
                f
            }
        }
        FitMode::Tile => {
            let size = src * scale;
            Fitted { dest: target, uv: RectF::new(0.0, 0.0, target.width / size.x, target.height / size.y) }
        }
    }
}

/// `scaled` is at least as large as `target` in the axes that get cropped.
fn crop_around_focal(scaled: Vec2, target: RectF, focal: Vec2) -> Fitted {
    let overflow = (scaled - target.size()).max(Vec2::ZERO);
    // Place the focal point at the target centre, then clamp so no edge shows.
    let offset = (focal * scaled - target.size() * 0.5).clamp(Vec2::ZERO, overflow);
    let uv_min = offset / scaled;
    let uv_size = target.size().min(scaled) / scaled;
    Fitted { dest: target, uv: RectF::new(uv_min.x, uv_min.y, uv_size.x, uv_size.y) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LANDSCAPE: Vec2 = Vec2::new(3840.0, 2160.0);

    #[test]
    fn cover_landscape_on_portrait_crops_sides_around_centre() {
        let t = RectF::new(0.0, 0.0, 1080.0, 1920.0);
        let f = fit_source(LANDSCAPE, t, FitMode::Cover, FocalPoint::CENTER, 1.0);
        assert_eq!(f.dest, t);
        // scaled to 3413.33 x 1920; visible width 1080/3413.33 = 0.3164
        assert!((f.uv.width - 0.316_406).abs() < 1e-4);
        assert!((f.uv.height - 1.0).abs() < 1e-6);
        assert!((f.uv.x - (1.0 - f.uv.width) / 2.0).abs() < 1e-5);
    }

    #[test]
    fn cover_focal_point_is_clamped_to_edges() {
        let t = RectF::new(0.0, 0.0, 1080.0, 1920.0);
        let left = fit_source(LANDSCAPE, t, FitMode::Cover, FocalPoint { x: 0.0, y: 0.5 }, 1.0);
        assert!(left.uv.x.abs() < 1e-6);
        let right = fit_source(LANDSCAPE, t, FitMode::Cover, FocalPoint { x: 1.0, y: 0.5 }, 1.0);
        assert!((right.uv.x + right.uv.width - 1.0).abs() < 1e-5);
    }

    #[test]
    fn contain_letterboxes() {
        let t = RectF::new(0.0, 0.0, 1080.0, 1920.0);
        let f = fit_source(LANDSCAPE, t, FitMode::Contain, FocalPoint::CENTER, 1.0);
        assert!((f.dest.width - 1080.0).abs() < 1e-3);
        assert!((f.dest.height - 607.5).abs() < 1e-3);
        assert!((f.dest.y - (1920.0 - 607.5) / 2.0).abs() < 1e-3);
        assert_eq!(f.uv, RectF::UNIT);
    }

    #[test]
    fn fill_stretches() {
        let t = RectF::new(10.0, 20.0, 100.0, 100.0);
        let f = fit_source(LANDSCAPE, t, FitMode::Fill, FocalPoint::CENTER, 1.0);
        assert_eq!(f.dest, t);
        assert_eq!(f.uv, RectF::UNIT);
    }

    #[test]
    fn center_smaller_and_larger() {
        let t = RectF::new(0.0, 0.0, 1920.0, 1080.0);
        let small = fit_source(Vec2::new(200.0, 100.0), t, FitMode::Center, FocalPoint::CENTER, 1.0);
        assert!(small.dest.approx_eq(&RectF::new(860.0, 490.0, 200.0, 100.0), 1e-3));
        // 3840 wide, 500 tall: crop horizontally, centre vertically
        let wide = fit_source(Vec2::new(3840.0, 500.0), t, FitMode::Center, FocalPoint::CENTER, 1.0);
        assert!(wide.dest.approx_eq(&RectF::new(0.0, 290.0, 1920.0, 500.0), 1e-3));
        assert!(wide.uv.approx_eq(&RectF::new(0.25, 0.0, 0.5, 1.0), 1e-5));
    }

    #[test]
    fn tile_repeats() {
        let t = RectF::new(0.0, 0.0, 1920.0, 1080.0);
        let f = fit_source(Vec2::new(64.0, 64.0), t, FitMode::Tile, FocalPoint::CENTER, 1.0);
        assert!((f.uv.width - 30.0).abs() < 1e-4);
        assert!((f.uv.height - 16.875).abs() < 1e-4);
    }
}
