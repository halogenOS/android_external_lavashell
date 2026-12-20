// SPDX-License-Identifier: GPL-3.0-only
use super::StoredDrawnPipelines;
use crate::state::RendererState;
use crate::state::error::StartError;
use crate::state::tests::{
    RecordedEvents, RecordingControl, attach_recording, frame, registered, scene, setup,
    stop_cache_writer, surface,
};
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
    CacheEntry, CacheOutlets, CacheSlot, CacheStorage, CacheWriter, FrameOutcome, RendererSetup,
    RendererStart, SurfaceRenderer,
};
use lavashell_test_fixtures::tree_of_leaves;
use lavashell_vulkan::OfferedDrawnPipelines;

fn drawn_pipelines_store() -> Result<CacheStorage, TestError> {
    Ok(MemoryCacheStore::shared()?.storage())
}

fn offered_from(
    cache: &CacheStorage,
) -> Result<(StoredDrawnPipelines, OfferedDrawnPipelines), TestError> {
    let loaded = StoredDrawnPipelines::load(&RendererSetup {
        cache_store: Some(cache.clone()),
        ..setup()
    })
    .ok_or(TestError::Missing("a loaded drawn pipelines manifest"))?;
    let mut offered = OfferedDrawnPipelines::default();
    loaded.stored.offer(&mut offered);
    Ok((loaded.stored, offered))
}

fn start_writer(slot: &CacheSlot) -> Result<CacheWriter, TestError> {
    let stored = slot.read().ok().flatten();
    Ok(CacheWriter::start_on(
        &ActorHome::Threads,
        slot.clone(),
        stored,
        |failure| {
            drop(failure);
        },
    )?)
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

fn started_without_probes(
    cache: &CacheStorage,
) -> Result<(RendererState<RecordingControl>, CacheWriter), TestError> {
    let slot = cache.slot(CacheEntry::DrawnPipelines);
    let writer = start_writer(&slot)?;
    let mut cache_writers = CacheOutlets::default();
    if let Some(outlet) = crate::test_presenting::shared_pipeline_cache_outlet() {
        cache_writers.set(CacheEntry::PipelineCache, outlet);
    }
    if let Some(outlet) = writer.outlet() {
        cache_writers.set(CacheEntry::DrawnPipelines, outlet);
    }
    let setup = RendererSetup {
        cache_store: Some(cache.clone()),
        cache_writers,
        ..setup()
    };
    let mut state = RendererState::with_streams(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup,
        RendererStart::ReplacingALostDevice,
        None,
        |_| Ok(NoStreams::default()),
    )
    .map_err(StartError::into_state)?;
    attach_recording(&mut state, &RecordedEvents::default())?;
    Ok((state, writer))
}

fn draw_snapshot(
    state: &mut RendererState<RecordingControl>,
    sequence: u64,
    snapshot: &SceneSnapshot,
) -> Result<(), TestError> {
    let drawn = state.draw(
        surface()?,
        frame(sequence, &SurfaceState::default()),
        snapshot,
    )?;
    assert_eq!(drawn.outcome, FrameOutcome::Shown);
    Ok(())
}

#[test]
fn a_stored_manifest_is_offered_to_the_draw_backend() -> Result<(), TestError> {
    let cache = drawn_pipelines_store()?;
    let slot = cache.slot(CacheEntry::DrawnPipelines);
    slot.replace(b"an earlier manifest")?;
    let (stored, offered) = offered_from(&cache)?;
    assert_eq!(
        stored.bytes.as_deref(),
        Some(b"an earlier manifest".as_slice())
    );
    assert_eq!(offered.stored(), Some(b"an earlier manifest".as_slice()));
    Ok(())
}

#[test]
fn a_missing_manifest_entry_offers_no_manifest() -> Result<(), TestError> {
    let cache = drawn_pipelines_store()?;
    let (stored, offered) = offered_from(&cache)?;
    assert_eq!(stored.bytes, None);
    assert_eq!(offered.stored(), None);
    Ok(())
}

#[test]
fn a_manifest_recorded_before_a_frame_replaces_the_stored_one() -> Result<(), TestError> {
    let cache = drawn_pipelines_store()?;
    let slot = cache.slot(CacheEntry::DrawnPipelines);
    slot.replace(b"an earlier manifest")?;
    let mut writer = start_writer(&slot)?;
    let (stored, offered) = offered_from(&cache)?;
    let persisted = stored
        .open(&offered, writer.outlet().map(|outlet| outlet.writer()))
        .ok_or(TestError::Missing("a persisted drawn pipelines manifest"))?;
    offered.recorded().publish(b"a new manifest".to_vec());
    persisted.flush();
    assert_eq!(offered.recorded().take(), None);
    drop(persisted);
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(b"a new manifest".to_vec()));
    Ok(())
}

