// SPDX-License-Identifier: GPL-3.0-only
mod resident_reuse;

use super::*;
use crate::color::{InterpolationSpace, WorkingColor};
use crate::field::{FieldArea, FieldMember, RoundedBox, UnionField};
use crate::geometry::{CornerRadii, PixelExtent, PixelRect, RoundedRect, VectorPoint};
use crate::gradient::{GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops};
use crate::paint::Paint;
use crate::path::{FillRule, PathCommand, PathContour, PathData};
use crate::planner::FramePlanner;
use crate::primitive::PrimitiveOp;
use crate::scalar::{NonNegativeScalar, PositiveScalar, UnitInterval};
use crate::scene::{CommandKind, FrameSession, Group};
use crate::stroke::{Stroke, StrokeCap, StrokeJoin};
use std::f64::consts::PI;
use std::sync::Arc;

fn sample_cards() -> Result<(RetainedLeaf, RetainedLeaf), DrawError> {
    let card = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 40.0, 20.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let inner_clip = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 2.0, 36.0, 16.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let pill = RoundedRect::new(
        PixelRect::from_origin_size(4.0, 4.0, 28.0, 10.0)?,
        CornerRadii::uniform(5.0)?,
    );
    let red = Paint::solid(WorkingColor::from_srgb_u8(200, 60, 80, 255));
    let blue = Paint::solid(WorkingColor::from_srgb_u8(60, 100, 210, 255));
    let top_leaf = RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(card, red.clone()))?;
    let tracked_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(card, red.clone());
        leaf.clipped(inner_clip, |clipped| {
            clipped.fill_rounded_rect(pill, blue.clone());
        });
    })?;
    Ok((top_leaf, tracked_leaf))
}

fn curved_icon() -> Result<Arc<PathData>, DrawError> {
    let p = |x: f64, y: f64| VectorPoint::new(x, y);
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(p(4.0, 12.0)?),
            PathCommand::CubicTo(p(4.0, 5.0)?, p(20.0, 5.0)?, p(20.0, 12.0)?),
            PathCommand::QuadTo(p(20.0, 20.0)?, p(12.0, 20.0)?),
            PathCommand::LineTo(p(4.0, 12.0)?),
        ],
    )])))
}

fn linear_gradient_paint() -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(240, 80, 60, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(60, 120, 240, 255),
        )],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(24.0, 24.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

#[test]
fn cached_leaf_lowering_matches_fresh_planning_across_scroll_and_culling() -> Result<(), DrawError>
{
    let (top_leaf, tracked_leaf) = sample_cards()?;
    let below = AffineTransform::translation(0.0, 24.0)?;
    let extent = PixelExtent::new(128, 128)?;
    let scale = AffineTransform::scale(3.5, 3.5)?;
    let mut session = FrameSession::default();
    let mut cached_planner = FramePlanner::default();

    for (include_top, scroll_px) in [
        (true, 0.0),
        (true, -17.0),
        (false, -43.0),
        (false, -500.0),
        (false, -500.0),
    ] {
        let shift = AffineTransform::translation(0.0, scroll_px)?.concat(scale)?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(shift, |scrolled| {
                if include_top {
                    scrolled.place_retained(&top_leaf);
                }
                scrolled.transformed(below, |placed| placed.place_retained(&tracked_leaf));
            });
        });
        let scene = draft.finish_borrowed();
        let cached_plan = cached_planner.plan(scene)?;
        let fresh_plan = FramePlanner::default().plan(scene)?;
        assert_eq!(cached_plan, fresh_plan);
    }

    assert_eq!(cached_planner.scratch.leaves.entries.len(), 0);
    Ok(())
}

