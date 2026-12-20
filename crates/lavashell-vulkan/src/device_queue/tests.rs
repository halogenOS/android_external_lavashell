// SPDX-License-Identifier: GPL-3.0-only
use super::fence_waiter::WaiterEvent;
use super::retirement::{RetirementWork, Retiring};
use super::{GpuProgress, PendingSemaphore, SubmissionId, WatchedStatus};
use crate::sync::Fence;
use crate::tests::{TestError, ValidatedDevice, device_with, validated_instance};
use crate::{
    Commands, Device, DeviceQueue, DeviceRequest, Error, Features, GpuTimer, Semaphore, SpanEdge,
    SpanTime, Submission,
};
use ash::vk;
use lavashell_actor::{Outlet, drain_queue};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Instant;

fn open_device() -> Result<ValidatedDevice, TestError> {
    device_with(&[], Features::default())
}

fn signal_semaphore(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
) -> Result<(Arc<Semaphore>, Fence), TestError> {
    let semaphore = Semaphore::new(device)?;
    let mut fence = Fence::new(device)?;
    let signals = [semaphore.handle()];
    let info = vk::SubmitInfo::default().signal_semaphores(&signals);
    // SAFETY: The batch has no command buffers and waits on nothing. `semaphore` and `fence` are
    // newly created on the device and live until the caller waits on `fence` and consumes `semaphore`.
    unsafe { queue.submit(&info, &mut fence) }?;
    Ok((semaphore, fence))
}

#[test]
fn a_signaled_rejected_present_fence_is_destroyed_by_poll_retired() -> Result<(), TestError> {
    let mut validated = open_device()?;
    let mut fence = Fence::new(&validated.device)?;
    // SAFETY: The batch has no command buffers, waits on nothing and signals nothing; `fence` is
    // freshly created on the device and lives in `rejected_present_fences` until signaled.
    unsafe {
        validated
            .queue
            .submit(&vk::SubmitInfo::default(), &mut fence)
    }?;
    validated.queue.wait_fence(&fence)?;
    validated.queue.track_rejected_present_fence(fence);
    assert_eq!(validated.queue.rejected_present_fences.len(), 1);
    validated.queue.poll_retired();
    assert!(validated.queue.rejected_present_fences.is_empty());
    Ok(())
}

#[test]
fn an_unsignaled_rejected_present_fence_is_forgotten_at_teardown() -> Result<(), TestError> {
    let ValidatedDevice {
        mut queue,
        device,
        errors,
    } = open_device()?;
    let device_weak = Arc::downgrade(&device);
    let unsignaled = Fence::new(&device)?;
    queue.track_rejected_present_fence(unsignaled);
    drop(device);
    queue.retire_device();
    assert!(device_weak.upgrade().is_some());
    drop(errors);
    Ok(())
}

#[test]
fn resources_retired_until_idle_are_promoted_and_dropped_once_queue_finishes()
-> Result<(), TestError> {
    let mut validated = open_device()?;
    let marker = Arc::new(());
    let weak = Arc::downgrade(&marker);
    validated.queue.retire_until_idle(Box::new(marker));
    assert!(!validated.queue.until_idle.is_empty());
    validated.queue.poll_retired();
    assert!(validated.queue.until_idle.is_empty());
    validated.queue.wait_until_idle()?;
    assert!(weak.upgrade().is_none());
    Ok(())
}

#[test]
fn unsubmitted_semaphores_are_consumed_and_run_on_complete_during_wait_and_poll()
-> Result<(), TestError> {
    for poll_first in [false, true] {
        let mut validated = open_device()?;
        let (semaphore, signal_fence) = signal_semaphore(&validated.device, &mut validated.queue)?;
        let semaphore_weak = Arc::downgrade(&semaphore);
        let ran = Arc::new(AtomicBool::new(false));
        let ran_in_callback = Arc::clone(&ran);
        validated
            .queue
            .unsubmitted_semaphores
            .push_back(PendingSemaphore {
                semaphore,
                on_complete: Some(Box::new(move |queue| {
                    assert!(!queue.is_lost());
                    ran_in_callback.store(true, Ordering::Release);
                })),
                payload: Box::new(()),
            });
        if poll_first {
            validated.queue.poll_retired();
            assert!(validated.queue.unsubmitted_semaphores.is_empty());
        }
        validated.queue.wait_until_idle()?;
        validated.queue.wait_fence(&signal_fence)?;
        drop(signal_fence);
        assert!(ran.load(Ordering::Acquire));
        assert!(semaphore_weak.upgrade().is_none());
        assert!(validated.queue.unsubmitted_semaphores.is_empty());
    }
    Ok(())
}