#[test]
fn a_manifest_recorded_after_the_last_frame_is_written_when_the_renderer_stops()
-> Result<(), TestError> {
    let cache = drawn_pipelines_store()?;
    let slot = cache.slot(CacheEntry::DrawnPipelines);
    let mut writer = start_writer(&slot)?;
    let (stored, offered) = offered_from(&cache)?;
    let persisted = stored
        .open(&offered, writer.outlet().map(|outlet| outlet.writer()))
        .ok_or(TestError::Missing("a persisted drawn pipelines manifest"))?;
    offered.recorded().publish(b"a new manifest".to_vec());
    drop(persisted);
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(b"a new manifest".to_vec()));
    Ok(())
}

#[test]
fn a_renderer_that_recorded_nothing_keeps_the_stored_manifest() -> Result<(), TestError> {
    let cache = drawn_pipelines_store()?;
    let slot = cache.slot(CacheEntry::DrawnPipelines);
    slot.replace(b"an earlier manifest")?;
    let mut writer = start_writer(&slot)?;
    let (stored, offered) = offered_from(&cache)?;
    drop(stored.open(&offered, writer.outlet().map(|outlet| outlet.writer())));
    assert!(matches!(
        stop_cache_writer(&mut writer),
        JoinAttempt::Ended(Ok(()))
    ));
    assert_eq!(slot.read()?, Some(b"an earlier manifest".to_vec()));
    Ok(())
}

#[test]
fn renderer_without_cache_store_does_not_wire_drawn_pipelines_persistence() -> Result<(), TestError>
{
    let state: RendererState<RecordingControl> = RendererState::new(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
    )?;
    assert!(state.drawn_pipelines.is_none());
    Ok(())
}

#[test]
fn renderer_persists_drawn_pipelines_and_reuses_manifest_across_restart() -> Result<(), TestError> {
    let store = MemoryCacheStore::shared()?;
    let cache = store.storage();
    let slot = cache.slot(CacheEntry::DrawnPipelines);
    let first_scene = scene()?;
    let second_scene = image_scene()?;

    let (mut first, mut first_writer) = started_without_probes(&cache)?;
    draw_snapshot(&mut first, 1, &first_scene)?;
    draw_snapshot(&mut first, 2, &second_scene)?;
    drop(first);
    assert!(matches!(
        stop_cache_writer(&mut first_writer),
        JoinAttempt::Ended(Ok(()))
    ));

    let persisted_manifest = slot
        .read()?
        .ok_or(TestError::Missing("persisted drawn pipelines manifest"))?;
    assert_ne!(persisted_manifest, Vec::new());

    let (mut second, mut second_writer) = started_without_probes(&cache)?;
    draw_snapshot(&mut second, 1, &first_scene)?;
    draw_snapshot(&mut second, 2, &second_scene)?;
    drop(second);
    assert!(matches!(
        stop_cache_writer(&mut second_writer),
        JoinAttempt::Ended(Ok(()))
    ));

    assert_eq!(slot.read()?, Some(persisted_manifest));

    slot.replace(b"corrupt manifest")?;
    let (mut third, mut third_writer) = started_without_probes(&cache)?;
    draw_snapshot(&mut third, 1, &first_scene)?;
    drop(third);
    assert!(matches!(
        stop_cache_writer(&mut third_writer),
        JoinAttempt::Ended(Ok(()))
    ));

    let replaced = slot
        .read()?
        .ok_or(TestError::Missing("replaced drawn pipelines manifest"))?;
    assert_ne!(replaced, b"corrupt manifest");
    Ok(())
}
