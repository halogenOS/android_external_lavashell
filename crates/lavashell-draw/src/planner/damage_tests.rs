// SPDX-License-Identifier: GPL-3.0-only
use super::tests::{
    PlanTestFailure, ReadsBlurredDestination, backdrops, blur_of, composites, plan_of, reach_of,
    rect, red, scissors_of, sharp,
};
use super::{ExecutionPlan, FramePlanner, PassKind, TargetStart, WorkingTargetId};
use crate::DrawError;
use crate::blend::BlendMode;
use crate::blur::BlurEdgeMode;
use crate::color::WorkingColor;
use crate::geometry::{AffineTransform, PixelExtent, PixelRect, RoundedRect};
use crate::program::{DestinationBlur, ProgramCall, ReadsDestination};
use crate::scalar::{NonNegativeScalar, PositiveScalar, UnitInterval};
use crate::scene::{BackdropBlur, FrameSession, Group, GroupLayer, LeafDraft};

const SCRATCH: WorkingTargetId = WorkingTargetId::ROOT.nested();

fn extent() -> Result<PixelExtent, DrawError> {
    PixelExtent::new(400, 400)
}

fn everywhere() -> Result<RoundedRect, DrawError> {
    sharp(0.0, 0.0, 400.0, 400.0)
}

fn frost() -> Result<BackdropBlur, DrawError> {
    blur_of(everywhere()?, 3.0)
}

fn lens_region() -> Result<RoundedRect, DrawError> {
    sharp(200.0, 100.0, 300.0, 300.0)
}

fn lens() -> Result<BackdropBlur, DrawError> {
    blur_of(lens_region()?, 2.0)
}

fn caret() -> Result<PixelRect, DrawError> {
    rect(180.0, 190.0, 190.0, 200.0)
}

fn covers(outer: PixelRect, inner: PixelRect) -> bool {
    outer.union(inner) == outer
}

fn grown(area: PixelRect, sigma: f64) -> Result<PixelRect, DrawError> {
    area.grown_within(reach_of(sigma, extent()?)?, extent()?)
}

fn reach_in_whole_pixels(sigma: f64, extent: PixelExtent) -> Result<f64, DrawError> {
    Ok(reach_of(sigma, extent)?.ceil())
}

fn reach(sigma: f64) -> Result<f64, DrawError> {
    reach_in_whole_pixels(sigma, extent()?)
}

fn painted_scissor(plan: &ExecutionPlan) -> Result<PixelRect, PlanTestFailure> {
    let scissors = scissors_of(plan, SCRATCH);
    match scissors.split_first() {
        Some((first, rest)) if rest.iter().all(|scissor| scissor == first) => Ok(*first),
        _ => Err(PlanTestFailure::UnexpectedPasses),
    }
}

fn plan_over_red(
    damage: PixelRect,
    build: impl FnOnce(&mut LeafDraft),
) -> Result<ExecutionPlan, DrawError> {
    plan_over_red_requesting(Some(damage), build)
}

fn plan_over_red_requesting(
    damage: Option<PixelRect>,
    build: impl FnOnce(&mut LeafDraft),
) -> Result<ExecutionPlan, DrawError> {
    let everywhere = everywhere()?;
    plan_of(extent()?, damage, |leaf| {
        leaf.fill_rounded_rect(everywhere, red());
        build(leaf);
    })
}

fn glass_read() -> Result<ReadsDestination, DrawError> {
    Ok(ReadsDestination {
        reach: NonNegativeScalar::new(4.0)?,
        blur: Some(DestinationBlur {
            sigma: PositiveScalar::new(3.0)?,
            edge: BlurEdgeMode::Clamp,
        }),
    })
}

