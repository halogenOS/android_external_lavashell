// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_draw::{BackdropBlur, BlurEdgeMode, PositiveScalar};
use lavashell_enum_values::FlagSet;
use lavashell_ids::SurfaceKey;
use lavashell_test_vulkan::{DebugMessenger, HeadlessWindow, sole_graphics_device};
use lavashell_vulkan::{
    Acquisition, DeviceFeature, DeviceRequest, Features, Instance, InstanceRequest, Surface,
    Swapchain, SwapchainRequest,
};

fn with_srgb_swapchain_target(
    usage: vk::ImageUsageFlags,
    check: impl FnOnce(&Arc<Device>, &mut RenderTarget) -> Result<(), DeviceTestFailure>,
) -> Result<(), DeviceTestFailure> {
    let extensions: Vec<_> = (Surface::instance_extensions(ash::ext::headless_surface::NAME))
        .into_iter()
        .chain([ash::ext::debug_utils::NAME])
        .collect();
    let instance = Instance::create(&InstanceRequest {
        api_version: vk::API_VERSION_1_2,
        extensions: &extensions,
    })?;
    let messenger = DebugMessenger::new(&instance)?;
    let surface = Surface::new(&instance, Arc::new(HeadlessWindow))?;
    let (physical, queue_family) = sole_graphics_device(&instance)?;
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
    assert!(
        capabilities.supported_usage_flags.contains(usage),
        "headless surface lacks requested swapchain usage {usage:?}"
    );
    let format = (surface.formats(&device)?.into_iter())
        .find(|&candidate| {
            surface_encoding(candidate) == Some(OutputColorSpace::SrgbRgba8EncodedOnWrite)
        })
        .ok_or(DeviceTestFailure::Missing(
            "a hardware sRGB swapchain format",
        ))?;
    let request = SwapchainRequest {
        min_image_count: capabilities.min_image_count,
        format,
        extent: vk_extent(),
        usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | usage,
        transform: capabilities.current_transform,
        composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
        present_mode: vk::PresentModeKHR::FIFO,
    };
    let mut swapchain = Swapchain::new(&mut queue, &surface, request, None)?;
    let Acquisition::Image(acquired) = swapchain.acquire(&mut queue)? else {
        return Err(DeviceTestFailure::Missing("an image of the swapchain"));
    };
    let mut target = RenderTarget::presenting(SurfaceKey::unique(), acquired, format.color_space);
    let checked = check(&device, &mut target);
    drop((target, swapchain));
    queue.wait_until_idle()?;
    assert_eq!(messenger.errors(), Vec::<String>::new());
    checked
}

#[test]
fn transient_srgb_swapchain_target_requires_whole_clear_and_drops_resident_history()
-> Result<(), DeviceTestFailure> {
    let clear_sdr = solid_plan(true, BlendMode::SrcOver)?;
    let partial_sdr = solid_plan(false, BlendMode::SrcOver)?;
    let frosted_sdr = plan_with(true, |leaf| {
        let region = rounded([8.0, 8.0, 56.0, 56.0], 6.0)?;
        leaf.fill_rounded_rect(
            RoundedRect::sharp(rect(0.0, 0.0, 64.0, 64.0)?),
            solid(30, 60, 110, 255),
        );
        leaf.backdrop_blur(BackdropBlur {
            region,
            sigma: PositiveScalar::new(3.0)?,
            edge_mode: BlurEdgeMode::Clamp,
            tint: None,
        });
        Ok(())
    })?;

    with_srgb_swapchain_target(vk::ImageUsageFlags::empty(), |device, target| {
        assert!(!target.keeps_its_pixels());
        with_pipelines_and_root(device, target, |pipelines, frame, root| {
            let mut atlas = roomy_atlas();
            let format = (root.output.srgb_target_format())
                .ok_or(DeviceTestFailure::Missing("sRGB target format"))?;
            let (plain_path, plain_promotion) = prepare_frame_path(
                frame,
                &clear_sdr,
                root,
                ResidentRootSpace::Empty,
                pipelines,
                &mut atlas,
            )?;
            assert_eq!(plain_path, FramePath::DirectSrgb(format));
            assert_eq!(plain_promotion, RootPromotion::None);
            let mut resident = ResidentRoot::Empty;
            let active = plain_path.activate(&resident, device, pipelines, vk_extent())?;
            let commit = active.into_commit(false);
            resident.apply(commit);
            assert!(matches!(resident, ResidentRoot::UnpreservedDirect));
            assert_eq!(resident.space(), ResidentRootSpace::Empty);
            assert_eq!(
                prepare_frame_path(
                    frame,
                    &partial_sdr,
                    root,
                    ResidentRootSpace::Rec2020,
                    pipelines,
                    &mut atlas,
                )?,
                (FramePath::WorkingRec2020, RootPromotion::None)
            );
            assert_eq!(
                prepare_frame_path(
                    frame,
                    &frosted_sdr,
                    root,
                    ResidentRootSpace::Empty,
                    pipelines,
                    &mut atlas,
                )?,
                (FramePath::WorkingRec2020, RootPromotion::None)
            );
            Ok(())
        })
    })?;

    with_srgb_swapchain_target(vk::ImageUsageFlags::SAMPLED, |device, target| {
        assert!(
            target.supports_usage(vk::ImageUsageFlags::SAMPLED),
            "headless sRGB swapchain target lacks SAMPLED usage"
        );
        with_pipelines_and_root(device, target, |pipelines, frame, root| {
            let format = (root.output.srgb_target_format())
                .ok_or(DeviceTestFailure::Missing("sRGB target format"))?;
            assert_eq!(
                prepare_frame_path(
                    frame,
                    &frosted_sdr,
                    root,
                    ResidentRootSpace::Empty,
                    pipelines,
                    &mut roomy_atlas(),
                )?,
                (FramePath::DirectSrgb(format), RootPromotion::None)
            );
            Ok(())
        })
    })
}
