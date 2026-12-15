// SPDX-License-Identifier: GPL-3.0-only
use super::super::{
    AxisPackOutcome, AxisPieceDomain, AxisPlacementDependence, AxisRrectGeometry, Containment,
    PackedAxisRrect, split,
};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::Packing;
use crate::packing::geometry::{InstanceTemplate, covered_hole, instance_quads, record_with_clip};
use crate::packing::leaves::OpPieceSink;
use crate::packing::needs::PieceNeeds;
use crate::packing::outlines::{ClipRegion, PackedClip, PlacementClipShape, rect_shape_words_for};
use lavashell_draw::{ClipStack, DrawError, PixelRect, PrimitiveOp, ShapeId};
use lavashell_draw_shaders::ShaderFeature;
use lavashell_draw_shaders::records::{AxisRrectRecord, Words};
use lavashell_draw_shaders::shader_codes::{ShaderCode, ShapeKind};

#[derive(Clone, Copy)]
struct ClippedQuadSpec {
    shape: Words,
    clip: PackedClip,
    quad: PixelRect,
    needs: PieceNeeds,
    dependence: AxisPlacementDependence,
}

#[derive(Clone, Copy)]
struct ClippedRrectContext<'ctx, Sampling> {
    op: &'ctx PrimitiveOp,
    shape_id: ShapeId,
    shape_geo: AxisRrectGeometry,
    shape_packed: PackedAxisRrect,
    shape_record: AxisRrectRecord,
    is_sharp: bool,
    clip_stack: ClipStack,
    curved_clips: &'ctx [CurvedAxisClip],
    template: &'ctx InstanceTemplate<Sampling>,
}

#[derive(Clone, Copy)]
struct CurvedAxisClip {
    id: ShapeId,
    geometry: AxisRrectGeometry,
    narrowed: AxisRrectGeometry,
    record: AxisRrectRecord,
}

