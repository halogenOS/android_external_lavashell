// SPDX-License-Identifier: GPL-3.0-only
use crate::packing::axis_rrect::AxisRrectGeometry;
use lavashell_draw::{DrawError, PixelRect, ScalarError};
use lavashell_enum_values::enum_with_values;

#[derive(Clone, Copy)]
enum CornerEdge {
    Low,
    High,
}

#[derive(Clone, Copy)]
enum TrimAxis {
    X,
    Y,
}

#[derive(Clone, Copy)]
struct CornerArc {
    bounds: [f64; 4],
    center: [f64; 2],
    radii: [f64; 2],
    x_side: CornerEdge,
    y_side: CornerEdge,
}

enum_with_values! {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Corner {
        TopLeft,
        TopRight,
        BottomRight,
        BottomLeft,
    }

    const ALL;
}

impl Corner {
    const fn x_side(self) -> CornerEdge {
        match self {
            Self::TopLeft | Self::BottomLeft => CornerEdge::Low,
            Self::TopRight | Self::BottomRight => CornerEdge::High,
        }
    }

    const fn y_side(self) -> CornerEdge {
        match self {
            Self::TopLeft | Self::TopRight => CornerEdge::Low,
            Self::BottomRight | Self::BottomLeft => CornerEdge::High,
        }
    }

    const fn radii(self, corners: &[[f64; 2]; 4]) -> [f64; 2] {
        match self {
            Self::TopLeft => corners[0],
            Self::TopRight => corners[1],
            Self::BottomRight => corners[2],
            Self::BottomLeft => corners[3],
        }
    }

