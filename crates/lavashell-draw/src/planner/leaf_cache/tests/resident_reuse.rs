// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::blur::BlurEdgeMode;
use crate::scene::BackdropBlur;

#[test]
fn repainted_resident_leaf_reuses_cache_entry_in_place() -> Result<(), DrawError> {
    let bg = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 64.0, 16.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let track_paint = Paint::solid(WorkingColor::from_srgb_u8(40, 48, 60, 255));
    let fill_paint = Paint::solid(WorkingColor::from_srgb_u8(70, 180, 240, 255));
    let initial_bar = RoundedRect::sharp(PixelRect::from_origin_size(2.0, 2.0, 12.0, 12.0)?);
    let first = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(bg, track_paint.clone());
        leaf.fill_rounded_rect(initial_bar, fill_paint.clone());
    })?;
    let resident_id = first.resident_id().clone();
    let extent = PixelExtent::new(128, 128)?;
    let shift = AffineTransform::translation(12.0, 20.0)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let mut draft = session.begin(extent);
    draft.draw(|frame| {
        frame.transformed(shift, |moved| moved.place_retained(&first));
    });
    let scene = draft.finish_borrowed();
    let first_plan = planner.plan(scene)?;
    assert_eq!(first_plan, FramePlanner::default().plan(scene)?);
    assert_eq!(planner.scratch.leaves.entries.len(), 1);
    let mut previous_lowering = first_plan.leaves()[0].lowering().cloned();

    for width in [24.0, 36.0, 48.0] {
        let bar = RoundedRect::sharp(PixelRect::from_origin_size(2.0, 2.0, width, 12.0)?);
        let repainted = RetainedLeaf::record_with_resident_id(resident_id.clone(), |leaf| {
            leaf.fill_rounded_rect(bg, track_paint.clone());
            leaf.fill_rounded_rect(bar, fill_paint.clone());
        })?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(shift, |moved| moved.place_retained(&repainted));
        });
        let scene = draft.finish_borrowed();
        let cached_plan = planner.plan(scene)?;
        let fresh_plan = FramePlanner::default().plan(scene)?;
        assert_eq!(cached_plan, fresh_plan);
        assert_eq!(planner.scratch.leaves.entries.len(), 1);
        let current_lowering = cached_plan.leaves()[0].lowering().cloned();
        assert!(current_lowering.is_some());
        assert_ne!(current_lowering, previous_lowering);
        previous_lowering = current_lowering;
    }
    assert_eq!(first_plan.leaves().len(), 1);
    Ok(())
}

#[test]
fn repainted_rotated_path_leaf_updates_similarity_entry_in_place() -> Result<(), DrawError> {
    let icon = curved_icon()?;
    let red = Paint::solid(WorkingColor::from_srgb_u8(220, 80, 70, 255));
    let green = Paint::solid(WorkingColor::from_srgb_u8(70, 210, 110, 255));
    let first = RetainedLeaf::record(|leaf| {
        leaf.fill_path(Arc::clone(&icon), FillRule::NonZero, red);
    })?;
    let second = RetainedLeaf::record_with_resident_id(first.resident_id().clone(), |leaf| {
        leaf.fill_path(Arc::clone(&icon), FillRule::NonZero, green);
    })?;
    let extent = PixelExtent::new(256, 256)?;
    let at = AffineTransform::translation(96.0, 96.0)?.concat(AffineTransform::rotation(0.45)?)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    for leaf in [&first, &second] {
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(at, |rotated| rotated.place_retained(leaf));
        });
        let scene = draft.finish_borrowed();
        let plan = planner.plan(scene)?;
        let direct_ops = lower_direct(leaf, at, BlendMode::SrcOver)?;
        assert_eq!(plan.ops().len(), direct_ops.len());
        assert_eq!(plan.ops()[0].paint(), direct_ops[0].paint());
        assert_eq!(planner.scratch.leaves.similarity.len(), 1);
        assert_eq!(planner.scratch.leaves.entries.len(), 0);
    }
    Ok(())
}

