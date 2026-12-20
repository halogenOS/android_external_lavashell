// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::animation::{Easing, Motion, Tween};
use lavashell_enum_values::enum_with_values;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

fn linear(ms: u64) -> Tween {
    Tween::new(Duration::from_millis(ms))
        .easing(Easing::Linear)
        .preserve_velocity(false)
}

fn flinging(touching: &mut Touching, scroll: &ScrollState) -> Result<Dp, TestError> {
    touching.swipe(10.dp(), 6, 60)?;
    touching.show(100)?;
    let caught = scroll.offset();
    assert!(scroll.is_moving() && caught > 60.dp() - SLOP);
    Ok(caught)
}

fn wheel(view: &mut View, delta: Dp) {
    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, delta),
    });
}

fn row_at(content: Dp) -> Option<usize> {
    (0_u32..).zip(0..ROWS).find_map(|(index, row)| {
        let top = ROW_HEIGHT * f64::from(index);
        (top <= content && content < top + ROW_HEIGHT).then_some(row)
    })
}

fn key(view: &mut View, key: Key) {
    view.input(InputEvent::Key { key, shift: false });
}

enum_with_values! {
    #[derive(Clone, Copy, Debug)]
    enum Interruption {
        Wheel,
        Down,
        PageDown,
        Jump,
    }

    const ALL;
}

impl Interruption {
    fn moved(self, view: &mut View, scroll: &ScrollState, caught: Dp) -> Dp {
        match self {
            Self::Wheel => {
                wheel(view, 40.dp());
                caught + 40.dp()
            }
            Self::Down => {
                key(view, Key::Down);
                caught + scroll.line()
            }
            Self::PageDown => {
                key(view, Key::PageDown);
                caught + scroll.page()
            }
            Self::Jump => {
                scroll.jump_to(100.dp());
                100.dp()
            }
        }
    }
}

#[test]
fn a_move_during_a_fling_starts_where_the_fling_is_and_ends_the_fling() -> TestResult {
    for interruption in Interruption::ALL {
        let scroll = ScrollState::new(Axis::Vertical);
        let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
        touching.view.input(TAB);
        let caught = flinging(&mut touching, &scroll)?;
        let target = interruption.moved(&mut touching.view, &scroll, caught);
        assert_ne!(target, caught, "{interruption:?}");
        assert_eq!(scroll.offset(), target, "{interruption:?}");
        touching.settle(110, |touching| {
            assert_eq!(scroll.offset(), target, "{interruption:?}");
            assert_eq!(touching.content_shift()?, -target, "{interruption:?}");
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn a_smooth_scroll_during_a_fling_moves_on_from_where_the_fling_is() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::smooth(&scroll, linear(100))?;
    let caught = flinging(&mut touching, &scroll)?;
    wheel(&mut touching.view, 40.dp());
    let mut offsets = vec![caught];
    touching.settle(110, |_| {
        offsets.push(scroll.offset());
        Ok(())
    })?;
    assert!(offsets.windows(2).all(|pair| pair[1] >= pair[0]));
    assert!(offsets[1] < caught + 40.dp());
    assert_eq!(scroll.offset(), caught + 40.dp());
    Ok(())
}

#[test]
fn a_smooth_scroll_during_a_stretch_lets_stretch_recede_while_scrolling_smoothly() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::smooth(&scroll, linear(100))?;
    scroll.jump_to(600.dp());
    touching.show(0)?;
    touching.swipe(10.dp(), 6, 60)?;
    let end = scroll.maximum();
    let mut ms = 70;
    while scroll.stretch_distance() == 0.0 && ms < LAST_FRAME_MS {
        touching.show(ms)?;
        ms += 10;
    }
    let before_wheel = scroll.stretch_distance();
    assert!(before_wheel < 0.0);
    wheel(&mut touching.view, -40.dp());
    assert_f64_within(scroll.stretch_distance(), before_wheel, FLING_ROUNDING);
    let mut positions = vec![end];
    touching.settle(ms, |touching| {
        positions.push(-touching.content_shift()?);
        Ok(())
    })?;
    assert!(positions.windows(2).all(|pair| pair[1] <= pair[0]));
    assert_eq!(
        (scroll.offset(), scroll.stretch_distance()),
        (end - 40.dp(), 0.0)
    );
    Ok(())
}

#[test]
fn a_finger_that_catches_a_fling_drags_the_list_on_from_where_it_stopped() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    let caught = flinging(&mut touching, &scroll)?;
    let mut at = Point::new(50.dp(), 50.dp());
    let view = &mut touching.view;
    view.input(InputEvent::TouchDown(finger_at_millis(touch(2), at, 100)));
    touching.show(110)?;
    assert_eq!(scroll.offset(), caught);
    for step in 1..=3_u32 {
        let ms = 300 + u64::from(step) * 100;
        at = at.offset(Dp::ZERO, -10.dp());
        touching
            .view
            .input(InputEvent::TouchMove(finger_at_millis(touch(2), at, ms)));
        touching.show(ms)?;
        assert_eq!(scroll.offset(), caught + 10.dp() * f64::from(step));
    }
    let lift = finger_at_millis(touch(2), at, 700);
    touching.view.input(InputEvent::TouchUp(lift));
    touching.settle(700, |_| Ok(()))?;
    assert_eq!(scroll.offset(), caught + 30.dp());
    assert_eq!(touching.activated(), Vec::<usize>::new());
    Ok(())
}

#[test]
fn a_finger_catching_an_active_stretch_freezes_pull_without_activating_a_row() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.swipe(-10.dp(), 10, 100)?;
    touching.show(120)?;
    let caught_pull = scroll.stretch_distance();
    assert!(caught_pull > 0.0 && scroll.is_moving());
    let at = Point::new(50.dp(), 50.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(2), at, 120)));
    assert_f64_within(scroll.stretch_distance(), caught_pull, FLING_ROUNDING);
    assert!(!scroll.is_moving());
    touching
        .view
        .input(InputEvent::TouchUp(finger_at_millis(touch(2), at, 130)));
    touching.settle(140, |_| Ok(()))?;
    assert_eq!(scroll.stretch_distance(), 0.0);
    assert_eq!(touching.activated(), Vec::<usize>::new());
    Ok(())
}

