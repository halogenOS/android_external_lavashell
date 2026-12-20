// SPDX-License-Identifier: GPL-3.0-only
use super::fling::destretch_velocity;
use super::path::{ScrollMotion, ScrollMotionError};
use super::{ScrollError, ScrollState};
use crate::animation::{Animation, Easing, Keyframe, Keyframes, Motion, Playback};
use crate::platform::{
    ScrollBehaviorHandle, ScrollDragInput, ScrollPhysics, ScrollReleaseInput, ScrollReleasePlan,
    ScrollReplanInput,
};
use crate::scene::tree::StretchCurve;
use crate::units::{Density, Dp, DpPerSecond, Finite, FiniteDp};
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct ScrollDriver {
    behavior: ScrollBehaviorHandle,
    physics: ScrollPhysics,
    density: Density,
}

impl ScrollDriver {
    pub(crate) fn new(
        behavior: ScrollBehaviorHandle,
        physics: ScrollPhysics,
        density: Density,
    ) -> Self {
        Self {
            behavior,
            physics,
            density,
        }
    }
}

#[derive(Clone)]
pub(super) struct Gesture {
    animation: Animation<Dp>,
    motion: Motion,
    driver: ScrollDriver,
}

impl Gesture {
    pub fn animation(&self) -> Animation<Dp> {
        self.animation.clone()
    }

    pub fn is_running_shown(&self) -> bool {
        self.animation.is_running_shown()
    }

    fn velocity(&self) -> DpPerSecond {
        let [velocity] = self.animation.velocity().get();
        DpPerSecond::new(velocity)
    }
}

#[derive(Clone)]
pub(super) struct StretchGesture {
    pub(super) clock: Animation<f64>,
    pub(super) curve: StretchCurve,
    pub(super) viewport: Dp,
}

impl StretchGesture {
    pub fn is_running_shown(&self) -> bool {
        self.clock.is_running_shown()
    }

    pub fn pull_tracked(&self) -> f64 {
        let elapsed = duration_from_elapsed(self.clock.get());
        self.curve.pull_at(elapsed)
    }

    pub fn pull_shown(&self) -> f64 {
        let elapsed = duration_from_elapsed(self.clock.peek_shown());
        self.curve.pull_at(elapsed)
    }

    fn elapsed_at_clock(&self) -> Duration {
        duration_from_elapsed(self.clock.peek())
    }

    fn pull_at_clock(&self) -> f64 {
        self.curve.pull_at(self.elapsed_at_clock())
    }
}

fn duration_from_elapsed(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(Duration::MAX)
}

impl ScrollState {
    pub(crate) fn arrest(&self, driver: Option<ScrollDriver>) {
        self.drag_by(Dp::ZERO, driver);
    }

    pub(crate) fn drag_by(&self, delta: Dp, driver: Option<ScrollDriver>) {
        self.record(self.pull_by(delta, driver));
    }

    fn shown_state(&self) -> (Dp, f64) {
        let animation = self.moving_animation();
        if let Some(animation) = &animation {
            animation.synchronize_shown();
        }
        let offset = self.clamped(
            animation.map_or_else(|| self.offset.peek(), |animation| animation.peek()),
            self.viewport.peek(),
            self.content.peek(),
        );
        let pull = if let Some(stretch_gesture) = self.stretch_gesture.peek() {
            stretch_gesture.clock.synchronize_shown();
            stretch_gesture.pull_at_clock()
        } else {
            self.stretch.peek()
        };
        (offset, pull)
    }

    fn pull_by(&self, delta: Dp, driver: Option<ScrollDriver>) -> Result<(), ScrollError> {
        let delta = FiniteDp::try_new(delta)
            .map_err(ScrollError::ScrollBy)?
            .get();
        let (offset, pull) = self.shown_state();
        let viewport = self.axis.length(self.viewport.peek());
        let maximum = self.largest(self.viewport.peek(), self.content.peek());
        let Some(driver) = driver.filter(|_| viewport > Dp::ZERO && maximum > Dp::ZERO) else {
            let target = (offset + delta).clamp(Dp::ZERO, maximum);
            return self.stop_at(target, 0.0);
        };
        let outcome = driver.behavior.as_behavior().drag(ScrollDragInput {
            offset,
            maximum,
            viewport,
            stretch_pull: pull,
            delta,
            physics: driver.physics,
            density: driver.density,
        });
        let target = FiniteDp::try_new(outcome.offset)
            .map_err(ScrollError::ScrollBy)?
            .get()
            .clamp(Dp::ZERO, maximum);
        let stretch_pull =
            Finite::try_new(outcome.stretch_pull).map_or(0.0, |pull| pull.get().clamp(-1.0, 1.0));
        self.stop_at(target, stretch_pull)
    }

    fn stop_at(&self, target: Dp, pull: f64) -> Result<(), ScrollError> {
        if self.stretch_gesture.peek_with(Option::is_some) {
            self.stretch_gesture.set(None);
        }
        self.stretch.set_if_changed(pull);
        self.rest_offset(target)
    }

