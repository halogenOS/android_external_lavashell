// SPDX-License-Identifier: GPL-3.0-only
use crate::external_sampling::SampledBindings;
use crate::frame_path::{FramePath, RootPromotion, prepare_frame_path};
use crate::frame_root::FrameRoot;
use crate::output_encode::{OutputImage, SurfaceOutput};
use crate::pipelines::TargetFormat;
use crate::surface_state::{ResidentRoot, ResidentRootSpace, WorkingRoot};
use crate::test_device::{DeviceTestFailure, open_test_device_and_queue};
use crate::{BackendStores, VulkanDrawBackend};
use ash::vk;
use lavashell_draw::{
    BlendMode, CanvasBackend, CompletedFrame, CornerRadii, DrawError, ExecutionPlan, FramePlanner,
    FrameSession, GlyphFaceId, GlyphMaskKey, GlyphMaskKind, GlyphMasks, GlyphPositioning, GlyphRun,
    Paint, PathData, PixelExtent, PixelRect, PositionedGlyph, PositiveScalar, ProgramLayer,
    RoundedRect, RunGlyph, VectorPoint, WorkingColor,
};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_ids::SurfaceKey;
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableImageRequest, ReadableTarget, Reader, TargetRest,
};
use lavashell_vulkan::{ColorFormat, Device, DeviceQueue, PipelineCache};
use std::collections::HashMap;
use std::sync::Arc;

const SIDE: u32 = 64;

const EXTENT: vk::Extent2D = vk::Extent2D {
    width: SIDE,
    height: SIDE,
};

fn solid(red: u8, green: u8, blue: u8, alpha: u8) -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(red, green, blue, alpha))
}

fn rounded(edges: [f64; 4], radius: f64) -> Result<RoundedRect, DrawError> {
    let [left, top, right, bottom] = edges;
    Ok(RoundedRect::new(
        PixelRect::from_edges(left, top, right, bottom)?,
        CornerRadii::uniform(radius)?,
    ))
}

struct FailingMasks;

impl GlyphMasks for FailingMasks {
    fn outline(&self, _key: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        Err(ErasedFailure::of(DrawError::MissingShape))
    }
}

fn direct_srgb_plan() -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 40, 80, 255));
    let margin = f64::from(SIDE) / 8.0;
    let far = f64::from(SIDE) - margin;
    let card = rounded([margin, margin, far, far], margin)?;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(card, solid(210, 120, 60, 255));
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn failing_direct_srgb_plan() -> Result<ExecutionPlan, DeviceTestFailure> {
    let run = GlyphRun::new(
        vec![PositionedGlyph {
            glyph: RunGlyph {
                face: GlyphFaceId::next().ok_or(DeviceTestFailure::Missing("glyph face id"))?,
                glyph: 1,
                size: PositiveScalar::new(12.0)?,
            },
            origin: VectorPoint::new(8.0, 20.0)?,
            ink: PixelRect::from_edges(8.0, 12.0, 16.0, 20.0)?,
        }],
        GlyphPositioning::QuarterPixel,
        GlyphMaskKind::Grayscale,
        Arc::new(FailingMasks),
    )?
    .ok_or(DeviceTestFailure::Missing("failing glyph run"))?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(200, 30, 30, 255));
    draft.draw(|leaf| {
        leaf.draw_glyphs(Arc::new(run), solid(240, 240, 240, 255));
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn partial_multiply_plan() -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.set_damage(PixelRect::from_edges(16.0, 16.0, 48.0, 48.0)?);
    let patch = rounded([16.0, 16.0, 48.0, 48.0], 6.0)?;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            patch,
            solid(80, 180, 220, 210).with_blend(BlendMode::Multiply),
        );
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn partial_corner_multiply_plan() -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.set_damage(PixelRect::from_edges(2.0, 2.0, 10.0, 10.0)?);
    let corner = rounded([2.0, 2.0, 10.0, 10.0], 1.0)?;
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            corner,
            solid(240, 60, 180, 220).with_blend(BlendMode::Multiply),
        );
    });
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn pixel_at(bytes: &[u8], x: usize, y: usize) -> Result<&[u8], DeviceTestFailure> {
    let row_stride = usize::try_from(SIDE)? * 4;
    let offset = y * row_stride + x * 4;
    bytes
        .get(offset..offset + 4)
        .ok_or(DeviceTestFailure::Missing("pixel within readback image"))
}

