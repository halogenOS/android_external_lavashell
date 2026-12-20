// SPDX-License-Identifier: GPL-3.0-only
mod fallback;
mod swapchain_targets;

use super::*;
use crate::external_sampling::SampledBindings;
use crate::glyph_pages::mask_staging;
use crate::output_encode::{SurfaceOutput, surface_encoding};
use crate::pipelines::WORKING_FORMAT;
use crate::steps::FrameData;
use crate::test_device::{DeviceTestFailure, create_hosted_target, open_test_device};
use ash::vk;
use lavashell_draw::{
    AtlasFormat, BlendMode, CornerRadii, FramePlanner, FrameSession, FramesInFlight, GlyphAtlas,
    GlyphAtlasHost, GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops,
    InterpolationSpace, OutputColorSpace, Paint, PixelExtent, PixelRect, ProgramLayer, RoundedRect,
    UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_gpu::{MaskUpload, SurfacePacking};
use lavashell_vulkan::{
    ColorFormat, Commands, Device, DeviceQueue, ExternalBindings, ExternalSampling, Image,
    ImageDescription, PipelineCache, RenderTarget,
};
use std::sync::Arc;

struct BudgetHost {
    largest_image_side: u32,
    spare_memory_bytes: Option<u64>,
}

impl GlyphAtlasHost for BudgetHost {
    fn largest_image_side(&self) -> u32 {
        self.largest_image_side
    }

    fn frames_in_flight(&self) -> FramesInFlight {
        FramesInFlight::default()
    }

    fn spare_memory_bytes(&self) -> Option<u64> {
        self.spare_memory_bytes
    }
}

fn extent() -> Result<PixelExtent, DeviceTestFailure> {
    Ok(PixelExtent::new(64, 64)?)
}

fn vk_extent() -> vk::Extent2D {
    vk::Extent2D {
        width: 64,
        height: 64,
    }
}

fn rect(left: f64, top: f64, right: f64, bottom: f64) -> Result<PixelRect, DeviceTestFailure> {
    Ok(PixelRect::from_edges(left, top, right, bottom)?)
}

fn rounded(edges: [f64; 4], radius: f64) -> Result<RoundedRect, DeviceTestFailure> {
    let [left, top, right, bottom] = edges;
    Ok(RoundedRect::new(
        rect(left, top, right, bottom)?,
        CornerRadii::uniform(radius)?,
    ))
}

fn solid(r: u8, g: u8, b: u8, a: u8) -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(r, g, b, a))
}

fn oklab_gradient() -> Result<Paint, DeviceTestFailure> {
    let stop = |at, [r, g, b, a]: [u8; 4]| {
        Ok::<GradientStop, DrawError>(GradientStop::new(
            UnitInterval::new(at)?,
            WorkingColor::from_srgb_u8(r, g, b, a),
        ))
    };
    let spec = GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(64.0, 64.0)?,
        },
        GradientStops::new(
            stop(0.0, [20, 40, 80, 255])?,
            vec![stop(1.0, [230, 120, 40, 255])?],
        )?,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?;
    Ok(Paint::gradient(Arc::new(spec)))
}

fn plan_with(
    clear: bool,
    draw_more: impl FnOnce(&mut lavashell_draw::LeafDraft) -> Result<(), DeviceTestFailure>,
) -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent()?);
    if clear {
        draft.clear(WorkingColor::TRANSPARENT);
    } else {
        draft.set_damage(rect(16.0, 16.0, 48.0, 48.0)?);
    }
    let mut draw_error = None;
    draft.draw(|leaf| {
        if let Err(err) = draw_more(leaf) {
            draw_error = Some(err);
        }
    });
    if let Some(err) = draw_error {
        return Err(err);
    }
    let scene = draft.finish_borrowed();
    Ok(FramePlanner::default().plan(scene)?)
}

fn create_kept_target(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    format: ColorFormat,
    color_space: vk::ColorSpaceKHR,
    usage: vk::ImageUsageFlags,
) -> Result<RenderTarget, DeviceTestFailure> {
    let image = Image::new(
        device,
        &ImageDescription {
            format: format.format(),
            extent: vk_extent(),
            usage,
        },
    )?;
    let resting = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    let mut recording = Commands::new(device)?.record()?;
    recording.discard(&image, resting)?;
    let (created, target) =
        (recording.finish()?).submit_as_render_target(queue, &image, resting, color_space)?;
    drop(queue.wait_for(created)?);
    Ok(target)
}

