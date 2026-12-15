// SPDX-License-Identifier: GPL-3.0-only
use super::super::{pass_tags, rect, root_geometry_count, solid};
use super::{pass_op_count, pass_ops, rect_paint_summary};
use crate::DrawError;
use crate::blur::BlurEdgeMode;
use crate::color::WorkingColor;
use crate::geometry::PixelExtent;
use crate::planner::{BatchOpSegment, ExecutionPlan, FramePlanner};
use crate::primitive::{PrimitiveOp, PrimitivePaint};
use crate::scalar::PositiveScalar;
use crate::scene::{BackdropBlur, FrameSession, RetainedLeaf};
use crate::shadow::{RoundedShadow, ShadowInterior};

fn segment_ops(plan: &ExecutionPlan, batch: &crate::PlannedBatch) -> Vec<PrimitiveOp> {
    let mut ops = Vec::new();
    for segment in plan.batch_segments(batch) {
        match segment {
            BatchOpSegment::Direct {
                ops: direct_ops, ..
            } => ops.extend_from_slice(direct_ops),
            BatchOpSegment::SharedLeaf {
                leaf,
                shape_base,
                outline_base,
                placement,
                ..
            } => ops.extend(
                leaf.ops()
                    .iter()
                    .map(|op| op.rebased(shape_base, outline_base, placement)),
            ),
            BatchOpSegment::SharedSlice {
                slice_start,
                leaf,
                shape_base,
                outline_base,
                placement,
                len,
                ..
            } => ops.extend(
                leaf.ops()[slice_start..slice_start + len]
                    .iter()
                    .map(|op| op.rebased(shape_base, outline_base, placement)),
            ),
        }
    }
    ops
}

pub(super) fn assert_plan_ops_consistent(plan: &ExecutionPlan) {
    assert_eq!(plan.ops().len(), plan.metrics().primitive_count);
    for pass in plan.passes() {
        let crate::PassKind::Geometry(geometry) = pass else {
            continue;
        };
        for batch in plan.batches_of(geometry) {
            assert_eq!(plan.ops_of(batch), segment_ops(plan, batch).as_slice());
        }
    }
}

fn assert_valid_leaves(plan: &ExecutionPlan) {
    let op_count = plan.ops().len();
    for leaf in plan.leaves() {
        let ops = leaf.ops();
        assert!(ops.start <= ops.end);
        assert!(ops.end <= op_count);
    }
    for pair in plan.leaves().windows(2) {
        assert!(pair[0].ops().end <= pair[1].ops().start);
    }
}

