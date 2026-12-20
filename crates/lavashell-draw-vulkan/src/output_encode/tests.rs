// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_device::{
    DeviceTestFailure, create_hosted_target, create_render_target, open_test_device,
    with_presenting_target,
};
use lavashell_draw::ProgramLayer;
use lavashell_test_vulkan::record_pipeline_cache_bytes;
use lavashell_vulkan::Commands;

fn encode_load(
    device: &Arc<Device>,
    target: &RenderTarget,
) -> Result<AttachmentLoad, DeviceTestFailure> {
    let output = OutputImage::of(target, device)?;
    let pass = EncodePasses::default().pass(device, &output)?;
    Ok(pass.attachment().load)
}

fn extent() -> vk::Extent2D {
    vk::Extent2D {
        width: 4,
        height: 4,
    }
}

#[test]
fn an_encode_loads_the_pixels_of_a_target_that_keeps_them() -> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let (device, queue) = pooled.device_and_queue();
    let kept = create_render_target(device, queue, extent())?;
    assert_eq!(encode_load(device, &kept)?, AttachmentLoad::Load);
    Ok(())
}

#[test]
fn an_encode_leaves_the_pixels_of_a_hosted_target_unloaded() -> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let (device, queue) = pooled.device_and_queue();
    let hosted = create_hosted_target(device, queue, extent())?;
    assert_eq!(encode_load(device, &hosted)?, AttachmentLoad::DontCare);
    Ok(())
}

#[test]
fn an_encode_leaves_the_pixels_of_an_acquired_swapchain_image_unloaded()
-> Result<(), DeviceTestFailure> {
    let load = with_presenting_target(|device, acquired| {
        assert!(!acquired.keeps_its_pixels());
        encode_load(device, acquired)
    })?;
    assert_eq!(load, AttachmentLoad::DontCare);
    Ok(())
}

#[test]
fn targets_of_one_format_that_keep_and_replace_their_pixels_share_one_encode_pipeline()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let (device, queue) = pooled.device_and_queue();
    let kept = OutputImage::of(&create_render_target(device, queue, extent())?, device)?;
    let hosted = OutputImage::of(&create_hosted_target(device, queue, extent())?, device)?;
    assert_eq!(kept.encoding(), hosted.encoding());
    let mut passes = EncodePasses::default();
    let (kept_pass, hosted_pass) = (passes.pass(device, &kept)?, passes.pass(device, &hosted)?);
    assert!(!Arc::ptr_eq(&kept_pass, &hosted_pass));
    assert!(Arc::ptr_eq(&passes.pass(device, &hosted)?, &hosted_pass));
    Ok(())
}

#[test]
fn working_root_owns_its_encode_descriptor_and_releases_it_on_drop() -> Result<(), DeviceTestFailure>
{
    let mut pooled = open_test_device()?;
    let mut pipelines = Pipelines::new(pooled.seed_pipeline_cache()?, &ProgramLayer::default())?;
    let (device, queue) = pooled.device_and_queue();
    let target = create_render_target(device, queue, extent())?;
    let output_image = OutputImage::of(&target, device)?;
    pipelines.prepare([output_image.encoding()])?;
    record_pipeline_cache_bytes(pipelines.cache_bytes()?);
    let region = PixelRange {
        columns: 0..4,
        rows: 0..4,
    };
    let mut surface_output = SurfaceOutput::default();

    let first = WorkingRoot::new(device, &pipelines, extent())?;
    let first_image = Arc::downgrade(first.resident().image());
    let first_descriptor = Arc::downgrade(first.encode_set());
    let mut recording = Commands::new(device)?.record()?;
    recording.track_resident(queue, first.resident())?;
    recording.track_render_target(&target)?;
    recording.transition(first.resident().image(), SAMPLED)?;
    surface_output.record(
        &mut recording,
        &pipelines,
        &first,
        &target,
        &output_image,
        &region,
    )?;
    surface_output.record(
        &mut recording,
        &pipelines,
        &first,
        &target,
        &output_image,
        &region,
    )?;
    drop((first, recording));
    assert!(first_image.upgrade().is_none());
    assert!(first_descriptor.upgrade().is_none());

    let second = WorkingRoot::new(device, &pipelines, extent())?;
    let mut recording = Commands::new(device)?.record()?;
    recording.track_resident(queue, second.resident())?;
    recording.track_render_target(&target)?;
    recording.transition(second.resident().image(), SAMPLED)?;
    surface_output.record(
        &mut recording,
        &pipelines,
        &second,
        &target,
        &output_image,
        &region,
    )?;
    Ok(())
}
