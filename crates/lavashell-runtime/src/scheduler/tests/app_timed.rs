// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_core::frame::{FrameDueTimes, FrameTimer};

fn frames_due(interval: u64, next_due: u64) -> TestResult<SchedulerInput> {
    let due_times = FrameDueTimes::new(ms(interval), ms(next_due))?;
    Ok(timed_by(FrameTimer::App(due_times))?)
}

fn display_timed() -> Result<SchedulerInput, IdsExhausted> {
    timed_by(FrameTimer::Display)
}

fn timed_by(timer: FrameTimer) -> Result<SchedulerInput, IdsExhausted> {
    Ok(SchedulerInput::Timing(TimingEvent::TimedBy {
        surface: window()?,
        timer,
    }))
}

fn drawn_at_10(redraw: RedrawPolicy) -> TestResult<(Script, FrameTime)> {
    let mut script = Script::opened_with(redraw)?;
    assert!(script.at(0, frames_due(10, 10)?).is_empty());
    assert!(script.at(10, wants(ViewState::Changed, None)?).is_empty());
    let first = script.drawn_at(10, display_ready()?)?;
    Ok((script, first))
}

fn idle_after_a_frame_at_10(redraw: RedrawPolicy) -> TestResult<Script> {
    let (mut script, first) = drawn_at_10(redraw)?;
    assert!(script.at(10, wants(ViewState::Unchanged, None)?).is_empty());
    assert!(script.at(11, shown(first, ms(1))?).is_empty());
    assert_eq!(
        script.demands,
        [FrameDemand::Idle, FrameDemand::Wanted, FrameDemand::Idle]
    );
    Ok(script)
}

fn on_change() -> RedrawPolicy {
    RedrawPolicy {
        display_timed: Redraw::OnChange,
        app_timed: Redraw::OnChange,
    }
}

