// SPDX-License-Identifier: GPL-3.0-only
use super::similarity::{SimilarityLeafState, SimilarityReuse};
use super::{CachedEmission, CachedLoweredLeaf, LoweredLeafOps};
use crate::DrawError;
use crate::blend::BlendMode;
use crate::geometry::AffineTransform;
use crate::placement::Placement;
use crate::planner::{ExecutionPlan, OpenPass};
use crate::primitive::{LoweringScope, PathCache, PrimitiveOp};
use crate::scene::{CommandKind, RetainedLeaf, SceneCommands, SceneItem, SceneScope};
use crate::shape::{LocalShapeArena, ShapeArena};

#[derive(Clone, Copy)]
pub(super) struct EmittedOps<'a> {
    pub(super) lowered: &'a LoweredLeafOps,
    pub(super) shape_base: usize,
    pub(super) outline_base: usize,
}

pub(super) fn emit_ops_with_lowering(
    emitted: EmittedOps<'_>,
    placement: Placement,
    plan: &mut ExecutionPlan,
    pass: &OpenPass,
) -> CachedEmission {
    let EmittedOps {
        lowered,
        shape_base,
        outline_base,
    } = emitted;
    let lowering = lowered.lowering();
    let ops = lowered.ops();
    let summary = lowered.ops_summary();
    if ops.is_empty() {
        return CachedEmission {
            lowering: Some(lowering.clone()),
            cached_chunk: None,
        };
    }
    let scissor = match placement.clip().and_then(|clip| clip.bounds()) {
        Some(clip) => pass.scissor.intersect(clip),
        None => Some(pass.scissor),
    };
    let Some(scissor) = scissor else {
        plan.culled_count += ops.len();
        return CachedEmission {
            lowering: None,
            cached_chunk: None,
        };
    };
    let Some(local_union) = summary.all_visible_bounds else {
        plan.culled_count += ops.len();
        return CachedEmission {
            lowering: None,
            cached_chunk: None,
        };
    };
    let placed_union = placement.device_rect(local_union);
    let Some(clipped_union) = placed_union.intersect(scissor) else {
        plan.culled_count += ops.len();
        return CachedEmission {
            lowering: None,
            cached_chunk: None,
        };
    };
    let max_coord = placed_union
        .min_x()
        .abs()
        .max(placed_union.max_x().abs())
        .max(placed_union.min_y().abs())
        .max(placed_union.max_y().abs());
    if scissor.encloses(placed_union)
        && summary.all_ops_non_empty
        && summary.all_src_over
        && max_coord * f64::EPSILON < summary.min_span
    {
        let cached_chunk = plan.push_cached_src_over_leaf(
            lowered.clone(),
            shape_base,
            outline_base,
            placement,
            clipped_union,
            pass,
        );
        return CachedEmission {
            lowering: Some(lowering.clone()),
            cached_chunk,
        };
    }
    let ops_before = plan.op_count;
    for op in ops {
        let bounds = op
            .visible_local_bounds()
            .map(|local| placement.device_rect(local));
        plan.push_visible_op(
            bounds,
            scissor,
            || op.rebased(shape_base, outline_base, placement),
            pass,
        );
    }
    CachedEmission {
        lowering: (plan.op_count - ops_before == ops.len()).then(|| lowering.clone()),
        cached_chunk: None,
    }
}

pub(super) fn emit_lowered_leaf(
    cached: &CachedLoweredLeaf,
    placement: Placement,
    plan: &mut ExecutionPlan,
    pass: &OpenPass,
) -> CachedEmission {
    let (shape_base, outline_base) = plan.shapes.append(cached.lowered.local_shapes());
    plan.culled_count += cached.culled_count;
    emit_ops_with_lowering(
        EmittedOps {
            lowered: &cached.lowered,
            shape_base,
            outline_base,
        },
        placement,
        plan,
        pass,
    )
}

pub(super) fn emit_similarity_state(
    state: &SimilarityLeafState,
    placement: Placement,
    plan: &mut ExecutionPlan,
    pass: &OpenPass,
) -> SimilarityReuse {
    match state {
        SimilarityLeafState::Eligible { last_ops, .. } => {
            SimilarityReuse::Reused(emit_ops_with_lowering(
                EmittedOps {
                    lowered: last_ops,
                    shape_base: 0,
                    outline_base: 0,
                },
                placement,
                plan,
                pass,
            ))
        }
        SimilarityLeafState::Ineligible => SimilarityReuse::Fallback,
    }
}

pub(super) fn lower_leaf_into(
    leaf: &RetainedLeaf,
    transform: AffineTransform,
    blend: BlendMode,
    paths: &mut PathCache,
    ops: &mut Vec<PrimitiveOp>,
) -> Result<(LocalShapeArena, usize), DrawError> {
    let scope = LoweringScope {
        transform,
        clip: None,
        leaf: Some(Placement::ROOT),
        blend,
    };
    LocalShapeArena::build(|shapes| {
        let mut culled_count = 0;
        lower_leaf_commands(
            leaf.commands(),
            scope,
            shapes,
            paths,
            ops,
            &mut culled_count,
        )?;
        Ok(culled_count)
    })
}

fn lower_leaf_commands(
    commands: SceneCommands<'_>,
    scope: LoweringScope,
    shapes: &mut ShapeArena,
    paths: &mut PathCache,
    ops: &mut Vec<PrimitiveOp>,
    culled_count: &mut usize,
) -> Result<(), DrawError> {
    for item in commands.items() {
        match item {
            SceneItem::Primitive(primitive) => {
                if let Some(op) = PrimitiveOp::lower(primitive, scope, shapes, paths)? {
                    ops.push(op);
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Clip(clip),
                commands,
            } => {
                let clipped = scope
                    .clipped_by(clip, shapes, paths)
                    .map_err(DrawError::lowering(CommandKind::Clip))?;
                if let Some(clipped) = clipped {
                    lower_leaf_commands(commands, clipped, shapes, paths, ops, culled_count)?;
                } else {
                    *culled_count += 1;
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Transform(inner),
                commands,
            } => {
                let transform = scope
                    .transform
                    .concat(*inner)
                    .map_err(DrawError::lowering(CommandKind::Transform))?;
                lower_leaf_commands(
                    commands,
                    LoweringScope { transform, ..scope },
                    shapes,
                    paths,
                    ops,
                    culled_count,
                )?;
            }
            SceneItem::Scoped {
                scope: SceneScope::Group(_) | SceneScope::Timed(_) | SceneScope::Discarded,
                ..
            }
            | SceneItem::BackdropBlur(_)
            | SceneItem::Retained(_) => {}
        }
    }
    Ok(())
}
