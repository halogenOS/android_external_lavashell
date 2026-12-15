// SPDX-License-Identifier: GPL-3.0-only
use super::{AxisRrectGeometry, Containment};
use lavashell_draw::{DrawError, PixelRect};
use lavashell_draw_shaders::records::AxisRrectRecord;

#[derive(Clone, Copy)]
enum BandAxis {
    Horizontal { y0: f64, y1: f64 },
    Vertical { x0: f64, x1: f64 },
    Unbanded,
}

#[derive(Clone, Copy)]
pub(super) enum BandPiece {
    Enclosed(PixelRect),
    BandCell(PixelRect),
    Unbanded(PixelRect),
}

pub(super) fn non_empty_rect(
    [min_x, min_y, max_x, max_y]: [f64; 4],
) -> Result<Option<PixelRect>, DrawError> {
    (min_x < max_x && min_y < max_y)
        .then(|| PixelRect::from_edges(min_x, min_y, max_x, max_y))
        .transpose()
}

#[derive(Clone, Copy)]
pub(super) struct AxisRrectBands<'shape> {
    geometry: &'shape AxisRrectGeometry,
    narrowed: &'shape AxisRrectGeometry,
    axis: BandAxis,
}

impl<'shape> AxisRrectBands<'shape> {
    pub(super) fn of(
        geometry: &'shape AxisRrectGeometry,
        narrowed: &'shape AxisRrectGeometry,
    ) -> Self {
        let [bx0, by0, bx1, by1] = narrowed.bounds;
        let [tl, tr, br, bl] = narrowed.corners;
        let h_y0 = (by0 + tl[1].max(tr[1])).ceil();
        let h_y1 = (by1 - bl[1].max(br[1])).floor();
        let v_x0 = (bx0 + tl[0].max(bl[0])).ceil();
        let v_x1 = (bx1 - tr[0].max(br[0])).floor();
        let axis = if h_y0 < h_y1 && bx0.ceil() < bx1.floor() {
            BandAxis::Horizontal { y0: h_y0, y1: h_y1 }
        } else if v_x0 < v_x1 && by0.ceil() < by1.floor() {
            BandAxis::Vertical { x0: v_x0, x1: v_x1 }
        } else {
            BandAxis::Unbanded
        };
        Self {
            geometry,
            narrowed,
            axis,
        }
    }

    pub(super) fn visit_quads(
        self,
        quads: &[PixelRect],
        mut visit: impl FnMut(BandPiece) -> Result<(), DrawError>,
    ) -> Result<(), DrawError> {
        for &quad in quads {
            if self
                .geometry
                .contains_rect_with_narrowed(self.narrowed, quad)?
                == Containment::Enclosed
            {
                visit(BandPiece::Enclosed(quad))?;
                continue;
            }
            match self.axis {
                BandAxis::Horizontal { y0, y1 } => {
                    let y_a = y0.clamp(quad.min_y(), quad.max_y());
                    let y_b = y1.clamp(y_a, quad.max_y());
                    self.visit_horizontal_band(quad, y_a, y_b, &mut visit)?;
                }
                BandAxis::Vertical { x0, x1 } => {
                    let x_a = x0.clamp(quad.min_x(), quad.max_x());
                    let x_b = x1.clamp(x_a, quad.max_x());
                    self.visit_vertical_band(quad, x_a, x_b, &mut visit)?;
                }
                BandAxis::Unbanded => visit(BandPiece::Unbanded(quad))?,
            }
        }
        Ok(())
    }

    fn emit_cell(
        self,
        edges: [f64; 4],
        visit: &mut impl FnMut(BandPiece) -> Result<(), DrawError>,
    ) -> Result<(), DrawError> {
        let Some(rect) = non_empty_rect(edges)? else {
            return Ok(());
        };
        let piece = if self
            .geometry
            .contains_rect_with_narrowed(self.narrowed, rect)?
            == Containment::Enclosed
        {
            BandPiece::Enclosed(rect)
        } else {
            BandPiece::BandCell(rect)
        };
        visit(piece)
    }

