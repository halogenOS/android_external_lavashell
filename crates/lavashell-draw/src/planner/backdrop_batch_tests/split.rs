// SPDX-License-Identifier: GPL-3.0-only
mod cached;

use super::{SampleBelow, pass_tags, rect, root_geometry_count, solid};
use crate::DrawError;
use crate::blur::BlurEdgeMode;
use crate::color::WorkingColor;
use crate::geometry::{PixelExtent, PixelRect};
use crate::paint::Paint;
use crate::planner::{ExecutionPlan, FramePlanner, PassKind};
use crate::primitive::{PrimitiveOp, PrimitivePaint, PrimitiveShape};
use crate::program::{ProgramCall, ReadsDestination};
use crate::scalar::{NonNegativeScalar, PositiveScalar, UnitInterval};
use crate::scene::{BackdropBlur, FrameSession, Group, RetainedLeaf};
use crate::shadow::{RoundedShadow, ShadowInterior};
use cached::assert_plan_ops_consistent;

fn pass_ops(plan: &ExecutionPlan, index: usize) -> Option<Vec<PrimitiveOp>> {
    match &plan.passes()[index] {
        PassKind::Geometry(geometry) => Some(
            plan.batches_of(geometry)
                .iter()
                .flat_map(|batch| plan.ops_of(batch).iter().cloned())
                .collect(),
        ),
        PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => None,
    }
}

fn rect_paint_summary(ops: &[PrimitiveOp]) -> Vec<(Option<PixelRect>, PrimitivePaint)> {
    ops.iter()
        .map(|op| (op.visible_bounds(), op.paint().clone()))
        .collect()
}

fn pass_op_count(plan: &ExecutionPlan, index: usize) -> Option<usize> {
    match &plan.passes()[index] {
        PassKind::Geometry(geometry) => Some(
            plan.batches_of(geometry)
                .iter()
                .map(|batch| batch.ops().len())
                .sum(),
        ),
        PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => None,
    }
}

