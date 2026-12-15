// SPDX-License-Identifier: GPL-3.0-only
use crate::frame_path::frame_pipelines;
use crate::pipelines::{PipelineKey, TargetFormat};
use crate::steps::Step;
use crate::test_device::{DeviceTestFailure, create_render_target, open_test_device_and_queue};
use crate::{BackendStores, VulkanDrawBackend};
use ash::vk;
use lavashell_draw::{
    BackdropBlur, BlurEdgeMode, CanvasBackend, CornerRadii, FramePlanner, FrameSession, Group,
    Paint, PixelExtent, PixelRect, PositiveScalar, ProgramLayer, RoundedRect, UnitInterval,
    WorkingColor, WorkingTargetId,
};
use lavashell_test_draw_gpu::steps::{backdrop, blended, composite, copy_of, fades};
use lavashell_vulkan::PipelineCache;
use std::collections::BTreeSet;

mod frame_packing;
mod glyph_page_runs;
mod lazy_root;
mod level_releases;

const SIDE: u32 = 64;

#[test]
fn a_fade_inside_a_discarded_scope_reads_through_to_the_scratch_target_the_scope_drew_on()
-> Result<(), DeviceTestFailure> {
    let (device, mut queue) = open_test_device_and_queue()?;
    let mut backend = VulkanDrawBackend::with_stores(
        PipelineCache::new(&device, None)?,
        &ProgramLayer::default(),
        BackendStores::default(),
    )?;
    let mut target = create_render_target(
        &device,
        &mut queue,
        vk::Extent2D {
            width: SIDE,
            height: SIDE,
        },
    )?;
    let whole = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 64.0, 64.0)?,
        CornerRadii::uniform(0.0)?,
    );
    let frost = BackdropBlur {
        region: RoundedRect::new(
            PixelRect::from_origin_size(8.0, 10.0, 48.0, 42.0)?,
            CornerRadii::uniform(8.0)?,
        ),
        sigma: PositiveScalar::new(3.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let fade = Group::with_opacity(UnitInterval::new(0.6)?);
    let paint = Paint::solid(WorkingColor::from_srgb_u8(200, 30, 160, 255));
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.draw(|leaf| {
        leaf.discarded(|scratch| {
            scratch.fill_rounded_rect(whole, paint);
            scratch.grouped(fade, |faded| faded.backdrop_blur(frost));
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let _completed = backend.execute_plan(&mut target.on(&mut queue), &plan)?;

    let steps = &backend.resources.frame.steps;
    let (backdrop_at, group_target, fades) = (steps.iter().enumerate())
        .find_map(|(at, step)| match step {
            Step::Backdrop { target, fades, .. } => Some((at, *target, fades)),
            _ => None,
        })
        .ok_or(DeviceTestFailure::Missing("backdrop step of the fade"))?;
    let scratch: Vec<usize> = (steps.iter().take(backdrop_at))
        .filter_map(|step| match step {
            Step::Geometry { target, .. }
                if *target != WorkingTargetId::ROOT.slot() && *target != group_target =>
            {
                Some(*target)
            }
            _ => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let below: Vec<usize> = fades.iter().map(|fade| fade.below).collect();
    assert_eq!(scratch.len(), 1, "{steps:#?}");
    assert_eq!(below, scratch, "{steps:#?}");
    Ok(())
}

#[test]
fn a_frame_prepares_the_copy_pipeline_only_when_one_of_its_steps_copies() {
    let prepares_copy = |steps: &[Step]| {
        frame_pipelines(steps, TargetFormat::Rgba16F)
            .any(|key| key == PipelineKey::Copy(TargetFormat::Rgba16F))
    };
    assert!(!prepares_copy(&[composite(None, blended())]));
    assert!(prepares_copy(&[composite(None, blended()), copy_of()]));
    assert!(!prepares_copy(&[backdrop(Vec::new(), blended())]));
    assert!(prepares_copy(&[backdrop(fades([blended()]), blended())]));
}
