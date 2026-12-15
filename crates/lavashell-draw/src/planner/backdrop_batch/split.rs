// SPDX-License-Identifier: GPL-3.0-only
mod compact;
mod rewrite;

use super::{
    HoistedBackdrop, MovingFootprint, OpFootprint, PassRelation, compatible_geometry_header,
    footprint_relation_to_pass, op_footprint, ops_conflict, pass_relation, visit_op_range,
};
use crate::DrawError;
use crate::geometry::PixelRect;
use crate::planner::plan_ops::OpChunk;
use crate::planner::{ExecutionPlan, OpenedGroup, PassKind, PlannedBatch};
use crate::primitive::PrimitiveOp;
use rewrite::apply_geometry_split;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct SplitPair {
    pub(super) earlier_pass: usize,
    pub(super) blocking_pass: usize,
}

#[derive(Clone, Copy)]
pub(super) struct SplitTarget {
    pub(super) pair: SplitPair,
    pub(super) insert_slot: usize,
}

pub(super) enum SplitOutcome {
    NotSplit,
    BlockingPassKept,
    BlockingPassRemoved,
}

#[derive(Debug, Default)]
pub(super) struct SplitScratch {
    footprints: Vec<OpFootprint>,
    is_early: Vec<bool>,
    leaves_in_range: Vec<usize>,
    leaf_of_op: Vec<Option<usize>>,
    pending: Vec<usize>,
    old_to_new: Vec<usize>,
    early_batches: Vec<PlannedBatch>,
    late_batches: Vec<PlannedBatch>,
    early_chunks: Vec<OpChunk>,
    late_chunks: Vec<OpChunk>,
    replacement_chunks: Vec<OpChunk>,
    taken_ops: Vec<Option<PrimitiveOp>>,
}

struct SplitSelection {
    batches: Range<usize>,
    ops: Range<usize>,
    scissor: PixelRect,
}

pub(super) fn find_split_target(
    plan: &ExecutionPlan,
    first_pass: usize,
    blocking_pass: usize,
    hoisted: &HoistedBackdrop<'_>,
    enclosing: &[OpenedGroup],
) -> Result<Option<SplitTarget>, DrawError> {
    let PassKind::Geometry(blocking) = &plan.passes[blocking_pass] else {
        return Ok(None);
    };
    if blocking.target != hoisted.target
        || blocking.start.is_some()
        || blocking.timed != hoisted.timed
        || blocking.enclosing != enclosing
        || blocking.batches.is_empty()
    {
        return Ok(None);
    }
    let mut anchor_slot = None;
    for earlier_pass in (first_pass..blocking_pass).rev() {
        let pass = &plan.passes[earlier_pass];
        if let PassKind::BackdropBlur(anchor) = pass
            && anchor.target == hoisted.target
            && anchor.timed == hoisted.timed
            && anchor.enclosing == enclosing
        {
            anchor_slot = Some(earlier_pass + 1);
        }
        if let PassKind::Geometry(earlier) = pass
            && compatible_geometry_header(earlier, blocking)
            && earlier.batches.end == blocking.batches.start
        {
            return Ok(anchor_slot.map(|insert_slot| SplitTarget {
                pair: SplitPair {
                    earlier_pass,
                    blocking_pass,
                },
                insert_slot,
            }));
        }
        if pass_relation(plan, pass, hoisted)? == PassRelation::Dependent {
            return Ok(None);
        }
    }
    Ok(None)
}

fn collect_split_footprints(
    plan: &ExecutionPlan,
    ops: Range<usize>,
    scissor: PixelRect,
    hoisted: &HoistedBackdrop<'_>,
    scratch: &mut SplitScratch,
) -> Result<PassRelation, DrawError> {
    let op_count = ops.len();
    let extent = plan.extent;
    scratch.footprints.clear();
    scratch.footprints.reserve(op_count);
    scratch.is_early.clear();
    scratch.is_early.resize(op_count, false);
    let mut op_offset = 0;
    visit_op_range(plan, ops, false, |op, placement| {
        let footprint = op_footprint(op, placement, scissor, extent)?;
        if footprint
            .read
            .is_some_and(|read| read.overlaps(hoisted.written))
        {
            return Ok(PassRelation::Dependent);
        }
        if footprint
            .write
            .is_some_and(|written| written.overlaps(hoisted.read))
        {
            scratch.is_early[op_offset] = true;
        }
        scratch.footprints.push(footprint);
        op_offset += 1;
        Ok(PassRelation::Independent)
    })
}

