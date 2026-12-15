// SPDX-License-Identifier: GPL-3.0-only
mod classify;

use super::radial_disk::RadialDiskPack;
use super::{
    AxisPackOutcome, AxisPieceDomain, AxisPlacementDependence, AxisRrectGeometry, AxisShape,
    Containment, PromotedAxisShape, SplitAxisSpec,
};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::Packing;
use crate::packing::geometry::quads_bounds_f32;
use crate::packing::leaves::OpPieceSink;
use crate::packing::needs::PieceNeeds;
use crate::packing::outlines::{ClipRegion, PackedClip, PlacementClipShape};
use lavashell_draw::{ClipStack, PixelRect, PrimitiveOp, ShapeId};
use lavashell_draw_shaders::records::AxisRrectRecord;

#[derive(Clone, Copy)]
struct SharpRectPromotion {
    store_id: Option<ShapeId>,
    clip_geometry: AxisRrectGeometry,
    clip_record: AxisRrectRecord,
    local_clip: PackedClip,
    rect_bounds: [f32; 4],
    quad: PixelRect,
    dependence: AxisPlacementDependence,
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn try_clipped_axis_shape_pieces(
        &mut self,
        op: &PrimitiveOp,
        shape: AxisShape,
        domain: AxisPieceDomain<'_>,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<AxisPackOutcome, GpuDrawError> {
        let Some(clip_stack) = op.clip() else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        if !domain.clip_holes.is_empty() || !self.clips_of(clip_stack).is_empty() {
            return Ok(AxisPackOutcome::Ineligible);
        }
        match shape {
            AxisShape::RoundedRect(shape_id) => {
                match self.try_promoted_sharp_rect(op, shape_id, Some(clip_stack), domain, out)? {
                    AxisPackOutcome::Ineligible => {
                        self.try_classified_clipped_rrect(op, shape_id, clip_stack, domain, out)
                    }
                    outcome => Ok(outcome),
                }
            }
            AxisShape::Band { outer, inner } => {
                match self.try_promoted_band(op, outer, inner, clip_stack, domain, out)? {
                    AxisPackOutcome::Ineligible => {
                        self.try_classified_clipped_band(op, outer, inner, clip_stack, domain, out)
                    }
                    outcome => Ok(outcome),
                }
            }
        }
    }

    fn pack_sharp_rect_promotion(
        &mut self,
        op: &PrimitiveOp,
        promotion: &SharpRectPromotion,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let box_clip = self.box_clip_with_bounds(promotion.local_clip, promotion.rect_bounds)?;
        let packed = self.store_axis_rrect_for(promotion.store_id, promotion.clip_record, false)?;
        self.pack_promoted_axis_rrect(
            op,
            PromotedAxisShape {
                packed,
                geometry: promotion.clip_geometry,
                record: promotion.clip_record,
            },
            box_clip,
            promotion.quad,
            promotion.dependence,
            out,
        )
    }

    fn pack_promoted_axis_rrect(
        &mut self,
        op: &PrimitiveOp,
        promoted: PromotedAxisShape,
        clip: PackedClip,
        quad: PixelRect,
        dependence: AxisPlacementDependence,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        if self.try_radial_disk_pieces(op, promoted, &[quad], clip, dependence, out)?
            == RadialDiskPack::Packed
        {
            return Ok(());
        }
        self.with_split_axis_quads(
            &promoted.geometry,
            promoted.record,
            &[quad],
            |packing, split| {
                let clip = match quads_bounds_f32(split.interior.iter().chain(&split.rim).copied())?
                {
                    Some(bounds) => clip.without_redundant_box_clip(bounds),
                    None => clip,
                };
                packing.pack_split_axis_pieces(
                    op,
                    SplitAxisSpec {
                        packed: promoted.packed,
                        record: promoted.record,
                        clip,
                        dependence,
                    },
                    split,
                    out,
                )
            },
        )
    }