#[test]
fn cached_leaf_lowering_matches_fresh_planning_under_enclosing_clip_and_offscreen_group()
-> Result<(), DrawError> {
    let (top_leaf, tracked_leaf) = sample_cards()?;
    let viewport_clip = RoundedRect::new(
        PixelRect::from_origin_size(4.0, 4.0, 120.0, 120.0)?,
        CornerRadii::uniform(10.0)?,
    );
    let below = AffineTransform::translation(0.0, 26.0)?;
    let translucent = Group::with_opacity(UnitInterval::new(0.6)?);
    let extent = PixelExtent::new(128, 128)?;
    let mut session = FrameSession::default();
    let mut cached_planner = FramePlanner::default();

    for (in_group, scroll_y, expected_cached) in [
        (false, 0.0, 2),
        (false, -14.0, 2),
        (true, -14.0, 2),
        (true, -20.0, 2),
        (true, -30.0, 2),
        (true, -30.0, 1),
    ] {
        let shift = AffineTransform::translation(8.0, 8.0 + scroll_y)?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.clipped(viewport_clip, |clipped| {
                let place = |target: &mut crate::scene::LeafDraft| {
                    target.transformed(shift, |scrolled| {
                        scrolled.place_retained(&top_leaf);
                        scrolled.transformed(below, |placed| placed.place_retained(&tracked_leaf));
                    });
                };
                if in_group {
                    clipped.grouped(translucent.clone(), place);
                } else {
                    place(clipped);
                }
            });
        });
        let scene = draft.finish_borrowed();
        let cached_plan = cached_planner.plan(scene)?;
        let fresh_plan = FramePlanner::default().plan(scene)?;
        assert_eq!(cached_plan, fresh_plan);
        assert_eq!(cached_planner.scratch.leaves.entries.len(), expected_cached);
    }
    Ok(())
}

#[test]
fn leaf_with_foldable_opacity_group_matches_fresh_planning_unclipped_and_clipped()
-> Result<(), DrawError> {
    let left = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 16.0, 16.0)?);
    let right = RoundedRect::sharp(PixelRect::from_origin_size(24.0, 0.0, 16.0, 16.0)?);
    let paint = Paint::solid(WorkingColor::from_srgb_u8(180, 90, 60, 255));
    let translucent = Group::with_opacity(UnitInterval::new(0.5)?);
    let foldable_leaf = RetainedLeaf::record(|leaf| {
        leaf.grouped(translucent.clone(), |group| {
            group.fill_rounded_rect(left, paint.clone());
            group.fill_rounded_rect(right, paint.clone());
        });
    })?;
    let clip = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 80.0, 80.0)?,
        CornerRadii::uniform(8.0)?,
    );
    let extent = PixelExtent::new(128, 128)?;
    let mut session = FrameSession::default();
    let mut cached_planner = FramePlanner::default();

    for (outer_clip, offset_y) in [(None, 10.0), (Some(clip), 10.0), (None, 24.0)] {
        let shift = AffineTransform::translation(8.0, offset_y)?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            let place = |target: &mut crate::scene::LeafDraft| {
                target.transformed(shift, |moved| moved.place_retained(&foldable_leaf));
            };
            match outer_clip {
                Some(outer) => frame.clipped(outer, place),
                None => place(frame),
            }
        });
        let scene = draft.finish_borrowed();
        let cached_plan = cached_planner.plan(scene)?;
        let fresh_plan = FramePlanner::default().plan(scene)?;
        assert_eq!(cached_plan, fresh_plan);
        let folded = cached_plan.metrics().folded_groups;
        assert_eq!(folded, usize::from(outer_clip.is_none()));
    }
    Ok(())
}

#[test]
fn cached_leaf_with_union_field_shifts_member_ring_ids_and_matches_fresh_planning()
-> Result<(), DrawError> {
    let box_rect = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 24.0, 16.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let field = Arc::new(UnionField::new(
        FieldMember::Rounded(RoundedBox::of(&box_rect)?),
        Vec::new(),
        NonNegativeScalar::new(2.0)?,
    )?);
    let paint = Paint::solid(WorkingColor::from_srgb_u8(90, 180, 140, 255));
    let top_leaf = RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(box_rect, paint.clone()))?;
    let field_leaf =
        RetainedLeaf::record(|leaf| leaf.fill_field(field, FieldArea::INSIDE, paint.clone()))?;
    let extent = PixelExtent::new(128, 128)?;
    let below = AffineTransform::translation(0.0, 30.0)?;
    let mut session = FrameSession::default();
    let mut cached_planner = FramePlanner::default();

    for (include_top, offset_y) in [(true, 8.0), (false, 20.0)] {
        let shift = AffineTransform::translation(8.0, offset_y)?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(shift, |moved| {
                if include_top {
                    moved.place_retained(&top_leaf);
                }
                moved.transformed(below, |placed| placed.place_retained(&field_leaf));
            });
        });
        let scene = draft.finish_borrowed();
        let cached_plan = cached_planner.plan(scene)?;
        let fresh_plan = FramePlanner::default().plan(scene)?;
        assert_eq!(cached_plan, fresh_plan);
    }
    Ok(())
}