#[test]
fn a_damage_under_a_backdrop_grows_by_its_reach_and_is_copied_from_a_target_painted_a_reach_wider()
-> Result<(), PlanTestFailure> {
    let frost = frost()?;
    let caret = caret()?;
    let plan = plan_over_red(caret, |leaf| leaf.backdrop_blur(frost))?;
    let r = reach(3.0)?;
    let changed = rect(180.0 - r, 190.0 - r, 190.0 + r, 200.0 + r)?;
    let painted = rect(
        180.0 - 2.0 * r,
        190.0 - 2.0 * r,
        190.0 + 2.0 * r,
        200.0 + 2.0 * r,
    )?;
    assert_eq!(plan.scissor(), Some(changed));
    assert_eq!(painted_scissor(&plan)?, painted);
    let [blurred] = backdrops(&plan)
        .try_into()
        .map_err(|_others| PlanTestFailure::UnexpectedPasses)?;
    assert_eq!((blurred.target(), blurred.written()), (SCRATCH, changed));
    let [copied] = composites(&plan)
        .try_into()
        .map_err(|_others| PlanTestFailure::UnexpectedPasses)?;
    assert_eq!(
        (copied.source(), copied.destination(), copied.bounds()),
        (SCRATCH, WorkingTargetId::ROOT, changed)
    );
    let group = copied.group();
    assert_eq!(
        (group.blend(), group.opacity(), group.layer()),
        (BlendMode::Src, UnitInterval::ONE, GroupLayer::Isolated)
    );
    assert_eq!(plan.metrics().offscreen_targets, 1);
    Ok(())
}

#[test]
fn a_frame_redrawn_on_a_scratch_target_starts_it_as_the_frame_starts_and_only_copies_it_onto_the_frame()
-> Result<(), PlanTestFailure> {
    let (frost, caret) = (frost()?, caret()?);
    let background = WorkingColor::from_srgb_u8(20, 30, 40, 100);
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent()?);
    draft.clear(background);
    draft.set_damage(caret);
    draft.draw(|leaf| leaf.backdrop_blur(frost));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let starts: Vec<_> = (plan.passes().iter())
        .filter_map(|pass| match pass {
            PassKind::Geometry(geometry) => Some((geometry.target(), geometry.start())),
            PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => None,
        })
        .collect();
    assert_eq!(
        starts,
        [(SCRATCH, Some(TargetStart::FrameClear(background)))]
    );
    let [copied] = composites(&plan)
        .try_into()
        .map_err(|_others| PlanTestFailure::UnexpectedPasses)?;
    assert_eq!(
        (copied.source(), copied.destination()),
        (SCRATCH, WorkingTargetId::ROOT)
    );
    Ok(())
}

#[test]
fn a_damage_beside_a_backdrop_grows_only_into_the_part_of_the_backdrop_within_its_reach()
-> Result<(), PlanTestFailure> {
    let region = sharp(100.0, 100.0, 300.0, 300.0)?;
    let blur = blur_of(region, 3.0)?;
    let damage = rect(90.0, 90.0, 110.0, 110.0)?;
    let plan = plan_over_red(damage, |leaf| leaf.backdrop_blur(blur))?;
    let r = reach(3.0)?;
    assert_eq!(
        plan.scissor(),
        Some(rect(90.0, 90.0, 110.0 + r, 110.0 + r)?)
    );
    let backdrop_reads_from = (100.0 - r).min(90.0);
    assert_eq!(
        painted_scissor(&plan)?,
        rect(
            backdrop_reads_from,
            backdrop_reads_from,
            110.0 + 2.0 * r,
            110.0 + 2.0 * r
        )?
    );
    Ok(())
}

#[test]
fn a_damage_spreads_through_backdrops_in_drawing_order_and_each_reads_what_the_next_needs()
-> Result<(), PlanTestFailure> {
    let (frost, lens, caret) = (frost()?, lens()?, caret()?);
    let plan = plan_over_red(caret, |leaf| {
        leaf.backdrop_blur(frost);
        leaf.backdrop_blur(lens);
    })?;
    let (frosting, lensing) = (reach(3.0)?, reach(2.0)?);
    let changed = rect(
        180.0 - frosting,
        190.0 - frosting - lensing,
        190.0 + frosting + lensing,
        200.0 + frosting + lensing,
    )?;
    assert_eq!(plan.scissor(), Some(changed));
    let painted = painted_scissor(&plan)?;
    let [frosted, lensed] = backdrops(&plan)
        .try_into()
        .map_err(|_others| PlanTestFailure::UnexpectedPasses)?;
    assert!(covers(frosted.written(), grown(lensed.written(), 2.0)?));
    assert!(covers(frosted.written(), changed));
    assert!(covers(painted, grown(frosted.written(), 3.0)?));
    assert!(covers(changed, lensed.written()));
    Ok(())
}

