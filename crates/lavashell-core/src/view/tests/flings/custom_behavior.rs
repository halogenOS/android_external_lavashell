// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::animation::{Easing, Keyframe, Keyframes};
use crate::local::LocalReport;
use crate::platform::{
    SCROLL_BEHAVIOR, ScrollBehavior, ScrollBehaviorHandle, ScrollDragInput, ScrollDragOutcome,
    ScrollReleaseInput, ScrollReleasePlan, ScrollReplanInput,
};
use crate::scroll::{ScrollMotion, ScrollMotionError};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct ClampedLinearBehavior {
    step_distance: Dp,
    duration: Duration,
}

impl ClampedLinearBehavior {
    fn new(step_distance: Dp, duration: Duration) -> Self {
        Self {
            step_distance,
            duration,
        }
    }

    fn linear_plan(
        &self,
        offset: Dp,
        maximum: Dp,
        velocity: DpPerSecond,
    ) -> Result<ScrollReleasePlan, ScrollMotionError> {
        if velocity == DpPerSecond::ZERO || maximum <= Dp::ZERO {
            return Ok(ScrollReleasePlan {
                offset: ScrollMotion::Rest(offset),
                stretch: None,
            });
        }
        let target =
            (offset + self.step_distance * velocity.get().signum()).clamp(Dp::ZERO, maximum);
        if target == offset {
            return Ok(ScrollReleasePlan {
                offset: ScrollMotion::Rest(offset),
                stretch: None,
            });
        }
        let frames = Keyframes::new([
            Keyframe::new(Duration::ZERO, offset).easing(Easing::Linear),
            Keyframe::new(self.duration, target),
        ])
        .map_err(ScrollMotionError::Keyframes)?;
        Ok(ScrollReleasePlan {
            offset: ScrollMotion::Play(Box::new(frames)),
            stretch: None,
        })
    }
}

impl ScrollBehavior for ClampedLinearBehavior {
    fn drag(&self, input: ScrollDragInput) -> ScrollDragOutcome {
        ScrollDragOutcome {
            offset: (input.offset + input.delta).clamp(Dp::ZERO, input.maximum),
            stretch_pull: 0.0,
        }
    }

    fn release(&self, input: ScrollReleaseInput) -> Result<ScrollReleasePlan, ScrollMotionError> {
        self.linear_plan(input.offset, input.maximum, input.velocity)
    }
}

struct CountingReplanBehavior {
    inner: ClampedLinearBehavior,
    replan_calls: Arc<AtomicUsize>,
}

impl ScrollBehavior for CountingReplanBehavior {
    fn drag(&self, input: ScrollDragInput) -> ScrollDragOutcome {
        self.inner.drag(input)
    }

    fn release(&self, input: ScrollReleaseInput) -> Result<ScrollReleasePlan, ScrollMotionError> {
        self.inner.release(input)
    }

    fn replan(
        &self,
        input: ScrollReplanInput,
    ) -> Result<Option<ScrollReleasePlan>, ScrollMotionError> {
        let next = self.replan_calls.load(Ordering::Relaxed) + 1;
        self.replan_calls.store(next, Ordering::Relaxed);
        self.inner.replan(input)
    }
}

#[test]
fn custom_scroll_behavior_in_platform_facts_overrides_drag_without_stretch() -> TestResult {
    let behavior = ClampedLinearBehavior::new(120.dp(), Duration::from_millis(200));
    let facts = PlatformFacts {
        scroll_behavior: ScrollBehaviorHandle::new(behavior),
        ..crate::platform::fixture::facts()
    };
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(facts, scroll.clone())?;

    touching.swipe(-10.dp(), 10, 100)?;
    assert_eq!(scroll.offset(), Dp::ZERO);
    assert_eq!(scroll.stretch_distance(), 0.0);
    assert_eq!(touching.stretch_y()?, 0.0);
    touching.settle(110, |touching| {
        assert_eq!(touching.stretch_y()?, 0.0);
        Ok(())
    })?;
    Ok(())
}

#[test]
fn custom_scroll_behavior_in_platform_facts_overrides_release_with_linear_fling() -> TestResult {
    let replan_calls = Arc::new(AtomicUsize::new(0));
    let behavior = CountingReplanBehavior {
        inner: ClampedLinearBehavior::new(120.dp(), Duration::from_millis(200)),
        replan_calls: Arc::clone(&replan_calls),
    };
    let facts = PlatformFacts {
        scroll_behavior: ScrollBehaviorHandle::new(behavior),
        ..crate::platform::fixture::facts()
    };
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(facts, scroll.clone())?;

    touching.swipe(10.dp(), 6, 60)?;
    let lifted = 60.dp() - SLOP;
    assert_eq!(scroll.offset(), lifted);
    touching.show(160)?;
    assert_f64_within(
        scroll.offset().get(),
        (lifted + 60.dp()).get(),
        FLING_ROUNDING,
    );
    touching.settle(170, |touching| {
        assert_eq!(touching.stretch_y()?, 0.0);
        Ok(())
    })?;
    assert_f64_within(
        scroll.offset().get(),
        (lifted + 120.dp()).get(),
        FLING_ROUNDING,
    );
    assert_eq!(replan_calls.load(Ordering::Relaxed), 0);
    Ok(())
}

