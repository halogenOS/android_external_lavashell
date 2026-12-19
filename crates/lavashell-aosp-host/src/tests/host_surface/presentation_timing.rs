// SPDX-License-Identifier: GPL-3.0-only
use super::{HOST_ANIMATION_SPEED, configuration, display, host_with, reports};
use crate::host::{RunEnded, run_on_streams};
use crate::presentation_timing::PresentationTiming;
use crate::tests::TestError;
use crate::tests::simulated::AospHost;
use crate::tests::stream_tests::run_stream_tasks;
use lavashell_actor::{Closed, Outlet, mailbox};
use lavashell_core::platform::ColorScheme;
use lavashell_core::units::Density;
use lavashell_platform::PlatformLinks;
use std::panic;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

struct Asked {
    during_the_run: Result<PresentationTiming, RunEnded>,
    after_the_run: Result<PresentationTiming, RunEnded>,
}

fn timeline_timed() -> Result<AospHost, TestError> {
    let (host, _main) = host_with(configuration(ColorScheme::Light))?;
    Ok(host)
}

fn display_timed() -> AospHost {
    let (host, _main) = AospHost::new(
        display(Density::ONE),
        configuration(ColorScheme::Light),
        HOST_ANIMATION_SPEED,
    );
    host
}

fn app_frames_timed() -> AospHost {
    let (host, main, frames) = AospHost::with_app_frames(
        display(Density::ONE),
        configuration(ColorScheme::Light),
        HOST_ANIMATION_SPEED,
        Instant::now(),
    );
    drop((main, frames));
    host
}

fn asked_during_and_after_a_run(host: &AospHost, display_timing: bool) -> Result<Asked, TestError> {
    let (tasks, queued) = mpsc::channel();
    let streams = thread::spawn(move || run_stream_tasks(display_timing, queued));
    let (mut reports, _sent, _kept) = reports();
    reports.streams =
        Outlet::new(move |task| (tasks.send(task)).map_err(|mpsc::SendError(_unrun_task)| Closed));
    let (requests, received) = mailbox();
    let served = host.clone();
    let run = thread::spawn(move || {
        served.serve(|link| {
            link.serve(
                PlatformLinks {
                    reports,
                    requests: received,
                },
                None,
            )
        })
    });
    let during_the_run = host.presentation_timing();
    drop(requests);
    joined(run)??;
    let after_the_run = host.presentation_timing();
    joined(streams)?;
    Ok(Asked {
        during_the_run,
        after_the_run,
    })
}

fn joined<T>(thread: JoinHandle<T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panicked| panic::resume_unwind(panicked))
}

#[test]
fn the_host_tells_during_its_run_that_the_device_presents_at_frame_times() -> Result<(), TestError>
{
    let asked = asked_during_and_after_a_run(&timeline_timed()?, true)?;
    assert_eq!(asked.during_the_run, Ok(PresentationTiming::AtFrameTimes));
    Ok(())
}

#[test]
fn the_host_tells_during_its_run_that_the_device_presents_as_soon_as_frames_are_ready()
-> Result<(), TestError> {
    let asked = asked_during_and_after_a_run(&timeline_timed()?, false)?;
    assert_eq!(asked.during_the_run, Ok(PresentationTiming::AsSoonAsReady));
    Ok(())
}

#[test]
fn the_host_tells_that_its_run_ended_once_the_run_is_over() -> Result<(), TestError> {
    let asked = asked_during_and_after_a_run(&timeline_timed()?, true)?;
    assert_eq!(asked.after_the_run, Err(RunEnded));
    Ok(())
}

#[test]
fn a_host_presenting_at_display_frames_ignores_the_display_timing_of_the_device()
-> Result<(), TestError> {
    let asked = asked_during_and_after_a_run(&display_timed(), true)?;
    assert_eq!(asked.during_the_run, Ok(PresentationTiming::AsSoonAsReady));
    assert_eq!(asked.after_the_run, Err(RunEnded));
    Ok(())
}

#[test]
fn a_host_with_app_frames_presents_at_frame_times_when_the_device_supports_display_timing()
-> Result<(), TestError> {
    let asked = asked_during_and_after_a_run(&app_frames_timed(), true)?;
    assert_eq!(asked.during_the_run, Ok(PresentationTiming::AtFrameTimes));
    assert_eq!(asked.after_the_run, Err(RunEnded));
    Ok(())
}

#[test]
fn run_on_streams_reports_run_ended_before_the_serve_closure_returns() -> Result<(), TestError> {
    let host = timeline_timed()?;
    let (tasks, queued) = mpsc::channel();
    let streams = thread::spawn(move || run_stream_tasks(true, queued));
    let (mut reports, _sent, _kept) = reports();
    reports.streams =
        Outlet::new(move |task| (tasks.send(task)).map_err(|mpsc::SendError(_unrun_task)| Closed));
    let (requests, received) = mailbox();
    let served = host.clone();
    let (link_ended, await_link_end) = mpsc::sync_channel(1);
    let (release_serve, await_release) = mpsc::sync_channel(1);
    let run = thread::spawn(move || {
        served.serve(|link| {
            let result = link.serve(
                PlatformLinks {
                    reports,
                    requests: received,
                },
                None,
            );
            assert_eq!(link_ended.send(()), Ok(()));
            assert_eq!(await_release.recv(), Ok(()));
            result
        })
    });
    assert_eq!(
        host.presentation_timing(),
        Ok(PresentationTiming::AtFrameTimes)
    );
    drop(requests);
    assert_eq!(await_link_end.recv(), Ok(()));
    let during_awaiting_run_end = run_on_streams(&host, |streams, _painter| {
        streams.supports_presentation_time()
    });
    assert_eq!(release_serve.send(()), Ok(()));
    joined(run)??;
    joined(streams)?;
    assert_eq!(during_awaiting_run_end, Err(RunEnded));
    Ok(())
}
