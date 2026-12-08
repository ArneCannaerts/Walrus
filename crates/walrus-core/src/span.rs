//! Spanning one wallpaper across several monitors.
//!
//! A span is a rectangle that holds every monitor of a group. The wallpaper
//! is fitted to the whole span, and each monitor draws only its own part.
//!
//! Two layouts place the monitors in the span:
//!
//! * [`SpanLayout::Desktop`]: their positions in Windows' display
//!   arrangement, in desktop pixels. This is how Windows' own "Span" works.
//!   It is exact, but a line crossing from a 24" 1080p monitor to a 27" 1440p
//!   one bends, because the two have different pixel sizes.
//! * [`SpanLayout::Physical`]: their real sizes in millimetres (from EDID),
//!   so lines continue straight across the bezels at the same physical size.
//!   Positions come from the user (millimetre offsets in the settings), or
//!   are derived from the desktop arrangement: monitors that touch on the
//!   desktop touch in the span too, with the offset along the shared edge
//!   converted to millimetres using the already placed monitor's pixel size.
//!
//! Span units are desktop pixels for the desktop layout. For the physical
//! layout they are millimetres scaled by the pixel density of the sharpest
//! monitor, so the span has at least as many units as any monitor has pixels
//! on the same area and images decoded for the span are sharp everywhere.

use crate::geom::{Affine2, RectF, RectI, SizeU};
use glam::{Mat3, Vec2};
use serde::{Deserialize, Serialize};

/// How monitors are lined up in a span.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanLayout {
    /// Windows' display arrangement, in pixels.
    #[default]
    Desktop,
    /// Real sizes in millimetres.
    Physical,
}

/// One monitor as the span layout sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpanMember {
    /// Position and size in desktop space.
    pub desktop: RectI,
    /// Visible size in millimetres, in desktop orientation, if known.
    pub physical_mm: Option<Vec2>,
    /// Position of the top-left corner in millimetres, set by the user.
    pub position_mm: Option<Vec2>,
}

/// Where one output sits in its span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpanPlacement {
    /// Size of the whole span, in span units.
    pub span: Vec2,
    /// This output's rectangle in the span, in span units.
    pub rect: RectF,
}

impl SpanPlacement {
    /// The transform from span units to this output's pixels (`output` is
    /// the output's pixel size).
    pub fn span_to_output(&self, output: SizeU) -> Affine2 {
        let scale = output.as_vec2() / self.rect.size().max(Vec2::splat(f32::EPSILON));
        Affine2(Mat3::from_scale(scale) * Mat3::from_translation(-self.rect.min()))
    }

    /// The span's size rounded up to whole units, for fitting content to it.
    pub fn span_size(&self) -> SizeU {
        SizeU::new(self.span.x.ceil().max(1.0) as u32, self.span.y.ceil().max(1.0) as u32)
    }
}

/// Places `members` in a span. Returns one placement per member, in order,
/// and the layout actually used: [`SpanLayout::Physical`] falls back to the
/// desktop layout when a monitor does not report its size.
pub fn place(members: &[SpanMember], layout: SpanLayout) -> (Vec<SpanPlacement>, SpanLayout) {
    if members.is_empty() {
        return (Vec::new(), layout);
    }
    let physical = layout == SpanLayout::Physical && members.iter().all(|m| m.physical_mm.is_some_and(|s| s.x > 0.0 && s.y > 0.0));
    let rects = if physical { physical_rects(members) } else { members.iter().map(|m| m.desktop.to_f()).collect() };
    let bounds = rects.iter().skip(1).fold(rects[0], |acc, r| acc.union(r));
    let placements = rects
        .iter()
        .map(|r| SpanPlacement { span: bounds.size(), rect: RectF::new(r.x - bounds.x, r.y - bounds.y, r.width, r.height) })
        .collect();
    (placements, if physical { SpanLayout::Physical } else { SpanLayout::Desktop })
}

