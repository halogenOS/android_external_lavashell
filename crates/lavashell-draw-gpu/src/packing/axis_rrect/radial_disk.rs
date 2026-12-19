// SPDX-License-Identifier: GPL-3.0-only
mod clearance;

use super::geometry::AxisRrectGeometry;
use super::split::{fragment_quad_count, trim_outside, trim_outside_edges};
use super::{AxisPieceSpec, AxisPlacementDependence, PromotedAxisShape};
use crate::WorkingSpace;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::Packing;
use crate::packing::geometry::quads_bounds_f32;
use crate::packing::leaves::OpPieceSink;
use crate::packing::needs::PieceNeeds;
use crate::packing::outlines::{PackedClip, rect_shape_words_for};
use clearance::{CutEdges, shape_disk_clearance};
use lavashell_draw::{
    BlendMode, Brush, DrawError, GradientExtend, GradientKind, GradientSpec, GradientStop,
    GradientStops, Paint, PixelRect, PrimitiveOp, PrimitivePaint, RAMP_SAMPLES, UnitInterval,
    WorkingColor,
};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

const SRGB_LINEAR_SLOPE: f64 = 12.92;
const SRGB_HALF_LSB: f64 = 0.5 / 255.0;
const STRAIGHT_EDGE_PEAK_D_UNCOVERED: f64 = 1.0 / 16.0;
const SIMILARITY_TOLERANCE: f64 = 16.0 * f64::EPSILON;
const FRAGMENT_QUAD_PIXELS: f64 = 4.0;
const MIN_ABSOLUTE_QUAD_SAVING: f64 = 16.0;
const MIN_RELATIVE_QUAD_SAVING: f64 = 1.0 / 256.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RadialDiskPack {
    Packed,
    Ineligible,
}

#[derive(Clone, Copy)]
struct StraightClip {
    bounds: [f64; 4],
    cut_edges: CutEdges,
}

#[derive(Clone, Copy)]
pub(super) struct LocalRadialDisk {
    center: [f64; 2],
    radius: f64,
    geometry: AxisRrectGeometry,
    straight_clip: Option<StraightClip>,
}

impl LocalRadialDisk {
    fn from_center_radius(
        cx: f64,
        cy: f64,
        radius: f64,
        straight_clip: Option<StraightClip>,
    ) -> Self {
        Self {
            center: [cx, cy],
            radius,
            geometry: AxisRrectGeometry {
                bounds: [cx - radius, cy - radius, cx + radius, cy + radius],
                corners: [[radius, radius]; 4],
            },
            straight_clip,
        }
    }

    pub(super) fn effective_bounds(self, record_bounds: [f32; 4]) -> [f32; 4] {
        match self.straight_clip {
            Some(clip) => clip.cut_edges.effective_bounds(record_bounds),
            None => [f32::MIN, f32::MIN, f32::MAX, f32::MAX],
        }
    }
}

fn stops_around(stops: &GradientStops, t: f64) -> (Option<GradientStop>, Option<GradientStop>) {
    let mut before = None;
    for stop in stops.iter() {
        if stop.position().get() <= t {
            before = Some(stop);
        } else {
            return (before, Some(stop));
        }
    }
    (before, None)
}

fn alpha_at(stops: &GradientStops, t: f64) -> f64 {
    match stops_around(stops, t) {
        (Some(before), Some(after)) => {
            let span = after.position().get() - before.position().get();
            if span <= 0.0 {
                before.color().alpha().get()
            } else {
                let fraction = ((t - before.position().get()) / span).clamp(0.0, 1.0);
                let a0 = before.color().alpha().get();
                let a1 = after.color().alpha().get();
                a0 + (a1 - a0) * fraction
            }
        }
        (Some(last), None) => last.color().alpha().get(),
        (None, Some(first)) => first.color().alpha().get(),
        (None, None) => 0.0,
    }
}

fn max_channel_factor(color: WorkingColor) -> f64 {
    if color.rgb().to_clamped_srgb_linear().is_some() {
        1.0
    } else {
        color
            .rgb()
            .channels()
            .into_iter()
            .map(f64::abs)
            .fold(1.0, f64::max)
    }
}

