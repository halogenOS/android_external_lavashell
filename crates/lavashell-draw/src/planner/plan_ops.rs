// SPDX-License-Identifier: GPL-3.0-only
use super::leaf_cache::LoweredLeafOps;
use super::{ExecutionPlan, GeometryPass, PassKind, PlannedBatch, PlannedLeaf, PlannerMetrics};
use crate::DrawError;
use crate::geometry::{PixelExtent, PixelRect};
use crate::placement::Placement;
use crate::primitive::PrimitiveOp;
use crate::shape::ShapeArena;
use std::ops::Range;
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub(super) enum OpChunk {
    Direct {
        logical: Range<usize>,
        direct: Range<usize>,
    },
    CachedLeaf {
        logical: Range<usize>,
        leaf_index: usize,
        leaf: LoweredLeafOps,
        shape_base: usize,
        outline_base: usize,
        placement: Placement,
    },
}

impl OpChunk {
    pub(super) const fn logical_start(&self) -> usize {
        match self {
            Self::Direct { logical, .. } | Self::CachedLeaf { logical, .. } => logical.start,
        }
    }

    pub(super) const fn logical_end(&self) -> usize {
        match self {
            Self::Direct { logical, .. } | Self::CachedLeaf { logical, .. } => logical.end,
        }
    }

    pub(super) fn append_rebased_slice(&self, range: Range<usize>, out: &mut Vec<PrimitiveOp>) {
        if let Self::CachedLeaf {
            logical,
            leaf,
            shape_base,
            outline_base,
            placement,
            ..
        } = self
        {
            let start = range.start - logical.start;
            let end = range.end - logical.start;
            out.extend(
                leaf.ops()[start..end]
                    .iter()
                    .map(|op| op.rebased(*shape_base, *outline_base, *placement)),
            );
        }
    }
}

pub(super) fn push_direct_chunk(
    chunks: &mut Vec<OpChunk>,
    logical_index: usize,
    direct_index: usize,
) {
    if let Some(OpChunk::Direct { logical, direct }) = chunks.last_mut()
        && logical.end == logical_index
        && direct.end == direct_index
    {
        logical.end += 1;
        direct.end += 1;
    } else {
        chunks.push(OpChunk::Direct {
            logical: logical_index..logical_index + 1,
            direct: direct_index..direct_index + 1,
        });
    }
}

#[derive(Clone, Copy, Debug)]
pub enum PlanLeafOps<'plan> {
    Direct(&'plan [PrimitiveOp]),
    Shared {
        leaf: &'plan LoweredLeafOps,
        shape_base: usize,
        outline_base: usize,
        placement: Placement,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum BatchOpSegment<'plan> {
    Direct {
        op_start: usize,
        ops: &'plan [PrimitiveOp],
    },
    SharedLeaf {
        leaf_index: usize,
        leaf: &'plan LoweredLeafOps,
        shape_base: usize,
        outline_base: usize,
        placement: Placement,
    },
    SharedSlice {
        op_start: usize,
        slice_start: usize,
        leaf: &'plan LoweredLeafOps,
        shape_base: usize,
        outline_base: usize,
        placement: Placement,
        len: usize,
    },
}

impl<'plan> BatchOpSegment<'plan> {
    #[must_use]
    pub fn ops(&self) -> &'plan [PrimitiveOp] {
        match self {
            Self::Direct { ops, .. } => ops,
            Self::SharedLeaf { leaf, .. } => leaf.ops(),
            Self::SharedSlice {
                slice_start,
                leaf,
                len,
                ..
            } => &leaf.ops()[*slice_start..*slice_start + *len],
        }
    }

    #[must_use]
    pub fn op_placement(&self, op: &PrimitiveOp) -> Placement {
        match self {
            Self::Direct { .. } => op.placement(),
            Self::SharedLeaf { placement, .. } | Self::SharedSlice { placement, .. } => *placement,
        }
    }

    #[must_use]
    pub const fn shared_leaf(&self) -> Option<&'plan LoweredLeafOps> {
        match self {
            Self::Direct { .. } => None,
            Self::SharedLeaf { leaf, .. } | Self::SharedSlice { leaf, .. } => Some(leaf),
        }
    }
}

pub struct BatchOpSegments<'plan> {
    plan: &'plan ExecutionPlan,
    remaining: Range<usize>,
    chunk_index: usize,
}

