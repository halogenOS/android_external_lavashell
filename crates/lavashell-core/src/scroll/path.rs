// SPDX-License-Identifier: GPL-3.0-only
use crate::animation::{AnimationError, Easing, EasingError, Keyframe, Keyframes, KeyframesError};
use crate::units::{Dp, NumberError};
use std::time::{Duration, TryFromFloatSecsError};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScrollMotionError {
    #[error("the scroll motion covers a distance or lasts a time that is out of range")]
    OutOfRange(#[source] NumberError),
    #[error("the scroll motion lasts a time that cannot be represented as a duration")]
    Duration(#[source] TryFromFloatSecsError),
    #[error("the scroll motion has no easing curve up to the edge it reaches")]
    EdgeCurve(#[source] EasingError),
    #[error("the scroll motion has no keyframes")]
    Keyframes(#[source] KeyframesError),
    #[error("the scroll motion cannot start from the offset")]
    Animation(#[source] AnimationError),
}

#[derive(Clone, PartialEq)]
pub(crate) enum ScrollMotion {
    Rest(Dp),
    Play(Box<Keyframes<Dp>>),
}

pub(crate) struct ScrollPath {
    passed: Vec<Keyframe<Dp>>,
    last: Keyframe<Dp>,
}

impl ScrollPath {
    pub fn starting_at(position: Dp) -> Self {
        Self {
            passed: Vec::new(),
            last: Keyframe::new(Duration::ZERO, position),
        }
    }

    pub fn then(mut self, to: Dp, seconds: f64, easing: Easing) -> Result<Self, ScrollMotionError> {
        let length = Duration::try_from_secs_f64(seconds).map_err(ScrollMotionError::Duration)?;
        if length.is_zero() {
            self.last.value = to;
            return Ok(self);
        }
        let at = (self.last.at.checked_add(length))
            .ok_or(ScrollMotionError::OutOfRange(NumberError::OutOfRange))?;
        let reached = std::mem::replace(&mut self.last, Keyframe::new(at, to));
        self.passed.push(reached.easing(easing));
        Ok(self)
    }

    pub fn motion(self) -> Result<ScrollMotion, ScrollMotionError> {
        if self.passed.is_empty() {
            return Ok(ScrollMotion::Rest(self.last.value));
        }
        Keyframes::new(self.passed.into_iter().chain([self.last]))
            .map(|frames| ScrollMotion::Play(Box::new(frames)))
            .map_err(ScrollMotionError::Keyframes)
    }
}
