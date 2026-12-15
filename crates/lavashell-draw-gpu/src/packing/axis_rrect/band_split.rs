// SPDX-License-Identifier: GPL-3.0-only
use super::geometry::{AxisRrectGeometry, Containment};
use super::split::is_strictly_outside;
use super::{AxisPlacementDependence, Packing};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::drawn_quads::DrawnQuads;
use crate::packing::geometry::{EdgeQuads, instance_quads};
use crate::packing::leaves::OpPieceSink;
use crate::packing::needs::PieceNeeds;
use crate::packing::outlines::{PackedClip, rect_shape_words_for};
use crate::word_space::{narrow_to_f32, rect_edges};
use lavashell_draw::{DrawError, PixelRect, PrimitiveOp, ShapeId, narrow_f64_to_f32};
use lavashell_draw_shaders::ShaderFeature;
use lavashell_draw_shaders::records::{AxisRrectRecord, InstanceRecord};
use lavashell_draw_shaders::shader_codes::{ShaderCode, ShapeKind};

pub(super) struct BandStrip {
    pub(super) bounds: [f32; 4],
    pub(super) quads: EdgeQuads,
}

pub(super) struct SplitAxisBand {
    pub(super) strips: Vec<BandStrip>,
    pub(super) corners: Vec<PixelRect>,
}

#[derive(Clone, Copy)]
pub(super) struct BandShapes {
    pub(super) outer_id: ShapeId,
    pub(super) outer_record: AxisRrectRecord,
    pub(super) outer_sharp: bool,
    pub(super) inner_id: ShapeId,
    pub(super) inner_record: AxisRrectRecord,
    pub(super) inner_sharp: bool,
}

struct CornerContext<'ctx> {
    domain_quad: PixelRect,
    inner_hole: Option<PixelRect>,
    clip_holes: &'ctx [PixelRect],
    outer_narrowed: &'ctx AxisRrectGeometry,
    inner_geometry: &'ctx AxisRrectGeometry,
    inner_narrowed: &'ctx AxisRrectGeometry,
}

#[derive(Clone, Copy)]
struct CutAxis {
    start: f64,
    end: f64,
    start_f32: f32,
    end_f32: f32,
}

#[derive(Clone, Copy)]
struct BandCuts {
    horizontal: Option<CutAxis>,
    vertical: Option<CutAxis>,
}

fn exact_integer_f32(value: f64) -> Result<Option<f32>, DrawError> {
    let narrowed = narrow_f64_to_f32(value)?;
    let exact = narrowed.fract() == 0.0 && f64::from(narrowed).total_cmp(&value).is_eq();
    Ok(exact.then_some(narrowed))
}

fn non_empty_rect(
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
) -> Result<Option<PixelRect>, DrawError> {
    (min_x < max_x && min_y < max_y)
        .then(|| PixelRect::from_edges(min_x, min_y, max_x, max_y))
        .transpose()
}

fn record_insets(record: AxisRrectRecord) -> [f32; 4] {
    let top = record.top_radii;
    let bottom = record.bottom_radii;
    [
        top[0].max(bottom[2]),
        top[1].max(top[3]),
        top[2].max(bottom[0]),
        bottom[3].max(bottom[1]),
    ]
}

fn cut_axis(start: f64, end: f64, non_overlapping: bool) -> Result<Option<CutAxis>, DrawError> {
    if !(start < end && non_overlapping) {
        return Ok(None);
    }
    let Some((start_f32, end_f32)) = exact_integer_f32(start)?.zip(exact_integer_f32(end)?) else {
        return Ok(None);
    };
    Ok(Some(CutAxis {
        start,
        end,
        start_f32,
        end_f32,
    }))
}

fn band_cuts(
    outer_record: AxisRrectRecord,
    inner_record: AxisRrectRecord,
) -> Result<BandCuts, DrawError> {
    let outer = outer_record.bounds;
    let inner = inner_record.bounds;
    let outer_insets = record_insets(outer_record);
    let inner_insets = record_insets(inner_record);

    let cut_start = |outer_edge: f32, outer_inset: f32, inner_edge: f32, inner_inset: f32| {
        (f64::from(outer_edge) + f64::from(outer_inset))
            .max(f64::from(outer_edge + outer_inset))
            .max(f64::from(inner_edge) + f64::from(inner_inset))
            .max(f64::from(inner_edge + inner_inset))
            .ceil()
    };
    let cut_end = |outer_edge: f32, outer_inset: f32, inner_edge: f32, inner_inset: f32| {
        (f64::from(outer_edge) - f64::from(outer_inset))
            .min(f64::from(outer_edge - outer_inset))
            .min(f64::from(inner_edge) - f64::from(inner_inset))
            .min(f64::from(inner_edge - inner_inset))
            .floor()
    };

    let left = cut_start(outer[0], outer_insets[0], inner[0], inner_insets[0]);
    let right = cut_end(outer[2], outer_insets[2], inner[2], inner_insets[2]);
    let top = cut_start(outer[1], outer_insets[1], inner[1], inner_insets[1]);
    let bottom = cut_end(outer[3], outer_insets[3], inner[3], inner_insets[3]);

    let horizontal = cut_axis(
        left,
        right,
        f64::from(inner[1]).ceil() <= f64::from(inner[3]).floor(),
    )?;
    let vertical = cut_axis(
        top,
        bottom,
        f64::from(inner[0]).ceil() <= f64::from(inner[2]).floor(),
    )?;
    Ok(BandCuts {
        horizontal,
        vertical,
    })
}

