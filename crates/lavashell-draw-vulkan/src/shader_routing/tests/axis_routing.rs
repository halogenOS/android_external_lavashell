// SPDX-License-Identifier: GPL-3.0-only
use super::{SIDE, gradient, read_working, readable_working_target, rounded, solid};
use crate::VulkanDrawBackend;
use crate::pipelines::Pipelines;
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_draw::{
    Clip, ClipShape, ClipSide, FillRule, FramePlanner, FrameSession, PathCommand, PathContour,
    PathData, PixelExtent, PixelRect, PositiveScalar, ProgramLayer, RetainedLeaf, RoundedRect,
    RoundedShadow, ShadowInterior, VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::Partition;
use lavashell_test_vulkan::record_pipeline_cache_bytes;
use lavashell_test_vulkan_readback::Reader;
use std::sync::Arc;

#[test]
fn outside_drop_shadow_and_exact_containment_match_under_full_and_specialized_partitions()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let cache = pooled.seed_pipeline_cache()?;
    let mut backend = VulkanDrawBackend::probing(Pipelines::new(cache, &ProgramLayer::default())?)?;
    let (device, queue) = pooled.device_and_queue();
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.clear(WorkingColor::from_srgb_u8(20, 24, 32, 255));
    let card = rounded([18.25, 16.5, 76.75, 56.25], 12.0)?;
    let shadow_cached = RoundedShadow {
        caster: rounded([18.25, 22.5, 76.75, 62.25], 12.0)?,
        sigma: PositiveScalar::new(24.0)?,
        color: WorkingColor::from_srgb_u8(240, 230, 210, 190),
        interior: ShadowInterior::Drawn,
    };
    let shadow_uncached = RoundedShadow {
        caster: rounded([20.25, 19.5, 78.75, 59.25], 12.0)?,
        sigma: PositiveScalar::new(2.0)?,
        color: WorkingColor::from_srgb_u8(120, 190, 250, 190),
        interior: ShadowInterior::Drawn,
    };
    let outside = Clip {
        shape: ClipShape::RoundedRect(card),
        side: ClipSide::Outside,
    };
    let sharp = RoundedRect::sharp(PixelRect::from_edges(4.5, 4.25, 91.5, 91.75)?);
    let tile = rounded([4.0, 4.0, 60.0, 60.0], 16.0)?;
    let icon = Arc::new(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(VectorPoint::new(32.0, 19.0)?),
        PathCommand::LineTo(VectorPoint::new(45.0, 32.0)?),
        PathCommand::LineTo(VectorPoint::new(32.0, 45.0)?),
        PathCommand::LineTo(VectorPoint::new(19.0, 32.0)?),
        PathCommand::Close,
    ])]));
    let matching_pill = rounded([10.0, 64.0, 86.0, 90.0], 11.0)?;
    let matching_inner = rounded([14.0, 68.0, 82.0, 86.0], 7.0)?;
    let shaded = gradient()?;
    let pill_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(matching_pill, shaded);
        leaf.fill_band(matching_pill, matching_inner, solid(245, 210, 90, 220));
    })?;
    draft.draw(|leaf| {
        leaf.clipped(sharp, |sharp_inside| {
            sharp_inside.clipped(outside, |clipped| {
                clipped.rounded_shadow(shadow_cached);
                clipped.rounded_shadow(shadow_uncached);
            });
        });
        leaf.clipped(tile, |inside| {
            inside.fill_path(icon, FillRule::NonZero, solid(235, 180, 75, 240));
        });
        leaf.clipped(matching_pill, |inside| {
            inside.place_retained(&pill_leaf);
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut reader = Reader::new(device)?;
    let mut target = readable_working_target(device, queue, &mut reader)?;
    backend.route_by(Arc::new(Partition::full()));
    let full = read_working(&mut backend, queue, &mut reader, &mut target, &plan);
    let checked = full.and_then(|full| {
        backend.route_by(Arc::new(Partition::specialized()));
        let specialized = read_working(&mut backend, queue, &mut reader, &mut target, &plan)?;
        assert_eq!(specialized, full);
        Ok(())
    });
    if let Ok(bytes) = backend.pipelines().cache_bytes() {
        record_pipeline_cache_bytes(bytes);
    }
    backend.retire_surface(target.key());
    checked
}