#[test]
fn precomputed_leaf_flags_match_destination_read_and_cacheability_semantics()
-> Result<(), DrawError> {
    let rect = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 24.0, 24.0)?);
    let paint = Paint::solid(WorkingColor::from_srgb_u8(120, 150, 200, 255));
    let blur = BackdropBlur {
        region: rect,
        sigma: PositiveScalar::new(4.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };

    let plain = RetainedLeaf::record(|leaf| {
        leaf.clipped(rect, |clipped| {
            clipped.fill_rounded_rect(rect, paint.clone());
        });
    })?;
    assert!(!plain.commands().reads_destination());
    assert!(plain.is_cacheable());

    let backdrop = RetainedLeaf::record(|leaf| {
        leaf.backdrop_blur(blur);
    })?;
    assert!(backdrop.commands().reads_destination());
    assert!(!backdrop.is_cacheable());

    let group_blur = PositiveScalar::new(3.0)?;
    let blurred_group = RetainedLeaf::record(|leaf| {
        leaf.grouped(
            Group {
                blur: Some(group_blur),
                ..Group::with_opacity(UnitInterval::ONE)
            },
            |group| group.fill_rounded_rect(rect, paint.clone()),
        );
    })?;
    assert!(blurred_group.commands().reads_destination());
    assert!(!blurred_group.is_cacheable());

    let discarded_backdrop = RetainedLeaf::record(|leaf| {
        leaf.discarded(|discarded| discarded.backdrop_blur(blur));
    })?;
    assert!(!discarded_backdrop.commands().reads_destination());
    assert!(!discarded_backdrop.is_cacheable());

    let nested_plain = RetainedLeaf::record(|leaf| leaf.place_retained(&plain))?;
    assert!(!nested_plain.commands().reads_destination());
    assert!(!nested_plain.is_cacheable());

    let nested_backdrop = RetainedLeaf::record(|leaf| leaf.place_retained(&backdrop))?;
    assert!(nested_backdrop.commands().reads_destination());
    assert!(!nested_backdrop.is_cacheable());

    let extent = PixelExtent::new(128, 128)?;
    let damage = PixelRect::from_origin_size(10.0, 10.0, 8.0, 8.0)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.set_damage(damage);
    draft.draw(|frame| {
        frame.place_retained(&plain);
        frame.place_retained(&nested_backdrop);
    });
    let execution = FramePlanner::default().plan(draft.finish_borrowed())?;
    let planned_scissor = execution.scissor().ok_or(DrawError::GeometryOverflow)?;
    assert!(planned_scissor.width() > damage.width());
    assert!(planned_scissor.height() > damage.height());
    Ok(())
}

#[test]
fn similarity_path_leaf_keeps_lowering_identity_at_same_angle_and_updates_on_rotation()
-> Result<(), DrawError> {
    let icon = curved_icon()?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(80, 170, 230, 255));
    let leaf = RetainedLeaf::record(|draft| {
        draft.fill_path(icon, FillRule::NonZero, paint);
    })?;
    let extent = PixelExtent::new(256, 256)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let mut plan_angle =
        |angle: f64, shift_x: f64| -> Result<Option<LoweringIdentity>, DrawError> {
            let transform = AffineTransform::translation(shift_x, 96.0)?
                .concat(AffineTransform::rotation(angle)?)?;
            let mut draft = session.begin(extent);
            draft.draw(|frame| {
                frame.transformed(transform, |rotated| rotated.place_retained(&leaf));
            });
            let plan = planner.plan(draft.finish_borrowed())?;
            Ok(plan.leaves()[0].lowering().cloned())
        };

    let first = plan_angle(0.35, 96.0)?;
    let translated_same_angle = plan_angle(0.35, 112.0)?;
    let rotated = plan_angle(0.95, 112.0)?;

    assert!(first.is_some());
    assert_eq!(first, translated_same_angle);
    assert!(rotated.is_some());
    assert_ne!(first, rotated);
    assert_eq!(planner.scratch.leaves.similarity.len(), 1);
    assert_eq!(planner.scratch.leaves.entries.len(), 0);
    Ok(())
}

