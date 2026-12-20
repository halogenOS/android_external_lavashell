// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::animation::MotionSpec;
use crate::float_asserts::assert_f64_within;
use crate::geometry::Axis;
use crate::platform::{PlatformFacts, ScrollPhysics};
use crate::preferences::{MOTION, MotionPreference};
use crate::scroll::{ScrollState, Scrolling};
use crate::units::DpPerSecond;

const FLING_ROUNDING: f64 = 1e-6;
const SLOP: Dp = Dp::new(8.0);
const LIST_HEIGHT: Dp = Dp::new(100.0);
const ROW_HEIGHT: Dp = Dp::new(40.0);
const ROWS: usize = 20;
const LAST_FRAME_MS: u64 = 3000;

#[path = "flings/content_changes.rs"]
mod content_changes;
#[path = "flings/custom_behavior.rs"]
mod custom_behavior;
#[path = "flings/interruptions.rs"]
mod interruptions;

struct Rows {
    count: State<usize>,
    activated: State<Vec<usize>>,
    smooth: Option<MotionSpec>,
}

fn list(facts: PlatformFacts, scrolling: Scrolling, rows: &Rows) -> View {
    let (count, activated, smooth) = (rows.count.clone(), rows.activated.clone(), rows.smooth);
    View::new(facts, move |ui| {
        if let (Some(spec), Some(state)) = (smooth, scrolling.state())
            && let Err(error) = state.smooth(ui.motion(), spec)
        {
            ui.fail(error);
        }
        let (count, activated) = (count.clone(), activated.clone());
        ui.scroll(
            scrolling.clone(),
            Modifier::new().size(100.dp(), LIST_HEIGHT),
            move |ui| {
                for row in 0..count.get() {
                    let activated = activated.clone();
                    let activate = move |_| activated.update(|rows| rows.push(row));
                    let tag = Modifier::new().tag(("row", row)).on_activate(activate);
                    ui.spacer(100.dp(), ROW_HEIGHT, tag);
                }
            },
        );
    })
}

struct Touching {
    scene: Scene,
    view: View,
    rows: Rows,
}

impl Touching {
    fn new(facts: PlatformFacts, scrolling: impl Into<Scrolling>) -> Result<Self, TestError> {
        Self::with(facts, scrolling.into(), None)
    }

    fn smooth(scroll: &ScrollState, spec: impl Into<MotionSpec>) -> Result<Self, TestError> {
        let facts = crate::platform::fixture::facts();
        Self::with(facts, scroll.clone().into(), Some(spec.into()))
    }

    fn with(
        facts: PlatformFacts,
        scrolling: Scrolling,
        smooth: Option<MotionSpec>,
    ) -> Result<Self, TestError> {
        let rows = Rows {
            count: State::new(ROWS),
            activated: State::new(Vec::new()),
            smooth,
        };
        let mut touching = Self {
            scene: Scene::default(),
            view: list(facts, scrolling, &rows),
            rows,
        };
        touching.show(0)?;
        Ok(touching)
    }

    fn show(&mut self, ms: u64) -> Result<(), TestError> {
        show_frame(&mut self.scene, &mut self.view, WINDOW_SIZE, ms)
    }

    fn swipe(&mut self, rise_per_10_ms: Dp, moves: u64, lift_ms: u64) -> Result<(), TestError> {
        let from = Point::new(50.dp(), 50.dp());
        self.view
            .input(InputEvent::TouchDown(finger_at_millis(touch(1), from, 0)));
        let mut at = from;
        for step in 1..=moves {
            at = at.offset(Dp::ZERO, -rise_per_10_ms);
            let sample = finger_at_millis(touch(1), at, step * 10);
            self.view.input(InputEvent::TouchMove(sample));
            self.show(step * 10)?;
        }
        self.view
            .input(InputEvent::TouchUp(finger_at_millis(touch(1), at, lift_ms)));
        Ok(())
    }

    fn settle(
        &mut self,
        from_ms: u64,
        mut each: impl FnMut(&Self) -> Result<(), TestError>,
    ) -> Result<(), TestError> {
        for ms in (from_ms..=LAST_FRAME_MS).step_by(10) {
            self.show(ms)?;
            each(self)?;
        }
        assert!(!self.view.needs_frame());
        Ok(())
    }

    fn content_shift(&self) -> Result<Dp, TestError> {
        let [_root, _stretch, content, ..] = &self.scene.groups()[..] else {
            return Err(TestError::Absent(
                "the root, stretch, and content as groups",
            ));
        };
        Ok(content.transform.translation.y)
    }

    fn stretch_y(&self) -> Result<f64, TestError> {
        let [_root, stretch, ..] = &self.scene.groups()[..] else {
            return Err(TestError::Absent("the root and stretch groups"));
        };
        Ok(stretch.stretch.map_or(0.0, |stretch| stretch.y))
    }