fn push_strip(
    strips: &mut Vec<BandStrip>,
    bounds: [f32; 4],
    strip_edges: [f64; 4],
    domain_quad: PixelRect,
    clip_holes: &[PixelRect],
) -> Result<(), DrawError> {
    if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
        return Ok(());
    }
    let Some(strip_quad) = non_empty_rect(
        strip_edges[0],
        strip_edges[1],
        strip_edges[2],
        strip_edges[3],
    )?
    else {
        return Ok(());
    };
    let Some(visible) = strip_quad.intersect(domain_quad) else {
        return Ok(());
    };
    let quads = instance_quads(visible, None, clip_holes);
    if !quads.is_empty() {
        strips.push(BandStrip { bounds, quads });
    }
    Ok(())
}

fn push_corner(
    corners: &mut Vec<PixelRect>,
    corner_edges: [f64; 4],
    ctx: &CornerContext<'_>,
) -> Result<(), DrawError> {
    let Some(corner_quad) = non_empty_rect(
        corner_edges[0],
        corner_edges[1],
        corner_edges[2],
        corner_edges[3],
    )?
    else {
        return Ok(());
    };
    let Some(visible) = corner_quad.intersect(ctx.domain_quad) else {
        return Ok(());
    };
    for quad in instance_quads(visible, ctx.inner_hole, ctx.clip_holes) {
        if !is_strictly_outside(ctx.outer_narrowed, quad)
            && ctx
                .inner_geometry
                .contains_rect_with_narrowed(ctx.inner_narrowed, quad)?
                != Containment::Enclosed
        {
            corners.push(quad);
        }
    }
    Ok(())
}

fn push_corner_boxes(
    corners: &mut Vec<PixelRect>,
    outer_box: [f64; 4],
    cuts: BandCuts,
    ctx: &CornerContext<'_>,
) -> Result<(), DrawError> {
    let boxes: &[[f64; 4]] = match (cuts.horizontal, cuts.vertical) {
        (Some(h), Some(v)) => &[
            [outer_box[0], outer_box[1], h.start, v.start],
            [h.end, outer_box[1], outer_box[2], v.start],
            [outer_box[0], v.end, h.start, outer_box[3]],
            [h.end, v.end, outer_box[2], outer_box[3]],
        ],
        (Some(h), None) => &[
            [outer_box[0], outer_box[1], h.start, outer_box[3]],
            [h.end, outer_box[1], outer_box[2], outer_box[3]],
        ],
        (None, Some(v)) => &[
            [outer_box[0], outer_box[1], outer_box[2], v.start],
            [outer_box[0], v.end, outer_box[2], outer_box[3]],
        ],
        (None, None) => &[],
    };
    for &box_edges in boxes {
        push_corner(corners, box_edges, ctx)?;
    }
    Ok(())
}

