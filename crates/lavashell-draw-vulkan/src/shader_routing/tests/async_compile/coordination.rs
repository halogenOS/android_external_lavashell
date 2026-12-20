// SPDX-License-Identifier: GPL-3.0-only
mod pace;

use super::super::super::probe_link::ProbeRun;
use super::super::super::*;
use super::super::{
    SIDE, SIDE_EXTENT, awaited, smaller_groups_much_faster, solid, without_a_stored_calibration,
};
use super::{clipped_scene, drive_until_compiled, rect_scene, shape_key};
use crate::pipelines::{Pipelines, TargetFormat};
use crate::shader_calibration::{CalibrationKey, ProbeReply, ProbeRequest, StoredCalibration};
use crate::test_device::{DeviceTestFailure, create_render_target, open_test_device};
use lavashell_actor::{Closed, Receiver, Sender, mailbox};
use lavashell_draw::{
    BlendMode, FramePlanner, FrameSession, PixelExtent, PixelRect, ProgramLayer, RoundedRect,
    TimingLabel, WorkingColor,
};
use lavashell_draw_gpu::DrawnShading;
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, MenuGroups, ShaderGroup};
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{MeasuredShaderCalibration, ShaderProbes};
use std::sync::Arc;

struct ControlledProbe {
    link: ProbeLink,
    requests_rx: Receiver<ProbeRequest>,
    replies_tx: Sender<ProbeReply>,
}

fn controlled_probe() -> ControlledProbe {
    let (requests_tx, requests_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let link = ProbeLink {
        requests: Some(requests_tx),
        replies: replies_rx,
        handle: None,
        run: ProbeRun::Active,
    };
    ControlledProbe {
        link,
        requests_rx,
        replies_tx,
    }
}

fn take_probe_requests(
    requests_rx: &Receiver<ProbeRequest>,
) -> Result<Vec<ProbeRequest>, DeviceTestFailure> {
    requests_rx
        .take_arrived()
        .map_err(|Closed| DeviceTestFailure::Missing("open probe request mailbox"))
}

#[test]
fn probing_ticks_wait_until_in_flight_compiles_complete() -> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let mut backend = without_a_stored_calibration(&mut pooled, ShaderProbes::Allowed)?;
    let (device, queue) = pooled.device_and_queue();
    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe();
    let calibration = (backend.resources.routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);

    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    let clipped_key = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba16F);
    let mut target = create_render_target(device, queue, SIDE_EXTENT)?;
    awaited(&mut backend, queue, &mut target, &clipped_plan)?;
    assert!(backend.resources.pipelines.is_built(clipped_key));
    assert!(!backend.resources.pipelines.is_built(full_key));
    assert!(!backend.resources.pipelines.is_built(rects_key));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    let mut initial = take_probe_requests(&probe_rx)?;
    for _ in 0..PACE_SAMPLES {
        if !initial.is_empty() {
            break;
        }
        awaited(&mut backend, queue, &mut target, &clipped_plan)?;
        initial = take_probe_requests(&probe_rx)?;
    }
    assert!(matches!(initial.as_slice(), [ProbeRequest::Tick { .. }]));

    awaited(&mut backend, queue, &mut target, &rect_plan)?;
    assert!(!backend.resources.pipelines.is_built(rects_key));
    assert!(!backend.resources.pipelines.is_built(full_key));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(rects_key))
    );
    assert!(take_probe_requests(&probe_rx)?.is_empty());

    drive_until_compiled(&mut backend, &[rects_key], |backend| {
        awaited(backend, queue, &mut target, &clipped_plan)
    })?;
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );

    let mut resumed = take_probe_requests(&probe_rx)?;
    for _ in 0..PACE_SAMPLES {
        if !resumed.is_empty() {
            break;
        }
        awaited(&mut backend, queue, &mut target, &clipped_plan)?;
        resumed = take_probe_requests(&probe_rx)?;
    }
    backend.retire_surface(target.key());
    let has_timestamps = device.timestamp_clock().is_ok();
    assert!(matches!(
        resumed.as_slice(),
        [ProbeRequest::Tick { gpu_headroom }]
            if !has_timestamps || gpu_headroom.is_some_and(|headroom| !headroom.is_zero())
    ));
    drop(probe_replies);
    Ok(())
}

