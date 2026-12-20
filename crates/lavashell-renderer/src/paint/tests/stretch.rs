// SPDX-License-Identifier: GPL-3.0-only
use super::{Screen, assert_near, fill, leaf, premultiplied, rect, tree};
use crate::test_error::TestError;
use lavashell_core::prelude::*;
use lavashell_core::scene::tree::{
    Change, Content, DamageTracker, EdgeStretch, Group, GroupScope, GroupValues, NON_ZERO_EPSILON,
    Node, Packet, SceneNodeId, SceneTree, Slot, TranslationAlignment, damp_stretch,
};
use lavashell_core::scroll::ScrollState;
use lavashell_core::shape::{Corners, RoundedRect as SceneRoundedRect};
use lavashell_core::view::{InputEvent, frame_into_at};
use lavashell_test_fixtures::{NoText, WithoutFailures, finger_at_millis, insert};
use std::sync::Arc;
use std::time::Duration;

const SURFACE_WIDTH: u32 = 160;
const SURFACE_HEIGHT: u32 = 160;
const VIEWPORT_X: f64 = 20.0;
const VIEWPORT_Y: f64 = 30.0;
const VIEWPORT_SIZE: f64 = 100.0;

const OUTER_BG: Color = Color::rgb(0x0020_B030);
const FIRST_STRIPE: Color = Color::rgb(0x00E0_2020);
const SECOND_STRIPE: Color = Color::rgb(0x0020_40E0);
const ACCENT: Color = Color::rgb(0x00E8_C820);

fn full_damage() -> Rect {
    rect(
        0.0,
        0.0,
        f64::from(SURFACE_WIDTH),
        f64::from(SURFACE_HEIGHT),
    )
}

fn striped_tree(
    axis: Axis,
    stretch: Option<EdgeStretch>,
    extra: Option<DrawCommand>,
) -> Result<SceneTree, TestError> {
    let local_first = match axis {
        Axis::Vertical => rect(0.0, 0.0, VIEWPORT_SIZE, VIEWPORT_SIZE * 0.5),
        Axis::Horizontal => rect(0.0, 0.0, VIEWPORT_SIZE * 0.5, VIEWPORT_SIZE),
    };
    let local_second = match axis {
        Axis::Vertical => rect(0.0, VIEWPORT_SIZE * 0.5, VIEWPORT_SIZE, VIEWPORT_SIZE * 0.5),
        Axis::Horizontal => rect(VIEWPORT_SIZE * 0.5, 0.0, VIEWPORT_SIZE * 0.5, VIEWPORT_SIZE),
    };
    let mut commands = vec![
        fill(local_first, FIRST_STRIPE),
        fill(local_second, SECOND_STRIPE),
    ];
    if let Some(command) = extra {
        commands.push(command);
    }
    let background = Packet::new(Arc::from([fill(
        rect(
            0.0,
            0.0,
            f64::from(SURFACE_WIDTH),
            f64::from(SURFACE_HEIGHT),
        ),
        OUTER_BG,
    )]))?;
    let content = Packet::new(Arc::from(commands))?;
    tree([
        insert(1, None, 0, Node::Leaf(Content::Packet(background))),
        insert(
            2,
            None,
            1,
            Node::Group(
                GroupValues {
                    transform: Affine::translate(Point::new(
                        Dp::new(VIEWPORT_X),
                        Dp::new(VIEWPORT_Y),
                    )),
                    stretch,
                    ..GroupValues::default()
                }
                .into(),
            ),
        ),
        insert(3, Some(2), 0, Node::Leaf(Content::Packet(content))),
    ])
}

fn local_viewport() -> Rect {
    rect(0.0, 0.0, VIEWPORT_SIZE, VIEWPORT_SIZE)
}

fn closed_form_stretch_source(coord: f64, origin: f64, size: f64, stretch: f64) -> f64 {
    let u = ((coord - origin) / size).clamp(0.0, 1.0);
    let mapped = if stretch > 0.0 {
        1.0 / (1.0 + stretch) - (1.0 - u) / (1.0 + stretch * (1.0 - 0.7 * u))
    } else if stretch < 0.0 {
        let a = -stretch;
        1.0 - 1.0 / (1.0 + a) + u / (1.0 + a * (0.3 + 0.7 * u))
    } else {
        u
    };
    let min_center = origin.floor() + 0.5;
    let max_center = (origin + size).ceil() - 0.5;
    (origin + size * mapped).clamp(min_center, max_center)
}