#[test]
fn an_app_timed_surface_draws_an_unchanged_view_only_after_a_change_despite_frame_observers()
-> TestResult {
    let mut script = idle_after_a_frame_at_10(RedrawPolicy {
        display_timed: Redraw::Continuous,
        app_timed: Redraw::OnChange,
    })?;
    assert!(script.at(20, display_ready()?).is_empty());
    assert!(script.at(30, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(30, display_ready()?)?;
    assert_eq!(second.presentation, ms(30));
    Ok(())
}

#[test]
fn an_app_timed_surface_draws_at_most_once_per_interval_and_presents_only_at_due_times()
-> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    assert!(script.at(0, frames_due(10, 100)?).is_empty());
    assert!(script.at(95, wants(ViewState::Changed, None)?).is_empty());
    let first = script.drawn_at(100, display_ready()?)?;
    assert_eq!(first.presentation, ms(100));
    assert_eq!(first.refresh, Some(ms(10)));
    assert!(script.at(100, wants(ViewState::Changed, None)?).is_empty());
    assert!(script.at(103, shown(first, ms(3))?).is_empty());
    assert!(script.at(105, display_ready()?).is_empty());
    let second = script.compose_at(112, display_ready()?)?;
    assert_eq!(second.presentation, ms(110));
    Ok(())
}

#[test]
fn an_app_timed_surface_is_idle_once_it_has_nothing_to_draw_and_wanted_after_a_change() -> TestResult
{
    let mut script = idle_after_a_frame_at_10(on_change())?;
    assert!(script.at(15, wants(ViewState::Changed, None)?).is_empty());
    assert_eq!(
        script.demands,
        [
            FrameDemand::Idle,
            FrameDemand::Wanted,
            FrameDemand::Idle,
            FrameDemand::Wanted
        ]
    );
    Ok(())
}

#[test]
fn an_idle_app_timed_surface_starts_its_next_frame_at_the_next_display_ready() -> TestResult {
    let mut script = idle_after_a_frame_at_10(on_change())?;
    assert!(script.at(20, display_ready()?).is_empty());
    assert!(script.at(20, wants(ViewState::Changed, None)?).is_empty());
    let second = script.compose_at(50, display_ready()?)?;
    assert_eq!(second.presentation, ms(50));
    Ok(())
}

#[test]
fn an_app_timed_surface_stays_wanted_while_the_scene_moves() -> TestResult {
    let (mut script, first) = drawn_at_10(on_change())?;
    assert!(script.at(10, published(Some(ms(40)))?).is_empty());
    assert!(script.at(10, wants(ViewState::Unchanged, None)?).is_empty());
    assert!(script.at(11, shown(first, ms(1))?).is_empty());
    assert_eq!(script.demands.last(), Some(&FrameDemand::Wanted));
    Ok(())
}

#[test]
fn an_app_timed_surface_stays_wanted_until_the_deadline_of_its_view() -> TestResult {
    let (mut script, first) = drawn_at_10(on_change())?;
    assert!(
        script
            .at(10, wants(ViewState::Unchanged, Some(ms(40)))?)
            .is_empty()
    );
    assert!(script.at(11, shown(first, ms(1))?).is_empty());
    assert_eq!(script.demands.last(), Some(&FrameDemand::Wanted));
    Ok(())
}

#[test]
fn an_app_timed_surface_stays_wanted_and_ready_when_its_view_deadline_arrives() -> TestResult {
    let (mut script, first) = drawn_at_10(on_change())?;
    assert!(
        script
            .at(10, wants(ViewState::Unchanged, Some(ms(40)))?)
            .is_empty()
    );
    assert!(script.at(11, shown(first, ms(1))?).is_empty());
    let announced = script.demands.len();
    assert!(script.at(40, display_ready()?).is_empty());
    assert_eq!(script.demands.len(), announced);
    assert_eq!(script.demands.last(), Some(&FrameDemand::Wanted));
    let second = script.compose_at(40, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.presentation, ms(40));
    Ok(())
}

#[test]
fn an_app_timed_surface_becomes_idle_when_its_view_reports_unchanged_at_a_past_deadline()
-> TestResult {
    let (mut script, first) = drawn_at_10(on_change())?;
    assert!(
        script
            .at(10, wants(ViewState::Unchanged, Some(ms(40)))?)
            .is_empty()
    );
    assert!(script.at(11, shown(first, ms(1))?).is_empty());
    assert_eq!(script.demands.last(), Some(&FrameDemand::Wanted));
    assert!(script.at(40, display_ready()?).is_empty());
    assert_eq!(script.demands.last(), Some(&FrameDemand::Wanted));
    assert!(
        script
            .at(40, wants(ViewState::Unchanged, Some(ms(40)))?)
            .is_empty()
    );
    assert_eq!(script.demands.last(), Some(&FrameDemand::Idle));
    assert!(
        script
            .at(50, wants(ViewState::Unchanged, Some(ms(40)))?)
            .is_empty()
    );
    assert_eq!(script.demands.last(), Some(&FrameDemand::Idle));
    Ok(())
}

#[test]
fn an_app_timed_surface_is_idle_without_a_window_and_wanted_once_it_draws() -> TestResult {
    let (mut script, _first) = drawn_at_10(on_change())?;
    assert!(
        script
            .at(11, SchedulerInput::WindowLost(script.window))
            .is_empty()
    );
    let _second = script.compose_at(20, wants(ViewState::Changed, None)?)?;
    assert_eq!(
        script.demands,
        [
            FrameDemand::Idle,
            FrameDemand::Wanted,
            FrameDemand::Idle,
            FrameDemand::Wanted
        ]
    );
    Ok(())
}

#[test]
fn a_surface_that_follows_the_display_again_draws_at_the_refresh_reported_while_the_app_timed_it()
-> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    assert!(script.at(0, frames_due(10, 100)?).is_empty());
    assert!(script.at(0, output_refresh(Some(ms(7)))?).is_empty());
    assert!(script.at(0, display_timed()?).is_empty());
    assert!(script.at(5, wants(ViewState::Changed, None)?).is_empty());
    let first = script.drawn_at(6, display_ready()?)?;
    assert_eq!(first.refresh, Some(ms(7)));
    assert!(script.at(7, shown(first, ms(1))?).is_empty());
    assert!(script.at(7, wants(ViewState::Unchanged, None)?).is_empty());
    assert_eq!(script.demands, [FrameDemand::Idle]);
    Ok(())
}

