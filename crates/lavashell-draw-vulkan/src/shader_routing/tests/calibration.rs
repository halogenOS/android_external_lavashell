// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn every_menu_partition_draws_the_working_pixels_the_full_group_draws()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let cache = pooled.seed_pipeline_cache()?;
    let mut backend = VulkanDrawBackend::probing(Pipelines::new(cache, &ProgramLayer::default())?)?;
    let (device, queue) = pooled.device_and_queue();
    let plan = every_class_scene()?;
    let mut reader = Reader::new(device)?;
    let mut target = readable_working_target(device, queue, &mut reader)?;
    backend.route_by(Arc::new(Partition::full()));
    let full = read_working(&mut backend, queue, &mut reader, &mut target, &plan);
    let checked = full.and_then(|full| {
        let smallest_serving = |_menu, _needs| Some(0);
        for members in MenuGroups::partitions() {
            backend.route_by(Arc::new(Partition::of(members, smallest_serving)));
            let drawn = read_working(&mut backend, queue, &mut reader, &mut target, &plan)?;
            assert!(drawn == full, "{members:?}");
        }
        Ok(())
    });
    if let Ok(bytes) = backend.pipelines().cache_bytes() {
        lavashell_test_vulkan::record_pipeline_cache_bytes(bytes);
    }
    backend.retire_surface(target.key());
    checked
}