fn resident_rec2020_root<'a>(
    backend: &'a VulkanDrawBackend,
    surface_key: &SurfaceKey,
) -> Result<&'a WorkingRoot, DeviceTestFailure> {
    let rendered = backend
        .renders
        .get(surface_key)
        .ok_or(DeviceTestFailure::Missing("rendered surface"))?;
    let ResidentRoot::Rec2020(root) = &rendered.state.root else {
        return Err(DeviceTestFailure::Missing("resident Rec2020 root"));
    };
    Ok(root)
}

fn readable_srgb_target(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    reader: &mut Reader,
) -> Result<ReadableTarget, DeviceTestFailure> {
    let request = ReadableImageRequest {
        format: ColorFormat::R8G8B8A8Srgb,
        extent: EXTENT,
        usage: vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST,
        contents: ImageContents::Discarded,
    };
    let resting = TargetRest::Kept(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
    Ok(reader.target(
        device,
        queue,
        &request,
        vk::ColorSpaceKHR::SRGB_NONLINEAR,
        resting,
    )?)
}

fn execute_and_wait(
    backend: &mut VulkanDrawBackend,
    queue: &mut DeviceQueue,
    target: &mut ReadableTarget,
    plan: &ExecutionPlan,
) -> Result<CompletedFrame, DeviceTestFailure> {
    let completed = target.draw(|frame| backend.execute_plan(&mut frame.on(queue), plan))??;
    queue.wait_until_idle()?;
    queue.poll_retired();
    Ok(completed)
}

#[test]
fn direct_srgb_skips_working_root_and_reclaims_it_after_rec2020_switches_back()
-> Result<(), DeviceTestFailure> {
    let (device, mut queue) = open_test_device_and_queue()?;
    let mut backend = VulkanDrawBackend::with_stores(
        PipelineCache::new(&device, None)?,
        &ProgramLayer::default(),
        BackendStores::default(),
    )?;
    let mut reader = Reader::new(&device)?;
    let mut target = readable_srgb_target(&device, &mut queue, &mut reader)?;
    let direct = direct_srgb_plan()?;
    let promoted = partial_multiply_plan()?;

    let first_frame = execute_and_wait(&mut backend, &mut queue, &mut target, &direct)?;
    assert_eq!(first_frame.metrics.pass_count, 1);
    let surface_key = target.draw(|frame| frame.key().clone())?;
    {
        let rendered = backend
            .renders
            .get(&surface_key)
            .ok_or(DeviceTestFailure::Missing("rendered surface"))?;
        assert_eq!(
            rendered.state.root.space(),
            ResidentRootSpace::DirectTarget(TargetFormat::Rgba8Srgb)
        );
    }

    let second_frame = execute_and_wait(&mut backend, &mut queue, &mut target, &promoted)?;
    assert!(second_frame.metrics.pass_count > 1);
    let root = resident_rec2020_root(&backend, &surface_key)?;
    let (weak_root, weak_descriptor) = (
        Arc::downgrade(root.resident().image()),
        Arc::downgrade(root.encode_set()),
    );
    let first_promoted_pixels = reader.read(&target, &mut queue)?;
    assert!(weak_root.upgrade().is_some());
    assert!(weak_descriptor.upgrade().is_some());

    let third_frame = execute_and_wait(&mut backend, &mut queue, &mut target, &direct)?;
    assert_eq!(third_frame.metrics.pass_count, 1);
    drop(backend.reclaim_surface_timings(&mut queue, &surface_key)?);
    {
        let rendered = backend
            .renders
            .get(&surface_key)
            .ok_or(DeviceTestFailure::Missing("reclaimed surface"))?;
        assert_eq!(
            rendered.state.root.space(),
            ResidentRootSpace::DirectTarget(TargetFormat::Rgba8Srgb)
        );
    }
    assert!(weak_root.upgrade().is_none());
    assert!(weak_descriptor.upgrade().is_none());

    let fourth_frame = execute_and_wait(&mut backend, &mut queue, &mut target, &promoted)?;
    assert!(fourth_frame.metrics.pass_count > 1);
    {
        let rendered = backend
            .renders
            .get(&surface_key)
            .ok_or(DeviceTestFailure::Missing("re-promoted surface"))?;
        assert_eq!(rendered.state.root.space(), ResidentRootSpace::Rec2020);
    }
    let second_promoted_pixels = reader.read(&target, &mut queue)?;
    assert_eq!(second_promoted_pixels, first_promoted_pixels);
    Ok(())
}

fn selected_path_for(
    backend: &mut VulkanDrawBackend,
    target: &mut ReadableTarget,
    surface_key: &SurfaceKey,
    plan: &ExecutionPlan,
) -> Result<(FramePath, RootPromotion), DeviceTestFailure> {
    target.draw(|frame| -> Result<_, DeviceTestFailure> {
        let output = OutputImage::of(frame, &backend.resources.device)?;
        let mut encoded = SurfaceOutput::default();
        let externals = HashMap::new();
        let root = FrameRoot {
            target: frame,
            external: SampledBindings::of(&externals),
            output,
            encoded: &mut encoded,
        };
        let rendered = backend
            .renders
            .get_mut(surface_key)
            .ok_or(DeviceTestFailure::Missing("rendered surface"))?;
        let progress = rendered.state.slots.progress()?;
        let atlas = rendered
            .state
            .images
            .glyphs_mut()
            .start_frame(&backend.resources.device, progress)?;
        Ok(prepare_frame_path(
            &mut backend.resources.frame,
            plan,
            &root,
            rendered.state.root.space(),
            &backend.resources.pipelines,
            atlas,
        )?)
    })?
}

#[test]
fn failed_direct_srgb_frame_preserves_resident_rec2020_root_for_subsequent_rec2020_frame()
-> Result<(), DeviceTestFailure> {
    let (device, mut queue) = open_test_device_and_queue()?;
    let mut backend = VulkanDrawBackend::with_stores(
        PipelineCache::new(&device, None)?,
        &ProgramLayer::default(),
        BackendStores::default(),
    )?;
    let mut reader = Reader::new(&device)?;
    let mut target = readable_srgb_target(&device, &mut queue, &mut reader)?;
    let direct = direct_srgb_plan()?;
    let promoted = partial_multiply_plan()?;
    let failing_direct = failing_direct_srgb_plan()?;
    let followup_rec2020 = partial_corner_multiply_plan()?;

    drop(execute_and_wait(
        &mut backend,
        &mut queue,
        &mut target,
        &direct,
    )?);
    let promoted_frame = execute_and_wait(&mut backend, &mut queue, &mut target, &promoted)?;
    let surface_key = target.draw(|frame| frame.key().clone())?;
    assert_eq!(
        selected_path_for(&mut backend, &mut target, &surface_key, &failing_direct)?,
        (
            FramePath::DirectSrgb(TargetFormat::Rgba8Srgb),
            RootPromotion::None
        )
    );
    let root = resident_rec2020_root(&backend, &surface_key)?;
    let (weak_root, weak_descriptor) = (
        Arc::downgrade(root.resident().image()),
        Arc::downgrade(root.encode_set()),
    );
    let promoted_pixels = reader.read(&target, &mut queue)?;

    let glyph_failure =
        target.draw(|frame| backend.execute_plan(&mut frame.on(&mut queue), &failing_direct))?;
    assert!(matches!(
        glyph_failure,
        Err(DrawError::RasterizeGlyph { .. })
    ));

    let preserved = resident_rec2020_root(&backend, &surface_key)?;
    let surviving_image = weak_root
        .upgrade()
        .ok_or(DeviceTestFailure::Missing("surviving root image"))?;
    let surviving_descriptor = weak_descriptor
        .upgrade()
        .ok_or(DeviceTestFailure::Missing("surviving root descriptor"))?;
    assert!(Arc::ptr_eq(&surviving_image, preserved.resident().image()));
    assert!(Arc::ptr_eq(&surviving_descriptor, preserved.encode_set()));
    drop((surviving_image, surviving_descriptor));

    let followup_frame =
        execute_and_wait(&mut backend, &mut queue, &mut target, &followup_rec2020)?;
    assert_eq!(
        followup_frame.metrics.pass_count,
        promoted_frame.metrics.pass_count - 1
    );
    let reused = resident_rec2020_root(&backend, &surface_key)?;
    let reused_image = weak_root
        .upgrade()
        .ok_or(DeviceTestFailure::Missing("reused root image"))?;
    let reused_descriptor = weak_descriptor
        .upgrade()
        .ok_or(DeviceTestFailure::Missing("reused root descriptor"))?;
    assert!(Arc::ptr_eq(&reused_image, reused.resident().image()));
    assert!(Arc::ptr_eq(&reused_descriptor, reused.encode_set()));
    let after_pixels = reader.read(&target, &mut queue)?;
    for y in 16..48 {
        for x in 16..48 {
            assert_eq!(
                pixel_at(&after_pixels, x, y)?,
                pixel_at(&promoted_pixels, x, y)?,
            );
        }
    }
    assert_ne!(
        pixel_at(&after_pixels, 6, 6)?,
        pixel_at(&promoted_pixels, 6, 6)?,
    );
    Ok(())
}
