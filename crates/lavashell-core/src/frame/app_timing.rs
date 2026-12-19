// SPDX-License-Identifier: GPL-3.0-only
use super::grid::FrameGrid;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameDueTimes(FrameGrid);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a frame interval of zero cannot be timed")]
pub struct FrameIntervalIsZero;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameDemand {
    Wanted,
    Idle,
}

impl FrameDueTimes {
    pub fn new(interval: Duration, next_due: Duration) -> Result<Self, FrameIntervalIsZero> {
        (FrameGrid::new(next_due, interval))
            .map(Self)
            .ok_or(FrameIntervalIsZero)
    }

    pub(crate) fn interval(self) -> Duration {
        self.0.interval()
    }

    pub(crate) fn predict(self, now: Duration) -> Duration {
        self.0.at_or_before(now).unwrap_or(self.0.first())
    }

    pub(crate) fn start_for(
        self,
        presentation: Duration,
        last_frame_target: Option<Duration>,
    ) -> Duration {
        (self.0.at_or_after(presentation)).max(self.next_unused_due(last_frame_target))
    }

    pub(crate) fn may_start(self, now: Duration, last_frame_target: Option<Duration>) -> bool {
        now >= self.next_unused_due(last_frame_target)
    }

    pub(crate) fn next_unused_due(self, last_frame_target: Option<Duration>) -> Duration {
        last_frame_target.map_or(self.0.first(), |target| self.0.after(target))
    }
}
