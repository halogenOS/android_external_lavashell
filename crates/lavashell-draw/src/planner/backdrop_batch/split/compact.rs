// SPDX-License-Identifier: GPL-3.0-only
use super::SplitScratch;
use crate::planner::ExecutionPlan;
use crate::planner::plan_ops::OpChunk;
use crate::primitive::PrimitiveOp;
use std::ops::Range;

pub(super) struct CompactionScope {
    pub(super) first_chunk: usize,
    pub(super) spliced_end: usize,
    pub(super) split_direct: Range<usize>,
    pub(super) direct_ops_before: usize,
}

pub(super) fn direct_range_in_chunks(
    chunks: &[OpChunk],
    first_chunk: usize,
    last_chunk: usize,
) -> Range<usize> {
    let mut direct_start = None;
    let mut direct_end = 0;
    for chunk in &chunks[first_chunk..=last_chunk] {
        if let OpChunk::Direct { direct, .. } = chunk {
            if direct_start.is_none() {
                direct_start = Some(direct.start);
            }
            direct_end = direct.end;
        }
    }
    if let Some(start) = direct_start {
        return start..direct_end;
    }
    let boundary = chunks[..first_chunk]
        .iter()
        .rev()
        .find_map(|chunk| match chunk {
            OpChunk::Direct { direct, .. } => Some(direct.end),
            OpChunk::CachedLeaf { .. } => None,
        })
        .unwrap_or(0);
    boundary..boundary
}

fn reorder_direct_ops_in_place(ops: &mut [PrimitiveOp], source_for_dest: &mut [usize]) {
    for start in 0..source_for_dest.len() {
        let mut current = start;
        while source_for_dest[current] != start {
            let next = source_for_dest[current];
            ops.swap(current, next);
            source_for_dest[current] = current;
            current = next;
        }
        source_for_dest[current] = current;
    }
}

fn try_merge_with_previous_direct(
    chunks: &mut [OpChunk],
    write_chunk: usize,
    logical: &Range<usize>,
    direct: &Range<usize>,
) -> bool {
    if write_chunk == 0 {
        return false;
    }
    if let OpChunk::Direct {
        logical: prev_logical,
        direct: prev_direct,
    } = &mut chunks[write_chunk - 1]
        && prev_logical.end == logical.start
        && prev_direct.end == direct.start
    {
        prev_logical.end = logical.end;
        prev_direct.end = direct.end;
        return true;
    }
    false
}

fn coalesce_direct_chunks(chunks: &mut Vec<OpChunk>, start: usize, end: usize) {
    let mut write_chunk = start;
    for read_chunk in start..end {
        if let OpChunk::Direct { logical, direct } = &chunks[read_chunk] {
            let logical_range = logical.clone();
            let direct_range = direct.clone();
            if try_merge_with_previous_direct(chunks, write_chunk, &logical_range, &direct_range) {
                continue;
            }
        }
        if write_chunk != read_chunk {
            chunks.swap(write_chunk, read_chunk);
        }
        write_chunk += 1;
    }
    drop(chunks.drain(write_chunk..end));
}

pub(super) fn compact_direct_ops(
    plan: &mut ExecutionPlan,
    scope: CompactionScope,
    scratch: &mut SplitScratch,
) {
    if plan.direct_ops.len() == scope.direct_ops_before {
        if !scope.split_direct.is_empty() {
            let mut next_direct = scope.split_direct.start;
            scratch.pending.clear();
            for chunk in &mut plan.op_chunks[scope.first_chunk..scope.spliced_end] {
                if let OpChunk::Direct { direct, .. } = chunk {
                    let len = direct.len();
                    for old_direct in direct.clone() {
                        scratch.pending.push(old_direct - scope.split_direct.start);
                    }
                    *direct = next_direct..next_direct + len;
                    next_direct += len;
                }
            }
            reorder_direct_ops_in_place(
                &mut plan.direct_ops[scope.split_direct],
                &mut scratch.pending,
            );
            scratch.pending.clear();
        }
        let coalesce_end = (scope.spliced_end + 1).min(plan.op_chunks.len());
        coalesce_direct_chunks(&mut plan.op_chunks, scope.first_chunk, coalesce_end);
        return;
    }
    let direct_base = scope.split_direct.start;
    scratch.taken_ops.clear();
    scratch
        .taken_ops
        .extend(plan.direct_ops.drain(direct_base..).map(Some));
    let mut write_chunk = scope.first_chunk;
    for read_chunk in scope.first_chunk..plan.op_chunks.len() {
        if let OpChunk::Direct { logical, direct } = &plan.op_chunks[read_chunk] {
            let logical_range = logical.clone();
            let direct_range = direct.clone();
            let direct_start = plan.direct_ops.len();
            for old_direct in direct_range {
                if let Some(op) = scratch.taken_ops[old_direct - direct_base].take() {
                    plan.direct_ops.push(op);
                }
            }
            let new_direct = direct_start..plan.direct_ops.len();
            if try_merge_with_previous_direct(
                &mut plan.op_chunks,
                write_chunk,
                &logical_range,
                &new_direct,
            ) {
                continue;
            }
            plan.op_chunks[read_chunk] = OpChunk::Direct {
                logical: logical_range,
                direct: new_direct,
            };
        }
        if write_chunk != read_chunk {
            plan.op_chunks.swap(write_chunk, read_chunk);
        }
        write_chunk += 1;
    }
    plan.op_chunks.truncate(write_chunk);
    scratch.taken_ops.clear();
}