fn with_pipelines_and_root(
    device: &Arc<Device>,
    target: &mut RenderTarget,
    f: impl FnOnce(&Pipelines, &mut FrameData, &mut FrameRoot<'_>) -> Result<(), DeviceTestFailure>,
) -> Result<(), DeviceTestFailure> {
    let pipelines = Pipelines::new(PipelineCache::new(device, None)?, &ProgramLayer::default())?;
    let mut encoded = SurfaceOutput::default();
    let output = OutputImage::of(target, device)?;
    let externals = ExternalBindings::default();
    let mut frame = FrameData::new(mask_staging(device.buffer_offset_alignment())?);
    let mut root = FrameRoot {
        target,
        external: SampledBindings::of(&externals),
        output,
        encoded: &mut encoded,
    };
    f(&pipelines, &mut frame, &mut root)
}

fn base_usage() -> vk::ImageUsageFlags {
    vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC
}

#[test]
fn non_hardware_srgb_and_host_pixel_targets_skip_direct_srgb_precheck()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let (device, queue) = pooled.device_and_queue();
    let gradient = oklab_gradient()?;
    let plan = plan_with(true, |leaf| {
        leaf.fill_rounded_rect(RoundedRect::sharp(rect(0.0, 0.0, 64.0, 64.0)?), gradient);
        Ok(())
    })?;

    for (format, space) in [
        (
            ColorFormat::R8G8B8A8Unorm,
            vk::ColorSpaceKHR::SRGB_NONLINEAR,
        ),
        (WORKING_FORMAT, vk::ColorSpaceKHR::BT2020_LINEAR_EXT),
    ] {
        let mut target = create_kept_target(
            device,
            queue,
            format,
            space,
            base_usage() | vk::ImageUsageFlags::SAMPLED,
        )?;
        with_pipelines_and_root(device, &mut target, |pipelines, frame, root| {
            let mut atlas = GlyphAtlas::new(&BudgetHost {
                largest_image_side: 512,
                spare_memory_bytes: Some(0),
            });
            let choice = prepare_frame_path(
                frame,
                &plan,
                root,
                ResidentRootSpace::Empty,
                pipelines,
                &mut atlas,
            )?;
            assert_eq!(choice, (FramePath::WorkingRec2020, RootPromotion::None));

            let mut unbounded = GlyphAtlas::new(&BudgetHost {
                largest_image_side: 512,
                spare_memory_bytes: None,
            });
            let mut space = crate::instance_buffer::device_instance_space();
            let mut path_tiles = lavashell_draw_gpu::PathTileCache::default();
            frame
                .pack_in_space(
                    &plan,
                    lavashell_draw_gpu::FrameShading {
                        dual_source: pipelines.shapes().dual_source,
                        programs: pipelines,
                        routing: crate::shader_routing::ShaderRouting::fixed(Arc::new(
                            lavashell_draw_shaders::Partition::specialized(),
                        ))
                        .pieces(TargetFormat::Rgba16F),
                    },
                    root.inputs(),
                    SurfacePacking::<ExternalSampling, _> {
                        atlas: &mut unbounded,
                        space: &mut space,
                        path_tiles: &mut path_tiles,
                    },
                    FramesInFlight::default(),
                    FramePath::WorkingRec2020.working_space(),
                )
                .map_err(VulkanDrawError::from)?;
            assert!((frame.mask_uploads.iter()).all(
                |upload| !matches!(upload, MaskUpload { slot, .. } if slot.format == AtlasFormat::Rgba8Srgb)
            ));
            Ok(())
        })?;
    }

    let mut hosted = create_hosted_target(device, queue, vk_extent())?;
    with_pipelines_and_root(device, &mut hosted, |pipelines, frame, root| {
        let mut atlas = GlyphAtlas::new(&BudgetHost {
            largest_image_side: 512,
            spare_memory_bytes: None,
        });
        let choice = prepare_frame_path(
            frame,
            &plan,
            root,
            ResidentRootSpace::Empty,
            pipelines,
            &mut atlas,
        )?;
        assert_eq!(choice, (FramePath::WorkingRec2020, RootPromotion::None));
        Ok(())
    })
}

fn roomy_atlas() -> GlyphAtlas {
    GlyphAtlas::new(&BudgetHost {
        largest_image_side: 512,
        spare_memory_bytes: None,
    })
}

fn tight_atlas() -> GlyphAtlas {
    GlyphAtlas::new(&BudgetHost {
        largest_image_side: 512,
        spare_memory_bytes: Some(0),
    })
}

