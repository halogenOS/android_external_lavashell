// SPDX-License-Identifier: GPL-3.0-only
use super::material_motion::painted_fills;
use super::*;
use crate::animation::{
    Animatable, Animation, Easing, Keyframe, Keyframes, MotionSpec, Playback, Repeat, Tween,
};
use crate::float_asserts::assert_f64s_eq;
use crate::geometry::{Axis, Color};
use crate::scene::tree::{Change, Node, PresenceVectors, Slot, SlotChange, SlotValue};
use crate::scene::{Affine, DrawCommand};
use crate::scroll::ScrollState;
use crate::units::{Radians, ScaleFactor};
use std::time::Duration;

#[path = "slots/scroll.rs"]
mod scroll;
#[path = "slots/scroll_canvases.rs"]
mod scroll_canvases;
#[path = "slots/scroll_interactions.rs"]
pub(in crate::view) mod scroll_interactions;

fn linear(ms: u64) -> Tween {
    Tween::new(Duration::from_millis(ms))
        .easing(Easing::Linear)
        .preserve_velocity(false)
}

fn plays<T: SlotValue>(slot: &Slot<T>) -> bool {
    matches!(slot, Slot::Motion(_))
}

fn motions(changes: &[Change]) -> usize {
    (changes.iter())
        .map(|change| match change {
            Change::Insert {
                node: Node::Group(group),
                ..
            } => {
                usize::from(plays(&group.transform))
                    + usize::from(plays(&group.opacity))
                    + usize::from(group.stretch.as_deref().is_some_and(plays))
            }
            Change::SetSlot {
                slot: SlotChange::Transform(slot),
                ..
            } => usize::from(plays(slot)),
            Change::SetSlot {
                slot: SlotChange::Opacity(slot),
                ..
            } => usize::from(plays(slot)),
            Change::SetSlot {
                slot: SlotChange::Stretch(Some(slot)),
                ..
            } => usize::from(plays(slot)),
            _ => 0,
        })
        .sum()
}

#[test]
fn the_parts_of_the_vector_of_a_visual_are_the_vectors_of_its_parts() -> TestResult {
    use crate::color::ColorInterpolation;
    use crate::units::Fraction;
    use crate::view::transition::{Visual, VisualAppearance, VisualVectors};
    let visual = Visual {
        rect: Rect::new(1.dp(), 2.dp(), 3.dp(), 4.dp()),
        presence: (Presence::default())
            .opacity(crate::constant!(Fraction::try_new(0.25)))
            .scale(crate::constant!(ScaleFactor::try_new(2.0)))
            .slide(crate::constant!(slide_offset(5.0, 6.0))),
        appearance: VisualAppearance {
            background: Color::WHITE.interpolated(ColorInterpolation::default()),
            corners: Corners::all(7.dp()),
            opacity: crate::constant!(Fraction::try_new(0.5)),
            material: None,
            group_material: None,
            text: None,
        },
    };
    let vector = visual.vector()?;
    let parts = VisualVectors::of(&vector);
    assert_f64s_eq(&parts.rect.get(), &[1.0, 2.0, 3.0, 4.0]);
    let presence = PresenceVectors::of(parts.presence);
    assert_f64s_eq(&[presence.opacity.get()], &[0.25]);
    assert_f64s_eq(&[presence.scale.get()], &[2.0_f64.ln()]);
    assert_f64s_eq(&presence.offset.get(), &[5.0, 6.0]);
    assert_eq!(*parts.appearance, visual.appearance.vector()?);
    Ok(())
}

fn sliding_card(activations: &State<u32>) -> View {
    let activations = activations.clone();
    View::new(crate::platform::fixture::facts(), move |ui| {
        let activations = activations.clone();
        let slide = Presence::default().slide(crate::constant!(slide_offset(200.0, 0.0)));
        ui.scoped(
            "card",
            Modifier::new().transition(Transition::new(linear(1000)).enter(slide)),
            move |ui| {
                let activations = activations.clone();
                ui.spacer(
                    100.dp(),
                    60.dp(),
                    Modifier::new()
                        .background(Color::WHITE)
                        .on_activate(move |_| activations.update(|count| *count += 1)),
                );
            },
        );
    })
}

