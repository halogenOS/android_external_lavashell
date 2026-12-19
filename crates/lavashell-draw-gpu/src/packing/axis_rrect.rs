// SPDX-License-Identifier: GPL-3.0-only
mod band_split;
mod bands;
mod clipped;
mod geometry;
mod radial_disk;
mod split;

pub(crate) use geometry::AxisRrectGeometry;
pub(in crate::packing) use geometry::{AxisShape, Containment, PrecomputedNarrowed};
pub(super) use split::SplitAxisQuads;

use super::Packing;
use super::drawn_quads::DrawnQuads;
use super::geometry::{covered_hole, instance_quads};
use super::leaves::OpPieceSink;
use super::needs::PieceNeeds;
use super::outlines::{ClipRegion, PackedClip, PlacementClipShape, rect_shape_words_for};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::word_space::{narrow_to_f32, rect_edges};
use lavashell_draw::{DrawError, PixelRect, Placement, PrimitiveOp, PrimitivePaint, ShapeId};
use lavashell_draw_shaders::records::{AxisRrectRecord, InstanceRecord, Words};
use lavashell_draw_shaders::shader_codes::{ShaderCode, ShapeKind};
use lavashell_draw_shaders::{Coverage, ShaderFeature};
use radial_disk::RadialDiskPack;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum AxisPlacementDependence {
    #[default]
    None,
    RequiresBoxPlacementClip(ClipRegion),
    BlockedByCurvedPlacementClip(ClipRegion),
    PromotedPlacementClip(ClipRegion),
}

#[derive(Clone, Copy)]
pub(super) struct PromotedAxisShape {
    pub(super) packed: PackedAxisRrect,
    pub(super) geometry: AxisRrectGeometry,
    pub(super) record: AxisRrectRecord,
}

pub(super) enum AxisPackOutcome {
    Packed,
    BlockedByCurvedClips(ClipRegion),
    Ineligible,
}

#[derive(Clone, Copy)]
pub(super) struct AxisPieceDomain<'clip> {
    pub(super) quad: PixelRect,
    pub(super) clip: PackedClip,
    pub(super) clip_holes: &'clip [PixelRect],
}

#[derive(Clone, Copy)]
pub(super) struct SplitAxisSpec {
    pub(super) packed: PackedAxisRrect,
    pub(super) record: AxisRrectRecord,
    pub(super) clip: PackedClip,
    pub(super) dependence: AxisPlacementDependence,
}

#[derive(Clone, Copy)]
pub(super) struct AxisPieceSpec {
    pub(super) shape: Words,
    pub(super) clip: PackedClip,
    pub(super) shape_needs: PieceNeeds,
    pub(super) axis_placement: AxisPlacementDependence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PackedAxisRrect {
    pub(super) at: u32,
    pub(super) is_sharp: bool,
}

fn split_axis_quads_into(
    geometry: &AxisRrectGeometry,
    record: AxisRrectRecord,
    quads: &[PixelRect],
    out: &mut SplitAxisQuads,
) -> Result<(), DrawError> {
    let narrowed = AxisRrectGeometry::from_record(record);
    split::split_axis_quads_into(geometry, &narrowed, quads, out)
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn with_split_axis_quads<T>(
        &mut self,
        geometry: &AxisRrectGeometry,
        record: AxisRrectRecord,
        quads: &[PixelRect],
        use_split: impl FnOnce(&mut Self, &SplitAxisQuads) -> Result<T, GpuDrawError>,
    ) -> Result<T, GpuDrawError> {
        let mut split = std::mem::take(&mut self.data.axis_quad_split_scratch);
        let result = split_axis_quads_into(geometry, record, quads, &mut split)
            .map_err(GpuDrawError::from)
            .and_then(|()| use_split(self, &split));
        self.data.axis_quad_split_scratch = split;
        result
    }
    pub(super) fn placement_local_axis_clips(
        &self,
        placement: Placement,
    ) -> Option<impl Iterator<Item = (ShapeId, AxisRrectGeometry)> + '_> {
        let clip = placement.clip()?;
        if !self.shapes.outline_clips(clip).is_empty() {
            return None;
        }
        let neg_offset = placement.offset().map(|coord| -f64::from(coord));
        Some(clip.shape_ids().filter_map(move |id| {
            let local = AxisRrectGeometry::of(self.shapes.shape(id)?)?.translated(neg_offset)?;
            Some((id, local))
        }))
    }

    pub(super) fn store_axis_rrect(
        &mut self,
        id: ShapeId,
        record: AxisRrectRecord,
        is_sharp: bool,
    ) -> Result<PackedAxisRrect, GpuDrawError> {
        if let Some(&packed) = self.range_ref().axis_rrect_at.get(&id) {
            self.range().mark_reused_geometry_record();
            return Ok(packed);
        }
        let at = self.range().words.push(&record)?;
        let packed = PackedAxisRrect { at, is_sharp };
        self.range().axis_rrect_at.extend([(id, packed)]);
        Ok(packed)
    }