fn lower_direct(
    leaf: &RetainedLeaf,
    transform: AffineTransform,
    blend: BlendMode,
) -> Result<Vec<PrimitiveOp>, DrawError> {
    let scope = LoweringScope {
        transform,
        clip: None,
        leaf: None,
        blend,
    }
    .entering_leaf()?;
    let placement = scope.placement();
    let mut paths = PathCache::default();
    let mut ops = Vec::new();
    drop(lower_leaf_into(
        leaf,
        scope.transform,
        scope.blend,
        &mut paths,
        &mut ops,
    )?);
    Ok(ops
        .into_iter()
        .map(|op| op.rebased(0, 0, placement))
        .collect())
}

#[test]
fn rotating_path_leaf_matches_direct_lowering_across_nested_transforms_clip_and_opacity()
-> Result<(), DrawError> {
    let icon = curved_icon()?;
    let stroke = Stroke {
        width: PositiveScalar::new(2.0)?,
        join: StrokeJoin::Round,
        cap: StrokeCap::Round,
    };
    let solid = Paint::solid(WorkingColor::from_srgb_u8(230, 190, 80, 255));
    let gradient = linear_gradient_paint()?;
    let outer_inner = AffineTransform::translation(-6.0, -4.0)?;
    let inner_shift = AffineTransform::translation(-6.0, -8.0)?;
    let icon_leaf = RetainedLeaf::record(|leaf| {
        leaf.transformed(outer_inner, |first| {
            first.transformed(inner_shift, |centered| {
                centered.fill_path(Arc::clone(&icon), FillRule::NonZero, gradient.clone());
                centered.stroke_path(Arc::clone(&icon), stroke, solid.clone());
            });
        });
    })?;
    let outer_clip = RoundedRect::new(
        PixelRect::from_origin_size(12.0, 12.0, 200.0, 200.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let translucent = Group::with_opacity(UnitInterval::new(0.75)?);
    let extent = PixelExtent::new(256, 256)?;
    let mut session = FrameSession::default();
    let mut cached_planner = FramePlanner::default();

    for (scale_index, scale_factor) in [0.625, 0.75, 1.0, 3.5].into_iter().enumerate() {
        let scale = AffineTransform::scale(scale_factor, scale_factor)?;
        for step in 1..36 {
            let angle = f64::from(step) * (2.0 * PI / 37.0);
            let at = AffineTransform::translation(
                128.0 + f64::from(step) * 0.13,
                128.0 + f64::from(step) * 0.29,
            )?
            .concat(AffineTransform::rotation(angle)?)?
            .concat(scale)?;
            let mut draft = session.begin(extent);
            draft.draw(|frame| {
                frame.clipped(outer_clip, |clipped| {
                    let place = |target: &mut crate::scene::LeafDraft| {
                        target.transformed(at, |rotated| rotated.place_retained(&icon_leaf));
                    };
                    if step % 3 == 0 {
                        clipped.grouped(translucent.clone(), place);
                    } else {
                        place(clipped);
                    }
                });
            });
            let scene = draft.finish_borrowed();
            let cached_plan = cached_planner.plan(scene)?;
            let direct_ops = lower_direct(&icon_leaf, at, BlendMode::SrcOver)?;
            assert_eq!(cached_plan.ops().len(), direct_ops.len());
            for (cached_op, direct_op) in cached_plan.ops().iter().zip(&direct_ops) {
                assert_eq!(cached_op.shape(), direct_op.shape());
                assert_eq!(cached_op.paint(), direct_op.paint());
                assert_eq!(cached_op.paint_from_local(), direct_op.paint_from_local());
                assert_eq!(cached_op.clip(), direct_op.clip());
                assert_eq!(cached_op.group_opacity(), direct_op.group_opacity());
                assert_eq!(cached_op.bounds(), direct_op.bounds());
                assert_eq!(
                    cached_op.placement().offset(),
                    direct_op.placement().offset()
                );
            }
            let expected_similarity = usize::from(scale_index > 0 && step == 1) + 1;
            assert_eq!(
                cached_planner.scratch.leaves.similarity.len(),
                expected_similarity
            );
            assert_eq!(cached_planner.scratch.leaves.entries.len(), 0);
            if step == 1 {
                let repeated_plan = cached_planner.plan(scene)?;
                assert_eq!(repeated_plan, cached_plan);
                assert_eq!(cached_planner.scratch.leaves.similarity.len(), 1);
                assert_eq!(cached_planner.scratch.leaves.entries.len(), 0);
            }
        }
    }

    let empty = session.begin(extent).finish_borrowed();
    assert_eq!(cached_planner.plan(empty)?.ops(), []);
    assert_eq!(cached_planner.scratch.leaves.similarity.len(), 1);
    assert_eq!(cached_planner.plan(empty)?.ops(), []);
    assert_eq!(cached_planner.scratch.leaves.similarity.len(), 0);
    assert_eq!(cached_planner.scratch.leaves.entries.len(), 0);
    Ok(())
}

#[test]
fn repeated_axis_aligned_path_leaf_instances_stay_cached_without_thrashing() -> Result<(), DrawError>
{
    let icon = curved_icon()?;
    let solid = Paint::solid(WorkingColor::from_srgb_u8(200, 180, 90, 255));
    let leaf =
        RetainedLeaf::record(|draft| draft.fill_path(icon, FillRule::NonZero, solid.clone()))?;
    let extent = PixelExtent::new(256, 256)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let first = AffineTransform::translation(10.25, 20.5)?;
    let second = AffineTransform::translation(80.75, 20.5)?;

    for _ in 0..3 {
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(first, |at| at.place_retained(&leaf));
            frame.transformed(second, |at| at.place_retained(&leaf));
        });
        let plan = planner.plan(draft.finish_borrowed())?;
        assert_eq!(plan.ops().len(), 2);
        let cached_variants: usize = planner
            .scratch
            .leaves
            .entries
            .values()
            .map(|slot| 1 + slot.extra.len())
            .sum();
        assert_eq!(cached_variants, 2);
        assert_eq!(planner.scratch.leaves.similarity.len(), 0);
    }
    Ok(())
}