#[test]
fn a_sliding_card_emits_one_motion_and_repaints_nothing_until_it_ends() -> TestResult {
    let mut view = sliding_card(&State::new(0));
    let mut scene = Scene::default();
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(motions(&changes), 1);
    assert!(!view.needs_frame());
    assert_eq!(view.next_deadline(), Some(Duration::from_secs(1)));
    let painted = view.stats().painted_components;
    for ms in [250, 500, 999] {
        assert!(frame(&mut scene, &mut view, WINDOW_SIZE, ms)?.is_empty());
    }
    assert_eq!(view.stats().painted_components, painted);
    let card = |scene: &Scene| painted_fills(&scene.commands()).map(|fills| fills[0].rect.x);
    assert_eq!(card(scene.at(500))?, 100.dp());
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 1000)?;
    assert_eq!(card(&scene)?, 0.dp());
    assert_eq!(view.next_deadline(), None);
    Ok(())
}

#[test]
fn a_press_during_the_slide_hits_the_card_where_it_was_shown() -> TestResult {
    let activations = State::new(0);
    let mut scene = Scene::default();
    let mut view = sliding_card(&activations);
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    view.record_presentation(Duration::from_millis(500));
    press_and_release_at(&mut view, Point::new(250.dp(), 30.dp()));
    assert_eq!(activations.get(), 0);
    press_and_release_at(&mut view, Point::new(150.dp(), 30.dp()));
    assert_eq!(activations.get(), 1);
    Ok(())
}

#[test]
fn a_node_removed_during_a_move_moves_on_while_it_fades() -> TestResult {
    const PIECE: Color = Color::rgb(0x0040_a0ff);
    let (moved, shown) = (State::new(false), State::new(true));
    let (target, present) = (moved.clone(), shown.clone());
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        if present.get() {
            let x = if target.get() { 200.dp() } else { 0.dp() };
            ui.key(
                "slot",
                Modifier::new().transition(Transition::new(linear(1000)).exit(Presence::fade())),
                |ui| {
                    ui.key(
                        "piece",
                        Modifier::new()
                            .offset(x, 0.dp())
                            .background(PIECE)
                            .transition(Transition::new(linear(1000))),
                        |ui| {
                            ui.spacer(20.dp(), 20.dp(), Modifier::new());
                        },
                    );
                },
            );
        }
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    moved.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    shown.set(false);
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 500)?;
    assert_eq!(motions(&changes), 1);
    assert!(!view.needs_frame());
    assert_eq!(view.next_deadline(), Some(Duration::from_secs(1)));
    let piece = |scene: &Scene| painted_fills(&scene.commands()).map(|fills| fills[0].rect.x);
    let fade = |scene: &Scene| scene.groups()[0].opacity;
    let scene_at_750 = scene.at(750);
    assert_eq!((piece(scene_at_750)?, fade(scene_at_750)), (150.dp(), 0.75));
    let scene_at_1000 = scene.at(1000);
    assert_eq!(
        (piece(scene_at_1000)?, fade(scene_at_1000)),
        (200.dp(), 0.5)
    );
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 1500)?;
    assert_eq!(scene.commands(), []);
    Ok(())
}

#[test]
fn an_endless_pulse_plays_in_the_scene_without_frames_of_the_view() -> TestResult {
    let pulse = Animation::new(1.0_f64)?;
    let pulsing = pulse.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        ui.spacer(
            20.dp(),
            20.dp(),
            Modifier::new().animated_opacity(pulsing.clone()),
        );
    });
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let frames = Keyframes::new([
        Keyframe::new(Duration::ZERO, 1.0),
        Keyframe::new(Duration::from_millis(400), 0.2),
    ])?;
    let forever = Playback {
        repeat: Repeat::Forever,
        ..Playback::default()
    };
    pulse.play(frames, forever);
    assert!(view.needs_frame());
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(motions(&changes), 1);
    assert!(!view.needs_frame());
    assert_eq!(view.next_deadline(), None);
    Ok(())
}

