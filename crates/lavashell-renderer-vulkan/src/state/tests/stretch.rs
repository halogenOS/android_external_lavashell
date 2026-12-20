// SPDX-License-Identifier: GPL-3.0-only
use super::captured_frames::capturing;
use super::*;
use lavashell_core::prelude::{
    Affine, Axis, Color, Density, Dp, DpExt, DrawCommand, FrameTime, Modifier, Point, Rect,
    SceneBuilder, Size, TouchId, View, Viewport,
};
use lavashell_core::scene::tree::{
    Content, EdgeStretch, GroupValues, Node, Packet, SceneTree, damp_stretch,
};
use lavashell_core::scroll::ScrollState;
use lavashell_core::view::{InputEvent, frame_into_at};
use lavashell_draw::WorkingColor;
use lavashell_test_fixtures::{NoText, WithoutFailures, finger_at_millis, insert, show_all};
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

fn surface_viewport() -> ScaledViewport {
    scaled_viewport(Viewport::new(
        Size::new(
            Dp::new(f64::from(SURFACE_WIDTH)),
            Dp::new(f64::from(SURFACE_HEIGHT)),
        ),
        Density::ONE,
    ))
}

fn fill(shape: Rect, color: Color) -> DrawCommand {
    DrawCommand::Fill {
        shape: shape.into(),
        brush: Brush::Solid(color),
    }
}

fn local_viewport() -> Rect {
    Rect::new(
        Dp::ZERO,
        Dp::ZERO,
        Dp::new(VIEWPORT_SIZE),
        Dp::new(VIEWPORT_SIZE),
    )
}

fn striped_tree_with_badge(
    axis: Axis,
    stretch: Option<EdgeStretch>,
    badge_color: Option<Color>,
) -> Result<SceneTree, TestError> {
    let local_first = match axis {
        Axis::Vertical => Rect::new(
            Dp::ZERO,
            Dp::ZERO,
            Dp::new(VIEWPORT_SIZE),
            Dp::new(VIEWPORT_SIZE * 0.5),
        ),
        Axis::Horizontal => Rect::new(
            Dp::ZERO,
            Dp::ZERO,
            Dp::new(VIEWPORT_SIZE * 0.5),
            Dp::new(VIEWPORT_SIZE),
        ),
    };
    let local_second = match axis {
        Axis::Vertical => Rect::new(
            Dp::ZERO,
            Dp::new(VIEWPORT_SIZE * 0.5),
            Dp::new(VIEWPORT_SIZE),
            Dp::new(VIEWPORT_SIZE * 0.5),
        ),
        Axis::Horizontal => Rect::new(
            Dp::new(VIEWPORT_SIZE * 0.5),
            Dp::ZERO,
            Dp::new(VIEWPORT_SIZE * 0.5),
            Dp::new(VIEWPORT_SIZE),
        ),
    };
    let background = Packet::new(Arc::from([fill(
        Rect::new(
            Dp::ZERO,
            Dp::ZERO,
            Dp::new(f64::from(SURFACE_WIDTH)),
            Dp::new(f64::from(SURFACE_HEIGHT)),
        ),
        OUTER_BG,
    )]))?;
    let content = Packet::new(Arc::from([
        fill(local_first, FIRST_STRIPE),
        fill(local_second, SECOND_STRIPE),
    ]))?;
    let mut changes = vec![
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
    ];
    if let Some(color) = badge_color {
        let badge = Packet::new(Arc::from([fill(
            Rect::new(30.dp(), 44.dp(), 20.dp(), 12.dp()),
            color,
        )]))?;
        changes.push(insert(4, Some(2), 1, Node::Leaf(Content::Packet(badge))));
    }
    let mut tree = SceneTree::default();
    show_all(&mut tree, changes)?;
    Ok(tree)
}

fn striped_snapshot(axis: Axis, stretch: Option<EdgeStretch>) -> Result<SceneSnapshot, TestError> {
    Ok(striped_tree_with_badge(axis, stretch, None)?.snapshot())
}

fn attach_headless(store: &Store) -> Result<RendererState<NoControl>, TestError> {
    let mut state = RendererState::new(&HeadlessPresentation::with_surfaces(), store, &setup())?;
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    Ok(state)
}