    fn activated(&self) -> Vec<usize> {
        self.rows.activated.get()
    }
}

fn fling_distance_at_1000_dp_per_second() -> Dp {
    194.313_621_279_895_84.dp()
}

#[test]
fn a_quick_swipe_flings_the_list_on_after_the_finger_lifts_until_it_rests() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.swipe(10.dp(), 6, 60)?;
    let lifted = 60.dp() - SLOP;
    assert_eq!(scroll.offset(), lifted);
    let mut offsets = Vec::new();
    touching.settle(70, |_| {
        offsets.push(scroll.offset());
        Ok(())
    })?;
    assert!(offsets.windows(2).all(|pair| pair[1] >= pair[0]));
    let rest = lifted + fling_distance_at_1000_dp_per_second();
    assert_f64_within(scroll.offset().get(), rest.get(), FLING_ROUNDING);
    assert_f64_within(touching.content_shift()?.get(), -rest.get(), FLING_ROUNDING);
    Ok(())
}

#[test]
fn holding_the_finger_still_before_lifting_does_not_fling() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.swipe(10.dp(), 6, 110)?;
    touching.settle(120, |_| Ok(()))?;
    assert_eq!(scroll.offset(), 60.dp() - SLOP);
    Ok(())
}

#[test]
fn a_finger_on_a_flinging_list_stops_it_where_it_is_without_activating_a_row() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.swipe(10.dp(), 6, 60)?;
    touching.show(200)?;
    let caught = scroll.offset();
    assert!(caught > 60.dp() - SLOP);
    let row = Point::new(50.dp(), 50.dp());
    let view = &mut touching.view;
    view.input(InputEvent::TouchDown(finger_at_millis(touch(2), row, 200)));
    view.input(InputEvent::TouchUp(finger_at_millis(touch(2), row, 210)));
    touching.settle(210, |_| Ok(()))?;
    assert_eq!(scroll.offset(), caught);
    assert_eq!(touching.activated(), Vec::<usize>::new());
    Ok(())
}

#[test]
fn dragging_past_the_start_stretches_the_content_and_lifting_springs_it_back() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.swipe(-10.dp(), 10, 100)?;
    let stretched = scroll.stretch_distance();
    assert!(stretched > 0.0 && stretched <= 1.0);
    assert_eq!(scroll.offset(), Dp::ZERO);
    assert_eq!(touching.content_shift()?, Dp::ZERO);
    assert!(touching.stretch_y()? > 0.0);
    let mut intensities = Vec::new();
    touching.settle(110, |touching| {
        assert_eq!(touching.content_shift()?, Dp::ZERO);
        intensities.push(touching.stretch_y()?);
        Ok(())
    })?;
    assert!(
        intensities
            .windows(2)
            .all(|pair| pair[1] <= pair[0] + 1e-12)
    );
    assert_eq!(scroll.stretch_distance(), 0.0);
    assert_eq!(touching.stretch_y()?, 0.0);
    assert_eq!(touching.content_shift()?, Dp::ZERO);
    Ok(())
}

#[test]
fn a_fling_into_the_end_clamps_offset_and_absorbs_into_stretch() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    scroll.jump_to(600.dp());
    touching.show(0)?;
    touching.swipe(10.dp(), 6, 60)?;
    let end = scroll.maximum();
    let mut strongest = 0.0_f64;
    touching.settle(70, |touching| {
        let shift = touching.content_shift()?;
        assert_f64_within(shift.get(), -scroll.offset().get(), FLING_ROUNDING);
        assert!(-shift >= 600.dp() && -shift <= end);
        assert!(scroll.stretch_distance() <= 0.0);
        strongest = strongest.min(touching.stretch_y()?);
        Ok(())
    })?;
    assert!(strongest < -0.01);
    assert_eq!(scroll.offset(), end);
    assert_eq!(scroll.stretch_distance(), 0.0);
    assert_eq!(touching.stretch_y()?, 0.0);
    assert_eq!(touching.content_shift()?, -end);
    Ok(())
}

#[test]
fn with_reduced_motion_a_swipe_neither_flings_nor_stretches() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.view.provide(&MOTION, MotionPreference::Reduced);
    touching.swipe(10.dp(), 6, 60)?;
    touching.settle(70, |_| Ok(()))?;
    assert_eq!(scroll.offset(), 60.dp() - SLOP);
    scroll.jump_to(Dp::ZERO);
    touching.swipe(-10.dp(), 6, 60)?;
    assert_eq!(
        (scroll.offset(), scroll.stretch_distance()),
        (Dp::ZERO, 0.0)
    );
    Ok(())
}