fn select_early_ops(
    plan: &ExecutionPlan,
    pair: SplitPair,
    hoisted: &HoistedBackdrop<'_>,
    scratch: &mut SplitScratch,
) -> Result<Option<SplitSelection>, DrawError> {
    let PassKind::Geometry(blocking) = &plan.passes[pair.blocking_pass] else {
        return Ok(None);
    };
    let (first_batch, end_batch) = (blocking.batches.start, blocking.batches.end);
    if first_batch >= end_batch {
        return Ok(None);
    }
    let contiguous = plan.batches[first_batch..end_batch]
        .windows(2)
        .all(|pair| pair[0].ops.end == pair[1].ops.start);
    let first_op = plan.batches[first_batch].ops.start;
    let end_op = plan.batches[end_batch - 1].ops.end;
    if !contiguous || first_op >= end_op {
        return Ok(None);
    }
    let scissor = blocking.scissor;
    if collect_split_footprints(plan, first_op..end_op, scissor, hoisted, scratch)?
        != PassRelation::Independent
    {
        return Ok(None);
    }
    if !scratch.is_early.iter().any(|&early| early) {
        return Ok(None);
    }
    scratch.leaves_in_range.clear();
    scratch
        .leaves_in_range
        .extend(
            plan.leaves
                .iter()
                .enumerate()
                .filter_map(|(leaf_index, leaf)| {
                    (leaf.ops.start < end_op && first_op < leaf.ops.end).then_some(leaf_index)
                }),
        );
    close_early_dependencies(plan, first_op..end_op, scratch);
    for (op_offset, &early) in scratch.is_early.iter().enumerate() {
        if !early {
            continue;
        }
        let moving = MovingFootprint {
            target: blocking.target,
            timed: &blocking.timed,
            footprint: scratch.footprints[op_offset],
        };
        for pass in &plan.passes[pair.earlier_pass + 1..pair.blocking_pass] {
            if footprint_relation_to_pass(plan, pass, &moving)? == PassRelation::Dependent {
                return Ok(None);
            }
        }
    }
    Ok(Some(SplitSelection {
        batches: first_batch..end_batch,
        ops: first_op..end_op,
        scissor,
    }))
}

fn leaf_slice_in_pass(leaf_ops: &Range<usize>, pass_ops: &Range<usize>) -> Range<usize> {
    leaf_ops.start.max(pass_ops.start)..leaf_ops.end.min(pass_ops.end)
}

fn close_early_dependencies(
    plan: &ExecutionPlan,
    pass_ops: Range<usize>,
    scratch: &mut SplitScratch,
) {
    let first_op = pass_ops.start;
    let footprints = &scratch.footprints;
    scratch.leaf_of_op.clear();
    scratch.leaf_of_op.resize(footprints.len(), None);
    for &leaf_index in &scratch.leaves_in_range {
        let slice = leaf_slice_in_pass(&plan.leaves[leaf_index].ops, &pass_ops);
        let leaf_offsets = (slice.start - first_op)..(slice.end - first_op);
        scratch.leaf_of_op[leaf_offsets].fill(Some(leaf_index));
    }
    scratch.pending.clear();
    scratch
        .pending
        .extend((0..footprints.len()).filter(|&op_offset| scratch.is_early[op_offset]));
    let mark = |op_offset: usize, is_early: &mut [bool], pending: &mut Vec<usize>| {
        if !is_early[op_offset] {
            is_early[op_offset] = true;
            pending.push(op_offset);
        }
    };
    while let Some(later) = scratch.pending.pop() {
        if let Some(leaf_index) = scratch.leaf_of_op[later] {
            let slice = leaf_slice_in_pass(&plan.leaves[leaf_index].ops, &pass_ops);
            for sibling in (slice.start - first_op)..(slice.end - first_op) {
                mark(sibling, &mut scratch.is_early, &mut scratch.pending);
            }
        }
        for earlier in 0..later {
            if !scratch.is_early[earlier] && ops_conflict(footprints[earlier], footprints[later]) {
                mark(earlier, &mut scratch.is_early, &mut scratch.pending);
            }
        }
    }
}

pub(super) fn try_split_geometry_pass(
    plan: &mut ExecutionPlan,
    pair: SplitPair,
    hoisted: &HoistedBackdrop<'_>,
    scratch: &mut SplitScratch,
) -> Result<SplitOutcome, DrawError> {
    let Some(selection) = select_early_ops(plan, pair, hoisted, scratch)? else {
        return Ok(SplitOutcome::NotSplit);
    };
    Ok(apply_geometry_split(plan, pair, &selection, scratch))
}

#[cfg(test)]
mod tests;