#[test]
fn axis_rrect_band_and_cutout_draw_identical_working_pixels_under_full_and_specialized_partitions()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let cache = pooled.seed_pipeline_cache()?;
    let mut backend = VulkanDrawBackend::probing(Pipelines::new(cache, &ProgramLayer::default())?)?;
    let (device, queue) = pooled.device_and_queue();
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    let card = rounded([14.25, 16.5, 80.75, 62.25], 12.0)?;
    let inner = rounded([19.25, 21.5, 75.75, 57.25], 7.0)?;
    let pill = rounded([8.5, 66.25, 88.25, 88.75], 11.0)?;
    let shadow = RoundedShadow {
        caster: card,
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(240, 230, 210, 190),
        interior: ShadowInterior::Cut,
    };
    let shaded = gradient()?;
    let parent_clip = rounded([4.0, 4.0, 92.0, 92.0], 18.0)?;
    let enclosed_shape = rounded([0.0, 0.0, 40.0, 20.0], 6.0)?;
    let corner_shape = rounded([0.0, 0.0, 28.0, 24.0], 6.0)?;
    let enclosed_child = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(enclosed_shape, shaded.clone());
    })?;
    let corner_child = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(corner_shape, solid(230, 90, 80, 220));
    })?;
    let enclosed_shift = AffineTransform::translation(26.0, 34.0)?;
    let corner_shift = AffineTransform::translation(4.0, 4.0)?;
    draft.draw(|leaf| {
        leaf.rounded_shadow(shadow);
        leaf.fill_rounded_rect(card, solid(60, 150, 220, 220));
        leaf.fill_band(card, inner, solid(245, 200, 75, 210));
        leaf.fill_rounded_rect(pill, shaded);
        leaf.clipped(parent_clip, |clipped| {
            clipped.transformed(enclosed_shift, |at| at.place_retained(&enclosed_child));
            clipped.transformed(corner_shift, |at| at.place_retained(&corner_child));
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut reader = Reader::new(device)?;
    let mut target = readable_working_target(device, queue, &mut reader)?;
    backend.route_by(Arc::new(Partition::full()));
    let full = read_working(&mut backend, queue, &mut reader, &mut target, &plan);
    let checked = full.and_then(|full| {
        backend.route_by(Arc::new(Partition::specialized()));
        let specialized = read_working(&mut backend, queue, &mut reader, &mut target, &plan)?;
        assert_eq!(specialized, full);
        Ok(())
    });
    if let Ok(bytes) = backend.pipelines().cache_bytes() {
        lavashell_test_vulkan::record_pipeline_cache_bytes(bytes);
    }
    backend.retire_surface(target.key());
    checked
}

#[test]
fn a_stored_calibration_routes_the_first_frame_by_its_partition_without_probing()
-> Result<(), DeviceTestFailure> {
    let members = MenuGroups::new([MenuGroup::Rects, MenuGroup::Curves, MenuGroup::Full]);
    let mut stored = started_over(ShaderProbes::Allowed, |properties| {
        Ok(StoredCalibration::encode(
            &smaller_groups_much_faster()?,
            members,
            &CalibrationKey::of(&properties),
        )?)
    })?;
    assert_eq!(
        stored.backend.resources.routing.partition.members(),
        members
    );
    let _drawn_pixels_are_not_the_subject = working(
        &mut stored.backend,
        stored.device.queue(),
        &every_class_scene()?,
    )?;
    assert!(matches!(
        calibration_of(&mut stored.backend),
        Some(CalibrationState::Calibrated {
            pending_switch: None,
            ..
        })
    ));
    assert_eq!(stored.measured.take(), None);
    Ok(())
}

#[test]
fn a_calibration_stored_by_another_driver_is_measured_again_from_the_specialized_partition_after_one_frame()
-> Result<(), DeviceTestFailure> {
    let mut stored = started_over(ShaderProbes::Allowed, |properties| {
        let another_driver = vk::PhysicalDeviceProperties {
            driver_version: properties.driver_version.wrapping_add(1),
            ..properties
        };
        Ok(StoredCalibration::encode(
            &smaller_groups_much_faster()?,
            MenuGroups::new(MenuGroup::ALL),
            &CalibrationKey::of(&another_driver),
        )?)
    })?;
    assert_eq!(
        *stored.backend.resources.routing.partition,
        Partition::specialized()
    );
    assert!(matches!(
        calibration_of(&mut stored.backend),
        Some(CalibrationState::BeforeAFinishedFrame)
    ));
    let _drawn_pixels_are_not_the_subject = working(
        &mut stored.backend,
        stored.device.queue(),
        &every_class_scene()?,
    )?;
    assert!(matches!(
        calibration_of(&mut stored.backend),
        Some(CalibrationState::Probing(ProbeLink {
            handle: Some(_),
            ..
        }))
    ));
    Ok(())
}

#[test]
fn a_cheaper_partition_found_by_an_evaluation_is_prebuilt_by_the_worker_into_the_renderer_cache_and_routes_the_next_frame()
-> Result<(), DeviceTestFailure> {
    let costs = smaller_groups_much_faster()?;
    let mut stored = started_over(ShaderProbes::Allowed, |properties| {
        Ok(StoredCalibration::encode(
            &costs,
            MenuGroups::new([MenuGroup::Full]),
            &CalibrationKey::of(&properties),
        )?)
    })?;
    let plan = every_class_scene()?;
    let full = working(&mut stored.backend, stored.device.queue(), &plan)?;
    for _ in 1..FRAMES_BETWEEN_EVALUATIONS {
        drawn(&mut stored.backend, stored.device.queue(), &plan)?;
    }
    let built_by_the_renderer = stored.backend.resources.pipelines.pipelines_built();
    let Some(CalibrationState::Calibrated {
        pending_switch: Some(pending),
        ..
    }) = calibration_of(&mut stored.backend)
    else {
        return Err(DeviceTestFailure::Missing("a prebuild request"));
    };
    let expected_keys: Vec<_> = pending.keys.iter().copied().collect();
    assert_ne!(expected_keys, Vec::new());
    assert_eq!(
        *stored.backend.resources.routing.partition,
        Partition::full()
    );
    while expected_keys
        .iter()
        .any(|&key| !stored.backend.resources.pipelines.is_built(key))
    {
        drawn(&mut stored.backend, stored.device.queue(), &plan)?;
    }
    assert_eq!(
        working(&mut stored.backend, stored.device.queue(), &plan)?,
        full
    );
    assert!(
        stored.backend.resources.pipelines.pipelines_built()
            >= built_by_the_renderer + u64::try_from(expected_keys.len())?
    );
    let routed = Arc::clone(&stored.backend.resources.routing.partition);
    assert_ne!(*routed, Partition::full());
    let published = stored.measured.take();
    let restored =
        (published.as_deref()).map(|record| StoredCalibration::decode(record, &stored.key));
    assert_eq!(
        restored,
        Some(Ok(StoredCalibration {
            costs,
            members: routed.members()
        }))
    );
    Ok(())
}

#[test]
fn a_backend_without_a_stored_calibration_draws_its_first_frame_with_the_specialized_partition_and_then_probes()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let mut backend = without_a_stored_calibration(&mut pooled, ShaderProbes::Allowed)?;
    assert_eq!(
        *backend.resources.routing.partition,
        Partition::specialized()
    );
    assert!(matches!(
        calibration_of(&mut backend),
        Some(CalibrationState::BeforeAFinishedFrame)
    ));
    let _drawn_pixels_are_not_the_subject =
        working(&mut backend, pooled.queue(), &every_class_scene()?)?;
    assert!(matches!(
        calibration_of(&mut backend),
        Some(CalibrationState::Probing(ProbeLink {
            handle: Some(_),
            ..
        }))
    ));
    Ok(())
}

#[test]
fn a_backend_without_a_stored_calibration_starts_probing_only_once_one_of_its_frames_finished()
-> Result<(), DeviceTestFailure> {
    let (device, mut queue) = crate::test_device::open_isolated_test_device_and_queue()?;
    let mut backend = without_a_stored_calibration_on(&device, ShaderProbes::Allowed)?;
    let plan = every_class_scene()?;
    let mut target = create_render_target(&device, &mut queue, SIDE_EXTENT)?;
    submitted(&mut backend, &mut queue, &mut target, &plan)?;
    assert!(matches!(
        calibration_of(&mut backend),
        Some(CalibrationState::BeforeAFinishedFrame)
    ));
    queue.wait_until_idle()?;
    submitted(&mut backend, &mut queue, &mut target, &plan)?;
    backend.retire_surface(target.key());
    assert!(matches!(
        calibration_of(&mut backend),
        Some(CalibrationState::Probing(ProbeLink {
            handle: Some(_),
            ..
        }))
    ));
    Ok(())
}

#[test]
fn a_backend_forbidden_to_probe_without_a_stored_calibration_keeps_the_specialized_partition_and_never_probes()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let mut backend = without_a_stored_calibration(&mut pooled, ShaderProbes::Forbidden)?;
    drawn(&mut backend, pooled.queue(), &every_class_scene()?)?;
    drawn(&mut backend, pooled.queue(), &every_class_scene()?)?;
    assert_eq!(
        *backend.resources.routing.partition,
        Partition::specialized()
    );
    assert!(calibration_of(&mut backend).is_none());
    Ok(())
}

#[test]
fn a_backend_forbidden_to_probe_routes_by_its_stored_calibration_and_never_probes()
-> Result<(), DeviceTestFailure> {
    let members = MenuGroups::new([MenuGroup::Rects, MenuGroup::Curves, MenuGroup::Full]);
    let mut stored = started_over(ShaderProbes::Forbidden, |properties| {
        Ok(StoredCalibration::encode(
            &smaller_groups_much_faster()?,
            members,
            &CalibrationKey::of(&properties),
        )?)
    })?;
    let plan = every_class_scene()?;
    for _ in 0..=FRAMES_BETWEEN_EVALUATIONS {
        drawn(&mut stored.backend, stored.device.queue(), &plan)?;
    }
    assert_eq!(
        stored.backend.resources.routing.partition.members(),
        members
    );
    assert!(calibration_of(&mut stored.backend).is_none());
    assert_eq!(stored.measured.take(), None);
    Ok(())
}

#[test]
fn shader_routing_begin_shutdown_and_poll_shutdown_reap_probe_link_cleanly()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let mut backend = without_a_stored_calibration(&mut pooled, ShaderProbes::Allowed)?;
    let (device, queue) = pooled.device_and_queue();
    let plan = every_class_scene()?;
    let mut target = create_render_target(device, queue, SIDE_EXTENT)?;
    submitted(&mut backend, queue, &mut target, &plan)?;
    queue.wait_until_idle()?;
    submitted(&mut backend, queue, &mut target, &plan)?;
    backend.retire_surface(target.key());
    assert!(matches!(
        calibration_of(&mut backend),
        Some(CalibrationState::Probing(ProbeLink {
            handle: Some(_),
            ..
        }))
    ));
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Err(std::sync::mpsc::SendError(())) = wake_tx.send(()) {
            log::debug!("test shader routing shutdown wake closed");
        }
    });
    backend.resources.routing.begin_shutdown(wake);
    while !backend
        .resources
        .routing
        .poll_shutdown(&mut backend.resources.pipelines)
    {
        wake_rx.recv()?;
    }
    assert!(backend.resources.routing.compiler.is_none());
    assert!(
        !backend
            .resources
            .routing
            .calibration
            .as_ref()
            .is_some_and(Calibration::has_running_probe)
    );
    Ok(())
}