#[test]
fn prebuild_and_request_compile_share_the_async_compiler_and_switch_partition_when_ready()
-> Result<(), DeviceTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let mut pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let key = CalibrationKey::of(&device.physical_device().properties());
    let costs = smaller_groups_much_faster()?;
    let record = StoredCalibration::encode(&costs, MenuGroups::new(MenuGroup::ALL), &key)?;
    let store = CalibrationStore::new(key, MeasuredShaderCalibration::default());
    let mut routing = ShaderRouting::calibrating(store, Some(&record), ShaderProbes::Allowed);
    routing.route_by(Arc::new(Partition::full()));

    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Calibrated {
        costs,
        pending_switch: None,
    };
    calibration.frames_since_evaluation = FRAMES_BETWEEN_EVALUATIONS - 1;

    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    routing.request_compile(&mut pipelines, vec![rects_key]);
    assert!(
        routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(rects_key))
    );

    let range = PixelExtent::new(64, 64)?.pixel_range();
    let rects_piece = DrawnShading {
        brushing: Brushing::Shape,
        route: BlendRoute::SingleSource(BlendMode::SrcOver),
        needs: MenuGroup::Rects.group().features(),
    };
    let curves_piece = DrawnShading {
        brushing: Brushing::Shape,
        route: BlendRoute::SingleSource(BlendMode::SrcOver),
        needs: MenuGroup::Curves.group().features(),
    };
    if let Some(workload) = routing.pieces(TargetFormat::Rgba16F).workload {
        workload.count_drawn(rects_piece, Some(&range));
        workload.count_drawn(curves_piece, Some(&range));
    }

    routing.frame_submitted(
        &mut pipelines,
        SubmittedFrame {
            finished_a_frame: true,
            app_frame_gpu: &[],
            frame_interval: None,
            refresh_cycle: None,
            has_timestamps: true,
        },
    );
    let expected_keys: Vec<_> = {
        let calibration = (routing.calibration.as_ref())
            .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
        let CalibrationState::Calibrated {
            pending_switch: Some(pending),
            ..
        } = &calibration.state
        else {
            return Err(DeviceTestFailure::Missing("a pending partition switch"));
        };
        pending.keys.iter().copied().collect()
    };
    assert!(expected_keys.contains(&rects_key));
    for &pending_key in &expected_keys {
        assert!(
            routing
                .compiler
                .as_ref()
                .is_some_and(|compiler| compiler.is_in_flight(pending_key))
        );
    }

    while expected_keys
        .iter()
        .any(|&pending_key| !pipelines.is_built(pending_key))
    {
        routing.start_frame(&mut pipelines);
    }
    routing.start_frame(&mut pipelines);
    assert_ne!(*routing.partition, Partition::full());
    lavashell_test_vulkan::record_pipeline_cache_bytes(pipelines.cache_bytes()?);
    Ok(())
}

#[test]
fn probe_worker_failure_keeps_async_compiler_running() -> Result<(), DeviceTestFailure> {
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

    drop(probe_replies);
    routing.start_frame(&mut pipelines);
    assert!(routing.calibration.is_none());
    assert!(routing.compiles_asynchronously());
    assert!(probe_rx.take_arrived().is_err());
    Ok(())
}

#[test]
fn caller_whole_frame_timings_exclude_internal_calibration_span() -> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let mut backend = without_a_stored_calibration(&mut pooled, ShaderProbes::Allowed)?;
    let (device, queue) = pooled.device_and_queue();
    let ControlledProbe {
        link: probe_link,
        requests_rx: probe_rx,
        replies_tx: probe_replies,
    } = controlled_probe();
    let calibration = (backend.resources.routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);

    let caller_label = TimingLabel::numbered(42);
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    draft.time_whole_frame(caller_label);
    let sharp = RoundedRect::sharp(PixelRect::from_edges(8.0, 8.0, 64.0, 48.0)?);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(sharp, solid(220, 60, 40, 200));
    });
    let timed_plan = FramePlanner::default().plan(draft.finish_borrowed())?;

    let mut target = create_render_target(device, queue, SIDE_EXTENT)?;
    let drawn_frame = backend.draw_frame(&mut target, queue, &timed_plan)?;
    queue.wait_until_idle()?;
    let finished = backend.reclaim_surface_timings(queue, target.key())?;

    if drawn_frame.completed.timings.is_ok() {
        assert_eq!(finished.len(), 1);
        let passes = &finished[0].passes;
        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].label, caller_label);
    }

    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    assert!(!backend.resources.pipelines.is_built(full_key));
    let mut ticks = take_probe_requests(&probe_rx)?;
    for _ in 0..PACE_SAMPLES {
        if !ticks.is_empty() {
            break;
        }
        awaited(&mut backend, queue, &mut target, &timed_plan)?;
        ticks = take_probe_requests(&probe_rx)?;
    }
    backend.retire_surface(target.key());
    let has_timestamps = device.timestamp_clock().is_ok();
    assert!(matches!(
        ticks.as_slice(),
        [ProbeRequest::Tick { gpu_headroom }]
            if !has_timestamps || gpu_headroom.is_some_and(|headroom| !headroom.is_zero())
    ));
    drop(probe_replies);
    Ok(())
}
