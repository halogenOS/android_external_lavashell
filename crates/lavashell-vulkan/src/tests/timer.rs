// SPDX-License-Identifier: GPL-3.0-only
use super::{TestError, device};
use crate::{Commands, Device, Error, GpuTimer, SpanEdge, SpanTime};
use std::num::NonZeroU32;
use std::sync::Arc;

fn timer(device: &Arc<Device>, spans: NonZeroU32) -> Result<Arc<GpuTimer>, TestError> {
    Ok(Arc::new(GpuTimer::new(&device.timestamp_clock()?, spans)?))
}

#[test]
fn a_timer_reads_the_time_of_each_span_its_recording_stamped_again_after_a_reset()
-> Result<(), TestError> {
    let mut device = device()?;
    let timer = timer(&device, NonZeroU32::MIN.saturating_add(1))?;
    let mut commands = Commands::new(&device)?;
    for _ in 0..2 {
        let mut recording = commands.record()?;
        recording.reset_timer(&timer)?;
        for span in 0..2 {
            recording.stamp_timer(&timer, span, SpanEdge::Start)?;
            recording.stamp_timer(&timer, span, SpanEdge::End)?;
        }
        let submitted = recording.finish()?.submit(device.queue())?;
        let (reclaimed, span_times) = device.queue().wait_for_timed(submitted, &timer)?;
        assert!(matches!(
            span_times.as_slice(),
            [SpanTime::Elapsed(_), SpanTime::Elapsed(_)]
        ));
        commands = reclaimed;
    }
    Ok(())
}

#[test]
fn a_timer_reads_only_through_a_submission_that_reset_it_and_only_the_spans_it_stamped()
-> Result<(), TestError> {
    let mut device = device()?;
    let timer = timer(&device, NonZeroU32::MIN.saturating_add(1))?;
    let untimed = Commands::new(&device)?
        .record()?
        .finish()?
        .submit(device.queue())?;
    assert!(matches!(
        device.queue().wait_for_timed(untimed, &timer),
        Err(Error::TimerNotReset)
    ));
    let mut recording = Commands::new(&device)?.record()?;
    recording.reset_timer(&timer)?;
    recording.stamp_timer(&timer, 0, SpanEdge::Start)?;
    recording.stamp_timer(&timer, 0, SpanEdge::End)?;
    recording.stamp_timer(&timer, 1, SpanEdge::Start)?;
    let submitted = recording.finish()?.submit(device.queue())?;
    let (_commands, span_times) = device.queue().wait_for_timed(submitted, &timer)?;
    assert!(matches!(
        span_times.as_slice(),
        [SpanTime::Elapsed(_), SpanTime::Unstamped]
    ));
    Ok(())
}

#[test]
fn a_recording_stamps_only_the_spans_of_a_timer_it_reset_and_each_edge_once()
-> Result<(), TestError> {
    let device = device()?;
    let timer = timer(&device, NonZeroU32::MIN)?;
    let mut recording = Commands::new(&device)?.record()?;
    assert!(matches!(
        recording.stamp_timer(&timer, 0, SpanEdge::Start),
        Err(Error::TimerNotReset)
    ));
    recording.reset_timer(&timer)?;
    assert!(matches!(
        recording.stamp_timer(&timer, 1, SpanEdge::Start),
        Err(Error::TimerSpan { span: 1, .. })
    ));
    recording.stamp_timer(&timer, 0, SpanEdge::Start)?;
    assert!(matches!(
        recording.stamp_timer(&timer, 0, SpanEdge::Start),
        Err(Error::TimerStampedTwice {
            span: 0,
            edge: SpanEdge::Start
        })
    ));
    Ok(())
}

#[test]
fn reading_a_reset_timer_span_that_was_never_written_returns_unavailable_without_blocking()
-> Result<(), TestError> {
    let mut device = device()?;
    let timer = timer(&device, NonZeroU32::MIN)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.reset_timer(&timer)?;
    let submitted = recording.finish()?.submit(device.queue())?;
    let _commands = device.queue().wait_for(submitted)?;
    assert_eq!(
        timer.read_stamped(device.queue(), 0)?,
        SpanTime::Unavailable
    );
    Ok(())
}