#[test]
fn straddling_material_leaf_splits_blocking_pass_and_preserves_leaf_invariants()
-> Result<(), DrawError> {
    let extent = PixelExtent::new(1440, 3120)?;
    let background = rect(0.0, 0.0, 1440.0, 3120.0)?;
    let header_shadow = RoundedShadow {
        caster: rect(40.0, 20.0, 1400.0, 360.0)?,
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 110),
        interior: ShadowInterior::Cut,
    };
    let top_header = rect(40.0, 20.0, 1400.0, 360.0)?;
    let header_fill = rect(40.0, 20.0, 1400.0, 360.0)?;
    let header_label = rect(120.0, 120.0, 420.0, 200.0)?;
    let dock_shadow = RoundedShadow {
        caster: rect(40.0, 2714.0, 1400.0, 3078.0)?,
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 160),
        interior: ShadowInterior::Cut,
    };
    let bottom_dock = rect(40.0, 2714.0, 1400.0, 3078.0)?;
    let dock_fill = rect(40.0, 2714.0, 1400.0, 3078.0)?;
    let dock_icon = rect(120.0, 2760.0, 240.0, 2880.0)?;
    let dock_badge = rect(280.0, 2760.0, 400.0, 2880.0)?;
    let sigma = PositiveScalar::new(18.0)?;
    let blur = |region| BackdropBlur {
        region,
        sigma,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };

    let dock_only_leaf = RetainedLeaf::record(|leaf| {
        leaf.rounded_shadow(dock_shadow);
        leaf.backdrop_blur(blur(bottom_dock));
        leaf.fill_rounded_rect(dock_fill, solid(255, 255, 255, 48));
        leaf.fill_rounded_rect(dock_icon, solid(240, 200, 90, 255));
    })?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(24, 30, 42, 255));
        leaf.backdrop_blur(blur(top_header));
        leaf.place_retained(&dock_only_leaf);
    });
    let removed_blocking = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&removed_blocking), 2);
    assert_eq!(pass_tags(&removed_blocking), ["geo", "blur", "blur", "geo"]);
    assert_eq!(pass_op_count(&removed_blocking, 0), Some(2));
    assert_eq!(pass_op_count(&removed_blocking, 3), Some(1));
    assert_valid_leaves(&removed_blocking);
    assert_plan_ops_consistent(&removed_blocking);
    assert_eq!(removed_blocking.leaves().len(), 1);
    assert_eq!(removed_blocking.leaves()[0].id(), dock_only_leaf.id());
    assert_eq!(removed_blocking.leaves()[0].ops(), 1..3);

    let header_leaf = RetainedLeaf::record(|leaf| {
        leaf.rounded_shadow(header_shadow);
        leaf.backdrop_blur(blur(top_header));
        leaf.fill_rounded_rect(header_fill, solid(255, 255, 255, 44));
        leaf.fill_rounded_rect(header_label, solid(240, 244, 250, 255));
    })?;
    let dock_leaf = RetainedLeaf::record(|leaf| {
        leaf.rounded_shadow(dock_shadow);
        leaf.backdrop_blur(blur(bottom_dock));
        leaf.fill_rounded_rect(dock_fill, solid(255, 255, 255, 48));
        leaf.fill_rounded_rect(dock_icon, solid(240, 200, 90, 255));
        leaf.fill_rounded_rect(dock_badge, solid(120, 200, 240, 255));
    })?;
    let mut split_session = FrameSession::default();
    let mut split_draft = split_session.begin(extent);
    split_draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(24, 30, 42, 255));
        leaf.place_retained(&header_leaf);
        leaf.place_retained(&dock_leaf);
    });
    let split_plan = FramePlanner::default().plan(split_draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&split_plan), 2);
    assert_eq!(pass_tags(&split_plan), ["geo", "blur", "blur", "geo"]);
    assert_eq!(pass_op_count(&split_plan, 0), Some(3));
    assert_eq!(pass_op_count(&split_plan, 3), Some(3));
    assert_valid_leaves(&split_plan);
    assert_plan_ops_consistent(&split_plan);
    assert_eq!(split_plan.leaves().len(), 2);
    assert_eq!(split_plan.leaves()[0].id(), header_leaf.id());
    assert_eq!(split_plan.leaves()[0].ops(), 1..2);
    assert_eq!(split_plan.leaves()[1].id(), dock_leaf.id());
    assert_eq!(split_plan.leaves()[1].ops(), 4..6);
    Ok(())
}