fn solid_plan(clear: bool, blend: BlendMode) -> Result<ExecutionPlan, DeviceTestFailure> {
    plan_with(clear, |leaf| {
        let shape = if clear {
            rounded([8.0, 8.0, 56.0, 56.0], 6.0)?
        } else {
            rounded([18.0, 18.0, 46.0, 46.0], 4.0)?
        };
        leaf.fill_rounded_rect(shape, solid(90, 160, 220, 210).with_blend(blend));
        Ok(())
    })
}

#[test]
fn kept_srgb_targets_enforce_sampling_resident_root_and_promotion_invariants()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let (device, queue) = pooled.device_and_queue();
    let clear_sdr = solid_plan(true, BlendMode::SrcOver)?;
    let partial_sdr = solid_plan(false, BlendMode::SrcOver)?;
    let gradient = oklab_gradient()?;
    let partial_gradient = plan_with(false, |leaf| {
        leaf.fill_rounded_rect(RoundedRect::sharp(rect(16.0, 16.0, 48.0, 48.0)?), gradient);
        Ok(())
    })?;
    let partial_multiply = solid_plan(false, BlendMode::Multiply)?;
    let clear_multiply = solid_plan(true, BlendMode::Multiply)?;

    let mut unsampled = create_kept_target(
        device,
        queue,
        ColorFormat::R8G8B8A8Srgb,
        vk::ColorSpaceKHR::SRGB_NONLINEAR,
        base_usage(),
    )?;
    with_pipelines_and_root(device, &mut unsampled, |pipelines, frame, root| {
        assert_eq!(
            prepare_frame_path(
                frame,
                &clear_sdr,
                root,
                ResidentRootSpace::Empty,
                pipelines,
                &mut roomy_atlas(),
            )?,
            (FramePath::WorkingRec2020, RootPromotion::None)
        );
        Ok(())
    })?;

    let mut sampled = create_kept_target(
        device,
        queue,
        ColorFormat::R8G8B8A8Srgb,
        vk::ColorSpaceKHR::SRGB_NONLINEAR,
        base_usage() | vk::ImageUsageFlags::SAMPLED,
    )?;
    with_pipelines_and_root(device, &mut sampled, |pipelines, frame, root| {
        let mut atlas = roomy_atlas();
        let mut check = |plan: &ExecutionPlan, resident, a: &mut GlyphAtlas| {
            prepare_frame_path(frame, plan, root, resident, pipelines, a)
        };
        let empty = ResidentRootSpace::Empty;
        let same = ResidentRootSpace::DirectTarget(TargetFormat::Rgba8Srgb);
        let bgra = ResidentRootSpace::DirectTarget(TargetFormat::Bgra8Srgb);
        let direct = (
            FramePath::DirectSrgb(TargetFormat::Rgba8Srgb),
            RootPromotion::None,
        );
        let rec2020 = (FramePath::WorkingRec2020, RootPromotion::None);
        assert_eq!(check(&partial_sdr, empty, &mut atlas)?, rec2020);
        assert_eq!(check(&clear_sdr, empty, &mut atlas)?, direct);
        assert_eq!(check(&partial_sdr, same, &mut atlas)?, direct);
        assert_eq!(
            check(&partial_multiply, same, &mut atlas)?,
            (
                FramePath::WorkingRec2020,
                RootPromotion::DirectTargetToRec2020
            )
        );
        assert_eq!(check(&clear_multiply, same, &mut atlas)?, rec2020);
        assert_eq!(check(&partial_sdr, bgra, &mut atlas)?, rec2020);
        assert_eq!(
            check(&partial_gradient, same, &mut tight_atlas())?,
            (
                FramePath::WorkingRec2020,
                RootPromotion::DirectTargetToRec2020
            )
        );
        let mut resident = ResidentRoot::Empty;
        let direct_path = FramePath::DirectSrgb(TargetFormat::Rgba8Srgb);
        let active_direct = direct_path.activate(&resident, device, pipelines, vk_extent())?;
        assert_eq!(active_direct.target_format(), direct_path.target_format());
        let commit = active_direct.into_commit(true);
        resident.apply(commit);
        assert_eq!(resident.space(), same);

        let active_direct = direct_path.activate(&resident, device, pipelines, vk_extent())?;
        let commit = active_direct.into_commit(false);
        resident.apply(commit);
        assert_eq!(resident.space(), empty);

        let rec2020_path = FramePath::WorkingRec2020;
        let active_rec2020 = rec2020_path.activate(&resident, device, pipelines, vk_extent())?;
        assert_eq!(active_rec2020.target_format(), rec2020_path.target_format());
        let commit = active_rec2020.into_commit(false);
        resident.apply(commit);
        assert_eq!(resident.space(), ResidentRootSpace::Rec2020);
        Ok(())
    })?;
    Ok(())
}