#[test]
fn ineligible_rotated_path_leaf_is_negatively_cached_and_matches_direct_lowering()
-> Result<(), DrawError> {
    let icon = curved_icon()?;
    let solid = Paint::solid(WorkingColor::from_srgb_u8(160, 110, 230, 255));
    let stretch = AffineTransform::scale(2.0, 1.0)?;
    let stretched_leaf = RetainedLeaf::record(|leaf| {
        leaf.transformed(stretch, |scaled| {
            scaled.fill_path(icon, FillRule::NonZero, solid.clone());
        });
    })?;
    let extent = PixelExtent::new(256, 256)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    for step in 1..=3 {
        let angle = f64::from(step) * 0.41;
        let at =
            AffineTransform::translation(96.0, 96.0)?.concat(AffineTransform::rotation(angle)?)?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(at, |rotated| rotated.place_retained(&stretched_leaf));
        });
        let plan = planner.plan(draft.finish_borrowed())?;
        let direct_ops = lower_direct(&stretched_leaf, at, BlendMode::SrcOver)?;
        assert_eq!(plan.ops(), direct_ops.as_slice());
        assert_eq!(planner.scratch.leaves.similarity.len(), 1);
        assert!(
            planner
                .scratch
                .leaves
                .similarity
                .values()
                .all(|cached| matches!(cached.state, SimilarityLeafState::Ineligible))
        );
    }
    Ok(())
}

#[test]
fn lowering_identity_is_preserved_on_cache_hits_changes_on_content_update_and_clears_when_partially_culled()
-> Result<(), DrawError> {
    let left = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 20.0, 20.0)?);
    let right = RoundedRect::sharp(PixelRect::from_origin_size(60.0, 0.0, 20.0, 20.0)?);
    let red = Paint::solid(WorkingColor::from_srgb_u8(210, 60, 70, 255));
    let blue = Paint::solid(WorkingColor::from_srgb_u8(60, 120, 220, 255));
    let first = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(left, red.clone());
        leaf.fill_rounded_rect(right, blue.clone());
    })?;
    let repainted = RetainedLeaf::record_with_resident_id(first.resident_id().clone(), |leaf| {
        leaf.fill_rounded_rect(left, blue.clone());
        leaf.fill_rounded_rect(right, red.clone());
    })?;
    let extent = PixelExtent::new(128, 128)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();

    let mut plan_leaf = |leaf: &RetainedLeaf, shift_y: f64, damage: Option<PixelRect>| {
        let mut draft = session.begin(extent);
        if let Some(damage) = damage {
            draft.set_damage(damage);
        }
        let shift = AffineTransform::translation(8.0, shift_y)?;
        draft.draw(|frame| {
            frame.transformed(shift, |placed| placed.place_retained(leaf));
        });
        planner.plan(draft.finish_borrowed())
    };

    let plan_a = plan_leaf(&first, 8.0, None)?;
    let plan_b = plan_leaf(&first, 32.0, None)?;
    let id_a = plan_a.leaves()[0].lowering();
    let id_b = plan_b.leaves()[0].lowering();
    assert!(id_a.is_some());
    assert_eq!(id_a, id_b);

    let partial = plan_leaf(
        &first,
        8.0,
        Some(PixelRect::from_origin_size(0.0, 0.0, 32.0, 40.0)?),
    )?;
    assert_eq!(partial.leaves()[0].ops().len(), 1);
    assert_eq!(partial.leaves()[0].lowering(), None);

    let plan_repainted = plan_leaf(&repainted, 8.0, None)?;
    let id_repainted = plan_repainted.leaves()[0].lowering();
    assert!(id_repainted.is_some());
    assert_ne!(id_a, id_repainted);
    assert_eq!(
        plan_repainted.leaves()[0].resident_id(),
        plan_a.leaves()[0].resident_id()
    );
    assert_ne!(plan_repainted.leaves()[0].id(), plan_a.leaves()[0].id());
    Ok(())
}

