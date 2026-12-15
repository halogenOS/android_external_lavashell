// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_draw::ProgramLayer;
use lavashell_test_draw_gpu::steps::{backdrop, blended, fades, reading};
use lavashell_vulkan::PipelineCache;
use std::sync::Weak;

const EXTENT: vk::Extent2D = vk::Extent2D {
    width: 64,
    height: 64,
};

fn pool_images(images: &SurfaceImages, format: TargetFormat) -> Vec<Weak<Image>> {
    let offscreen = images
        .offscreen_for(format)
        .map(|target| Arc::downgrade(target.image()));
    let fade_views = images
        .fade_views_for(format)
        .map(|target| Arc::downgrade(target.image()));
    let copy = images
        .copy_for(format)
        .map(|target| Arc::downgrade(target.image()));
    let scratch = images
        .scratch_for(format)
        .into_iter()
        .flatten()
        .map(|target| Arc::downgrade(target.resident.image()));
    offscreen
        .chain(fade_views)
        .chain(copy)
        .chain(scratch)
        .collect()
}

#[test]
fn surface_state_starts_without_a_working_root() -> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let state = SurfaceState::new(&device, EXTENT)?;
    assert!(matches!(state.root, ResidentRoot::Empty));
    assert_eq!(state.root.space(), ResidentRootSpace::Empty);
    Ok(())
}

#[test]
fn switching_format_in_surface_images_drops_the_inactive_format_pool()
-> Result<(), DeviceTestFailure> {
    let device = open_test_device()?;
    let pipelines = Pipelines::new(PipelineCache::new(&device, None)?, &ProgramLayer::default())?;
    let mut images = SurfaceImages::new(&device, EXTENT)?;
    let steps = [backdrop(fades([blended()]), reading())];

    images.prepare(&device, &pipelines, TargetFormat::Rgba16F, 1, &steps)?;
    assert_eq!(images.offscreen_for(TargetFormat::Rgba16F).count(), 1);
    assert_eq!(images.fade_views_for(TargetFormat::Rgba16F).count(), 1);
    assert!(images.copy_for(TargetFormat::Rgba16F).is_some());
    assert!(images.scratch_for(TargetFormat::Rgba16F).is_some());
    let f16_images = pool_images(&images, TargetFormat::Rgba16F);
    assert_eq!(f16_images.len(), 5);

    images.prepare(&device, &pipelines, TargetFormat::Rgba8Srgb, 1, &steps)?;
    assert_eq!(images.offscreen_for(TargetFormat::Rgba16F).count(), 0);
    assert_eq!(images.fade_views_for(TargetFormat::Rgba16F).count(), 0);
    assert!(images.copy_for(TargetFormat::Rgba16F).is_none());
    assert!(images.scratch_for(TargetFormat::Rgba16F).is_none());
    assert!(f16_images.iter().all(|weak| weak.upgrade().is_none()));

    assert_eq!(images.offscreen_for(TargetFormat::Rgba8Srgb).count(), 1);
    assert_eq!(images.fade_views_for(TargetFormat::Rgba8Srgb).count(), 1);
    assert!(images.copy_for(TargetFormat::Rgba8Srgb).is_some());
    let first_scratch = images
        .scratch_for(TargetFormat::Rgba8Srgb)
        .ok_or(DeviceTestFailure::Missing("sRGB blur scratch"))?;
    let first_scratch_images = [
        Arc::clone(first_scratch[0].resident.image()),
        Arc::clone(first_scratch[1].resident.image()),
    ];

    images.prepare(&device, &pipelines, TargetFormat::Rgba8Srgb, 1, &steps)?;
    let reused_scratch = images
        .scratch_for(TargetFormat::Rgba8Srgb)
        .ok_or(DeviceTestFailure::Missing("reused sRGB blur scratch"))?;
    assert!(Arc::ptr_eq(
        &first_scratch_images[0],
        reused_scratch[0].resident.image(),
    ));
    assert!(Arc::ptr_eq(
        &first_scratch_images[1],
        reused_scratch[1].resident.image(),
    ));
    drop(first_scratch_images);

    let srgb_images = pool_images(&images, TargetFormat::Rgba8Srgb);
    assert_eq!(srgb_images.len(), 5);

    images.prepare(&device, &pipelines, TargetFormat::Rgba16F, 0, &[])?;
    assert_eq!(images.offscreen_for(TargetFormat::Rgba8Srgb).count(), 0);
    assert!(images.scratch_for(TargetFormat::Rgba8Srgb).is_none());
    assert!(srgb_images.iter().all(|weak| weak.upgrade().is_none()));
    Ok(())
}