fn boundary_error_invisible(
    spec: &GradientSpec,
    group_opacity: f64,
    r_grad: f64,
    r_inscribed: f64,
    f32_margin: f64,
    working_space: WorkingSpace,
) -> bool {
    let stops = spec.stops();
    let Some(last) = stops.iter().last() else {
        return false;
    };
    if spec.extend() == GradientExtend::Clamp && last.color().alpha() != UnitInterval::ZERO {
        return false;
    }
    if r_inscribed - FRAC_1_SQRT_2 > r_grad + f32_margin {
        return true;
    }
    if working_space != WorkingSpace::LinearSrgb || last.color().alpha() != UnitInterval::ZERO {
        return false;
    }
    let t_edge = ((r_inscribed - FRAC_1_SQRT_2) / r_grad).max(0.0);
    let t_penultimate = f64::from(RAMP_SAMPLES - 2) / f64::from(RAMP_SAMPLES - 1);
    let ramp_tail_alpha = alpha_at(stops, t_penultimate);
    let ramp_tail_slope = ramp_tail_alpha * f64::from(RAMP_SAMPLES - 1);

    let has_interior_nonzero_stop = stops.iter().any(|stop| {
        let pos = stop.position().get();
        pos > t_edge && pos < 1.0 && stop.color().alpha() != UnitInterval::ZERO
    });
    let max_channel = stops
        .iter()
        .filter(|stop| stop.position().get() >= t_edge.min(t_penultimate))
        .map(|stop| max_channel_factor(stop.color()))
        .fold(1.0, f64::max);

    let max_linear_error = if has_interior_nonzero_stop {
        let max_alpha = stops
            .iter()
            .filter(|stop| stop.position().get() >= t_edge)
            .map(|stop| stop.color().alpha().get())
            .fold(alpha_at(stops, t_edge), f64::max);
        max_alpha * group_opacity * max_channel * 0.5
    } else {
        let (prev, next) = stops_around(stops, t_edge);
        let (analytic_slope, segment_channel) = match (prev, next) {
            (Some(before), Some(after)) if before.color().alpha() != UnitInterval::ZERO => {
                let span = after.position().get() - before.position().get();
                if span <= 0.0 {
                    return false;
                }
                let channel =
                    max_channel_factor(before.color()).max(max_channel_factor(after.color()));
                (before.color().alpha().get() / span, channel)
            }
            _ => (0.0, 1.0),
        };
        let slope = analytic_slope.max(ramp_tail_slope);
        let channel = max_channel.max(segment_channel);
        let overhang = (r_grad - r_inscribed).max(0.0);
        let peak_d_uncovered =
            STRAIGHT_EDGE_PEAK_D_UNCOVERED + FRAC_1_SQRT_2 / (8.0 * r_inscribed) + overhang;
        (slope * group_opacity * channel / r_grad) * peak_d_uncovered
    };
    SRGB_LINEAR_SLOPE * max_linear_error <= SRGB_HALF_LSB
}

pub(super) fn zero_edge_radial_disk(
    op: &PrimitiveOp,
    geometry: &AxisRrectGeometry,
    narrowed: &AxisRrectGeometry,
    working_space: WorkingSpace,
) -> Option<LocalRadialDisk> {
    if op.blend() != BlendMode::SrcOver {
        return None;
    }
    let PrimitivePaint::Brushed(Paint {
        brush: Brush::Gradient(spec),
        ..
    }) = op.paint()
    else {
        return None;
    };
    let GradientKind::Radial { center, radius } = spec.kind() else {
        return None;
    };
    if !matches!(spec.extend(), GradientExtend::Clamp | GradientExtend::Decal) {
        return None;
    }
    let [m0, m1, m2, m3, m4, m5] = op.paint_from_local().matrix();
    let col0_sq = m0 * m0 + m1 * m1;
    let col1_sq = m2 * m2 + m3 * m3;
    let dot = m0 * m2 + m1 * m3;
    let scale_sq = col0_sq.max(col1_sq);
    if !scale_sq.is_normal()
        || (col0_sq - col1_sq).abs() > SIMILARITY_TOLERANCE * scale_sq
        || dot.abs() > SIMILARITY_TOLERANCE * scale_sq
    {
        return None;
    }
    let scale = col0_sq.sqrt();
    let r_grad = radius.get() / scale;
    let det = m0 * m3 - m1 * m2;
    if !(r_grad.is_finite() && r_grad > 0.0 && det.is_normal()) {
        return None;
    }
    let dx = center.x() - m4;
    let dy = center.y() - m5;
    let gx = (m3 * dx - m2 * dy) / det;
    let gy = (-m1 * dx + m0 * dy) / det;
    if !(gx.is_finite() && gy.is_finite()) {
        return None;
    }
    let tol_f64 = SIMILARITY_TOLERANCE * r_grad;
    let max_coord = narrowed
        .bounds
        .iter()
        .copied()
        .chain([gx, gy])
        .map(f64::abs)
        .fold(r_grad, f64::max);
    let f32_margin = 8.0 * f64::from(f32::EPSILON) * max_coord;
    let geometry_clearance = shape_disk_clearance(geometry, gx, gy, r_grad, tol_f64)?;
    let narrowed_clearance = shape_disk_clearance(narrowed, gx, gy, r_grad, f32_margin)?;
    let cut_edges = geometry_clearance
        .cut_edges
        .union(narrowed_clearance.cut_edges);
    let straight_clip = cut_edges.any().then_some(StraightClip {
        bounds: narrowed.bounds,
        cut_edges,
    });
    let r_inscribed = geometry_clearance
        .inscribed_radius
        .min(narrowed_clearance.inscribed_radius);
    let disk = LocalRadialDisk::from_center_radius(gx, gy, r_grad, straight_clip);
    let group_opacity = op.group_opacity().map_or(1.0, UnitInterval::get);
    boundary_error_invisible(
        spec,
        group_opacity,
        r_grad,
        r_inscribed,
        f32_margin,
        working_space,
    )
    .then_some(disk)
}