    fn visit_horizontal_band(
        self,
        quad: PixelRect,
        y_a: f64,
        y_b: f64,
        visit: &mut impl FnMut(BandPiece) -> Result<(), DrawError>,
    ) -> Result<(), DrawError> {
        let [bx0, by0, bx1, by1] = self.narrowed.bounds;
        let [tl, tr, br, bl] = self.narrowed.corners;
        let (qx0, qy0, qx1, qy1) = (quad.min_x(), quad.min_y(), quad.max_x(), quad.max_y());
        let left_edge = bx0.ceil().clamp(qx0, qx1);
        let right_edge = bx1.floor().clamp(left_edge, qx1);
        let top_edge = by0.ceil().clamp(qy0, y_a);
        let bottom_edge = by1.floor().clamp(y_b, qy1);

        self.emit_cell([qx0, qy0, qx1, top_edge], visit)?;
        if top_edge < y_a {
            let top_left_x = (bx0 + tl[0]).ceil().clamp(qx0, qx1);
            let top_right_x = (bx1 - tr[0]).floor().clamp(top_left_x, qx1);
            self.emit_cell([qx0, top_edge, top_left_x, y_a], visit)?;
            self.emit_cell([top_left_x, top_edge, top_right_x, y_a], visit)?;
            self.emit_cell([top_right_x, top_edge, qx1, y_a], visit)?;
        }
        if y_a < y_b {
            self.emit_cell([qx0, y_a, left_edge, y_b], visit)?;
            self.emit_cell([left_edge, y_a, right_edge, y_b], visit)?;
            self.emit_cell([right_edge, y_a, qx1, y_b], visit)?;
        }
        if y_b < bottom_edge {
            let bottom_left_x = (bx0 + bl[0]).ceil().clamp(qx0, qx1);
            let bottom_right_x = (bx1 - br[0]).floor().clamp(bottom_left_x, qx1);
            self.emit_cell([qx0, y_b, bottom_left_x, bottom_edge], visit)?;
            self.emit_cell([bottom_left_x, y_b, bottom_right_x, bottom_edge], visit)?;
            self.emit_cell([bottom_right_x, y_b, qx1, bottom_edge], visit)?;
        }
        self.emit_cell([qx0, bottom_edge, qx1, qy1], visit)
    }

    fn visit_vertical_band(
        self,
        quad: PixelRect,
        x_a: f64,
        x_b: f64,
        visit: &mut impl FnMut(BandPiece) -> Result<(), DrawError>,
    ) -> Result<(), DrawError> {
        let by0 = self.narrowed.bounds[1];
        let by1 = self.narrowed.bounds[3];
        let top_left_ry = self.narrowed.corners[0][1];
        let top_right_ry = self.narrowed.corners[1][1];
        let (qx0, qy0, qx1, qy1) = (quad.min_x(), quad.min_y(), quad.max_x(), quad.max_y());
        let top_edge = by0.ceil().clamp(qy0, qy1);
        let bottom_edge = by1.floor().clamp(top_edge, qy1);

        if qx0 < x_a {
            let left_mid = (by0 + top_left_ry).round().clamp(qy0, qy1);
            self.emit_cell([qx0, qy0, x_a, left_mid], visit)?;
            self.emit_cell([qx0, left_mid, x_a, qy1], visit)?;
        }
        if x_a < x_b {
            self.emit_cell([x_a, qy0, x_b, top_edge], visit)?;
            self.emit_cell([x_a, top_edge, x_b, bottom_edge], visit)?;
            self.emit_cell([x_a, bottom_edge, x_b, qy1], visit)?;
        }
        if x_b < qx1 {
            let right_mid = (by0 + top_right_ry).round().clamp(qy0, qy1);
            self.emit_cell([x_b, qy0, qx1, right_mid], visit)?;
            self.emit_cell([x_b, right_mid, qx1, qy1], visit)?;
        }
        Ok(())
    }
}

impl AxisRrectGeometry {
    pub(in crate::packing) fn cutout_rim_quads(
        &self,
        record: AxisRrectRecord,
        quads: &[PixelRect],
    ) -> Result<Vec<PixelRect>, DrawError> {
        let narrowed = Self::from_record(record);
        let mut out = Vec::new();
        AxisRrectBands::of(self, &narrowed).visit_quads(quads, |piece| {
            if let BandPiece::BandCell(rect) | BandPiece::Unbanded(rect) = piece {
                out.push(rect);
            }
            Ok(())
        })?;
        Ok(out)
    }
}
