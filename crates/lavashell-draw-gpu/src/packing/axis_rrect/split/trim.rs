// SPDX-License-Identifier: GPL-3.0-only
use super::non_empty_rect;
use crate::packing::axis_rrect::AxisRrectGeometry;
use lavashell_draw::{DrawError, PixelRect};
use lavashell_enum_values::enum_with_values;

#[derive(Clone, Copy)]
enum CornerEdge {
    Low,
    High,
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

fn is_outside_corner_clipped(
    narrowed: &AxisRrectGeometry,
    clipped: [f64; 4],
    corner: Corner,
) -> bool {
    let [rx, ry] = corner.radii(&narrowed.corners);
    if rx <= 0.0 || ry <= 0.0 {
        return false;
    }
    let [cx, cy] = corner.center(narrowed.bounds, [rx, ry]);
    let (in_x, dx) = match corner.x_side() {
        CornerEdge::Low => (clipped[2] <= cx, cx - clipped[2]),
        CornerEdge::High => (clipped[0] >= cx, clipped[0] - cx),
    };
    let (in_y, dy) = match corner.y_side() {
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

fn clipped_edges(narrowed: &AxisRrectGeometry, rect: PixelRect) -> Option<[f64; 4]> {
    let [bx0, by0, bx1, by1] = narrowed.bounds;
    let clipped = [
        rect.min_x().max(bx0),
        rect.min_y().max(by0),
        rect.max_x().min(bx1),
        rect.max_y().min(by1),
    ];
    (clipped[0] < clipped[2] && clipped[1] < clipped[3]).then_some(clipped)
}

fn is_outside_corner(narrowed: &AxisRrectGeometry, rect: PixelRect, corner: Corner) -> bool {
    let Some(clipped) = clipped_edges(narrowed, rect) else {
        return true;
    };
    is_outside_corner_clipped(narrowed, clipped, corner)
}

pub(in crate::packing::axis_rrect) fn is_strictly_outside(
    narrowed: &AxisRrectGeometry,
    rect: PixelRect,
) -> bool {
    let Some(clipped) = clipped_edges(narrowed, rect) else {
        return true;
    };
    Corner::ALL
        .into_iter()
        .any(|corner| is_outside_corner_clipped(narrowed, clipped, corner))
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

fn trim_edge(
    narrowed: &AxisRrectGeometry,
    corner: Corner,
    edge: CornerEdge,
    candidate: f64,
    bounds: [f64; 2],
    strip: impl Fn(f64) -> Result<Option<PixelRect>, DrawError>,
) -> Result<f64, DrawError> {
    let [lo, hi] = bounds;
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
        if shrinks && strip(value)?.is_some_and(|rect| is_outside_corner(narrowed, rect, corner)) {
            return Ok(value);
        }
    }
    Ok(current)
}

fn trim_corner(
    narrowed: &AxisRrectGeometry,
    edges: &mut [f64; 4],
    corner: Corner,
) -> Result<TrimOutcome, DrawError> {
    let [rx, ry] = corner.radii(&narrowed.corners);
    if rx <= 0.0 || ry <= 0.0 {
        return Ok(TrimOutcome::Kept);
    }
    let [cx, cy] = corner.center(narrowed.bounds, [rx, ry]);
    let x_side = corner.x_side();
    let y_side = corner.y_side();
    let reaches_x = match x_side {
        CornerEdge::Low => edges[0] < cx,
        CornerEdge::High => edges[2] > cx,
    };
    let reaches_y = match y_side {
        CornerEdge::Low => edges[1] < cy,
        CornerEdge::High => edges[3] > cy,
    };
    if !reaches_x || !reaches_y {
        return Ok(TrimOutcome::Kept);
    }
    let (within_vertical_band, dy) = match y_side {
        CornerEdge::Low => (edges[3] <= cy, cy - edges[3]),
        CornerEdge::High => (edges[1] >= cy, edges[1] - cy),
    };
    if within_vertical_band {
        let Some(dx) = arc_span(dy, ry, rx) else {
            return Ok(TrimOutcome::Outside);
        };
        let [x0, y0, x1, y1] = *edges;
        match x_side {
            CornerEdge::Low => {
                edges[0] = trim_edge(narrowed, corner, x_side, cx - dx, [x0, x1], |cut| {
                    non_empty_rect([x0, y0, cut, y1])
                })?;
            }
            CornerEdge::High => {
                edges[2] = trim_edge(narrowed, corner, x_side, cx + dx, [x0, x1], |cut| {
                    non_empty_rect([cut, y0, x1, y1])
                })?;
            }
        }
        if edges[0] >= edges[2] {
            return Ok(TrimOutcome::Outside);
        }
    }
    let (within_horizontal_band, dx) = match x_side {
        CornerEdge::Low => (edges[2] <= cx, cx - edges[2]),
        CornerEdge::High => (edges[0] >= cx, edges[0] - cx),
    };
    if within_horizontal_band {
        let Some(dy) = arc_span(dx, rx, ry) else {
            return Ok(TrimOutcome::Outside);
        };
        let [x0, y0, x1, y1] = *edges;
        match y_side {
            CornerEdge::Low => {
                edges[1] = trim_edge(narrowed, corner, y_side, cy - dy, [y0, y1], |cut| {
                    non_empty_rect([x0, y0, x1, cut])
                })?;
            }
            CornerEdge::High => {
                edges[3] = trim_edge(narrowed, corner, y_side, cy + dy, [y0, y1], |cut| {
                    non_empty_rect([x0, cut, x1, y1])
                })?;
            }
        }
        if edges[1] >= edges[3] {
            return Ok(TrimOutcome::Outside);
        }
    }
    Ok(TrimOutcome::Kept)
}

pub(in crate::packing::axis_rrect) fn trim_outside(
    narrowed: &AxisRrectGeometry,
    rect: PixelRect,
) -> Result<Option<PixelRect>, DrawError> {
    let [bx0, by0, bx1, by1] = narrowed.bounds;
    let mut edges = [
        rect.min_x().max(bx0.floor()),
        rect.min_y().max(by0.floor()),
        rect.max_x().min(bx1.ceil()),
        rect.max_y().min(by1.ceil()),
    ];
    if edges[0] >= edges[2] || edges[1] >= edges[3] {
        return Ok(None);
    }
    for corner in Corner::ALL {
        if trim_corner(narrowed, &mut edges, corner)? == TrimOutcome::Outside {
            return Ok(None);
        }
    }
    let trimmed = PixelRect::from_edges(edges[0], edges[1], edges[2], edges[3])?;
    Ok((!is_strictly_outside(narrowed, trimmed)).then_some(trimmed))
}
