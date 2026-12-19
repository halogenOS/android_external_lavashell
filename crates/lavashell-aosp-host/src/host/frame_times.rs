// SPDX-License-Identifier: GPL-3.0-only
use super::AospError;
use crate::native_window::Presentation;
use lavashell_actor::{Clock, MonotonicClock, SteppedClock, SystemClock};
use std::sync::Arc;

pub(super) enum FrameTimes {
    Display,
    Timeline(SteppedClock),
    Epoch(SystemClock),
}

impl FrameTimes {
    pub(super) fn start_clock(&self) -> Result<Arc<dyn Clock>, AospError> {
        Ok(match self {
            Self::Display => {
                Arc::new(MonotonicClock::start().map_err(AospError::ReadMonotonicClock)?)
            }
            Self::Timeline(clock) => Arc::new(clock.clone()),
            Self::Epoch(clock) => Arc::new(*clock),
        })
    }

    pub(super) fn presentation(&self) -> Presentation {
        match self {
            Self::Display => Presentation::AtOnce,
            Self::Timeline(_) | Self::Epoch(_) => Presentation::AtFrameTime,
        }
    }

    pub(super) fn follows_display(&self) -> bool {
        matches!(self, Self::Display)
    }
}
