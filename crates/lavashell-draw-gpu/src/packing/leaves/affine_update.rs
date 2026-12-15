// SPDX-License-Identifier: GPL-3.0-only
use super::{LeafHeader, PackedLeaf, PackedLeafParts, PlanLeafView, StoredLeafOps};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::Packing;
use crate::packing::drawn_quads::DrawnQuads;
use crate::packing::path_mask::{PathMaskClipSupport, affine_mask_record};
use crate::packing::range::HEADER_RECORDS;
use crate::word_space::{RecordWrite, narrow_to_f32, rect_edges};
use lavashell_draw::{
    ExecutionPlan, PathMaskSpec, PixelRect, Placement, PlannedLeaf, PrimitiveOp, PrimitiveShape,
};
use lavashell_draw_shaders::records::AffineMaskRecord;
use lavashell_draw_shaders::shader_codes::{MaskSampling, ShaderCode, ShapeKind};

struct AffineOpUpdate {
    op_index: usize,
    instance_index: usize,
    record_at: u32,
    record: AffineMaskRecord,
    quad: PixelRect,
    quad_f32: [f32; 4],
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn try_update_affine_path_leaf(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
    ) -> Result<Option<(PackedLeaf<Sampling>, LeafHeader)>, GpuDrawError> {
        let leaf_view = PlanLeafView::of(plan, leaf);
        let ops = leaf_view.ops();
        if packed.working_space != self.working_space
            || ops.is_empty()
            || packed.ops.ops().len() != ops.len()
        {
            return Ok(None);
        }
        let old_header = &packed.range.header;
        if old_header.len() > HEADER_RECORDS || packed.range.placement_count() != old_header.len() {
            return Ok(None);
        }
        let mut mapped = [None; HEADER_RECORDS];
        let mut updates = Vec::with_capacity(ops.len());
        for (op_index, old_op) in packed.ops.ops().iter().enumerate() {
            let Some(update) = self.plan_affine_op_update(
                packed,
                old_header,
                op_index,
                old_op,
                leaf_view,
                &mut mapped,
            )?
            else {
                return Ok(None);
            };
            updates.push(update);
        }
        let Some(header) = map_unique_header(&mapped, old_header.len()) else {
            return Ok(None);
        };
        if !self.reads_the_same(&packed.inputs) {
            return Ok(None);
        }
        let Some(mut range) = packed.range.clone_without_geometry_tables() else {
            return Ok(None);
        };
        range.replace_header_placements(header.as_slice());
        let mut pieces = packed.pieces.clone();
        for update in updates {
            if matches!(
                range
                    .words
                    .write_record_at(update.record_at, &update.record),
                RecordWrite::OutOfBounds
            ) {
                return Ok(None);
            }
            range.instances[update.instance_index].quad = update.quad_f32;
            pieces.op_pieces_mut(update.op_index)[0].drawn = DrawnQuads::One(update.quad);
        }
        Ok(Some((
            PackedLeaf::new(PackedLeafParts {
                working_space: packed.working_space,
                lowering: leaf.lowering().cloned(),
                ops: StoredLeafOps::from_plan(plan, leaf)?,
                path_mask_support: packed.path_mask_support.clone(),
                inputs: packed.inputs.clone(),
                pieces,
                op_ends: packed.op_ends.clone(),
                range,
            }),
            header,
        )))
    }

    fn plan_affine_op_update(
        &self,
        packed: &PackedLeaf<Sampling>,
        old_header: &[Placement],
        op_index: usize,
        old_op: &PrimitiveOp,
        leaf_view: PlanLeafView<'_>,
        mapped: &mut [Option<Placement>; HEADER_RECORDS],
    ) -> Result<Option<AffineOpUpdate>, GpuDrawError> {
        let new_op = &leaf_view.ops()[op_index];
        let new_placement = leaf_view.op_placement(new_op);
        if old_op.clip().is_some()
            || new_op.clip().is_some()
            || old_op.paint() != new_op.paint()
            || old_op.paint_from_local() != new_op.paint_from_local()
            || old_op.group_opacity() != new_op.group_opacity()
        {
            return Ok(None);
        }
        let (PrimitiveShape::Path(old_path), PrimitiveShape::Path(new_path)) =
            (old_op.shape(), new_op.shape())
        else {
            return Ok(None);
        };
        if !old_path.same_canonical_local_geometry(new_path) {
            return Ok(None);
        }
        let [piece] = packed.pieces.op_pieces(op_index) else {
            return Ok(None);
        };
        if piece.mask.is_none() || piece.instances.len() != 1 {
            return Ok(None);
        }
        let Ok(instance_index) = usize::try_from(piece.instances.start) else {
            return Ok(None);
        };
        let Some(instance) = packed.range.instances.get(instance_index) else {
            return Ok(None);
        };
        if instance.shape[0] != ShapeKind::Glyph.code()
            || instance.shape[3] != MaskSampling::AffineBilinear.code()
        {
            return Ok(None);
        }
        let record_at = instance.shape[1];
        let Some(tile) = packed.range.words.read_word_at(record_at) else {
            return Ok(None);
        };
        let Some(quad) = new_op.visible_local_bounds().map(PixelRect::covered_pixels) else {
            return Ok(None);
        };
        if self.placement_clip_path_mask_support(new_placement, quad)?
            != PathMaskClipSupport::Allowed
        {
            return Ok(None);
        }
        let Some((origin, inverse_to_device)) = PathMaskSpec::affine_mapping(new_path) else {
            return Ok(None);
        };
        let old_placement = packed.ops.op_placement(old_op);
        let Some(slot) = old_header.iter().position(|&p| p == old_placement) else {
            return Ok(None);
        };
        match mapped[slot] {
            None => mapped[slot] = Some(new_placement),
            Some(existing) if existing == new_placement => {}
            Some(_) => return Ok(None),
        }
        let record = affine_mask_record(tile, origin, inverse_to_device)?;
        let quad_f32 = narrow_to_f32(rect_edges(quad))?;
        Ok(Some(AffineOpUpdate {
            op_index,
            instance_index,
            record_at,
            record,
            quad,
            quad_f32,
        }))
    }
}

fn map_unique_header(
    mapped: &[Option<Placement>; HEADER_RECORDS],
    len: usize,
) -> Option<LeafHeader> {
    let mut placements = [Placement::ROOT; HEADER_RECORDS];
    for slot in 0..len {
        let placement = mapped[slot]?;
        if placements[..slot].contains(&placement) {
            return None;
        }
        placements[slot] = placement;
    }
    Some(LeafHeader::from_parts(placements, len))
}

#[cfg(test)]
mod tests;
