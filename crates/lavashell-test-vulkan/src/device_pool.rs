// SPDX-License-Identifier: GPL-3.0-only
use crate::debug_messenger::DebugMessenger;
use crate::test_device::{TestDeviceError, sole_graphics_device};
use ash::vk;
use lavashell_actor::Outlet;
use lavashell_test_ash::{PooledSlot, SlotPool};
use lavashell_vulkan::{
    Device, DeviceQueue, DeviceRequest, Error, Features, Instance, InstanceRequest, PipelineCache,
    PipelineCacheMerge,
};
use std::num::NonZeroUsize;
use std::ops::Deref;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

const POOL_CAPACITY: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

struct SharedCacheBytes {
    bytes: Vec<u8>,
    revision: u64,
}

fn shared_cache() -> &'static Mutex<SharedCacheBytes> {
    static CACHE: OnceLock<Mutex<SharedCacheBytes>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(SharedCacheBytes {
            bytes: Vec::new(),
            revision: 0,
        })
    })
}

pub fn record_pipeline_cache_bytes(bytes: Vec<u8>) {
    if bytes.is_empty() {
        return;
    }
    let mut cache = shared_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if bytes.len() >= cache.bytes.len() && bytes != cache.bytes {
        cache.bytes = bytes;
        cache.revision = cache.revision.saturating_add(1);
    }
}

#[must_use]
pub fn pipeline_cache_outlet() -> Outlet<Vec<u8>> {
    Outlet::new(|bytes: Vec<u8>| {
        record_pipeline_cache_bytes(bytes);
        Ok(())
    })
}

struct TestDeviceSlot {
    pipeline_cache: PipelineCache,
    merged_revision: u64,
    queue: DeviceQueue,
    device: Arc<Device>,
    messenger: DebugMessenger,
    instance: Arc<Instance>,
}

impl TestDeviceSlot {
    fn open(features: Features) -> Result<Self, TestDeviceError> {
        let instance = Instance::create(&InstanceRequest {
            api_version: vk::API_VERSION_1_2,
            extensions: &[ash::ext::debug_utils::NAME],
        })?;
        let messenger = DebugMessenger::new(&instance)?;
        let (physical, queue_family) = sole_graphics_device(&instance)?;
        let (device, queue) = Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &[
                    ash::khr::external_memory_fd::NAME,
                    ash::khr::external_semaphore_fd::NAME,
                    ash::ext::queue_family_foreign::NAME,
                ],
                features,
            },
        )?;
        let (initial, merged_revision) = {
            let cache = shared_cache()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (
                (!cache.bytes.is_empty()).then(|| cache.bytes.clone()),
                cache.revision,
            )
        };
        let pipeline_cache = PipelineCache::new(&device, initial.as_deref())?;
        Ok(Self {
            pipeline_cache,
            merged_revision,
            queue,
            device,
            messenger,
            instance,
        })
    }

    fn sync_shared_cache(&mut self) -> Result<(), Error> {
        let incoming = {
            let cache = shared_cache()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (cache.revision > self.merged_revision && !cache.bytes.is_empty())
                .then(|| (cache.revision, cache.bytes.clone()))
        };
        let Some((revision, bytes)) = incoming else {
            return Ok(());
        };
        let merged = self.pipeline_cache.merge_bytes(&bytes)?;
        self.merged_revision = revision;
        if merged == PipelineCacheMerge::Merged {
            let combined = self.pipeline_cache.bytes()?;
            if combined.len() > bytes.len() {
                let mut cache = shared_cache()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if combined.len() > cache.bytes.len() {
                    cache.bytes = combined;
                    cache.revision = cache.revision.saturating_add(1);
                    self.merged_revision = cache.revision;
                }
            }
        }
        Ok(())
    }
}

type DevicePoolEntry = (Features, &'static SlotPool<TestDeviceSlot>);

fn pool_for(features: Features) -> &'static SlotPool<TestDeviceSlot> {
    static POOLS: OnceLock<Mutex<Vec<DevicePoolEntry>>> = OnceLock::new();
    let mut pools = POOLS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some((_, pool)) = pools.iter().find(|(key, _)| *key == features) {
        return pool;
    }
    let pool: &'static SlotPool<TestDeviceSlot> = Box::leak(Box::new(SlotPool::new(POOL_CAPACITY)));
    pools.push((features, pool));
    pool
}

pub struct PooledTestDevice {
    slot: PooledSlot<'static, TestDeviceSlot>,
}

impl PooledTestDevice {
    #[must_use]
    pub fn instance(&self) -> &Arc<Instance> {
        &self.slot.instance
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.slot.device
    }

    #[must_use]
    pub fn queue(&mut self) -> &mut DeviceQueue {
        &mut self.slot.queue
    }

    #[must_use]
    pub fn device_and_queue(&mut self) -> (&Arc<Device>, &mut DeviceQueue) {
        let slot = &mut *self.slot;
        (&slot.device, &mut slot.queue)
    }

    #[must_use]
    pub fn pipeline_cache(&self) -> &PipelineCache {
        &self.slot.pipeline_cache
    }

    #[must_use]
    pub fn messenger(&self) -> &DebugMessenger {
        &self.slot.messenger
    }

    pub fn seed_pipeline_cache(&mut self) -> Result<PipelineCache, Error> {
        self.slot.sync_shared_cache()?;
        let bytes = self.slot.pipeline_cache.bytes()?;
        PipelineCache::new(&self.slot.device, Some(&bytes))
    }

    pub fn merge_pipeline_cache_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.slot.pipeline_cache.merge_bytes(bytes)? == PipelineCacheMerge::Merged {
            let combined = self.slot.pipeline_cache.bytes()?;
            let mut cache = shared_cache()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if combined.len() >= cache.bytes.len() && combined != cache.bytes {
                cache.bytes = combined;
                cache.revision = cache.revision.saturating_add(1);
                self.slot.merged_revision = cache.revision;
            }
        }
        Ok(())
    }

    pub fn discard(mut self) {
        self.slot.mark_discarded();
    }
}

impl Deref for PooledTestDevice {
    type Target = Arc<Device>;

    fn deref(&self) -> &Arc<Device> {
        &self.slot.device
    }
}

impl Drop for PooledTestDevice {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.slot.mark_discarded();
            return;
        }
        let idle = self.slot.queue.wait_until_idle();
        if idle.is_ok() && self.slot.sync_shared_cache().is_err() {
            self.slot.mark_discarded();
        }
        let errors = self.slot.messenger.take_errors();
        if idle.is_err() || !errors.is_empty() {
            self.slot.mark_discarded();
        }
        assert!(idle.is_ok(), "Vulkan queue idle wait failed: {idle:?}");
        assert!(errors.is_empty(), "Vulkan reported errors: {errors:?}");
    }
}

pub fn checkout_test_device(features: Features) -> Result<PooledTestDevice, TestDeviceError> {
    let slot = pool_for(features).checkout(|| TestDeviceSlot::open(features))?;
    Ok(PooledTestDevice { slot })
}