#[test]
fn orphaned_consume_semaphore_after_idle_close_is_forgotten_instead_of_destroyed()
-> Result<(), TestError> {
    let ValidatedDevice {
        mut queue,
        device,
        errors,
    } = open_device()?;
    let (semaphore, signal_fence) = signal_semaphore(&device, &mut queue)?;
    queue.wait_fence(&signal_fence)?;
    drop(signal_fence);
    queue.retire_device();
    let semaphore_weak = Arc::downgrade(&semaphore);
    let ran = Arc::new(AtomicBool::new(false));
    let ran_in_callback = Arc::clone(&ran);
    device.retire(RetirementWork::ConsumeSemaphore {
        semaphore,
        on_complete: Some(Box::new(move |_queue| {
            ran_in_callback.store(true, Ordering::Release);
        })),
        payload: Box::new(()),
    });
    assert!(!ran.load(Ordering::Acquire));
    assert!(semaphore_weak.upgrade().is_some());
    drop((device, errors));
    Ok(())
}

#[test]
fn fence_waiter_reports_gpu_progress_and_records_completion_timestamp() -> Result<(), TestError> {
    let (instance, errors) = validated_instance(vk::API_VERSION_1_2, &[])?;
    let (physical, queue_family) = crate::tests::sole_graphics_device(&instance)?;
    let (progress_tx, progress_rx) = mpsc::channel();
    let outlet = Outlet::new(move |progress: GpuProgress| {
        if progress_tx.send(progress).is_err() {
            return Err(lavashell_actor::Closed);
        }
        Ok(())
    });
    let (device, mut queue) = Device::create_with_progress(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &[],
            features: Features::default(),
        },
        Some(outlet),
    )?;
    let before = Instant::now();
    let submission = queue.signal()?;
    let id = submission.id();
    assert!(id.is_some());
    let progress = progress_rx.recv();
    let Some(id) = id else {
        return Ok(());
    };
    assert_eq!(progress, Ok(GpuProgress::Advanced));
    assert!(matches!(
        queue.watched_status(id),
        WatchedStatus::Completed(at) if at >= before
    ));
    drop(submission);
    drop(device);
    queue.retire_device();
    drop(errors);
    Ok(())
}

struct NotifyDrop(Option<mpsc::Sender<std::thread::ThreadId>>);

impl Drop for NotifyDrop {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            assert!(sender.send(std::thread::current().id()).is_ok());
        }
    }
}

#[test]
fn hand_to_waiter_retires_pending_payload_and_device_off_thread() -> Result<(), TestError> {
    let (instance, errors) = validated_instance(vk::API_VERSION_1_2, &[])?;
    let (physical, queue_family) = crate::tests::sole_graphics_device(&instance)?;
    let (progress_tx, progress_rx) = mpsc::channel();
    let outlet = Outlet::new(move |progress: GpuProgress| {
        if progress_tx.send(progress).is_err() {
            return Err(lavashell_actor::Closed);
        }
        Ok(())
    });
    let (device, mut queue) = Device::create_with_progress(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &[],
            features: Features::default(),
        },
        Some(outlet),
    )?;
    let device_weak = Arc::downgrade(&device);
    let caller_thread = std::thread::current().id();
    let (dropped_tx, dropped_rx) = mpsc::channel();
    let signal = queue.signal()?;
    signal.retire_with(Box::new(NotifyDrop(Some(dropped_tx))));
    drop(device);
    queue.hand_to_waiter();
    let dropped_on = dropped_rx.recv();
    assert!(matches!(dropped_on, Ok(thread_id) if thread_id != caller_thread));
    let mut advanced = 0_usize;
    while let Ok(progress) = progress_rx.recv() {
        assert_eq!(progress, GpuProgress::Advanced);
        advanced += 1;
    }
    assert_eq!(advanced, 1);
    assert!(device_weak.upgrade().is_none());
    drop(errors);
    Ok(())
}

