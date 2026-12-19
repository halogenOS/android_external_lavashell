// SPDX-License-Identifier: GPL-3.0-only
mod batch_emit;
mod clustered;
mod fallback;
mod overwrite;
mod paint;
mod quads;

use super::axis_rrect::{
    AxisPackOutcome, AxisPieceDomain, AxisPlacementDependence, AxisRrectGeometry, AxisShape,
};
use super::drawn_quads::DrawnQuads;
use super::layers::BackdropFold;
use super::leaves::{LeafClipInterior, LeafPiecesCursor, OpPieceSink, OpPieces};
use super::needs::PieceNeeds;
use super::outlines::{ClipRegion, PackedClip};
use super::runs::{PieceSource, PlacedDrawn, RunPiece};
use super::{Packing, RangeId, instance_count, premultiplied_in};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::AtlasPage;
use crate::steps::{ImageTexture, PassClear, PassStart, Step};
use crate::word_space::{narrow_to_f32, rect_edges};
use batch_emit::BatchEmitContext;
pub(super) use clustered::ClusteredPassPieces;
use clustered::{BatchSink, PassPieceCollector};
use fallback::FallbackRrectSpec;
use lavashell_draw::{
    ClipStack, ExecutionPlan, GeometryPass, PixelRect, Placement, PrimitiveOp, PrimitivePaint,
    PrimitiveShape, ShapeArena, ShapeId, TargetStart, TimingLabel,
};
use lavashell_draw_shaders::records::{InstanceRecord, Words};
use lavashell_draw_shaders::shader_codes::{ShaderCode, ShapeKind};
use lavashell_draw_shaders::{Coverage, ShaderFeature};
pub(in crate::packing) use overwrite::ramp_piece_blend;
pub(super) use paint::{InstanceTemplate, PackedPaint};
pub(super) use quads::{
    EdgeQuads, INSET_OF_THE_ARC_MIDPOINT_PER_RADIUS, covered_hole, edge_quads, instance_quads,
    quads_bounds, quads_bounds_f32, rect_area,
};
use std::ops::Range;

#[derive(Clone, Copy)]
struct PlacedOp<'op> {
    op: &'op PrimitiveOp,
    placement: Placement,
    shapes: &'op ShapeArena,
}

#[derive(Clone, Debug)]
pub(super) struct OpPiece<Sampling> {
    pub(super) range: RangeId,
    pub(super) drawn: DrawnQuads,
    pub(super) coverage: Coverage,
    pub(super) mask: Option<AtlasPage>,
    pub(super) image: Option<ImageTexture<Sampling>>,
    pub(super) instances: Range<u32>,
    pub(super) needs: PieceNeeds,
    pub(super) axis_placement: AxisPlacementDependence,
}

impl<Sampling> OpPiece<Sampling> {
    pub(super) const fn with_axis_placement(
        mut self,
        axis_placement: AxisPlacementDependence,
    ) -> Self {
        self.axis_placement = axis_placement;
        self
    }

    pub(super) const fn axis_shape(&self) -> Option<AxisRrectGeometry> {
        match self.axis_placement {
            AxisPlacementDependence::RequiresBoxPlacementClip(region)
            | AxisPlacementDependence::BlockedByCurvedPlacementClip(region)
            | AxisPlacementDependence::PromotedPlacementClip(region) => region.axis_shape,
            AxisPlacementDependence::None => None,
        }
    }
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    fn geometry_pass_start(
        &self,
        start: Option<TargetStart>,
        written: &lavashell_draw::PixelRange,
    ) -> Result<Option<PassStart>, GpuDrawError> {
        let cleared_to = |color| -> Result<PassClear, GpuDrawError> {
            Ok(PassClear {
                color: premultiplied_in(color, self.working_space)?,
                range: written.clone(),
            })
        };
        Ok(match start {
            Some(TargetStart::CopyOf(source)) => Some(PassStart::CopyOf {
                source: source.slot(),
                range: written.clone(),
            }),
            Some(TargetStart::FrameClear(color)) => {
                Some(self.root.start.frame_start(cleared_to(color)?))
            }
            Some(TargetStart::Clear(color)) => Some(PassStart::Clear(cleared_to(color)?)),
            None => None,
        })
    }