fn expected_two_stripe_color(
    coord: f64,
    origin: f64,
    size: f64,
    stretch: f64,
) -> Result<lavashell_draw::WorkingPixel, TestError> {
    let src = closed_form_stretch_source(coord, origin, size, stretch);
    let boundary = origin + size * 0.5;
    let first = premultiplied(FIRST_STRIPE, 1.0)?;
    let second = premultiplied(SECOND_STRIPE, 1.0)?;
    let centred = src - 0.5;
    let low = centred.floor();
    let frac = centred - low;
    let sample = |pixel: f64| if pixel < boundary { first } else { second };
    Ok(sample(low) * (1.0 - frac) + sample(low + 1.0) * frac)
}

#[test]
fn top_pull_anchors_top_edge_shifts_interior_non_linearly_and_leaves_outside_untouched()
-> Result<(), TestError> {
    let intensity = damp_stretch(1.0);
    let stretch = EdgeStretch::along(local_viewport(), Axis::Vertical, intensity);
    let scene = striped_tree(Axis::Vertical, Some(stretch), None)?;
    let mut screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    screen.paint(&scene, Some(full_damage()))?;
    assert_eq!(screen.painter.take_draw_failures().total(), 0);

    assert_near(screen.pixel(70, 30), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(70, 29), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(70, 130), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(19, 70), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(120, 70), premultiplied(OUTER_BG, 1.0)?);

    assert_near(screen.pixel(70, 81), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(70, 83), premultiplied(SECOND_STRIPE, 1.0)?);

    for y in 30_u32..130 {
        let expected =
            expected_two_stripe_color(f64::from(y) + 0.5, VIEWPORT_Y, VIEWPORT_SIZE, intensity)?;
        assert_near(screen.pixel(70, y), expected);
    }
    Ok(())
}

#[test]
fn bottom_pull_anchors_bottom_edge_and_shifts_interior_upward() -> Result<(), TestError> {
    let intensity = -damp_stretch(1.0);
    let stretch = EdgeStretch::along(local_viewport(), Axis::Vertical, intensity);
    let scene = striped_tree(Axis::Vertical, Some(stretch), None)?;
    let mut screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    screen.paint(&scene, Some(full_damage()))?;
    assert_eq!(screen.painter.take_draw_failures().total(), 0);

    assert_near(screen.pixel(70, 129), premultiplied(SECOND_STRIPE, 1.0)?);
    assert_near(screen.pixel(70, 130), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(70, 78), premultiplied(SECOND_STRIPE, 1.0)?);
    assert_near(screen.pixel(70, 76), premultiplied(FIRST_STRIPE, 1.0)?);

    for y in 30_u32..130 {
        let expected =
            expected_two_stripe_color(f64::from(y) + 0.5, VIEWPORT_Y, VIEWPORT_SIZE, intensity)?;
        assert_near(screen.pixel(70, y), expected);
    }
    Ok(())
}

