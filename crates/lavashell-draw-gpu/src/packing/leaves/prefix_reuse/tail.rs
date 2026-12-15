// SPDX-License-Identifier: GPL-3.0-only
use super::{LeafDiffOut, OpPackEnd, OpReuseEligibility, op_pack_start};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::geometry::OpPiece;
use crate::packing::leaves::{PackedLeaf, PlanLeafView};
use crate::packing::{Packing, RangeId, instance_count};
use lavashell_draw::Placement;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TailHeaderAction {
    AlreadyPresent,
    RegisterSlot(usize),
}

struct PlannedTailOp {
    old_start: OpPackEnd,
    old_end: OpPackEnd,
    header_action: TailHeaderAction,
    new_placement: Placement,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TailOpReuse {
    Reused,
    Repack,
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    fn plan_tail_op_reuse(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        leaf_view: PlanLeafView<'_>,
        op_index: usize,
    ) -> Result<Option<PlannedTailOp>, GpuDrawError> {
        let Some(&old_end) = packed.op_ends.get(op_index) else {
            return Ok(None);
        };
        if old_end.reuse != OpReuseEligibility::PrefixAndTail {
            return Ok(None);
        }
        let old_start = op_pack_start(&packed.op_ends, op_index);
        let range = self.range_ref();
        if range.has_shared_geometry_tables() || range.placement_at.len() != range.header.len() {
            return Ok(None);
        }
        let current_words = range.words.as_slice().len();
        let word_aligned = current_words == old_start.words
            || (old_start.words == old_end.words && !old_end.geometry_tables.added_by_op());
        if !word_aligned {
            return Ok(None);
        }
        let old_header = &packed.range.header.as_slice()[..old_end.header];
        let matched = self.match_reusable_op(
            packed,
            leaf_view,
            op_index,
            old_start.inputs..old_end.inputs,
            |packing, old_placement, new_placement| {
                let header_action = if let Some(slot) = old_header
                    .iter()
                    .position(|&placement| placement == old_placement)
                {
                    let range = packing.range_ref();
                    if range.header.get(slot) == Some(&new_placement) {
                        TailHeaderAction::AlreadyPresent
                    } else if range.header.len() == slot
                        && !range.placement_at.contains_key(&new_placement)
                    {
                        TailHeaderAction::RegisterSlot(slot)
                    } else {
                        return None;
                    }
                } else if packed.pieces.op_pieces(op_index).is_empty()
                    && old_end.header == old_start.header
                {
                    TailHeaderAction::AlreadyPresent
                } else {
                    return None;
                };
                Some((header_action, new_placement))
            },
        )?;
        Ok(matched.map(|(header_action, new_placement)| PlannedTailOp {
            old_start,
            old_end,
            header_action,
            new_placement,
        }))
    }

    pub(super) fn try_reuse_tail_op(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        leaf_view: PlanLeafView<'_>,
        op_index: usize,
        leaf_index: usize,
        out: &mut LeafDiffOut<'_, Sampling>,
    ) -> Result<TailOpReuse, GpuDrawError> {
        let Some(planned) = self.plan_tail_op_reuse(packed, leaf_view, op_index)? else {
            return Ok(TailOpReuse::Repack);
        };
        let PlannedTailOp {
            old_start,
            old_end,
            header_action,
            new_placement,
        } = planned;
        if let TailHeaderAction::RegisterSlot(slot) = header_action {
            self.range().restore_header_slot(slot, new_placement)?;
        }
        if old_end.geometry_tables.added_by_op() {
            self.range().mark_geometry_tables();
        }
        if old_start.words < old_end.words {
            self.range().words.extend_record_body(
                packed.range.words_slice()[old_start.words..old_end.words]
                    .iter()
                    .copied(),
            );
        }
        let new_inst_start = instance_count(self.range_ref().instances.len())?;
        let old_inst_start = instance_count(old_start.instances)?;
        self.range()
            .instances
            .extend_from_slice(&packed.range.instances[old_start.instances..old_end.instances]);
        if old_start.inputs < old_end.inputs {
            self.data.inputs_scratch.extend(
                packed.inputs[old_start.inputs..old_end.inputs]
                    .iter()
                    .cloned(),
            );
            out.reused_input_ranges
                .push(old_start.inputs..old_end.inputs);
        }
        out.pieces.extend_op(
            packed
                .pieces
                .op_pieces(op_index)
                .iter()
                .map(|piece| OpPiece {
                    range: RangeId::Leaf(leaf_index),
                    instances: (piece.instances.start - old_inst_start + new_inst_start)
                        ..(piece.instances.end - old_inst_start + new_inst_start),
                    ..piece.clone()
                }),
        );
        out.op_ends.push(OpPackEnd::capture(
            self.range_ref(),
            self.data.inputs_scratch.len(),
            old_end.geometry_tables.added_by_op(),
            OpReuseEligibility::PrefixAndTail,
        ));
        out.path_mask_support
            .push(packed.path_mask_support[op_index]);
        Ok(TailOpReuse::Reused)
    }
}