/// Member rectangles in span units (millimetres times the highest density).
fn physical_rects(members: &[SpanMember]) -> Vec<RectF> {
    let mm = |m: &SpanMember| m.physical_mm.expect("checked by the caller");
    let mm_per_px = |m: &SpanMember| mm(m) / m.desktop.size().as_vec2().max(Vec2::ONE);

    let mut placed: Vec<Option<Vec2>> = members.iter().map(|m| m.position_mm).collect();
    // Without any user position, start from the monitor at the desktop origin
    // (the primary), else the first.
    if placed.iter().all(Option::is_none) {
        let first = members.iter().position(|m| m.desktop.x == 0 && m.desktop.y == 0).unwrap_or(0);
        placed[first] = Some(Vec2::ZERO);
    }
    // Place the rest next to a placed monitor they touch on the desktop.
    loop {
        let mut progress = false;
        for b in 0..members.len() {
            if placed[b].is_some() {
                continue;
            }
            let found = (0..members.len())
                .filter_map(|a| placed[a].map(|pos| (a, pos)))
                .find_map(|(a, pos)| beside(&members[a], pos, mm(&members[a]), mm_per_px(&members[a]), &members[b], mm(&members[b])));
            if let Some(pos) = found {
                placed[b] = Some(pos);
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    // Monitors that touch none of the placed ones: keep their desktop offset
    // from the first placed monitor, converted with that monitor's density.
    let (anchor, anchor_pos) = placed.iter().enumerate().find_map(|(i, p)| p.map(|p| (i, p))).expect("one monitor is placed");
    let a = &members[anchor];
    for (b, m) in members.iter().enumerate() {
        if placed[b].is_none() {
            let offset = Vec2::new((m.desktop.x - a.desktop.x) as f32, (m.desktop.y - a.desktop.y) as f32);
            placed[b] = Some(anchor_pos + offset * mm_per_px(a));
        }
    }

    let px_per_mm = members.iter().map(|m| (m.desktop.size().as_vec2() / mm(m)).max_element()).fold(0.0f32, f32::max).max(f32::EPSILON);
    members
        .iter()
        .zip(placed)
        .map(|(m, pos)| {
            let min = pos.expect("all placed") * px_per_mm;
            RectF::from_min_max(min, min + mm(m) * px_per_mm)
        })
        .collect()
}

/// Where `b` goes when it touches the placed monitor `a` on the desktop.
fn beside(a: &SpanMember, a_pos: Vec2, a_mm: Vec2, a_mm_per_px: Vec2, b: &SpanMember, b_mm: Vec2) -> Option<Vec2> {
    let (ad, bd) = (&a.desktop, &b.desktop);
    let overlaps_y = bd.y < ad.bottom() && ad.y < bd.bottom();
    let overlaps_x = bd.x < ad.right() && ad.x < bd.right();
    // Offset along the shared edge, in millimetres of `a`.
    let dy = (bd.y - ad.y) as f32 * a_mm_per_px.y;
    let dx = (bd.x - ad.x) as f32 * a_mm_per_px.x;
    if overlaps_y && bd.x == ad.right() {
        Some(Vec2::new(a_pos.x + a_mm.x, a_pos.y + dy))
    } else if overlaps_y && bd.right() == ad.x {
        Some(Vec2::new(a_pos.x - b_mm.x, a_pos.y + dy))
    } else if overlaps_x && bd.y == ad.bottom() {
        Some(Vec2::new(a_pos.x + dx, a_pos.y + a_mm.y))
    } else if overlaps_x && bd.bottom() == ad.y {
        Some(Vec2::new(a_pos.x + dx, a_pos.y - b_mm.y))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(x: i32, y: i32, w: i32, h: i32, mm: Option<(f32, f32)>) -> SpanMember {
        SpanMember { desktop: RectI::new(x, y, w, h), physical_mm: mm.map(|(a, b)| Vec2::new(a, b)), position_mm: None }
    }

    fn close(a: RectF, b: RectF) -> bool {
        a.approx_eq(&b, 1e-2)
    }

    #[test]
    fn desktop_span_uses_the_arrangement_and_its_bounding_box() {
        // Arne's desk: 1080p landscape, and a portrait monitor to its right,
        // 663 px higher.
        let ms = [member(0, 0, 1920, 1080, None), member(1920, -663, 1080, 1920, None)];
        let (p, layout) = place(&ms, SpanLayout::Desktop);
        assert_eq!(layout, SpanLayout::Desktop);
        assert_eq!(p[0].span, Vec2::new(3000.0, 1920.0));
        assert!(close(p[0].rect, RectF::new(0.0, 663.0, 1920.0, 1080.0)));
        assert!(close(p[1].rect, RectF::new(1920.0, 0.0, 1080.0, 1920.0)));
        // The portrait output's pixel (0, 0) is span point (1920, 0).
        let m = p[1].span_to_output(SizeU::new(1080, 1920));
        assert!((m.transform_point(Vec2::new(1920.0, 0.0))).length() < 1e-3);
        assert!((m.transform_point(Vec2::new(3000.0, 1920.0)) - Vec2::new(1080.0, 1920.0)).length() < 1e-3);
    }

    #[test]
    fn physical_span_matches_real_sizes() {
        // A 27" 1440p (597 x 336 mm) left of a 24" 1080p (531 x 299 mm),
        // tops aligned on the desktop.
        let ms = [member(0, 0, 2560, 1440, Some((597.0, 336.0))), member(2560, 0, 1920, 1080, Some((531.0, 299.0)))];
        let (p, layout) = place(&ms, SpanLayout::Physical);
        assert_eq!(layout, SpanLayout::Physical);
        // Units: millimetres times the density of the sharper monitor.
        let k = (2560.0f32 / 597.0).max(1920.0 / 531.0);
        assert!(close(p[0].rect, RectF::new(0.0, 0.0, 597.0 * k, 336.0 * k)));
        assert!(close(p[1].rect, RectF::new(597.0 * k, 0.0, 531.0 * k, 299.0 * k)));
        assert_eq!(p[0].span, Vec2::new(1128.0 * k, 336.0 * k));
        // The same physical size is the same number of span units on both.
        let mm_to_units = |pl: &SpanPlacement, mm: Vec2| pl.rect.size() / mm;
        assert!((mm_to_units(&p[0], Vec2::new(597.0, 336.0)) - mm_to_units(&p[1], Vec2::new(531.0, 299.0))).length() < 1e-3);
    }

    #[test]
    fn physical_offsets_along_an_edge_use_the_placed_monitors_density() {
        let ms = [member(0, 0, 1920, 1080, Some((480.0, 270.0))), member(1920, -540, 1080, 1920, Some((270.0, 480.0)))];
        let (p, _) = place(&ms, SpanLayout::Physical);
        let k = 4.0; // 1920 px / 480 mm on both
        // 540 px above the landscape monitor's top = 135 mm.
        assert!(close(p[1].rect, RectF::new(480.0 * k, 0.0, 270.0 * k, 480.0 * k)));
        assert!(close(p[0].rect, RectF::new(0.0, 135.0 * k, 480.0 * k, 270.0 * k)));
    }

    #[test]
    fn user_positions_win_and_unknown_sizes_fall_back_to_the_desktop() {
        let mut ms = [member(0, 0, 1920, 1080, Some((480.0, 270.0))), member(1920, 0, 1920, 1080, Some((480.0, 270.0)))];
        ms[1].position_mm = Some(Vec2::new(500.0, 10.0)); // a 20 mm bezel gap
        ms[0].position_mm = Some(Vec2::ZERO);
        let (p, _) = place(&ms, SpanLayout::Physical);
        assert!(close(p[1].rect, RectF::new(2000.0, 40.0, 1920.0, 1080.0)));

        let ms = [member(0, 0, 1920, 1080, Some((480.0, 270.0))), member(1920, 0, 1920, 1080, None)];
        let (p, layout) = place(&ms, SpanLayout::Physical);
        assert_eq!(layout, SpanLayout::Desktop);
        assert!(close(p[1].rect, RectF::new(1920.0, 0.0, 1920.0, 1080.0)));
    }

    #[test]
    fn monitors_that_touch_nothing_keep_their_desktop_offset() {
        let ms = [member(0, 0, 1920, 1080, Some((480.0, 270.0))), member(2000, 0, 1920, 1080, Some((480.0, 270.0)))];
        let (p, _) = place(&ms, SpanLayout::Physical);
        assert!(close(p[1].rect, RectF::new(2000.0, 0.0, 1920.0, 1080.0)));
    }
}
