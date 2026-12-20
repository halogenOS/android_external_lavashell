// SPDX-License-Identifier: GPL-3.0-only
use crate::test_error::TestError;
use crate::vulkan::{HeadlessPresentation, PresentingBackend, VulkanRenderer};
use lavashell_actor::{ActorHome, SpawnError};
use lavashell_draw::select_backend;
use lavashell_platform::{CacheEntry, CacheOutlet, CacheStorage, CacheStore, CacheWriter};
use lavashell_store::Store;
use lavashell_vulkan::{OfferedDevice, OfferedPipelineCache};
use std::convert::Infallible;
use std::sync::{Arc, OnceLock};

struct MemoryOnlyPipelineStore;

impl CacheStore for MemoryOnlyPipelineStore {
    type Error = Infallible;

    fn read(&self, _entry: CacheEntry) -> Result<Option<Vec<u8>>, Self::Error> {
        Ok(None)
    }

    fn write(&self, _entry: CacheEntry, _bytes: &[u8]) -> Result<(), Self::Error> {
        Ok(())
    }
}

pub(crate) fn shared_pipeline_cache_outlet() -> Option<CacheOutlet> {
    static WRITER: OnceLock<Result<CacheWriter, SpawnError<Infallible>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let slot =
            CacheStorage::new(Arc::new(MemoryOnlyPipelineStore)).slot(CacheEntry::PipelineCache);
        CacheWriter::start_on(&ActorHome::Threads, slot, None, |error| {
            log::error!("test shared pipeline cache write failed: {error}");
        })
    });
    let writer = match writer {
        Ok(writer) => writer,
        Err(error) => {
            assert!(
                writer.is_ok(),
                "starting the test shared pipeline cache writer failed: {error}"
            );
            return None;
        }
    };
    let outlet = writer.outlet();
    assert!(
        outlet.is_some(),
        "test shared pipeline cache writer has no active outlet"
    );
    outlet
}

pub(crate) fn offer_shared_pipeline_cache(offered: &mut Store) {
    let Some(outlet) = shared_pipeline_cache_outlet() else {
        return;
    };
    offered.layer(|layer: &mut OfferedPipelineCache| {
        if let Some(bytes) = outlet.latest_bytes() {
            layer.offer(bytes);
        }
        layer.offer_writer(outlet.writer());
    });
}

fn registered_draw_backend() -> Store {
    let mut registered = Store::default();
    lavashell_draw_vulkan::register::register(&mut registered);
    registered
}

pub(crate) fn drawing_renderer(
    presentation: &HeadlessPresentation,
) -> Result<VulkanRenderer, TestError> {
    Ok(VulkanRenderer::new(
        presentation,
        &registered_draw_backend(),
    )?)
}

pub(crate) fn presenting_backend(
    gpu: &VulkanRenderer,
) -> Result<Box<PresentingBackend>, TestError> {
    let mut offered = Store::default();
    offered.layer(|layer: &mut OfferedDevice| layer.offer(Arc::clone(gpu.device())));
    offer_shared_pipeline_cache(&mut offered);
    Ok(select_backend::<PresentingBackend>(&registered_draw_backend(), &offered)?.value)
}