#[test]
fn tail_straddling_leaf_trims_to_longer_contiguous_half_when_blocking_pass_reorders()
-> Result<(), DrawError> {
    let extent = PixelExtent::new(1440, 3120)?;
    let background = rect(0.0, 0.0, 1440.0, 3120.0)?;
    let top_header = rect(40.0, 20.0, 1400.0, 360.0)?;
    let header_badge = rect(80.0, 80.0, 220.0, 220.0)?;
    let dock_base = rect(40.0, 2714.0, 1400.0, 3078.0)?;
    let dock_ring = rect(60.0, 2724.0, 1380.0, 3068.0)?;
    let dock_icon = rect(120.0, 2760.0, 240.0, 2880.0)?;
    let sigma = PositiveScalar::new(18.0)?;
    let blur = |region| BackdropBlur {
        region,
        sigma,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };

    let heavy_prefix_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(dock_base, solid(10, 14, 22, 140));
        leaf.fill_rounded_rect(dock_ring, solid(18, 24, 36, 180));
        leaf.backdrop_blur(blur(dock_base));
        leaf.fill_rounded_rect(dock_icon, solid(240, 200, 90, 255));
    })?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(24, 30, 42, 255));
        leaf.backdrop_blur(blur(top_header));
        leaf.fill_rounded_rect(header_badge, solid(255, 255, 255, 220));
        leaf.place_retained(&heavy_prefix_leaf);
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&plan), 2);
    assert_eq!(pass_tags(&plan), ["geo", "blur", "blur", "geo"]);
    assert_eq!(pass_op_count(&plan, 0), Some(3));
    assert_eq!(pass_op_count(&plan, 3), Some(2));
    assert_valid_leaves(&plan);
    assert_plan_ops_consistent(&plan);
    assert_eq!(plan.leaves().len(), 1);
    assert_eq!(plan.leaves()[0].id(), heavy_prefix_leaf.id());
    assert_eq!(plan.leaves()[0].ops(), 1..3);
    assert_eq!(plan.leaves()[0].lowering(), None);
    Ok(())
}

#[test]
fn splitting_a_pass_with_cached_retained_leaves_preserves_shared_leaf_chunks()
-> Result<(), DrawError> {
    let extent = PixelExtent::new(1440, 3120)?;
    let background = rect(0.0, 0.0, 1440.0, 3120.0)?;
    let top_header = rect(40.0, 20.0, 1400.0, 360.0)?;
    let header_badge = rect(80.0, 80.0, 220.0, 220.0)?;
    let dock_base = rect(40.0, 2714.0, 1400.0, 3078.0)?;
    let dock_icon = rect(120.0, 2760.0, 240.0, 2880.0)?;
    let sigma = PositiveScalar::new(18.0)?;
    let blur = |region| BackdropBlur {
        region,
        sigma,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };

    let bg_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(background, solid(24, 30, 42, 255));
    })?;
    let header_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(header_badge, solid(255, 255, 255, 220));
    })?;
    let dock_base_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(dock_base, solid(10, 14, 22, 140));
    })?;
    let dock_icon_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(dock_icon, solid(240, 200, 90, 255));
    })?;

    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.place_retained(&bg_leaf);
        leaf.backdrop_blur(blur(top_header));
        leaf.place_retained(&header_leaf);
        leaf.place_retained(&dock_base_leaf);
        leaf.backdrop_blur(blur(dock_base));
        leaf.place_retained(&dock_icon_leaf);
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&plan), 2);
    assert_eq!(pass_tags(&plan), ["geo", "blur", "blur", "geo"]);
    assert_valid_leaves(&plan);
    assert_plan_ops_consistent(&plan);
    assert_eq!(plan.leaves().len(), 4);
    for leaf in plan.leaves() {
        assert!(matches!(
            plan.leaf_ops(leaf),
            crate::PlanLeafOps::Shared { .. }
        ));
    }
    let pass_0 = pass_ops(&plan, 0).ok_or(DrawError::GeometryOverflow)?;
    let pass_3 = pass_ops(&plan, 3).ok_or(DrawError::GeometryOverflow)?;
    assert_eq!(
        rect_paint_summary(&pass_0),
        vec![
            (
                Some(background.rect),
                PrimitivePaint::Brushed(solid(24, 30, 42, 255)),
            ),
            (
                Some(dock_base.rect),
                PrimitivePaint::Brushed(solid(10, 14, 22, 140)),
            ),
        ]
    );
    assert_eq!(
        rect_paint_summary(&pass_3),
        vec![
            (
                Some(header_badge.rect),
                PrimitivePaint::Brushed(solid(255, 255, 255, 220)),
            ),
            (
                Some(dock_icon.rect),
                PrimitivePaint::Brushed(solid(240, 200, 90, 255)),
            ),
        ]
    );
    Ok(())
}
