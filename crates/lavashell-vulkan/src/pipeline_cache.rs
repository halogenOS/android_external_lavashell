// SPDX-License-Identifier: GPL-3.0-only
use crate::{Device, Error};
use ash::vk;
use lavashell_actor::Outlet;
use std::cell::Cell;
use std::marker::PhantomData;
use std::num::NonZeroUsize;
use std::sync::Arc;

pub struct PipelineCache {
    device: Arc<Device>,
    handle: vk::PipelineCache,
    _unshared: PhantomData<Cell<()>>,
}

pub struct WorkerPipelineCache {
    device: Arc<Device>,
    handle: vk::PipelineCache,
}

#[derive(Clone, Copy)]
pub enum PipelineCacheRef<'a> {
    Owned(&'a PipelineCache),
    Worker(&'a WorkerPipelineCache),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipelineCacheMerge {
    Merged,
    NothingBuilt,
    IncompatibleDevice,
}

#[derive(Default)]
pub struct OfferedPipelineCache {
    initial: Option<Vec<u8>>,
    writer: Option<Outlet<Vec<u8>>>,
}

fn create_handle(device: &Device, initial: Option<&[u8]>) -> Result<vk::PipelineCache, Error> {
    let properties = device.physical_device().properties();
    let matching = initial.filter(|bytes| written_for(bytes, &properties));
    let info = vk::PipelineCacheCreateInfo::default().initial_data(matching.unwrap_or_default());
    // SAFETY: ash 0.38 offers vkCreatePipelineCache only as an unsafe function. The device is live.
    // The initial bytes are passed only when their header names the vendor, the device and the
    // pipeline-cache UUID of this device, the header that drivers check before they read the rest.
    // `VK_PIPELINE_CACHE_CREATE_EXTERNALLY_SYNCHRONIZED` is never set. The bytes exist through the call.
    unsafe { device.ash().create_pipeline_cache(&info, None) }.map_err(Error::CreatePipelineCache)
}

impl PipelineCache {
    pub fn new(device: &Arc<Device>, initial: Option<&[u8]>) -> Result<Self, Error> {
        let handle = create_handle(device, initial)?;
        Ok(Self {
            device: Arc::clone(device),
            handle,
            _unshared: PhantomData,
        })
    }

    pub fn bytes(&self) -> Result<Vec<u8>, Error> {
        // SAFETY: ash 0.38 offers vkGetPipelineCacheData only as an unsafe function. The cache belongs to the live
        // device and is single-owner (`!Sync`), so no concurrent `&mut self` merge into `self.handle` can run.
        unsafe { self.device.ash().get_pipeline_cache_data(self.handle) }
            .map_err(Error::PipelineCacheData)
    }

    fn worker_copy_from_bytes(&self, bytes: &[u8]) -> Result<Arc<WorkerPipelineCache>, Error> {
        WorkerPipelineCache::new(&self.device, Some(bytes))
    }

    pub fn worker_copy(&self) -> Result<Arc<WorkerPipelineCache>, Error> {
        let bytes = self.bytes()?;
        self.worker_copy_from_bytes(&bytes)
    }

    pub fn worker_copies(
        &self,
        count: NonZeroUsize,
    ) -> Result<Vec<Arc<WorkerPipelineCache>>, Error> {
        let bytes = self.bytes()?;
        std::iter::repeat_with(|| self.worker_copy_from_bytes(&bytes))
            .take(count.get())
            .collect()
    }

    pub fn merge_from(&mut self, source: &WorkerPipelineCache) -> Result<(), Error> {
        self.device.require_same_device(&source.device)?;
        // SAFETY: ash 0.38 offers vkMergePipelineCaches only as an unsafe function. `source` is a
        // `WorkerPipelineCache` created separately on the same live device without
        // `EXTERNALLY_SYNCHRONIZED`, so `self.handle` is never among the sources (satisfying
        // VUID-vkMergePipelineCaches-dstCache-00770) and the driver synchronizes reads of `source`.
        // `&mut self` grants exclusive access to `self.handle`, satisfying external synchronization
        // of the destination cache.
        unsafe {
            self.device
                .ash()
                .merge_pipeline_caches(self.handle, &[source.handle])
        }
        .map_err(Error::MergePipelineCaches)
    }

    pub fn merge_bytes(&mut self, bytes: &[u8]) -> Result<PipelineCacheMerge, Error> {
        if bytes.is_empty() {
            return Ok(PipelineCacheMerge::NothingBuilt);
        }
        let properties = self.device.physical_device().properties();
        if !written_for(bytes, &properties) {
            return Ok(PipelineCacheMerge::IncompatibleDevice);
        }
        let source = Self::new(&self.device, Some(bytes))?;
        // SAFETY: ash 0.38 offers vkMergePipelineCaches only as an unsafe function. `source` was created on the same
        // live device just above and is distinct from `self` (VUID-vkMergePipelineCaches-dstCache-00770).
        // `&mut self` grants exclusive access to `self.handle`, satisfying external synchronization of the
        // destination cache, and `source` is local to this call.
        let merged = unsafe {
            self.device
                .ash()
                .merge_pipeline_caches(self.handle, &[source.handle])
        };
        drop(source);
        merged.map_err(Error::MergePipelineCaches)?;
        Ok(PipelineCacheMerge::Merged)
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    #[must_use]
    pub const fn cache_ref(&self) -> PipelineCacheRef<'_> {
        PipelineCacheRef::Owned(self)
    }
}

impl Drop for PipelineCache {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyPipelineCache only as an unsafe function. The cache belongs to the live
        // device. Pipeline creation borrows the cache, so no creation that uses it runs when it drops.
        unsafe { self.device.ash().destroy_pipeline_cache(self.handle, None) };
    }
}

