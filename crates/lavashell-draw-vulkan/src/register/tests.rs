// SPDX-License-Identifier: GPL-3.0-only
use super::{register, start_backend};
use crate::pipelines::{PipelineKey, TargetFormat};
use crate::test_device::{DeviceTestFailure, create_render_target, open_test_device};
use ash::vk;
use lavashell_draw::{
    BlendMode, Clip, ClipShape, ClipSide, CornerRadii, DrawError, ExecutionPlan, FramePlanner,
    FrameSession, Paint, PixelExtent, PixelRect, RoundedRect, WorkingColor,
};
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, ShaderGroup};
use lavashell_store::Store;
use lavashell_vulkan::{
    OfferedDevice, OfferedDrawnPipelines, OfferedPipelineCache, OfferedShaderCalibration,
    ShaderProbes,
};
use std::sync::Arc;

const SIDE: u32 = 64;
const EXTENT: vk::Extent2D = vk::Extent2D {
    width: SIDE,
    height: SIDE,
};

#[derive(Debug, thiserror::Error)]
enum RegisterTestError {
    #[error(transparent)]
    Device(#[from] DeviceTestFailure),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Backend(#[from] crate::VulkanDrawError),
    #[error(transparent)]
    Draw(#[from] DrawError),
}

fn rect_plan() -> Result<ExecutionPlan, DrawError> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    let rect = RoundedRect::sharp(PixelRect::from_edges(8.0, 8.0, 48.0, 40.0)?);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            rect,
            Paint::solid(WorkingColor::from_srgb_u8(220, 60, 40, 200)),
        );
    });
    FramePlanner::default().plan(draft.finish_borrowed())
}

fn clipped_plan() -> Result<ExecutionPlan, DrawError> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    let card = RoundedRect::sharp(PixelRect::from_edges(8.5, 10.25, 56.75, 48.5)?);
    let cutout = Clip {
        shape: ClipShape::RoundedRect(RoundedRect::new(
            PixelRect::from_edges(20.0, 16.0, 44.0, 38.0)?,
            CornerRadii::uniform(6.0)?,
        )),
        side: ClipSide::Outside,
    };
    draft.draw(|leaf| {
        leaf.clipped(cutout, |inside| {
            inside.fill_rounded_rect(
                card,
                Paint::solid(WorkingColor::from_srgb_u8(60, 160, 220, 180)),
            );
        });
    });
    FramePlanner::default().plan(draft.finish_borrowed())
}

const fn shape_key(group: ShaderGroup) -> PipelineKey {
    PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        group,
        TargetFormat::Rgba16F,
    )
}

#[test]
fn start_backend_persists_drawn_pipelines_and_prebuilds_post_frame_one_keys_on_restart()
-> Result<(), RegisterTestError> {
    let mut pooled = open_test_device()?;
    let initial_cache = pooled.seed_pipeline_cache()?.bytes()?;
    let (device, queue) = pooled.device_and_queue();
    let mut registered = Store::default();
    register(&mut registered);
    let rect = rect_plan()?;
    let clipped = clipped_plan()?;
    let rects_key = shape_key(MenuGroup::Rects.group());
    let clipped_key = shape_key(MenuGroup::Clipped.group());

    let mut first_offered = Store::default();
    first_offered.layer(|layer: &mut OfferedDevice| layer.offer(Arc::clone(device)));
    first_offered.layer(|layer: &mut OfferedPipelineCache| {
        layer.offer(initial_cache.clone());
        layer.offer_writer(lavashell_test_vulkan::pipeline_cache_outlet());
    });
    first_offered.layer(|layer: &mut OfferedShaderCalibration| {
        layer.set_probes(ShaderProbes::Forbidden);
    });
    first_offered.layer(|_layer: &mut OfferedDrawnPipelines| {});
    let first_recorded = first_offered
        .get::<OfferedDrawnPipelines>()
        .ok_or(DeviceTestFailure::Missing("offered drawn pipelines"))?
        .recorded()
        .clone();

    let mut first = start_backend(&registered, &first_offered, device)?;
    let mut target = create_render_target(device, queue, EXTENT)?;
    let first_rect = first.draw_frame(&mut target, queue, &rect)?;
    assert!(first_rect.submission.is_some());
    queue.wait_until_idle()?;
    let first_clipped = first.draw_frame(&mut target, queue, &clipped)?;
    assert!(first_clipped.submission.is_some());
    queue.wait_until_idle()?;
    first.retire_surface(target.key());
    let manifest = first_recorded
        .take()
        .ok_or(DeviceTestFailure::Missing("published drawn pipelines"))?;
    drop(first);

    let mut second_offered = Store::default();
    second_offered.layer(|layer: &mut OfferedDevice| layer.offer(Arc::clone(device)));
    second_offered.layer(|layer: &mut OfferedPipelineCache| {
        layer.offer(initial_cache);
        layer.offer_writer(lavashell_test_vulkan::pipeline_cache_outlet());
    });
    second_offered.layer(|layer: &mut OfferedShaderCalibration| {
        layer.set_probes(ShaderProbes::Forbidden);
    });
    second_offered.layer(|layer: &mut OfferedDrawnPipelines| layer.offer(manifest));
    let second_recorded = second_offered
        .get::<OfferedDrawnPipelines>()
        .ok_or(DeviceTestFailure::Missing("offered drawn pipelines"))?
        .recorded()
        .clone();

    let mut second = start_backend(&registered, &second_offered, device)?;
    assert_eq!(second.pipelines().pipelines_built(), 0);
    assert!(!second.pipelines().is_built(rects_key));
    assert!(!second.pipelines().is_built(clipped_key));

    let mut second_target = create_render_target(device, queue, EXTENT)?;
    let frame_one = second.draw_frame(&mut second_target, queue, &rect)?;
    assert!(frame_one.submission.is_some());
    queue.wait_until_idle()?;
    assert!(second.pipelines().is_built(rects_key));
    assert!(!second.pipelines().is_built(clipped_key));
    let built_after_frame_one = second.pipelines().pipelines_built();

    while !second.pipelines().is_built(clipped_key) {
        let drawn = second.draw_frame(&mut second_target, queue, &rect)?;
        assert!(drawn.submission.is_some());
        queue.wait_until_idle()?;
    }
    assert_eq!(
        second.pipelines().pipelines_built(),
        built_after_frame_one + 1
    );
    let built_before_clipped = second.pipelines().pipelines_built();

    let frame_clipped = second.draw_frame(&mut second_target, queue, &clipped)?;
    assert!(frame_clipped.submission.is_some());
    queue.wait_until_idle()?;
    second.retire_surface(second_target.key());
    assert_eq!(second.pipelines().pipelines_built(), built_before_clipped);
    assert_eq!(second_recorded.take(), None);
    Ok(())
}