#[test]
fn watch_unwatched_pending_wakes_progress_on_idle_queue() -> Result<(), TestError> {
    let (instance, errors) = validated_instance(vk::API_VERSION_1_2, &[])?;
    let (physical, queue_family) = crate::tests::sole_graphics_device(&instance)?;
    let (progress_tx, progress_rx) = mpsc::channel();
    let outlet = Outlet::new(move |progress: GpuProgress| {
        if progress_tx.send(progress).is_err() {
            return Err(lavashell_actor::Closed);
        }
        Ok(())
    });
    let (device, mut queue) = Device::create_with_progress(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &[],
            features: Features::default(),
        },
        Some(outlet),
    )?;
    let fence = Fence::new(&device)?;
    let info = vk::SubmitInfo::default();
    // SAFETY: `queue.raw` is exclusively borrowed through `&mut queue`, the batch references no
    // commands or semaphores, and `fence` is newly created and unsignaled. ash 0.38 offers
    // vkQueueSubmit only as an unsafe function.
    unsafe {
        device
            .ash()
            .queue_submit(queue.raw, std::slice::from_ref(&info), fence.handle())
    }
    .map_err(crate::Error::Submit)?;
    assert!(!fence.is_watched());
    let marker = Arc::new(());
    let weak = Arc::downgrade(&marker);
    queue.push_retiring(Retiring::new(vec![fence], None, Box::new(marker)));
    assert!(queue.watch_unwatched_pending());
    assert_eq!(progress_rx.recv(), Ok(GpuProgress::Advanced));
    queue.poll_retired();
    assert!(weak.upgrade().is_none());
    drop(device);
    queue.retire_device();
    drop(errors);
    Ok(())
}

#[test]
fn require_live_observes_waiter_device_loss_and_returns_device_lost() -> Result<(), TestError> {
    let mut validated = open_device()?;
    assert!(validated.queue.require_live().is_ok());
    let (events_tx, events_rx) = drain_queue();
    if let Some(previous) = validated.queue.waiter_events.replace(events_rx) {
        previous.close_and_clear(());
    }
    assert!(events_tx.send(WaiterEvent::Lost).is_ok());
    assert!(matches!(
        validated.queue.require_live(),
        Err(error) if matches!(error, Error::DeviceLost) && error.is_device_lost()
    ));
    assert!(validated.queue.is_lost());
    Ok(())
}

#[test]
fn require_live_observes_retirement_device_loss_and_returns_device_lost() -> Result<(), TestError> {
    let mut validated = open_device()?;
    assert!(validated.queue.require_live().is_ok());
    validated.device.retire(RetirementWork::DeviceLost);
    assert!(matches!(
        validated.queue.require_live(),
        Err(error) if matches!(error, Error::DeviceLost) && error.is_device_lost()
    ));
    assert!(validated.queue.is_lost());
    Ok(())
}

#[test]
fn has_finished_a_frame_ignores_completed_event_when_lost_is_in_same_batch() -> Result<(), TestError>
{
    let mut validated = open_device()?;
    let (events_tx, events_rx) = drain_queue();
    if let Some(previous) = validated.queue.waiter_events.replace(events_rx) {
        previous.close_and_clear(());
    }
    let frame = validated.queue.signal()?;
    let id = frame.id();
    assert!(id.is_some());
    let Some(id) = id else {
        return Ok(());
    };
    validated.queue.track_frame_submission(&frame);
    assert!(!validated.queue.has_finished_a_frame());

    assert!(
        events_tx
            .send(WaiterEvent::Completed {
                id,
                signaled_at: Instant::now(),
            })
            .is_ok()
    );
    assert!(events_tx.send(WaiterEvent::Lost).is_ok());
    validated.queue.poll_retired();
    assert!(validated.queue.is_lost());
    assert!(!validated.queue.has_finished_a_frame());
    drop(frame);
    Ok(())
}

fn tracked_frame(queue: &mut DeviceQueue) -> Result<(Submission, SubmissionId), TestError> {
    let frame = queue.signal()?;
    let id = frame.id().ok_or(TestError::NoSubmissionId)?;
    queue.track_frame_submission(&frame);
    Ok((frame, id))
}

fn completed(id: SubmissionId) -> WaiterEvent {
    WaiterEvent::Completed {
        id,
        signaled_at: Instant::now(),
    }
}

#[test]
fn has_finished_a_frame_requires_accepted_commands_after_a_frame_fence_and_survives_later_loss()
-> Result<(), TestError> {
    let mut validated = open_device()?;
    assert!(!validated.queue.has_finished_a_frame());

    let non_frame = validated.queue.signal()?;
    validated.queue.wait_for_submission(&non_frame)?;
    validated.queue.poll_retired();
    assert!(!validated.queue.has_finished_a_frame());
    drop(non_frame);

    let mut commands = Commands::new(&validated.device)?;
    let before_any_frame = commands.record()?.finish()?.submit(&mut validated.queue)?;
    commands = validated.queue.wait_for(before_any_frame)?;
    assert!(!validated.queue.has_finished_a_frame());

    let (events_tx, events_rx) = drain_queue();
    if let Some(previous) = validated.queue.waiter_events.replace(events_rx) {
        previous.close_and_clear(());
    }
    let (frame, id) = tracked_frame(&mut validated.queue)?;
    assert!(!validated.queue.has_finished_a_frame());

    assert!(events_tx.send(completed(id)).is_ok());
    validated.queue.poll_retired();
    assert!(!validated.queue.is_lost());
    assert!(!validated.queue.has_finished_a_frame());

    let without_commands = validated.queue.signal()?;
    assert!(!validated.queue.has_finished_a_frame());

    let after_the_frame = commands.record()?.finish()?.submit(&mut validated.queue)?;
    assert!(validated.queue.has_finished_a_frame());
    commands = validated.queue.wait_for(after_the_frame)?;

    assert!(events_tx.send(WaiterEvent::Lost).is_ok());
    validated.queue.poll_retired();
    assert!(validated.queue.is_lost());
    assert!(validated.queue.has_finished_a_frame());
    drop(commands);
    drop(without_commands);
    drop(frame);
    Ok(())
}