    fn center(self, bounds: [f64; 4], radii: [f64; 2]) -> [f64; 2] {
        let cx = match self.x_side() {
            CornerEdge::Low => bounds[0] + radii[0],
            CornerEdge::High => bounds[2] - radii[0],
        };
        let cy = match self.y_side() {
            CornerEdge::Low => bounds[1] + radii[1],
            CornerEdge::High => bounds[3] - radii[1],
        };
        [cx, cy]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrimOutcome {
    Kept,
    Outside,
}

impl CornerArc {
    fn of(narrowed: &AxisRrectGeometry, corner: Corner) -> Option<Self> {
        let radii = corner.radii(&narrowed.corners);
        if radii[0] <= 0.0 || radii[1] <= 0.0 {
            return None;
        }
        Some(Self {
            bounds: narrowed.bounds,
            center: corner.center(narrowed.bounds, radii),
            radii,
            x_side: corner.x_side(),
            y_side: corner.y_side(),
        })
    }

    fn is_outside_clipped(self, clipped: [f64; 4]) -> bool {
        let [cx, cy] = self.center;
        let [rx, ry] = self.radii;
        let (in_x, dx) = match self.x_side {
            CornerEdge::Low => (clipped[2] <= cx, cx - clipped[2]),
            CornerEdge::High => (clipped[0] >= cx, clipped[0] - cx),
        };
        let (in_y, dy) = match self.y_side {
            CornerEdge::Low => (clipped[3] <= cy, cy - clipped[3]),
            CornerEdge::High => (clipped[1] >= cy, clipped[1] - cy),
        };
        if !in_x || !in_y {
            return false;
        }
        let u = dx / rx;
        let v = dy / ry;
        u * u + v * v >= 1.0
    }

    fn is_outside_edges(self, strip: [f64; 4]) -> bool {
        let Some(clipped) = clipped_edges(self.bounds, strip) else {
            return true;
        };
        self.is_outside_clipped(clipped)
    }
}

fn clipped_edges(bounds: [f64; 4], edges: [f64; 4]) -> Option<[f64; 4]> {
    let [bx0, by0, bx1, by1] = bounds;
    let clipped = [
        edges[0].max(bx0),
        edges[1].max(by0),
        edges[2].min(bx1),
        edges[3].min(by1),
    ];
    (clipped[0] < clipped[2] && clipped[1] < clipped[3]).then_some(clipped)
}

fn is_strictly_outside_edges(narrowed: &AxisRrectGeometry, edges: [f64; 4]) -> bool {
    let Some(clipped) = clipped_edges(narrowed.bounds, edges) else {
        return true;
    };
    Corner::ALL.into_iter().any(|corner| {
        CornerArc::of(narrowed, corner).is_some_and(|arc| arc.is_outside_clipped(clipped))
    })
}

pub(in crate::packing::axis_rrect) fn is_strictly_outside(
    narrowed: &AxisRrectGeometry,
    rect: PixelRect,
) -> bool {
    is_strictly_outside_edges(
        narrowed,
        [rect.min_x(), rect.min_y(), rect.max_x(), rect.max_y()],
    )
}

pub(in crate::packing::axis_rrect) fn is_outside_both(
    geometry: &AxisRrectGeometry,
    narrowed: &AxisRrectGeometry,
    rect: PixelRect,
) -> bool {
    is_strictly_outside(geometry, rect) && is_strictly_outside(narrowed, rect)
}

fn arc_span(delta: f64, delta_radius: f64, span_radius: f64) -> Option<f64> {
    if delta >= delta_radius {
        return None;
    }
    let ratio = (delta / delta_radius).max(0.0);
    Some(span_radius * ((1.0 - ratio) * (1.0 + ratio)).max(0.0).sqrt())
}

fn trim_edge(arc: CornerArc, axis: TrimAxis, edges: [f64; 4], candidate: f64) -> f64 {
    let (edge, [lo, hi]) = match axis {
        TrimAxis::X => (arc.x_side, [edges[0], edges[2]]),
        TrimAxis::Y => (arc.y_side, [edges[1], edges[3]]),
    };
    let (cut, stepped, current) = match edge {
        CornerEdge::Low => {
            let cut = candidate.floor().clamp(lo, hi);
            (cut, (cut - 1.0).clamp(lo, hi), lo)
        }
        CornerEdge::High => {
            let cut = candidate.ceil().clamp(lo, hi);
            (cut, (cut + 1.0).clamp(lo, hi), hi)
        }
    };
    for value in [cut, stepped] {
        let shrinks = match edge {
            CornerEdge::Low => value > current,
            CornerEdge::High => value < current,
        };
        if !shrinks {
            continue;
        }
        let strip = match (axis, edge) {
            (TrimAxis::X, CornerEdge::Low) => [edges[0], edges[1], value, edges[3]],
            (TrimAxis::X, CornerEdge::High) => [value, edges[1], edges[2], edges[3]],
            (TrimAxis::Y, CornerEdge::Low) => [edges[0], edges[1], edges[2], value],
            (TrimAxis::Y, CornerEdge::High) => [edges[0], value, edges[2], edges[3]],
        };
        if strip[0] < strip[2] && strip[1] < strip[3] && arc.is_outside_edges(strip) {
            return value;
        }
    }
    current
}

fn trim_corner(narrowed: &AxisRrectGeometry, edges: &mut [f64; 4], corner: Corner) -> TrimOutcome {
    let Some(arc) = CornerArc::of(narrowed, corner) else {
        return TrimOutcome::Kept;
    };
    let [rx, ry] = arc.radii;
    let [cx, cy] = arc.center;
    let reaches_x = match arc.x_side {
        CornerEdge::Low => edges[0] < cx,
        CornerEdge::High => edges[2] > cx,
    };
    let reaches_y = match arc.y_side {
        CornerEdge::Low => edges[1] < cy,
        CornerEdge::High => edges[3] > cy,
    };
    if !reaches_x || !reaches_y {
        return TrimOutcome::Kept;
    }
    let (within_vertical_band, dy) = match arc.y_side {
        CornerEdge::Low => (edges[3] <= cy, cy - edges[3]),
        CornerEdge::High => (edges[1] >= cy, edges[1] - cy),
    };
    if within_vertical_band {
        let Some(dx) = arc_span(dy, ry, rx) else {
            return TrimOutcome::Outside;
        };
        match arc.x_side {
            CornerEdge::Low => edges[0] = trim_edge(arc, TrimAxis::X, *edges, cx - dx),
            CornerEdge::High => edges[2] = trim_edge(arc, TrimAxis::X, *edges, cx + dx),
        }
        if edges[0] >= edges[2] {
            return TrimOutcome::Outside;
        }
    }
    let (within_horizontal_band, dx) = match arc.x_side {
        CornerEdge::Low => (edges[2] <= cx, cx - edges[2]),
        CornerEdge::High => (edges[0] >= cx, edges[0] - cx),
    };
    if within_horizontal_band {
        let Some(dy) = arc_span(dx, rx, ry) else {
            return TrimOutcome::Outside;
        };
        match arc.y_side {
            CornerEdge::Low => edges[1] = trim_edge(arc, TrimAxis::Y, *edges, cy - dy),
            CornerEdge::High => edges[3] = trim_edge(arc, TrimAxis::Y, *edges, cy + dy),
        }
        if edges[1] >= edges[3] {
            return TrimOutcome::Outside;
        }
    }
    TrimOutcome::Kept
}

pub(in crate::packing::axis_rrect) fn trim_outside_edges(
    narrowed: &AxisRrectGeometry,
    raw_edges: [f64; 4],
) -> Result<Option<PixelRect>, DrawError> {
    if !(raw_edges[0] < raw_edges[2] && raw_edges[1] < raw_edges[3]) {
        return Ok(None);
    }
    if let Some(edge) = raw_edges.into_iter().find(|edge| !edge.is_finite()) {
        return Err(ScalarError::NotFinite(edge).into());
    }
    let [bx0, by0, bx1, by1] = narrowed.bounds;
    let mut edges = [
        raw_edges[0].max(bx0.floor()),
        raw_edges[1].max(by0.floor()),
        raw_edges[2].min(bx1.ceil()),
        raw_edges[3].min(by1.ceil()),
    ];
    if edges[0] >= edges[2] || edges[1] >= edges[3] {
        return Ok(None);
    }
    for corner in Corner::ALL {
        if trim_corner(narrowed, &mut edges, corner) == TrimOutcome::Outside {
            return Ok(None);
        }
    }
    if is_strictly_outside_edges(narrowed, edges) {
        return Ok(None);
    }
    PixelRect::from_edges(edges[0], edges[1], edges[2], edges[3]).map(Some)
}

pub(in crate::packing::axis_rrect) fn trim_outside(
    narrowed: &AxisRrectGeometry,
    rect: PixelRect,
) -> Result<Option<PixelRect>, DrawError> {
    trim_outside_edges(
        narrowed,
        [rect.min_x(), rect.min_y(), rect.max_x(), rect.max_y()],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_bits(rect: Option<PixelRect>) -> Option<[u64; 4]> {
        rect.map(|r| {
            [
                r.min_x().to_bits(),
                r.min_y().to_bits(),
                r.max_x().to_bits(),
                r.max_y().to_bits(),
            ]
        })
    }

    fn point_strictly_inside_rrect(geometry: &AxisRrectGeometry, x: f64, y: f64) -> bool {
        let [bx0, by0, bx1, by1] = geometry.bounds;
        if !(x > bx0 && x < bx1 && y > by0 && y < by1) {
            return false;
        }
        let corners = [
            (
                geometry.corners[0],
                bx0 + geometry.corners[0][0],
                by0 + geometry.corners[0][1],
                true,
                true,
            ),
            (
                geometry.corners[1],
                bx1 - geometry.corners[1][0],
                by0 + geometry.corners[1][1],
                false,
                true,
            ),
            (
                geometry.corners[2],
                bx1 - geometry.corners[2][0],
                by1 - geometry.corners[2][1],
                false,
                false,
            ),
            (
                geometry.corners[3],
                bx0 + geometry.corners[3][0],
                by1 - geometry.corners[3][1],
                true,
                false,
            ),
        ];
        for ([rx, ry], cx, cy, low_x, low_y) in corners {
            if rx <= 0.0 || ry <= 0.0 {
                continue;
            }
            let in_x = if low_x { x < cx } else { x > cx };
            let in_y = if low_y { y < cy } else { y > cy };
            if in_x && in_y {
                let u = (x - cx) / rx;
                let v = (y - cy) / ry;
                if u * u + v * v >= 1.0 {
                    return false;
                }
            }
        }
        true
    }

    fn strip_contains_rrect_interior_point(geometry: &AxisRrectGeometry, strip: [f64; 4]) -> bool {
        let samples = 32_u32;
        let dx = (strip[2] - strip[0]) / f64::from(samples);
        let dy = (strip[3] - strip[1]) / f64::from(samples);
        for ix in 0..samples {
            let x = strip[0] + (f64::from(ix) + 0.5) * dx;
            for iy in 0..samples {
                let y = strip[1] + (f64::from(iy) + 0.5) * dy;
                if point_strictly_inside_rrect(geometry, x, y) {
                    return true;
                }
            }
        }
        false
    }

    #[test]
    fn trim_outside_edges_matches_trim_outside_and_preserves_rrect_interior()
    -> Result<(), DrawError> {
        let geometry = AxisRrectGeometry {
            bounds: [10.25, 14.75, 210.5, 174.25],
            corners: [[40.0, 24.0], [18.0, 36.0], [0.0, 0.0], [28.0, 16.0]],
        };
        let probes: [([f64; 4], Option<[f64; 4]>); 9] = [
            ([0.0, 0.0, 240.0, 200.0], Some([10.0, 14.0, 211.0, 175.0])),
            ([10.0, 14.0, 50.0, 38.0], Some([10.0, 14.0, 50.0, 38.0])),
            ([10.0, 14.0, 26.0, 22.0], Some([21.0, 19.0, 26.0, 22.0])),
            ([195.0, 14.0, 212.0, 30.0], Some([195.0, 15.0, 208.0, 30.0])),
            ([192.0, 14.0, 212.0, 52.0], Some([192.0, 14.0, 211.0, 52.0])),
            (
                [180.0, 140.0, 212.0, 176.0],
                Some([180.0, 140.0, 211.0, 175.0]),
            ),
            ([10.0, 162.0, 30.0, 176.0], Some([11.0, 162.0, 30.0, 174.0])),
            ([0.0, 0.0, 10.0, 14.0], None),
            ([10.0, 14.0, 14.0, 18.0], None),
        ];
        for (edges, expected) in probes {
            let rect = PixelRect::from_edges(edges[0], edges[1], edges[2], edges[3])?;
            let via_edges = trim_outside_edges(&geometry, edges)?;
            let via_rect = trim_outside(&geometry, rect)?;
            assert_eq!(rect_bits(via_edges), rect_bits(via_rect));
            let expected_rect = expected
                .map(|[x0, y0, x1, y1]| PixelRect::from_edges(x0, y0, x1, y1))
                .transpose()?;
            assert_eq!(rect_bits(via_edges), rect_bits(expected_rect));

            match via_edges {
                None => {
                    assert!(!strip_contains_rrect_interior_point(&geometry, edges));
                }
                Some(trimmed) => {
                    assert!(!is_strictly_outside(&geometry, trimmed));
                    let t = [
                        trimmed.min_x(),
                        trimmed.min_y(),
                        trimmed.max_x(),
                        trimmed.max_y(),
                    ];
                    assert!(strip_contains_rrect_interior_point(&geometry, t));
                    let cut_strips = [
                        [edges[0], edges[1], t[0], edges[3]],
                        [t[2], edges[1], edges[2], edges[3]],
                        [t[0], edges[1], t[2], t[1]],
                        [t[0], t[3], t[2], edges[3]],
                    ];
                    for strip in cut_strips {
                        if strip[0] < strip[2] && strip[1] < strip[3] {
                            assert!(!strip_contains_rrect_interior_point(&geometry, strip));
                        }
                    }
                }
            }
        }
        assert!(trim_outside_edges(&geometry, [20.0, 20.0, 20.0, 40.0])?.is_none());
        assert!(trim_outside_edges(&geometry, [40.0, 20.0, 20.0, 40.0])?.is_none());
        assert!(trim_outside_edges(&geometry, [f64::NAN, 20.0, 40.0, 40.0])?.is_none());
        assert!(matches!(
            trim_outside_edges(&geometry, [f64::NEG_INFINITY, 20.0, 40.0, 40.0]),
            Err(DrawError::Scalar(ScalarError::NotFinite(value))) if value == f64::NEG_INFINITY
        ));
        Ok(())
    }
}