    pub(crate) fn release(
        &self,
        motion: &Motion,
        velocity: DpPerSecond,
        driver: Option<ScrollDriver>,
    ) {
        let (offset, pull) = self.shown_state();
        let Some(driver) = driver else {
            if pull != 0.0 || self.stretch_gesture.peek_with(Option::is_some) {
                self.record(self.stop_at(offset, 0.0));
            }
            return;
        };
        let viewport = self.axis.length(self.viewport.peek());
        let maximum = self.largest(self.viewport.peek(), self.content.peek());
        let failed: fn(ScrollMotionError) -> ScrollError = if pull == 0.0 {
            ScrollError::Fling
        } else {
            ScrollError::Settle
        };
        let planned = driver
            .behavior
            .as_behavior()
            .release(ScrollReleaseInput {
                offset,
                maximum,
                viewport,
                stretch_pull: pull,
                velocity,
                physics: driver.physics,
                density: driver.density,
            })
            .map_err(failed);
        self.record(
            planned
                .and_then(|plan| self.start_plan(motion, driver, maximum, viewport, plan, failed)),
        );
    }

    fn start_plan(
        &self,
        motion: &Motion,
        driver: ScrollDriver,
        maximum: Dp,
        viewport: Dp,
        plan: ScrollReleasePlan,
        failed: fn(ScrollMotionError) -> ScrollError,
    ) -> Result<(), ScrollError> {
        match plan.offset {
            ScrollMotion::Rest(offset) => {
                let offset = FiniteDp::try_new(offset)
                    .map_err(|error| failed(ScrollMotionError::OutOfRange(error)))?
                    .get()
                    .clamp(Dp::ZERO, maximum);
                self.rest_offset(offset)?;
            }
            ScrollMotion::Play(frames) => {
                let animation = (motion.animation(*frames.first()))
                    .map_err(|error| failed(ScrollMotionError::Animation(error)))?;
                animation.play(*frames, Playback::default());
                self.gesture.set(Some(Gesture {
                    animation,
                    motion: motion.clone(),
                    driver,
                }));
            }
        }
        self.start_stretch(motion, plan.stretch, viewport, failed)
    }

    fn start_stretch(
        &self,
        motion: &Motion,
        curve: Option<StretchCurve>,
        viewport: Dp,
        failed: fn(ScrollMotionError) -> ScrollError,
    ) -> Result<(), ScrollError> {
        let Some(curve) = curve.filter(|curve| !curve.total_duration().is_zero()) else {
            self.clear_stretch();
            return Ok(());
        };
        let total = curve.total_duration();
        let frames = Keyframes::new([
            Keyframe::new(Duration::ZERO, 0.0_f64).easing(Easing::Linear),
            Keyframe::new(total, total.as_secs_f64()),
        ])
        .map_err(|error| failed(ScrollMotionError::Keyframes(error)))?;
        let clock = motion
            .animation(0.0_f64)
            .map_err(|error| failed(ScrollMotionError::Animation(error)))?;
        clock.play(frames, Playback::default());
        self.stretch.set_if_changed(0.0);
        self.stretch_gesture.set(Some(StretchGesture {
            clock,
            curve,
            viewport,
        }));
        Ok(())
    }

    pub(super) fn clear_stretch(&self) {
        if self.stretch_gesture.peek_with(Option::is_some) {
            self.stretch_gesture.set(None);
        }
        self.stretch.set_if_changed(0.0);
    }

    pub(super) fn retain_receding_stretch(&self) {
        self.stretch.set_if_changed(0.0);
        let Some(mut gesture) = self.stretch_gesture.peek() else {
            return;
        };
        if !gesture.is_running_shown() || gesture.pull_shown() == 0.0 {
            self.stretch_gesture.set(None);
            return;
        }
        if let StretchCurve::Destretch { after, .. } = &mut gesture.curve
            && after.is_some()
        {
            *after = None;
            self.stretch_gesture.set(Some(gesture));
        }
    }

    pub(super) fn replan(
        &self,
        gesture: &Gesture,
        earlier: Dp,
        maximum: Dp,
        viewport: Dp,
    ) -> Result<(), ScrollError> {
        gesture.animation.synchronize_shown();
        let (offset, target_offset) = (gesture.animation.peek(), gesture.animation.target());
        let (stretch_pull, destretch_velocity) = match self.stretch_gesture.peek() {
            Some(stretch) => {
                stretch.clock.synchronize_shown();
                let elapsed = stretch.elapsed_at_clock();
                (
                    stretch.curve.pull_at(elapsed),
                    destretch_velocity(&stretch.curve, elapsed, stretch.viewport),
                )
            }
            None => (self.stretch.peek(), None),
        };
        let Some(plan) = gesture
            .driver
            .behavior
            .as_behavior()
            .replan(ScrollReplanInput {
                earlier_maximum: earlier,
                maximum,
                viewport,
                offset,
                target_offset,
                velocity: gesture.velocity(),
                stretch_pull,
                destretch_velocity,
                physics: gesture.driver.physics,
                density: gesture.driver.density,
            })
            .map_err(ScrollError::Fling)?
        else {
            return Ok(());
        };
        match plan.offset {
            ScrollMotion::Rest(offset) => {
                let offset = FiniteDp::try_new(offset)
                    .map_err(|error| ScrollError::Fling(ScrollMotionError::OutOfRange(error)))?
                    .get()
                    .clamp(Dp::ZERO, maximum);
                self.rest_offset(offset)?;
            }
            ScrollMotion::Play(frames) => {
                gesture.animation.play(*frames, Playback::default());
            }
        }
        self.start_stretch(&gesture.motion, plan.stretch, viewport, ScrollError::Fling)
    }
}