fn push_merged_band(bands: &mut Vec<PixelRect>, quad_start: usize, tight: PixelRect) {
    if bands.len() > quad_start
        && let Some(previous) = bands.last_mut()
        && previous.max_y().total_cmp(&tight.min_y()).is_eq()
    {
        let merged = previous.union(tight);
        if fragment_quad_count(merged)
            <= fragment_quad_count(*previous) + fragment_quad_count(tight)
        {
            *previous = merged;
            return;
        }
    }
    bands.push(tight);
}

fn subdivide_monotonic_band(
    geometry: &AxisRrectGeometry,
    band: PixelRect,
    min_saved_quads: f64,
    out: &mut Vec<PixelRect>,
    quad_start: usize,
) -> Result<(), DrawError> {
    let mid_y = f64::midpoint(band.min_y(), band.max_y()).round();
    if mid_y > band.min_y() && mid_y < band.max_y() {
        let top = trim_outside_edges(geometry, [band.min_x(), band.min_y(), band.max_x(), mid_y])?;
        let bottom =
            trim_outside_edges(geometry, [band.min_x(), mid_y, band.max_x(), band.max_y()])?;
        let split_quads =
            top.map_or(0.0, fragment_quad_count) + bottom.map_or(0.0, fragment_quad_count);
        if fragment_quad_count(band) - split_quads >= min_saved_quads {
            if let Some(top) = top {
                subdivide_monotonic_band(geometry, top, min_saved_quads, out, quad_start)?;
            }
            if let Some(bottom) = bottom {
                subdivide_monotonic_band(geometry, bottom, min_saved_quads, out, quad_start)?;
            }
            return Ok(());
        }
    }
    push_merged_band(out, quad_start, band);
    Ok(())
}

