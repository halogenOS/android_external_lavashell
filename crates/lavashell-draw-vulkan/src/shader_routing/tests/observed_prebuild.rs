// SPDX-License-Identifier: GPL-3.0-only
use super::async_compile::{clipped_scene, drive_until_compiled, rect_scene, shape_key};
use super::{SIDE_EXTENT, awaited, drawn, working};
use crate::device_record::DeviceRecordKey;
use crate::drawn_pipelines::{
    DrawnPipelinesDefect, DrawnPipelinesStore, PersistablePipelineKey, decode_manifest,
};
use crate::pipelines::{PipelineKey, TargetFormat};
use crate::test_device::{DeviceTestFailure, create_render_target, open_test_device};
use crate::{BackendStores, VulkanDrawBackend};
use lavashell_draw::{BlendMode, ProgramLayer};
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, Partition};
use lavashell_test_vulkan::pipeline_cache_outlet;
use lavashell_vulkan::{PipelineCache, RecordedDrawnPipelines};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum ObservedPrebuildTestError {
    #[error(transparent)]
    Device(#[from] DeviceTestFailure),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Backend(#[from] crate::VulkanDrawError),
    #[error(transparent)]
    Draw(#[from] lavashell_draw::DrawError),
    #[error(transparent)]
    Manifest(#[from] DrawnPipelinesDefect),
}

fn backend_with_manifest(
    cache: PipelineCache,
    stored: Option<&[u8]>,
    recorded: RecordedDrawnPipelines,
) -> Result<VulkanDrawBackend, ObservedPrebuildTestError> {
    let key = DeviceRecordKey::of(&cache.device().physical_device().properties());
    let store = DrawnPipelinesStore::restore(key, stored, recorded);
    Ok(VulkanDrawBackend::with_stores(
        cache,
        &ProgramLayer::default(),
        BackendStores {
            pipeline_cache: Some(pipeline_cache_outlet()),
            calibration: None,
            drawn_pipelines: Some(store),
        },
    )?)
}

#[test]
fn observed_pipelines_skip_frame_one_duplicates_and_prebuild_post_frame_one_keys()
-> Result<(), ObservedPrebuildTestError> {
    let mut pooled = open_test_device()?;
    let key = DeviceRecordKey::of(&pooled.physical_device().properties());
    let first_cache = pooled.seed_pipeline_cache()?;
    let recorded = RecordedDrawnPipelines::default();
    let mut first_backend = backend_with_manifest(first_cache, None, recorded.clone())?;

    let rect_plan = rect_scene()?;
    let clipped_plan = clipped_scene()?;
    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    let clipped_key = shape_key(MenuGroup::Clipped.group(), TargetFormat::Rgba16F);

    let first_rect_pixels = working(&mut first_backend, pooled.queue(), &rect_plan)?;
    let first_clipped_pixels = working(&mut first_backend, pooled.queue(), &clipped_plan)?;
    let published = recorded.take().ok_or(DeviceTestFailure::Missing(
        "published drawn pipelines manifest",
    ))?;
    let expected_keys: Vec<PipelineKey> = decode_manifest(&published, &key)?
        .into_iter()
        .map(PipelineKey::from)
        .collect();
    assert!(expected_keys.contains(&rects_key));
    assert!(expected_keys.contains(&clipped_key));

    assert_eq!(
        working(&mut first_backend, pooled.queue(), &rect_plan)?,
        first_rect_pixels
    );
    assert_eq!(
        working(&mut first_backend, pooled.queue(), &clipped_plan)?,
        first_clipped_pixels
    );
    assert_eq!(recorded.take(), None);

    let second_cache = pooled.seed_pipeline_cache()?;
    let second_recorded = RecordedDrawnPipelines::default();
    let mut second_backend =
        backend_with_manifest(second_cache, Some(&published), second_recorded.clone())?;

    assert!(!second_backend.resources.pipelines.is_built(rects_key));
    assert!(!second_backend.resources.pipelines.is_built(clipped_key));
    assert_eq!(second_backend.pipelines().pipelines_built(), 0);
    assert!(
        second_backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );

    let (device, queue) = pooled.device_and_queue();
    let mut target = create_render_target(device, queue, SIDE_EXTENT)?;
    awaited(&mut second_backend, queue, &mut target, &rect_plan)?;
    assert!(second_backend.resources.pipelines.is_built(rects_key));
    assert!(!second_backend.resources.pipelines.is_built(clipped_key));
    assert!(
        second_backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(
                |compiler| !compiler.is_in_flight(rects_key) && compiler.is_in_flight(clipped_key)
            )
    );
    let built_after_frame_one = second_backend.pipelines().pipelines_built();

    drive_until_compiled(&mut second_backend, &[clipped_key], |backend| {
        awaited(backend, queue, &mut target, &rect_plan)
    })?;
    second_backend.retire_surface(target.key());

    for &pipeline_key in &expected_keys {
        assert!(second_backend.resources.pipelines.is_built(pipeline_key));
    }
    assert!(
        second_backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );
    assert_eq!(
        second_backend.pipelines().pipelines_built(),
        built_after_frame_one + 1
    );
    assert_eq!(second_recorded.take(), None);

    let built_before_clipped = second_backend.pipelines().pipelines_built();
    let second_clipped_pixels = working(&mut second_backend, queue, &clipped_plan)?;
    assert_eq!(second_clipped_pixels, first_clipped_pixels);
    assert_eq!(
        second_backend.pipelines().pipelines_built(),
        built_before_clipped
    );
    assert_eq!(second_recorded.take(), None);
    Ok(())
}

#[test]
fn corrupt_stored_manifest_is_ignored_at_startup_and_replaced_once_a_frame_draws()
-> Result<(), ObservedPrebuildTestError> {
    let mut pooled = open_test_device()?;
    let key = DeviceRecordKey::of(&pooled.physical_device().properties());
    let recorded = RecordedDrawnPipelines::default();
    let cache = pooled.seed_pipeline_cache()?;
    let mut backend = backend_with_manifest(cache, Some(b"corrupt manifest"), recorded.clone())?;
    assert!(
        backend
            .resources
            .routing
            .compiler
            .as_ref()
            .is_some_and(|compiler| !compiler.has_in_flight())
    );

    let plan = clipped_scene()?;
    let first_pixels = working(&mut backend, pooled.queue(), &plan)?;
    let second_pixels = working(&mut backend, pooled.queue(), &plan)?;
    assert_eq!(first_pixels, second_pixels);
    let published = recorded
        .take()
        .ok_or(DeviceTestFailure::Missing("replacement manifest"))?;
    let decoded = decode_manifest(&published, &key)?;
    assert_ne!(decoded, []);
    Ok(())
}

#[test]
fn adopted_unrendered_pipelines_are_not_recorded_and_partition_changes_prune_stale_keys()
-> Result<(), ObservedPrebuildTestError> {
    let mut pooled = open_test_device()?;
    let key = DeviceRecordKey::of(&pooled.physical_device().properties());
    let cache = pooled.seed_pipeline_cache()?;
    let recorded = RecordedDrawnPipelines::default();
    let mut backend = backend_with_manifest(cache, None, recorded.clone())?;

    let rects_key = shape_key(MenuGroup::Rects.group(), TargetFormat::Rgba16F);
    let unrendered_key = PipelineKey::Draw(
        Brushing::Image,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        MenuGroup::Clipped.group(),
        TargetFormat::Rgba16F,
    );
    let worker_cache = backend.resources.pipelines.worker_cache()?;
    let mut helper_pipelines = backend.resources.pipelines.sharing_shapes(worker_cache);
    let mut modules = crate::FastHashMap::default();
    let adopted = helper_pipelines.prepare_with_modules(unrendered_key, &mut modules)?;
    backend
        .resources
        .pipelines
        .adopt(vec![(unrendered_key, adopted)]);
    backend
        .resources
        .routing
        .start_frame(&mut backend.resources.pipelines);
    assert_eq!(recorded.take(), None);

    drawn(&mut backend, pooled.queue(), &rect_scene()?)?;
    let published = recorded
        .take()
        .ok_or(DeviceTestFailure::Missing("manifest after drawing rect"))?;
    let decoded = decode_manifest(&published, &key)?;
    assert!(
        decoded.contains(
            &PersistablePipelineKey::try_from(rects_key)
                .ok()
                .ok_or(DeviceTestFailure::Missing("persistable rect key"))?
        )
    );
    assert!(
        !decoded.contains(
            &PersistablePipelineKey::try_from(unrendered_key)
                .ok()
                .ok_or(DeviceTestFailure::Missing("persistable unrendered key"))?
        )
    );

    backend.route_by(Arc::new(Partition::full()));
    drawn(&mut backend, pooled.queue(), &rect_scene()?)?;
    let pruned = recorded.take().ok_or(DeviceTestFailure::Missing(
        "manifest after switching to full partition",
    ))?;
    let decoded_full = decode_manifest(&pruned, &key)?;
    assert!(
        !decoded_full.contains(
            &PersistablePipelineKey::try_from(rects_key)
                .ok()
                .ok_or(DeviceTestFailure::Missing("persistable rect key"))?
        )
    );
    Ok(())
}