#[test]
fn jumping_a_smooth_scroll_to_its_offset_repaints_nothing() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let list = list.clone();
        ui.scoped("list", Modifier::new(), move |ui| {
            let spring = crate::spring!(Duration::from_millis(300), 1.0);
            if let Err(error) = list.smooth(ui.motion(), spring) {
                ui.fail(error);
            }
            ui.scroll(
                list.clone(),
                Modifier::new().size(100.dp(), 100.dp()),
                |ui| {
                    ui.spacer(100.dp(), 400.dp(), Modifier::new().background(Color::WHITE));
                },
            );
        });
    });
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    scroll.jump_to(40.dp());
    advance(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    advance(&mut scene, &mut view, WINDOW_SIZE, 15)?;
    let painted = view.stats().painted_components;
    for ms in [20, 30, 40] {
        scroll.jump_to(40.dp());
        assert!(!view.needs_frame());
        advance(&mut scene, &mut view, WINDOW_SIZE, ms)?;
    }
    assert_eq!(view.stats().painted_components, painted);
    Ok(())
}

fn smooth_rows(scroll: &ScrollState, spec: MotionSpec) -> View {
    let list = scroll.clone();
    View::new(crate::platform::fixture::facts(), move |ui| {
        if let Err(error) = list.smooth(ui.motion(), spec) {
            ui.fail(error);
        }
        ui.scroll(
            list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            |ui| {
                for row in 0..10 {
                    ui.scoped(row, Modifier::new(), |ui| {
                        ui.spacer(100.dp(), 40.dp(), Modifier::new().background(Color::WHITE));
                    });
                }
            },
        );
    })
}

#[test]
fn a_smooth_scroll_toward_the_end_plays_in_the_slot_of_the_content_clamped_to_it() -> TestResult {
    let bouncy = crate::spring!(Duration::from_millis(300), 0.3);
    let tween = Tween::new(Duration::from_millis(300));
    for (spec, passes) in [(MotionSpec::Spring(bouncy), true), (tween.into(), false)] {
        let scroll = ScrollState::new(Axis::Vertical);
        let mut view = smooth_rows(&scroll, spec);
        let mut scene = Scene::default();
        show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
        scroll.jump_to(260.dp());
        show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
        view.input(InputEvent::Scroll {
            at: Point::new(10.dp(), 10.dp()),
            delta: Point::new(Dp::ZERO, 100.dp()),
        });
        let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
        assert_eq!(motions(&changes), 1, "{spec:?}");
        assert!(!view.needs_frame(), "{spec:?}");
        let animation = scroll.moving_animation().required("a scroll animation")?;
        let mut passed = false;
        for ms in (10..=2_500).step_by(10) {
            show_frame(&mut scene, &mut view, WINDOW_SIZE, ms)?;
            passed |= animation.get() > scroll.maximum();
            let [_root, _stretch, content, ..] = &scene.groups()[..] else {
                return Err(TestError::Absent(
                    "the root, stretch, and content as groups",
                ));
            };
            assert_eq!(
                content.transform.translation,
                Point::new(Dp::ZERO, -scroll.offset()),
                "{spec:?} at {ms} ms"
            );
        }
        assert_eq!(passed, passes, "{spec:?}");
        assert_eq!(scroll.offset(), 300.dp(), "{spec:?}");
    }
    Ok(())
}

fn scaling_card(filtered: bool) -> View {
    View::new(crate::platform::fixture::facts(), move |ui| {
        let spring = crate::spring!(Duration::from_millis(800), 0.5);
        let entering = Presence::default().scale(crate::constant!(ScaleFactor::try_new(0.8)));
        let layer = Modifier::new();
        ui.layout(
            Axis::Vertical,
            if filtered { layer.blur(2.dp()) } else { layer },
            |ui| {
                ui.spacer(
                    100.dp(),
                    60.dp(),
                    Modifier::new()
                        .offset(30.dp(), 20.dp())
                        .background(Color::WHITE)
                        .transition(Transition::new(spring).enter(entering)),
                );
            },
        );
    })
}