#[test]
fn horizontal_left_and_right_pulls_warp_symmetrically_along_x() -> Result<(), TestError> {
    let intensity = damp_stretch(1.0);

    let left_scene = striped_tree(
        Axis::Horizontal,
        Some(EdgeStretch::along(
            local_viewport(),
            Axis::Horizontal,
            intensity,
        )),
        None,
    )?;
    let mut left_screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    left_screen.paint(&left_scene, Some(full_damage()))?;
    assert_near(left_screen.pixel(20, 80), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(left_screen.pixel(19, 80), premultiplied(OUTER_BG, 1.0)?);
    assert_near(left_screen.pixel(71, 80), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(
        left_screen.pixel(73, 80),
        premultiplied(SECOND_STRIPE, 1.0)?,
    );
    for x in 20_u32..120 {
        let expected =
            expected_two_stripe_color(f64::from(x) + 0.5, VIEWPORT_X, VIEWPORT_SIZE, intensity)?;
        assert_near(left_screen.pixel(x, 80), expected);
    }

    let right_scene = striped_tree(
        Axis::Horizontal,
        Some(EdgeStretch::along(
            local_viewport(),
            Axis::Horizontal,
            -intensity,
        )),
        None,
    )?;
    let mut right_screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    right_screen.paint(&right_scene, Some(full_damage()))?;
    assert_near(
        right_screen.pixel(119, 80),
        premultiplied(SECOND_STRIPE, 1.0)?,
    );
    assert_near(right_screen.pixel(120, 80), premultiplied(OUTER_BG, 1.0)?);
    assert_near(
        right_screen.pixel(68, 80),
        premultiplied(SECOND_STRIPE, 1.0)?,
    );
    assert_near(
        right_screen.pixel(66, 80),
        premultiplied(FIRST_STRIPE, 1.0)?,
    );
    for x in 20_u32..120 {
        let expected =
            expected_two_stripe_color(f64::from(x) + 0.5, VIEWPORT_X, VIEWPORT_SIZE, -intensity)?;
        assert_near(right_screen.pixel(x, 80), expected);
    }
    Ok(())
}

#[test]
fn resting_stretch_matches_unstretched_and_emits_no_offscreen_pass() -> Result<(), TestError> {
    let unstretched = striped_tree(Axis::Vertical, None, None)?;
    let mut baseline = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    baseline.paint(&unstretched, Some(full_damage()))?;
    assert_eq!(baseline.plan.offscreen_target_count(), 0);

    for resting in [
        EdgeStretch::zero(local_viewport()),
        EdgeStretch::along(local_viewport(), Axis::Vertical, NON_ZERO_EPSILON * 0.5),
    ] {
        let scene = striped_tree(Axis::Vertical, Some(resting), None)?;
        let mut screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
        screen.paint(&scene, Some(full_damage()))?;
        assert_eq!(screen.plan.offscreen_target_count(), 0);
        assert_eq!(screen.pixels(), baseline.pixels());
    }
    Ok(())
}

#[test]
fn damage_tracker_partial_damage_inside_a_stretched_viewport_matches_a_full_repaint()
-> Result<(), TestError> {
    let stretch = EdgeStretch::along(local_viewport(), Axis::Vertical, damp_stretch(1.0));
    let mut scene = striped_tree(Axis::Vertical, Some(stretch), None)?;
    let initial_badge = Packet::new(Arc::from([fill(
        rect(30.0, 44.0, 20.0, 12.0),
        FIRST_STRIPE,
    )]))?;
    scene.apply_change(
        SceneTree::ROOT,
        insert(4, Some(2), 1, Node::Leaf(Content::Packet(initial_badge))),
    )?;

    let viewport = Viewport::new(
        Size::new(
            Dp::new(f64::from(SURFACE_WIDTH)),
            Dp::new(f64::from(SURFACE_HEIGHT)),
        ),
        Density::ONE,
    );
    let mut tracker = DamageTracker::default();
    let first_damage = tracker.damage(scene.snapshot().at(Duration::ZERO), viewport);
    assert_eq!(first_damage, Some(full_damage()));

    let mut partial = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    partial.paint(&scene, first_damage)?;

    let updated_badge = Packet::new(Arc::from([fill(rect(30.0, 44.0, 20.0, 12.0), ACCENT)]))?;
    scene.apply_change(
        SceneTree::ROOT,
        Change::SetContent {
            id: SceneNodeId(4),
            content: Content::Packet(updated_badge),
        },
    )?;
    let second_damage = tracker.damage(scene.snapshot().at(Duration::ZERO), viewport);
    let damage_rect = second_damage.ok_or(TestError::Missing("tracked partial damage"))?;
    assert!(damage_rect.width < Dp::new(f64::from(SURFACE_WIDTH)));
    assert!(damage_rect.height < Dp::new(f64::from(SURFACE_HEIGHT)));

    partial.paint(&scene, second_damage)?;

    let mut full = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    full.paint(&scene, Some(full_damage()))?;
    assert_eq!(partial.pixels(), full.pixels());
    Ok(())
}

fn offset_scroll_view(scroll: &ScrollState) -> View {
    let list = scroll.clone();
    View::new(lavashell_test_fixtures::facts(), move |ui| {
        let list = list.clone();
        ui.layout(
            Axis::Vertical,
            Modifier::new()
                .size(160.dp(), 160.dp())
                .background(OUTER_BG),
            move |ui| {
                ui.spacer(160.dp(), 30.dp(), Modifier::new());
                ui.layout(Axis::Horizontal, Modifier::new(), move |ui| {
                    ui.spacer(20.dp(), 100.dp(), Modifier::new());
                    ui.scroll(
                        list.clone(),
                        Modifier::new().size(100.dp(), 100.dp()),
                        |ui| {
                            ui.spacer(100.dp(), 50.dp(), Modifier::new().background(FIRST_STRIPE));
                            ui.spacer(
                                100.dp(),
                                100.dp(),
                                Modifier::new().background(SECOND_STRIPE),
                            );
                            ui.spacer(100.dp(), 50.dp(), Modifier::new().background(ACCENT));
                        },
                    );
                });
            },
        );
    })
}

#[test]
fn view_drag_past_top_and_bottom_edges_renders_anchored_stretched_pixels() -> Result<(), TestError>
{
    let scroll = ScrollState::new(Axis::Vertical);
    let mut view = offset_scroll_view(&scroll);
    let viewport = Viewport::new(Size::new(160.dp(), 160.dp()), Density::ONE);
    let mut builder = SceneBuilder::default();
    let frame_at = |ms: u64, seq: u64| FrameTime {
        sequence: seq,
        now: Duration::from_millis(ms),
        ..FrameTime::default()
    };
    frame_into_at(
        &mut view,
        viewport,
        &mut NoText,
        frame_at(0, 1),
        &mut builder,
    )
    .without_failures()?;

    let mut resting = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    resting.paint_snapshot(&builder.snapshot(), Some(full_damage()))?;
    assert_eq!(resting.plan.offscreen_target_count(), 0);
    assert_near(resting.pixel(70, 30), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(resting.pixel(70, 80), premultiplied(SECOND_STRIPE, 1.0)?);

    let first_finger = TouchId { seat: 0, point: 1 };
    let second_finger = TouchId { seat: 0, point: 2 };

    view.input(InputEvent::TouchDown(finger_at_millis(
        first_finger,
        Point::new(70.dp(), 40.dp()),
        10,
    )));
    view.input(InputEvent::TouchMove(finger_at_millis(
        first_finger,
        Point::new(70.dp(), 120.dp()),
        20,
    )));
    assert!(scroll.stretch_distance() > 0.0);
    frame_into_at(
        &mut view,
        viewport,
        &mut NoText,
        frame_at(20, 2),
        &mut builder,
    )
    .without_failures()?;

    let mut top_pulled = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    top_pulled.paint_snapshot_at(
        &builder.snapshot(),
        Duration::from_millis(20),
        Some(full_damage()),
    )?;
    assert_eq!(top_pulled.painter.take_draw_failures().total(), 0);
    assert_near(top_pulled.pixel(70, 30), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(top_pulled.pixel(70, 29), premultiplied(OUTER_BG, 1.0)?);
    assert_near(top_pulled.pixel(70, 80), premultiplied(FIRST_STRIPE, 1.0)?);

    view.input(InputEvent::TouchUp(finger_at_millis(
        first_finger,
        Point::new(70.dp(), 120.dp()),
        30,
    )));
    scroll.jump_to(100.dp());
    frame_into_at(
        &mut view,
        viewport,
        &mut NoText,
        frame_at(40, 3),
        &mut builder,
    )
    .without_failures()?;

    view.input(InputEvent::TouchDown(finger_at_millis(
        second_finger,
        Point::new(70.dp(), 120.dp()),
        50,
    )));
    view.input(InputEvent::TouchMove(finger_at_millis(
        second_finger,
        Point::new(70.dp(), 40.dp()),
        60,
    )));
    assert!(scroll.stretch_distance() < 0.0);
    frame_into_at(
        &mut view,
        viewport,
        &mut NoText,
        frame_at(60, 4),
        &mut builder,
    )
    .without_failures()?;

    let mut bottom_pulled = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    bottom_pulled.paint_snapshot_at(
        &builder.snapshot(),
        Duration::from_millis(60),
        Some(full_damage()),
    )?;
    assert_eq!(bottom_pulled.painter.take_draw_failures().total(), 0);
    assert_near(bottom_pulled.pixel(70, 129), premultiplied(ACCENT, 1.0)?);
    assert_near(bottom_pulled.pixel(70, 130), premultiplied(OUTER_BG, 1.0)?);
    assert_near(bottom_pulled.pixel(70, 79), premultiplied(ACCENT, 1.0)?);
    Ok(())
}

fn full_surface_accent_stretch(intensity: f64) -> Result<SceneTree, TestError> {
    let full = rect(
        0.0,
        0.0,
        f64::from(SURFACE_WIDTH),
        f64::from(SURFACE_HEIGHT),
    );
    tree([
        insert(
            1,
            None,
            0,
            Node::Group(
                GroupValues {
                    stretch: Some(EdgeStretch::along(full, Axis::Vertical, intensity)),
                    ..GroupValues::default()
                }
                .into(),
            ),
        ),
        leaf(2, Some(1), vec![fill(full, ACCENT)])?,
    ])
}

#[test]
fn stretch_composes_cleanly_with_group_clip_and_scope_clip() -> Result<(), TestError> {
    let intensity = damp_stretch(1.0);
    let prior_frame = full_surface_accent_stretch(intensity)?;
    let full = rect(
        0.0,
        0.0,
        f64::from(SURFACE_WIDTH),
        f64::from(SURFACE_HEIGHT),
    );
    let clipped_scene = tree([
        leaf(1, None, vec![fill(full, OUTER_BG)])?,
        insert(
            2,
            None,
            1,
            Node::Group(
                GroupValues {
                    clip: Some(SceneRoundedRect::new(
                        rect(0.0, 50.0, f64::from(SURFACE_WIDTH), 110.0),
                        Corners::default(),
                    )),
                    ..GroupValues::default()
                }
                .into(),
            ),
        ),
        insert(
            3,
            Some(2),
            0,
            Node::Group(
                GroupValues {
                    transform: Affine::translate(Point::new(
                        Dp::new(VIEWPORT_X),
                        Dp::new(VIEWPORT_Y),
                    )),
                    clip: Some(SceneRoundedRect::new(
                        rect(0.0, 20.0, VIEWPORT_SIZE, VIEWPORT_SIZE - 20.0),
                        Corners::default(),
                    )),
                    stretch: Some(EdgeStretch::along(
                        local_viewport(),
                        Axis::Vertical,
                        intensity,
                    )),
                    scope: Some(
                        GroupScope::Clip {
                            rect: rect(10.0, 0.0, VIEWPORT_SIZE - 20.0, VIEWPORT_SIZE),
                            corners: Corners::default(),
                        }
                        .into(),
                    ),
                    ..GroupValues::default()
                }
                .into(),
            ),
        ),
        leaf(
            4,
            Some(3),
            vec![
                fill(rect(0.0, 0.0, VIEWPORT_SIZE, 50.0), FIRST_STRIPE),
                fill(rect(0.0, 50.0, VIEWPORT_SIZE, 50.0), SECOND_STRIPE),
            ],
        )?,
    ])?;

    let mut screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    screen.paint(&prior_frame, Some(full_damage()))?;
    screen.paint(&clipped_scene, Some(full_damage()))?;
    assert_eq!(screen.painter.take_draw_failures().total(), 0);

    assert_near(screen.pixel(70, 49), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(70, 50), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(70, 51), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(25, 70), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(115, 70), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(70, 81), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(70, 83), premultiplied(SECOND_STRIPE, 1.0)?);
    Ok(())
}

#[test]
fn fractional_density_keeps_anchored_edge_alpha_without_seam() -> Result<(), TestError> {
    let density = 1.5;
    let width = 240_u32;
    let height = 240_u32;
    let damage = Some(rect(
        0.0,
        0.0,
        f64::from(width) / density,
        f64::from(height) / density,
    ));
    let intensity = damp_stretch(1.0);
    for (origin_dp, edge_y) in [(15.0, 22_u32), (14.8, 22_u32)] {
        let make_scene = |stretch: Option<EdgeStretch>| -> Result<SceneTree, TestError> {
            tree([
                insert(
                    1,
                    None,
                    0,
                    Node::Group(
                        GroupValues {
                            transform: Affine::translate(Point::new(
                                Dp::new(origin_dp),
                                Dp::new(origin_dp),
                            )),
                            clip: Some(SceneRoundedRect::new(local_viewport(), Corners::default())),
                            stretch,
                            ..GroupValues::default()
                        }
                        .into(),
                    ),
                ),
                leaf(
                    2,
                    Some(1),
                    vec![
                        fill(rect(-2.0, -2.0, VIEWPORT_SIZE + 4.0, 52.0), FIRST_STRIPE),
                        fill(rect(-2.0, 50.0, VIEWPORT_SIZE + 4.0, 52.0), SECOND_STRIPE),
                    ],
                )?,
            ])
        };

        let mut unstretched = Screen::new(width, height, Affine::scale(density, density))?;
        unstretched.paint(&make_scene(None)?, damage)?;

        let mut stretched = Screen::new(width, height, Affine::scale(density, density))?;
        stretched.paint(
            &make_scene(Some(EdgeStretch::along(
                local_viewport(),
                Axis::Vertical,
                intensity,
            )))?,
            damage,
        )?;
        assert_eq!(stretched.painter.take_draw_failures().total(), 0);

        assert_near(stretched.pixel(80, edge_y), unstretched.pixel(80, edge_y));
        assert_near(
            stretched.pixel(80, edge_y + 1),
            premultiplied(FIRST_STRIPE, 1.0)?,
        );
    }
    Ok(())
}

fn transformed_striped_scene(
    transform: Affine,
    stretch: EdgeStretch,
    stripes: [Rect; 2],
) -> Result<SceneTree, TestError> {
    let background = Packet::new(Arc::from([fill(
        rect(
            0.0,
            0.0,
            f64::from(SURFACE_WIDTH),
            f64::from(SURFACE_HEIGHT),
        ),
        OUTER_BG,
    )]))?;
    let content = Packet::new(Arc::from([
        fill(stripes[0], FIRST_STRIPE),
        fill(stripes[1], SECOND_STRIPE),
    ]))?;
    tree([
        insert(1, None, 0, Node::Leaf(Content::Packet(background))),
        insert(
            2,
            None,
            1,
            Node::Group(
                GroupValues {
                    transform,
                    stretch: Some(stretch),
                    ..GroupValues::default()
                }
                .into(),
            ),
        ),
        insert(3, Some(2), 0, Node::Leaf(Content::Packet(content))),
    ])
}

#[test]
fn rotated_ancestor_warps_along_local_vertical_axis() -> Result<(), TestError> {
    let intensity = damp_stretch(1.0);
    let rotated = Affine {
        xx: 0.0,
        xy: -1.0,
        yx: 1.0,
        yy: 0.0,
        translation: Point::new(Dp::new(130.0), Dp::new(30.0)),
    };
    let stretch = EdgeStretch::along(local_viewport(), Axis::Vertical, intensity);
    let scene = transformed_striped_scene(
        rotated,
        stretch,
        [
            rect(0.0, 0.0, VIEWPORT_SIZE, 50.0),
            rect(0.0, 50.0, VIEWPORT_SIZE, 50.0),
        ],
    )?;
    let mut screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    screen.paint(&scene, Some(full_damage()))?;
    assert_eq!(screen.painter.take_draw_failures().total(), 0);
    assert_near(screen.pixel(129, 80), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(130, 80), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(78, 80), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(76, 80), premultiplied(SECOND_STRIPE, 1.0)?);

    let rotated_inv = rotated
        .inverse()
        .ok_or(TestError::Missing("rotated inverse"))?;
    let first = premultiplied(FIRST_STRIPE, 1.0)?;
    let second = premultiplied(SECOND_STRIPE, 1.0)?;
    for x in 30_u32..130 {
        let local = rotated_inv.map_point(Point::new(Dp::new(f64::from(x) + 0.5), Dp::new(80.5)));
        let src_device = rotated.map_point(stretch.map_screen_to_content(local));
        let centred = src_device.x.get().clamp(30.5, 129.5) - 0.5;
        let low = centred.floor();
        let frac = centred - low;
        let sample = |pixel: f64| if pixel >= 80.0 { first } else { second };
        assert_near(
            screen.pixel(x, 80),
            sample(low) * (1.0 - frac) + sample(low + 1.0) * frac,
        );
    }
    Ok(())
}

#[test]
fn mirrored_ancestor_warps_toward_mirrored_edge() -> Result<(), TestError> {
    let intensity = damp_stretch(1.0);
    let mirrored = Affine {
        xx: -1.0,
        xy: 0.0,
        yx: 0.0,
        yy: 1.0,
        translation: Point::new(Dp::new(120.0), Dp::new(30.0)),
    };
    let stretch = EdgeStretch::along(local_viewport(), Axis::Horizontal, intensity);
    let scene = transformed_striped_scene(
        mirrored,
        stretch,
        [
            rect(0.0, 0.0, 50.0, VIEWPORT_SIZE),
            rect(50.0, 0.0, 50.0, VIEWPORT_SIZE),
        ],
    )?;
    let mut screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    screen.paint(&scene, Some(full_damage()))?;
    assert_eq!(screen.painter.take_draw_failures().total(), 0);
    assert_near(screen.pixel(119, 80), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(120, 80), premultiplied(OUTER_BG, 1.0)?);
    assert_near(screen.pixel(68, 80), premultiplied(FIRST_STRIPE, 1.0)?);
    assert_near(screen.pixel(66, 80), premultiplied(SECOND_STRIPE, 1.0)?);

    let mirrored_inv = mirrored
        .inverse()
        .ok_or(TestError::Missing("mirrored inverse"))?;
    let first = premultiplied(FIRST_STRIPE, 1.0)?;
    let second = premultiplied(SECOND_STRIPE, 1.0)?;
    for x in 20_u32..120 {
        let local = mirrored_inv.map_point(Point::new(Dp::new(f64::from(x) + 0.5), Dp::new(80.5)));
        let src_device = mirrored.map_point(stretch.map_screen_to_content(local));
        let centred = src_device.x.get().clamp(20.5, 119.5) - 0.5;
        let low = centred.floor();
        let frac = centred - low;
        let sample = |pixel: f64| if pixel >= 70.0 { first } else { second };
        assert_near(
            screen.pixel(x, 80),
            sample(low) * (1.0 - frac) + sample(low + 1.0) * frac,
        );
    }
    Ok(())
}

#[test]
fn snapped_scrolling_ancestor_matches_direct_placement_without_drift() -> Result<(), TestError> {
    let intensity = damp_stretch(1.0);
    let stretch = EdgeStretch::along(local_viewport(), Axis::Vertical, intensity);
    let direct = striped_tree(Axis::Vertical, Some(stretch), None)?;

    let background = Packet::new(Arc::from([fill(
        rect(
            0.0,
            0.0,
            f64::from(SURFACE_WIDTH),
            f64::from(SURFACE_HEIGHT),
        ),
        OUTER_BG,
    )]))?;
    let content = Packet::new(Arc::from([
        fill(rect(0.0, 0.0, VIEWPORT_SIZE, 50.0), FIRST_STRIPE),
        fill(rect(0.0, 50.0, VIEWPORT_SIZE, 50.0), SECOND_STRIPE),
    ]))?;
    let snapped_parent = Group {
        transform: Slot::Value(Affine::translate(Point::new(Dp::ZERO, Dp::new(-10.4)))),
        translation_alignment: TranslationAlignment::Pixel,
        ..Group::default()
    };
    let child_stretch = GroupValues {
        transform: Affine::translate(Point::new(Dp::new(VIEWPORT_X), Dp::new(VIEWPORT_Y + 10.0))),
        stretch: Some(stretch),
        ..GroupValues::default()
    };
    let nested = tree([
        insert(1, None, 0, Node::Leaf(Content::Packet(background))),
        insert(2, None, 1, Node::Group(snapped_parent)),
        insert(3, Some(2), 0, Node::Group(child_stretch.into())),
        insert(4, Some(3), 0, Node::Leaf(Content::Packet(content))),
    ])?;

    let mut direct_screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    direct_screen.paint(&direct, Some(full_damage()))?;

    let mut nested_screen = Screen::new(SURFACE_WIDTH, SURFACE_HEIGHT, Affine::IDENTITY)?;
    nested_screen.paint(&nested, Some(full_damage()))?;
    assert_eq!(nested_screen.pixels(), direct_screen.pixels());
    Ok(())
}