#[test]
fn a_press_on_a_stretched_list_activates_the_row_shown_under_the_stretched_coordinate() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    let from = Point::new(50.dp(), 10.dp());
    let view = &mut touching.view;
    view.input(InputEvent::TouchDown(finger_at_millis(touch(1), from, 0)));
    let pulled = from.offset(Dp::ZERO, SLOP + LIST_HEIGHT);
    view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        pulled,
        10,
    )));
    touching.show(10)?;
    assert_f64_within(scroll.stretch_distance(), 1.0, FLING_ROUNDING);
    let press = Point::new(50.dp(), ROW_HEIGHT + 1.dp());
    press_and_release_at(&mut touching.view, press);
    assert_eq!(touching.activated(), [0]);
    Ok(())
}

#[test]
fn a_fling_leaves_the_scroll_free_to_bind_its_smooth_scroll_to_any_motion() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.swipe(10.dp(), 6, 60)?;
    touching.settle(70, |_| Ok(()))?;
    let rest = scroll.offset();
    assert!(rest > 60.dp() - SLOP);
    let other = Motion::default();
    scroll.smooth(&other, linear(100))?;
    scroll.scroll_by(-40.dp());
    assert_eq!(scroll.offset(), rest);
    other.advance(Duration::from_millis(100));
    assert_eq!(scroll.offset(), rest - 40.dp());
    Ok(())
}

fn scene_shift_at(touching: &mut Touching, ms: u64) -> Result<Dp, TestError> {
    let [_root, _stretch, content, ..] = &touching.scene.at(ms).groups()[..] else {
        return Err(TestError::Absent(
            "the root, stretch, and content as groups",
        ));
    };
    Ok(-content.transform.translation.y)
}

fn scene_driven_fling(scroll: &ScrollState) -> Result<(Touching, Rc<Cell<Duration>>), TestError> {
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    let clock = Rc::new(Cell::new(Duration::ZERO));
    let read = clock.clone();
    touching.view.motion().time_source(move || read.get());
    let from = Point::new(50.dp(), 50.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(1), from, 0)));
    let mut at = from;
    for step in 1..=6_u64 {
        let ms = step * 10;
        clock.set(Duration::from_millis(ms));
        at = at.offset(Dp::ZERO, -10.dp());
        touching
            .view
            .input(InputEvent::TouchMove(finger_at_millis(touch(1), at, ms)));
        touching.show(ms)?;
    }
    clock.set(Duration::from_millis(60));
    touching
        .view
        .input(InputEvent::TouchUp(finger_at_millis(touch(1), at, 60)));
    touching.show(60)?;
    assert!(!touching.view.needs_visual_frame());
    Ok((touching, clock))
}

