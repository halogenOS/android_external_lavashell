// SPDX-License-Identifier: GPL-3.0-only
use super::edge::{BranchSide, EllipseBranch, OutlineEdge};
use crate::geometry::PixelRect;
use crate::shape::{DeviceCorner, RoundedRectShape};
use std::f64::consts::{FRAC_PI_2, PI};

#[derive(Clone, Copy, Debug)]
pub struct OutlinePiece {
    low: f64,
    high: f64,
    edge: OutlineEdge,
}

impl OutlinePiece {
    #[must_use]
    pub const fn rows(self) -> (f64, f64) {
        (self.low, self.high)
    }

    #[must_use]
    pub const fn edge(self) -> OutlineEdge {
        self.edge
    }
}

#[derive(Clone, Debug)]
pub struct ConvexOutline {
    bounds: PixelRect,
    pieces: Vec<OutlinePiece>,
}

fn point_on_arc(corner: DeviceCorner, angle: f64) -> (f64, f64) {
    let (sin, cos) = (libm::sin(angle), libm::cos(angle));
    let ((center_x, center_y), start, end) =
        (corner.center(), corner.start_vector(), corner.end_vector());
    (
        center_x + start.0 * cos + end.0 * sin,
        center_y + start.1 * cos + end.1 * sin,
    )
}

fn branch_of(corner: DeviceCorner, side: BranchSide) -> OutlineEdge {
    let (center_x, center_y) = corner.center();
    OutlineEdge::Ellipse(EllipseBranch {
        center_x,
        center_y,
        slope: corner.slope(),
        width: corner.width(),
        reach: corner.reach(),
        side,
    })
}

fn push_arc_pieces(corner: DeviceCorner, pieces: &mut Vec<OutlinePiece>) {
    let (start, end) = (corner.start_vector(), corner.end_vector());
    let first = (0.0, corner.start_point());
    let last = (FRAC_PI_2, corner.end_point());
    let mut ends = [first, last, last];
    let mut count = 2;
    if start.1 != 0.0 && end.1 != 0.0 {
        let extreme = libm::atan2(end.1, start.1).rem_euclid(PI);
        if 0.0 < extreme && extreme < FRAC_PI_2 {
            ends[1] = (extreme, point_on_arc(corner, extreme));
            count = 3;
        }
    }
    let (center_x, center_y) = corner.center();
    for window in ends[..count].windows(2) {
        let [(from, first), (to, last)] = [window[0], window[1]];
        let middle = point_on_arc(corner, f64::midpoint(from, to));
        let side = if middle.0 - center_x - corner.slope() * (middle.1 - center_y) > 0.0 {
            BranchSide::Right
        } else {
            BranchSide::Left
        };
        push_piece(pieces, first.1, last.1, branch_of(corner, side));
    }
}

impl ConvexOutline {
    #[must_use]
    pub fn of(shape: &RoundedRectShape) -> Self {
        let corners = shape.device_corners();
        let mut pieces = Vec::with_capacity(12);
        for (corner, &device) in corners.iter().enumerate() {
            if device.is_round() {
                push_arc_pieces(device, &mut pieces);
            }
            let (start, end) = (
                device.end_point(),
                corners[(corner + 1) % corners.len()].start_point(),
            );
            push_piece(
                &mut pieces,
                start.1,
                end.1,
                OutlineEdge::through(start, end),
            );
        }
        Self {
            bounds: shape.bounds(),
            pieces,
        }
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    #[must_use]
    pub fn pieces(&self) -> &[OutlinePiece] {
        &self.pieces
    }
}

fn push_piece(pieces: &mut Vec<OutlinePiece>, first_y: f64, last_y: f64, edge: OutlineEdge) {
    let (low, high) = (first_y.min(last_y), first_y.max(last_y));
    if low < high {
        pieces.push(OutlinePiece { low, high, edge });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AffineTransform, CornerRadii, DrawError, RoundedRect};

    #[test]
    fn axis_aligned_rounded_rect_produces_four_unsplit_arcs_and_two_vertical_edges()
    -> Result<(), DrawError> {
        let rect = PixelRect::from_edges(10.0, 20.0, 110.0, 80.0)?;
        let shape = RoundedRectShape::new(
            RoundedRect::new(rect, CornerRadii::uniform(12.0)?),
            AffineTransform::IDENTITY,
        )?;
        let outline = ConvexOutline::of(&shape);
        let ellipses: Vec<_> = outline
            .pieces()
            .iter()
            .filter_map(|piece| match piece.edge() {
                OutlineEdge::Ellipse(branch) => Some((piece.rows(), branch.side())),
                OutlineEdge::Line(_) => None,
            })
            .collect();
        let lines: Vec<_> = outline
            .pieces()
            .iter()
            .filter_map(|piece| match piece.edge() {
                OutlineEdge::Line(_) => Some(piece.rows()),
                OutlineEdge::Ellipse(_) => None,
            })
            .collect();
        assert_eq!(ellipses.len(), 4);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            ellipses,
            vec![
                ((20.0, 32.0), BranchSide::Left),
                ((20.0, 32.0), BranchSide::Right),
                ((68.0, 80.0), BranchSide::Right),
                ((68.0, 80.0), BranchSide::Left),
            ]
        );
        assert_eq!(lines, vec![(32.0, 68.0), (32.0, 68.0)]);
        Ok(())
    }

    #[test]
    fn rotated_rounded_rect_splits_corners_at_vertical_extrema() -> Result<(), DrawError> {
        let rect = PixelRect::from_edges(10.0, 20.0, 110.0, 80.0)?;
        let shape = RoundedRectShape::new(
            RoundedRect::new(rect, CornerRadii::uniform(12.0)?),
            AffineTransform::rotation(0.6)?,
        )?;
        let outline = ConvexOutline::of(&shape);
        let ellipse_count = outline
            .pieces()
            .iter()
            .filter(|piece| matches!(piece.edge(), OutlineEdge::Ellipse(_)))
            .count();
        let line_count = outline
            .pieces()
            .iter()
            .filter(|piece| matches!(piece.edge(), OutlineEdge::Line(_)))
            .count();
        assert_eq!(ellipse_count, 6);
        assert_eq!(line_count, 4);
        let min_y = outline
            .pieces()
            .iter()
            .map(|piece| piece.rows().0)
            .fold(f64::INFINITY, f64::min);
        let max_y = outline
            .pieces()
            .iter()
            .map(|piece| piece.rows().1)
            .fold(f64::NEG_INFINITY, f64::max);
        let (sin, cos) = (libm::sin(0.6), libm::cos(0.6));
        let centers = [(22.0, 32.0), (98.0, 32.0), (98.0, 68.0), (22.0, 68.0)];
        let rotated_center_ys = centers.map(|(x, y)| x * sin + y * cos);
        let expected_min_y = rotated_center_ys.into_iter().fold(f64::INFINITY, f64::min) - 12.0;
        let expected_max_y = rotated_center_ys
            .into_iter()
            .fold(f64::NEG_INFINITY, f64::max)
            + 12.0;
        assert!((min_y - expected_min_y).abs() < 1e-9);
        assert!((max_y - expected_max_y).abs() < 1e-9);
        Ok(())
    }
}
