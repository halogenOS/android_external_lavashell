// SPDX-License-Identifier: GPL-3.0-only
use crate::word_space::{narrow_to_f32, narrow_to_f32_scalar, rect_edges};
use lavashell_draw::{
    DrawError, PixelRect, PrimitiveShape, RoundedRectShape, ScalarError, ShapeArena, ShapeId,
};
use lavashell_draw_shaders::records::AxisRrectRecord;

#[derive(Clone, Copy)]
pub(in crate::packing) enum AxisShape {
    RoundedRect(ShapeId),
    Band { outer: ShapeId, inner: ShapeId },
}

impl AxisShape {
    pub(in crate::packing) const fn from_primitive(shape: &PrimitiveShape) -> Option<Self> {
        match shape {
            PrimitiveShape::RoundedRect(id) => Some(Self::RoundedRect(*id)),
            PrimitiveShape::Band { outer, inner } => Some(Self::Band {
                outer: *outer,
                inner: *inner,
            }),
            PrimitiveShape::Field(_)
            | PrimitiveShape::Path(_)
            | PrimitiveShape::Shadow { .. }
            | PrimitiveShape::Glyphs(_) => None,
        }
    }

    pub(in crate::packing) fn outer_geometry(
        self,
        shapes: &ShapeArena,
    ) -> Option<AxisRrectGeometry> {
        let id = match self {
            Self::RoundedRect(id) | Self::Band { outer: id, .. } => id,
        };
        shapes.shape(id).and_then(AxisRrectGeometry::of)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::packing) enum Containment {
    Enclosed,
    Protruding,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::packing) enum PrecomputedNarrowed {
    Valid(AxisRrectGeometry),
    Unrepresentable,
    Failed(ScalarError),
}

impl PrecomputedNarrowed {
    fn resolved(self) -> Result<Option<AxisRrectGeometry>, ScalarError> {
        match self {
            Self::Valid(geometry) => Ok(Some(geometry)),
            Self::Unrepresentable => Ok(None),
            Self::Failed(error) => Err(error),
        }
    }
}

enum RectContainmentSubject {
    NonEmpty(AxisRrectGeometry),
    Degenerate(AxisRrectGeometry),
}

impl RectContainmentSubject {
    fn of(rect: PixelRect) -> Self {
        match AxisRrectGeometry::sharp_rect(rect) {
            Some(inner) => Self::NonEmpty(inner),
            None => Self::Degenerate(AxisRrectGeometry {
                bounds: rect_edges(rect),
                corners: [[0.0; 2]; 4],
            }),
        }
    }

    const fn geometry(&self) -> &AxisRrectGeometry {
        match self {
            Self::NonEmpty(geometry) | Self::Degenerate(geometry) => geometry,
        }
    }

    fn narrowed_containment(
        narrowed: &AxisRrectGeometry,
        narrowed_bounds: [f32; 4],
    ) -> Containment {
        let narrowed_inner = AxisRrectGeometry {
            bounds: narrowed_bounds.map(f64::from),
            corners: [[0.0; 2]; 4],
        };
        if narrowed.contains(&narrowed_inner) {
            Containment::Enclosed
        } else {
            Containment::Protruding
        }
    }

