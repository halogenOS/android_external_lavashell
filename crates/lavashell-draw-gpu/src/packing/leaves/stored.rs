// SPDX-License-Identifier: GPL-3.0-only
use crate::error::GpuDrawError;
use lavashell_draw::{
    DrawError, ExecutionPlan, LoweredLeafOps, Placement, PlanLeafOps, PlannedLeaf, PrimitiveOp,
    ShapeArena,
};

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