#[test]
fn catching_a_scene_driven_fling_without_a_view_frame_stops_at_the_mid_fling_position() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    let start = scroll.offset();
    clock.set(Duration::from_millis(200));
    let expected = scene_shift_at(&mut touching, 200)?;
    assert!(expected > start + 20.dp());
    let at = Point::new(50.dp(), 50.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(2), at, 200)));
    assert_f64_within(scroll.offset().get(), expected.get(), FLING_ROUNDING);
    let dragged = at.offset(Dp::ZERO, -10.dp());
    touching.view.input(InputEvent::TouchMove(finger_at_millis(
        touch(2),
        dragged,
        300,
    )));
    touching.view.input(InputEvent::TouchUp(finger_at_millis(
        touch(2),
        dragged,
        400,
    )));
    clock.set(Duration::from_millis(400));
    touching.settle(400, |settled| {
        assert_f64_within(
            (-settled.content_shift()?).get(),
            (expected + 10.dp()).get(),
            FLING_ROUNDING,
        );
        Ok(())
    })?;
    assert_f64_within(
        scroll.offset().get(),
        (expected + 10.dp()).get(),
        FLING_ROUNDING,
    );
    assert_eq!(touching.activated(), Vec::<usize>::new());
    Ok(())
}

#[test]
fn catching_a_scene_driven_fling_uses_the_recorded_presentation_timestamp() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    let start = scroll.offset();
    touching
        .view
        .record_presentation(Duration::from_millis(160));
    clock.set(Duration::from_millis(240));
    let presented = scene_shift_at(&mut touching, 160)?;
    let wall = scene_shift_at(&mut touching, 240)?;
    assert!(presented > start + 10.dp() && wall > presented + 10.dp());
    let at = Point::new(50.dp(), 50.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(2), at, 240)));
    assert_f64_within(scroll.offset().get(), presented.get(), FLING_ROUNDING);
    Ok(())
}

#[test]
fn peek_offset_moves_and_release_during_a_scene_driven_fling_use_the_mid_fling_position()
-> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    let start = scroll.offset();
    clock.set(Duration::from_millis(200));
    let expected = scene_shift_at(&mut touching, 200)?;
    assert!(expected > start + 20.dp());
    assert_f64_within(scroll.peek_offset().get(), expected.get(), FLING_ROUNDING);
    scroll.scroll_by(40.dp());
    assert_f64_within(
        scroll.offset().get(),
        (expected + 40.dp()).get(),
        FLING_ROUNDING,
    );

    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    touching.view.input(TAB);
    clock.set(Duration::from_millis(200));
    let expected = scene_shift_at(&mut touching, 200)?;
    key(&mut touching.view, Key::Down);
    assert_f64_within(
        scroll.offset().get(),
        (expected + scroll.line()).get(),
        FLING_ROUNDING,
    );

    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    clock.set(Duration::from_millis(200));
    let expected = scene_shift_at(&mut touching, 200)?;
    let facts = crate::platform::fixture::facts();
    let driver =
        crate::scroll::ScrollDriver::new(facts.scroll_behavior, facts.scroll_physics, Density::ONE);
    scroll.release(
        touching.view.motion(),
        DpPerSecond::new(1000.0),
        Some(driver),
    );
    assert_f64_within(scroll.offset().get(), expected.get(), FLING_ROUNDING);
    Ok(())
}

#[test]
fn catching_a_scene_driven_fling_during_a_render_stall_does_not_jump_to_wall_clock() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    let start = scroll.offset();
    touching.view.record_presentation(Duration::from_millis(40));
    clock.set(Duration::from_millis(240));
    let wall = scene_shift_at(&mut touching, 240)?;
    assert!(wall > start + 20.dp());
    let at = Point::new(50.dp(), 50.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(2), at, 240)));
    assert_f64_within(scroll.offset().get(), start.get(), FLING_ROUNDING);
    Ok(())
}

