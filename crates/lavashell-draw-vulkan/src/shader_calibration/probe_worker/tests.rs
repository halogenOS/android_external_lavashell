// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::VulkanDrawError;
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_actor::{Receiver, mailbox};
use lavashell_draw_shaders::MenuGroup;
use lavashell_test_vulkan::PooledTestDevice;
use std::sync::mpsc;

#[derive(Debug, thiserror::Error)]
enum CalibrationTestFailure {
    #[error(transparent)]
    Device(#[from] DeviceTestFailure),
    #[error(transparent)]
    Backend(#[from] VulkanDrawError),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Probe(#[from] ProbeFailure),
    #[error("the progress channel closed before a fence signaled")]
    ProgressClosed(#[from] mpsc::RecvError),
    #[error("the probe sibling device was lost before the fence signaled")]
    DeviceLost,
    #[error("the worker started without a probe session")]
    NoSession,
    #[error("the warm-up ended before the probing measured anything")]
    WarmUpEnded,
    #[error("calibration finished without replying with a cost table")]
    NoCalibrationReply,
    #[error("the probe worker stopped without replying")]
    NoStoppedReply,
}

fn started_worker() -> Result<
    (
        PooledTestDevice,
        ProbeWorker,
        Receiver<ProbeReply>,
        mpsc::Receiver<GpuProgress>,
    ),
    CalibrationTestFailure,
> {
    let mut device = open_test_device()?;
    let cache_bytes = device.seed_pipeline_cache()?.bytes()?;
    let (replies_to, replies) = mailbox();
    let (progress_tx, progress_rx) = mpsc::channel();
    let progress = Outlet::new(move |update: GpuProgress| {
        if progress_tx.send(update).is_err() {
            return Err(Closed);
        }
        Ok(())
    });
    let worker = ProbeWorker::start(Arc::clone(&device), cache_bytes, replies_to, Some(progress));
    Ok((device, worker, replies, progress_rx))
}

fn no_reply_arrived(replies: &Receiver<ProbeReply>) -> bool {
    (replies.take_arrived()).is_ok_and(|arrived| arrived.is_empty())
}

fn draw_and_finish(
    session: &mut ProbeSession,
    backend: &mut VulkanDrawBackend,
    queue: &mut DeviceQueue,
    progress_rx: &mpsc::Receiver<GpuProgress>,
    frame: ProbeFrame,
) -> Result<FrameTiming, CalibrationTestFailure> {
    let awaiting = session.submit_frame(backend, queue, frame)?;
    let signaled_at = loop {
        match progress_rx.recv()? {
            GpuProgress::Advanced => match queue.watched_status(awaiting.submission) {
                WatchedStatus::Completed(at) => break at,
                WatchedStatus::Pending => {}
                WatchedStatus::Failed => return Err(CalibrationTestFailure::DeviceLost),
            },
            GpuProgress::Lost => return Err(CalibrationTestFailure::DeviceLost),
        }
    };
    Ok(session.finish_frame(backend, queue, &awaiting, signaled_at)?)
}

#[test]
fn every_clear_and_warm_up_frame_draws_on_a_device_and_retains_one_plan_per_scene()
-> Result<(), CalibrationTestFailure> {
    let (device, mut worker, replies, progress_rx) = started_worker()?;
    assert!(matches!(
        worker.session,
        ProbeSessionState::Unstarted { .. }
    ));
    worker.ensure_session()?;
    let ProbeSessionState::Active(opened) = &mut worker.session else {
        return Err(CalibrationTestFailure::NoSession);
    };
    let min_ticks = Probing::clock_floor_ticks().map_err(ProbeFailure::from)?;
    let clock = opened.backend.resources.device.timestamp_clock()?;
    assert!(clock.duration_of_ticks(min_ticks)? > Duration::ZERO);
    let OpenedProbe {
        session,
        backend,
        queue,
        ..
    } = opened.as_mut();
    let mut clear_frames = 0_usize;
    while session
        .probing
        .next_frame()
        .is_some_and(|frame| frame.scene() == ProbeScene::Clear)
    {
        let frame = (session.probing.next_frame()).ok_or(CalibrationTestFailure::WarmUpEnded)?;
        let timing = draw_and_finish(session, backend, queue, &progress_rx, frame)?;
        assert!(timing.wall.is_some());
        let recorded = session.probing.record(FrameTiming {
            gpu: Duration::from_micros(10),
            wall: timing.wall,
        })?;
        assert!(recorded.is_none());
        clear_frames += 1;
    }
    assert_eq!(clear_frames, 3);

    let mut warm_up_frames = 0_usize;
    while session.probing.next_frame().is_some_and(|frame| {
        frame.scene() != ProbeScene::Clear && frame.size() == ProbeSize::initial_for(frame.scene())
    }) {
        let frame = (session.probing.next_frame()).ok_or(CalibrationTestFailure::WarmUpEnded)?;
        let timing = draw_and_finish(session, backend, queue, &progress_rx, frame)?;
        assert!(timing.gpu > Duration::ZERO);
        let recorded = session.probing.record(FrameTiming {
            gpu: Duration::from_micros(10),
            wall: timing.wall,
        })?;
        assert!(recorded.is_none());
        warm_up_frames += 1;
    }
    let unique_drawing: usize = MenuGroup::ALL
        .into_iter()
        .map(|group| {
            MenuGroup::ALL
                .into_iter()
                .filter(|class| group.group().serves(class.group().features()))
                .count()
        })
        .sum();
    let unique_switching = (MenuGroup::ALL.len() - 1) * 2;
    assert_eq!(warm_up_frames, (unique_drawing + unique_switching) * 2);

    let grown_frame = (session.probing.next_frame()).ok_or(CalibrationTestFailure::WarmUpEnded)?;
    assert_ne!(
        grown_frame.size(),
        ProbeSize::initial_for(grown_frame.scene())
    );
    assert!(
        draw_and_finish(session, backend, queue, &progress_rx, grown_frame)?.gpu > Duration::ZERO
    );
    let distinct_scenes = 1 + MenuGroup::ALL.len() + (MenuGroup::ALL.len() - 1);
    assert_eq!(session.plans.len(), distinct_scenes);
    assert!(no_reply_arrived(&replies));
    drop((worker, replies, progress_rx));
    drop(device);
    Ok(())
}

#[test]
fn real_device_calibration_completes_and_prices_every_served_class()
-> Result<(), CalibrationTestFailure> {
    let (device, mut worker, replies, progress_rx) = started_worker()?;
    let mut ticks = 0_usize;
    loop {
        let flow = worker.handle(ProbeRequest::Tick { gpu_headroom: None })?;
        ticks += 1;
        if flow == Flow::Stop {
            break;
        }
        assert!(no_reply_arrived(&replies));
        let mut stopped = false;
        while let ProbeSessionState::Active(opened) = &worker.session
            && matches!(opened.run_state, ProbeRunState::AwaitingFrame(_))
        {
            let update = progress_rx.recv()?;
            if worker.handle(ProbeRequest::GpuProgress(update))? == Flow::Stop {
                stopped = true;
                break;
            }
        }
        if stopped {
            break;
        }
    }
    assert!(ticks > 1);
    assert!(matches!(worker.session, ProbeSessionState::Finished));
    let Ok(arrived) = replies.take_arrived() else {
        return Err(CalibrationTestFailure::NoCalibrationReply);
    };
    let Some(ProbeReply::Calibrated {
        costs,
        pipeline_bytes,
        built_pipelines,
    }) = arrived.into_iter().next()
    else {
        return Err(CalibrationTestFailure::NoCalibrationReply);
    };
    assert!(costs.prices_every_served_class());
    assert_ne!(pipeline_bytes, Vec::<u8>::new());
    assert_ne!(built_pipelines, 0);
    drop((worker, replies, progress_rx));
    drop(device);
    Ok(())
}

#[test]
fn stop_request_drains_in_flight_probe_and_replies_stopped_without_blocking()
-> Result<(), CalibrationTestFailure> {
    let (device, mut worker, replies, progress_rx) = started_worker()?;
    assert_eq!(
        worker.handle(ProbeRequest::Tick { gpu_headroom: None })?,
        Flow::Continue
    );
    assert_eq!(worker.handle(ProbeRequest::Stop)?, Flow::Continue);
    assert!(matches!(
        &worker.session,
        ProbeSessionState::Active(opened) if matches!(opened.run_state, ProbeRunState::Draining { .. })
    ));
    loop {
        let update = progress_rx.recv()?;
        if worker.handle(ProbeRequest::GpuProgress(update))? == Flow::Stop {
            break;
        }
    }
    assert!(matches!(worker.session, ProbeSessionState::Finished));
    let Ok(arrived) = replies.take_arrived() else {
        return Err(CalibrationTestFailure::NoStoppedReply);
    };
    assert!(matches!(
        arrived.into_iter().next(),
        Some(ProbeReply::Stopped { .. })
    ));
    drop((worker, replies, progress_rx));
    drop(device);
    Ok(())
}

#[test]
fn stop_before_first_tick_stops_without_starting_a_sibling_device()
-> Result<(), CalibrationTestFailure> {
    let (device, mut worker, replies, progress_rx) = started_worker()?;
    drop(progress_rx);
    assert_eq!(worker.handle(ProbeRequest::Stop)?, Flow::Stop);
    assert!(matches!(worker.session, ProbeSessionState::Finished));
    let Ok(arrived) = replies.take_arrived() else {
        return Err(CalibrationTestFailure::NoStoppedReply);
    };
    assert!(matches!(
        arrived.into_iter().next(),
        Some(ProbeReply::Stopped {
            pipeline_bytes,
            built_pipelines: 0,
        }) if pipeline_bytes.is_empty()
    ));
    drop((worker, replies));
    drop(device);
    Ok(())
}