pub(super) fn split_axis_band(
    outer_record: AxisRrectRecord,
    inner_record: AxisRrectRecord,
    inner_geometry: &AxisRrectGeometry,
    domain_quad: PixelRect,
    inner_hole: Option<PixelRect>,
    clip_holes: &[PixelRect],
) -> Result<Option<SplitAxisBand>, DrawError> {
    let cuts = band_cuts(outer_record, inner_record)?;
    if cuts.horizontal.is_none() && cuts.vertical.is_none() {
        return Ok(None);
    }

    let outer = outer_record.bounds;
    let inner = inner_record.bounds;
    let outer_box = [
        f64::from(outer[0]).floor(),
        f64::from(outer[1]).floor(),
        f64::from(outer[2]).ceil(),
        f64::from(outer[3]).ceil(),
    ];
    let outer_narrowed = AxisRrectGeometry::from_record(outer_record);
    let inner_narrowed = AxisRrectGeometry::from_record(inner_record);
    let corner_ctx = CornerContext {
        domain_quad,
        inner_hole,
        clip_holes,
        outer_narrowed: &outer_narrowed,
        inner_geometry,
        inner_narrowed: &inner_narrowed,
    };
    let mut strips = Vec::with_capacity(4);
    let mut corners = Vec::with_capacity(4);

    if let Some(axis) = cuts.horizontal {
        push_strip(
            &mut strips,
            [axis.start_f32, outer[1], axis.end_f32, inner[1]],
            [
                axis.start,
                outer_box[1],
                axis.end,
                f64::from(inner[1]).ceil(),
            ],
            domain_quad,
            clip_holes,
        )?;
        push_strip(
            &mut strips,
            [axis.start_f32, inner[3], axis.end_f32, outer[3]],
            [
                axis.start,
                f64::from(inner[3]).floor(),
                axis.end,
                outer_box[3],
            ],
            domain_quad,
            clip_holes,
        )?;
    }

    if let Some(axis) = cuts.vertical {
        push_strip(
            &mut strips,
            [outer[0], axis.start_f32, inner[0], axis.end_f32],
            [
                outer_box[0],
                axis.start,
                f64::from(inner[0]).ceil(),
                axis.end,
            ],
            domain_quad,
            clip_holes,
        )?;
        push_strip(
            &mut strips,
            [inner[2], axis.start_f32, outer[2], axis.end_f32],
            [
                f64::from(inner[2]).floor(),
                axis.start,
                outer_box[2],
                axis.end,
            ],
            domain_quad,
            clip_holes,
        )?;
    }

    push_corner_boxes(&mut corners, outer_box, cuts, &corner_ctx)?;
    Ok(Some(SplitAxisBand { strips, corners }))
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn pack_split_axis_band_pieces(
        &mut self,
        op: &PrimitiveOp,
        shapes: BandShapes,
        split: &SplitAxisBand,
        clip: PackedClip,
        dependence: AxisPlacementDependence,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        if split.strips.is_empty() && split.corners.is_empty() {
            return Ok(());
        }
        let template = self.instance_template(op, clip)?;
        let mut strip_records = Vec::new();
        let mut strip_quads = Vec::new();
        let strip_needs = template.needs;
        for strip in &split.strips {
            let at = self.range().words.push(&strip.bounds)?;
            let shape = rect_shape_words_for(at, strip.bounds, &strip.quads)?;
            for &quad in &strip.quads {
                strip_records.push(InstanceRecord {
                    quad: narrow_to_f32(rect_edges(quad))?,
                    shape,
                    ..template.record
                });
                strip_quads.push(quad);
            }
        }
        let corner_shape = if split.corners.is_empty() {
            None
        } else {
            let outer_at = self
                .store_axis_rrect(shapes.outer_id, shapes.outer_record, shapes.outer_sharp)?
                .at;
            let inner_at = self
                .store_axis_rrect(shapes.inner_id, shapes.inner_record, shapes.inner_sharp)?
                .at;
            Some([ShapeKind::AxisBand.code(), outer_at, inner_at, 0])
        };
        let corner_needs = template
            .needs
            .and(PieceNeeds::feature(ShaderFeature::AxisRounded));
        if self.must_keep_op_together(op) {
            let mut records = strip_records;
            if let Some(corner_shape) = corner_shape {
                for &quad in &split.corners {
                    records.push(InstanceRecord {
                        quad: narrow_to_f32(rect_edges(quad))?,
                        shape: corner_shape,
                        ..template.record
                    });
                }
            }
            let drawn: DrawnQuads = strip_quads
                .into_iter()
                .chain(split.corners.iter().copied())
                .collect();
            if drawn.bounds().is_none() {
                return Ok(());
            }
            let needs = if corner_shape.is_some() {
                corner_needs
            } else {
                strip_needs
            };
            let piece =
                self.records_piece(drawn, None, template.image, records, needs, dependence)?;
            out.push(piece);
            return Ok(());
        }
        if !strip_records.is_empty() {
            let piece = self.records_piece(
                DrawnQuads::from_slice(&strip_quads),
                None,
                template.image.clone(),
                strip_records,
                strip_needs,
                dependence,
            )?;
            out.push(piece);
        }
        if let Some(corner_shape) = corner_shape
            && let Some(piece) = self.shape_piece(
                corner_shape,
                template.record,
                None,
                template.image,
                &split.corners,
                corner_needs,
            )?
        {
            out.push(piece.with_axis_placement(dependence));
        }
        Ok(())
    }
}
