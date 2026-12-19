// SPDX-License-Identifier: GPL-3.0-only
use super::{
    HOST_ANIMATION_SPEED, Host, Sent, configuration, create, display, displayed, first_surface,
    reports, second_surface, served, shown, timeline_host, window,
};
use crate::host::AospError;
use crate::tests::TestError;
use crate::tests::simulated::{AospHost, HostMessage, HostWindow, ScreenMessage};
use crate::tests::simulated::{DisplaySurface, SIDE};
use lavashell_actor::mailbox;
use lavashell_core::frame::{FrameDemand, FrameDueTimes, FrameTimer};
use lavashell_core::platform::ColorScheme;
use lavashell_core::surface::SurfaceId;
use lavashell_core::units::Density;
use lavashell_platform::{PlatformLinks, PlatformRequest, SurfaceRequest};
use lavashell_renderer_vulkan::SwapchainImageAccess;
use rustix::time::{ClockId, clock_gettime};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const START: Duration = Duration::from_secs(2);

fn encoder_due_times() -> Result<FrameDueTimes, TestError> {
    Ok(FrameDueTimes::new(Duration::from_millis(33), START)?)
}

fn created_app_timed(host: &mut Host) -> Result<mpsc::Receiver<FrameDemand>, TestError> {
    let (demanded, demands) = mpsc::channel();
    let app_timed = HostWindow::app_timed(
        window(&DisplaySurface::new(SIDE, SIDE)),
        encoder_due_times()?,
        move |demand| {
            let _ended_test_reads_nothing = demanded.send(demand);
        },
    );
    host.on_main_screen(ScreenMessage::SurfaceCreated(app_timed))?;
    Ok(demands)
}

fn demand(host: &mut Host, surface: SurfaceId, demand: FrameDemand) -> Result<(), AospError> {
    host.request(PlatformRequest::FrameDemand(surface, demand))
}

#[test]
fn the_due_times_of_an_app_timed_window_are_sent_to_the_runtime_once_it_shows_a_surface()
-> Result<(), TestError> {
    let due_times = encoder_due_times()?;
    let (host, screen, _timeline) = timeline_host(START)?;
    let app_timed = window(&DisplaySurface::new(SIDE, SIDE));
    screen.app_timed_surface_created(app_timed, due_times, |_| {});
    let sent = served(host, [PlatformRequest::Surface(create(first_surface()?))])?.sent;
    let timed_by_the_app = Sent::TimedBy(first_surface()?, FrameTimer::App(due_times));
    assert_eq!(sent.last(), Some(&timed_by_the_app));
    Ok(())
}

#[test]
fn a_frame_demand_for_the_open_surface_is_sent_to_the_app_that_times_its_window()
-> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    let demands = created_app_timed(&mut host)?;
    host.execute(create(first_surface()?))?;
    demand(&mut host, first_surface()?, FrameDemand::Idle)?;
    assert_eq!(demands.try_iter().collect::<Vec<_>>(), [FrameDemand::Idle]);
    Ok(())
}

#[test]
fn a_frame_demand_made_before_the_window_is_created_is_sent_to_the_app_once_it_is()
-> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    host.execute(create(first_surface()?))?;
    demand(&mut host, first_surface()?, FrameDemand::Idle)?;
    let demands = created_app_timed(&mut host)?;
    assert_eq!(demands.try_iter().collect::<Vec<_>>(), [FrameDemand::Idle]);
    Ok(())
}

#[test]
fn a_frame_demand_of_a_closed_surface_is_not_sent_to_a_window_created_later()
-> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    host.execute(create(first_surface()?))?;
    demand(&mut host, first_surface()?, FrameDemand::Idle)?;
    host.execute(SurfaceRequest::Destroy(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    host.execute(create(second_surface()?))?;
    let demands = created_app_timed(&mut host)?;
    assert_eq!(demands.try_iter().collect::<Vec<_>>(), []);
    Ok(())
}

#[test]
fn a_frame_demand_for_a_refused_surface_is_not_sent_to_the_app_that_times_its_window()
-> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    let demands = created_app_timed(&mut host)?;
    host.execute(create(first_surface()?))?;
    host.execute(create(second_surface()?))?;
    demand(&mut host, second_surface()?, FrameDemand::Wanted)?;
    demand(&mut host, first_surface()?, FrameDemand::Idle)?;
    assert_eq!(demands.try_iter().collect::<Vec<_>>(), [FrameDemand::Idle]);
    Ok(())
}

#[test]
fn a_frame_demand_for_a_surface_the_host_does_not_have_fails() -> Result<(), TestError> {
    let mut host = shown()?;
    assert!(matches!(
        demand(&mut host, second_surface()?, FrameDemand::Wanted),
        Err(AospError::UnknownSurface(unknown)) if unknown == second_surface()?
    ));
    Ok(())
}

