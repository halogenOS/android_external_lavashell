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
pub fn shared_pipeline_cache_bytes() -> Option<Vec<u8>> {
    let cache = shared_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    (!cache.bytes.is_empty()).then(|| cache.bytes.clone())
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
    baseline_device_refs: usize,
    queue: DeviceQueue,
    device: Arc<Device>,
    messenger: DebugMessenger,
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
        let baseline_device_refs = Arc::strong_count(&device);
        Ok(Self {
            pipeline_cache,
            merged_revision,
            baseline_device_refs,
            queue,
            device,
            messenger,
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

    pub fn seed_pipeline_cache(&mut self) -> Result<PipelineCache, Error> {
        self.slot.sync_shared_cache()?;
        let bytes = self.slot.pipeline_cache.bytes()?;
        PipelineCache::new(&self.slot.device, Some(&bytes))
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
        let synced = if idle.is_ok() {
            self.slot.sync_shared_cache()
        } else {
            Ok(())
        };
        let detached = Arc::strong_count(&self.slot.device) > self.slot.baseline_device_refs;
        let errors = self.slot.messenger.take_errors();
        if idle.is_err() || synced.is_err() || detached || !errors.is_empty() {
            self.slot.mark_discarded();
        }
        assert!(idle.is_ok(), "Vulkan queue idle wait failed: {idle:?}");
        assert!(
            synced.is_ok(),
            "Vulkan shared pipeline cache sync failed: {synced:?}"
        );
        assert!(errors.is_empty(), "Vulkan reported errors: {errors:?}");
    }
}

pub fn checkout_test_device(features: Features) -> Result<PooledTestDevice, TestDeviceError> {
    let slot = pool_for(features).checkout(|| TestDeviceSlot::open(features))?;
    Ok(PooledTestDevice { slot })
}

#[cfg(test)]
mod tests {
    use super::{PooledTestDevice, TestDeviceSlot};
    use crate::test_device::TestDeviceError;
    use ash::vk;
    use lavashell_test_ash::SlotPool;
    use lavashell_vulkan::{ExtensionSet, Features, Instance};
    use std::num::NonZeroUsize;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;

    fn plant_error(instance: &Instance) -> Result<(), TestDeviceError> {
        instance.require(&[ash::ext::debug_utils::NAME])?;
        let utils = ash::ext::debug_utils::Instance::new(instance.entry(), instance.ash());
        let data = vk::DebugUtilsMessengerCallbackDataEXT::default().message(c"a planted error");
        // SAFETY: ash 0.38 offers vkSubmitDebugUtilsMessageEXT only as an unsafe function. The instance enabled
        // `VK_EXT_debug_utils`, as the check above shows, and the callback data with its message exists through the call.
        unsafe {
            utils.submit_debug_utils_message(
                vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
                vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION,
                &data,
            );
        }
        Ok(())
    }

    #[test]
    fn pooled_device_fails_drop_and_discards_slot_when_validation_reports_error()
    -> Result<(), TestDeviceError> {
        static POOL: SlotPool<TestDeviceSlot> = SlotPool::new(NonZeroUsize::MIN);
        let first = PooledTestDevice {
            slot: POOL.checkout(|| TestDeviceSlot::open(Features::default()))?,
        };
        let first_weak = Arc::downgrade(&first);
        plant_error(first.instance())?;
        let dropped = catch_unwind(AssertUnwindSafe(|| drop(first)));
        assert!(dropped.is_err());

        let second = PooledTestDevice {
            slot: POOL.checkout(|| TestDeviceSlot::open(Features::default()))?,
        };
        assert!(!first_weak.ptr_eq(&Arc::downgrade(&second)));
        let second_ptr = Arc::as_ptr(&second);
        drop(second);

        let third = PooledTestDevice {
            slot: POOL.checkout(|| TestDeviceSlot::open(Features::default()))?,
        };
        assert_eq!(Arc::as_ptr(&third), second_ptr);
        Ok(())
    }

    #[test]
    fn pooled_device_discards_slot_when_detached_device_reference_outlives_drop()
    -> Result<(), TestDeviceError> {
        static POOL: SlotPool<TestDeviceSlot> = SlotPool::new(NonZeroUsize::MIN);
        let first = PooledTestDevice {
            slot: POOL.checkout(|| TestDeviceSlot::open(Features::default()))?,
        };
        let detached = Arc::clone(&first);
        let first_ptr = Arc::as_ptr(&first);
        drop(first);

        let second = PooledTestDevice {
            slot: POOL.checkout(|| TestDeviceSlot::open(Features::default()))?,
        };
        assert_ne!(Arc::as_ptr(&second), first_ptr);
        drop(second);
        drop(detached);
        Ok(())
    }
}
