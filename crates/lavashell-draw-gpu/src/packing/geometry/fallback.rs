// SPDX-License-Identifier: GPL-3.0-only
use super::{edge_quads, record_with_clip};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::Packing;
use crate::packing::axis_rrect::{AxisPlacementDependence, AxisRrectGeometry};
use crate::packing::leaves::OpPieceSink;
use crate::packing::outlines::{ClipRegion, PackedClip};
use lavashell_draw::{PixelRect, PrimitiveOp, ShapeId};

#[derive(Clone, Copy)]
pub(super) struct FallbackRrectSpec {
    pub(super) shape: ShapeId,
    pub(super) quad: PixelRect,
    pub(super) clip: PackedClip,
    pub(super) drawn_shape: Option<AxisRrectGeometry>,
    pub(super) dependence: AxisPlacementDependence,
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn rounded_rect_pieces(
        &mut self,
        op: &PrimitiveOp,
        spec: &FallbackRrectSpec,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let FallbackRrectSpec {
            shape,
            quad,
            clip,
            drawn_shape,
            dependence,
        } = *spec;
        let outline = self.outline(shape)?;
        let interior = (outline.is_rounded())
            .then(|| outline.interior_pixels(quad))
            .transpose()?
            .flatten();
        let interior_clip = interior
            .map(|rect| self.clip_if_edge_free(op.clip(), rect))
            .transpose()?
            .flatten();
        let (Some(interior), Some(interior_clip)) = (interior, interior_clip) else {
            let template = self.instance_template(op, clip)?;
            let needs = template.needs.and(outline.fill_needs());
            if let Some(piece) = self.shape_piece(
                outline.filled_within(&[quad])?,
                template.record,
                None,
                template.image,
                &[quad],
                needs,
            )? {
                out.push(piece.with_axis_placement(dependence));
            }
            return Ok(());
        };
        let template = self.instance_template(op, clip)?;
        let paint = template.paint_needs;
        let interior_record = record_with_clip(template.record, interior_clip);
        if let Some(piece) = self.shape_piece(
            outline.rect_shape_words_within(&[interior])?,
            interior_record,
            None,
            template.image.clone(),
            &[interior],
            paint,
        )? {
            out.push(piece.with_axis_placement(dependence));
        }
        let rim_quads = edge_quads(quad, interior);
        if let Some(rim_bounds) = rim_quads.iter().copied().reduce(PixelRect::union) {
            let rim_clip = self.clip_within(
                op.clip(),
                ClipRegion::with_axis_shape(rim_bounds, drawn_shape),
            )?;
            let rim_record = record_with_clip(template.record, rim_clip);
            let rim_needs = rim_clip.needs.and(paint).and(outline.fill_needs());
            if let Some(piece) = self.shape_piece(
                outline.filled_within(&rim_quads)?,
                rim_record,
                None,
                template.image,
                &rim_quads,
                rim_needs,
            )? {
                out.push(piece.with_axis_placement(dependence));
            }
        }
        Ok(())
    }
}
