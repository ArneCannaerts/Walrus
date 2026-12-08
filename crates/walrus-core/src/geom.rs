//! Geometry primitives used across coordinate spaces.
//!
//! See the "Multi-Monitor Design" note for the spaces themselves. Integer rects
//! are used for desktop and output space (physical pixels); float rects for
//! canvas space, physical-layout space (millimetres) and texture coordinates.

use glam::{Mat3, Vec2};
use serde::{Deserialize, Serialize};

/// Width and height in whole pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SizeU {
    pub width: u32,
    pub height: u32,
}

impl SizeU {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn as_vec2(self) -> Vec2 {
        Vec2::new(self.width as f32, self.height as f32)
    }

    /// True when the size is taller than it is wide.
    pub fn is_portrait(self) -> bool {
        self.height > self.width
    }
}

/// Integer rectangle, origin top-left, `x`/`y` may be negative (virtual desktop).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RectI {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl RectI {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }

    pub fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self::new(left, top, right - left, bottom - top)
    }

    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub fn size(&self) -> SizeU {
        SizeU::new(self.width.max(0) as u32, self.height.max(0) as u32)
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, other: &RectI) -> RectI {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        RectI::from_ltrb(self.x.min(other.x), self.y.min(other.y), self.right().max(other.right()), self.bottom().max(other.bottom()))
    }

    pub fn intersection(&self, other: &RectI) -> Option<RectI> {
        let l = self.x.max(other.x);
        let t = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        (r > l && b > t).then(|| RectI::from_ltrb(l, t, r, b))
    }

    /// True when `self` fully covers `other`.
    pub fn contains_rect(&self, other: &RectI) -> bool {
        self.x <= other.x && self.y <= other.y && self.right() >= other.right() && self.bottom() >= other.bottom()
    }

    pub fn area(&self) -> i64 {
        if self.is_empty() { 0 } else { self.width as i64 * self.height as i64 }
    }

    pub fn to_f(&self) -> RectF {
        RectF::new(self.x as f32, self.y as f32, self.width as f32, self.height as f32)
    }
}

/// Floating point rectangle, origin top-left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    pub const UNIT: RectF = RectF::new(0.0, 0.0, 1.0, 1.0);

    pub fn from_min_max(min: Vec2, max: Vec2) -> Self {
        Self::new(min.x, min.y, max.x - min.x, max.y - min.y)
    }

    pub fn min(&self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }

    pub fn max(&self) -> Vec2 {
        Vec2::new(self.x + self.width, self.y + self.height)
    }

    pub fn size(&self) -> Vec2 {
        Vec2::new(self.width, self.height)
    }

    pub fn center(&self) -> Vec2 {
        self.min() + self.size() * 0.5
    }

    pub fn union(&self, other: &RectF) -> RectF {
        RectF::from_min_max(self.min().min(other.min()), self.max().max(other.max()))
    }

    pub fn intersection(&self, other: &RectF) -> Option<RectF> {
        let min = self.min().max(other.min());
        let max = self.max().min(other.max());
        (max.x > min.x && max.y > min.y).then(|| RectF::from_min_max(min, max))
    }

    /// Maps `p` from this rectangle into `to`, linearly.
    pub fn map_point(&self, p: Vec2, to: &RectF) -> Vec2 {
        to.min() + (p - self.min()) / self.size() * to.size()
    }

    /// Maps a whole rectangle from this rectangle's space into `to`.
    pub fn map_rect(&self, r: &RectF, to: &RectF) -> RectF {
        RectF::from_min_max(self.map_point(r.min(), to), self.map_point(r.max(), to))
    }

    pub fn approx_eq(&self, other: &RectF, eps: f32) -> bool {
        (self.x - other.x).abs() <= eps
            && (self.y - other.y).abs() <= eps
            && (self.width - other.width).abs() <= eps
            && (self.height - other.height).abs() <= eps
    }
}

