// SPDX-License-Identifier: GPL-3.0-only
use super::{
    LeafPackTestFailure, SIDE, assert_range_matches, curved_path, fresh_packed_at_block,
    pack_leaf_at, resident_blocks_and_packed, resident_packed,
};
use crate::frame_inputs::RootInputs;
use crate::packing::leaves::prefix_reuse::OpReuseEligibility;
use crate::packing::test_support::{
    NoExternalImages, NoPrograms, SurfacePacker, UnlimitedAtlasHost,
};
use crate::packing::{FrameShading, PieceRouting, SurfacePacking, WorkingSpace};
use crate::steps::RootStart;
use lavashell_draw::{
    AffineTransform, CornerRadii, FillRule, FramePlanner, FrameSession, FramesInFlight, GlyphAtlas,
    GlyphAtlasHost, OutputHeadroom, Paint, PixelExtent, PixelRect, RetainedLeaf, RoundedRect,
    WorkingColor,
};
use lavashell_draw_shaders::{DualSource, Partition};
use std::sync::Arc;

struct ZeroSpareAtlasHost {
    side: u32,
}

impl GlyphAtlasHost for ZeroSpareAtlasHost {
    fn largest_image_side(&self) -> u32 {
        self.side
    }

    fn frames_in_flight(&self) -> FramesInFlight {
        FramesInFlight::default()
    }

    fn spare_memory_bytes(&self) -> Option<u64> {
        Some(0)
    }
}

fn pack_leaf_with_host(
    packer: &mut SurfacePacker,
    session: &mut FrameSession,
    planner: &mut FramePlanner,
    leaf: &RetainedLeaf,
    host: &dyn GlyphAtlasHost,
) -> Result<(), LeafPackTestFailure> {
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let shift = AffineTransform::translation(8.0, 8.0)?;
    let mut draft = session.begin(extent);
    draft.draw(|frame| frame.transformed(shift, |moved| moved.place_retained(leaf)));
    let plan = planner.plan(draft.finish_borrowed())?;
    packer.atlas.start_frame(host);
    packer.space.start_frame();
    packer.frame.pack_in_space(
        &plan,
        FrameShading {
            dual_source: DualSource::Supported,
            programs: &NoPrograms,
            routing: PieceRouting {
                partition: &Partition::full(),
                workload: None,
            },
        },
        RootInputs {
            external: &NoExternalImages,
            start: RootStart::Planned,
            output_headroom: OutputHeadroom::Unbounded,
        },
        SurfacePacking {
            atlas: &mut packer.atlas,
            space: &mut packer.space,
            path_tiles: &mut packer.path_tiles,
        },
        host.frames_in_flight(),
        WorkingSpace::LinearRec2020,
    )?;
    packer.atlas.commit_frame();
    packer.space.commit_frame();
    Ok(())
}

#[test]
fn shared_curved_clip_falls_back_to_full_pack_and_matches_fresh_pack()
-> Result<(), LeafPackTestFailure> {
    let curved_clip = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 48.0, 32.0)?,
        CornerRadii::uniform(10.0)?,
    );
    let prefix_rect = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 2.0, 44.0, 14.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let tail_a = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 14.0, 22.0, 16.0)?,
        CornerRadii::uniform(5.0)?,
    );
    let tail_b = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 14.0, 44.0, 16.0)?,
        CornerRadii::uniform(5.0)?,
    );
    let dark = Paint::solid(WorkingColor::from_srgb_u8(40, 48, 60, 255));
    let cyan = Paint::solid(WorkingColor::from_srgb_u8(60, 180, 220, 255));

    let frame_1 = RetainedLeaf::record(|leaf| {
        leaf.clipped(curved_clip, |clipped| {
            clipped.fill_rounded_rect(prefix_rect, dark.clone());
            clipped.fill_rounded_rect(tail_a, cyan.clone());
        });
    })?;
    let frame_2 = RetainedLeaf::record_with_resident_id(frame_1.resident_id().clone(), |leaf| {
        leaf.clipped(curved_clip, |clipped| {
            clipped.fill_rounded_rect(prefix_rect, dark.clone());
            clipped.fill_rounded_rect(tail_b, cyan.clone());
        });
    })?;

    let mut packer = SurfacePacker::new(SIDE)?;
    pack_leaf_at(&mut packer, &frame_1, [4.0, 6.0], None, true)?;
    let packed_1 = resident_packed(&packer, &frame_1)?;
    assert_eq!(packed_1.op_ends[0].reuse, OpReuseEligibility::Blocked);

    pack_leaf_at(&mut packer, &frame_2, [4.0, 6.0], None, true)?;
    let (blocks_2, packed_2) = resident_blocks_and_packed(&packer, &frame_2)?;
    let fresh_2 = fresh_packed_at_block(&frame_2, [4.0, 6.0], None, blocks_2.start)?;
    assert_range_matches(&packed_2, &fresh_2);
    Ok(())
}