#[test]
fn intervening_dock_shadow_splits_into_first_geometry_pass_and_batches_disjoint_blurs()
-> Result<(), DrawError> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(1440, 3120)?);
    let background = rect(0.0, 0.0, 1440.0, 3120.0)?;
    let top_header = rect(0.0, 0.0, 1440.0, 413.0)?;
    let header_icon = rect(40.0, 80.0, 180.0, 220.0)?;
    let dock_shadow = RoundedShadow {
        caster: rect(40.0, 2714.0, 1400.0, 3078.0)?,
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(0, 0, 0, 160),
        interior: ShadowInterior::Cut,
    };
    let bottom_dock = rect(40.0, 2714.0, 1400.0, 3078.0)?;
    let dock_icon = rect(120.0, 2760.0, 240.0, 2880.0)?;
    let sigma = PositiveScalar::new(18.0)?;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(24, 30, 42, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: top_header,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(header_icon, solid(255, 255, 255, 220));
        leaf.rounded_shadow(dock_shadow);
        leaf.backdrop_blur(BackdropBlur {
            region: bottom_dock,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(dock_icon, solid(240, 200, 90, 255));
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&plan), 2);
    assert_eq!(pass_tags(&plan), ["geo", "blur", "blur", "geo"]);
    assert_eq!(pass_op_count(&plan, 0), Some(2));
    assert_eq!(pass_op_count(&plan, 3), Some(2));
    assert_plan_ops_consistent(&plan);
    let pass_0 = pass_ops(&plan, 0).ok_or(DrawError::GeometryOverflow)?;
    let pass_3 = pass_ops(&plan, 3).ok_or(DrawError::GeometryOverflow)?;
    assert_eq!(pass_0[0].visible_bounds(), Some(background.rect));
    assert_eq!(
        *pass_0[0].paint(),
        PrimitivePaint::Brushed(solid(24, 30, 42, 255))
    );
    assert!(matches!(pass_0[1].shape(), PrimitiveShape::Shadow { .. }));
    assert_eq!(
        *pass_0[1].paint(),
        PrimitivePaint::Brushed(Paint::solid(dock_shadow.color))
    );
    assert_eq!(
        rect_paint_summary(&pass_3),
        vec![
            (
                Some(header_icon.rect),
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

#[test]
fn disjoint_near_dock_card_alone_removes_blocking_pass_and_batches_blurs() -> Result<(), DrawError>
{
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(1440, 3120)?);
    let background = rect(0.0, 0.0, 1440.0, 3120.0)?;
    let top_header = rect(0.0, 0.0, 1440.0, 413.0)?;
    let near_dock_card = rect(40.0, 2600.0, 1400.0, 2705.0)?;
    let bottom_dock = rect(0.0, 2714.0, 1440.0, 3078.0)?;
    let dock_icon = rect(120.0, 2760.0, 240.0, 2880.0)?;
    let sigma = PositiveScalar::new(18.0)?;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(24, 30, 42, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: top_header,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(near_dock_card, solid(200, 90, 60, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: bottom_dock,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(dock_icon, solid(240, 200, 90, 255));
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&plan), 2);
    assert_eq!(pass_tags(&plan), ["geo", "blur", "blur", "geo"]);
    assert_eq!(pass_op_count(&plan, 0), Some(2));
    assert_eq!(pass_op_count(&plan, 3), Some(1));
    assert_plan_ops_consistent(&plan);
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
                Some(near_dock_card.rect),
                PrimitivePaint::Brushed(solid(200, 90, 60, 255)),
            ),
        ]
    );
    assert_eq!(
        rect_paint_summary(&pass_3),
        vec![(
            Some(dock_icon.rect),
            PrimitivePaint::Brushed(solid(240, 200, 90, 255)),
        )]
    );
    Ok(())
}

#[test]
fn disjoint_middle_card_splits_before_first_blur_while_overlapping_later_blurs_keep_order()
-> Result<(), DrawError> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(400, 800)?);
    let background = rect(0.0, 0.0, 400.0, 800.0)?;
    let first = rect(0.0, 0.0, 400.0, 100.0)?;
    let middle_card = rect(40.0, 300.0, 360.0, 420.0)?;
    let second = rect(0.0, 360.0, 400.0, 520.0)?;
    let third = rect(0.0, 480.0, 400.0, 640.0)?;
    let dock_icon = rect(40.0, 500.0, 120.0, 580.0)?;
    let sigma = PositiveScalar::new(8.0)?;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(20, 30, 40, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: first,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(middle_card, solid(180, 100, 60, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: second,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.backdrop_blur(BackdropBlur {
            region: third,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(dock_icon, solid(255, 255, 255, 255));
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&plan), 2);
    assert_eq!(pass_tags(&plan), ["geo", "blur", "blur", "blur", "geo"]);
    let blur_tops: Vec<f64> = plan
        .passes()
        .iter()
        .filter_map(|pass| match pass {
            PassKind::BackdropBlur(blur) => Some(blur.written().min_y()),
            PassKind::Geometry(_) | PassKind::CompositeTarget(_) => None,
        })
        .collect();
    assert_eq!(blur_tops, [0.0, 360.0, 480.0]);
    Ok(())
}

#[test]
fn retained_leaves_stay_contiguous_and_sorted_when_intervening_pass_splits() -> Result<(), DrawError>
{
    let header_first = rect(40.0, 80.0, 140.0, 160.0)?;
    let header_second = rect(180.0, 80.0, 280.0, 160.0)?;
    let dock_pre = rect(40.0, 2660.0, 1400.0, 2710.0)?;
    let header_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(header_first, solid(240, 240, 240, 255));
        leaf.fill_rounded_rect(header_second, solid(200, 200, 240, 255));
    })?;
    let dock_pre_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(dock_pre, solid(15, 20, 30, 220));
    })?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(1440, 3120)?);
    let background = rect(0.0, 0.0, 1440.0, 3120.0)?;
    let top_header = rect(0.0, 0.0, 1440.0, 413.0)?;
    let bottom_dock = rect(0.0, 2714.0, 1440.0, 3078.0)?;
    let dock_icon = rect(120.0, 2760.0, 240.0, 2880.0)?;
    let sigma = PositiveScalar::new(18.0)?;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(24, 30, 42, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: top_header,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.place_retained(&header_leaf);
        leaf.place_retained(&dock_pre_leaf);
        leaf.backdrop_blur(BackdropBlur {
            region: bottom_dock,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(dock_icon, solid(240, 200, 90, 255));
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&plan), 2);
    assert_eq!(pass_tags(&plan), ["geo", "blur", "blur", "geo"]);
    assert_eq!(plan.leaves().len(), 2);
    assert!(plan.leaves()[0].ops().end <= plan.leaves()[1].ops().start);
    assert_eq!(plan.leaves()[0].id(), dock_pre_leaf.id());
    assert_eq!(plan.leaves()[1].id(), header_leaf.id());
    assert_eq!(plan.leaves()[0].ops().len(), 1);
    assert_eq!(plan.leaves()[1].ops().len(), 2);
    Ok(())
}

