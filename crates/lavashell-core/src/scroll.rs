// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    animation::{Animation, AnimationError, BindError, Motion, MotionSpec, Playing},
    geometry::{Axis, Rect, Size},
    reactive::{Derived, State},
    rebuilt::BuiltLike,
    scene::tree::{EdgeStretch, EdgeStretchMotion, Slot, damp_stretch},
    units::{Dp, FiniteDp, NumberError},
};
use std::{cell::Cell, rc::Rc};

mod fling;
mod gesture;
mod measured_by_app;
mod path;

pub(crate) use fling::Kinetics;
pub(crate) use gesture::ScrollDriver;
use gesture::{Gesture, StretchGesture};
pub use measured_by_app::{ScrollLengths, ScrollLengthsHandle};
pub use path::{ScrollMotion, ScrollMotionError};

pub(crate) enum ScrollSlot {
    Moving(Rc<Playing<Dp>>),
    Resting(Dp),
}

#[derive(Clone)]
pub struct ScrollState {
    offset: State<Dp>,
    stretch: State<f64>,
    axis: Axis,
    viewport: State<Size>,
    content: State<Size>,
    line: State<Dp>,
    smooth: State<Option<Animation<Dp>>>,
    gesture: State<Option<Gesture>>,
    stretch_gesture: State<Option<StretchGesture>>,
    spec: Rc<Cell<MotionSpec>>,
    failure: Rc<Cell<Option<ScrollError>>>,
    measurer: Measurer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Measurer {
    Layout,
    App,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScrollError {
    #[error("a scroll state cannot jump to an offset")]
    Jump(#[source] NumberError),
    #[error("a scroll state cannot scroll by a distance")]
    ScrollBy(#[source] NumberError),
    #[error("a scroll state cannot reveal a span of its content")]
    Reveal(#[source] NumberError),
    #[error("a smooth scroll cannot take an offset")]
    Smooth(#[source] AnimationError),
    #[error("a scroll state cannot fling")]
    Fling(#[source] ScrollMotionError),
    #[error("a scroll state cannot settle its edge stretch")]
    Settle(#[source] ScrollMotionError),
    #[error("a scroll container cannot measure a scroll state whose lengths app code sets")]
    MeasuredByApp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollView {
    pub offset: Dp,
    pub viewport: Size,
    pub content: Size,
}

impl ScrollState {
    #[must_use]
    pub fn new(axis: Axis) -> Self {
        Self::measured_by(axis, Measurer::Layout)
    }

    fn measured_by(axis: Axis, measurer: Measurer) -> Self {
        Self {
            offset: State::new(Dp::ZERO),
            stretch: State::new(0.0),
            axis,
            viewport: State::new(Size::ZERO),
            content: State::new(Size::ZERO),
            line: State::new(Dp::ZERO),
            smooth: State::new(None),
            gesture: State::new(None),
            stretch_gesture: State::new(None),
            spec: Rc::new(Cell::new(MotionSpec::Instant)),
            failure: Rc::default(),
            measurer,
        }
    }

    #[must_use]
    pub fn offset(&self) -> Dp {
        self.clamped(
            self.raw_offset(self.tracked_animation()),
            self.viewport(),
            self.content(),
        )
    }

    #[must_use]
    pub fn peek_offset(&self) -> Dp {
        let offset = (self.moving_animation())
            .map_or_else(|| self.offset.peek(), |animation| animation.peek_shown());
        self.clamped(offset, self.viewport.peek(), self.content.peek())
    }

    pub(crate) fn slot_state(&self) -> ScrollSlot {
        let animation = self.tracked_animation();
        if let Some(playing) = animation.as_ref().and_then(Animation::playing) {
            return ScrollSlot::Moving(playing);
        }
        let offset = animation.map_or_else(|| self.offset.get(), |anim| anim.peek());
        ScrollSlot::Resting(offset)
    }

    pub(crate) fn stretch_slot(&self, bounds: Rect) -> Option<Slot<EdgeStretch>> {
        if let Some(gesture) = self.stretch_gesture.get()
            && let Some(playing) = gesture.clock.playing()
        {
            return Some(Slot::Motion(Box::new(EdgeStretchMotion {
                bounds,
                axis: self.axis,
                timing: playing.timing(),
                curve: gesture.curve,
            })));
        }
        let pull = self.stretch.get();
        if pull == 0.0 {
            return None;
        }
        let stretch = EdgeStretch::along(bounds, self.axis, damp_stretch(pull));
        stretch.is_active().then_some(Slot::Value(stretch))
    }

    pub(crate) fn stretch_value(&self, bounds: Rect) -> Option<EdgeStretch> {
        let stretch = EdgeStretch::along(bounds, self.axis, self.stretch());
        stretch.is_active().then_some(stretch)
    }

    pub(crate) fn unclamped_offset(&self) -> Dp {
        let gesture = self
            .gesture
            .with(|gesture| gesture.as_ref().map(Gesture::animation));
        self.raw_offset(gesture.or_else(|| self.smooth.peek()))
    }

    fn raw_offset(&self, animation: Option<Animation<Dp>>) -> Dp {
        animation.map_or_else(|| self.offset.get(), |animation| animation.get())
    }

    #[must_use]
    pub fn stretch_distance(&self) -> f64 {
        if let Some(gesture) = self.stretch_gesture.get() {
            return gesture.pull_tracked();
        }
        self.stretch.get()
    }

    #[must_use]
    pub fn stretch(&self) -> f64 {
        damp_stretch(self.stretch_distance())
    }

    fn clamped(&self, offset: Dp, viewport: Size, content: Size) -> Dp {
        offset.clamp(Dp::ZERO, self.largest(viewport, content))
    }

    fn largest(&self, viewport: Size, content: Size) -> Dp {
        largest_offset(self.axis.length(viewport), self.axis.length(content))
    }

    pub fn select<U: Clone + PartialEq + 'static>(
        &self,
        select: impl Fn(ScrollView) -> U + 'static,
    ) -> Derived<U> {
        let state = self.clone();
        Derived::new(move || {
            select(ScrollView {
                offset: state.clamped(
                    state.raw_offset(state.tracked_animation()),
                    state.viewport(),
                    state.content(),
                ),
                viewport: state.viewport(),
                content: state.content(),
            })
        })
    }

    pub fn smooth(&self, motion: &Motion, spec: impl Into<MotionSpec>) -> Result<(), BindError> {
        match self.smooth_animation_on(motion) {
            Ok(animation) => motion.bind(&animation)?,
            Err(error) => {
                self.record(Err(ScrollError::Smooth(error)));
                return Ok(());
            }
        }
        self.spec.set(spec.into());
        Ok(())
    }

    fn smooth_animation_on(&self, motion: &Motion) -> Result<Animation<Dp>, AnimationError> {
        if let Some(animation) = self.smooth.peek() {
            return Ok(animation);
        }
        let animation = motion.animation(self.offset.peek())?;
        self.smooth.set(Some(animation.clone()));
        Ok(animation)
    }

    fn record(&self, moved: Result<(), ScrollError>) {
        if let Err(error) = moved {
            let existing = self.failure.take();
            self.failure.set(existing.or(Some(error)));
        }
    }

    #[must_use]
    pub fn axis(&self) -> Axis {
        self.axis
    }

    pub(crate) fn moving_animation(&self) -> Option<Animation<Dp>> {
        (self.gesture.peek().map(|gesture| gesture.animation())).or_else(|| self.smooth.peek())
    }

    pub(crate) fn tracked_animation(&self) -> Option<Animation<Dp>> {
        (self.gesture.get().map(|gesture| gesture.animation())).or_else(|| self.smooth.get())
    }

    #[must_use]
    pub fn viewport(&self) -> Size {
        self.viewport.get()
    }

    #[must_use]
    pub fn content(&self) -> Size {
        self.content.get()
    }

    #[must_use]
    pub fn maximum(&self) -> Dp {
        self.largest(self.viewport(), self.content())
    }

    #[must_use]
    pub fn line(&self) -> Dp {
        self.line.get()
    }

    #[must_use]
    pub fn page(&self) -> Dp {
        page_length(self.axis.length(self.viewport()), self.line())
    }

    fn clamped_target(&self, offset: Dp) -> Dp {
        let offset = offset.max(Dp::ZERO);
        let (viewport, content) = (self.viewport.peek(), self.content.peek());
        if viewport != Size::ZERO || content != Size::ZERO {
            offset.min(self.largest(viewport, content))
        } else {
            offset
        }
    }

    pub(super) fn rest_offset(&self, offset: Dp) -> Result<(), ScrollError> {
        if self.gesture.peek_with(Option::is_some) {
            self.gesture.set(None);
        }
        self.offset.set_if_changed(offset);
        self.smooth.peek().map_or(Ok(()), |animation| {
            animation
                .animate_to(offset, MotionSpec::Instant)
                .map_err(ScrollError::Smooth)
        })
    }

    pub fn jump_to(&self, offset: Dp) {
        self.record(self.move_to(offset));
    }

    fn move_to(&self, offset: Dp) -> Result<(), ScrollError> {
        let offset = FiniteDp::try_new(offset).map_err(ScrollError::Jump)?.get();
        self.clear_stretch();
        self.rest_offset(self.clamped_target(offset))
    }

    pub fn scroll_by(&self, delta: Dp) {
        self.record(self.move_by(delta));
    }

    fn move_by(&self, delta: Dp) -> Result<(), ScrollError> {
        let delta = FiniteDp::try_new(delta)
            .map_err(ScrollError::ScrollBy)?
            .get();
        self.retain_receding_stretch();
        let maximum = self.largest(self.viewport.peek(), self.content.peek());
        if self.gesture.peek_with(Option::is_some) {
            let shown = self.peek_offset();
            self.rest_offset(shown)?;
            if let Some(animation) = self.smooth.peek()
                && !self.spec.get().is_instant()
            {
                let target = (shown + delta).clamp(Dp::ZERO, maximum);
                return animation
                    .animate_to(target, self.spec.get())
                    .map_err(ScrollError::Smooth);
            }
            let target = FiniteDp::try_new(shown + delta)
                .map_err(ScrollError::ScrollBy)?
                .get();
            return self.rest_offset(self.clamped_target(target));
        }
        if let Some(animation) = self.smooth.peek() {
            let target = (animation.target() + delta).clamp(Dp::ZERO, maximum);
            animation
                .animate_to(target, self.spec.get())
                .map_err(ScrollError::Smooth)
        } else {
            let target = FiniteDp::try_new(self.peek_offset() + delta)
                .map_err(ScrollError::ScrollBy)?
                .get();
            self.rest_offset(self.clamped_target(target))
        }
    }

    pub(crate) fn is_moving(&self) -> bool {
        self.moving_animation()
            .is_some_and(|animation| animation.is_running_shown())
            || self
                .stretch_gesture
                .peek()
                .is_some_and(|gesture| gesture.is_running_shown())
    }

    pub fn reveal(&self, start: Dp, end: Dp) {
        self.record(self.move_to_show(start, end));
    }

    fn move_to_show(&self, start: Dp, end: Dp) -> Result<(), ScrollError> {
        let start = FiniteDp::try_new(start).map_err(ScrollError::Reveal)?;
        let end = FiniteDp::try_new(end).map_err(ScrollError::Reveal)?;
        let offset = self.peek_offset();
        let length = self.axis.length(self.viewport.peek());
        if start.get() < offset {
            self.move_to(start.get())
        } else if end.get() > offset + length {
            self.move_to(end.get() - length)
        } else {
            Ok(())
        }
    }

    pub(crate) fn publish(
        &self,
        viewport: Size,
        content: Size,
        line: Dp,
    ) -> Result<(), ScrollError> {
        match self.measurer {
            Measurer::Layout => self.measure(viewport, content, line),
            Measurer::App => Err(ScrollError::MeasuredByApp),
        }
    }

    fn measure(&self, viewport: Size, content: Size, line: Dp) -> Result<(), ScrollError> {
        let earlier = self.largest(self.viewport.peek(), self.content.peek());
        self.viewport.set_if_changed(viewport);
        self.content.set_if_changed(content);
        self.line.set_if_changed(line);
        let maximum = self.largest(viewport, content);
        let viewport_length = self.axis.length(viewport);
        let running = (self.gesture.peek()).filter(Gesture::is_running_shown);
        if let Some(gesture) = running {
            if maximum != earlier {
                self.record(self.replan(&gesture, earlier, maximum, viewport_length));
            }
        } else {
            let target = (self.moving_animation())
                .map_or_else(|| self.offset.peek(), |animation| animation.target());
            if target > maximum {
                self.jump_to(maximum);
            } else {
                let stretch_running = self
                    .stretch_gesture
                    .peek()
                    .is_some_and(|gesture| gesture.is_running_shown());
                if viewport_length <= Dp::ZERO
                    || (!stretch_running
                        && (maximum <= Dp::ZERO || self.stretch.peek() < 0.0 && maximum > earlier))
                {
                    self.clear_stretch();
                }
            }
        }
        self.failure.take().map_or(Ok(()), Err)
    }
}

impl BuiltLike for ScrollState {
    fn is_built_like(&self, earlier: &Self) -> bool {
        self.offset.is_built_like(&earlier.offset)
    }
}

#[derive(Clone)]
pub enum Scrolling {
    Remembered(Axis),
    Controlled(ScrollState),
}

impl BuiltLike for Scrolling {
    fn is_built_like(&self, earlier: &Self) -> bool {
        match (self, earlier) {
            (Self::Remembered(axis), Self::Remembered(earlier)) => axis == earlier,
            (Self::Controlled(state), Self::Controlled(earlier)) => state.is_built_like(earlier),
            (Self::Remembered(_), Self::Controlled(_))
            | (Self::Controlled(_), Self::Remembered(_)) => false,
        }
    }
}

impl Scrolling {
    #[must_use]
    pub fn axis(&self) -> Axis {
        match self {
            Self::Remembered(axis) => *axis,
            Self::Controlled(state) => state.axis(),
        }
    }

    #[must_use]
    pub fn state(&self) -> Option<&ScrollState> {
        match self {
            Self::Remembered(_) => None,
            Self::Controlled(state) => Some(state),
        }
    }
}

impl From<Axis> for Scrolling {
    fn from(axis: Axis) -> Self {
        Self::Remembered(axis)
    }
}

impl From<ScrollState> for Scrolling {
    fn from(state: ScrollState) -> Self {
        Self::Controlled(state)
    }
}

pub(crate) fn largest_offset(viewport: Dp, content: Dp) -> Dp {
    (content - viewport).max(Dp::ZERO)
}

pub(crate) fn page_length(viewport: Dp, line: Dp) -> Dp {
    (viewport - line).max(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::{Easing, Tween};
    use crate::float_asserts::assert_f64_eq;
    use crate::reactive::{Phase, Scope};
    use crate::test_error::TestResult;
    use crate::units::DpExt;
    use std::time::Duration;

    #[test]
    fn a_page_is_the_viewport_less_one_line_and_never_less_than_one_line() -> TestResult {
        let scroll = ScrollState::new(Axis::Vertical);
        let content = Size::new(100.dp(), 1000.dp());
        scroll.publish(Size::new(100.dp(), 100.dp()), content, 14.dp())?;
        assert_eq!((scroll.line(), scroll.page()), (14.dp(), 86.dp()));
        scroll.publish(Size::new(100.dp(), 10.dp()), content, 14.dp())?;
        assert_eq!(scroll.page(), 14.dp());
        Ok(())
    }

    #[test]
    fn an_offset_that_the_smooth_scroll_cannot_take_fails_the_next_layout() -> TestResult {
        let scroll = ScrollState::new(Axis::Vertical);
        let viewport = Size::new(100.dp(), 100.dp());
        let content = Size::new(100.dp(), Dp::new(f64::INFINITY));
        scroll.publish(viewport, content, Dp::ZERO)?;
        scroll.smooth(&Motion::default(), Tween::new(Duration::from_millis(100)))?;
        scroll.jump_to(Dp::new(f64::MAX));
        scroll.scroll_by(Dp::new(f64::MAX));
        assert_eq!(
            scroll.publish(viewport, content, Dp::ZERO),
            Err(ScrollError::Smooth(AnimationError::Value(
                NumberError::NotFinite
            )))
        );
        assert_eq!(scroll.publish(viewport, content, Dp::ZERO), Ok(()));
        Ok(())
    }

    #[test]
    fn a_number_that_is_not_finite_leaves_the_offset_and_fails_the_next_layout() -> TestResult {
        let scroll = ScrollState::new(Axis::Vertical);
        let viewport = Size::new(100.dp(), 100.dp());
        let content = Size::new(100.dp(), 1000.dp());
        scroll.publish(viewport, content, Dp::ZERO)?;
        scroll.jump_to(40.dp());
        let refusals: [(&dyn Fn(), ScrollError); 3] = [
            (
                &|| scroll.jump_to(Dp::new(f64::NAN)),
                ScrollError::Jump(NumberError::NotFinite),
            ),
            (
                &|| scroll.scroll_by(Dp::new(f64::INFINITY)),
                ScrollError::ScrollBy(NumberError::NotFinite),
            ),
            (
                &|| scroll.reveal(Dp::new(f64::NAN), 500.dp()),
                ScrollError::Reveal(NumberError::NotFinite),
            ),
        ];
        for (refused, error) in refusals {
            refused();
            assert_eq!(scroll.offset(), 40.dp());
            assert_eq!(scroll.publish(viewport, content, Dp::ZERO), Err(error));
        }
        assert_eq!(scroll.publish(viewport, content, Dp::ZERO), Ok(()));
        Ok(())
    }

    #[test]
    fn a_reveal_made_while_composing_leaves_the_composition_clean() -> TestResult {
        let scroll = ScrollState::new(Axis::Vertical);
        let viewport = Size::new(100.dp(), 100.dp());
        scroll.publish(viewport, Size::new(100.dp(), 1000.dp()), Dp::ZERO)?;
        let composing = Scope::default();
        composing.track(Phase::Composition, || scroll.reveal(500.dp(), 540.dp()));
        assert_eq!(scroll.offset(), 440.dp());
        assert!(!composing.is_dirty());
        Ok(())
    }

    #[test]
    fn a_selection_follows_a_smooth_scroll_bound_after_it_was_made() -> TestResult {
        let scroll = ScrollState::new(Axis::Vertical);
        scroll.publish(
            Size::new(100.dp(), 100.dp()),
            Size::new(100.dp(), 1000.dp()),
            Dp::ZERO,
        )?;
        let row = scroll.select(|view| (view.offset / 40.dp()).floor());
        let motion = Motion::default();
        let linear = Tween::new(Duration::from_millis(100))
            .easing(Easing::Linear)
            .preserve_velocity(false);
        scroll.smooth(&motion, linear)?;
        scroll.scroll_by(100.dp());
        assert!(motion.moves_read_values());
        let s = Scope::default();
        assert_f64_eq(s.track(Phase::Composition, || row.get()), 0.0);
        motion.advance(Duration::from_millis(30));
        assert!(!s.is_dirty());
        motion.advance(Duration::from_millis(50));
        assert_f64_eq(row.get(), 1.0);
        assert!(s.is_dirty());
        motion.advance(Duration::from_millis(100));
        assert_f64_eq(row.get(), 2.0);
        Ok(())
    }
}
