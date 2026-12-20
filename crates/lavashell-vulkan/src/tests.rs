// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use ash::vk;
use lavashell_actor::{DrainReceiver, DrainSender, drain_queue};
use lavashell_enum_values::FlagSet;
use lavashell_test_ash::{DebugMessenger, PooledSlot, SlotPool, SoleDeviceError, SpirvValError};
use std::ffi::CStr;
use std::num::{NonZeroUsize, TryFromIntError};
use std::ops::Deref;
use std::sync::Arc;

mod buffer;
mod converted_view;
mod copy;
mod descriptor;
mod dma_buf;
mod foreign_memory;
mod host_readback;
mod image_support;
mod pipeline;
mod read_bounds;
mod render_pass;
mod render_target;
mod resident_image;
mod robust_buffer_access;
mod swapchain;
mod timer;

const EXTERNAL: [&std::ffi::CStr; 2] = [
    ash::khr::external_memory_fd::NAME,
    ash::khr::external_semaphore_fd::NAME,
];

#[derive(Debug, thiserror::Error)]
pub(crate) enum TestError {
    #[error(transparent)]
    Vulkan(#[from] Error),
    #[error(transparent)]
    DmaBuf(#[from] DmaBufError),
    #[error(transparent)]
    SoleDevice(#[from] SoleDeviceError),
    #[error("the Vulkan driver cannot create a debug messenger")]
    CreateMessenger(#[source] vk::Result),
    #[error(transparent)]
    Buffer(#[from] BufferError),
    #[error("the size of a test buffer is zero")]
    BufferSize(#[source] TryFromIntError),
    #[error("the byte length of test buffer contents does not fit a buffer size")]
    ContentsLength(#[source] TryFromIntError),
    #[error(transparent)]
    View(#[from] ViewError),
    #[error(transparent)]
    Shader(#[from] ShaderError),
    #[error(transparent)]
    SpirvVal(#[from] SpirvValError),
    #[error(transparent)]
    Descriptor(#[from] DescriptorError),
    #[error("the set count of a test pool is zero or beyond 32 bits")]
    PoolCapacity(#[source] TryFromIntError),
    #[error("the push constant size of a test is zero")]
    PushConstantSize(#[source] TryFromIntError),
    #[error("the test shader is not WGSL")]
    ParseShader(#[source] naga::front::wgsl::ParseError),
    #[error("the words of a test shader do not parse as SPIR-V")]
    ReadSpirv(#[source] rspirv::binary::ParseState),
    #[error(transparent)]
    SizeQueries(#[from] lavashell_test_ash::UnreadableSpirv),
    #[error("the operation succeeded where the test expects a refusal")]
    Accepted,
    #[error("the lender took back {0} releases where the test expects one")]
    TakenBack(usize),
    #[error("the host readback of a test failed at {step:?}")]
    HostReadback {
        step: host_readback::HostReadbackStep,
        #[source]
        source: vk::Result,
    },
    #[error("the test device has no host-visible coherent memory for a host readback")]
    NoHostReadableMemory,
    #[error("an offset of a test does not fit a signed image offset")]
    Offset(#[source] TryFromIntError),
    #[error("an extent of a test is zero")]
    Extent(#[source] TryFromIntError),
    #[error("the headless surface offers no format")]
    NoSurfaceFormat,
    #[error("the headless swapchain does not offer an image")]
    NoSwapchainImage,
    #[error("the number of memory heaps does not fit the size of a list")]
    HeapCount(#[source] TryFromIntError),
    #[error("a submission of a test has no id")]
    NoSubmissionId,
}

struct InstanceMessages {
    messenger: DebugMessenger,
    _instance: Arc<Instance>,
}

impl InstanceMessages {
    fn of(instance: &Arc<Instance>) -> Result<Self, TestError> {
        instance.require(&[ash::ext::debug_utils::NAME])?;
        // SAFETY: The instance enabled `VK_EXT_debug_utils`, as the check above shows. The `Arc` of the instance is
        // declared after the messenger, so it keeps the instance alive until the messenger is destroyed.
        let messenger = unsafe { DebugMessenger::new(instance.entry(), instance.ash()) }
            .map_err(TestError::CreateMessenger)?;
        Ok(Self {
            messenger,
            _instance: Arc::clone(instance),
        })
    }

    fn errors(&self) -> Vec<String> {
        self.messenger.errors()
    }

    fn take_errors(&self) -> Vec<String> {
        self.messenger.take_errors()
    }
}

pub(crate) fn sole_graphics_device(
    instance: &Arc<Instance>,
) -> Result<(PhysicalDevice<'_>, u32), SoleDeviceError> {
    // SAFETY: The instance is live as long as its `Arc`.
    let (handle, family) = unsafe { lavashell_test_ash::sole_graphics_device(instance.ash()) }?;
    Ok((PhysicalDevice::new(instance, handle), family))
}

fn validate_with_spirv_val(shader: &ValidatedShaderWords) -> Result<(), SpirvValError> {
    lavashell_test_ash::validate_spirv_words(shader.words())
}

pub(crate) struct RequireNoReportedErrors(InstanceMessages);

impl Drop for RequireNoReportedErrors {
    fn drop(&mut self) {
        let errors = self.0.errors();
        assert!(
            errors.is_empty() || std::thread::panicking(),
            "Vulkan reported errors: {errors:?}"
        );
    }
}

pub(crate) struct ValidatedDevice {
    pub(crate) device: Arc<Device>,
    pub(crate) queue: DeviceQueue,
    pub(crate) errors: RequireNoReportedErrors,
}

impl Deref for ValidatedDevice {
    type Target = Arc<Device>;

    fn deref(&self) -> &Arc<Device> {
        &self.device
    }
}

pub(crate) const POOL_CAPACITY: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

pub(crate) struct PooledDeviceSlot {
    baseline_device_refs: usize,
    queue: DeviceQueue,
    device: Arc<Device>,
    messages: InstanceMessages,
}

pub(crate) struct PooledDevice {
    slot: PooledSlot<'static, PooledDeviceSlot>,
}

impl PooledDevice {
    pub(crate) fn queue(&mut self) -> &mut DeviceQueue {
        &mut self.slot.queue
    }

    pub(crate) fn queue_ref(&self) -> &DeviceQueue {
        &self.slot.queue
    }

    pub(crate) fn device_and_queue(&mut self) -> (&Arc<Device>, &mut DeviceQueue) {
        let slot = &mut *self.slot;
        (&slot.device, &mut slot.queue)
    }
}

impl Deref for PooledDevice {
    type Target = Arc<Device>;

    fn deref(&self) -> &Arc<Device> {
        &self.slot.device
    }
}

impl Drop for PooledDevice {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.slot.mark_discarded();
            return;
        }
        let idle = self.slot.queue.wait_until_idle();
        let detached = Arc::strong_count(&self.slot.device) > self.slot.baseline_device_refs;
        let errors = self.slot.messages.take_errors();
        if idle.is_err() || detached || !errors.is_empty() {
            self.slot.mark_discarded();
        }
        assert!(idle.is_ok(), "Vulkan queue idle wait failed: {idle:?}");
        assert!(errors.is_empty(), "Vulkan reported errors: {errors:?}");
    }
}

pub(crate) fn validated_instance(
    api_version: u32,
    extensions: &[&'static CStr],
) -> Result<(Arc<Instance>, RequireNoReportedErrors), TestError> {
    let (instance, messages) = validated_instance_messages(api_version, extensions)?;
    Ok((instance, RequireNoReportedErrors(messages)))
}

fn validated_instance_messages(
    api_version: u32,
    extensions: &[&'static CStr],
) -> Result<(Arc<Instance>, InstanceMessages), TestError> {
    let extensions: Vec<_> = (extensions.iter().copied())
        .chain([ash::ext::debug_utils::NAME])
        .collect();
    let instance = Instance::create(&InstanceRequest {
        api_version,
        extensions: &extensions,
    })?;
    let messages = InstanceMessages::of(&instance)?;
    Ok((instance, messages))
}

pub(crate) fn pooled_device_through(
    pool: &'static SlotPool<PooledDeviceSlot>,
    api_version: u32,
    instance_extensions: &[&'static CStr],
    create: impl FnOnce(PhysicalDevice<'_>, u32) -> Result<(Arc<Device>, DeviceQueue), Error>,
) -> Result<PooledDevice, TestError> {
    let slot = pool.checkout(|| {
        let (instance, messages) = validated_instance_messages(api_version, instance_extensions)?;
        let (physical, queue_family) = sole_graphics_device(&instance)?;
        let (device, queue) = create(physical, queue_family)?;
        let baseline_device_refs = Arc::strong_count(&device);
        Ok::<_, TestError>(PooledDeviceSlot {
            baseline_device_refs,
            queue,
            device,
            messages,
        })
    })?;
    Ok(PooledDevice { slot })
}

pub(crate) fn pooled_device(
    pool: &'static SlotPool<PooledDeviceSlot>,
    create: impl FnOnce(PhysicalDevice<'_>, u32) -> Result<(Arc<Device>, DeviceQueue), Error>,
) -> Result<PooledDevice, TestError> {
    pooled_device_through(pool, vk::API_VERSION_1_2, &[], create)
}

fn validated_device(
    create: impl FnOnce(PhysicalDevice<'_>, u32) -> Result<(Arc<Device>, DeviceQueue), Error>,
) -> Result<ValidatedDevice, TestError> {
    validated_device_through(vk::API_VERSION_1_2, create)
}

fn validated_device_through(
    api_version: u32,
    create: impl FnOnce(PhysicalDevice<'_>, u32) -> Result<(Arc<Device>, DeviceQueue), Error>,
) -> Result<ValidatedDevice, TestError> {
    let (instance, errors) = validated_instance(api_version, &[])?;
    let (physical, queue_family) = sole_graphics_device(&instance)?;
    let (device, queue) = create(physical, queue_family)?;
    Ok(ValidatedDevice {
        device,
        queue,
        errors,
    })
}

fn device() -> Result<PooledDevice, TestError> {
    static DEFAULT_POOL: SlotPool<PooledDeviceSlot> = SlotPool::new(POOL_CAPACITY);
    pooled_device(&DEFAULT_POOL, |physical, queue_family| {
        Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &EXTERNAL,
                features: Features::new([DeviceFeature::RobustBufferAccess]),
            },
        )
    })
}

fn isolated_device() -> Result<ValidatedDevice, TestError> {
    device_with(
        &EXTERNAL,
        Features::new([DeviceFeature::RobustBufferAccess]),
    )
}

pub(crate) fn device_with(
    extensions: &[&'static CStr],
    features: Features,
) -> Result<ValidatedDevice, TestError> {
    validated_device(|physical, queue_family| {
        Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions,
                features,
            },
        )
    })
}

fn description() -> ImageDescription {
    ImageDescription {
        format: vk::Format::R8G8B8A8_SRGB,
        extent: vk::Extent2D {
            width: 8,
            height: 8,
        },
        usage: vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
    }
}

#[test]
fn a_physical_device_describes_itself() -> Result<(), TestError> {
    let device = device()?;
    let physical = device.physical_device();
    assert_ne!(physical.name()?, "");
    assert!(
        physical
            .extensions()?
            .contains(ash::khr::external_memory_fd::NAME)
    );
    assert_ne!(physical.device_uuid()?, [0; vk::UUID_SIZE]);
    assert!(physical.memory_properties().memory_type_count > 0);
    Ok(())
}

#[test]
fn a_physical_device_names_the_driver_that_runs_it() -> Result<(), TestError> {
    let device = device()?;
    assert_ne!(
        device.physical_device().driver_id()?,
        vk::DriverId::default()
    );
    Ok(())
}

#[test]
fn a_device_without_a_requested_extension_is_refused() {
    let created = device_with(&[c"VK_LAVASHELL_absent"], Features::default());
    assert!(matches!(
        created,
        Err(TestError::Vulkan(Error::MissingExtension(name))) if name == c"VK_LAVASHELL_absent"
    ));
}

#[test]
fn a_device_enables_the_requested_features_that_the_physical_device_supports()
-> Result<(), TestError> {
    let device = validated_device(|physical, queue_family| {
        let without_ycbcr = physical
            .features()
            .without(DeviceFeature::SamplerYcbcrConversion);
        let mut requests = DeviceFeatureRequests::default();
        requests.request(RequestableFeature::DualSourceBlending);
        requests.request(RequestableFeature::SamplerYcbcrConversion);
        requests.request(RequestableFeature::RobustBufferAccess);
        Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &[],
                features: requests.supported_by(without_ycbcr),
            },
        )
    })?;
    let offered = device.physical_device().features();
    let enabled = Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
    ]);
    assert_eq!(device.features(), enabled.intersection(offered));
    Ok(())
}

fn released_red(
    producer: &Arc<Device>,
    queue: &mut DeviceQueue,
    exportable: ExportableImage,
) -> Result<ExternalRelease, TestError> {
    let mut recording = Commands::new(producer)?.record()?;
    recording.discard(&exportable, vk::ImageLayout::TRANSFER_DST_OPTIMAL)?;
    let red = vk::ClearColorValue {
        float32: [1.0, 0.0, 0.0, 1.0],
    };
    recording.clear(&exportable, red)?;
    let (release, commands) = exportable.release(queue, recording)?.finish(queue)?;
    assert!(Arc::ptr_eq(commands.device(), producer));
    Ok(release)
}

pub(super) struct TakenBack(DrainSender<ExternalRelease>);

impl ReleaseLender for TakenBack {
    fn take_back(&self, release: ExternalRelease) {
        if let Err((unsent, ())) = self.0.send(release) {
            drop(unsent);
        }
    }
}

pub(super) struct TakenBackReceiver(DrainReceiver<ExternalRelease>);

impl TakenBackReceiver {
    fn only_release(&self) -> Result<ExternalRelease, TestError> {
        let mut taken = Vec::new();
        self.0.drain(&mut taken);
        match (taken.pop(), taken.len()) {
            (Some(release), 0) => Ok(release),
            (last, earlier) => Err(TestError::TakenBack(earlier + usize::from(last.is_some()))),
        }
    }
}

pub(super) fn taken_back() -> (Arc<TakenBack>, TakenBackReceiver) {
    let (sender, receiver) = drain_queue();
    (Arc::new(TakenBack(sender)), TakenBackReceiver(receiver))
}

fn lent(release: ExternalRelease, lender: &Arc<TakenBack>) -> LentRelease {
    let lender: Arc<dyn ReleaseLender> = lender.clone();
    LentRelease::new(release, lender)
}

#[test]
fn a_lent_release_dropped_before_it_is_acquired_goes_back_to_its_lender_once()
-> Result<(), TestError> {
    let mut producer = device()?;
    let (lender, taken) = taken_back();
    let exportable = Image::exportable(&producer, &description())?;
    let (producer_device, producer_queue) = producer.device_and_queue();
    let release = released_red(producer_device, producer_queue, exportable)?;
    drop(lent(release, &lender));
    let mut recording = Commands::new(producer_device)?.record()?;
    let exportable = recording.reacquire(taken.only_release()?)?;
    let submitted = recording.finish()?.submit(producer_queue)?;
    drop(producer_queue.wait_for(submitted)?);
    released_red(producer_device, producer_queue, exportable).map(drop)
}

#[test]
fn an_opaque_fd_exported_under_another_driver_of_the_same_device_is_refused_on_import()
-> Result<(), TestError> {
    let device = device()?;
    let export = Image::exportable(&device, &description())?.export()?;
    let other_driver = DeviceIdentity {
        driver_uuid: export.exporter().driver_uuid.map(|byte| !byte),
        ..export.exporter()
    };
    let from_other_driver = OpaqueFdExport::new(
        export
            .fd()
            .try_clone()
            .map_err(Error::DuplicateDescriptor)?,
        export.description(),
        export.allocation(),
        other_driver,
    );
    let refused = Image::import(&device, &from_other_driver);
    assert!(matches!(
        refused,
        Err(Error::ForeignFromAnotherDevice { exporter, importer })
            if *exporter == other_driver && *importer == export.exporter()
    ));
    Image::import(&device, &export).map(drop)?;
    Ok(())
}

#[test]
fn a_cleared_image_is_released_imported_by_another_device_and_returned() -> Result<(), TestError> {
    let mut producer = isolated_device()?;
    let mut consumer = isolated_device()?;
    let exportable = Image::exportable(&producer, &description())?;
    let release = released_red(&producer.device, &mut producer.queue, exportable)?;
    assert_eq!(release.description(), description());
    let imported = ImportedImage::new(&consumer, &release)?;
    let mut recording = Commands::new(&consumer)?.record()?;
    let (lender, taken) = taken_back();
    let held = recording.acquire(&imported, lent(release, &lender), vk::ImageLayout::GENERAL)?;
    let sampled = ImageState::new(
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        QueueFamily::Device,
    );
    recording.transition(&held, sampled)?;
    let commands = (held.release(&mut consumer.queue, recording))
        .map_err(|(_unreleased_image, error)| error)?
        .finish(&mut consumer.queue)?;
    assert!(Arc::ptr_eq(commands.device(), &consumer));
    let mut recording = Commands::new(&producer)?.record()?;
    let exportable = recording.reacquire(taken.only_release()?)?;
    recording.transition(&exportable, sampled)?;
    let submitted = recording.finish()?.submit(&mut producer.queue)?;
    let commands = producer.queue.wait_for(submitted)?;
    assert!(Arc::ptr_eq(commands.device(), &producer));
    released_red(&producer.device, &mut producer.queue, exportable).map(drop)
}

#[test]
fn a_held_image_is_released_by_a_recording_other_than_the_one_that_acquired_it()
-> Result<(), TestError> {
    let mut producer = isolated_device()?;
    let mut consumer = isolated_device()?;
    let exportable = Image::exportable(&producer, &description())?;
    let release = released_red(&producer.device, &mut producer.queue, exportable)?;
    let imported = ImportedImage::new(&consumer, &release)?;
    let mut acquiring = Commands::new(&consumer)?.record()?;
    let (lender, taken) = taken_back();
    let held = acquiring.acquire(&imported, lent(release, &lender), vk::ImageLayout::GENERAL)?;
    let submitted = acquiring.finish()?.submit(&mut consumer.queue)?;
    let acquired = consumer.queue.wait_for(submitted)?;
    let _released_by_the_consumer = (held.release(&mut consumer.queue, acquired.record()?))
        .map_err(|(_unreleased_image, error)| error)?
        .finish(&mut consumer.queue)?;
    let mut recording = Commands::new(&producer)?.record()?;
    let exportable = recording.reacquire(taken.only_release()?)?;
    let submitted = recording.finish()?.submit(&mut producer.queue)?;
    drop(producer.queue.wait_for(submitted)?);
    released_red(&producer.device, &mut producer.queue, exportable).map(drop)
}

#[test]
fn a_held_image_is_not_released_while_a_copy_of_its_resident_binds_it() -> Result<(), TestError> {
    let mut producer = isolated_device()?;
    let mut consumer = isolated_device()?;
    let exportable = Image::exportable(&producer, &description())?;
    let release = released_red(&producer.device, &mut producer.queue, exportable)?;
    let imported = ImportedImage::new(&consumer, &release)?;
    let mut acquiring = Commands::new(&consumer)?.record()?;
    let (lender, taken) = taken_back();
    let lent = lent(release, &lender);
    let held = acquiring.acquire(&imported, lent, vk::ImageLayout::GENERAL)?;
    let submitted = acquiring.finish()?.submit(&mut consumer.queue)?;
    let acquired = consumer.queue.wait_for(submitted)?;
    let _bound = Arc::clone(held.resident());
    assert!(matches!(
        held.release(&mut consumer.queue, acquired.record()?),
        Err((_, Error::HeldImageBound))
    ));
    drop(taken);
    Ok(())
}

#[test]
fn a_release_of_another_image_is_not_acquired() -> Result<(), TestError> {
    let mut producer = isolated_device()?;
    let consumer = isolated_device()?;
    let first = released_red(
        &producer.device,
        &mut producer.queue,
        Image::exportable(&producer.device, &description())?,
    )?;
    let imported = ImportedImage::new(&consumer, &first)?;
    let second = released_red(
        &producer.device,
        &mut producer.queue,
        Image::exportable(&producer.device, &description())?,
    )?;
    let mut recording = Commands::new(&consumer)?.record()?;
    let (lender, taken) = taken_back();
    assert!(matches!(
        recording.acquire(&imported, lent(second, &lender), vk::ImageLayout::GENERAL),
        Err(Error::ForeignRelease)
    ));
    drop(taken);
    Ok(())
}

#[test]
fn a_recording_refuses_images_it_knows_nothing_about() -> Result<(), TestError> {
    let device = isolated_device()?;
    let other = isolated_device()?;
    let image = Image::new(&device, &description())?;
    let mut recording = Commands::new(&device)?.record()?;
    let sampled = ImageState::new(
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        QueueFamily::Device,
    );
    assert!(matches!(
        recording.transition(&image, sampled),
        Err(Error::UnknownImageState)
    ));
    let foreign = Image::new(&other, &description())?;
    assert!(matches!(
        recording.discard(&foreign, vk::ImageLayout::GENERAL),
        Err(Error::ForeignObject)
    ));
    Ok(())
}

#[test]
fn a_signal_completes_after_the_work_before_it() -> Result<(), TestError> {
    let mut device = device()?;
    let signal = device.queue().signal()?;
    device.queue().wait_for_submission(&signal)?;
    assert_eq!(signal.status(device.queue())?, Status::Complete);
    let exported = device.queue().signal_sync_fd()?;
    device.queue().wait_for_submission(&exported.submission)?;
    assert_eq!(
        exported.submission.status(device.queue())?,
        Status::Complete
    );
    Ok(())
}

#[test]
fn a_device_reports_a_budget_per_heap_only_with_the_budget_extension() -> Result<(), TestError> {
    let device = device()?;
    let physical = device.physical_device();
    let offered = physical
        .extensions()?
        .contains(ash::ext::memory_budget::NAME);
    let heap_count = usize::try_from(physical.memory_properties().memory_heap_count)
        .map_err(TestError::HeapCount)?;
    let budget = physical.memory_budget()?;
    assert_eq!(
        budget.map(|heaps| heaps.len()),
        offered.then_some(heap_count)
    );
    Ok(())
}

#[test]
fn a_debug_messenger_records_every_error_message_of_its_instance() -> Result<(), TestError> {
    let instance = Instance::create(&InstanceRequest {
        api_version: vk::API_VERSION_1_2,
        extensions: &[ash::ext::debug_utils::NAME],
    })?;
    let messages = InstanceMessages::of(&instance)?;
    assert_eq!(messages.errors(), Vec::<String>::new());
    plant_error(&instance)?;
    assert_eq!(messages.errors(), vec!["a planted error".to_owned()]);
    Ok(())
}

fn plant_error(instance: &Instance) -> Result<(), TestError> {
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
fn a_validated_device_fails_the_test_once_its_instance_reported_an_error() -> Result<(), TestError>
{
    let device = isolated_device()?;
    plant_error(device.instance())?;
    let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(device)));
    assert!(dropped.is_err());
    Ok(())
}

#[test]
fn a_pooled_device_fails_the_test_and_discards_its_slot_once_its_instance_reported_an_error()
-> Result<(), TestError> {
    static ERROR_POOL: SlotPool<PooledDeviceSlot> = SlotPool::new(NonZeroUsize::MIN);
    fn open(
        physical: PhysicalDevice<'_>,
        queue_family: u32,
    ) -> Result<(Arc<Device>, DeviceQueue), Error> {
        Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &[],
                features: Features::default(),
            },
        )
    }
    let first = pooled_device(&ERROR_POOL, open)?;
    let first_weak = Arc::downgrade(&first);
    plant_error(first.instance())?;
    let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(first)));
    assert!(dropped.is_err());

    let second = pooled_device(&ERROR_POOL, open)?;
    assert!(!first_weak.ptr_eq(&Arc::downgrade(&second)));
    let second_ptr = Arc::as_ptr(&second);
    drop(second);

    let third = pooled_device(&ERROR_POOL, open)?;
    assert_eq!(Arc::as_ptr(&third), second_ptr);
    Ok(())
}

fn core_lifecycle_pipeline(
    device: &Arc<Device>,
    pass: &Arc<RenderPass>,
    layout: Arc<DescriptorSetLayout>,
) -> Result<Arc<GraphicsPipeline>, TestError> {
    const WGSL: &str = "
        @group(0) @binding(0) var<storage, read> tint: vec4<f32>;
        @group(0) @binding(1) var picture: texture_2d<f32>;
        @group(0) @binding(2) var linear: sampler;

        @vertex
        fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
            var corners = array<vec2<f32>, 3>(
                vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0),
            );
            return vec4<f32>(corners[index], 0.0, 1.0);
        }

        @fragment
        fn fs_main() -> @location(0) vec4<f32> {
            return tint + textureSample(picture, linear, vec2(0.5, 0.5));
        }
    ";
    let module = naga::front::wgsl::parse_str(WGSL).map_err(TestError::ParseShader)?;
    let vertex = ShaderModule::new(
        device,
        &ValidatedShaderWords::compile(&module, ShaderStage::Vertex, "vs_main")?,
    )?;
    let fragment = ShaderModule::new(
        device,
        &ValidatedShaderWords::compile(&module, ShaderStage::Fragment, "fs_main")?,
    )?;
    let pipeline_layout = PipelineLayout::new(device, vec![layout], Vec::new())?;
    let cache = PipelineCache::new(device, None)?;
    let pipeline = GraphicsPipeline::new(
        pass,
        &pipeline_layout,
        GraphicsPipelineSpec {
            cache: cache.cache_ref(),
            vertex: &vertex,
            fragment: &fragment,
            blend: None,
        },
    )?;
    Ok(pipeline)
}

fn exercise_core_vulkan_resources(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
) -> Result<(), TestError> {
    let buffer = Buffer::new(
        device,
        BufferDescription {
            size: std::num::NonZeroU64::try_from(16).map_err(TestError::BufferSize)?,
            uses: BufferUses::new([BufferUse::Storage]),
            memory: BufferMemoryKind::HostUpload,
        },
    )?;
    let extent = vk::Extent2D {
        width: 4,
        height: 4,
    };
    let image = Image::new(
        device,
        &ImageDescription {
            format: vk::Format::R8G8B8A8_UNORM,
            extent,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_DST,
        },
    )?;
    let sampled_image = Image::new(
        device,
        &ImageDescription {
            format: vk::Format::R8G8B8A8_UNORM,
            extent,
            usage: vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        },
    )?;
    let pass = RenderPass::new(
        device,
        ColorAttachment {
            format: ColorFormat::R8G8B8A8Unorm,
            load: AttachmentLoad::Clear,
            final_layout: AttachmentLayout::ColorAttachment,
        },
    )?;
    let framebuffer = Framebuffer::new(&pass, &ImageView::new(&image)?)?;
    let sampler = Sampler::linear_clamp(device)?;
    let stages = ShaderStages::new([ShaderStage::Fragment]);
    let layout = DescriptorSetLayout::new(
        device,
        &[
            DescriptorBinding {
                binding: 0,
                kind: DescriptorKind::StorageBuffer,
                stages,
            },
            DescriptorBinding {
                binding: 1,
                kind: DescriptorKind::SampledImage,
                stages,
            },
            DescriptorBinding {
                binding: 2,
                kind: DescriptorKind::Sampler,
                stages,
            },
        ],
    )?;
    let mut pool = DescriptorPool::new(&layout, std::num::NonZeroU32::MIN)?;
    let mut set = pool.allocate()?;
    set.write_storage_buffer(0, &buffer)?;
    set.write_sampled_image(
        1,
        &ImageView::new(&sampled_image)?,
        SampledLayout::ShaderReadOnly,
    )?;
    set.write_sampler(2, &sampler)?;
    let set = Arc::new(set);
    let pipeline = core_lifecycle_pipeline(device, &pass, layout)?;
    let timer = Arc::new(GpuTimer::new(
        &device.timestamp_clock()?,
        std::num::NonZeroU32::MIN,
    )?);

    let mut recording = Commands::new(device)?.record()?;
    recording.discard(&image, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)?;
    recording.discard(&sampled_image, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)?;
    recording.reset_timer(&timer)?;
    recording.stamp_timer(&timer, 0, SpanEdge::Start)?;
    recording.record_cleared_render_pass(&framebuffer, [0.0; 4], |drawing| {
        drawing.bind_pipeline(&pipeline)?;
        drawing.bind_descriptor_sets(&[&set])?;
        drawing.draw(3, 1, 0)
    })?;
    recording.stamp_timer(&timer, 0, SpanEdge::End)?;
    let submitted = recording.finish()?.submit(queue)?;
    let (commands, spans) = queue.wait_for_timed(submitted, &timer)?;
    drop(commands);
    assert!(matches!(spans.as_slice(), [SpanTime::Elapsed(_)]));
    Ok(())
}

#[test]
fn an_isolated_device_destroys_core_vulkan_resources_without_leaks() -> Result<(), TestError> {
    let mut validated = isolated_device()?;
    exercise_core_vulkan_resources(&validated.device, &mut validated.queue)?;
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    validated.queue.begin_waiter_stop(Arc::new(move || {
        if let Err(std::sync::mpsc::SendError(())) = wake_tx.send(()) {
            log::debug!("isolated device waiter stop notification dropped");
        }
    }));
    while !validated.queue.poll_waiter_reaped() {
        assert!(wake_rx.recv().is_ok());
    }
    let device_weak = Arc::downgrade(&validated.device);
    let ValidatedDevice {
        device,
        queue,
        errors,
    } = validated;
    drop((device, queue));
    assert!(device_weak.upgrade().is_none());
    drop(errors);
    Ok(())
}