#[test]
fn painters_order_chain_from_first_blur_to_second_blur_blocks_splitting() -> Result<(), DrawError> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(400, 1000)?);
    let background = rect(0.0, 0.0, 400.0, 1000.0)?;
    let top = rect(0.0, 0.0, 400.0, 120.0)?;
    let header_badge = rect(40.0, 80.0, 360.0, 450.0)?;
    let mid_overlap = rect(40.0, 400.0, 360.0, 820.0)?;
    let bottom = rect(0.0, 800.0, 400.0, 960.0)?;
    let dock_icon = rect(40.0, 820.0, 120.0, 900.0)?;
    let sigma = PositiveScalar::new(10.0)?;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(20, 30, 40, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: top,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(header_badge, solid(200, 80, 80, 255));
        leaf.fill_rounded_rect(mid_overlap, solid(80, 200, 80, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: bottom,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(dock_icon, solid(240, 200, 80, 255));
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&plan), 3);
    assert_eq!(pass_tags(&plan), ["geo", "blur", "geo", "blur", "geo"]);
    Ok(())
}

#[test]
fn offscreen_copy_faded_reader_and_composite_overlapping_early_op_block_splitting()
-> Result<(), DrawError> {
    let extent = PixelExtent::new(400, 900)?;
    let background = rect(0.0, 0.0, 400.0, 900.0)?;
    let top = rect(0.0, 0.0, 400.0, 100.0)?;
    let dock_shadow = rect(40.0, 720.0, 360.0, 770.0)?;
    let bottom = rect(0.0, 760.0, 400.0, 860.0)?;
    let dock_icon = rect(40.0, 780.0, 120.0, 840.0)?;
    let sigma = PositiveScalar::new(6.0)?;
    let half = UnitInterval::new(0.5)?;
    let program = ProgramCall::<SampleBelow>::new(
        (),
        [],
        ReadsDestination {
            reach: NonNegativeScalar::new(40.0)?,
            blur: None,
        },
    );

    let mut copy_session = FrameSession::default();
    let mut copy_draft = copy_session.begin(extent);
    let overlapping_reader = rect(60.0, 700.0, 340.0, 740.0)?;
    copy_draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(20, 30, 40, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: top,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.grouped(Group::with_opacity(half), |faded| {
            faded.run_program(overlapping_reader, program.clone());
        });
        leaf.fill_rounded_rect(dock_shadow, solid(15, 20, 30, 200));
        leaf.backdrop_blur(BackdropBlur {
            region: bottom,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(dock_icon, solid(255, 220, 100, 255));
    });
    let copy_plan = FramePlanner::default().plan(copy_draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&copy_plan), 3);

    let mut composite_session = FrameSession::default();
    let mut composite_draft = composite_session.begin(extent);
    let overlapping_group_first = rect(60.0, 710.0, 340.0, 750.0)?;
    let overlapping_group_second = rect(80.0, 720.0, 320.0, 740.0)?;
    composite_draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(20, 30, 40, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: top,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.grouped(Group::with_opacity(half), |grouped| {
            grouped.fill_rounded_rect(overlapping_group_first, solid(180, 40, 40, 255));
            grouped.fill_rounded_rect(overlapping_group_second, solid(40, 180, 40, 255));
        });
        leaf.fill_rounded_rect(dock_shadow, solid(15, 20, 30, 200));
        leaf.backdrop_blur(BackdropBlur {
            region: bottom,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(dock_icon, solid(255, 220, 100, 255));
    });
    let composite_plan = FramePlanner::default().plan(composite_draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&composite_plan), 3);

    let mut disjoint_group_session = FrameSession::default();
    let mut disjoint_group_draft = disjoint_group_session.begin(extent);
    let mid_group_first = rect(60.0, 300.0, 340.0, 380.0)?;
    let mid_group_second = rect(80.0, 320.0, 320.0, 360.0)?;
    disjoint_group_draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, solid(20, 30, 40, 255));
        leaf.backdrop_blur(BackdropBlur {
            region: top,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.grouped(Group::with_opacity(half), |grouped| {
            grouped.fill_rounded_rect(mid_group_first, solid(180, 40, 40, 255));
            grouped.fill_rounded_rect(mid_group_second, solid(40, 180, 40, 255));
        });
        leaf.fill_rounded_rect(dock_shadow, solid(15, 20, 30, 200));
        leaf.backdrop_blur(BackdropBlur {
            region: bottom,
            sigma,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        leaf.fill_rounded_rect(dock_icon, solid(255, 220, 100, 255));
    });
    let disjoint_plan = FramePlanner::default().plan(disjoint_group_draft.finish_borrowed())?;
    assert_eq!(root_geometry_count(&disjoint_plan), 3);
    Ok(())
}