    pub(super) fn geometry(
        &mut self,
        geometry: &GeometryPass,
        timed: &[TimingLabel],
        plan: &ExecutionPlan,
    ) -> Result<(), GpuDrawError> {
        let scissor = geometry.scissor();
        let Some(written) = scissor.pixel_range(self.extent) else {
            return Ok(());
        };
        let mut start = self.geometry_pass_start(geometry.start(), &written)?;
        let target = geometry.target().slot();
        let backdrop_regions = start
            .is_none()
            .then(|| self.folding_backdrop_regions(target, timed))
            .flatten();
        let mut overwrite_clear = match &start {
            Some(PassStart::Clear(clear)) => Some(clear.range.clone()),
            _ => None,
        };
        let mut collector = PassPieceCollector::for_pass(self, backdrop_regions);
        let mut current_leaf: Option<LeafPiecesCursor<Sampling>> = None;
        for batch in plan.batches_of(geometry) {
            let reads =
                (batch.bounds().intersect(scissor)).and_then(|read| read.pixel_range(self.extent));
            let mut sink = collector.start_batch(batch.blend(), reads);
            let mut ctx = BatchEmitContext {
                geometry,
                plan,
                written: &written,
                start: &mut start,
                overwrite_clear: &mut overwrite_clear,
                sink: &mut sink,
            };
            self.emit_batch(batch, &mut current_leaf, &mut ctx)?;
        }
        let runs = collector.finish(self, &written)?;
        let runs = if start.is_none() {
            match self.try_fold_into_backdrop(target, timed, runs) {
                BackdropFold::Folded => return Ok(()),
                BackdropFold::Separate(runs) => runs,
            }
        } else {
            runs
        };
        self.data.steps.push(Step::Geometry {
            target,
            start,
            runs,
        });
        Ok(())
    }

