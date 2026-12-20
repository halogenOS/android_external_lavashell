// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::time::Duration;

#[test]
fn app_frame_pace_waits_for_both_samples_and_rejects_missed_vsync_spikes() {
    let mut pace = AppFramePace::default();
    assert_eq!(pace.headroom(false, None), ProbeHeadroom::Untimed);
    assert_eq!(pace.headroom(true, None), ProbeHeadroom::Waiting);

    pace.record(&[Duration::ZERO], None);
    assert_eq!(pace.headroom(true, None), ProbeHeadroom::Waiting);

    pace.record(&[Duration::from_millis(4)], None);
    assert_eq!(pace.headroom(true, None), ProbeHeadroom::Waiting);

    pace.record(&[], Some(Duration::from_millis(12)));
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_millis(4))
    );

    pace.record(&[Duration::from_millis(4)], Some(Duration::from_millis(24)));
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_millis(4))
    );

    pace.record(&[Duration::from_millis(4)], Some(Duration::from_millis(24)));
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_millis(4))
    );

    pace.record(&[Duration::from_millis(4)], Some(Duration::from_millis(24)));
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_millis(10))
    );

    pace.record(
        &[Duration::from_millis(11)],
        Some(Duration::from_millis(11)),
    );
    assert_eq!(pace.headroom(true, None), ProbeHeadroom::Saturated);

    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_millis(3)], Some(Duration::from_millis(11)));
    }
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_millis(4))
    );
}

#[test]
fn app_frame_pace_gates_probe_ticks_and_clears_once_calibrated() -> Result<(), DeviceTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let mut pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let key = CalibrationKey::of(&device.physical_device().properties());
    let store = CalibrationStore::new(key, MeasuredShaderCalibration::default());
    let mut routing = ShaderRouting::calibrating(store, None, ShaderProbes::Allowed);
    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe();
    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);
    assert!(routing.observes_app_frame_gpu());

    routing.frame_submitted(
        &mut pipelines,
        SubmittedFrame {
            finished_a_frame: true,
            app_frame_gpu: &[Duration::from_millis(4)],
            frame_interval: None,
            refresh_cycle: None,
            has_timestamps: true,
        },
    );
    assert!(take_probe_requests(&probe_rx)?.is_empty());

    routing.frame_submitted(
        &mut pipelines,
        SubmittedFrame {
            finished_a_frame: true,
            app_frame_gpu: &[Duration::from_millis(11)],
            frame_interval: Some(Duration::from_millis(11)),
            refresh_cycle: None,
            has_timestamps: true,
        },
    );
    assert!(take_probe_requests(&probe_rx)?.is_empty());

    for _ in 0..PACE_SAMPLES {
        routing.frame_submitted(
            &mut pipelines,
            SubmittedFrame {
                finished_a_frame: true,
                app_frame_gpu: &[Duration::from_millis(4)],
                frame_interval: Some(Duration::from_millis(16)),
                refresh_cycle: None,
                has_timestamps: true,
            },
        );
    }
    let ticks = take_probe_requests(&probe_rx)?;
    assert!(matches!(
        ticks.as_slice(),
        [ProbeRequest::Tick { gpu_headroom }] if *gpu_headroom == Some(Duration::from_millis(6))
    ));
    let Ok(()) = probe_replies.deliver(ProbeReply::Calibrated {
        costs: smaller_groups_much_faster()?,
        pipeline_bytes: Vec::new(),
        built_pipelines: 0,
    }) else {
        return Err(DeviceTestFailure::Missing("open probe reply mailbox"));
    };
    routing.start_frame(&mut pipelines);
    assert!(!routing.observes_app_frame_gpu());
    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrated shader routing"))?;
    assert_eq!(
        calibration.app_frame_pace.headroom(true, None),
        ProbeHeadroom::Waiting
    );
    Ok(())
}

#[test]
fn app_frame_pace_saturates_above_half_interval_and_splits_slack_below_half() {
    let interval = Some(Duration::from_micros(11_140));
    let mut pace = AppFramePace::default();
    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_micros(10_300)], interval);
    }
    assert_eq!(pace.headroom(true, None), ProbeHeadroom::Saturated);

    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_micros(5_571)], interval);
    }
    assert_eq!(pace.headroom(true, None), ProbeHeadroom::Saturated);

    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_micros(5_570)], interval);
    }
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_micros(2_785))
    );

    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_millis(3)], interval);
    }
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_micros(4_070))
    );

    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_nanos(1)], Some(Duration::from_nanos(2)));
    }
    assert_eq!(pace.headroom(true, None), ProbeHeadroom::Saturated);
}

#[test]
fn app_frame_pace_caps_effective_interval_by_refresh_cycle_during_consecutive_cpu_stalls()
-> Result<(), DeviceTestFailure> {
    let refresh = Some(Duration::from_millis(11));
    let mut pace = AppFramePace::default();
    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_millis(5)], Some(Duration::from_millis(25)));
    }
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_millis(10))
    );
    assert_eq!(
        pace.headroom(true, Some(Duration::ZERO)),
        ProbeHeadroom::Available(Duration::from_millis(10))
    );
    assert_eq!(
        pace.headroom(true, refresh),
        ProbeHeadroom::Available(Duration::from_millis(3))
    );

    pace.record(&[Duration::from_millis(9)], Some(Duration::from_millis(25)));
    assert_eq!(
        pace.headroom(true, None),
        ProbeHeadroom::Available(Duration::from_millis(8))
    );
    assert_eq!(pace.headroom(true, refresh), ProbeHeadroom::Saturated);

    for _ in 0..PACE_SAMPLES {
        pace.record(&[Duration::from_millis(4)], Some(Duration::from_millis(8)));
    }
    assert_eq!(
        pace.headroom(true, refresh),
        ProbeHeadroom::Available(Duration::from_millis(2))
    );

    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let mut pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let key = CalibrationKey::of(&device.physical_device().properties());
    let store = CalibrationStore::new(key, MeasuredShaderCalibration::default());
    let mut routing = ShaderRouting::calibrating(store, None, ShaderProbes::Allowed);
    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe();
    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);

    for _ in 0..PACE_SAMPLES {
        routing.frame_submitted(
            &mut pipelines,
            SubmittedFrame {
                finished_a_frame: true,
                app_frame_gpu: &[Duration::from_millis(5)],
                frame_interval: Some(Duration::from_millis(25)),
                refresh_cycle: refresh,
                has_timestamps: true,
            },
        );
    }
    let ticks = take_probe_requests(&probe_rx)?;
    assert!(matches!(
        ticks.as_slice(),
        [ProbeRequest::Tick { gpu_headroom }] if *gpu_headroom == Some(Duration::from_millis(3))
    ));
    drop(probe_replies);
    Ok(())
}