#[test]
fn distinct_leaves_sharing_resident_id_in_one_frame_keep_distinct_stable_cache_slots()
-> Result<(), DrawError> {
    let rect = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 24.0, 16.0)?);
    let red = Paint::solid(WorkingColor::from_srgb_u8(210, 60, 70, 255));
    let blue = Paint::solid(WorkingColor::from_srgb_u8(60, 120, 220, 255));
    let first = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(rect, red);
    })?;
    let second = RetainedLeaf::record_with_resident_id(first.resident_id().clone(), |leaf| {
        leaf.fill_rounded_rect(rect, blue);
    })?;
    let extent = PixelExtent::new(128, 128)?;
    let at_first = AffineTransform::translation(8.0, 8.0)?;
    let at_second = AffineTransform::translation(48.0, 8.0)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let mut plan_both = |planner: &mut FramePlanner| -> Result<ExecutionPlan, DrawError> {
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(at_first, |at| at.place_retained(&first));
            frame.transformed(at_second, |at| at.place_retained(&second));
        });
        let scene = draft.finish_borrowed();
        let plan = planner.plan(scene)?;
        assert_eq!(plan, FramePlanner::default().plan(scene)?);
        Ok(plan)
    };

    let cached_variants = |planner: &FramePlanner| -> usize {
        planner
            .scratch
            .leaves
            .entries
            .values()
            .map(|slot| 1 + slot.extra.len())
            .sum()
    };
    let frame_1 = plan_both(&mut planner)?;
    assert_eq!(cached_variants(&planner), 2);
    let first_id_1 = frame_1.leaves()[0].lowering().cloned();
    let second_id_1 = frame_1.leaves()[1].lowering().cloned();
    assert!(first_id_1.is_some());
    assert!(second_id_1.is_some());
    assert_ne!(first_id_1, second_id_1);

    let frame_2 = plan_both(&mut planner)?;
    assert_eq!(cached_variants(&planner), 2);
    assert_eq!(frame_2.leaves()[0].lowering().cloned(), first_id_1);
    assert_eq!(frame_2.leaves()[1].lowering().cloned(), second_id_1);
    Ok(())
}

#[test]
fn non_destination_reading_leaf_still_reports_transform_overflow_during_damage_walk()
-> Result<(), DrawError> {
    let huge = AffineTransform::scale(1e200, 1e200)?;
    let clip_a = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 1.0, 1.0)?);
    let clip_b = RoundedRect::sharp(PixelRect::from_origin_size(10.0, 10.0, 1.0, 1.0)?);
    let paint = Paint::solid(WorkingColor::from_srgb_u8(120, 150, 200, 255));
    let leaf = RetainedLeaf::record(|draft| {
        draft.transformed(huge, |scaled| {
            scaled.clipped(clip_a, |clipped| {
                clipped.fill_rounded_rect(clip_b, paint.clone());
            });
        });
    })?;
    assert!(!leaf.commands().reads_destination());
    let blur = BackdropBlur {
        region: RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 16.0, 16.0)?),
        sigma: PositiveScalar::new(2.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let extent = PixelExtent::new(64, 64)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(|frame| {
        frame.backdrop_blur(blur);
        frame.transformed(huge, |scaled| scaled.place_retained(&leaf));
    });
    let result = FramePlanner::default().plan(draft.finish_borrowed());
    assert!(matches!(
        result,
        Err(DrawError::Lowering {
            command: CommandKind::Transform,
            ..
        })
    ));
    Ok(())
}

#[test]
fn zero_copy_cached_leaf_plan_avoids_eager_materialization_and_matches_fresh_plan()
-> Result<(), DrawError> {
    let (top_leaf, tracked_leaf) = sample_cards()?;
    let extent = PixelExtent::new(160, 160)?;
    let shift = AffineTransform::translation(10.0, 14.0)?;
    let below = AffineTransform::translation(0.0, 30.0)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let mut draft = session.begin(extent);
    draft.draw(|frame| {
        frame.transformed(shift, |moved| {
            moved.place_retained(&top_leaf);
            moved.transformed(below, |placed| placed.place_retained(&tracked_leaf));
        });
    });
    let scene = draft.finish_borrowed();
    let plan = planner.plan(scene)?;
    assert_eq!(plan.leaves().len(), 2);
    assert!(plan.materialized_ops.get().is_none());
    assert!(matches!(
        plan.leaf_ops(&plan.leaves()[0]),
        crate::PlanLeafOps::Shared { .. }
    ));
    assert!(matches!(
        plan.leaf_ops(&plan.leaves()[1]),
        crate::PlanLeafOps::Shared { .. }
    ));
    let mut shared_segments = 0;
    for pass in plan.passes() {
        if let crate::PassKind::Geometry(geometry) = pass {
            for batch in plan.batches_of(geometry) {
                for segment in plan.batch_segments(batch) {
                    if matches!(segment, crate::BatchOpSegment::SharedLeaf { .. }) {
                        shared_segments += 1;
                    }
                }
            }
        }
    }
    assert_eq!(shared_segments, 2);
    assert!(plan.materialized_ops.get().is_none());

    let mut fresh_draft = session.begin(extent);
    fresh_draft.draw(|frame| {
        frame.transformed(shift, |moved| {
            moved.place_retained(&top_leaf);
            moved.transformed(below, |placed| placed.place_retained(&tracked_leaf));
        });
    });
    let fresh = FramePlanner::default().plan(fresh_draft.finish_borrowed())?;
    assert_eq!(plan.ops(), fresh.ops());
    assert_eq!(plan.shapes(), fresh.shapes());
    Ok(())
}