#[test]
fn custom_scroll_behavior_in_platform_facts_replans_when_bounds_change_mid_flight() -> TestResult {
    let replan_calls = Arc::new(AtomicUsize::new(0));
    let behavior = CountingReplanBehavior {
        inner: ClampedLinearBehavior::new(120.dp(), Duration::from_millis(200)),
        replan_calls: Arc::clone(&replan_calls),
    };
    let facts = PlatformFacts {
        scroll_behavior: ScrollBehaviorHandle::new(behavior),
        ..crate::platform::fixture::facts()
    };
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = Touching::new(facts, scroll.clone())?;

    scroll.jump_to(600.dp());
    touching.show(0)?;
    touching.swipe(10.dp(), 6, 60)?;
    touching.show(80)?;
    assert!(scroll.is_moving());
    touching.rows.count.set(ROWS * 2);
    touching.show(90)?;
    assert!(replan_calls.load(Ordering::Relaxed) >= 1);
    touching.settle(100, |touching| {
        assert_eq!(touching.stretch_y()?, 0.0);
        Ok(())
    })?;
    assert!(scroll.offset() > 700.dp());
    Ok(())
}

#[test]
fn custom_scroll_behavior_reported_via_host_local_overrides_default_behavior() -> TestResult {
    let behavior = ScrollBehaviorHandle::new(ClampedLinearBehavior::new(
        80.dp(),
        Duration::from_millis(160),
    ));

    let drag_scroll = ScrollState::new(Axis::Vertical);
    let mut drag_touching = Touching::new(crate::platform::fixture::facts(), drag_scroll.clone())?;
    LocalReport::value(&SCROLL_BEHAVIOR, behavior.clone()).provide_to(&drag_touching.view);
    drag_touching.swipe(-10.dp(), 8, 80)?;
    assert_eq!(
        (drag_scroll.offset(), drag_scroll.stretch_distance()),
        (Dp::ZERO, 0.0)
    );
    drag_touching.settle(90, |_| Ok(()))?;

    let fling_scroll = ScrollState::new(Axis::Vertical);
    let mut fling_touching =
        Touching::new(crate::platform::fixture::facts(), fling_scroll.clone())?;
    LocalReport::value(&SCROLL_BEHAVIOR, behavior).provide_to(&fling_touching.view);
    fling_touching.swipe(10.dp(), 6, 60)?;
    let lifted = 60.dp() - SLOP;
    fling_touching.settle(70, |touching| {
        assert_eq!(touching.stretch_y()?, 0.0);
        Ok(())
    })?;
    assert_f64_within(
        fling_scroll.offset().get(),
        (lifted + 80.dp()).get(),
        FLING_ROUNDING,
    );
    Ok(())
}

#[test]
fn reduced_motion_still_disables_fling_and_stretch_with_custom_scroll_behavior() -> TestResult {
    let behavior = ScrollBehaviorHandle::new(ClampedLinearBehavior::new(
        120.dp(),
        Duration::from_millis(200),
    ));
    let facts = PlatformFacts {
        scroll_behavior: behavior,
        ..crate::platform::fixture::facts()
    };

    let fling_scroll = ScrollState::new(Axis::Vertical);
    let mut fling_touching = Touching::new(facts.clone(), fling_scroll.clone())?;
    fling_touching
        .view
        .provide(&MOTION, MotionPreference::Reduced);
    fling_touching.swipe(10.dp(), 6, 60)?;
    fling_touching.settle(70, |_| Ok(()))?;
    assert_eq!(fling_scroll.offset(), 60.dp() - SLOP);

    let drag_scroll = ScrollState::new(Axis::Vertical);
    let mut drag_touching = Touching::new(facts, drag_scroll.clone())?;
    drag_touching
        .view
        .provide(&MOTION, MotionPreference::Reduced);
    drag_touching.swipe(-10.dp(), 6, 60)?;
    assert_eq!(
        (drag_scroll.offset(), drag_scroll.stretch_distance()),
        (Dp::ZERO, 0.0)
    );
    Ok(())
}