#[test]
fn has_finished_a_frame_stays_false_when_the_fences_of_several_frames_signal_before_the_loss_shows()
-> Result<(), TestError> {
    let mut validated = open_device()?;
    let (events_tx, events_rx) = drain_queue();
    if let Some(previous) = validated.queue.waiter_events.replace(events_rx) {
        previous.close_and_clear(());
    }
    let (first_frame, first_id) = tracked_frame(&mut validated.queue)?;
    let (second_frame, second_id) = tracked_frame(&mut validated.queue)?;

    assert!(events_tx.send(completed(first_id)).is_ok());
    assert!(events_tx.send(completed(second_id)).is_ok());
    validated.queue.poll_retired();
    assert!(!validated.queue.is_lost());
    assert!(!validated.queue.has_finished_a_frame());

    assert!(events_tx.send(WaiterEvent::Lost).is_ok());
    validated.queue.poll_retired();
    assert!(validated.queue.is_lost());
    assert!(!validated.queue.has_finished_a_frame());
    drop(second_frame);
    drop(first_frame);
    Ok(())
}

#[test]
fn measured_gpu_timestamps_verify_frame_completion_on_the_first_frame() -> Result<(), TestError> {
    let mut validated = open_device()?;
    let clock = validated.device.timestamp_clock()?;
    let timer = Arc::new(GpuTimer::new(&clock, NonZeroU32::MIN)?);
    let mut commands = Commands::new(&validated.device)?;

    let mut recording = commands.record()?;
    recording.reset_timer(&timer)?;
    let submitted = recording.finish()?.submit(&mut validated.queue)?;
    let (reclaimed, spans) = validated.queue.wait_for_timed(submitted, &timer)?;
    commands = reclaimed;
    assert_eq!(spans, vec![SpanTime::Unstamped]);
    assert!(!validated.queue.has_finished_a_frame());

    let mut recording = commands.record()?;
    recording.reset_timer(&timer)?;
    recording.stamp_timer(&timer, 0, SpanEdge::Start)?;
    recording.stamp_timer(&timer, 0, SpanEdge::End)?;
    let submitted = recording.finish()?.submit(&mut validated.queue)?;
    let (reclaimed, spans) = validated.queue.wait_for_timed(submitted, &timer)?;
    assert!(matches!(spans.as_slice(), [SpanTime::Elapsed(_)]));
    assert!(validated.queue.has_finished_a_frame());
    drop(reclaimed);
    Ok(())
}

#[test]
fn verified_frame_completion_survives_later_loss_and_is_ignored_once_lost() -> Result<(), TestError>
{
    let mut live = open_device()?;
    live.queue.note_verified_frame_completion();
    assert!(live.queue.has_finished_a_frame());
    live.queue.mark_lost();
    assert!(live.queue.has_finished_a_frame());

    let mut lost = open_device()?;
    lost.queue.mark_lost();
    lost.queue.note_verified_frame_completion();
    assert!(!lost.queue.has_finished_a_frame());
    Ok(())
}

#[test]
fn has_finished_a_frame_stays_false_when_device_is_lost_before_frame_completes()
-> Result<(), TestError> {
    let mut validated = open_device()?;
    let (events_tx, events_rx) = drain_queue();
    if let Some(previous) = validated.queue.waiter_events.replace(events_rx) {
        previous.close_and_clear(());
    }
    let frame = validated.queue.signal()?;
    validated.queue.track_frame_submission(&frame);
    assert!(!validated.queue.has_finished_a_frame());

    assert!(events_tx.send(WaiterEvent::Lost).is_ok());
    validated.queue.poll_retired();
    assert!(validated.queue.is_lost());
    assert!(!validated.queue.has_finished_a_frame());
    drop(frame);
    Ok(())
}