#[test]
fn a_scaling_presence_plays_in_one_slot_with_the_transforms_that_painting_gives() -> TestResult {
    let first_transform = |scene: &Scene| {
        (scene.commands().into_iter()).find_map(|command| match command {
            DrawCommand::Transform(transform) => Some(transform),
            _ => None,
        })
    };
    let mut view = scaling_card(false);
    let mut scene = Scene::default();
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(motions(&changes), 1);
    let painted = view.stats().painted_components;
    let mut painting = scaling_card(true);
    let mut reference = Scene::default();
    for ms in [0, 40, 90, 150, 220, 300, 400, 520, 680, 900] {
        assert!(
            frame(&mut scene, &mut view, WINDOW_SIZE, ms)?.is_empty(),
            "{ms} ms"
        );
        show_frame(&mut reference, &mut painting, WINDOW_SIZE, ms)?;
        let shown = first_transform(scene.at(ms));
        assert!(shown.is_some(), "{ms} ms");
        assert_eq!(shown, first_transform(&reference), "{ms} ms");
    }
    assert_eq!(view.stats().painted_components, painted);
    Ok(())
}

#[test]
fn a_looping_rotation_plays_in_the_scene_about_the_node_center_without_view_frames() -> TestResult {
    let spin = Animation::new(Radians::ZERO)?;
    let spinning = spin.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        ui.spacer(
            24.dp(),
            24.dp(),
            Modifier::new()
                .offset(10.dp(), 20.dp())
                .animated_rotation(spinning.clone())
                .background(Color::WHITE),
        );
    });
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let frames = Keyframes::new([
        Keyframe::new(Duration::ZERO, Radians::ZERO).easing(Easing::Linear),
        Keyframe::new(Duration::from_millis(1000), Radians::TAU),
    ])?;
    let forever = Playback {
        repeat: Repeat::Forever,
        ..Playback::default()
    };
    spin.play(frames, forever);
    assert!(view.needs_frame());
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(motions(&changes), 1);
    assert!(!view.needs_frame());
    assert_eq!(view.next_deadline(), None);
    let stats_before = view.stats();
    for ms in [250, 500, 750, 1250] {
        assert!(frame(&mut scene, &mut view, WINDOW_SIZE, ms)?.is_empty());
    }
    assert_eq!(
        view.stats().root_compositions,
        stats_before.root_compositions
    );
    assert_eq!(
        view.stats().painted_components,
        stats_before.painted_components
    );
    let pivot = Point::new(22.dp(), 32.dp());
    let group_transform = |scene: &Scene| {
        scene
            .groups()
            .iter()
            .find(|group| group.transform != Affine::IDENTITY)
            .map(|group| group.transform)
    };
    let quarter = group_transform(scene.at(250)).required("rotated group at 250 ms")?;
    assert_eq!(quarter, Affine::rotate_about(pivot, Radians::FRAC_PI_2));
    assert_eq!(quarter.map_point(pivot), pivot);
    let half = group_transform(scene.at(500)).required("rotated group at 500 ms")?;
    assert_eq!(half, Affine::rotate_about(pivot, Radians::PI));
    Ok(())
}

#[test]
fn a_static_rotation_rotates_about_the_node_center_in_a_scene_group() -> TestResult {
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), |ui| {
        ui.spacer(
            20.dp(),
            10.dp(),
            Modifier::new()
                .offset(30.dp(), 40.dp())
                .rotation(Radians::FRAC_PI_2)
                .background(Color::WHITE),
        );
    });
    advance(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let pivot = Point::new(40.dp(), 45.dp());
    let expected = Affine::rotate_about(pivot, Radians::FRAC_PI_2);
    assert!(
        scene
            .groups()
            .iter()
            .any(|group| group.transform == expected)
    );
    Ok(())
}
