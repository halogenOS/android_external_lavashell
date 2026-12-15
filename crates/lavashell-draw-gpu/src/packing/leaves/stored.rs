// SPDX-License-Identifier: GPL-3.0-only
use super::LeafOpPieces;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::drawn_quads::DrawnQuads;
use crate::packing::geometry::{piece_source, ramp_piece_blend};
use crate::packing::runs::{PieceBlend, PieceSource};
use lavashell_draw::{
    BlendMode, DrawError, ExecutionPlan, LoweredLeafOps, Placement, PlanLeafOps, PlannedLeaf,
    PrimitiveOp, ShapeArena,
};
use lavashell_draw_shaders::{Coverage, ShaderFeatures};
use std::ops::Range;

#[derive(Clone, Debug)]
pub(super) enum StoredLeafOps {
    Shared {
        leaf: LoweredLeafOps,
        placement: Placement,
    },
    Owned {
        ops: Vec<PrimitiveOp>,
        shapes: ShapeArena,
    },
}

impl StoredLeafOps {
    pub(super) fn from_plan(
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
    ) -> Result<Self, GpuDrawError> {
        match plan.leaf_ops(leaf) {
            PlanLeafOps::Shared {
                leaf: shared,
                placement,
                ..
            } => Ok(Self::Shared {
                leaf: shared.clone(),
                placement,
            }),
            PlanLeafOps::Direct(ops) => Ok(Self::Owned {
                ops: ops.to_vec(),
                shapes: plan
                    .shapes()
                    .snapshot(leaf.shapes(), leaf.outline_clips())
                    .ok_or(DrawError::MissingShape)?,
            }),
        }
    }

    pub(super) fn ops(&self) -> &[PrimitiveOp] {
        match self {
            Self::Shared { leaf, .. } => leaf.ops(),
            Self::Owned { ops, .. } => ops,
        }
    }

    pub(super) fn shapes(&self) -> &ShapeArena {
        match self {
            Self::Shared { leaf, .. } => leaf.shapes(),
            Self::Owned { shapes, .. } => shapes,
        }
    }

    pub(super) const fn op_placement(&self, op: &PrimitiveOp) -> Placement {
        match self {
            Self::Shared { placement, .. } => *placement,
            Self::Owned { .. } => op.placement(),
        }
    }

    pub(super) fn all_have_placement(&self, target: Placement) -> bool {
        match self {
            Self::Shared { leaf, placement } => !leaf.ops().is_empty() && *placement == target,
            Self::Owned { ops, .. } => {
                !ops.is_empty() && ops.iter().all(|op| op.placement() == target)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct PlanLeafView<'plan> {
    inner: PlanLeafOps<'plan>,
}

impl<'plan> PlanLeafView<'plan> {
    pub(super) fn of(plan: &'plan ExecutionPlan, leaf: &PlannedLeaf) -> Self {
        Self {
            inner: plan.leaf_ops(leaf),
        }
    }

    pub(super) fn ops(self) -> &'plan [PrimitiveOp] {
        match self.inner {
            PlanLeafOps::Direct(ops) => ops,
            PlanLeafOps::Shared { leaf, .. } => leaf.ops(),
        }
    }

    pub(super) fn shapes<'a>(self, frame_shapes: &'a ShapeArena) -> &'a ShapeArena
    where
        'plan: 'a,
    {
        match self.inner {
            PlanLeafOps::Direct(_) => frame_shapes,
            PlanLeafOps::Shared { leaf, .. } => leaf.shapes(),
        }
    }

    pub(super) const fn op_placement(self, op: &PrimitiveOp) -> Placement {
        match self.inner {
            PlanLeafOps::Direct(_) => op.placement(),
            PlanLeafOps::Shared { placement, .. } => placement,
        }
    }

    pub(super) fn with_packed_op<T>(
        self,
        index: usize,
        use_op: impl FnOnce(&PrimitiveOp) -> T,
    ) -> T {
        match self.inner {
            PlanLeafOps::Direct(ops) => use_op(&ops[index]),
            PlanLeafOps::Shared {
                leaf,
                shape_base,
                outline_base,
                placement,
            } => {
                let rebased = leaf.ops()[index].rebased(shape_base, outline_base, placement);
                use_op(&rebased)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::packing) struct CachedLeafRunPiece<Sampling> {
    pub(in crate::packing) coverage: Coverage,
    pub(in crate::packing) overwrite_if_src_or_src_over: bool,
    pub(in crate::packing) source: PieceSource<Sampling>,
    pub(in crate::packing) drawn: DrawnQuads,
    pub(in crate::packing) instances: Range<u32>,
    pub(in crate::packing) needs: ShaderFeatures,
}

pub(super) fn build_cached_run_pieces<Sampling: ExternalSamplingKey>(
    ops: &[PrimitiveOp],
    pieces: &LeafOpPieces<Sampling>,
) -> Box<[CachedLeafRunPiece<Sampling>]> {
    let mut cached = Vec::with_capacity(pieces.total_pieces());
    for (op, op_pieces) in ops.iter().zip(pieces.iter()) {
        for piece in op_pieces {
            let needs = piece.needs.shader_features();
            let overwrite_if_src_or_src_over =
                ramp_piece_blend(op, BlendMode::SrcOver, piece, needs) == PieceBlend::Overwrite;
            cached.push(CachedLeafRunPiece {
                coverage: piece.coverage,
                overwrite_if_src_or_src_over,
                source: piece_source(op.paint(), piece.mask, piece.image.clone()),
                drawn: piece.drawn.clone(),
                instances: piece.instances.clone(),
                needs,
            });
        }
    }
    cached.into_boxed_slice()
}