    pub(super) fn store_axis_rrect_for(
        &mut self,
        id: Option<ShapeId>,
        record: AxisRrectRecord,
        is_sharp: bool,
    ) -> Result<PackedAxisRrect, GpuDrawError> {
        match id {
            Some(id) => self.store_axis_rrect(id, record, is_sharp),
            None => Ok(PackedAxisRrect {
                at: self.range().words.push(&record)?,
                is_sharp,
            }),
        }
    }

    pub(super) fn try_axis_shape_pieces(
        &mut self,
        op: &PrimitiveOp,
        shape: AxisShape,
        domain: AxisPieceDomain<'_>,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<AxisPackOutcome, GpuDrawError> {
        if domain.clip.needs != PieceNeeds::default() {
            return self.try_clipped_axis_shape_pieces(op, shape, domain, out);
        }
        match shape {
            AxisShape::RoundedRect(shape_id) => {
                self.try_axis_rounded_rect_pieces(op, shape_id, domain, out)
            }
            AxisShape::Band { outer, inner } => {
                self.try_axis_band_pieces(op, outer, inner, domain, out)
            }
        }
    }

    fn try_axis_rounded_rect_pieces(
        &mut self,
        op: &PrimitiveOp,
        shape_id: ShapeId,
        domain: AxisPieceDomain<'_>,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<AxisPackOutcome, GpuDrawError> {
        let shape = self.shape(shape_id)?;
        let Some(geometry) = AxisRrectGeometry::of(&shape) else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let Some((record, is_sharp)) = geometry.record()? else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        let region = ClipRegion::axis_rrect(domain.quad, geometry);
        if is_sharp {
            let dependence = if domain.clip_holes.is_empty() {
                match self.placement_clip_shape_within(op.placement(), region)? {
                    PlacementClipShape::BoxOnly => {
                        AxisPlacementDependence::RequiresBoxPlacementClip(region)
                    }
                    PlacementClipShape::Curved => {
                        if matches!(
                            self.try_promoted_sharp_rect(op, shape_id, None, domain, out)?,
                            AxisPackOutcome::Packed
                        ) {
                            return Ok(AxisPackOutcome::Packed);
                        }
                        AxisPlacementDependence::BlockedByCurvedPlacementClip(region)
                    }
                }
            } else {
                AxisPlacementDependence::None
            };
            let packed = self.store_axis_rrect(shape_id, record, true)?;
            let quads = instance_quads(domain.quad, None, domain.clip_holes);
            if quads.is_empty() {
                return Ok(AxisPackOutcome::Packed);
            }
            let shape = rect_shape_words_for(packed.at, record.bounds, &quads)?;
            self.pack_axis_quads(
                op,
                &quads,
                AxisPieceSpec {
                    shape,
                    clip: domain.clip,
                    shape_needs: PieceNeeds::default(),
                    axis_placement: dependence,
                },
                out,
            )?;
            return Ok(AxisPackOutcome::Packed);
        }
        if self.placement_clip_shape_within(op.placement(), region)? != PlacementClipShape::BoxOnly
        {
            return Ok(AxisPackOutcome::BlockedByCurvedClips(region));
        }
        let packed = self.store_axis_rrect(shape_id, record, false)?;
        let quads = instance_quads(domain.quad, None, domain.clip_holes);
        if quads.is_empty() {
            return Ok(AxisPackOutcome::Packed);
        }
        let clip = domain.clip.without_redundant_box_clip(record.bounds);
        let dependence = AxisPlacementDependence::RequiresBoxPlacementClip(region);
        let promoted = PromotedAxisShape {
            packed,
            geometry,
            record,
        };
        if self.try_radial_disk_pieces(op, promoted, &quads, clip, dependence, out)?
            == RadialDiskPack::Packed
        {
            return Ok(AxisPackOutcome::Packed);
        }
        self.with_split_axis_quads(&geometry, record, &quads, |packing, split| {
            packing.pack_split_axis_pieces(
                op,
                SplitAxisSpec {
                    packed,
                    record,
                    clip,
                    dependence,
                },
                split,
                out,
            )
        })?;
        Ok(AxisPackOutcome::Packed)
    }

    pub(super) fn must_keep_op_together(&self, op: &PrimitiveOp) -> bool {
        matches!(op.paint(), PrimitivePaint::Program(_))
            || self
                .dual_source
                .route(op.blend(), Coverage::Shared)
                .reads_destination()
    }