impl WorkerPipelineCache {
    fn new(device: &Arc<Device>, initial: Option<&[u8]>) -> Result<Arc<Self>, Error> {
        let handle = create_handle(device, initial)?;
        Ok(Arc::new(Self {
            device: Arc::clone(device),
            handle,
        }))
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    #[must_use]
    pub const fn cache_ref(&self) -> PipelineCacheRef<'_> {
        PipelineCacheRef::Worker(self)
    }
}

impl Drop for WorkerPipelineCache {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyPipelineCache only as an unsafe function. The cache belongs to the live
        // device. Every pipeline creation and merge borrows this `Arc`, so none runs when the last `Arc` drops.
        unsafe { self.device.ash().destroy_pipeline_cache(self.handle, None) };
    }
}

impl<'a> PipelineCacheRef<'a> {
    #[must_use]
    pub fn device(self) -> &'a Arc<Device> {
        match self {
            Self::Owned(cache) => cache.device(),
            Self::Worker(cache) => cache.device(),
        }
    }

    pub(crate) const fn handle(self) -> vk::PipelineCache {
        match self {
            Self::Owned(cache) => cache.handle,
            Self::Worker(cache) => cache.handle,
        }
    }
}

impl<'a> From<&'a PipelineCache> for PipelineCacheRef<'a> {
    fn from(cache: &'a PipelineCache) -> Self {
        Self::Owned(cache)
    }
}

impl<'a> From<&'a WorkerPipelineCache> for PipelineCacheRef<'a> {
    fn from(cache: &'a WorkerPipelineCache) -> Self {
        Self::Worker(cache)
    }
}

impl OfferedPipelineCache {
    pub fn offer(&mut self, bytes: Vec<u8>) {
        self.initial = Some(bytes);
    }

    pub fn offer_writer(&mut self, writer: Outlet<Vec<u8>>) {
        self.writer = Some(writer);
    }

    #[must_use]
    pub fn initial(&self) -> Option<&[u8]> {
        self.initial.as_deref()
    }

    #[must_use]
    pub const fn writer(&self) -> Option<&Outlet<Vec<u8>>> {
        self.writer.as_ref()
    }
}

// https://registry.khronos.org/vulkan/specs/latest/html/vkspec.html#pipelines-cache-header
pub(crate) fn written_for(bytes: &[u8], properties: &vk::PhysicalDeviceProperties) -> bool {
    let word = |at: usize| {
        let word = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_ne_bytes(word))
    };
    let header_version = u32::try_from(vk::PipelineCacheHeaderVersion::ONE.as_raw()).ok();
    let header_bytes = u32::try_from(size_of::<vk::PipelineCacheHeaderVersionOne>()).ok();
    (word(0).zip(header_bytes)).is_some_and(|(length, needed)| length >= needed)
        && word(4) == header_version
        && word(8) == Some(properties.vendor_id)
        && word(12) == Some(properties.device_id)
        && bytes.get(16..16 + vk::UUID_SIZE) == Some(properties.pipeline_cache_uuid.as_slice())
}
