// SPDX-License-Identifier: GPL-3.0-only
use super::{
    CARD, LIGHT, Screen, assert_near, fill, insert_leaf, leaf, painted, premultiplied, rect, tree,
};
use crate::test_error::TestError;
use lavashell_core::prelude::*;
use lavashell_core::scene::tree::{GroupScope, GroupValues, Node, SceneTree};
use lavashell_core::shape::{Corners, Radius, RoundedRect};
use lavashell_draw::WorkingPixel;
use lavashell_test_fixtures::insert;

fn cards() -> Vec<DrawCommand> {
    vec![
        fill(rect(1.0, 1.0, 9.0, 7.0), CARD),
        fill(rect(6.0, 4.0, 8.0, 6.0), LIGHT),
    ]
}

fn grouped(transform: Affine, opacity: f64, clip: Option<RoundedRect>) -> Node {
    let values = GroupValues {
        transform,
        opacity,
        clip,
        scope: None,
        stretch: None,
    };
    Node::Group(values.into())
}

#[test]
fn nested_groups_compose_their_transforms_clips_and_opacities() -> Result<(), TestError> {
    let outer = Affine::translate(Point::new(Dp::new(2.5), Dp::new(1.0)));
    let inner = Affine::scale(1.25, 1.25).translated(Point::new(Dp::new(12.0), Dp::new(9.0)));
    let clip = RoundedRect::new(rect(2.0, 2.0, 12.0, 9.0), Corners::all(Dp::new(3.0)));
    let nested = tree([
        insert(1, None, 0, grouped(outer, 0.8, None)),
        leaf(2, Some(1), cards())?,
        insert(3, Some(1), 1, grouped(inner, 0.5, Some(clip))),
        leaf(4, Some(3), cards())?,
    ])?;
    let flat = [
        vec![
            DrawCommand::Save,
            DrawCommand::Transform(outer),
            DrawCommand::Opacity(0.8),
        ],
        cards(),
        vec![
            DrawCommand::Save,
            DrawCommand::Transform(inner),
            DrawCommand::Clip {
                rect: clip.rect,
                corners: clip.corners.into(),
            },
            DrawCommand::Opacity(0.5),
        ],
        cards(),
        vec![DrawCommand::Restore; 4],
    ]
    .concat();
    assert_eq!(
        painted(&nested)?.pixels(),
        painted(&tree([leaf(1, None, flat)?])?)?.pixels()
    );
    Ok(())
}

fn scoped(transform: Affine, opacity: f64, scope: GroupScope) -> Node {
    let values = GroupValues {
        transform,
        opacity,
        scope: Some(scope.into()),
        ..GroupValues::default()
    };
    Node::Group(values.into())
}

#[test]
fn a_scoped_group_paints_like_its_scope_opened_around_the_commands_of_its_leaves()
-> Result<(), TestError> {
    let moved = Affine::scale(1.5, 1.25).translated(Point::new(Dp::new(3.0), Dp::new(2.0)));
    let scopes = [
        GroupScope::Effect {
            bounds: rect(0.0, 0.0, 14.0, 10.0),
            blur: NonNegativeDp::try_new(Dp::new(1.5))?,
            filter: None,
        },
        GroupScope::Clip {
            rect: rect(1.0, 1.0, 12.0, 9.0),
            corners: Corners::all(Radius::new(Dp::new(5.0), Dp::new(2.0))),
        },
    ];
    for scope in scopes {
        let grouped = tree([
            insert(1, None, 0, scoped(moved, 0.75, scope.clone())),
            leaf(2, Some(1), cards())?,
        ])?;
        let (opened, restores) = match &scope {
            GroupScope::Effect {
                bounds,
                blur,
                filter,
            } => {
                let effect = DrawCommand::EffectLayer {
                    bounds: *bounds,
                    blend: BlendMode::SourceOver,
                    blur: *blur,
                    filter: filter.clone(),
                };
                (effect, 3)
            }
            GroupScope::Clip { rect, corners } => {
                let clip = DrawCommand::Clip {
                    rect: *rect,
                    corners: *corners,
                };
                (clip, 2)
            }
        };
        let flat = [
            vec![
                DrawCommand::Save,
                DrawCommand::Transform(moved),
                DrawCommand::Opacity(0.75),
            ],
            vec![opened],
            cards(),
            vec![DrawCommand::Restore; restores],
        ]
        .concat();
        for dp_to_output in [Affine::IDENTITY, Affine::scale(2.0, 2.0)] {
            let shown = |scene: &SceneTree| -> Result<Vec<WorkingPixel>, TestError> {
                let mut screen = Screen::new(40, 30, dp_to_output)?;
                screen.paint_all(scene)?;
                assert_eq!(screen.painter.take_draw_failures().total(), 0);
                Ok(screen.pixels().to_vec())
            };
            assert_eq!(
                shown(&grouped)?,
                shown(&tree([leaf(1, None, flat.clone())?])?)?,
                "{scope:?} at {dp_to_output:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_damage_rectangle_repaints_every_pixel_that_it_covers_in_part() -> Result<(), TestError> {
    let disc = |color: Color| DrawCommand::Circle {
        center: Point::new(Dp::new(20.0), Dp::new(15.0)),
        radius: Dp::new(60.0),
        brush: color.into(),
    };
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&tree([leaf(1, None, vec![disc(CARD)])?])?)?;
    let damage = rect(4.6, 2.6, 5.0, 5.0);
    screen.paint(&tree([leaf(1, None, vec![disc(LIGHT)])?])?, Some(damage))?;
    for (x, y) in [(4, 2), (9, 7)] {
        assert_near(screen.pixel(x, y), premultiplied(LIGHT, 1.0)?);
    }
    for (x, y) in [(3, 2), (10, 7), (9, 8)] {
        assert_near(screen.pixel(x, y), premultiplied(CARD, 1.0)?);
    }
    Ok(())
}

#[test]
fn a_new_scene_painted_by_the_same_painter_shows_its_own_commands() -> Result<(), TestError> {
    let card = |color| tree([leaf(1, None, vec![fill(rect(2.0, 2.0, 9.0, 9.0), color)])?]);
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&card(CARD)?)?;
    screen.paint_all(&card(LIGHT)?)?;
    assert_near(screen.pixel(5, 5), premultiplied(LIGHT, 1.0)?);
    Ok(())
}

#[test]
fn only_a_leaf_drawn_by_the_device_scale_is_recorded_again_at_another_scale()
-> Result<(), TestError> {
    let blurred = DrawCommand::Backdrop {
        shape: rect(2.0, 2.0, 8.0, 8.0).into(),
        effect: Backdrop::blur(Dp::new(2.0))?,
    };
    let scene = tree([
        insert_leaf(1, vec![fill(rect(0.0, 0.0, 10.0, 10.0), CARD)])?,
        insert_leaf(2, vec![blurred])?,
    ])?;
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&scene)?;
    screen.dp_to_output = Affine::scale(2.0, 2.0);
    screen.paint_all(&scene)?;
    let stats = screen.painter.render_stats();
    assert_eq!((stats.cache_misses, stats.cache_hits), (3, 1));
    Ok(())
}
