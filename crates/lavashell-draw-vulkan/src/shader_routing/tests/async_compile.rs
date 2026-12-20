// SPDX-License-Identifier: GPL-3.0-only
mod coordination;

use super::super::*;
use super::{
    SIDE, SIDE_EXTENT, awaited, calibration_of, drawn, rounded, solid,
    without_a_stored_calibration, working,
};
use crate::VulkanDrawBackend;
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat};
use crate::test_device::{DeviceTestFailure, new_draw_backend, open_test_device};
use ash::vk;
use lavashell_draw::{
    BlendMode, Clip, ClipShape, ClipSide, ExecutionPlan, FramePlanner, FrameSession, PixelExtent,
    PixelRect, ProgramLayer, RoundedRect, WorkingColor,
};
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, ShaderGroup};
use lavashell_test_vulkan::record_pipeline_cache_bytes;
use lavashell_vulkan::{
    Commands, Device, DeviceQueue, Image, ImageDescription, RenderTarget, ShaderProbes,
};
use std::sync::Arc;

pub(super) fn rect_scene() -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    let sharp = RoundedRect::sharp(PixelRect::from_edges(8.0, 8.0, 64.0, 48.0)?);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(sharp, solid(220, 60, 40, 200));
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

pub(super) fn clipped_scene() -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    let card = RoundedRect::sharp(PixelRect::from_edges(10.5, 12.25, 70.75, 58.5)?);
    let cutout = Clip {
        shape: ClipShape::RoundedRect(rounded([30.0, 20.0, 60.0, 48.0], 8.0)?),
        side: ClipSide::Outside,
    };
    draft.draw(|leaf| {
        leaf.clipped(cutout, |inside| {
            inside.fill_rounded_rect(card, solid(60, 160, 220, 180));
        });
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

pub(super) const fn shape_key(group: ShaderGroup, format: TargetFormat) -> PipelineKey {
    PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        group,
        format,
    )
}

fn create_srgb_render_target(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
) -> Result<RenderTarget, DeviceTestFailure> {
    let image = Image::new(
        device,
        &ImageDescription {
            format: TargetFormat::Rgba8Srgb.color_format().format(),
            extent: SIDE_EXTENT,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        },
    )?;
    let resting = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    let mut recording = Commands::new(device)?.record()?;
    recording.discard(&image, resting)?;
    let (created, target) = (recording.finish()?).submit_as_render_target(
        queue,
        &image,
        resting,
        TargetFormat::Rgba8Srgb.color_space(),
    )?;
    drop(queue.wait_for(created)?);
    Ok(target)
}

pub(super) fn drive_until_compiled(
    backend: &mut VulkanDrawBackend,
    keys: &[PipelineKey],
    mut draw_once: impl FnMut(&mut VulkanDrawBackend) -> Result<(), DeviceTestFailure>,
) -> Result<(), DeviceTestFailure> {
    while keys
        .iter()
        .any(|&key| !backend.resources.pipelines.is_built(key))
    {
        assert!(backend.resources.routing.compiles_asynchronously());
        assert!(
            backend
                .resources
                .routing
                .compiler
                .as_ref()
                .is_some_and(AsyncCompiler::has_in_flight)
        );
        draw_once(backend)?;
    }
    Ok(())
}

#[test]
fn unbuilt_specialized_pipeline_builds_directly_without_superset_and_falls_back_to_built_superset()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let mut reference = VulkanDrawBackend::probing(Pipelines::new(
        pooled.seed_pipeline_cache()?,
        &ProgramLayer::default(),
    )?)?;
    reference.route_by(Arc::new(Partition::full()));
    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let expected_rect = working(&mut reference, pooled.queue(), &rect_plan)?;
    let expected_clipped = working(&mut reference, pooled.queue(), &clipped_plan)?;
    record_pipeline_cache_bytes(reference.pipelines().cache_bytes()?);

    let mut backend = without_a_stored_calibration(&mut pooled, ShaderProbes::Allowed)?;
    let queue = pooled.queue();
    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    let clipped_key = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba16F);

    assert_eq!(
        working(&mut backend, queue, &clipped_plan)?,
        expected_clipped
    );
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
    let built_before_rects = backend.resources.pipelines.pipelines_built();

    assert_eq!(working(&mut backend, queue, &rect_plan)?, expected_rect);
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

    drive_until_compiled(&mut backend, &[rects_key], |backend| {
        drawn(backend, queue, &clipped_plan)
    })?;
    assert!(backend.resources.pipelines.is_built(rects_key));
    assert!(!backend.resources.pipelines.is_built(full_key));
    assert_eq!(
        backend.resources.pipelines.pipelines_built(),
        built_before_rects + 1
    );
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    assert_eq!(working(&mut backend, queue, &rect_plan)?, expected_rect);
    assert_eq!(
        working(&mut backend, queue, &clipped_plan)?,
        expected_clipped
    );
    Ok(())
}

