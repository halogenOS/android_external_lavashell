// SPDX-License-Identifier: GPL-3.0-only
use super::leaf_cache::LoweredLeafOps;
use super::{ExecutionPlan, OpenPass, PlannedBatch};
use crate::blend::BlendMode;
use crate::geometry::PixelRect;
use crate::placement::Placement;
use crate::primitive::PrimitiveOp;
use std::ops::Range;

pub(super) fn push_batch_in(
    batches: &mut Vec<PlannedBatch>,
    first_batch: usize,
    ops: Range<usize>,
    blend: BlendMode,
    bounds: PixelRect,
    reads_destination: bool,
) {
    if batches.len() > first_batch
        && let Some(last) = batches.last_mut()
        && last.blend == blend
        && (blend.coverage_folds_into_source() || !last.bounds.shares_a_pixel_with(bounds))
    {
        last.bounds = last.bounds.union(bounds);
        last.ops.end = ops.end;
        last.reads_destination |= reads_destination;
    } else {
        batches.push(PlannedBatch {
            blend,
            bounds,
            ops,
            reads_destination,
        });
    }
}

impl ExecutionPlan {
    fn append_batch(
        &mut self,
        pass: &OpenPass,
        ops: Range<usize>,
        blend: BlendMode,
        bounds: PixelRect,
        reads_destination: bool,
    ) {
        push_batch_in(
            &mut self.batches,
            pass.first_batch,
            ops,
            blend,
            bounds,
            reads_destination,
        );
    }

    pub(super) fn push_visible_op(
        &mut self,
        bounds: Option<PixelRect>,
        scissor: PixelRect,
        op: impl FnOnce() -> PrimitiveOp,
        pass: &OpenPass,
    ) {
        let Some(bounds) = bounds.and_then(|bounds| bounds.intersect(scissor)) else {
            self.culled_count += 1;
            return;
        };
        let op = op();
        let blend = op.blend();
        let reads_destination = op.reads_destination();
        let start = self.push_direct_op(op);
        self.append_batch(pass, start..start + 1, blend, bounds, reads_destination);
    }

    pub(super) fn push_op(&mut self, op: PrimitiveOp, pass: &OpenPass) {
        let bounds = op.visible_bounds();
        self.push_visible_op(bounds, pass.scissor, || op, pass);
    }

    pub(super) fn push_cached_src_over_leaf(
        &mut self,
        leaf: LoweredLeafOps,
        shape_base: usize,
        outline_base: usize,
        placement: Placement,
        bounds: PixelRect,
        pass: &OpenPass,
    ) -> Option<usize> {
        let reads_destination = leaf.reads_destination();
        let (range, chunk_index) =
            self.push_cached_chunk(leaf, shape_base, outline_base, placement);
        if range.is_empty() {
            return None;
        }
        self.append_batch(pass, range, BlendMode::SrcOver, bounds, reads_destination);
        Some(chunk_index)
    }
}