fn cover_disk_with_rects_into(
    disk: LocalRadialDisk,
    quads: &[PixelRect],
    out: &mut Vec<PixelRect>,
) -> Result<(), DrawError> {
    out.clear();
    let disk_quads = (PI * disk.radius * disk.radius) / FRAGMENT_QUAD_PIXELS;
    let min_saved_quads = (disk_quads * MIN_RELATIVE_QUAD_SAVING).max(MIN_ABSOLUTE_QUAD_SAVING);
    let equator = disk.center[1].round();

    let clip_rect = match disk.straight_clip {
        Some(clip) => Some(PixelRect::from_edges(
            clip.bounds[0].floor(),
            clip.bounds[1].floor(),
            clip.bounds[2].ceil(),
            clip.bounds[3].ceil(),
        )?),
        None => None,
    };

    for &quad in quads {
        let quad = match clip_rect {
            Some(rect) => match quad.intersect(rect) {
                Some(clipped) => clipped,
                None => continue,
            },
            None => quad,
        };
        let Some(trimmed) = trim_outside(&disk.geometry, quad)? else {
            continue;
        };
        let quad_start = out.len();
        if equator > trimmed.min_y() && equator < trimmed.max_y() {
            if let Some(upper) = trim_outside_edges(
                &disk.geometry,
                [trimmed.min_x(), trimmed.min_y(), trimmed.max_x(), equator],
            )? {
                subdivide_monotonic_band(&disk.geometry, upper, min_saved_quads, out, quad_start)?;
            }
            if let Some(lower) = trim_outside_edges(
                &disk.geometry,
                [trimmed.min_x(), equator, trimmed.max_x(), trimmed.max_y()],
            )? {
                subdivide_monotonic_band(&disk.geometry, lower, min_saved_quads, out, quad_start)?;
            }
        } else {
            subdivide_monotonic_band(&disk.geometry, trimmed, min_saved_quads, out, quad_start)?;
        }
    }
    Ok(())
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn try_radial_disk_pieces(
        &mut self,
        op: &PrimitiveOp,
        shape: PromotedAxisShape,
        quads: &[PixelRect],
        clip: PackedClip,
        dependence: AxisPlacementDependence,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<RadialDiskPack, GpuDrawError> {
        let narrowed = AxisRrectGeometry::from_record(shape.record);
        let Some(disk) = zero_edge_radial_disk(op, &shape.geometry, &narrowed, self.working_space)
        else {
            return Ok(RadialDiskPack::Ineligible);
        };
        let mut cover = std::mem::take(&mut self.data.radial_disk_cover_scratch);
        let result = cover_disk_with_rects_into(disk, quads, &mut cover)
            .map_err(GpuDrawError::from)
            .and_then(|()| {
                if cover.is_empty() {
                    return Ok(RadialDiskPack::Packed);
                }
                let clip = match quads_bounds_f32(cover.iter().copied())? {
                    Some(bounds) => clip.without_redundant_box_clip(bounds),
                    None => clip,
                };
                let shape_words = rect_shape_words_for(
                    shape.packed.at,
                    disk.effective_bounds(shape.record.bounds),
                    &cover,
                )?;
                self.pack_axis_quads(
                    op,
                    &cover,
                    AxisPieceSpec {
                        shape: shape_words,
                        clip,
                        shape_needs: PieceNeeds::default(),
                        axis_placement: dependence,
                    },
                    out,
                )?;
                Ok(RadialDiskPack::Packed)
            });
        self.data.radial_disk_cover_scratch = cover;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_disk_with_rects_into_isolates_quad_band_merging_and_reuses_scratch()
    -> Result<(), DrawError> {
        let disk = LocalRadialDisk::from_center_radius(800.0, 800.0, 770.0, None);
        let upper_quad = PixelRect::from_edges(600.0, 700.0, 1000.0, 800.0)?;
        let lower_quad = PixelRect::from_edges(600.0, 800.0, 1000.0, 900.0)?;
        let combined_quad = PixelRect::from_edges(600.0, 700.0, 1000.0, 900.0)?;
        let full_quad = PixelRect::from_edges(0.0, 0.0, 1600.0, 1600.0)?;

        let mut scratch = vec![PixelRect::from_edges(1.0, 2.0, 3.0, 4.0)?];
        cover_disk_with_rects_into(disk, &[upper_quad, lower_quad], &mut scratch)?;
        assert_eq!(scratch, [upper_quad, lower_quad]);

        cover_disk_with_rects_into(disk, &[combined_quad], &mut scratch)?;
        assert_eq!(scratch, [combined_quad]);

        cover_disk_with_rects_into(disk, &[full_quad], &mut scratch)?;
        assert!(scratch.len() >= 5);
        let first_full = scratch.clone();
        let cap = scratch.capacity();
        let ptr = scratch.as_ptr();

        cover_disk_with_rects_into(
            disk,
            &[PixelRect::from_edges(0.0, 0.0, 10.0, 10.0)?],
            &mut scratch,
        )?;
        assert_eq!(scratch, <[PixelRect; 0]>::default());
        assert_eq!(scratch.capacity(), cap);
        assert_eq!(scratch.as_ptr(), ptr);

        cover_disk_with_rects_into(disk, &[full_quad], &mut scratch)?;
        assert_eq!(scratch, first_full);
        assert_eq!(scratch.capacity(), cap);
        assert_eq!(scratch.as_ptr(), ptr);
        Ok(())
    }
}