    pub(super) fn pack_split_axis_pieces(
        &mut self,
        op: &PrimitiveOp,
        spec: SplitAxisSpec,
        split: &SplitAxisQuads,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let SplitAxisSpec {
            packed,
            record,
            clip,
            dependence,
        } = spec;
        if split.interior.is_empty() && split.rim.is_empty() {
            return Ok(());
        }
        let template = self.instance_template(op, clip)?;
        let rect_shape = (!split.interior.is_empty())
            .then(|| rect_shape_words_for(packed.at, record.bounds, &split.interior))
            .transpose()?;
        let rect_needs = template.needs;
        let rim_shape = [ShapeKind::AxisRoundedRect.code(), packed.at, 0, 0];
        let rim_needs = template
            .needs
            .and(PieceNeeds::feature(ShaderFeature::AxisRounded));
        if self.must_keep_op_together(op) {
            let all_quads: DrawnQuads =
                (split.interior.iter().chain(&split.rim).copied()).collect();
            let mut records = Vec::with_capacity(split.interior.len() + split.rim.len());
            if let Some(rect_shape) = rect_shape {
                for &quad in &split.interior {
                    records.push(InstanceRecord {
                        quad: narrow_to_f32(rect_edges(quad))?,
                        shape: rect_shape,
                        ..template.record
                    });
                }
            }
            for &quad in &split.rim {
                records.push(InstanceRecord {
                    quad: narrow_to_f32(rect_edges(quad))?,
                    shape: rim_shape,
                    ..template.record
                });
            }
            let needs = if split.rim.is_empty() {
                rect_needs
            } else {
                rim_needs
            };
            let piece =
                self.records_piece(all_quads, None, template.image, records, needs, dependence)?;
            out.push(piece);
            return Ok(());
        }
        if let Some(rect_shape) = rect_shape
            && let Some(piece) = self.shape_piece(
                rect_shape,
                template.record,
                None,
                template.image.clone(),
                &split.interior,
                rect_needs,
            )?
        {
            out.push(piece.with_axis_placement(dependence));
        }
        if let Some(piece) = self.shape_piece(
            rim_shape,
            template.record,
            None,
            template.image,
            &split.rim,
            rim_needs,
        )? {
            out.push(piece.with_axis_placement(dependence));
        }
        Ok(())
    }

    fn try_axis_band_pieces(
        &mut self,
        op: &PrimitiveOp,
        outer_id: ShapeId,
        inner_id: ShapeId,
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
        if !outer_geometry.contains(&inner_geometry) {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let (Some((outer_record, outer_sharp)), Some((inner_record, inner_sharp))) =
            (outer_geometry.record()?, inner_geometry.record()?)
        else {
            return Ok(AxisPackOutcome::Ineligible);
        };
        if !AxisRrectGeometry::from_record(outer_record)
            .contains(&AxisRrectGeometry::from_record(inner_record))
        {
            return Ok(AxisPackOutcome::Ineligible);
        }
        let region = ClipRegion::axis_rrect(domain.quad, outer_geometry);
        if self.placement_clip_shape_within(op.placement(), region)? != PlacementClipShape::BoxOnly
        {
            return Ok(AxisPackOutcome::BlockedByCurvedClips(region));
        }
        let clip = domain.clip.without_redundant_box_clip(outer_record.bounds);
        let dependence = AxisPlacementDependence::RequiresBoxPlacementClip(region);
        let inner_hole = covered_hole(&inner);
        if let Some(split) = band_split::split_axis_band(
            outer_record,
            inner_record,
            &inner_geometry,
            domain.quad,
            inner_hole,
            domain.clip_holes,
        )? {
            self.pack_split_axis_band_pieces(
                op,
                band_split::BandShapes {
                    outer_id,
                    outer_record,
                    outer_sharp,
                    inner_id,
                    inner_record,
                    inner_sharp,
                },
                &split,
                clip,
                dependence,
                out,
            )?;
            return Ok(AxisPackOutcome::Packed);
        }
        let outer_at = self
            .store_axis_rrect(outer_id, outer_record, outer_sharp)?
            .at;
        let inner_at = self
            .store_axis_rrect(inner_id, inner_record, inner_sharp)?
            .at;
        self.pack_axis_piece(
            op,
            inner_hole,
            AxisPieceDomain { clip, ..domain },
            AxisPieceSpec {
                shape: [ShapeKind::AxisBand.code(), outer_at, inner_at, 0],
                clip,
                shape_needs: PieceNeeds::feature(ShaderFeature::AxisRounded),
                axis_placement: dependence,
            },
            out,
        )?;
        Ok(AxisPackOutcome::Packed)
    }

    pub(super) fn pack_axis_quads(
        &mut self,
        op: &PrimitiveOp,
        quads: &[PixelRect],
        spec: AxisPieceSpec,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let template = self.instance_template(op, spec.clip)?;
        if let Some(piece) = self.shape_piece(
            spec.shape,
            template.record,
            None,
            template.image,
            quads,
            template.needs.and(spec.shape_needs),
        )? {
            out.push(piece.with_axis_placement(spec.axis_placement));
        }
        Ok(())
    }

    fn pack_axis_piece(
        &mut self,
        op: &PrimitiveOp,
        shape_hole: Option<PixelRect>,
        domain: AxisPieceDomain<'_>,
        spec: AxisPieceSpec,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let quads = instance_quads(domain.quad, shape_hole, domain.clip_holes);
        if quads.is_empty() {
            return Ok(());
        }
        self.pack_axis_quads(op, &quads, spec, out)
    }
}

#[cfg(test)]
mod tests;