fn subdivide_against_clips(
    mut quads: Vec<PixelRect>,
    clips: &[CurvedAxisClip],
) -> Result<Vec<PixelRect>, DrawError> {
    let mut split_scratch = split::SplitAxisQuads::default();
    for clip in clips {
        if quads.is_empty() {
            break;
        }
        let mut next = Vec::with_capacity(quads.len());
        for quad in quads {
            if split::is_outside_both(&clip.geometry, &clip.narrowed, quad) {
                continue;
            }
            if clip
                .geometry
                .contains_rect_with_narrowed(&clip.narrowed, quad)?
                == Containment::Enclosed
            {
                next.push(quad);
                continue;
            }
            split::split_axis_quads_into(
                &clip.geometry,
                &clip.narrowed,
                &[quad],
                &mut split_scratch,
            )?;
            next.extend_from_slice(&split_scratch.interior);
            next.extend_from_slice(&split_scratch.rim);
        }
        quads = next;
    }
    Ok(quads)
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    fn collect_curved_axis_clips(
        &mut self,
        clip_stack: ClipStack,
    ) -> Result<Vec<CurvedAxisClip>, GpuDrawError> {
        let mut clips = Vec::new();
        for clip_id in clip_stack.shape_ids() {
            let clip_shape = self.shape(clip_id)?;
            let Some(geometry) = AxisRrectGeometry::of(&clip_shape) else {
                continue;
            };
            let Some((record, is_sharp)) = geometry.record()? else {
                continue;
            };
            if !is_sharp {
                clips.push(CurvedAxisClip {
                    id: clip_id,
                    geometry,
                    narrowed: AxisRrectGeometry::from_record(record),
                    record,
                });
            }
        }
        Ok(clips)
    }

    pub(super) fn try_classified_clipped_rrect(
        &mut self,
        op: &PrimitiveOp,
        shape_id: ShapeId,
        clip_stack: ClipStack,
        domain: AxisPieceDomain<'_>,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<AxisPackOutcome, GpuDrawError> {
        if self.must_keep_op_together(op) {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let shape = self.shape(shape_id)?;
        let Some(shape_geo) = AxisRrectGeometry::of(&shape) else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let Some((shape_record, is_sharp)) = shape_geo.record()? else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let curved_clips = self.collect_curved_axis_clips(clip_stack)?;
        if curved_clips.is_empty() && is_sharp {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let shape_narrowed = AxisRrectGeometry::from_record(shape_record);
        let shape_split = split::split_axis_quads(&shape_geo, &shape_narrowed, &[domain.quad])?;
        let mut interior_quads = subdivide_against_clips(shape_split.interior, &curved_clips)?;
        let mut rim_quads = Vec::new();
        for quad in subdivide_against_clips(shape_split.rim, &curved_clips)? {
            if split::is_outside_both(&shape_geo, &shape_narrowed, quad) {
                continue;
            }
            if shape_geo.contains_rect_with_narrowed(&shape_narrowed, quad)?
                == Containment::Enclosed
            {
                interior_quads.push(quad);
            } else {
                rim_quads.push(quad);
            }
        }
        if interior_quads.is_empty() && rim_quads.is_empty() {
            return Ok(AxisPackOutcome::Packed);
        }
        let shape_packed = self.store_axis_rrect(shape_id, shape_record, is_sharp)?;
        let template = self.instance_template(op, domain.clip)?;
        let ctx = ClippedRrectContext {
            op,
            shape_id,
            shape_geo,
            shape_packed,
            shape_record,
            is_sharp,
            clip_stack,
            curved_clips: &curved_clips,
            template: &template,
        };
        let mut unclipped_interior = Vec::new();
        let mut deferred = Vec::new();
        let mut deferred_sink = OpPieceSink::from_vec(&mut deferred);
        for quad in interior_quads {
            self.classify_clipped_interior_quad(
                &ctx,
                quad,
                &mut unclipped_interior,
                &mut deferred_sink,
            )?;
        }
        if !unclipped_interior.is_empty() {
            let shape =
                rect_shape_words_for(shape_packed.at, shape_record.bounds, &unclipped_interior)?;
            if let Some(piece) = self.shape_piece(
                shape,
                record_with_clip(template.record, PackedClip::default()),
                None,
                template.image.clone(),
                &unclipped_interior,
                template.paint_needs,
            )? {
                out.push(piece);
            }
        }
        out.extend(deferred);
        for quad in rim_quads {
            self.classify_clipped_rim_quad(&ctx, quad, out)?;
        }
        Ok(AxisPackOutcome::Packed)
    }

    fn push_clipped_quad(
        &mut self,
        template: &InstanceTemplate<Sampling>,
        spec: ClippedQuadSpec,
        pieces: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        if let Some(piece) = self.shape_piece(
            spec.shape,
            record_with_clip(template.record, spec.clip),
            None,
            template.image.clone(),
            &[spec.quad],
            spec.needs,
        )? {
            pieces.push(piece.with_axis_placement(spec.dependence));
        }
        Ok(())
    }

    fn classify_clipped_interior_quad(
        &mut self,
        ctx: &ClippedRrectContext<'_, Sampling>,
        quad: PixelRect,
        unclipped_interior: &mut Vec<PixelRect>,
        pieces: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let paint = ctx.template.paint_needs;
        let q_clip = self.clip_within(Some(ctx.clip_stack), ClipRegion::rect(quad))?;
        if q_clip.needs == PieceNeeds::default() {
            if q_clip == PackedClip::default() {
                unclipped_interior.push(quad);
            } else {
                let shape =
                    rect_shape_words_for(ctx.shape_packed.at, ctx.shape_record.bounds, &[quad])?;
                self.push_clipped_quad(
                    ctx.template,
                    ClippedQuadSpec {
                        shape,
                        clip: q_clip,
                        quad,
                        needs: paint,
                        dependence: AxisPlacementDependence::None,
                    },
                    pieces,
                )?;
            }
            return Ok(());
        }
        let mut dependence = AxisPlacementDependence::None;
        for clip in ctx.curved_clips {
            let region = ClipRegion::axis_rrect(quad, clip.geometry);
            let residual = self.clip_within(Some(ctx.clip_stack), region)?;
            if residual.needs == PieceNeeds::default() {
                if self.placement_clip_shape_within(ctx.op.placement(), region)?
                    == PlacementClipShape::BoxOnly
                {
                    let packed_clip = self.store_axis_rrect(clip.id, clip.record, false)?;
                    return self.push_clipped_quad(
                        ctx.template,
                        ClippedQuadSpec {
                            shape: [ShapeKind::AxisRoundedRect.code(), packed_clip.at, 0, 0],
                            clip: residual.without_redundant_box_clip(clip.record.bounds),
                            quad,
                            needs: paint.and(PieceNeeds::feature(ShaderFeature::AxisRounded)),
                            dependence: AxisPlacementDependence::RequiresBoxPlacementClip(region),
                        },
                        pieces,
                    );
                }
                dependence = AxisPlacementDependence::BlockedByCurvedPlacementClip(region);
                break;
            }
        }
        let shape = rect_shape_words_for(ctx.shape_packed.at, ctx.shape_record.bounds, &[quad])?;
        self.push_clipped_quad(
            ctx.template,
            ClippedQuadSpec {
                shape,
                clip: q_clip,
                quad,
                needs: q_clip.needs.and(paint),
                dependence,
            },
            pieces,
        )
    }

    fn classify_clipped_rim_quad(
        &mut self,
        ctx: &ClippedRrectContext<'_, Sampling>,
        quad: PixelRect,
        pieces: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let paint = ctx.template.paint_needs;
        let region = ClipRegion::axis_rrect(quad, ctx.shape_geo);
        let q_clip = self.clip_within(Some(ctx.clip_stack), region)?;
        let spec = if ctx.is_sharp {
            let clip = if q_clip.needs == PieceNeeds::default() {
                q_clip.without_redundant_box_clip(ctx.shape_record.bounds)
            } else {
                q_clip
            };
            let shape =
                rect_shape_words_for(ctx.shape_packed.at, ctx.shape_record.bounds, &[quad])?;
            ClippedQuadSpec {
                shape,
                clip,
                quad,
                needs: clip.needs.and(paint),
                dependence: AxisPlacementDependence::None,
            }
        } else if q_clip.needs == PieceNeeds::default()
            && self.placement_clip_shape_within(ctx.op.placement(), region)?
                == PlacementClipShape::BoxOnly
        {
            ClippedQuadSpec {
                shape: [ShapeKind::AxisRoundedRect.code(), ctx.shape_packed.at, 0, 0],
                clip: q_clip.without_redundant_box_clip(ctx.shape_record.bounds),
                quad,
                needs: paint.and(PieceNeeds::feature(ShaderFeature::AxisRounded)),
                dependence: AxisPlacementDependence::RequiresBoxPlacementClip(region),
            }
        } else {
            let outline = self.outline(ctx.shape_id)?;
            let dependence = if q_clip.needs == PieceNeeds::default() {
                AxisPlacementDependence::BlockedByCurvedPlacementClip(region)
            } else {
                AxisPlacementDependence::None
            };
            ClippedQuadSpec {
                shape: outline.filled_within(&[quad])?,
                clip: q_clip,
                quad,
                needs: q_clip.needs.and(paint).and(outline.fill_needs()),
                dependence,
            }
        };
        self.push_clipped_quad(ctx.template, spec, pieces)
    }

    pub(super) fn try_classified_clipped_band(
        &mut self,
        op: &PrimitiveOp,
        outer_id: ShapeId,
        inner_id: ShapeId,
        clip_stack: ClipStack,
        domain: AxisPieceDomain<'_>,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<AxisPackOutcome, GpuDrawError> {
        if self.must_keep_op_together(op) {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let outer = self.shape(outer_id)?;
        let inner = self.shape(inner_id)?;
        let (Some(outer_geo), Some(inner_geo)) =
            (AxisRrectGeometry::of(&outer), AxisRrectGeometry::of(&inner))
        else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        if !outer_geo.contains(&inner_geo) {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let (Some((outer_record, outer_sharp)), Some((inner_record, inner_sharp))) =
            (outer_geo.record()?, inner_geo.record()?)
        else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let outer_narrowed = AxisRrectGeometry::from_record(outer_record);
        if !outer_narrowed.contains(&AxisRrectGeometry::from_record(inner_record)) {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let curved_clips = self.collect_curved_axis_clips(clip_stack)?;
        if curved_clips.is_empty() {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let base_quads = instance_quads(domain.quad, covered_hole(&inner), domain.clip_holes);
        if base_quads.is_empty() {
            return Ok(AxisPackOutcome::Packed);
        }
        let quads: Vec<PixelRect> = subdivide_against_clips(base_quads.to_vec(), &curved_clips)?
            .into_iter()
            .filter(|&quad| !split::is_outside_both(&outer_geo, &outer_narrowed, quad))
            .collect();
        if quads.is_empty() {
            return Ok(AxisPackOutcome::Packed);
        }
        let outer_at = self
            .store_axis_rrect(outer_id, outer_record, outer_sharp)?
            .at;
        let inner_at = self
            .store_axis_rrect(inner_id, inner_record, inner_sharp)?
            .at;
        let template = self.instance_template(op, domain.clip)?;
        let paint = template.paint_needs;
        for quad in quads {
            let region = ClipRegion::axis_rrect(quad, outer_geo);
            let q_clip = self.clip_within(Some(clip_stack), region)?;
            let spec = if q_clip.needs == PieceNeeds::default()
                && self.placement_clip_shape_within(op.placement(), region)?
                    == PlacementClipShape::BoxOnly
            {
                ClippedQuadSpec {
                    shape: [ShapeKind::AxisBand.code(), outer_at, inner_at, 0],
                    clip: q_clip.without_redundant_box_clip(outer_record.bounds),
                    quad,
                    needs: paint.and(PieceNeeds::feature(ShaderFeature::AxisRounded)),
                    dependence: AxisPlacementDependence::RequiresBoxPlacementClip(region),
                }
            } else {
                let outer_outline = self.outline(outer_id)?.at;
                let inner_outline = self.outline(inner_id)?.at;
                let dependence = if q_clip.needs == PieceNeeds::default() {
                    AxisPlacementDependence::BlockedByCurvedPlacementClip(region)
                } else {
                    AxisPlacementDependence::None
                };
                ClippedQuadSpec {
                    shape: [ShapeKind::Band.code(), outer_outline, inner_outline, 0],
                    clip: q_clip,
                    quad,
                    needs: q_clip
                        .needs
                        .and(paint)
                        .and(PieceNeeds::regions(ShaderFeature::Edges, 2)),
                    dependence,
                }
            };
            self.push_clipped_quad(&template, spec, out)?;
        }
        Ok(AxisPackOutcome::Packed)
    }
}
