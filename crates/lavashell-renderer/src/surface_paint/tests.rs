// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestError;
use crate::test_font::no_system_fonts;
use crate::test_surfaces::{EFFECT_SURFACE, WIDE_SURFACE};
use crate::text::TextConfiguration;
use lavashell_core::prelude::{Brush, Density, DpExt, DrawCommand, SceneTree};
use lavashell_core::scene::tree::{Change, Content, Packet, SceneNodeId};
use lavashell_store::Store;
use lavashell_test_fixtures::{issued_surface_id, tree_of_leaves, tree_with_leaf};
use std::convert::Infallible;
use std::time::Duration;

fn viewport() -> Viewport {
    Viewport::new(EFFECT_SURFACE.size(), Density::ONE)
}

fn whole() -> Rect {
    Rect::from_size(viewport().size)
}

fn scene() -> Result<SceneSnapshot, TestError> {
    let fill = DrawCommand::Fill {
        shape: Rect::new(0.dp(), 0.dp(), 10.dp(), 10.dp()).into(),
        brush: Brush::Solid(Color::WHITE),
    };
    Ok(tree_with_leaf([fill])?.snapshot())
}

fn inputs(lineage: TreeId) -> PixelInputs {
    PixelInputs {
        lineage,
        scene_generation: None,
    }
}

type ReadContents = fn() -> Result<SurfaceContents, TestError>;

fn current() -> ReadContents {
    || Ok(SurfaceContents::Current)
}

fn outdated() -> ReadContents {
    || Ok(SurfaceContents::Outdated)
}

fn unpreserved() -> ReadContents {
    || Ok(SurfaceContents::Unpreserved)
}

fn unreadable() -> Result<SurfaceContents, TestError> {
    Err(TestError::Unexpected(
        "a repaint without a read of the target",
    ))
}

#[test]
fn an_unchanged_frame_of_one_lineage_damages_nothing() -> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let mut damage = SurfaceDamage::default();
    let unchanged = inputs(snapshot.lineage());
    assert_eq!(
        damage.area(shown, viewport(), &unchanged, current())?,
        Some(whole())
    );
    assert_eq!(damage.area(shown, viewport(), &unchanged, current())?, None);
    Ok(())
}

#[test]
fn another_lineage_repaints_everything_without_reading_the_target() -> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let other = inputs(SceneTree::default().snapshot().lineage());
    let mut damage = SurfaceDamage::default();
    let _damage_of_the_first_frame_is_not_checked =
        damage.area(shown, viewport(), &inputs(snapshot.lineage()), current())?;
    assert_eq!(
        damage.area(shown, viewport(), &other, unreadable)?,
        Some(whole())
    );
    assert_eq!(damage.area(shown, viewport(), &other, current())?, None);
    Ok(())
}

#[test]
fn lost_pixels_damage_the_whole_viewport() -> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let unchanged = inputs(snapshot.lineage());
    let mut damage = SurfaceDamage::default();
    let _damage_of_the_first_frame_is_not_checked =
        damage.area(shown, viewport(), &unchanged, current())?;
    assert_eq!(
        damage.area(shown, viewport(), &unchanged, outdated())?,
        Some(whole())
    );
    Ok(())
}

#[test]
fn a_new_scene_image_damages_everything() -> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let unchanged = inputs(snapshot.lineage());
    let altered = [
        PixelInputs {
            scene_generation: Some(1),
            ..inputs(snapshot.lineage())
        },
        PixelInputs {
            scene_generation: Some(0),
            ..inputs(snapshot.lineage())
        },
    ];
    for changed in altered {
        let mut damage = SurfaceDamage::default();
        let _damage_of_the_first_frame_is_not_checked =
            damage.area(shown, viewport(), &unchanged, current())?;
        assert_eq!(
            damage.area(shown, viewport(), &changed, current())?,
            Some(whole())
        );
    }
    Ok(())
}

