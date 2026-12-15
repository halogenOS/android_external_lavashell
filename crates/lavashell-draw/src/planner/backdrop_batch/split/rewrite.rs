// SPDX-License-Identifier: GPL-3.0-only
use super::compact::{CompactionScope, compact_direct_ops, direct_range_in_chunks};
use super::{SplitOutcome, SplitPair, SplitScratch, SplitSelection, leaf_slice_in_pass};
use crate::blend::BlendMode;
use crate::geometry::PixelRect;
use crate::planner::batches::push_batch_in;
use crate::planner::plan_ops::{OpChunk, push_direct_chunk};
use crate::planner::{ExecutionPlan, PassKind, PlannedBatch};
use crate::primitive::PrimitiveOp;
use std::ops::Range;

struct PartitionCursor {
    first_op: usize,
    early_next: usize,
    late_next: usize,
}

impl PartitionCursor {
    fn record_direct_op(
        &mut self,
        scratch: &mut SplitScratch,
        logical_pos: usize,
        direct_pos: usize,
    ) {
        let offset = logical_pos - self.first_op;
        let (target_next, target_chunks) = if scratch.is_early[offset] {
            (&mut self.early_next, &mut scratch.early_chunks)
        } else {
            (&mut self.late_next, &mut scratch.late_chunks)
        };
        let new_pos = *target_next;
        *target_next += 1;
        scratch.old_to_new[offset] = new_pos;
        push_direct_chunk(target_chunks, new_pos, direct_pos);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitBatchBuild {
    Built,
    Unsplittable,
}

fn build_chunk_batches(
    chunks: &[OpChunk],
    direct_ops: &[PrimitiveOp],
    scissor: PixelRect,
    batches: &mut Vec<PlannedBatch>,
) -> SplitBatchBuild {
    batches.clear();
    for chunk in chunks {
        match chunk {
            OpChunk::Direct { logical, direct } => {
                for (offset, op) in direct_ops[direct.clone()].iter().enumerate() {
                    let Some(bounds) = op
                        .visible_bounds()
                        .and_then(|bounds| bounds.intersect(scissor))
                    else {
                        return SplitBatchBuild::Unsplittable;
                    };
                    let end = logical.start + offset + 1;
                    push_batch_in(
                        batches,
                        0,
                        end - 1..end,
                        op.blend(),
                        bounds,
                        op.reads_destination(),
                    );
                }
            }
            OpChunk::CachedLeaf {
                logical,
                leaf,
                placement,
                ..
            } => {
                let summary = leaf.ops_summary();
                let Some(bounds) = summary
                    .all_visible_bounds
                    .and_then(|local| placement.device_rect(local).intersect(scissor))
                else {
                    return SplitBatchBuild::Unsplittable;
                };
                push_batch_in(
                    batches,
                    0,
                    logical.clone(),
                    BlendMode::SrcOver,
                    bounds,
                    summary.reads_destination,
                );
            }
        }
    }
    SplitBatchBuild::Built
}

fn slice_chunk_outside(
    chunk: &OpChunk,
    direct_ops: &mut Vec<PrimitiveOp>,
    range: Range<usize>,
) -> Option<OpChunk> {
    if range.is_empty() {
        return None;
    }
    match chunk {
        OpChunk::Direct { logical, direct } => {
            let start_offset = range.start - logical.start;
            let end_offset = range.end - logical.start;
            Some(OpChunk::Direct {
                logical: range,
                direct: (direct.start + start_offset)..(direct.start + end_offset),
            })
        }
        OpChunk::CachedLeaf { .. } => {
            let direct_start = direct_ops.len();
            chunk.append_rebased_slice(range.clone(), direct_ops);
            Some(OpChunk::Direct {
                logical: range,
                direct: direct_start..direct_ops.len(),
            })
        }
    }
}

fn partition_split_chunks(
    plan: &mut ExecutionPlan,
    chunk_range: Range<usize>,
    ops: Range<usize>,
    early_count: usize,
    scratch: &mut SplitScratch,
) {
    let (first_op, end_op) = (ops.start, ops.end);
    let mut cursor = PartitionCursor {
        first_op,
        early_next: first_op,
        late_next: first_op + early_count,
    };
    for chunk_idx in chunk_range {
        let chunk = &plan.op_chunks[chunk_idx];
        let seg_start = chunk.logical_start().max(first_op);
        let seg_end = chunk.logical_end().min(end_op);
        if let OpChunk::CachedLeaf {
            logical,
            leaf_index,
            leaf,
            shape_base,
            outline_base,
            placement,
        } = chunk
            && seg_start == logical.start
            && seg_end == logical.end
            && (plan.leaves.get(*leaf_index)).is_some_and(|planned| planned.ops == *logical)
        {
            let first_early = scratch.is_early[seg_start - first_op];
            let uniform = scratch.is_early[seg_start - first_op..seg_end - first_op]
                .iter()
                .all(|&early| early == first_early);
            if uniform {
                let len = seg_end - seg_start;
                let (target_next, target_chunks) = if first_early {
                    (&mut cursor.early_next, &mut scratch.early_chunks)
                } else {
                    (&mut cursor.late_next, &mut scratch.late_chunks)
                };
                let new_start = *target_next;
                *target_next += len;
                for offset in 0..len {
                    scratch.old_to_new[(seg_start - first_op) + offset] = new_start + offset;
                }
                target_chunks.push(OpChunk::CachedLeaf {
                    logical: new_start..new_start + len,
                    leaf_index: *leaf_index,
                    leaf: leaf.clone(),
                    shape_base: *shape_base,
                    outline_base: *outline_base,
                    placement: *placement,
                });
                continue;
            }
        }
        match chunk {
            OpChunk::Direct { logical, direct } => {
                for logical_pos in seg_start..seg_end {
                    let direct_pos = direct.start + (logical_pos - logical.start);
                    cursor.record_direct_op(scratch, logical_pos, direct_pos);
                }
            }
            OpChunk::CachedLeaf { .. } => {
                let direct_start = plan.direct_ops.len();
                chunk.append_rebased_slice(seg_start..seg_end, &mut plan.direct_ops);
                for (offset, logical_pos) in (seg_start..seg_end).enumerate() {
                    cursor.record_direct_op(scratch, logical_pos, direct_start + offset);
                }
            }
        }
    }
}

fn sync_cached_leaf_chunks(plan: &mut ExecutionPlan) {
    for leaf in &mut plan.leaves {
        leaf.cached_chunk = None;
    }
    let mut has_cached_chunks = false;
    let mut leaf_cursor = 0;
    for (chunk_index, chunk) in plan.op_chunks.iter_mut().enumerate() {
        let OpChunk::CachedLeaf {
            logical,
            leaf_index,
            ..
        } = chunk
        else {
            continue;
        };
        has_cached_chunks = true;
        while leaf_cursor < plan.leaves.len()
            && (
                plan.leaves[leaf_cursor].ops.start,
                plan.leaves[leaf_cursor].ops.end,
            ) < (logical.start, logical.end)
        {
            leaf_cursor += 1;
        }
        if let Some(leaf) = plan.leaves.get_mut(leaf_cursor)
            && leaf.ops == *logical
        {
            *leaf_index = leaf_cursor;
            leaf.cached_chunk = Some(chunk_index);
            leaf_cursor += 1;
        }
    }
    plan.has_cached_chunks = has_cached_chunks;
}

fn updated_leaf_ops(
    leaf_ops: &Range<usize>,
    pass_ops: &Range<usize>,
    old_to_new: &[usize],
) -> Range<usize> {
    let slice = leaf_slice_in_pass(leaf_ops, pass_ops);
    let new_start = old_to_new[slice.start - pass_ops.start];
    let middle = new_start..new_start + slice.len();
    let before = leaf_ops.start..slice.start;
    let after = slice.end..leaf_ops.end;
    let joins_before = before.is_empty() || before.end == middle.start;
    let joins_after = after.is_empty() || middle.end == after.start;
    if joins_before && joins_after {
        let start = if before.is_empty() {
            middle.start
        } else {
            before.start
        };
        let end = if after.is_empty() {
            middle.end
        } else {
            after.end
        };
        start..end
    } else if !before.is_empty() && before.len() >= middle.len() {
        before
    } else if !after.is_empty() && after.len() >= middle.len() {
        after
    } else {
        middle
    }
}

fn update_split_leaves(plan: &mut ExecutionPlan, pass_ops: &Range<usize>, scratch: &SplitScratch) {
    for &leaf_index in &scratch.leaves_in_range {
        let leaf = &mut plan.leaves[leaf_index];
        let old_len = leaf.ops.len();
        leaf.ops = updated_leaf_ops(&leaf.ops, pass_ops, &scratch.old_to_new);
        if leaf.ops.len() != old_len {
            leaf.lowering = None;
        }
    }
    if !scratch.leaves_in_range.is_empty() {
        plan.leaves
            .sort_by_key(|leaf| (leaf.ops.start, leaf.ops.end));
    }
    sync_cached_leaf_chunks(plan);
}

fn update_split_passes(
    plan: &mut ExecutionPlan,
    pair: SplitPair,
    batches: Range<usize>,
    early: (usize, bool),
    late: (usize, bool),
) -> SplitOutcome {
    let (first_batch, end_batch) = (batches.start, batches.end);
    let (early_batch_count, early_reads_destination) = early;
    let (late_batch_count, late_reads_destination) = late;
    let old_batch_count = end_batch - first_batch;
    let new_batch_count = early_batch_count + late_batch_count;
    if let PassKind::Geometry(earlier) = &mut plan.passes[pair.earlier_pass] {
        earlier.batches.end = first_batch + early_batch_count;
        earlier.reads_destination |= early_reads_destination;
    }
    if let PassKind::Geometry(blocking) = &mut plan.passes[pair.blocking_pass] {
        blocking.batches = (first_batch + early_batch_count)..(first_batch + new_batch_count);
        blocking.reads_destination = late_reads_destination;
    }
    for (pass_index, pass) in plan.passes.iter_mut().enumerate() {
        if pass_index == pair.earlier_pass || pass_index == pair.blocking_pass {
            continue;
        }
        if let PassKind::Geometry(geometry) = pass
            && geometry.batches.start >= end_batch
        {
            geometry.batches = (geometry.batches.start - old_batch_count + new_batch_count)
                ..(geometry.batches.end - old_batch_count + new_batch_count);
        }
    }
    if late_batch_count == 0 {
        drop(plan.passes.remove(pair.blocking_pass));
        SplitOutcome::BlockingPassRemoved
    } else {
        SplitOutcome::BlockingPassKept
    }
}

pub(super) fn apply_geometry_split(
    plan: &mut ExecutionPlan,
    pair: SplitPair,
    selection: &SplitSelection,
    scratch: &mut SplitScratch,
) -> SplitOutcome {
    let (first_batch, end_batch) = (selection.batches.start, selection.batches.end);
    let (first_op, end_op) = (selection.ops.start, selection.ops.end);
    let Some(first_chunk) = plan.chunk_index_for(first_op) else {
        return SplitOutcome::NotSplit;
    };
    let Some(last_chunk) = plan.chunk_index_for(end_op - 1) else {
        return SplitOutcome::NotSplit;
    };
    let early_count = scratch.is_early.iter().filter(|&&early| early).count();
    scratch.old_to_new.clear();
    scratch.old_to_new.resize(end_op - first_op, 0);
    scratch.early_chunks.clear();
    scratch.late_chunks.clear();
    scratch.replacement_chunks.clear();
    let direct_ops_before = plan.direct_ops.len();
    let split_direct = direct_range_in_chunks(&plan.op_chunks, first_chunk, last_chunk);
    let prefix = slice_chunk_outside(
        &plan.op_chunks[first_chunk],
        &mut plan.direct_ops,
        plan.op_chunks[first_chunk].logical_start()..first_op,
    );
    let suffix = slice_chunk_outside(
        &plan.op_chunks[last_chunk],
        &mut plan.direct_ops,
        end_op..plan.op_chunks[last_chunk].logical_end(),
    );
    partition_split_chunks(
        plan,
        first_chunk..(last_chunk + 1),
        first_op..end_op,
        early_count,
        scratch,
    );
    if build_chunk_batches(
        &scratch.early_chunks,
        &plan.direct_ops,
        selection.scissor,
        &mut scratch.early_batches,
    ) == SplitBatchBuild::Unsplittable
        || build_chunk_batches(
            &scratch.late_chunks,
            &plan.direct_ops,
            selection.scissor,
            &mut scratch.late_batches,
        ) == SplitBatchBuild::Unsplittable
    {
        plan.direct_ops.truncate(direct_ops_before);
        scratch.early_chunks.clear();
        scratch.late_chunks.clear();
        return SplitOutcome::NotSplit;
    }
    scratch.replacement_chunks.extend(prefix);
    scratch.replacement_chunks.append(&mut scratch.early_chunks);
    scratch.replacement_chunks.append(&mut scratch.late_chunks);
    scratch.replacement_chunks.extend(suffix);
    let spliced_end = first_chunk + scratch.replacement_chunks.len();
    drop(plan.op_chunks.splice(
        first_chunk..=last_chunk,
        scratch.replacement_chunks.drain(..),
    ));
    compact_direct_ops(
        plan,
        CompactionScope {
            first_chunk,
            spliced_end,
            split_direct,
            direct_ops_before,
        },
        scratch,
    );
    drop(plan.materialized_ops.take());
    let early_reads_destination = scratch
        .early_batches
        .iter()
        .any(|batch| batch.reads_destination);
    let late_reads_destination = scratch
        .late_batches
        .iter()
        .any(|batch| batch.reads_destination);
    let early_batch_count = scratch.early_batches.len();
    let late_batch_count = scratch.late_batches.len();
    update_split_leaves(plan, &selection.ops, scratch);
    drop(
        plan.batches.splice(
            first_batch..end_batch,
            scratch
                .early_batches
                .drain(..)
                .chain(scratch.late_batches.drain(..)),
        ),
    );
    update_split_passes(
        plan,
        pair,
        first_batch..end_batch,
        (early_batch_count, early_reads_destination),
        (late_batch_count, late_reads_destination),
    )
}