#[test]
fn leaf_lowering_cache_survives_one_frame_cull_and_evicts_after_two_missed_frames()
-> Result<(), DrawError> {
    let leaf = sample_cards()?.0;
    let extent = PixelExtent::new(128, 128)?;
    let visible = AffineTransform::translation(12.0, 12.0)?;
    let offscreen = AffineTransform::translation(500.0, 500.0)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let mut plan_at =
        |planner: &mut FramePlanner, at: AffineTransform| -> Result<ExecutionPlan, DrawError> {
            let mut draft = session.begin(extent);
            draft.draw(|frame| {
                frame.transformed(at, |moved| moved.place_retained(&leaf));
            });
            planner.plan(draft.finish_borrowed())
        };

    let frame_1 = plan_at(&mut planner, visible)?;
    let first_lowering = frame_1.leaves()[0].lowering().cloned();
    assert!(first_lowering.is_some());
    assert_eq!(planner.scratch.leaves.entries.len(), 1);

    let frame_2_culled = plan_at(&mut planner, offscreen)?;
    assert_eq!(frame_2_culled.leaves(), []);
    assert_eq!(planner.scratch.leaves.entries.len(), 1);

    let frame_3_returned = plan_at(&mut planner, visible)?;
    assert_eq!(
        frame_3_returned.leaves()[0].lowering(),
        first_lowering.as_ref()
    );
    assert_eq!(planner.scratch.leaves.entries.len(), 1);

    let frame_4_culled = plan_at(&mut planner, offscreen)?;
    assert_eq!(frame_4_culled.leaves(), []);
    assert_eq!(planner.scratch.leaves.entries.len(), 1);

    let frame_5_culled = plan_at(&mut planner, offscreen)?;
    assert_eq!(frame_5_culled.leaves(), []);
    assert_eq!(planner.scratch.leaves.entries.len(), 0);
    Ok(())
}

#[test]
fn rotated_then_axis_aligned_placements_of_same_leaf_reuse_both_caches_without_relowering()
-> Result<(), DrawError> {
    let icon = curved_icon()?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(120, 190, 240, 255));
    let leaf = RetainedLeaf::record(|draft| {
        draft.fill_path(icon, FillRule::NonZero, paint);
    })?;
    let extent = PixelExtent::new(256, 256)?;
    let rotated =
        AffineTransform::translation(64.0, 64.0)?.concat(AffineTransform::rotation(0.45)?)?;
    let aligned = AffineTransform::translation(160.0, 64.0)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let mut plan_frame = |planner: &mut FramePlanner| -> Result<ExecutionPlan, DrawError> {
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(rotated, |at| at.place_retained(&leaf));
            frame.transformed(aligned, |at| at.place_retained(&leaf));
        });
        let scene = draft.finish_borrowed();
        let plan = planner.plan(scene)?;
        assert_eq!(plan, FramePlanner::default().plan(scene)?);
        Ok(plan)
    };

    let frame_1 = plan_frame(&mut planner)?;
    assert_eq!(frame_1.leaves().len(), 2);
    let rotated_id_1 = frame_1.leaves()[0].lowering().cloned();
    let aligned_id_1 = frame_1.leaves()[1].lowering().cloned();
    assert!(rotated_id_1.is_some());
    assert!(aligned_id_1.is_some());
    assert_eq!(planner.scratch.leaves.similarity.len(), 1);
    assert_eq!(planner.scratch.leaves.entries.len(), 1);
    let slot = planner
        .scratch
        .leaves
        .entries
        .get(leaf.resident_id())
        .ok_or(DrawError::GeometryOverflow)?;
    assert_eq!(slot.extra.len(), 0);

    let frame_2 = plan_frame(&mut planner)?;
    assert_eq!(frame_2.leaves().len(), 2);
    assert_eq!(frame_2.leaves()[0].lowering().cloned(), rotated_id_1);
    assert_eq!(frame_2.leaves()[1].lowering().cloned(), aligned_id_1);
    assert_eq!(planner.scratch.leaves.similarity.len(), 1);
    assert_eq!(planner.scratch.leaves.entries.len(), 1);
    let slot = planner
        .scratch
        .leaves
        .entries
        .get(leaf.resident_id())
        .ok_or(DrawError::GeometryOverflow)?;
    assert_eq!(slot.extra.len(), 0);
    Ok(())
}