#[test]
fn a_backdrop_in_a_fade_reads_a_frame_backdrop_written_as_far_as_the_fade_needs()
-> Result<(), PlanTestFailure> {
    let (frost, lens, caret) = (frost()?, lens()?, caret()?);
    let half = Group::with_opacity(UnitInterval::new(0.5)?);
    let plan = plan_over_red(caret, |leaf| {
        leaf.backdrop_blur(frost);
        leaf.grouped(half, |faded| faded.backdrop_blur(lens));
    })?;
    let painted = painted_scissor(&plan)?;
    let [frosted, lensed] = backdrops(&plan)
        .try_into()
        .map_err(|_others| PlanTestFailure::UnexpectedPasses)?;
    let lens_reads = grown(lensed.written(), 2.0)?;
    let needed = lens_reads.intersect(painted).unwrap_or(lens_reads);
    assert!(covers(frosted.written(), needed));
    assert!(covers(painted, grown(caret, 3.0)?));
    Ok(())
}

#[test]
fn a_frame_backdrop_is_written_as_far_as_a_program_drawn_after_it_reads_the_destination()
-> Result<(), PlanTestFailure> {
    let (frost, caret) = (frost()?, caret()?);
    let lens = lens_region()?;
    let read = glass_read()?;
    let plan = plan_over_red(caret, |leaf| {
        leaf.backdrop_blur(frost);
        leaf.run_program(
            lens,
            ProgramCall::<ReadsBlurredDestination>::new((), [], read),
        );
    })?;
    let frosting = reach(3.0)?;
    let reading = read.reach.get() + reach(3.0)?;
    let (top, right, bottom) = (
        190.0 - frosting - reading,
        190.0 + frosting + reading,
        200.0 + frosting + reading,
    );
    assert_eq!(
        plan.scissor(),
        Some(rect(180.0 - frosting, top, right, bottom)?)
    );
    let [frosted] = backdrops(&plan)
        .try_into()
        .map_err(|_others| PlanTestFailure::UnexpectedPasses)?;
    let lensed = rect(200.0, top, right, bottom)?;
    assert!(covers(
        frosted.written(),
        lensed.grown_within(reading, extent()?)?
    ));
    assert!(covers(
        painted_scissor(&plan)?,
        grown(frosted.written(), 3.0)?
    ));
    Ok(())
}

#[test]
fn a_damage_near_a_scaled_program_reading_the_destination_grows_by_its_reach_scaled_to_pixels()
-> Result<(), PlanTestFailure> {
    let region = sharp(50.0, 50.0, 150.0, 150.0)?;
    let damage = rect(90.0, 90.0, 110.0, 110.0)?;
    let read = glass_read()?;
    let doubled = AffineTransform::scale(2.0, 2.0)?;
    let plan = plan_of(extent()?, Some(damage), |leaf| {
        leaf.transformed(doubled, |scaled| {
            scaled.run_program(
                region,
                ProgramCall::<ReadsBlurredDestination>::new((), [], read),
            );
        });
    })?;
    let reading = 2.0 * read.reach.get() + reach(3.0)?;
    assert_eq!(
        plan.scissor(),
        Some(rect(90.0, 90.0, 110.0 + reading, 110.0 + reading)?)
    );
    Ok(())
}

#[test]
fn a_damage_beyond_the_reach_of_a_clipped_backdrop_is_drawn_on_the_frame_as_requested()
-> Result<(), PlanTestFailure> {
    let frost = frost()?;
    let clip = sharp(100.0, 100.0, 200.0, 200.0)?;
    let damage = rect(230.0, 150.0, 240.0, 160.0)?;
    let plan = plan_over_red(damage, |leaf| {
        leaf.clipped(clip, |clipped| clipped.backdrop_blur(frost));
    })?;
    assert_eq!(plan.scissor(), Some(damage));
    assert_eq!(scissors_of(&plan, WorkingTargetId::ROOT), [damage]);
    assert_eq!(plan.metrics().offscreen_targets, 0);
    assert_eq!(backdrops(&plan), []);
    Ok(())
}