    fn contains_in_narrowed(&self, narrowed: &AxisRrectGeometry) -> Result<Containment, DrawError> {
        match *self {
            Self::NonEmpty(geometry) => {
                let narrowed_bounds = narrow_to_f32(geometry.bounds)?;
                if !(narrowed_bounds[2] - narrowed_bounds[0] > 0.0
                    && narrowed_bounds[3] - narrowed_bounds[1] > 0.0)
                {
                    return Ok(Containment::Protruding);
                }
                Ok(Self::narrowed_containment(narrowed, narrowed_bounds))
            }
            Self::Degenerate(geometry) => Ok(Self::narrowed_containment(
                narrowed,
                narrow_to_f32(geometry.bounds)?,
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AxisRrectGeometry {
    pub(super) bounds: [f64; 4],
    pub(super) corners: [[f64; 2]; 4],
}

impl AxisRrectGeometry {
    pub(crate) fn of(shape: &RoundedRectShape) -> Option<Self> {
        let transform = shape.transform();
        if !transform.is_axis_aligned() {
            return None;
        }
        let bounds = rect_edges(shape.bounds());
        let matrix = transform.matrix();
        let (m0, m3) = (matrix[0], matrix[3]);
        let (scale_x, scale_y) = (m0.abs(), m3.abs());
        let [
            mut top_left,
            mut top_right,
            mut bottom_right,
            mut bottom_left,
        ] = (shape.radii().clockwise_from_top_left()).map(|radius| {
            if radius.is_round() {
                [radius.x() * scale_x, radius.y() * scale_y]
            } else {
                [0.0, 0.0]
            }
        });
        if m0 < 0.0 {
            std::mem::swap(&mut top_left, &mut top_right);
            std::mem::swap(&mut bottom_left, &mut bottom_right);
        }
        if m3 < 0.0 {
            std::mem::swap(&mut top_left, &mut bottom_left);
            std::mem::swap(&mut top_right, &mut bottom_right);
        }
        Some(Self {
            bounds,
            corners: [top_left, top_right, bottom_right, bottom_left],
        })
    }

    pub(super) fn from_record(record: AxisRrectRecord) -> Self {
        let top = record.top_radii.map(f64::from);
        let bottom = record.bottom_radii.map(f64::from);
        Self {
            bounds: record.bounds.map(f64::from),
            corners: [
                [top[0], top[1]],
                [top[2], top[3]],
                [bottom[0], bottom[1]],
                [bottom[2], bottom[3]],
            ],
        }
    }

    pub(super) fn sharp_rect(rect: PixelRect) -> Option<Self> {
        let bounds = rect_edges(rect);
        let non_empty = bounds[2] > bounds[0] && bounds[3] > bounds[1];
        (non_empty && bounds.iter().all(|edge| edge.is_finite())).then_some(Self {
            bounds,
            corners: [[0.0; 2]; 4],
        })
    }

    pub(in crate::packing) fn translated(&self, offset: [f64; 2]) -> Option<Self> {
        let [dx, dy] = offset;
        let bounds = [
            self.bounds[0] + dx,
            self.bounds[1] + dy,
            self.bounds[2] + dx,
            self.bounds[3] + dy,
        ];
        bounds.iter().all(|edge| edge.is_finite()).then_some(Self {
            bounds,
            corners: self.corners,
        })
    }

    pub(super) fn contains(&self, inner: &Self) -> bool {
        let [outer_min_x, outer_min_y, outer_max_x, outer_max_y] = self.bounds;
        let [inner_min_x, inner_min_y, inner_max_x, inner_max_y] = inner.bounds;
        if inner_min_x < outer_min_x
            || inner_min_y < outer_min_y
            || inner_max_x > outer_max_x
            || inner_max_y > outer_max_y
        {
            return false;
        }
        let insets = [
            [inner_min_x - outer_min_x, inner_min_y - outer_min_y],
            [outer_max_x - inner_max_x, inner_min_y - outer_min_y],
            [outer_max_x - inner_max_x, outer_max_y - inner_max_y],
            [inner_min_x - outer_min_x, outer_max_y - inner_max_y],
        ];
        (self.corners.iter().zip(inner.corners.iter()).zip(insets)).all(
            |((&[outer_rx, outer_ry], &[inner_rx, inner_ry]), [inset_x, inset_y])| {
                if outer_rx <= 0.0 || outer_ry <= 0.0 || inset_x >= outer_rx || inset_y >= outer_ry
                {
                    return true;
                }
                let center_x = (outer_rx - inset_x - inner_rx).max(0.0);
                let center_y = (outer_ry - inset_y - inner_ry).max(0.0);
                let u = center_x / outer_rx;
                let v = center_y / outer_ry;
                (u * u + v * v).sqrt() + (inner_rx / outer_rx).max(inner_ry / outer_ry) <= 1.0
            },
        )
    }

    pub(in crate::packing) fn contains_strict_using_narrowed(
        &self,
        narrowed: PrecomputedNarrowed,
        inner: &Self,
    ) -> Result<Containment, DrawError> {
        if !self.contains(inner) {
            return Ok(Containment::Protruding);
        }
        let (Some(outer), Some(narrowed_inner)) =
            (narrowed.resolved()?, inner.narrowed().resolved()?)
        else {
            return Ok(Containment::Protruding);
        };
        Ok(if outer.contains(&narrowed_inner) {
            Containment::Enclosed
        } else {
            Containment::Protruding
        })
    }

    pub(in crate::packing) fn contains_strict(
        &self,
        inner: &Self,
    ) -> Result<Containment, DrawError> {
        self.contains_strict_using_narrowed(self.narrowed(), inner)
    }

    pub(in crate::packing) fn contains_rect_using_narrowed(
        &self,
        narrowed: PrecomputedNarrowed,
        rect: PixelRect,
    ) -> Result<Containment, DrawError> {
        let subject = RectContainmentSubject::of(rect);
        if !self.contains(subject.geometry()) {
            return Ok(Containment::Protruding);
        }
        let Some(outer) = narrowed.resolved()? else {
            return Ok(Containment::Protruding);
        };
        subject.contains_in_narrowed(&outer)
    }

    pub(super) fn contains_rect_with_narrowed(
        &self,
        narrowed: &Self,
        rect: PixelRect,
    ) -> Result<Containment, DrawError> {
        self.contains_rect_using_narrowed(PrecomputedNarrowed::Valid(*narrowed), rect)
    }

    fn record_scalar(&self) -> Result<Option<(AxisRrectRecord, bool)>, ScalarError> {
        let bounds = narrow_to_f32_scalar(self.bounds)?;
        let width = bounds[2] - bounds[0];
        let height = bounds[3] - bounds[1];
        if !(width > 0.0 && height > 0.0) {
            return Ok(None);
        }
        let [top_left, top_right, bottom_right, bottom_left] = self.corners;
        let top = narrow_to_f32_scalar([top_left[0], top_left[1], top_right[0], top_right[1]])?;
        let bottom = narrow_to_f32_scalar([
            bottom_right[0],
            bottom_right[1],
            bottom_left[0],
            bottom_left[1],
        ])?;
        let mut corners = [
            canonical_f32_corner(top[0], top[1]),
            canonical_f32_corner(top[2], top[3]),
            canonical_f32_corner(bottom[0], bottom[1]),
            canonical_f32_corner(bottom[2], bottom[3]),
        ];
        normalize_f32_corners(width, height, &mut corners);
        let is_sharp = corners.iter().all(|&[rx, ry]| rx == 0.0 && ry == 0.0);
        let [top_left, top_right, bottom_right, bottom_left] = corners;
        let record = AxisRrectRecord {
            bounds,
            top_radii: [top_left[0], top_left[1], top_right[0], top_right[1]],
            bottom_radii: [
                bottom_right[0],
                bottom_right[1],
                bottom_left[0],
                bottom_left[1],
            ],
        };
        Ok(Some((record, is_sharp)))
    }

    pub(in crate::packing) fn narrowed(&self) -> PrecomputedNarrowed {
        match self.record_scalar() {
            Ok(Some(record)) => PrecomputedNarrowed::Valid(Self::from_record(record.0)),
            Ok(None) => PrecomputedNarrowed::Unrepresentable,
            Err(error) => PrecomputedNarrowed::Failed(error),
        }
    }

    pub(crate) fn record(&self) -> Result<Option<(AxisRrectRecord, bool)>, DrawError> {
        self.record_scalar().map_err(DrawError::from)
    }
}

fn canonical_f32_corner(rx: f32, ry: f32) -> [f32; 2] {
    if rx >= f32::MIN_POSITIVE && ry >= f32::MIN_POSITIVE {
        [rx, ry]
    } else {
        [0.0, 0.0]
    }
}

fn clamp_pair_sum(first: &mut f32, second: &mut f32, limit: f32) {
    while *first + *second > limit {
        if *first >= *second && *first > 0.0 {
            *first = first.next_down();
        } else if *second > 0.0 {
            *second = second.next_down();
        } else {
            break;
        }
    }
}

fn normalize_f32_corners(width: f32, height: f32, corners: &mut [[f32; 2]; 4]) {
    let mut scale = 1.0_f32;
    for sum in [corners[0][0] + corners[1][0], corners[3][0] + corners[2][0]] {
        if sum > width {
            scale = scale.min(width / sum);
        }
    }
    for sum in [corners[0][1] + corners[3][1], corners[1][1] + corners[2][1]] {
        if sum > height {
            scale = scale.min(height / sum);
        }
    }
    if scale < 1.0 {
        for corner in corners.iter_mut() {
            *corner = canonical_f32_corner(corner[0] * scale, corner[1] * scale);
        }
    }
    let [top_left, top_right, bottom_right, bottom_left] = corners;
    clamp_pair_sum(&mut top_left[0], &mut top_right[0], width);
    clamp_pair_sum(&mut bottom_left[0], &mut bottom_right[0], width);
    clamp_pair_sum(&mut top_left[1], &mut bottom_left[1], height);
    clamp_pair_sum(&mut top_right[1], &mut bottom_right[1], height);
    for corner in [top_left, top_right, bottom_right, bottom_left] {
        *corner = canonical_f32_corner(corner[0], corner[1]);
    }
}