#[test]
fn dragging_back_while_stretched_consumes_stretch_before_scrolling_content() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    let from = Point::new(50.dp(), 20.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(1), from, 0)));
    let pulled = from.offset(Dp::ZERO, SLOP + 40.dp());
    touching.view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        pulled,
        10,
    )));
    assert_eq!(scroll.offset(), Dp::ZERO);
    assert_f64_within(scroll.stretch_distance(), 0.4, FLING_ROUNDING);

    let partially_back = pulled.offset(Dp::ZERO, -25.dp());
    touching.view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        partially_back,
        20,
    )));
    assert_eq!(scroll.offset(), Dp::ZERO);
    assert_f64_within(scroll.stretch_distance(), 0.15, FLING_ROUNDING);

    let past_zero = partially_back.offset(Dp::ZERO, -35.dp());
    touching.view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        past_zero,
        30,
    )));
    assert_eq!(scroll.stretch_distance(), 0.0);
    assert_f64_within(scroll.offset().get(), 20.0, FLING_ROUNDING);
    Ok(())
}

#[test]
fn strong_fling_away_from_stretch_destretches_then_scrolls_content() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    let from = Point::new(50.dp(), 20.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(1), from, 0)));
    let pulled = from.offset(Dp::ZERO, SLOP + 60.dp());
    touching.view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        pulled,
        10,
    )));
    touching.show(10)?;
    assert_f64_within(scroll.stretch_distance(), 0.6, FLING_ROUNDING);
    let mut at = pulled;
    for step in 1..=3_u64 {
        at = at.offset(Dp::ZERO, -15.dp());
        let ms = 10 + step * 10;
        touching
            .view
            .input(InputEvent::TouchMove(finger_at_millis(touch(1), at, ms)));
        touching.show(ms)?;
    }
    assert!(scroll.stretch_distance() > 0.0);
    assert_eq!(scroll.offset(), Dp::ZERO);
    touching
        .view
        .input(InputEvent::TouchUp(finger_at_millis(touch(1), at, 40)));
    touching.settle(50, |_| Ok(()))?;
    assert_eq!(scroll.stretch_distance(), 0.0);
    assert!(scroll.offset() > 100.dp());
    Ok(())
}

#[test]
fn a_swipe_slower_than_the_slowest_fling_of_the_platform_does_not_fling() -> TestResult {
    let physics = ScrollPhysics::new(DpPerSecond::new(1500.0), DpPerSecond::new(8000.0), 0.015)?;
    let facts = PlatformFacts {
        scroll_physics: physics,
        ..crate::platform::fixture::facts()
    };
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(facts, scroll.clone())?;
    touching.swipe(10.dp(), 6, 60)?;
    touching.settle(70, |_| Ok(()))?;
    assert_eq!(scroll.offset(), 60.dp() - SLOP);
    Ok(())
}

#[test]
fn a_list_that_remembers_its_own_offset_flings_too() -> TestResult {
    let mut touching = Touching::new(crate::platform::fixture::facts(), Axis::Vertical)?;
    touching.swipe(10.dp(), 6, 60)?;
    touching.settle(70, |_| Ok(()))?;
    let rest = 60.dp() - SLOP + fling_distance_at_1000_dp_per_second();
    assert_f64_within(touching.content_shift()?.get(), -rest.get(), FLING_ROUNDING);
    Ok(())
}

#[test]
fn a_cancelled_touch_that_stretched_the_content_springs_it_back() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    let from = Point::new(50.dp(), 50.dp());
    let view = &mut touching.view;
    view.input(InputEvent::TouchDown(finger_at_millis(touch(1), from, 0)));
    let pulled = from.offset(Dp::ZERO, 60.dp());
    view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        pulled,
        10,
    )));
    assert!(scroll.stretch_distance() > 0.0);
    view.input(InputEvent::TouchCancel(touch(1)));
    touching.settle(10, |_| Ok(()))?;
    assert_eq!(
        (scroll.offset(), scroll.stretch_distance()),
        (Dp::ZERO, 0.0)
    );
    Ok(())
}

#[test]
fn dragging_and_flinging_non_scrollable_content_produces_zero_stretch() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.rows.count.set(2);
    touching.show(0)?;
    assert_eq!(scroll.maximum(), Dp::ZERO);

    touching.swipe(-10.dp(), 6, 60)?;
    assert_eq!(
        (scroll.offset(), scroll.stretch_distance()),
        (Dp::ZERO, 0.0)
    );
    assert_eq!(touching.stretch_y()?, 0.0);
    touching.settle(70, |touching| {
        assert_eq!(scroll.stretch_distance(), 0.0);
        assert_eq!(touching.stretch_y()?, 0.0);
        Ok(())
    })?;
    Ok(())
}