    fn add_op_pieces(
        &mut self,
        placed: PlacedOp<'_>,
        blend: lavashell_draw::BlendMode,
        op_pieces: &OpPieces<'_, Sampling>,
        clip_interior: LeafClipInterior,
        sink: &mut BatchSink<'_, Sampling>,
        written: &lavashell_draw::PixelRange,
    ) -> Result<(), GpuDrawError> {
        let PlacedOp {
            op,
            placement,
            shapes,
        } = placed;
        let fast_interior = clip_interior.fast_for(placement);
        let local_shape = (fast_interior.is_none() && placement.clip().is_some())
            .then(|| AxisShape::from_primitive(op.shape()))
            .flatten()
            .and_then(|shape| shape.outer_geometry(shapes));
        for (range, piece) in op_pieces.iter() {
            let mut add = |placement_needs, drawn: PlacedDrawn<'_>| {
                let needs = piece.needs.and(placement_needs).shader_features();
                sink.add_piece(
                    RunPiece {
                        coverage: piece.coverage,
                        blend: ramp_piece_blend(op, blend, piece, needs),
                        source: piece_source(op.paint(), piece.mask, piece.image.clone()),
                        drawn_bounds: None,
                        range,
                        instances: piece.instances.clone(),
                        needs,
                    },
                    drawn,
                    written,
                );
            };
            match fast_interior {
                Some((fast_placement, encloses_box)) => add(
                    PieceNeeds::default(),
                    PlacedDrawn {
                        quads: &piece.drawn,
                        placement: fast_placement,
                        encloses_box,
                    },
                ),
                None if placement.clip().is_none() => add(
                    PieceNeeds::default(),
                    PlacedDrawn {
                        quads: &piece.drawn,
                        placement,
                        encloses_box: true,
                    },
                ),
                None => {
                    let placed = piece.drawn.placed_by(placement);
                    let placement_needs =
                        self.piece_placement_needs_at(placement, piece, &placed, local_shape)?;
                    add(
                        placement_needs,
                        PlacedDrawn {
                            quads: &placed,
                            placement: Placement::ROOT,
                            encloses_box: true,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    fn piece_placement_needs_at(
        &mut self,
        placement: Placement,
        piece: &OpPiece<Sampling>,
        drawn: &DrawnQuads,
        local_shape: Option<AxisRrectGeometry>,
    ) -> Result<PieceNeeds, GpuDrawError> {
        let (Some(quad), Some(placement_clip)) = (drawn.bounds(), placement.clip()) else {
            return Ok(PieceNeeds::default());
        };
        let axis_shape = piece
            .axis_shape()
            .or(local_shape)
            .and_then(|shape| shape.translated(placement.offset().map(f64::from)));
        self.clip_needs_within_drawn(placement_clip, quad, axis_shape, drawn)
    }

    pub(super) fn with_clip_cutout_holes<T>(
        &mut self,
        clip: Option<ClipStack>,
        use_holes: impl FnOnce(&mut Self, &[PixelRect]) -> T,
    ) -> T {
        let mut holes = std::mem::take(&mut self.data.clip_holes_scratch);
        holes.clear();
        holes.extend_from_slice(self.clip_cutout_holes(clip));
        let result = use_holes(self, &holes);
        self.data.clip_holes_scratch = holes;
        result
    }

    pub(super) fn op_pieces_into(
        &mut self,
        op: &PrimitiveOp,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let Some(quad) = op.visible_local_bounds().map(PixelRect::covered_pixels) else {
            return Ok(());
        };
        if let PrimitiveShape::Shadow { caster, params } = op.shape()
            && let Some(pieces) = self.try_cut_shadow_pieces(op, *caster, params, quad)?
        {
            out.extend(pieces);
            return Ok(());
        }
        let axis_shape = AxisShape::from_primitive(op.shape());
        let drawn_shape = axis_shape.and_then(|shape| shape.outer_geometry(self.shapes));
        let clip = self.clip_within(op.clip(), ClipRegion::with_axis_shape(quad, drawn_shape))?;
        self.with_clip_cutout_holes(op.clip(), |packing, clip_holes| {
            let axis_outcome = if let PrimitiveShape::Path(path) = op.shape() {
                if let Some(pieces) =
                    packing.try_cached_path_pieces(op, path, quad, clip, clip_holes)?
                {
                    out.extend(pieces);
                    return Ok(());
                }
                AxisPackOutcome::Ineligible
            } else if let Some(axis_shape) = axis_shape {
                packing.try_axis_shape_pieces(
                    op,
                    axis_shape,
                    AxisPieceDomain {
                        quad,
                        clip,
                        clip_holes,
                    },
                    out,
                )?
            } else {
                AxisPackOutcome::Ineligible
            };
            let fallback_dependence = match axis_outcome {
                AxisPackOutcome::Packed => return Ok(()),
                AxisPackOutcome::BlockedByCurvedClips(region) => {
                    AxisPlacementDependence::BlockedByCurvedPlacementClip(region)
                }
                AxisPackOutcome::Ineligible => AxisPlacementDependence::None,
            };
            if let PrimitiveShape::RoundedRect(shape) = op.shape()
                && clip_holes.is_empty()
                && !matches!(op.paint(), PrimitivePaint::Program(_))
            {
                return packing.rounded_rect_pieces(
                    op,
                    &FallbackRrectSpec {
                        shape: *shape,
                        quad,
                        clip,
                        drawn_shape,
                        dependence: fallback_dependence,
                    },
                    out,
                );
            }
            packing.pack_general_op_pieces(op, quad, clip, clip_holes, fallback_dependence, out)
        })
    }

    fn pack_general_op_pieces(
        &mut self,
        op: &PrimitiveOp,
        quad: PixelRect,
        clip: PackedClip,
        clip_holes: &[PixelRect],
        fallback_dependence: AxisPlacementDependence,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let shape_hole = shape_hole_id(op.shape())
            .map(|id| self.outline(id))
            .transpose()?
            .and_then(|outline| outline.hole);
        let quads = instance_quads(quad, shape_hole, clip_holes);
        let Some(drawn) = quads.iter().copied().reduce(PixelRect::union) else {
            return Ok(());
        };
        let template = self.instance_template(op, clip)?;
        let (shape, shape_needs) = match op.shape() {
            PrimitiveShape::Glyphs(glyphs) => {
                let clip_with_needs = op.clip().filter(|_| clip.needs != PieceNeeds::default());
                return self.glyphs(clip_with_needs, glyphs, template, drawn, out);
            }
            PrimitiveShape::RoundedRect(shape) => {
                let outline = self.outline(*shape)?;
                (outline.filled_within(&quads)?, outline.fill_needs())
            }
            PrimitiveShape::Band { outer, inner } => (
                [
                    ShapeKind::Band.code(),
                    self.outline(*outer)?.at,
                    self.outline(*inner)?.at,
                    0,
                ],
                PieceNeeds::regions(ShaderFeature::Edges, 2),
            ),
            PrimitiveShape::Field(field) => {
                let packed = self.field(field, drawn)?;
                ([ShapeKind::Field.code(), packed.at, 0, 0], packed.needs)
            }
            PrimitiveShape::Path(path) => (
                [
                    ShapeKind::Path.code(),
                    self.path(path)?,
                    path.rule().code(),
                    0,
                ],
                PieceNeeds::regions(ShaderFeature::Paths, 1),
            ),
            PrimitiveShape::Shadow { caster, params } => {
                if let Some(piece) =
                    self.drawn_shadow_piece(op, *caster, params, template, &quads)?
                {
                    out.push(piece);
                }
                return Ok(());
            }
        };
        if let Some(piece) = self.shape_piece(
            shape,
            template.record,
            None,
            template.image,
            &quads,
            template.needs.and(shape_needs),
        )? {
            out.push(piece.with_axis_placement(fallback_dependence));
        }
        Ok(())
    }

    pub(super) fn records_piece(
        &mut self,
        drawn: DrawnQuads,
        mask: Option<AtlasPage>,
        image: Option<ImageTexture<Sampling>>,
        records: Vec<InstanceRecord>,
        needs: PieceNeeds,
        axis_placement: AxisPlacementDependence,
    ) -> Result<OpPiece<Sampling>, GpuDrawError> {
        let needs = needs.and(PieceNeeds::for_records(&records));
        let instances = self.pack_instances(records)?;
        Ok(OpPiece {
            range: self.target,
            drawn,
            coverage: Coverage::Shared,
            mask,
            image,
            instances,
            needs,
            axis_placement,
        })
    }

    pub(super) fn shape_piece(
        &mut self,
        shape: Words,
        record: InstanceRecord,
        mask: Option<AtlasPage>,
        image: Option<ImageTexture<Sampling>>,
        quads: &[PixelRect],
        needs: PieceNeeds,
    ) -> Result<Option<OpPiece<Sampling>>, GpuDrawError> {
        let drawn = DrawnQuads::from_slice(quads);
        if drawn.bounds().is_none() {
            return Ok(None);
        }
        let needs = needs.and(PieceNeeds::for_instance(shape, record.clips));
        let instances = self.shape_instances(shape, record, quads)?;
        Ok(Some(OpPiece {
            range: self.target,
            drawn,
            coverage: Coverage::Shared,
            mask,
            image,
            instances,
            needs,
            axis_placement: AxisPlacementDependence::None,
        }))
    }

    fn shape_instances(
        &mut self,
        shape: Words,
        template: InstanceRecord,
        quads: &[PixelRect],
    ) -> Result<Range<u32>, GpuDrawError> {
        let instances = &mut self.range().instances;
        let first = instance_count(instances.len())?;
        instances.reserve(quads.len());
        for &quad in quads {
            instances.push(InstanceRecord {
                quad: narrow_to_f32(rect_edges(quad))?,
                shape,
                ..template
            });
        }
        Ok(first..instance_count(instances.len())?)
    }
}

pub(super) fn record_with_clip(record: InstanceRecord, clip: PackedClip) -> InstanceRecord {
    InstanceRecord {
        clips: clip.words,
        clip_bounds: clip.bounds,
        ..record
    }
}

pub(in crate::packing) fn piece_source<Sampling>(
    paint: &PrimitivePaint,
    mask: Option<AtlasPage>,
    image: Option<ImageTexture<Sampling>>,
) -> PieceSource<Sampling> {
    match paint {
        PrimitivePaint::Program(call) => PieceSource::Program(call.call().program()),
        PrimitivePaint::Brushed(_) | PrimitivePaint::Image(_) => {
            PieceSource::Brushed { mask, image }
        }
    }
}

fn shape_hole_id(shape: &PrimitiveShape) -> Option<ShapeId> {
    match shape {
        PrimitiveShape::Band { inner, .. } => Some(*inner),
        PrimitiveShape::RoundedRect(_)
        | PrimitiveShape::Field(_)
        | PrimitiveShape::Path(_)
        | PrimitiveShape::Shadow { .. }
        | PrimitiveShape::Glyphs(_) => None,
    }
}

#[cfg(test)]
mod tests;