fn draw_and_compare(
    state: &mut RendererState<NoControl>,
    captured: &super::captured_frames::CapturedFrames,
    snapshot: &SceneSnapshot,
    sequence: u64,
    now: Duration,
) -> Result<WorkingImage, TestError> {
    let window = surface_viewport();
    let surface_state = SurfaceState::default();
    let present = PresentFrame {
        time: FrameTime {
            sequence,
            now,
            ..FrameTime::default()
        },
        scaled_viewport: window,
        present_at: None,
        state: &surface_state,
    };
    let drawn = state.draw(surface()?, present, snapshot)?;
    assert_eq!(drawn.outcome, FrameOutcome::Shown);
    assert_eq!(drawn.draw_failures.total(), 0, "{:?}", drawn.draw_failures);
    let working = captured.last()?;
    let reference = ReferenceRequest {
        setup: &setup(),
        scaled_viewport: window,
        snapshot,
        streams: &StreamFrames::default(),
        external: ExternalPixels::default(),
        outline: None,
    }
    .render()?;
    let beyond = pixels_beyond_the_reference(&working, &reference);
    assert!(beyond.is_empty(), "{} pixels: {beyond:?}", beyond.len());
    Ok(working)
}

fn solid_pixel(color: Color) -> WorkingPixel {
    let [a, r, g, b] = color.to_argb8().to_be_bytes();
    WorkingColor::from_srgb_u8(r, g, b, a).to_premultiplied()
}

fn assert_pixel_near(actual: WorkingPixel, expected: WorkingPixel) {
    let near = actual
        .channels()
        .into_iter()
        .zip(expected.channels())
        .all(|(drawn, want)| (drawn - want).abs() <= WORKING_STEP_PER_WRITE * 4.0);
    assert!(near, "{actual:?} is not near {expected:?}");
}

#[test]
fn vulkan_stretch_warps_vertical_and_horizontal_pulls_and_matches_reference()
-> Result<(), TestError> {
    let store = registered();
    let mut state = attach_headless(&store)?;
    let captured = capturing(&mut state, &store)?;
    let intensity = damp_stretch(1.0);

    let cases = [
        (
            1,
            Axis::Vertical,
            Some(EdgeStretch::along(
                local_viewport(),
                Axis::Vertical,
                intensity,
            )),
        ),
        (
            2,
            Axis::Vertical,
            Some(EdgeStretch::along(
                local_viewport(),
                Axis::Vertical,
                -intensity,
            )),
        ),
        (
            3,
            Axis::Horizontal,
            Some(EdgeStretch::along(
                local_viewport(),
                Axis::Horizontal,
                intensity,
            )),
        ),
        (
            4,
            Axis::Horizontal,
            Some(EdgeStretch::along(
                local_viewport(),
                Axis::Horizontal,
                -intensity,
            )),
        ),
        (5, Axis::Vertical, Some(EdgeStretch::zero(local_viewport()))),
        (6, Axis::Vertical, None),
    ];

    for (sequence, axis, stretch) in cases {
        let snapshot = striped_snapshot(axis, stretch)?;
        let working = draw_and_compare(&mut state, &captured, &snapshot, sequence, Duration::ZERO)?;
        if sequence == 1 {
            assert_pixel_near(working.pixel(70, 30), solid_pixel(FIRST_STRIPE));
            assert_pixel_near(working.pixel(70, 81), solid_pixel(FIRST_STRIPE));
            assert_pixel_near(working.pixel(70, 83), solid_pixel(SECOND_STRIPE));
            assert_pixel_near(working.pixel(70, 29), solid_pixel(OUTER_BG));
            assert_pixel_near(working.pixel(70, 130), solid_pixel(OUTER_BG));
        }
    }
    Ok(())
}