#[test]
fn an_invalidated_surface_damages_the_whole_viewport_next() -> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let unchanged = inputs(snapshot.lineage());
    let mut damage = SurfaceDamage::default();
    let _damage_of_the_first_frame_is_not_checked =
        damage.area(shown, viewport(), &unchanged, current())?;
    damage.invalidate();
    assert_eq!(
        damage.area(shown, viewport(), &unchanged, current())?,
        Some(whole())
    );
    Ok(())
}

#[test]
fn a_new_scale_damages_everything_and_an_unchanged_one_nothing() -> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let unchanged = inputs(snapshot.lineage());
    let wide = PixelScale::filling(viewport(), WIDE_SURFACE.pixel_size())?;
    let mut damage = SurfaceDamage::default();
    damage.draw_at(PixelScale::SQUARE);
    let _damage_of_the_first_frame_is_not_checked =
        damage.area(shown, viewport(), &unchanged, current())?;
    damage.draw_at(PixelScale::SQUARE);
    assert_eq!(damage.area(shown, viewport(), &unchanged, current())?, None);
    damage.draw_at(wide);
    assert_eq!(
        damage.area(shown, viewport(), &unchanged, current())?,
        Some(whole())
    );
    Ok(())
}

#[test]
fn a_new_outline_repaints_every_pixel_of_an_unchanged_frame() -> Result<(), TestError> {
    let snapshot = scene()?;
    let streams = StreamFrames::default();
    let request = FrameRequest {
        surface: issued_surface_id(0)?,
        scaled_viewport: ScaledViewport {
            viewport: viewport(),
            scale: PixelScale::SQUARE,
        },
        time: FrameTime::default(),
        snapshot: &snapshot,
        scene: None,
        streams: &streams,
    };
    let mut registered = Store::default();
    crate::register::register(&mut registered);
    let mut painter = Painter::new(
        &registered,
        &no_system_fonts(),
        TextConfiguration::QUARTER_PIXEL,
    )?;
    let mut paint = SurfacePaint::new(DamageMode::Tracked, None);
    let mut plan_scissor = |paint: &mut SurfacePaint| {
        (painter.plan_frame(paint, request, || {
            Ok::<_, Infallible>(SurfaceContents::Current)
        }))
        .map(ExecutionPlan::scissor)
    };
    let everything = plan_scissor(&mut paint)?;
    let unchanged = plan_scissor(&mut paint)?;
    paint.set_outline(Some(PathData::default()));
    let outlined = plan_scissor(&mut paint)?;
    assert_ne!(unchanged, everything);
    assert_eq!(outlined, everything);
    Ok(())
}

#[test]
fn keeping_unpresented_damage_carries_partial_damage_across_a_skipped_frame()
-> Result<(), TestError> {
    let first_rect = Rect::new(10.dp(), 10.dp(), 10.dp(), 10.dp());
    let second_rect = Rect::new(30.dp(), 10.dp(), 10.dp(), 10.dp());
    let leaf = |rect: Rect| -> Result<Content, TestError> {
        let fill = DrawCommand::Fill {
            shape: rect.into(),
            brush: Brush::Solid(Color::WHITE),
        };
        Ok(Content::Packet(Packet::new(Arc::from([fill]))?))
    };
    let mut tree = tree_of_leaves([leaf(first_rect)?, leaf(second_rect)?])?;
    let initial = tree.snapshot();
    let mut damage = SurfaceDamage::default();
    let unchanged = inputs(initial.lineage());
    assert_eq!(
        damage.area(
            initial.at(Duration::ZERO),
            viewport(),
            &unchanged,
            current()
        )?,
        Some(whole())
    );
    tree.apply_change(
        SceneTree::ROOT,
        Change::SetContent {
            id: SceneNodeId(1),
            content: leaf(first_rect)?,
        },
    )?;
    let skipped = tree.snapshot();
    let first_damage = damage.area(
        skipped.at(Duration::ZERO),
        viewport(),
        &unchanged,
        current(),
    )?;
    assert_eq!(
        first_damage,
        Some(Rect::new(9.dp(), 9.dp(), 12.dp(), 12.dp()))
    );
    damage.keep_unpresented();
    tree.apply_change(
        SceneTree::ROOT,
        Change::SetContent {
            id: SceneNodeId(2),
            content: leaf(second_rect)?,
        },
    )?;
    let next = tree.snapshot();
    let combined = damage.area(next.at(Duration::ZERO), viewport(), &unchanged, current())?;
    assert_eq!(combined, Some(Rect::new(9.dp(), 9.dp(), 32.dp(), 12.dp())));
    assert_ne!(combined, Some(whole()));
    assert_eq!(
        damage.area(next.at(Duration::ZERO), viewport(), &unchanged, current())?,
        None
    );
    Ok(())
}

