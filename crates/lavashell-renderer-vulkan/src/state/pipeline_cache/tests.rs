// SPDX-License-Identifier: GPL-3.0-only
use crate::state::tests::{
    RecordedEvents, RecordingControl, attach_recording, frame, registered, scene, setup,
    setup_without_cache, stop_cache_writer, surface,
};
use crate::state::{RendererState, StartError};
use crate::test_cache_store::MemoryCacheStore;
use crate::test_error::TestError;
use crate::{HeadlessPresentation, NoStreams};
use lavashell_actor::{ActorHome, JoinAttempt};
use lavashell_core::prelude::{
    DpExt, Image, ImageFit, PixelFormat, PixelSize, Rect, SceneSnapshot,
};
use lavashell_core::scene::tree::{Content, ImageLeaf};
use lavashell_core::surface::SurfaceState;
use lavashell_platform::{
    CacheEntry, CacheError, CacheOutlets, CacheSlot, CacheStorage, CacheWriter, FrameOutcome,
    RendererSetup, RendererStart, SurfaceRenderer,
};
use lavashell_test_fixtures::tree_of_leaves;
use std::sync::Arc;

fn started(setup: &RendererSetup) -> Result<RendererState<RecordingControl>, TestError> {
    let mut state = RendererState::with_streams(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        setup,
        RendererStart::ReplacingALostDevice,
        None,
        |_| Ok(NoStreams::default()),
    )
    .map_err(StartError::into_state)?;
    attach_recording(&mut state, &RecordedEvents::default())?;
    Ok(state)
}

fn draw_frame_of(
    state: &mut RendererState<RecordingControl>,
    snapshot: &SceneSnapshot,
) -> Result<(), TestError> {
    let drawn = state.draw(surface()?, frame(1, &SurfaceState::default()), snapshot)?;
    assert_eq!(drawn.outcome, FrameOutcome::Shown);
    Ok(())
}

fn draw_one_frame(state: &mut RendererState<RecordingControl>) -> Result<(), TestError> {
    draw_frame_of(state, &scene()?)
}

fn image_scene() -> Result<SceneSnapshot, TestError> {
    let image = Image::from_pixels(
        [u8::MAX; 4],
        PixelSize::new(1, 1),
        PixelFormat::StraightSrgbRgba8,
    )?;
    let whole = Rect::new(0.dp(), 0.dp(), 10.dp(), 10.dp());
    let shown = ImageLeaf::fitted(image, whole, ImageFit::Stretch, whole.size());
    Ok(tree_of_leaves([Content::Image(shown)])?.snapshot())
}

fn written_cache(
    store: &MemoryCacheStore,
    slot: &CacheSlot,
) -> Result<(Vec<u8>, usize), TestError> {
    let bytes = slot
        .read()?
        .ok_or(TestError::Missing("a written pipeline cache"))?;
    Ok((bytes, store.write_count_of(CacheEntry::PipelineCache)?))
}

fn setup_with(cache: &CacheStorage) -> Result<(RendererSetup, CacheWriter), TestError> {
    let slot = cache.slot(CacheEntry::PipelineCache);
    let stored = slot.read().ok().flatten();
    let writer = CacheWriter::start_on(&ActorHome::Threads, slot, stored, drop)?;
    let mut cache_writers = CacheOutlets::default();
    if let Some(outlet) = writer.outlet() {
        cache_writers.set(CacheEntry::PipelineCache, outlet);
    }
    Ok((
        RendererSetup {
            cache_store: Some(cache.clone()),
            cache_writers,
            ..setup()
        },
        writer,
    ))
}

fn pipeline_cache_of(cache: &CacheStorage) -> CacheSlot {
    cache.slot(CacheEntry::PipelineCache)
}

#[test]
fn a_frame_that_builds_pipelines_writes_the_cache_entry_while_the_renderer_runs()
-> Result<(), TestError> {
    let store = MemoryCacheStore::shared()?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let (renderer_setup, mut writer) = setup_with(&cache)?;
    let mut state = started(&renderer_setup)?;
    let cache_uuid = state.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut state)?;
    draw_one_frame(&mut state)?;
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    let (written, writes_while_running) = written_cache(&store, &slot)?;
    assert_eq!(writes_while_running, 1);
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    drop(state);
    let (unchanged, writes_after_stop) = written_cache(&store, &slot)?;
    assert_eq!(writes_after_stop, 1);
    assert_eq!(unchanged, written);
    Ok(())
}

#[test]
fn a_renderer_that_builds_no_pipeline_writes_no_cache_entry() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared()?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let (renderer_setup, mut writer) = setup_with(&cache)?;
    drop(started(&renderer_setup)?);
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, None);
    Ok(())
}

#[test]
fn a_renderer_without_a_cache_store_opens_no_pipeline_cache_writer() -> Result<(), TestError> {
    let mut state = started(&setup_without_cache())?;
    draw_one_frame(&mut state)?;
    drop(state);
    Ok(())
}