/// A 2D affine transform stored as a 3x3 matrix (column-major, glam).
///
/// Used to carry "unit quad -> output pixels" transforms in frame snapshots.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine2(pub Mat3);

impl Default for Affine2 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2 {
    pub const IDENTITY: Affine2 = Affine2(Mat3::IDENTITY);

    pub fn from_rect(r: &RectF) -> Self {
        Affine2(Mat3::from_scale_angle_translation(r.size(), 0.0, r.min()))
    }

    pub fn translation(t: Vec2) -> Self {
        Affine2(Mat3::from_translation(t))
    }

    pub fn scale(s: Vec2) -> Self {
        Affine2(Mat3::from_scale(s))
    }

    pub fn rotation(radians: f32) -> Self {
        Affine2(Mat3::from_angle(radians))
    }

    /// `self * other`: applies `other` first, then `self`.
    pub fn then(&self, after: &Affine2) -> Affine2 {
        Affine2(after.0 * self.0)
    }

    pub fn transform_point(&self, p: Vec2) -> Vec2 {
        self.0.transform_point2(p)
    }

    pub fn inverse(&self) -> Affine2 {
        Affine2(self.0.inverse())
    }

    /// Axis-aligned bounds of the unit quad after this transform.
    pub fn unit_bounds(&self) -> RectF {
        let pts = [
            self.transform_point(Vec2::ZERO),
            self.transform_point(Vec2::X),
            self.transform_point(Vec2::Y),
            self.transform_point(Vec2::ONE),
        ];
        let min = pts.iter().fold(Vec2::splat(f32::MAX), |a, p| a.min(*p));
        let max = pts.iter().fold(Vec2::splat(f32::MIN), |a, p| a.max(*p));
        RectF::from_min_max(min, max)
    }

    /// Column-major 3x3 padded to the WGSL `mat3x3<f32>` layout (3 x vec4).
    pub fn to_gpu(&self) -> [[f32; 4]; 3] {
        let c = self.0.to_cols_array_2d();
        [[c[0][0], c[0][1], c[0][2], 0.0], [c[1][0], c[1][1], c[1][2], 0.0], [c[2][0], c[2][1], c[2][2], 0.0]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_and_intersection() {
        let a = RectI::new(-1920, 836, 1920, 1080);
        let b = RectI::new(0, 0, 1080, 1920);
        let u = a.union(&b);
        assert_eq!(u, RectI::from_ltrb(-1920, 0, 1080, 1920));
        assert_eq!(a.intersection(&b), None);
        let c = RectI::new(-100, 900, 300, 10);
        assert_eq!(a.intersection(&c), Some(RectI::new(-100, 900, 100, 10)));
    }

    #[test]
    fn contains() {
        let m = RectI::new(0, 0, 1080, 1920);
        assert!(RectI::new(-8, -8, 1096, 1936).contains_rect(&m));
        assert!(!RectI::new(0, 0, 1080, 1900).contains_rect(&m));
    }

    #[test]
    fn map_rect_between_spaces() {
        let from = RectF::new(0.0, 0.0, 100.0, 50.0);
        let to = RectF::new(10.0, 10.0, 200.0, 100.0);
        let r = from.map_rect(&RectF::new(50.0, 25.0, 50.0, 25.0), &to);
        assert!(r.approx_eq(&RectF::new(110.0, 60.0, 100.0, 50.0), 1e-4));
    }

    #[test]
    fn affine_composition_order() {
        let s = Affine2::scale(Vec2::splat(2.0));
        let t = Affine2::translation(Vec2::new(10.0, 0.0));
        // scale first, then translate
        let st = s.then(&t);
        assert_eq!(st.transform_point(Vec2::ONE), Vec2::new(12.0, 2.0));
        let b = Affine2::from_rect(&RectF::new(5.0, 6.0, 10.0, 20.0)).unit_bounds();
        assert!(b.approx_eq(&RectF::new(5.0, 6.0, 10.0, 20.0), 1e-5));
    }
}