#[test]
fn a_failing_item_inside_a_cacheable_leaf_leaves_its_siblings_drawn() -> Result<(), DrawError> {
    let valid_rect = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 16.0, 16.0)?);
    let empty_rect = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 0.0, 0.0)?);
    let red = Paint::solid(WorkingColor::from_srgb_u8(220, 40, 40, 255));
    let blue = Paint::solid(WorkingColor::from_srgb_u8(40, 80, 220, 255));
    let huge = AffineTransform::scale(f64::MAX * 0.75, 1.0)?;
    let leaf = RetainedLeaf::record(|draft| {
        draft.fill_rounded_rect(valid_rect, red.clone());
        draft.transformed(huge, |overflowing| {
            overflowing.fill_rounded_rect(empty_rect, blue.clone());
        });
    })?;
    assert!(leaf.is_cacheable());
    let extent = PixelExtent::new(128, 128)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    let doubled = AffineTransform::scale(2.0, 2.0)?;
    draft.draw(|frame| {
        frame.transformed(doubled, |scaled| scaled.place_retained(&leaf));
    });
    let mut scratch = super::super::PlanningScratch::default();
    let mut paths = PathCache::default();
    let mut plan = ExecutionPlan::empty(extent);
    let mut steps = Vec::new();
    scratch.plan_into_reporting(draft.finish_borrowed(), &mut paths, &mut plan, |error| {
        steps.push(lavashell_error_chain::next_step::NamesNextStep::next_step(
            error,
        ));
    })?;
    assert_eq!(
        steps,
        [lavashell_error_chain::next_step::NextStep::ChangeTheScene]
    );
    assert_eq!(plan.leaves().len(), 1);
    assert_eq!(plan.leaves()[0].ops().len(), 1);
    Ok(())
}

#[test]
fn a_failing_child_inside_a_group_leaves_its_siblings_drawn() -> Result<(), DrawError> {
    use crate::scalar::UnitInterval;
    use crate::scene::Group;

    let valid_rect = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 16.0, 16.0)?);
    let child_rect = RoundedRect::sharp(PixelRect::from_origin_size(4.0, 4.0, 8.0, 8.0)?);
    let red = Paint::solid(WorkingColor::from_srgb_u8(220, 40, 40, 255));
    let blue = Paint::solid(WorkingColor::from_srgb_u8(40, 80, 220, 255));
    let huge = AffineTransform::scale(f64::MAX * 0.75, 1.0)?;
    let doubled = AffineTransform::scale(2.0, 2.0)?;
    let extent = PixelExtent::new(128, 128)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    let faded = Group::with_opacity(UnitInterval::new(0.5)?);
    draft.draw(|frame| {
        frame.transformed(doubled, |scaled| {
            scaled.grouped(faded, |group| {
                group.fill_rounded_rect(valid_rect, red.clone());
                group.transformed(huge, |overflowing| {
                    overflowing.fill_rounded_rect(child_rect, blue.clone());
                });
            });
        });
    });
    let mut scratch = super::super::PlanningScratch::default();
    let mut paths = PathCache::default();
    let mut plan = ExecutionPlan::empty(extent);
    let mut steps = Vec::new();
    scratch.plan_into_reporting(draft.finish_borrowed(), &mut paths, &mut plan, |error| {
        steps.push(lavashell_error_chain::next_step::NamesNextStep::next_step(
            error,
        ));
    })?;
    assert_eq!(
        steps,
        [lavashell_error_chain::next_step::NextStep::ChangeTheScene]
    );
    assert_eq!(plan.op_count, 1);
    Ok(())
}