#[test]
fn the_display_times_a_surface_again_when_a_display_timed_window_replaces_the_app_timed_one()
-> Result<(), TestError> {
    let mut host = displayed(display(Density::ONE))?;
    let _demands = created_app_timed(&mut host)?;
    host.execute(create(first_surface()?))?;
    let _returns_after_the_release = host.destroyed()?;
    host.execute(SurfaceRequest::DetachWindow(first_surface()?))?;
    host.execute(SurfaceRequest::Release(first_surface()?))?;
    host.created(window(&DisplaySurface::new(SIDE, SIDE)))?;
    let timed = (host.sent()?.into_iter())
        .filter(|sent| matches!(sent, Sent::TimedBy(..)))
        .collect::<Vec<_>>();
    let due_times = encoder_due_times()?;
    assert_eq!(
        timed,
        [
            Sent::TimedBy(first_surface()?, FrameTimer::App(due_times)),
            Sent::TimedBy(first_surface()?, FrameTimer::Display),
        ]
    );
    Ok(())
}

fn read_monotonic_clock() -> Result<Duration, TestError> {
    Ok(Duration::try_from(clock_gettime(ClockId::Monotonic))?)
}

#[test]
fn an_app_timed_surface_attaches_write_only_access_and_a_display_surface_uses_sampled_srgb()
-> Result<(), TestError> {
    let due_times = encoder_due_times()?;
    let (host, screen, timeline) = timeline_host(START)?;
    screen.app_timed_surface_created(window(&DisplaySurface::new(SIDE, SIDE)), due_times, drop);
    let app_timed_sent = served(host, [PlatformRequest::Surface(create(first_surface()?))])?.sent;
    drop(timeline);
    assert!(app_timed_sent.contains(&Sent::Attach(
        first_surface()?,
        SwapchainImageAccess::WriteOnly,
    )));

    let (host, screen) = AospHost::new(
        display(Density::ONE),
        configuration(ColorScheme::Light),
        HOST_ANIMATION_SPEED,
    );
    screen.surface_created(window(&DisplaySurface::new(SIDE, SIDE)));
    let display_sent = served(host, [PlatformRequest::Surface(create(first_surface()?))])?.sent;
    assert!(display_sent.contains(&Sent::Attach(
        first_surface()?,
        SwapchainImageAccess::SampledSrgb,
    )));
    Ok(())
}

#[test]
fn the_clock_of_a_display_host_reads_the_monotonic_clock_of_the_device() -> Result<(), TestError> {
    let before = read_monotonic_clock()?;
    let (host, _main) = AospHost::new(
        display(Density::ONE),
        configuration(ColorScheme::Light),
        HOST_ANIMATION_SPEED,
    );
    let in_run = host.serve(|link| {
        let in_run = link.start_clock()?.now();
        let (requests, received) = mailbox();
        drop(requests);
        let (reports, _sent, _kept) = reports();
        let served = link.serve(
            PlatformLinks {
                reports,
                requests: received,
            },
            None,
        );
        served.map(|()| in_run)
    })??;
    let after = read_monotonic_clock()?;
    assert!(before <= in_run && in_run <= after);
    Ok(())
}

#[test]
fn an_app_frames_host_uses_a_real_time_clock_from_its_epoch_and_does_not_follow_the_display()
-> Result<(), TestError> {
    let offset = Duration::from_secs(60);
    let now = Instant::now();
    let (epoch, floor) = now
        .checked_sub(offset)
        .map_or((now, Duration::ZERO), |past| (past, offset));
    let (host, main, frames) = AospHost::with_app_frames(
        display(Density::ONE),
        configuration(ColorScheme::Light),
        HOST_ANIMATION_SPEED,
        epoch,
    );
    let (before, first, between, second, after) = host.serve(|link| {
        assert!(link.display_frame_delivery().is_none());
        let clock = link.start_clock()?;
        let before = epoch.elapsed();
        let first = clock.now();
        let between = epoch.elapsed();
        let second = clock.now();
        let after = epoch.elapsed();
        let (requests, received) = mailbox();
        drop(requests);
        let (reports, sent, kept) = reports();
        let served = link.serve(
            PlatformLinks {
                reports,
                requests: received,
            },
            None,
        );
        drop((sent, kept));
        served.map(|()| (before, first, between, second, after))
    })??;
    drop((main, frames));
    assert!(floor <= first);
    assert!(before <= first && first <= between);
    assert!(between <= second && second <= after);
    Ok(())
}

#[test]
fn an_app_frame_message_makes_the_main_screen_surface_ready() -> Result<(), TestError> {
    let mut host = shown()?;
    host.handle(HostMessage::AppFrame)?;
    assert_eq!(host.sent()?, [Sent::DisplayReady(first_surface()?)]);
    Ok(())
}