#[test]
fn no_room_fallback_in_prefix_retries_caching_once_atlas_room_frees_up()
-> Result<(), LeafPackTestFailure> {
    let atlas_side = 256;
    let path = curved_path(0.0)?;
    let path_paint = Paint::solid(WorkingColor::from_srgb_u8(220, 120, 60, 255));
    let bar_a = RoundedRect::sharp(PixelRect::from_origin_size(28.0, 4.0, 12.0, 12.0)?);
    let bar_b = RoundedRect::sharp(PixelRect::from_origin_size(28.0, 4.0, 28.0, 12.0)?);
    let bar_paint = Paint::solid(WorkingColor::from_srgb_u8(80, 190, 150, 255));

    let frame_1 = RetainedLeaf::record(|leaf| {
        leaf.fill_path(Arc::clone(&path), FillRule::NonZero, path_paint.clone());
        leaf.fill_rounded_rect(bar_a, bar_paint.clone());
    })?;
    let frame_2 = RetainedLeaf::record_with_resident_id(frame_1.resident_id().clone(), |leaf| {
        leaf.fill_path(Arc::clone(&path), FillRule::NonZero, path_paint.clone());
        leaf.fill_rounded_rect(bar_b, bar_paint.clone());
    })?;

    let mut packer = SurfacePacker::new(atlas_side)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let constrained = ZeroSpareAtlasHost { side: atlas_side };
    packer.atlas = GlyphAtlas::new(&constrained);
    pack_leaf_with_host(
        &mut packer,
        &mut session,
        &mut planner,
        &frame_1,
        &constrained,
    )?;
    let packed_1 = resident_packed(&packer, &frame_1)?;
    assert_eq!(packed_1.op_ends[0].reuse, OpReuseEligibility::Blocked);
    assert!(
        packed_1
            .pieces
            .op_pieces(0)
            .iter()
            .all(|piece| piece.mask.is_none())
    );

    let open = UnlimitedAtlasHost {
        side: atlas_side,
        frames: FramesInFlight::new(1, 1)?,
    };
    pack_leaf_with_host(&mut packer, &mut session, &mut planner, &frame_2, &open)?;
    let (blocks_2, packed_2) = resident_blocks_and_packed(&packer, &frame_2)?;
    assert_eq!(packed_2.op_ends[0].reuse, OpReuseEligibility::PrefixAndTail);
    assert!(
        packed_2
            .pieces
            .op_pieces(0)
            .iter()
            .any(|piece| piece.mask.is_some())
    );
    assert_eq!(packer.frame.mask_uploads.len(), 1);
    let mut fresh = SurfacePacker::new(atlas_side)?;
    if blocks_2.start > 0 {
        assert_eq!(fresh.space.allocate(blocks_2.start), 0);
    }
    pack_leaf_at(&mut fresh, &frame_2, [8.0, 8.0], None, true)?;
    let fresh_2 = resident_packed(&fresh, &frame_2)?;
    assert_range_matches(&packed_2, &fresh_2);
    Ok(())
}
