// SPDX-License-Identifier: GPL-3.0-only
use crate::output_encode::surface_encoding;
use crate::pipelines::{Pipelines, WORKING_FORMAT};
use crate::{BackendStores, VulkanDrawBackend, VulkanDrawError};
use ash::vk;
use lavashell_draw::{DrawError, ProgramLayer, ProgramRegisteredTwice, ScalarError};
use lavashell_enum_values::FlagSet;
use lavashell_ids::SurfaceKey;
use lavashell_test_vulkan::{
    DebugMessenger, HeadlessWindow, PooledTestDevice, TestDeviceError,
    checkout_test_device as checkout_validated_device, open_test_device as open_validated_device,
    pipeline_cache_outlet, record_pipeline_cache_bytes, sole_graphics_device,
};
use lavashell_vulkan::{
    Acquisition, ColorFormat, Commands, Device, DeviceFeature, DeviceQueue, DeviceRequest,
    Features, Image, ImageDescription, ImageState, Instance, InstanceRequest, QueueFamily,
    RenderTarget, Surface, Swapchain, SwapchainRequest,
};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub(crate) enum DeviceTestFailure {
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Backend(#[from] VulkanDrawError),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Scalar(#[from] ScalarError),
    #[error(transparent)]
    Programs(#[from] ProgramRegisteredTwice),
    #[error(transparent)]
    TestDevice(#[from] TestDeviceError),
    #[error(transparent)]
    Messenger(#[from] lavashell_test_vulkan::DebugMessengerError),
    #[error(transparent)]
    ForeignProducer(#[from] lavashell_test_vulkan::ForeignProducerError),
    #[error(transparent)]
    Readback(#[from] lavashell_test_vulkan_readback::ReadbackError),
    #[error(transparent)]
    ThreadCpuClock(#[from] lavashell_draw::ThreadCpuClockError),
    #[error(transparent)]
    Untimed(#[from] lavashell_draw::UntimedPasses),
    #[error("a test value is outside the integer range of the type it is converted to")]
    IntegerRange(#[from] std::num::TryFromIntError),
    #[error("the process has used up its glyph face ids")]
    FaceIdsUsedUp,
    #[error("the process has used up its image ids")]
    ImageIdsUsedUp,
    #[error("the test finds no {0}")]
    Missing(&'static str),
    #[error("the shutdown wake channel closed before shutdown finished")]
    WakeClosed(#[from] std::sync::mpsc::RecvError),
    #[error("the probe test channel closed unexpectedly")]
    ChannelClosed(#[from] lavashell_actor::Closed),
}

pub(crate) fn open_test_device() -> Result<PooledTestDevice, DeviceTestFailure> {
    open_test_device_with(Features::new([DeviceFeature::RobustBufferAccess]))
}

pub(crate) fn open_test_device_with(
    features: Features,
) -> Result<PooledTestDevice, DeviceTestFailure> {
    Ok(checkout_validated_device(features)?)
}

pub(crate) fn open_isolated_test_device_and_queue()
-> Result<(Arc<Device>, DeviceQueue), DeviceTestFailure> {
    let (device, queue, messenger) =
        open_validated_device(Features::new([DeviceFeature::RobustBufferAccess]))?;
    assert_eq!(messenger.errors(), Vec::<String>::new());
    Ok((device, queue))
}

pub(crate) fn new_draw_backend(
    device: &mut PooledTestDevice,
) -> Result<VulkanDrawBackend, DeviceTestFailure> {
    Ok(VulkanDrawBackend::with_stores(
        device.seed_pipeline_cache()?,
        &ProgramLayer::default(),
        BackendStores {
            pipeline_cache: Some(pipeline_cache_outlet()),
            ..BackendStores::default()
        },
    )?)
}

pub(crate) struct PooledPipelines {
    pipelines: Pipelines,
    device: PooledTestDevice,
}

impl PooledPipelines {
    pub(crate) fn open(features: Features) -> Result<Self, DeviceTestFailure> {
        let mut device = open_test_device_with(features)?;
        let cache = device.seed_pipeline_cache()?;
        let pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
        Ok(Self { pipelines, device })
    }

    pub(crate) fn open_with_programs(
        features: Features,
        programs: &ProgramLayer,
    ) -> Result<Result<Self, VulkanDrawError>, DeviceTestFailure> {
        let mut device = open_test_device_with(features)?;
        let cache = device.seed_pipeline_cache()?;
        Ok(Pipelines::new(cache, programs).map(|pipelines| Self { pipelines, device }))
    }

    pub(crate) fn device(&self) -> &Arc<Device> {
        self.device.device()
    }
}

impl Deref for PooledPipelines {
    type Target = Pipelines;

    fn deref(&self) -> &Pipelines {
        &self.pipelines
    }
}

impl DerefMut for PooledPipelines {
    fn deref_mut(&mut self) -> &mut Pipelines {
        &mut self.pipelines
    }
}

impl Drop for PooledPipelines {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let bytes = self.pipelines.cache_bytes();
        assert!(
            bytes.is_ok(),
            "reading test pipeline cache bytes failed: {bytes:?}"
        );
        if let Ok(bytes) = bytes {
            record_pipeline_cache_bytes(bytes);
        }
    }
}

const WORKING_SPACE: vk::ColorSpaceKHR = vk::ColorSpaceKHR::BT2020_LINEAR_EXT;

pub(crate) fn create_render_target(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    extent: vk::Extent2D,
) -> Result<RenderTarget, DeviceTestFailure> {
    let image = Image::new(
        device,
        &ImageDescription {
            format: WORKING_FORMAT.format(),
            extent,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        },
    )?;
    let resting = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    let mut recording = Commands::new(device)?.record()?;
    recording.discard(&image, resting)?;
    let (created, target) =
        (recording.finish()?).submit_as_render_target(queue, &image, resting, WORKING_SPACE)?;
    drop(queue.wait_for(created)?);
    Ok(target)
}

pub(crate) fn create_hosted_target(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    extent: vk::Extent2D,
) -> Result<RenderTarget, DeviceTestFailure> {
    let image = Image::new(
        device,
        &ImageDescription {
            format: WORKING_FORMAT.format(),
            extent,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        },
    )?;
    let mut recording = Commands::new(device)?.record()?;
    recording.discard(&image, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)?;
    let exit = ImageState::new(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);
    let (discarded, host) = (recording.finish()?).submit_as_host_image(queue, &image, exit)?;
    drop(queue.wait_for(discarded)?);
    Ok(RenderTarget::hosted(
        SurfaceKey::unique(),
        host,
        WORKING_SPACE,
    )?)
}

pub(crate) fn with_presenting_target<T>(
    check: impl FnOnce(&Arc<Device>, &RenderTarget) -> Result<T, DeviceTestFailure>,
) -> Result<T, DeviceTestFailure> {
    let extensions: Vec<_> = (Surface::instance_extensions(ash::ext::headless_surface::NAME))
        .into_iter()
        .chain([ash::ext::debug_utils::NAME])
        .collect();
    let instance = Instance::create(&InstanceRequest {
        api_version: vk::API_VERSION_1_2,
        extensions: &extensions,
    })?;
    let messenger = DebugMessenger::new(&instance)?;
    let checked = check_presenting_target(&instance, check);
    assert_eq!(messenger.errors(), Vec::<String>::new());
    checked
}

fn check_presenting_target<T>(
    instance: &Arc<Instance>,
    check: impl FnOnce(&Arc<Device>, &RenderTarget) -> Result<T, DeviceTestFailure>,
) -> Result<T, DeviceTestFailure> {
    let surface = Surface::new(instance, Arc::new(HeadlessWindow))?;
    let (physical, queue_family) = sole_graphics_device(instance)?;
    let (device, mut queue) = Device::create(
        physical,
        &DeviceRequest {
            queue_family,
            extensions: &Swapchain::device_extensions(),
            features: Features::new([
                DeviceFeature::SwapchainMaintenance,
                DeviceFeature::RobustBufferAccess,
            ]),
        },
    )?;
    let capabilities = surface.capabilities(&device)?;
    let format = (surface.formats(&device)?.into_iter())
        .find(|&format| surface_encoding(format).is_some())
        .ok_or(DeviceTestFailure::Missing(
            "a surface format that an encode writes",
        ))?;
    let request = SwapchainRequest {
        min_image_count: capabilities.min_image_count,
        format,
        extent: capabilities.min_image_extent,
        usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
        transform: capabilities.current_transform,
        composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
        present_mode: vk::PresentModeKHR::FIFO,
    };
    let mut swapchain = Swapchain::new(&mut queue, &surface, request, None)?;
    let Acquisition::Image(acquired) = swapchain.acquire(&mut queue)? else {
        return Err(DeviceTestFailure::Missing("an image of the swapchain"));
    };
    let target = RenderTarget::presenting(SurfaceKey::unique(), acquired, format.color_space);
    let checked = check(&device, &target);
    drop((target, swapchain));
    queue.wait_until_idle()?;
    checked
}

pub(crate) fn copy_offset_alignment(
    device: &Device,
    format: ColorFormat,
) -> Result<usize, DeviceTestFailure> {
    let alignment = (device.buffer_offset_alignment().for_format(format))
        .map_err(lavashell_vulkan::Error::from)?;
    Ok(usize::try_from(alignment.get())?)
}