impl<'plan> Iterator for BatchOpSegments<'plan> {
    type Item = BatchOpSegment<'plan>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining.is_empty() {
            return None;
        }
        let chunk = self.plan.op_chunks.get(self.chunk_index)?;
        let seg_start = self.remaining.start.max(chunk.logical_start());
        let seg_end = self.remaining.end.min(chunk.logical_end());
        self.remaining.start = seg_end;
        if seg_end == chunk.logical_end() {
            self.chunk_index += 1;
        }
        let offset = seg_start - chunk.logical_start();
        let len = seg_end - seg_start;
        Some(match chunk {
            OpChunk::Direct { direct, .. } => BatchOpSegment::Direct {
                op_start: seg_start,
                ops: &self.plan.direct_ops[direct.start + offset..direct.start + offset + len],
            },
            OpChunk::CachedLeaf {
                logical,
                leaf_index,
                leaf,
                shape_base,
                outline_base,
                placement,
            } => {
                if seg_start == logical.start && seg_end == logical.end {
                    BatchOpSegment::SharedLeaf {
                        leaf_index: *leaf_index,
                        leaf,
                        shape_base: *shape_base,
                        outline_base: *outline_base,
                        placement: *placement,
                    }
                } else {
                    BatchOpSegment::SharedSlice {
                        op_start: seg_start,
                        slice_start: offset,
                        leaf,
                        shape_base: *shape_base,
                        outline_base: *outline_base,
                        placement: *placement,
                        len,
                    }
                }
            }
        })
    }
}

impl PartialEq for ExecutionPlan {
    fn eq(&self, other: &Self) -> bool {
        self.extent == other.extent
            && self.scissor == other.scissor
            && self.passes == other.passes
            && self.batches == other.batches
            && self.leaves == other.leaves
            && self.shapes == other.shapes
            && self.culled_count == other.culled_count
            && self.folded_groups == other.folded_groups
            && self.op_count == other.op_count
            && self.ops() == other.ops()
    }
}

impl ExecutionPlan {
    #[must_use]
    pub fn empty(extent: PixelExtent) -> Self {
        Self {
            extent,
            scissor: None,
            passes: Vec::new(),
            batches: Vec::new(),
            direct_ops: Vec::new(),
            op_chunks: Vec::new(),
            op_count: 0,
            has_cached_chunks: false,
            materialized_ops: OnceLock::new(),
            leaves: Vec::new(),
            shapes: ShapeArena::default(),
            culled_count: 0,
            folded_groups: 0,
        }
    }

    pub(super) fn clear(&mut self, extent: PixelExtent) {
        self.extent = extent;
        self.scissor = None;
        self.passes.clear();
        self.batches.clear();
        self.direct_ops.clear();
        self.op_chunks.clear();
        self.op_count = 0;
        self.has_cached_chunks = false;
        drop(self.materialized_ops.take());
        self.leaves.clear();
        self.shapes.clear();
        self.culled_count = 0;
        self.folded_groups = 0;
    }

    #[must_use]
    pub const fn extent(&self) -> PixelExtent {
        self.extent
    }

    #[must_use]
    pub const fn scissor(&self) -> Option<PixelRect> {
        self.scissor
    }

    #[must_use]
    pub fn passes(&self) -> &[PassKind] {
        &self.passes
    }

    #[must_use]
    pub fn batches_of(&self, pass: &GeometryPass) -> &[PlannedBatch] {
        &self.batches[pass.batches.clone()]
    }

    #[must_use]
    pub fn leaves(&self) -> &[PlannedLeaf] {
        &self.leaves
    }

    #[must_use]
    pub const fn shapes(&self) -> &ShapeArena {
        &self.shapes
    }

    #[must_use]
    pub fn offscreen_target_count(&self) -> usize {
        (self.passes.iter())
            .map(|pass| pass.deepest_target().slot())
            .max()
            .unwrap_or(0)
    }

    pub fn check_target_extent(&self, target: PixelExtent) -> Result<(), DrawError> {
        self.extent.require_target(target)
    }

    #[must_use]
    pub fn metrics(&self) -> PlannerMetrics {
        PlannerMetrics {
            pass_count: self.passes.len(),
            batch_count: self.batches.len(),
            primitive_count: self.op_count,
            culled_count: self.culled_count,
            folded_groups: self.folded_groups,
            offscreen_targets: self.offscreen_target_count(),
        }
    }

    pub(super) fn push_direct_op(&mut self, op: PrimitiveOp) -> usize {
        let logical_index = self.op_count;
        let direct_index = self.direct_ops.len();
        self.direct_ops.push(op);
        push_direct_chunk(&mut self.op_chunks, logical_index, direct_index);
        self.op_count += 1;
        logical_index
    }