#[test]
fn pressing_after_a_scene_driven_fling_visibly_ends_activates_instead_of_catching() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    let start = scroll.offset();
    let rested = scene_shift_at(&mut touching, LAST_FRAME_MS)?;
    assert!(rested > start + 20.dp());
    touching
        .view
        .record_presentation(Duration::from_millis(LAST_FRAME_MS));
    clock.set(Duration::from_millis(LAST_FRAME_MS));
    assert!(!scroll.is_moving());
    assert_eq!(scroll.stretch_distance(), 0.0);
    let press = Point::new(50.dp(), 10.dp());
    let expected_row = row_at(press.y + rested).required("a row under the press")?;
    assert_ne!(Some(expected_row), row_at(press.y + start));
    touching.view.input(InputEvent::TouchDown(finger_at_millis(
        touch(2),
        press,
        LAST_FRAME_MS,
    )));
    touching.view.input(InputEvent::TouchUp(finger_at_millis(
        touch(2),
        press,
        LAST_FRAME_MS + 20,
    )));
    assert_eq!(touching.activated(), [expected_row]);
    Ok(())
}

#[test]
fn replan_on_content_change_during_a_scene_driven_fling_continues_from_the_shown_position()
-> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    let start = scroll.offset();
    let shown_at_160 = scene_shift_at(&mut touching, 160)?;
    let rested = scene_shift_at(&mut touching, LAST_FRAME_MS)?;
    assert!(shown_at_160 > start + 10.dp() && rested > shown_at_160 + 10.dp());
    touching
        .view
        .record_presentation(Duration::from_millis(160));
    clock.set(Duration::from_millis(240));
    let fewer_rows = (1..ROWS)
        .find(|&count| {
            u32::try_from(count).is_ok_and(|count| {
                let max = ROW_HEIGHT * f64::from(count) - LIST_HEIGHT;
                max > shown_at_160 && max < rested
            })
        })
        .required("a shorter row count between the shown and rested offsets")?;
    touching.rows.count.set(fewer_rows);
    let viewport = Viewport::new(WINDOW_SIZE, Density::ONE);
    advance_with(
        &mut touching.scene,
        &mut touching.view,
        viewport,
        &mut Metrics,
    )?;
    assert_f64_within(scroll.offset().get(), shown_at_160.get(), FLING_ROUNDING);
    Ok(())
}

#[test]
fn home_and_end_during_a_scene_driven_fling_jump_to_the_scroll_ends() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    touching.view.input(TAB);
    let start = scroll.offset();
    clock.set(Duration::from_millis(200));
    let shown = scene_shift_at(&mut touching, 200)?;
    assert!(shown > start + 20.dp());
    key(&mut touching.view, Key::Home);
    assert_eq!(scroll.offset(), Dp::ZERO);
    assert!(!scroll.is_moving());

    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    touching.view.input(TAB);
    let start = scroll.offset();
    clock.set(Duration::from_millis(200));
    let shown = scene_shift_at(&mut touching, 200)?;
    assert!(shown > start + 20.dp());
    key(&mut touching.view, Key::End);
    assert_eq!(scroll.offset(), scroll.maximum());
    assert!(!scroll.is_moving());
    Ok(())
}

#[test]
fn catching_a_scene_driven_fling_clamps_future_presentation_to_wall_clock() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    let start = scroll.offset();
    clock.set(Duration::from_millis(160));
    touching
        .view
        .record_presentation(Duration::from_millis(LAST_FRAME_MS));
    let wall = scene_shift_at(&mut touching, 160)?;
    let rested = scene_shift_at(&mut touching, LAST_FRAME_MS)?;
    assert!(wall > start + 10.dp() && rested > wall + 10.dp());
    assert!(scroll.is_moving());
    assert_f64_within(scroll.peek_offset().get(), wall.get(), FLING_ROUNDING);
    let at = Point::new(50.dp(), 50.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(2), at, 160)));
    assert_f64_within(scroll.offset().get(), wall.get(), FLING_ROUNDING);
    Ok(())
}

#[test]
fn starting_a_scene_driven_fling_after_a_future_presentation_does_not_jump_ahead() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, clock) = scene_driven_fling(&scroll)?;
    let start = scroll.offset();
    touching
        .view
        .record_presentation(Duration::from_millis(140));
    let at_140 = scene_shift_at(&mut touching, 140)?;
    assert!(at_140 > start + 10.dp());
    assert_eq!(clock.get(), Duration::from_millis(60));
    assert_f64_within(scroll.peek_offset().get(), start.get(), FLING_ROUNDING);
    let at = Point::new(50.dp(), 50.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(2), at, 60)));
    assert_f64_within(scroll.offset().get(), start.get(), FLING_ROUNDING);
    Ok(())
}
