// SPDX-License-Identifier: GPL-3.0-only
mod tail;

use super::{
    LeafHeader, LeafOpPiecesScratch, PackedLeaf, PackedLeafParts, PlacedLeaf,
    PlacementCompatibility, PlanLeafView, StoredLeafOps,
};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::instance_space::{InstanceSpace, LeafKey};
use crate::packing::path_mask::PathMaskClipSupport;
use crate::packing::range::{HEADER_RECORDS, RangePack};
use crate::packing::{Packing, RangeId};
use lavashell_draw::{ExecutionPlan, Placement, PlannedLeaf, PrimitiveOp, PrimitivePaint};
use lavashell_draw_shaders::records::BLOCK_WORDS;
use std::ops::Range;
use std::sync::Arc;
use tail::TailOpReuse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GeometryTablesState {
    None,
    Inherited,
    AddedByOp,
}

impl GeometryTablesState {
    const fn of(range_has_tables: bool, added_by_op: bool) -> Self {
        if added_by_op {
            Self::AddedByOp
        } else if range_has_tables {
            Self::Inherited
        } else {
            Self::None
        }
    }

    const fn range_has_tables(self) -> bool {
        !matches!(self, Self::None)
    }

    const fn added_by_op(self) -> bool {
        matches!(self, Self::AddedByOp)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OpReuseEligibility {
    PrefixAndTail,
    PrefixOnly,
    Blocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OpPackEnd {
    pub(super) words: usize,
    pub(super) instances: usize,
    pub(super) inputs: usize,
    pub(super) header: usize,
    pub(super) geometry_tables: GeometryTablesState,
    pub(super) reuse: OpReuseEligibility,
}

impl OpPackEnd {
    const START: Self = Self {
        words: BLOCK_WORDS,
        instances: 0,
        inputs: 0,
        header: 0,
        geometry_tables: GeometryTablesState::None,
        reuse: OpReuseEligibility::PrefixAndTail,
    };

    pub(super) fn capture(
        range: &RangePack,
        inputs: usize,
        added_by_op: bool,
        reuse: OpReuseEligibility,
    ) -> Self {
        Self {
            words: range.words.as_slice().len(),
            instances: range.instances.len(),
            inputs,
            header: range.header.len(),
            geometry_tables: GeometryTablesState::of(range.has_geometry_tables(), added_by_op),
            reuse,
        }
    }
}

pub(super) fn op_pack_start(op_ends: &[OpPackEnd], op_index: usize) -> OpPackEnd {
    op_index
        .checked_sub(1)
        .map_or(OpPackEnd::START, |prev| op_ends[prev])
}

pub(super) struct LeafDiffOut<'out, Sampling> {
    pub(super) pieces: &'out mut LeafOpPiecesScratch<Sampling>,
    pub(super) op_ends: Vec<OpPackEnd>,
    pub(super) path_mask_support: Vec<PathMaskClipSupport>,
    pub(super) reused_input_ranges: Vec<Range<usize>>,
}

pub(super) struct PackedLeafOps {
    pub(super) op_ends: Box<[OpPackEnd]>,
    pub(super) path_mask_support: Box<[PathMaskClipSupport]>,
    pub(super) reused_input_ranges: Vec<Range<usize>>,
}

pub(super) struct HeldLeaf<Sampling> {
    pub(super) blocks: Range<usize>,
    pub(super) packed: Arc<PackedLeaf<Sampling>>,
}

struct ReusedPrefix {
    len: usize,
    end: OpPackEnd,
    header: LeafHeader,
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn pack_or_repack_leaf<Buffer: Clone>(
        &mut self,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        key: LeafKey,
        index: usize,
        held: Option<&HeldLeaf<Sampling>>,
        space: &mut InstanceSpace<Sampling, Buffer>,
    ) -> Result<PlacedLeaf<Sampling>, GpuDrawError> {
        let first = match held {
            Some(held) => held.blocks.start,
            None => space.preferred_block(),
        };
        let mut packed_ops = if let Some(held) = held
            && self.can_reuse_held_ops(&held.packed, leaf, first)
        {
            self.pack_leaf_with_diff(&held.packed, plan, leaf, index, first)?
        } else {
            self.pack_leaf(plan, leaf, index, first)?
        };
        let blocks = self.data.leaf_range.end_block() - first;
        let (assigned_blocks, reused_in_place) = match held {
            Some(held) if blocks <= held.blocks.len() => (held.blocks.clone(), true),
            Some(held) => {
                space.release(held.blocks.clone());
                let at = space.allocate_preferring(first, blocks);
                if at != first {
                    packed_ops = self.pack_leaf(plan, leaf, index, at)?;
                }
                (at..at + blocks, false)
            }
            None => {
                let at = space.allocate_preferring(first, blocks);
                if at != first {
                    packed_ops = self.pack_leaf(plan, leaf, index, at)?;
                }
                (at..at + blocks, false)
            }
        };
        if let Some(held) = held {
            for range in &packed_ops.reused_input_ranges {
                self.use_inputs(&held.packed.inputs[range.clone()]);
            }
        }
        let header = self.data.leaf_range.header;
        let inputs = self.data.inputs_scratch.drain(..).collect();
        let pieces = self.data.leaf_pieces_scratch.take_packed();
        let packed = PackedLeaf::new(PackedLeafParts {
            working_space: self.working_space,
            lowering: leaf.lowering().cloned(),
            ops: StoredLeafOps::from_plan(plan, leaf)?,
            path_mask_support: packed_ops.path_mask_support,
            inputs,
            pieces,
            op_ends: packed_ops.op_ends,
            range: self.data.leaf_range.snapshot_packed_leaf(),
        });
        Ok(PlacedLeaf {
            key,
            blocks: assigned_blocks,
            header,
            packed: Arc::new(packed),
            reused_in_place,
        })
    }

    pub(super) fn pack_leaf_op(
        &mut self,
        op: &PrimitiveOp,
        pieces: &mut LeafOpPiecesScratch<Sampling>,
    ) -> Result<OpPackEnd, GpuDrawError> {
        self.op_used_optional_fallback = false;
        self.range().clear_reused_geometry_record();
        let tables_before = self.range_ref().geometry_table_entries();
        pieces.push_op(|out| self.op_pieces_into(op, out))?;
        let range = self.range_ref();
        let op_has_geometry_tables = range.geometry_table_entries() > tables_before;
        let reuse = if range.has_shared_geometry_tables()
            || op.clip().is_some()
            || self.op_used_optional_fallback
        {
            OpReuseEligibility::Blocked
        } else if range.reused_geometry_record() {
            OpReuseEligibility::PrefixOnly
        } else {
            OpReuseEligibility::PrefixAndTail
        };
        Ok(OpPackEnd::capture(
            range,
            self.data.inputs_scratch.len(),
            op_has_geometry_tables,
            reuse,
        ))
    }

    pub(super) fn match_reusable_op<Header>(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        leaf_view: PlanLeafView<'_>,
        op_index: usize,
        input_range: Range<usize>,
        match_header: impl FnOnce(&Self, Placement, Placement) -> Option<Header>,
    ) -> Result<Option<Header>, GpuDrawError> {
        let Some(old_op) = packed.ops.ops().get(op_index) else {
            return Ok(None);
        };
        let end = packed.op_ends[op_index];
        if end.reuse == OpReuseEligibility::Blocked {
            return Ok(None);
        }
        let new_op = &leaf_view.ops()[op_index];
        let new_shapes = leaf_view.shapes(self.shapes);
        if !old_op.same_without_placement_in(packed.ops.shapes(), new_op, new_shapes) {
            return Ok(None);
        }
        if let PrimitivePaint::Program(call) = new_op.paint()
            && !self.programs.draws_program(call.call().program())
        {
            return Ok(None);
        }
        let new_placement = leaf_view.op_placement(new_op);
        if self.op_placement_compatible_with_placement(
            packed,
            op_index,
            old_op,
            new_op,
            new_placement,
        )? != PlacementCompatibility::Compatible
        {
            return Ok(None);
        }
        let old_placement = packed.ops.op_placement(old_op);
        let Some(header) = match_header(self, old_placement, new_placement) else {
            return Ok(None);
        };
        if !self.reads_the_same(&packed.inputs[input_range]) {
            return Ok(None);
        }
        Ok(Some(header))
    }

    fn can_reuse_held_ops(
        &self,
        packed: &PackedLeaf<Sampling>,
        leaf: &PlannedLeaf,
        block: usize,
    ) -> bool {
        let old_header = packed.range.header.as_slice();
        packed.working_space == self.working_space
            && !leaf.ops().is_empty()
            && !packed.ops.ops().is_empty()
            && packed.range.words_at() == block * BLOCK_WORDS
            && packed.range.placement_count() == old_header.len()
    }

    fn match_reused_prefix(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        leaf_view: PlanLeafView<'_>,
    ) -> Result<Option<ReusedPrefix>, GpuDrawError> {
        let count = packed.ops.ops().len().min(leaf_view.ops().len());
        let old_header = packed.range.header.as_slice();
        let mut mapped = [false; HEADER_RECORDS];
        let mut placements = [Placement::ROOT; HEADER_RECORDS];
        let mut prefix_len = 0;
        let mut prev_inputs = 0;
        let mut prev_header = 0;
        for op_index in 0..count {
            let end = packed.op_ends[op_index];
            let Some((next_mapped, next_placements)) = self.match_reusable_op(
                packed,
                leaf_view,
                op_index,
                prev_inputs..end.inputs,
                |_packing, old_placement, new_placement| {
                    let mut next_mapped = mapped;
                    let mut next_placements = placements;
                    if let Some(slot) = old_header[..end.header]
                        .iter()
                        .position(|&placement| placement == old_placement)
                    {
                        if next_mapped[slot] {
                            if next_placements[slot] != new_placement {
                                return None;
                            }
                        } else {
                            let already_used = (0..end.header).any(|existing| {
                                next_mapped[existing] && next_placements[existing] == new_placement
                            });
                            if already_used {
                                return None;
                            }
                            next_mapped[slot] = true;
                            next_placements[slot] = new_placement;
                        }
                    } else if !packed.pieces.op_pieces(op_index).is_empty()
                        || end.header != prev_header
                    {
                        return None;
                    }
                    if !next_mapped[..end.header].iter().all(|&filled| filled) {
                        return None;
                    }
                    Some((next_mapped, next_placements))
                },
            )?
            else {
                break;
            };
            mapped = next_mapped;
            placements = next_placements;
            prefix_len = op_index + 1;
            prev_inputs = end.inputs;
            prev_header = end.header;
        }
        if prefix_len == 0 {
            return Ok(None);
        }
        let Some(header) = LeafHeader::try_from_parts(placements, prev_header) else {
            return Ok(None);
        };
        Ok(Some(ReusedPrefix {
            len: prefix_len,
            end: packed.op_ends[prefix_len - 1],
            header,
        }))
    }

    fn pack_leaf_with_diff(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        index: usize,
        block: usize,
    ) -> Result<PackedLeafOps, GpuDrawError> {
        self.with_leaf_pieces_scratch(index, |packing, pieces| {
            packing.fill_leaf_with_diff(packed, plan, leaf, index, block, pieces)
        })
    }

    fn fill_leaf_with_diff(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        index: usize,
        block: usize,
        pieces: &mut LeafOpPiecesScratch<Sampling>,
    ) -> Result<PackedLeafOps, GpuDrawError> {
        let leaf_view = PlanLeafView::of(plan, leaf);
        let ops = leaf_view.ops();
        let prefix = self.match_reused_prefix(packed, leaf_view)?;
        self.range().restart_leaf(block)?;
        pieces.reserve_ops(ops.len());
        let mut out = LeafDiffOut {
            pieces,
            op_ends: Vec::with_capacity(ops.len()),
            path_mask_support: Vec::with_capacity(ops.len()),
            reused_input_ranges: Vec::new(),
        };
        let start_op = if let Some(prefix) = prefix {
            if prefix.end.geometry_tables.range_has_tables() {
                self.range().mark_geometry_tables();
            }
            self.range().words.extend_record_body(
                packed.range.words_slice()[BLOCK_WORDS..prefix.end.words]
                    .iter()
                    .copied(),
            );
            self.range()
                .instances
                .extend_from_slice(&packed.range.instances[..prefix.end.instances]);
            self.range().restore_header(prefix.header.as_slice())?;
            if prefix.end.inputs > 0 {
                self.data
                    .inputs_scratch
                    .extend(packed.inputs[..prefix.end.inputs].iter().cloned());
                out.reused_input_ranges.push(0..prefix.end.inputs);
            }
            out.pieces
                .extend_prefix_with_range(&packed.pieces, prefix.len, RangeId::Leaf(index));
            out.op_ends.extend_from_slice(&packed.op_ends[..prefix.len]);
            out.path_mask_support
                .extend_from_slice(&packed.path_mask_support[..prefix.len]);
            prefix.len
        } else {
            0
        };
        for (op_index, op) in ops.iter().enumerate().skip(start_op) {
            if self.try_reuse_tail_op(packed, leaf_view, op_index, index, &mut out)?
                == TailOpReuse::Reused
            {
                continue;
            }
            let op_end = leaf_view.with_packed_op(op_index, |packed_op| {
                self.pack_leaf_op(packed_op, out.pieces)
            })?;
            out.op_ends.push(op_end);
            let placement = leaf_view.op_placement(op);
            out.path_mask_support
                .push(self.op_path_mask_support_with_placement(op, placement)?);
        }
        Ok(PackedLeafOps {
            op_ends: out.op_ends.into_boxed_slice(),
            path_mask_support: out.path_mask_support.into_boxed_slice(),
            reused_input_ranges: out.reused_input_ranges,
        })
    }
}
