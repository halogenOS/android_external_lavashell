// SPDX-License-Identifier: GPL-3.0-only

use display_timing::DisplayCadence;
use std::time::Duration;

mod app_timing;
mod display_timing;
mod grid;
mod metrics;
mod report;

pub use app_timing::{FrameDemand, FrameDueTimes, FrameIntervalIsZero};
pub use grid::FrameGrid;
pub use lavashell_thread_cpu_clock::{ThreadCpuClockError, ThreadCpuStamp};
pub use metrics::{FrameMetrics, PresentationTracker, PresentedFrame};
pub use report::{FrameStage, GpuFrameTime, PresentationFlag, PresentationFlags, RenderStats};

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTime {
    pub now: Duration,
    pub presentation: Duration,
    pub delta: Duration,
    pub refresh: Option<Duration>,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameTimer {
    #[default]
    Display,
    App(FrameDueTimes),
}

#[derive(Debug, Default)]
pub struct FrameClock {
    display: DisplayCadence,
    timer: FrameTimer,
    last_sample: Option<Duration>,
    sequence: u64,
}

impl FrameClock {
    pub fn set_output_refresh(&mut self, interval: Option<Duration>) {
        self.display.set_output_refresh(interval);
    }

    pub fn record_presentation(&mut self, time: Duration, refresh: Option<Duration>) {
        self.display.record_presentation(time, refresh);
    }

    pub fn set_render_cost(&mut self, cost: Duration) {
        self.display.set_render_cost(cost);
    }

    pub fn set_presentation_delay(&mut self, delay: Duration) {
        self.display.set_presentation_delay(delay);
    }

    pub fn set_timer(&mut self, timer: FrameTimer) {
        self.timer = timer;
    }

    #[must_use]
    pub fn timer(&self) -> FrameTimer {
        self.timer
    }

    #[must_use]
    pub fn is_due(&self, now: Duration) -> bool {
        match self.timer {
            FrameTimer::Display => true,
            FrameTimer::App(due_times) => due_times.may_start(now, self.last_sample),
        }
    }

    #[must_use]
    pub fn next_due(&self) -> Option<Duration> {
        match self.timer {
            FrameTimer::Display => None,
            FrameTimer::App(due_times) => Some(due_times.next_unused_due(self.last_sample)),
        }
    }

    pub fn sample(&mut self, now: Duration) -> FrameTime {
        let target = self.predict(now);
        let delta = (self.last_sample).map_or(Duration::ZERO, |last| target.saturating_sub(last));
        self.last_sample = Some(target);
        self.sequence += 1;
        FrameTime {
            now,
            presentation: target,
            delta,
            refresh: self.refresh(),
            sequence: self.sequence,
        }
    }

    #[must_use]
    pub fn predict(&self, now: Duration) -> Duration {
        let target = match self.timer {
            FrameTimer::Display => self.display.predict(now),
            FrameTimer::App(due_times) => due_times.predict(now),
        };
        (self.last_sample).map_or(target, |last| target.max(last))
    }

    #[must_use]
    pub fn start_for(&self, presentation: Duration) -> Duration {
        if (self.last_sample).is_some_and(|last| last >= presentation) {
            return Duration::ZERO;
        }
        match self.timer {
            FrameTimer::Display => self.display.start_for(presentation),
            FrameTimer::App(due_times) => due_times.start_for(presentation, self.last_sample),
        }
    }

    fn refresh(&self) -> Option<Duration> {
        match self.timer {
            FrameTimer::Display => self.display.refresh(),
            FrameTimer::App(due_times) => Some(due_times.interval()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_that_follows_the_display_again_uses_the_refresh_reported_while_the_app_timed_it()
    -> Result<(), FrameIntervalIsZero> {
        let mut clock = FrameClock::default();
        let due_times = FrameDueTimes::new(Duration::from_millis(33), Duration::from_millis(100))?;
        clock.set_timer(FrameTimer::App(due_times));
        clock.set_output_refresh(Some(Duration::from_millis(10)));
        assert_eq!(clock.timer(), FrameTimer::App(due_times));
        assert_eq!(clock.next_due(), Some(Duration::from_millis(100)));
        clock.set_timer(FrameTimer::Display);
        assert_eq!(clock.timer(), FrameTimer::Display);
        assert_eq!(clock.next_due(), None);
        assert!(clock.is_due(Duration::from_millis(5)));
        assert_eq!(
            clock.sample(Duration::from_millis(5)).refresh,
            Some(Duration::from_millis(10))
        );
        Ok(())
    }

    #[test]
    fn a_clock_that_follows_the_display_again_predicts_from_the_presentations_recorded_before()
    -> Result<(), FrameIntervalIsZero> {
        let mut clock = FrameClock::default();
        clock.record_presentation(Duration::from_millis(100), Some(Duration::from_millis(10)));
        let predicted = clock.predict(Duration::from_millis(101));
        clock.set_timer(FrameTimer::App(FrameDueTimes::new(
            Duration::from_millis(33),
            Duration::from_millis(500),
        )?));
        clock.set_timer(FrameTimer::Display);
        assert_eq!(clock.predict(Duration::from_millis(101)), predicted);
        Ok(())
    }

    #[test]
    fn fixed_refresh_samples_regular_deadlines_despite_callback_jitter() {
        let mut clock = FrameClock::default();
        let period = Duration::from_nanos(8_333_333);
        for i in 1..500 {
            let phase = period * i;
            clock.record_presentation(phase, Some(period));
            let jitter = Duration::from_micros(if i % 2 == 0 { 100 } else { 1100 });
            let frame = clock.sample(phase + jitter);
            assert_eq!(frame.presentation, phase + period);
            if i > 1 {
                assert_eq!(frame.delta, period);
            }
        }
    }

    #[test]
    fn the_first_frame_of_a_clock_that_counts_from_long_before_it_moves_no_time() {
        let uptime = Duration::from_secs(36_000);
        let period = Duration::from_millis(10);
        let callback = Duration::from_millis(1);
        let mut clock = FrameClock::default();
        clock.record_presentation(uptime, Some(period));
        let first = clock.sample(uptime + callback);
        assert_eq!(first.presentation, uptime + period);
        assert_eq!(first.delta, Duration::ZERO);
        let second = clock.sample(uptime + period + callback);
        assert_eq!(second.presentation, uptime + period * 2);
        assert_eq!(second.delta, period);
    }

    #[test]
    fn fixed_refresh_targets_the_first_refresh_after_the_render_cost() {
        let mut clock = FrameClock::default();
        let period = Duration::from_millis(10);
        clock.record_presentation(Duration::from_millis(100), Some(period));
        clock.set_render_cost(Duration::from_millis(4));
        assert_eq!(
            clock.predict(Duration::from_millis(101)),
            Duration::from_millis(110)
        );
        assert_eq!(
            clock.predict(Duration::from_millis(107)),
            Duration::from_millis(120)
        );
        clock.set_render_cost(Duration::from_millis(23));
        assert_eq!(
            clock.predict(Duration::from_millis(101)),
            Duration::from_millis(130)
        );
    }

    #[test]
    fn fixed_refresh_starts_a_frame_for_a_presentation_at_the_first_start_that_reaches_it() {
        let mut clock = FrameClock::default();
        clock.record_presentation(Duration::from_millis(16), Some(Duration::from_millis(10)));
        clock.set_render_cost(Duration::from_millis(1));
        let start = clock.start_for(Duration::from_millis(150));
        assert_eq!(start, Duration::from_millis(145));
        assert_eq!(clock.predict(start), Duration::from_millis(156));
        assert_eq!(
            clock.predict(start.saturating_sub(Duration::from_nanos(1))),
            Duration::from_millis(146)
        );
        assert_eq!(clock.start_for(Duration::from_millis(26)), Duration::ZERO);
    }

    #[test]
    fn variable_refresh_targets_the_last_measured_delay() {
        let mut clock = FrameClock::default();
        clock.record_presentation(Duration::from_millis(50), None);
        clock.set_presentation_delay(Duration::from_millis(9));
        clock.set_presentation_delay(Duration::from_millis(14));
        let frame = clock.sample(Duration::from_millis(61));
        assert_eq!(frame.presentation, Duration::from_millis(75));
        assert_eq!(frame.refresh, None);
    }

    #[test]
    fn fixed_refresh_without_a_presentation_targets_the_last_measured_delay() {
        let mut clock = FrameClock::default();
        clock.set_output_refresh(Some(Duration::from_millis(10)));
        clock.set_presentation_delay(Duration::from_millis(12));
        let frame = clock.sample(Duration::from_millis(3));
        assert_eq!(frame.presentation, Duration::from_millis(15));
        assert_eq!(frame.refresh, Some(Duration::from_millis(10)));
    }

    #[test]
    fn the_refresh_reported_with_a_presentation_replaces_the_previous_one() {
        let mut clock = FrameClock::default();
        let period = Duration::from_nanos(6_944_444);
        clock.record_presentation(Duration::from_millis(8), None);
        clock.record_presentation(Duration::from_millis(60), Some(period));
        assert_eq!(
            clock.sample(Duration::from_millis(61)).refresh,
            Some(period)
        );
        clock.record_presentation(Duration::from_millis(70), Some(Duration::ZERO));
        assert_eq!(clock.sample(Duration::from_millis(71)).refresh, None);
    }

    #[test]
    fn a_prediction_is_the_presentation_of_the_next_sample_and_changes_nothing() {
        let mut clock = FrameClock::default();
        let period = Duration::from_nanos(8_333_333);
        clock.record_presentation(period, Some(period));
        let now = period + Duration::from_millis(1);
        let predicted = clock.predict(now);
        assert_eq!(clock.predict(now), predicted);
        let frame = clock.sample(now);
        assert_eq!(frame.presentation, predicted);
        assert_eq!(frame.sequence, 1);
    }

    #[test]
    fn old_feedback_and_backwards_predictions_never_reverse_time() {
        let mut clock = FrameClock::default();
        assert_eq!(
            clock.sample(Duration::from_secs(1)).presentation,
            Duration::from_secs(1)
        );
        clock.record_presentation(Duration::from_millis(100), None);
        clock.record_presentation(Duration::from_millis(80), Some(Duration::from_millis(10)));
        assert_eq!(clock.sample(Duration::from_millis(500)).refresh, None);
        assert_eq!(
            clock.sample(Duration::from_millis(500)).presentation,
            Duration::from_secs(1)
        );
    }

    fn app_timed(interval: u64, next_due: u64) -> Result<FrameClock, FrameIntervalIsZero> {
        let mut clock = FrameClock::default();
        clock.set_output_refresh(Some(Duration::from_millis(16)));
        clock.set_timer(FrameTimer::App(FrameDueTimes::new(
            Duration::from_millis(interval),
            Duration::from_millis(next_due),
        )?));
        Ok(clock)
    }

    #[test]
    fn an_app_timed_frame_presents_at_the_last_due_time_and_uses_the_interval_set_by_the_app()
    -> Result<(), FrameIntervalIsZero> {
        let mut clock = app_timed(10, 100)?;
        let frame = clock.sample(Duration::from_millis(124));
        assert_eq!(frame.presentation, Duration::from_millis(120));
        assert_eq!(frame.refresh, Some(Duration::from_millis(10)));
        Ok(())
    }

    #[test]
    fn an_app_timed_clock_is_due_once_per_interval_from_the_first_due_time()
    -> Result<(), FrameIntervalIsZero> {
        let mut clock = app_timed(10, 100)?;
        assert_eq!(clock.next_due(), Some(Duration::from_millis(100)));
        assert!(!clock.is_due(Duration::from_millis(99)));
        assert!(clock.is_due(Duration::from_millis(100)));
        let _first_frame_is_not_checked = clock.sample(Duration::from_millis(103));
        assert_eq!(clock.next_due(), Some(Duration::from_millis(110)));
        assert!(!clock.is_due(Duration::from_millis(109)));
        assert!(clock.is_due(Duration::from_millis(110)));
        Ok(())
    }

    #[test]
    fn an_app_timed_frame_for_a_presentation_starts_at_the_first_due_time_not_before_it()
    -> Result<(), FrameIntervalIsZero> {
        let mut clock = app_timed(10, 100)?;
        assert_eq!(
            clock.start_for(Duration::from_millis(125)),
            Duration::from_millis(130)
        );
        let _first_frame_is_not_checked = clock.sample(Duration::from_millis(100));
        assert_eq!(
            clock.start_for(Duration::from_millis(101)),
            Duration::from_millis(110)
        );
        assert_eq!(
            clock.predict(Duration::from_millis(105)),
            Duration::from_millis(100)
        );
        Ok(())
    }

    #[test]
    fn a_clock_timed_again_waits_for_the_new_due_time_after_its_last_frame()
    -> Result<(), FrameIntervalIsZero> {
        let mut clock = app_timed(10, 100)?;
        let _first_frame_is_not_checked = clock.sample(Duration::from_millis(100));
        clock.set_timer(FrameTimer::App(FrameDueTimes::new(
            Duration::from_millis(10),
            Duration::from_millis(150),
        )?));
        assert!(!clock.is_due(Duration::from_millis(149)));
        assert!(clock.is_due(Duration::from_millis(150)));
        let frame = clock.sample(Duration::from_millis(150));
        assert_eq!(frame.presentation, Duration::from_millis(150));
        Ok(())
    }

    #[test]
    fn frames_cannot_be_timed_without_an_interval() {
        assert_eq!(
            FrameDueTimes::new(Duration::ZERO, Duration::from_millis(100)),
            Err(FrameIntervalIsZero)
        );
    }
}