    fn try_placement_clipped_sharp_rect(
        &mut self,
        op: &PrimitiveOp,
        rect_record: AxisRrectRecord,
        domain: AxisPieceDomain<'_>,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<AxisPackOutcome, GpuDrawError> {
        let Some(clips) = self.placement_local_axis_clips(op.placement()) else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let clips: Vec<_> = clips.collect();
        let store_by_id = op.placement().offset() == [0, 0];
        for (clip_id, local_clip) in clips {
            let Some((clip_record, false)) = local_clip.record()? else {
                continue;
            };
            let promoted_region = ClipRegion::axis_rrect(domain.quad, local_clip);
            if self.placement_clip_shape_within(op.placement(), promoted_region)?
                != PlacementClipShape::BoxOnly
            {
                continue;
            }
            let local_packed_clip = if op.clip().is_some() {
                self.clip_within(op.clip(), promoted_region)?
            } else {
                domain.clip
            };
            if local_packed_clip.needs != PieceNeeds::default() {
                continue;
            }
            let before = out.len();
            self.pack_sharp_rect_promotion(
                op,
                &SharpRectPromotion {
                    store_id: store_by_id.then_some(clip_id),
                    clip_geometry: local_clip,
                    clip_record,
                    local_clip: local_packed_clip,
                    rect_bounds: rect_record.bounds,
                    quad: domain.quad,
                    dependence: AxisPlacementDependence::PromotedPlacementClip(promoted_region),
                },
                out,
            )?;
            if out.len() > before {
                return Ok(AxisPackOutcome::Packed);
            }
        }
        Ok(AxisPackOutcome::Ineligible)
    }

    pub(super) fn try_promoted_sharp_rect(
        &mut self,
        op: &PrimitiveOp,
        shape_id: ShapeId,
        clip_stack: Option<ClipStack>,
        domain: AxisPieceDomain<'_>,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<AxisPackOutcome, GpuDrawError> {
        let shape = self.shape(shape_id)?;
        if !shape.equals_its_bounds() {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let Some(rect_geometry) = AxisRrectGeometry::of(&shape) else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let Some((rect_record, true)) = rect_geometry.record()? else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        if let Some(clip_stack) = clip_stack {
            for clip_id in clip_stack.shape_ids() {
                let clip_shape = self.shape(clip_id)?;
                let Some(clip_geometry) = AxisRrectGeometry::of(&clip_shape) else {
                    continue;
                };
                let region = ClipRegion::axis_rrect(domain.quad, clip_geometry);
                let promoted_clip = self.clip_within(Some(clip_stack), region)?;
                if promoted_clip.needs != PieceNeeds::default() {
                    continue;
                }
                if rect_geometry.contains_strict(&clip_geometry)? == Containment::Enclosed {
                    return self.try_axis_rounded_rect_pieces(
                        op,
                        clip_id,
                        AxisPieceDomain {
                            clip: promoted_clip,
                            ..domain
                        },
                        out,
                    );
                }
                let Some((clip_record, false)) = clip_geometry.record()? else {
                    continue;
                };
                if self.placement_clip_shape_within(op.placement(), region)?
                    != PlacementClipShape::BoxOnly
                {
                    continue;
                }
                let before = out.len();
                self.pack_sharp_rect_promotion(
                    op,
                    &SharpRectPromotion {
                        store_id: Some(clip_id),
                        clip_geometry,
                        clip_record,
                        local_clip: promoted_clip,
                        rect_bounds: rect_record.bounds,
                        quad: domain.quad,
                        dependence: AxisPlacementDependence::RequiresBoxPlacementClip(region),
                    },
                    out,
                )?;
                if out.len() > before {
                    return Ok(AxisPackOutcome::Packed);
                }
            }
        }
        self.try_placement_clipped_sharp_rect(op, rect_record, domain, out)
    }

    fn try_promoted_band(
        &mut self,
        op: &PrimitiveOp,
        outer_id: ShapeId,
        inner_id: ShapeId,
        clip_stack: ClipStack,
        domain: AxisPieceDomain<'_>,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<AxisPackOutcome, GpuDrawError> {
        let outer = self.shape(outer_id)?;
        let inner = self.shape(inner_id)?;
        let (Some(outer_geometry), Some(inner_geometry)) =
            (AxisRrectGeometry::of(&outer), AxisRrectGeometry::of(&inner))
        else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        for clip_id in clip_stack.shape_ids() {
            let clip_shape = self.shape(clip_id)?;
            let Some(clip_geometry) = AxisRrectGeometry::of(&clip_shape) else {
                continue;
            };
            if outer_geometry.contains_strict(&clip_geometry)? != Containment::Enclosed
                || clip_geometry.contains_strict(&inner_geometry)? != Containment::Enclosed
            {
                continue;
            }
            let promoted_clip = self.clip_within(
                Some(clip_stack),
                ClipRegion::axis_rrect(domain.quad, clip_geometry),
            )?;
            if promoted_clip.needs == PieceNeeds::default() {
                return self.try_axis_band_pieces(
                    op,
                    clip_id,
                    inner_id,
                    AxisPieceDomain {
                        clip: promoted_clip,
                        ..domain
                    },
                    out,
                );
            }
        }
        Ok(AxisPackOutcome::Ineligible)
    }
}