    pub(super) fn push_cached_chunk(
        &mut self,
        leaf: LoweredLeafOps,
        shape_base: usize,
        outline_base: usize,
        placement: Placement,
    ) -> (Range<usize>, usize) {
        let start = self.op_count;
        let end = start + leaf.ops().len();
        let chunk_index = self.op_chunks.len();
        let leaf_index = self.leaves.len();
        if start < end {
            self.op_chunks.push(OpChunk::CachedLeaf {
                logical: start..end,
                leaf_index,
                leaf,
                shape_base,
                outline_base,
                placement,
            });
            self.op_count = end;
            self.has_cached_chunks = true;
        }
        (start..end, chunk_index)
    }

    pub(super) fn chunk_index_for(&self, op_index: usize) -> Option<usize> {
        let next = self
            .op_chunks
            .partition_point(|chunk| chunk.logical_start() <= op_index);
        let index = next.checked_sub(1)?;
        (op_index < self.op_chunks[index].logical_end()).then_some(index)
    }

    pub(super) fn materialize_ops(&self) -> Vec<PrimitiveOp> {
        let mut materialized = Vec::with_capacity(self.op_count);
        for chunk in &self.op_chunks {
            match chunk {
                OpChunk::Direct { direct, .. } => {
                    materialized.extend_from_slice(&self.direct_ops[direct.clone()]);
                }
                OpChunk::CachedLeaf { logical, .. } => {
                    chunk.append_rebased_slice(logical.clone(), &mut materialized);
                }
            }
        }
        materialized
    }

    #[must_use]
    pub fn ops(&self) -> &[PrimitiveOp] {
        if !self.has_cached_chunks {
            return &self.direct_ops;
        }
        self.materialized_ops
            .get_or_init(|| self.materialize_ops())
            .as_slice()
    }

    #[must_use]
    pub fn ops_of(&self, batch: &PlannedBatch) -> &[PrimitiveOp] {
        &self.ops()[batch.ops.clone()]
    }

    #[must_use]
    pub fn leaf_ops(&self, leaf: &PlannedLeaf) -> PlanLeafOps<'_> {
        if let Some(chunk_index) = leaf.cached_chunk
            && let Some(OpChunk::CachedLeaf {
                logical,
                leaf: shared,
                shape_base,
                outline_base,
                placement,
                ..
            }) = self.op_chunks.get(chunk_index)
            && *logical == leaf.ops
        {
            return PlanLeafOps::Shared {
                leaf: shared,
                shape_base: *shape_base,
                outline_base: *outline_base,
                placement: *placement,
            };
        }
        if !self.has_cached_chunks {
            return PlanLeafOps::Direct(&self.direct_ops[leaf.ops.clone()]);
        }
        if leaf.ops.is_empty() {
            return PlanLeafOps::Direct(&[]);
        }
        if let Some(chunk_index) = self.chunk_index_for(leaf.ops.start)
            && let OpChunk::Direct { logical, direct } = &self.op_chunks[chunk_index]
            && leaf.ops.end <= logical.end
        {
            let start = direct.start + (leaf.ops.start - logical.start);
            let end = direct.start + (leaf.ops.end - logical.start);
            return PlanLeafOps::Direct(&self.direct_ops[start..end]);
        }
        PlanLeafOps::Direct(&self.ops()[leaf.ops.clone()])
    }

    #[must_use]
    pub fn batch_segments(&self, batch: &PlannedBatch) -> BatchOpSegments<'_> {
        self.op_segments(batch.ops.clone())
    }

    #[must_use]
    pub fn any_batch_op(
        &self,
        batch: &PlannedBatch,
        mut predicate: impl FnMut(&PrimitiveOp) -> bool,
    ) -> bool {
        self.batch_segments(batch)
            .any(|segment| segment.ops().iter().any(&mut predicate))
    }

    pub(super) fn geometry_needed_before(
        &self,
        batches: Range<usize>,
        scissor: PixelRect,
        mut needed: PixelRect,
        extent: PixelExtent,
    ) -> Result<PixelRect, DrawError> {
        for batch in &self.batches[batches] {
            if !batch.reads_destination {
                continue;
            }
            for segment in self.batch_segments(batch) {
                if segment
                    .shared_leaf()
                    .is_some_and(|leaf| !leaf.reads_destination())
                {
                    continue;
                }
                for op in segment.ops() {
                    needed = op.needed_before_with_placement(
                        segment.op_placement(op),
                        needed,
                        scissor,
                        extent,
                    )?;
                }
            }
        }
        Ok(needed)
    }

    pub(super) fn op_segments(&self, range: Range<usize>) -> BatchOpSegments<'_> {
        let chunk_index = if range.is_empty() {
            self.op_chunks.len()
        } else {
            self.chunk_index_for(range.start)
                .unwrap_or(self.op_chunks.len())
        };
        BatchOpSegments {
            plan: self,
            remaining: range,
            chunk_index,
        }
    }
}