#[test]
fn a_surface_the_display_times_does_not_report_a_frame_demand() -> TestResult {
    let mut script = Script::opened(Redraw::OnChange)?;
    let first = script.drawn_at(0, wants(ViewState::Changed, None)?)?;
    assert!(script.at(1, shown(first, ms(1))?).is_empty());
    assert!(script.at(1, wants(ViewState::Unchanged, None)?).is_empty());
    assert_eq!(script.demands, []);
    Ok(())
}

#[test]
fn a_pending_app_timed_frame_stays_wanted_and_draws_again_at_the_next_due_time() -> TestResult {
    let (mut script, first) = drawn_at_10(on_change())?;
    assert_eq!(script.demands.last(), Some(&FrameDemand::Wanted));
    let announced = script.demands.len();
    assert!(script.at(10, wants(ViewState::Unchanged, None)?).is_empty());
    let pending = rendered(first, FrameOutcome::Pending, ms(1))?;
    assert!(script.at(11, pending).is_empty());
    assert_eq!(script.next_wake_at(11), Some(ms(20)));
    assert!(script.at(15, wants(ViewState::Unchanged, None)?).is_empty());
    let again = script.render_at(20, wants(ViewState::Unchanged, None)?)?;
    assert_eq!(again.presentation, ms(20));
    assert_eq!(script.demands.len(), announced);
    assert!(script.at(21, shown(again, ms(1))?).is_empty());
    assert_eq!(script.demands.last(), Some(&FrameDemand::Idle));
    Ok(())
}

#[test]
fn an_early_display_ready_on_an_app_timed_surface_wakes_at_the_next_due_time() -> TestResult {
    let (mut script, first) = drawn_at_10(on_change())?;
    assert!(script.at(10, wants(ViewState::Changed, None)?).is_empty());
    assert!(script.at(13, shown(first, ms(3))?).is_empty());
    assert_eq!(script.next_wake_at(13), None);
    assert!(script.at(15, display_ready()?).is_empty());
    assert_eq!(script.next_wake_at(15), Some(ms(20)));
    assert_eq!(script.wakes.last(), Some(&Some(ms(20))));
    let second = script.compose_at(20, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.presentation, ms(20));
    Ok(())
}

#[test]
fn an_app_timed_surface_waiting_for_display_ready_does_not_wake_at_the_next_due_time() -> TestResult
{
    let mut script = idle_after_a_frame_at_10(on_change())?;
    assert_eq!(script.next_wake_at(11), None);
    assert!(script.at(12, wants(ViewState::Changed, None)?).is_empty());
    assert_eq!(script.next_wake_at(12), None);
    assert_eq!(script.demands.last(), Some(&FrameDemand::Wanted));
    assert!(script.at(15, display_ready()?).is_empty());
    assert_eq!(script.next_wake_at(15), Some(ms(20)));
    Ok(())
}

#[test]
fn an_early_display_ready_while_drawing_an_app_timed_surface_wakes_at_the_next_due_time()
-> TestResult {
    let (mut script, first) = drawn_at_10(on_change())?;
    assert_eq!(first.presentation, ms(10));
    assert!(script.at(11, wants(ViewState::Changed, None)?).is_empty());
    assert_eq!(script.next_wake_at(11), None);
    assert!(script.at(15, display_ready()?).is_empty());
    assert_eq!(script.next_wake_at(15), Some(ms(20)));
    let second = script.compose_at(20, wants(ViewState::Changed, None)?)?;
    assert_eq!(second.presentation, ms(20));
    Ok(())
}

#[test]
fn an_early_display_ready_for_an_unchanged_app_timed_surface_stays_idle_without_a_wake()
-> TestResult {
    let mut script = idle_after_a_frame_at_10(on_change())?;
    assert!(script.at(15, display_ready()?).is_empty());
    assert_eq!(script.next_wake_at(15), None);
    assert_eq!(script.demands.last(), Some(&FrameDemand::Idle));
    Ok(())
}