#[test]
fn calibrated_costs_arriving_while_draining_are_published_and_reaped()
-> Result<(), DeviceTestFailure> {
    use crate::shader_calibration::ProbeWorker;
    use crate::shader_routing::probe_link::ProbeRun;
    use lavashell_actor::{mailbox, spawn_background};

    let (device, queue) = crate::test_device::open_isolated_test_device_and_queue()?;
    let properties = device.physical_device().properties();
    let key = CalibrationKey::of(&properties);
    let measured = MeasuredShaderCalibration::default();
    let store = CalibrationStore::new(key, measured.clone());
    let mut pipelines = Pipelines::new(
        lavashell_vulkan::PipelineCache::new(&device, None)?,
        &ProgramLayer::default(),
    )?;
    let cache_bytes = pipelines.cache_bytes()?;
    let (requests_tx, requests_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let keep_requests_open = requests_tx.clone();
    let worker_replies = replies_tx.clone();
    let worker_device = Arc::clone(&device);
    let handle = spawn_background("lavashell-test-probe-drain", requests_rx, move || {
        Ok(ProbeWorker::start(
            worker_device,
            cache_bytes,
            worker_replies,
            None,
        ))
    })
    .map_err(|failure| {
        drop(failure);
        DeviceTestFailure::Missing("spawned test probe worker")
    })?;
    let mut routing = ShaderRouting {
        partition: Arc::new(Partition::specialized()),
        compiler: None,
        calibration: Some(Calibration {
            store,
            state: CalibrationState::Probing(ProbeLink {
                requests: Some(requests_tx),
                replies: replies_rx,
                handle: Some(handle),
                run: ProbeRun::Active,
            }),
            reaping_probe: None,
            workloads: crate::FastHashMap::default(),
            app_frame_pace: AppFramePace::default(),
            frames_since_evaluation: 0,
        }),
        drawn_pipelines: None,
    };
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Err(std::sync::mpsc::SendError(())) = wake_tx.send(()) {
            log::debug!("test draining calibration wake closed");
        }
    });
    let expected_costs = smaller_groups_much_faster()?;
    replies_tx.deliver(ProbeReply::Calibrated {
        costs: expected_costs.clone(),
        pipeline_bytes: Vec::new(),
        built_pipelines: 0,
    })?;
    routing.begin_shutdown(wake);
    let done_before_exit = routing.poll_shutdown(&mut pipelines);
    let published = measured.take();
    let restored = published
        .as_deref()
        .map(|record| StoredCalibration::decode(record, &key));
    assert_eq!(
        restored,
        Some(Ok(StoredCalibration {
            costs: expected_costs,
            members: Partition::specialized().members(),
        }))
    );
    drop(keep_requests_open);
    drop(replies_tx);
    let mut finished = done_before_exit;
    while !finished {
        wake_rx.recv()?;
        finished = routing.poll_shutdown(&mut pipelines);
    }
    assert!(
        !routing
            .calibration
            .as_ref()
            .is_some_and(Calibration::has_running_probe)
    );
    queue.retire_device();
    Ok(())
}