#[test]
fn a_renderer_started_over_the_cache_entry_of_an_earlier_renderer_keeps_a_cache_of_its_device()
-> Result<(), TestError> {
    let store = MemoryCacheStore::shared()?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let (first_setup, mut first_writer) = setup_with(&cache)?;
    let mut first = started(&first_setup)?;
    let cache_uuid = first.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut first)?;
    drop(first);
    assert!(matches!(
        stop_cache_writer(&mut first_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    let (second_setup, mut second_writer) = setup_with(&cache)?;
    let mut second = started(&second_setup)?;
    draw_one_frame(&mut second)?;
    drop(second);
    assert!(matches!(
        stop_cache_writer(&mut second_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    let (written, writes) = written_cache(&store, &slot)?;
    assert!(writes >= 1);
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    Ok(())
}

fn assert_started_over(
    store: &Arc<MemoryCacheStore>,
    cache: &CacheStorage,
) -> Result<(), TestError> {
    let slot = pipeline_cache_of(cache);
    let (renderer_setup, mut cache_writer) = setup_with(cache)?;
    let mut state = started(&renderer_setup)?;
    let cache_uuid = state.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut state)?;
    drop(state);
    assert!(matches!(
        stop_cache_writer(&mut cache_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    let (written, writes) = written_cache(store, &slot)?;
    assert!(writes >= 1);
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    Ok(())
}

#[test]
fn a_renderer_starts_over_a_pipeline_cache_entry_that_holds_no_cache() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared()?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    slot.replace(b"no pipeline cache")?;
    assert_started_over(&store, &cache)
}

#[test]
fn a_renderer_starts_over_a_corrupted_pipeline_cache_entry() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared()?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    store.set_raw(CacheEntry::PipelineCache, b"no pipeline cache".to_vec())?;
    assert!(matches!(slot.read(), Err(CacheError::Corrupted { .. })));
    assert_started_over(&store, &cache)
}

#[test]
fn after_a_failed_cache_write_only_a_frame_that_builds_a_pipeline_writes_the_cache_entry()
-> Result<(), TestError> {
    let baseline_store = MemoryCacheStore::shared()?;
    let baseline_cache = baseline_store.storage();
    let baseline_slot = pipeline_cache_of(&baseline_cache);
    let (baseline_setup, mut baseline_cache_writer) = setup_with(&baseline_cache)?;
    let mut baseline = started(&baseline_setup)?;
    draw_one_frame(&mut baseline)?;
    drop(baseline);
    assert!(matches!(
        stop_cache_writer(&mut baseline_cache_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    let (first_scene_written, baseline_writes) = written_cache(&baseline_store, &baseline_slot)?;
    assert_eq!(baseline_writes, 1);

    let same_frame_store = MemoryCacheStore::shared()?;
    same_frame_store.fail_next_writes(CacheEntry::PipelineCache, 2)?;
    let same_frame_cache = same_frame_store.storage();
    let same_frame_slot = pipeline_cache_of(&same_frame_cache);
    let (same_frame_setup, mut same_frame_writer) = setup_with(&same_frame_cache)?;
    let mut same_frame = started(&same_frame_setup)?;
    draw_one_frame(&mut same_frame)?;
    draw_one_frame(&mut same_frame)?;
    drop(same_frame);
    assert!(matches!(
        stop_cache_writer(&mut same_frame_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(
        same_frame_store.write_count_of(CacheEntry::PipelineCache)?,
        0
    );
    assert_eq!(
        same_frame_store.failed_write_count_of(CacheEntry::PipelineCache)?,
        2
    );
    assert_eq!(same_frame_slot.read()?, None);

    let store = MemoryCacheStore::shared()?;
    store.fail_next_writes(CacheEntry::PipelineCache, 1)?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let (renderer_setup, mut writer) = setup_with(&cache)?;
    let mut state = started(&renderer_setup)?;
    let cache_uuid = state.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut state)?;
    draw_one_frame(&mut state)?;
    draw_frame_of(&mut state, &image_scene()?)?;
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    let (written, writes_after_new_pipeline) = written_cache(&store, &slot)?;
    assert_eq!(writes_after_new_pipeline, 1);
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    assert_ne!(written, first_scene_written);
    drop(state);
    assert_eq!(store.write_count_of(CacheEntry::PipelineCache)?, 1);
    assert_eq!(store.failed_write_count_of(CacheEntry::PipelineCache)?, 1);
    Ok(())
}

#[test]
fn a_renderer_that_failed_to_write_the_cache_writes_it_when_it_stops() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared()?;
    store.fail_next_writes(CacheEntry::PipelineCache, 1)?;
    let cache = store.storage();
    let slot = pipeline_cache_of(&cache);
    let (renderer_setup, mut cache_writer) = setup_with(&cache)?;
    let mut state = started(&renderer_setup)?;
    let cache_uuid = state.gpu.device().physical_device().pipeline_cache_uuid();
    draw_one_frame(&mut state)?;
    drop(state);
    assert!(matches!(
        stop_cache_writer(&mut cache_writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(store.failed_write_count_of(CacheEntry::PipelineCache)?, 1);
    let (written, writes) = written_cache(&store, &slot)?;
    assert_eq!(writes, 1);
    assert_eq!(written.get(16..32), Some(cache_uuid.as_slice()));
    Ok(())
}