fn solid_leaf(rect: Rect) -> Result<Content, TestError> {
    let fill = DrawCommand::Fill {
        shape: rect.into(),
        brush: Brush::Solid(Color::WHITE),
    };
    Ok(Content::Packet(Packet::new(Arc::from([fill]))?))
}

fn flatten_frame_plan_error(error: FramePlanError<TestError>) -> TestError {
    match error {
        FramePlanError::BufferSize(error) => TestError::Number(error),
        FramePlanError::Extent(error) => TestError::Drawing(error),
        FramePlanError::ReadContents(error) => error,
        FramePlanError::Paint(error) => TestError::Renderer(error),
    }
}

#[test]
fn first_frame_and_invalidated_states_do_not_read_target_contents() -> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let unchanged = inputs(snapshot.lineage());
    let wide = PixelScale::filling(viewport(), WIDE_SURFACE.pixel_size())?;
    let mut damage = SurfaceDamage::default();

    assert_eq!(
        damage.area(shown, viewport(), &unchanged, unreadable)?,
        Some(whole())
    );
    assert_eq!(damage.area(shown, viewport(), &unchanged, current())?, None);

    damage.invalidate();
    assert_eq!(
        damage.area(shown, viewport(), &unchanged, unreadable)?,
        Some(whole())
    );
    assert_eq!(damage.area(shown, viewport(), &unchanged, current())?, None);

    damage.draw_at(PixelScale::SQUARE);
    assert_eq!(
        damage.area(shown, viewport(), &unchanged, unreadable)?,
        Some(whole())
    );
    damage.draw_at(wide);
    assert_eq!(
        damage.area(shown, viewport(), &unchanged, unreadable)?,
        Some(whole())
    );

    let streams = StreamFrames::default();
    let request = FrameRequest {
        surface: issued_surface_id(0)?,
        scaled_viewport: ScaledViewport {
            viewport: viewport(),
            scale: PixelScale::SQUARE,
        },
        time: FrameTime::default(),
        snapshot: &snapshot,
        scene: None,
        streams: &streams,
    };
    let mut registered = Store::default();
    crate::register::register(&mut registered);
    let mut painter = Painter::new(
        &registered,
        &no_system_fonts(),
        TextConfiguration::QUARTER_PIXEL,
    )?;
    let mut paint = SurfacePaint::new(DamageMode::Tracked, None);
    let initial_scissor = painter
        .plan_frame(&mut paint, request, unreadable)
        .map_err(flatten_frame_plan_error)?
        .scissor();
    paint.set_outline(Some(PathData::default()));
    let outlined_scissor = painter
        .plan_frame(&mut paint, request, unreadable)
        .map_err(flatten_frame_plan_error)?
        .scissor();
    assert_eq!(outlined_scissor, initial_scissor);
    Ok(())
}