#[test]
fn a_backdrop_in_an_isolated_group_grows_the_damage_and_reads_only_its_own_layer()
-> Result<(), PlanTestFailure> {
    let (frost, caret) = (frost()?, caret()?);
    let multiplying = Group {
        blend: BlendMode::Multiply,
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let everywhere = everywhere()?;
    let plan = plan_over_red(caret, |leaf| {
        leaf.grouped(multiplying, |isolated| {
            isolated.fill_rounded_rect(everywhere, red());
            isolated.backdrop_blur(frost);
        });
    })?;
    let r = reach(3.0)?;
    let changed = rect(180.0 - r, 190.0 - r, 190.0 + r, 200.0 + r)?;
    assert_eq!(plan.scissor(), Some(changed));
    assert_eq!(scissors_of(&plan, WorkingTargetId::ROOT), [changed]);
    let composited = (plan.passes().iter())
        .filter(|pass| matches!(pass, PassKind::CompositeTarget(_)))
        .count();
    assert_eq!(composited, 1);
    Ok(())
}

#[test]
fn a_caret_over_a_surface_wide_backdrop_on_a_large_surface_redraws_a_small_region()
-> Result<(), PlanTestFailure> {
    let extent = PixelExtent::new(3840, 2160)?;
    let veil = blur_of(sharp(0.0, 0.0, 3840.0, 2160.0)?, 56.0)?;
    let caret = rect(1900.0, 1000.0, 1904.0, 1020.0)?;
    let wallpaper = sharp(0.0, 0.0, 3840.0, 2160.0)?;
    let plan = plan_of(extent, Some(caret), |leaf| {
        leaf.fill_rounded_rect(wallpaper, red());
        leaf.backdrop_blur(veil);
    })?;
    let r = reach_in_whole_pixels(56.0, extent)?;
    let changed = rect(1900.0 - r, 1000.0 - r, 1904.0 + r, 1020.0 + r)?;
    let painted = rect(
        1900.0 - 2.0 * r,
        1000.0 - 2.0 * r,
        1904.0 + 2.0 * r,
        1020.0 + 2.0 * r,
    )?;
    assert_eq!(plan.scissor(), Some(changed));
    assert_eq!(scissors_of(&plan, SCRATCH), [painted]);
    let surface = 3840.0 * 2160.0;
    assert!(painted.width() * painted.height() < surface / 4.0);
    Ok(())
}

fn regions_beyond_every_edge(gap: f64) -> Result<[RoundedRect; 4], DrawError> {
    let (near, far) = (-gap - 100.0, 400.0 + gap);
    Ok([
        sharp(near, 100.0, near + 100.0, 300.0)?,
        sharp(far, 100.0, far + 100.0, 300.0)?,
        sharp(100.0, near, 300.0, near + 100.0)?,
        sharp(100.0, far, 300.0, far + 100.0)?,
    ])
}

fn assert_reads_beyond_the_surface_leave_the_damage_as_requested(
    gap: f64,
    read_within: impl Fn(&mut LeafDraft, RoundedRect),
) -> Result<(), PlanTestFailure> {
    let whole = PixelRect::from_extent(extent()?);
    let caret = caret()?;
    for region in regions_beyond_every_edge(gap)? {
        for (requested, expected) in [(None, whole), (Some(caret), caret)] {
            let plan = plan_over_red_requesting(requested, |leaf| read_within(leaf, region))?;
            assert_eq!(plan.scissor(), Some(expected));
            assert_eq!(scissors_of(&plan, WorkingTargetId::ROOT), [expected]);
            assert_eq!(plan.metrics().offscreen_targets, 0);
            assert_eq!(backdrops(&plan), []);
        }
    }
    Ok(())
}

#[test]
fn a_backdrop_lying_beyond_every_surface_edge_by_more_than_its_reach_leaves_the_damage_as_requested()
-> Result<(), PlanTestFailure> {
    let frost = frost()?;
    assert_reads_beyond_the_surface_leave_the_damage_as_requested(
        reach(3.0)? + 1.0,
        |leaf, region| leaf.backdrop_blur(BackdropBlur { region, ..frost }),
    )
}

#[test]
fn a_glass_program_lying_beyond_every_surface_edge_by_more_than_its_reach_leaves_the_damage_as_requested()
-> Result<(), PlanTestFailure> {
    let read = glass_read()?;
    assert_reads_beyond_the_surface_leave_the_damage_as_requested(
        read.reach.get() + reach(3.0)? + 1.0,
        |leaf, region| {
            leaf.run_program(
                region,
                ProgramCall::<ReadsBlurredDestination>::new((), [], read),
            );
        },
    )
}

#[test]
fn a_failing_destination_read_in_damage_falls_back_to_full_damage_and_reports_the_error()
-> Result<(), PlanTestFailure> {
    let extent = extent()?;
    let caret = caret()?;
    let frost = frost()?;
    let everywhere = everywhere()?;
    let huge = AffineTransform::scale(f64::MAX * 0.75, 1.0)?;
    let doubled = AffineTransform::scale(2.0, 2.0)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.set_damage(caret);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(everywhere, red());
        leaf.transformed(doubled, |scaled| {
            scaled.transformed(huge, |overflowing| {
                overflowing.backdrop_blur(frost);
            });
        });
    });
    let mut scratch = super::PlanningScratch::default();
    let mut paths = crate::primitive::PathCache::default();
    let mut plan = ExecutionPlan::empty(extent);
    let mut steps = Vec::new();
    scratch.plan_into_reporting(draft.finish_borrowed(), &mut paths, &mut plan, |error| {
        steps.push(lavashell_error_chain::next_step::NamesNextStep::next_step(
            error,
        ));
    })?;
    assert_eq!(plan.scissor(), Some(PixelRect::from_extent(extent)));
    assert_eq!(
        steps,
        [lavashell_error_chain::next_step::NextStep::ChangeTheScene]
    );
    Ok(())
}