#[test]
fn vulkan_partial_damage_while_stretched_matches_full_repaint() -> Result<(), TestError> {
    let store = registered();
    let mut state = attach_headless(&store)?;
    let captured = capturing(&mut state, &store)?;
    let stretch = EdgeStretch::along(local_viewport(), Axis::Vertical, damp_stretch(1.0));
    let mut scene = striped_tree_with_badge(Axis::Vertical, Some(stretch), Some(FIRST_STRIPE))?;
    let initial = draw_and_compare(&mut state, &captured, &scene.snapshot(), 1, Duration::ZERO)?;
    assert_pixel_near(initial.pixel(60, 80), solid_pixel(FIRST_STRIPE));

    let updated_badge = Packet::new(Arc::from([fill(
        Rect::new(30.dp(), 44.dp(), 20.dp(), 12.dp()),
        ACCENT,
    )]))?;
    scene.apply_change(
        SceneTree::ROOT,
        lavashell_core::scene::tree::Change::SetContent {
            id: lavashell_core::scene::tree::SceneNodeId(4),
            content: Content::Packet(updated_badge),
        },
    )?;
    let updated = draw_and_compare(&mut state, &captured, &scene.snapshot(), 2, Duration::ZERO)?;
    assert_pixel_near(updated.pixel(60, 80), solid_pixel(ACCENT));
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

fn drag_view(view: &mut View, finger: TouchId, from_y: f64, to_y: f64, start_ms: u64) {
    view.input(InputEvent::TouchDown(finger_at_millis(
        finger,
        Point::new(70.dp(), Dp::new(from_y)),
        start_ms,
    )));
    view.input(InputEvent::TouchMove(finger_at_millis(
        finger,
        Point::new(70.dp(), Dp::new(to_y)),
        start_ms + 10,
    )));
}

#[test]
fn vulkan_view_drag_past_edges_renders_stretched_pixels_matching_reference() -> Result<(), TestError>
{
    let scroll = ScrollState::new(Axis::Vertical);
    let mut view = offset_scroll_view(&scroll);
    let viewport = surface_viewport().viewport;
    let mut builder = SceneBuilder::default();
    let frame_at = |ms: u64, sequence: u64| FrameTime {
        sequence,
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

    let store = registered();
    let mut state = attach_headless(&store)?;
    let captured = capturing(&mut state, &store)?;
    let resting = draw_and_compare(
        &mut state,
        &captured,
        &builder.snapshot(),
        1,
        Duration::ZERO,
    )?;
    assert_pixel_near(resting.pixel(70, 30), solid_pixel(FIRST_STRIPE));
    assert_pixel_near(resting.pixel(70, 80), solid_pixel(SECOND_STRIPE));

    let first_finger = TouchId { seat: 0, point: 1 };
    let second_finger = TouchId { seat: 0, point: 2 };
    drag_view(&mut view, first_finger, 40.0, 120.0, 10);
    assert!(scroll.stretch_distance() > 0.0);
    frame_into_at(
        &mut view,
        viewport,
        &mut NoText,
        frame_at(20, 2),
        &mut builder,
    )
    .without_failures()?;
    let top_pulled = draw_and_compare(
        &mut state,
        &captured,
        &builder.snapshot(),
        2,
        Duration::from_millis(20),
    )?;
    assert_pixel_near(top_pulled.pixel(70, 30), solid_pixel(FIRST_STRIPE));
    assert_pixel_near(top_pulled.pixel(70, 29), solid_pixel(OUTER_BG));
    assert_pixel_near(top_pulled.pixel(70, 80), solid_pixel(FIRST_STRIPE));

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
    drag_view(&mut view, second_finger, 120.0, 40.0, 50);
    assert!(scroll.stretch_distance() < 0.0);
    frame_into_at(
        &mut view,
        viewport,
        &mut NoText,
        frame_at(60, 4),
        &mut builder,
    )
    .without_failures()?;
    let bottom_pulled = draw_and_compare(
        &mut state,
        &captured,
        &builder.snapshot(),
        3,
        Duration::from_millis(60),
    )?;
    assert_pixel_near(bottom_pulled.pixel(70, 129), solid_pixel(ACCENT));
    assert_pixel_near(bottom_pulled.pixel(70, 130), solid_pixel(OUTER_BG));
    assert_pixel_near(bottom_pulled.pixel(70, 79), solid_pixel(ACCENT));
    Ok(())
}