#[test]
fn scene_backed_unpreserved_surface_stays_untracked_across_generation_changes()
-> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let other_lineage = SceneTree::default().snapshot().lineage();
    let mut damage = SurfaceDamage::default();

    let frame = |generation| PixelInputs {
        lineage: snapshot.lineage(),
        scene_generation: Some(generation),
    };
    assert_eq!(
        damage.area(shown, viewport(), &frame(1), unreadable)?,
        Some(whole())
    );
    assert_eq!(
        damage.area(shown, viewport(), &frame(2), unpreserved())?,
        Some(whole())
    );
    assert!(matches!(damage.history, DamageHistory::Unpreserved));
    assert!(damage.unpresented.is_none());

    assert_eq!(
        damage.area(shown, viewport(), &frame(3), unpreserved())?,
        Some(whole())
    );
    assert!(matches!(damage.history, DamageHistory::Unpreserved));
    assert!(damage.unpresented.is_none());

    let switched = PixelInputs {
        lineage: other_lineage,
        scene_generation: Some(4),
    };
    assert_eq!(
        damage.area(shown, viewport(), &switched, unpreserved())?,
        Some(whole())
    );
    assert!(matches!(damage.history, DamageHistory::Unpreserved));
    assert!(damage.unpresented.is_none());
    Ok(())
}

#[test]
fn unpreserved_contents_skip_tracking_and_transition_cleanly_to_preserved() -> Result<(), TestError>
{
    let first_rect = Rect::new(10.dp(), 10.dp(), 10.dp(), 10.dp());
    let second_rect = Rect::new(30.dp(), 10.dp(), 10.dp(), 10.dp());
    for recovery in [current(), outdated()] {
        let mut tree = tree_of_leaves([solid_leaf(first_rect)?, solid_leaf(second_rect)?])?;
        let initial = tree.snapshot();
        let unchanged = inputs(initial.lineage());
        let mut damage = SurfaceDamage::default();

        assert_eq!(
            damage.area(
                initial.at(Duration::ZERO),
                viewport(),
                &unchanged,
                unreadable
            )?,
            Some(whole())
        );
        assert_eq!(
            damage.area(
                initial.at(Duration::ZERO),
                viewport(),
                &unchanged,
                unpreserved()
            )?,
            Some(whole())
        );
        assert!(matches!(damage.history, DamageHistory::Unpreserved));
        assert!(damage.unpresented.is_none());
        damage.keep_unpresented();

        assert_eq!(
            damage.area(
                initial.at(Duration::ZERO),
                viewport(),
                &unchanged,
                unpreserved()
            )?,
            Some(whole())
        );
        assert!(matches!(damage.history, DamageHistory::Unpreserved));
        assert!(damage.unpresented.is_none());

        assert_eq!(
            damage.area(initial.at(Duration::ZERO), viewport(), &unchanged, recovery)?,
            Some(whole())
        );
        assert!(matches!(damage.history, DamageHistory::Preserved { .. }));
        assert_eq!(
            damage.area(
                initial.at(Duration::ZERO),
                viewport(),
                &unchanged,
                current()
            )?,
            None
        );

        tree.apply_change(
            SceneTree::ROOT,
            Change::SetContent {
                id: SceneNodeId(1),
                content: solid_leaf(first_rect)?,
            },
        )?;
        let partial = tree.snapshot();
        assert_eq!(
            damage.area(
                partial.at(Duration::ZERO),
                viewport(),
                &unchanged,
                current()
            )?,
            Some(Rect::new(9.dp(), 9.dp(), 12.dp(), 12.dp()))
        );
    }
    Ok(())
}

#[test]
fn dropping_from_current_to_unpreserved_clears_tracker_before_returning_to_current()
-> Result<(), TestError> {
    let snapshot = scene()?;
    let shown = snapshot.at(Duration::ZERO);
    let unchanged = inputs(snapshot.lineage());
    let mut damage = SurfaceDamage::default();

    assert_eq!(
        damage.area(shown, viewport(), &unchanged, current())?,
        Some(whole())
    );
    assert_eq!(damage.area(shown, viewport(), &unchanged, current())?, None);

    assert_eq!(
        damage.area(shown, viewport(), &unchanged, unpreserved())?,
        Some(whole())
    );
    assert!(matches!(damage.history, DamageHistory::Unpreserved));
    assert!(damage.unpresented.is_none());
    damage.keep_unpresented();

    assert_eq!(
        damage.area(shown, viewport(), &unchanged, current())?,
        Some(whole())
    );
    assert_eq!(damage.area(shown, viewport(), &unchanged, current())?, None);
    Ok(())
}