#[test]
fn full_extent_damage_with_destination_reads_plans_full_scissor_on_root_matching_strict_planning()
-> Result<(), PlanTestFailure> {
    let extent = extent()?;
    let full = PixelRect::from_extent(extent);
    let everywhere = everywhere()?;
    let frost = frost()?;
    let lens = lens_region()?;
    let read = glass_read()?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(everywhere, red());
        leaf.backdrop_blur(frost);
        leaf.run_program(
            lens,
            ProgramCall::<ReadsBlurredDestination>::new((), [], read),
        );
    });
    let scene = draft.finish_borrowed();
    let strict_plan = FramePlanner::default().plan(scene)?;
    let mut scratch = super::PlanningScratch::default();
    let mut paths = crate::primitive::PathCache::default();
    let mut reported_plan = ExecutionPlan::empty(extent);
    let mut steps = Vec::new();
    scratch.plan_into_reporting(scene, &mut paths, &mut reported_plan, |error| {
        steps.push(lavashell_error_chain::next_step::NamesNextStep::next_step(
            error,
        ));
    })?;
    assert_eq!(steps, []);
    assert_eq!(reported_plan.scissor(), Some(full));
    assert_eq!(
        scissors_of(&reported_plan, WorkingTargetId::ROOT),
        [full, full]
    );
    assert_eq!(reported_plan.metrics().offscreen_targets, 0);
    assert_eq!(reported_plan, strict_plan);
    Ok(())
}

#[test]
fn full_extent_damage_reporting_still_reports_scene_errors_under_destination_reads()
-> Result<(), PlanTestFailure> {
    let extent = extent()?;
    let frost = frost()?;
    let everywhere = everywhere()?;
    let huge = AffineTransform::scale(f64::MAX * 0.75, 1.0)?;
    let doubled = AffineTransform::scale(2.0, 2.0)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(everywhere, red());
        leaf.transformed(doubled, |scaled| {
            scaled.transformed(huge, |overflowing| {
                overflowing.backdrop_blur(frost);
            });
        });
    });
    let mut scratch = super::PlanningScratch::default();
    let mut paths = crate::primitive::PathCache::default();
    let mut plan = ExecutionPlan::empty(extent);
    let mut steps = Vec::new();
    scratch.plan_into_reporting(draft.finish_borrowed(), &mut paths, &mut plan, |error| {
        steps.push(lavashell_error_chain::next_step::NamesNextStep::next_step(
            error,
        ));
    })?;
    assert_eq!(plan.scissor(), Some(PixelRect::from_extent(extent)));
    assert_eq!(
        steps,
        [lavashell_error_chain::next_step::NextStep::ChangeTheScene]
    );
    Ok(())
}
