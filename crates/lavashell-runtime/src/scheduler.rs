// SPDX-License-Identifier: GPL-3.0-only
use crate::frame_report::FrameReport;
use lavashell_core::frame::{FrameDemand, FrameStage, FrameTime, FrameTimer, ThreadCpuClockError};
use lavashell_core::surface::SurfaceId;
use lavashell_platform::{FrameOutcome, TimingEvent};
use pacing::Pacing;
use std::collections::BTreeMap;
use std::mem;
use std::time::Duration;

mod pacing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    Compose,
    Slots,
    Render,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FrameSequence(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewState {
    Unconfigured,
    AwaitsCompositorLayout,
    Unchanged,
    Slots,
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redraw {
    Continuous,
    OnChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RedrawPolicy {
    pub display_timed: Redraw,
    pub app_timed: Redraw,
}

impl RedrawPolicy {
    const fn redraw_for(self, timer: FrameTimer) -> Redraw {
        match timer {
            FrameTimer::Display => self.display_timed,
            FrameTimer::App(_) => self.app_timed,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum SchedulerInput {
    Opened(SurfaceId),
    Timing(TimingEvent),
    Wants {
        surface: SurfaceId,
        view: ViewState,
        deadline: Option<Duration>,
    },
    Published {
        surface: SurfaceId,
        next_change: Option<Duration>,
    },
    Built {
        surface: SurfaceId,
        sequence: Option<FrameSequence>,
    },
    StateChanged(SurfaceId),
    Committed(SurfaceId),
    Rendered {
        surface: SurfaceId,
        frame: FrameTime,
        outcome: FrameOutcome,
        cost: Result<Duration, ThreadCpuClockError>,
    },
    Unrendered {
        surface: SurfaceId,
        frame: FrameTime,
    },
    OutputRefresh {
        surface: SurfaceId,
        refresh: Option<Duration>,
    },
    ContentsLost(SurfaceId),
    WindowLost(SurfaceId),
    Closed(SurfaceId),
}

#[derive(Clone, Debug)]
pub enum SchedulerOutput {
    Frame {
        surface: SurfaceId,
        kind: FrameKind,
        time: FrameTime,
    },
    CommitState(SurfaceId),
    Report(Box<FrameReport>),
    WakeAt(Option<Duration>),
    FrameDemand {
        surface: SurfaceId,
        demand: FrameDemand,
    },
}

#[derive(Debug)]
pub(crate) struct FrameScheduler {
    redraw: RedrawPolicy,
    surfaces: BTreeMap<SurfaceId, Pacing>,
    announced_wake: Option<Duration>,
}

impl FrameScheduler {
    #[must_use]
    pub const fn new(redraw: RedrawPolicy) -> Self {
        Self {
            redraw,
            surfaces: BTreeMap::new(),
            announced_wake: None,
        }
    }

    pub fn handle(&mut self, now: Duration, input: SchedulerInput, out: &mut Vec<SchedulerOutput>) {
        let surface = input.surface();
        if let Some((surface, (kind, time))) = self.handle_input(now, input, out) {
            out.push(SchedulerOutput::Frame {
                surface,
                kind,
                time,
            });
        }
        if let Some(surface) = surface
            && (self.surfaces.get_mut(&surface)).is_some_and(Pacing::start_commit)
        {
            out.push(SchedulerOutput::CommitState(surface));
        }
        let redraw = self.redraw;
        for (&surface, pacing) in &mut self.surfaces {
            if let Some(demand) = pacing.announce_demand(redraw, now) {
                out.push(SchedulerOutput::FrameDemand { surface, demand });
            }
        }
        let wake = self.next_wake(now);
        if mem::replace(&mut self.announced_wake, wake) != wake {
            out.push(SchedulerOutput::WakeAt(wake));
        }
    }

    fn handle_input(
        &mut self,
        now: Duration,
        input: SchedulerInput,
        out: &mut Vec<SchedulerOutput>,
    ) -> Option<(SurfaceId, (FrameKind, FrameTime))> {
        match input {
            SchedulerInput::Opened(surface) => {
                let _pacing_of_a_reopened_surface_starts_again =
                    self.surfaces.insert(surface, Pacing::default());
                None
            }
            SchedulerInput::Timing(event) => self.handle_timing(now, event, out),
            SchedulerInput::Wants {
                surface,
                view,
                deadline,
            } => {
                let redraw = self.redraw;
                (self.surfaces.get_mut(&surface))
                    .and_then(|pacing| pacing.want(view, deadline, redraw, now))
                    .map(|frame| (surface, frame))
            }
            SchedulerInput::Published {
                surface,
                next_change,
            } => {
                if let Some(pacing) = self.surfaces.get_mut(&surface) {
                    pacing.publish(next_change);
                }
                None
            }
            SchedulerInput::Built { surface, sequence } => (self.surfaces.get_mut(&surface))
                .and_then(|pacing| pacing.built(sequence, now))
                .map(|frame| (surface, frame)),
            SchedulerInput::StateChanged(surface) => {
                if let Some(pacing) = self.surfaces.get_mut(&surface) {
                    pacing.state_changed();
                }
                None
            }
            SchedulerInput::Committed(surface) => {
                if let Some(pacing) = self.surfaces.get_mut(&surface) {
                    pacing.committed();
                }
                None
            }
            SchedulerInput::Rendered {
                surface,
                frame,
                outcome,
                cost,
            } => {
                let redraw = self.redraw;
                (self.surfaces.get_mut(&surface))
                    .and_then(|pacing| pacing.rendered(frame, outcome, cost, redraw, now))
                    .map(|frame| (surface, frame))
            }
            SchedulerInput::Unrendered { surface, frame } => {
                if let Some(pacing) = self.surfaces.get_mut(&surface) {
                    pacing.unrendered(frame);
                }
                None
            }
            SchedulerInput::OutputRefresh { surface, refresh } => {
                if let Some(pacing) = self.surfaces.get_mut(&surface) {
                    pacing.output_refresh(refresh);
                }
                None
            }
            SchedulerInput::ContentsLost(surface) => {
                let redraw = self.redraw;
                (self.surfaces.get_mut(&surface))
                    .and_then(|pacing| pacing.contents_lost(redraw, now))
                    .map(|frame| (surface, frame))
            }
            SchedulerInput::WindowLost(surface) => {
                if let Some(pacing) = self.surfaces.get_mut(&surface) {
                    pacing.lose_window();
                }
                None
            }
            SchedulerInput::Closed(surface) => {
                let _dropped_pacing = self.surfaces.remove(&surface);
                None
            }
        }
    }

    fn next_wake(&self, now: Duration) -> Option<Duration> {
        let redraw = self.redraw;
        (self.surfaces.values())
            .filter_map(|pacing| pacing.wake(redraw, now))
            .min()
    }

    fn handle_timing(
        &mut self,
        now: Duration,
        event: TimingEvent,
        out: &mut Vec<SchedulerOutput>,
    ) -> Option<(SurfaceId, (FrameKind, FrameTime))> {
        match event {
            TimingEvent::DisplayReady(surface) => {
                let redraw = self.redraw;
                return (self.surfaces.get_mut(&surface))
                    .and_then(|pacing| pacing.display_ready(redraw, now, None))
                    .map(|frame| (surface, frame));
            }
            TimingEvent::DisplayReadyAt { surface, timing } => {
                let redraw = self.redraw;
                return (self.surfaces.get_mut(&surface))
                    .and_then(|pacing| pacing.display_ready(redraw, now, Some(timing)))
                    .map(|frame| (surface, frame));
            }
            TimingEvent::Presented {
                surface,
                frame,
                time,
                refresh,
                flags,
            } => {
                let metrics = (self.surfaces.get_mut(&surface))
                    .and_then(|pacing| pacing.presented(frame, time, refresh));
                out.push(SchedulerOutput::Report(Box::new(FrameReport {
                    surface,
                    timing: frame,
                    stage: FrameStage::Presented,
                    observed: time.unwrap_or(now),
                    presentation_time: time,
                    presented_refresh: refresh,
                    metrics,
                    flags: Some(flags),
                    submission: None,
                })));
            }
            TimingEvent::Discarded { surface, frame } => {
                out.push(SchedulerOutput::Report(Box::new(FrameReport {
                    surface,
                    timing: frame,
                    stage: FrameStage::Discarded,
                    observed: now,
                    presentation_time: None,
                    presented_refresh: None,
                    metrics: None,
                    flags: None,
                    submission: None,
                })));
            }
            TimingEvent::TimedBy { surface, timer } => {
                if let Some(pacing) = self.surfaces.get_mut(&surface) {
                    pacing.set_timer(timer);
                }
            }
        }
        None
    }
}

impl SchedulerInput {
    fn surface(&self) -> Option<SurfaceId> {
        match *self {
            Self::Opened(surface)
            | Self::Wants { surface, .. }
            | Self::Published { surface, .. }
            | Self::Built { surface, .. }
            | Self::StateChanged(surface)
            | Self::Committed(surface)
            | Self::Rendered { surface, .. }
            | Self::Unrendered { surface, .. }
            | Self::OutputRefresh { surface, .. }
            | Self::ContentsLost(surface)
            | Self::WindowLost(surface)
            | Self::Closed(surface) => Some(surface),
            Self::Timing(_) => None,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