#[test]
fn srgb_direct_target_builds_specialized_directly_and_falls_back_to_built_superset_asynchronously()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let mut backend = new_draw_backend(&mut pooled)?;
    let (device, queue) = pooled.device_and_queue();
    let mut target = create_srgb_render_target(device, queue)?;
    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let full_srgb = shape_key(ShaderGroup::full(), TargetFormat::Rgba8Srgb);
    let rects_srgb = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba8Srgb);
    let clipped_srgb = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba8Srgb);

    awaited(&mut backend, queue, &mut target, &clipped_plan)?;
    assert!(backend.resources.pipelines.is_built(clipped_srgb));
    assert!(!backend.resources.pipelines.is_built(full_srgb));
    assert!(!backend.resources.pipelines.is_built(rects_srgb));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    let built_before_rects = backend.resources.pipelines.pipelines_built();

    awaited(&mut backend, queue, &mut target, &rect_plan)?;
    assert!(!backend.resources.pipelines.is_built(rects_srgb));
    assert!(!backend.resources.pipelines.is_built(full_srgb));
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| compiler.is_in_flight(rects_srgb))
    );

    drive_until_compiled(&mut backend, &[rects_srgb], |backend| {
        awaited(backend, queue, &mut target, &clipped_plan)
    })?;
    backend.retire_surface(target.key());
    assert!(backend.resources.pipelines.is_built(rects_srgb));
    assert!(!backend.resources.pipelines.is_built(full_srgb));
    assert_eq!(
        backend.resources.pipelines.pipelines_built(),
        built_before_rects + 1
    );
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    Ok(())
}

#[test]
fn forbidden_probes_and_new_backend_compile_asynchronously_without_probing()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    let clipped_key = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba16F);

    let backends = [
        without_a_stored_calibration(&mut pooled, ShaderProbes::Forbidden)?,
        new_draw_backend(&mut pooled)?,
    ];
    let queue = pooled.queue();
    for mut backend in backends {
        assert!(backend.resources.routing.compiles_asynchronously());
        assert!(calibration_of(&mut backend).is_none());

        let clipped_frame = working(&mut backend, queue, &clipped_plan)?;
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
        assert!(calibration_of(&mut backend).is_none());

        let built_before_rects = backend.resources.pipelines.pipelines_built();
        let rect_fallback = working(&mut backend, queue, &rect_plan)?;
        assert!(!backend.resources.pipelines.is_built(rects_key));
        assert!(!backend.resources.pipelines.is_built(full_key));

        drive_until_compiled(&mut backend, &[rects_key], |backend| {
            drawn(backend, queue, &clipped_plan)
        })?;
        assert_eq!(working(&mut backend, queue, &rect_plan)?, rect_fallback);
        assert_eq!(working(&mut backend, queue, &clipped_plan)?, clipped_frame);
        assert!(backend.resources.pipelines.is_built(rects_key));
        assert!(!backend.resources.pipelines.is_built(full_key));
        assert_eq!(
            backend.resources.pipelines.pipelines_built(),
            built_before_rects + 1
        );
        assert!(calibration_of(&mut backend).is_none());
    }
    Ok(())
}

#[test]
fn probing_backend_uses_fixed_routing_and_builds_specialized_pipelines_synchronously()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let cache = pooled.seed_pipeline_cache()?;
    let mut backend = VulkanDrawBackend::probing(Pipelines::new(cache, &ProgramLayer::default())?)?;
    assert!(!backend.resources.routing.compiles_asynchronously());
    assert!(backend.resources.routing.compiler.is_none());

    let rect_plan = rect_scene()?;
    let full_key = shape_key(ShaderGroup::full(), TargetFormat::Rgba16F);
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);

    drawn(&mut backend, pooled.queue(), &rect_plan)?;
    record_pipeline_cache_bytes(backend.pipelines().cache_bytes()?);
    assert!(backend.resources.pipelines.is_built(rects_key));
    assert!(!backend.resources.pipelines.is_built(full_key));
    assert!(backend.resources.routing.compiler.is_none());
    Ok(())
}
