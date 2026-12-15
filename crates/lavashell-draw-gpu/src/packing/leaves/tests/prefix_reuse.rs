// SPDX-License-Identifier: GPL-3.0-only
mod fallback;

use super::{LeafPackTestFailure, SIDE, pack_leaf_at, resident_packed};
use crate::instance_space::LeafKey;
use crate::packing::leaves::PackedLeaf;
use crate::packing::test_support::{NoExternalImages, SurfacePacker};
use lavashell_draw::{
    AffineTransform, CornerRadii, DrawError, FillRule, FramePlanner, FrameSession, GlyphAtlas,
    GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops, InterpolationSpace,
    OutputHeadroom, Paint, PathCommand, PathContour, PathData, PixelExtent, PixelRect,
    RetainedLeaf, RoundedRect, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::records::Words;
use lavashell_test_draw_gpu::StandInSampling;
use std::ops::Range;
use std::sync::Arc;

fn resident_blocks_and_packed(
    packer: &SurfacePacker,
    leaf: &RetainedLeaf,
) -> Result<(Range<usize>, Arc<PackedLeaf<StandInSampling>>), LeafPackTestFailure> {
    let key = LeafKey {
        resident_id: leaf.resident_id().clone(),
        occurrence: 0,
    };
    let resident = packer
        .space
        .leaf(&key)
        .ok_or(LeafPackTestFailure::MissingResidentLeaf)?;
    Ok((resident.blocks.clone(), Arc::clone(&resident.packed)))
}

fn fresh_packed_at_block(
    leaf: &RetainedLeaf,
    offset: [f64; 2],
    outer_clip: Option<RoundedRect>,
    target_block: usize,
) -> Result<Arc<PackedLeaf<StandInSampling>>, LeafPackTestFailure> {
    let mut fresh = SurfacePacker::new(SIDE)?;
    if target_block > 0 {
        let reserved = fresh.space.allocate(target_block);
        assert_eq!(reserved, 0);
    }
    pack_leaf_at(&mut fresh, leaf, offset, outer_clip, true)?;
    let (blocks, packed) = resident_blocks_and_packed(&fresh, leaf)?;
    assert_eq!(blocks.start, target_block);
    Ok(packed)
}

fn assert_range_matches(
    actual: &PackedLeaf<StandInSampling>,
    expected: &PackedLeaf<StandInSampling>,
) {
    assert_eq!(actual.range.words_at(), expected.range.words_at());
    assert_eq!(
        actual.range.has_geometry_tables(),
        expected.range.has_geometry_tables()
    );
    assert_eq!(actual.range.header, expected.range.header);
    assert_eq!(
        actual.range.image().collect::<Vec<Words>>(),
        expected.range.image().collect::<Vec<Words>>()
    );
    assert_eq!(actual.op_ends, expected.op_ends);
    assert_eq!(actual.pieces.len(), expected.pieces.len());
    for (left_pieces, right_pieces) in actual.pieces.iter().zip(expected.pieces.iter()) {
        assert_eq!(left_pieces.len(), right_pieces.len());
        for (left, right) in left_pieces.iter().zip(right_pieces) {
            assert_eq!(left.instances, right.instances);
            assert_eq!(left.drawn, right.drawn);
            assert_eq!(left.coverage, right.coverage);
            assert_eq!(left.needs, right.needs);
            assert_eq!(left.axis_placement, right.axis_placement);
        }
    }
}

fn curved_path(shift_x: f64) -> Result<Arc<PathData>, DrawError> {
    let p = |x: f64, y: f64| VectorPoint::new(x + shift_x, y);
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(p(2.0, 12.0)?),
            PathCommand::CubicTo(p(2.0, 2.0)?, p(22.0, 2.0)?, p(22.0, 12.0)?),
            PathCommand::QuadTo(p(22.0, 22.0)?, p(12.0, 22.0)?),
            PathCommand::LineTo(p(2.0, 12.0)?),
        ],
    )])))
}

fn gradient_paint() -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(230, 80, 50, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(50, 140, 230, 255),
        )],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(40.0, 0.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

#[test]
fn changed_suffix_and_shrinking_leaf_reuse_prefix_in_place_and_match_fresh_pack()
-> Result<(), LeafPackTestFailure> {
    let card = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 64.0, 24.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let track = RoundedRect::new(
        PixelRect::from_origin_size(4.0, 8.0, 56.0, 8.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let fill_a = RoundedRect::sharp(PixelRect::from_origin_size(4.0, 8.0, 18.0, 8.0)?);
    let fill_b = RoundedRect::sharp(PixelRect::from_origin_size(4.0, 8.0, 42.0, 8.0)?);
    let card_paint = Paint::solid(WorkingColor::from_srgb_u8(32, 38, 48, 255));
    let track_paint = Paint::solid(WorkingColor::from_srgb_u8(60, 70, 84, 255));
    let fill_paint = Paint::solid(WorkingColor::from_srgb_u8(64, 180, 240, 255));

    let frame_1 = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(card, card_paint.clone());
        leaf.fill_rounded_rect(track, track_paint.clone());
        leaf.fill_rounded_rect(fill_a, fill_paint.clone());
    })?;
    let resident_id = frame_1.resident_id().clone();
    let frame_2 = RetainedLeaf::record_with_resident_id(resident_id.clone(), |leaf| {
        leaf.fill_rounded_rect(card, card_paint.clone());
        leaf.fill_rounded_rect(track, track_paint.clone());
        leaf.fill_rounded_rect(fill_b, fill_paint.clone());
    })?;
    let frame_3_shrunk = RetainedLeaf::record_with_resident_id(resident_id, |leaf| {
        leaf.fill_rounded_rect(card, card_paint.clone());
        leaf.fill_rounded_rect(track, track_paint.clone());
    })?;

    let mut packer = SurfacePacker::new(SIDE)?;
    pack_leaf_at(&mut packer, &frame_1, [8.0, 10.0], None, true)?;
    let (blocks_1, packed_1) = resident_blocks_and_packed(&packer, &frame_1)?;

    pack_leaf_at(&mut packer, &frame_2, [8.0, 10.0], None, true)?;
    let (blocks_2, packed_2) = resident_blocks_and_packed(&packer, &frame_2)?;
    assert_eq!(blocks_2, blocks_1);
    assert_eq!(packed_2.op_ends[..2], packed_1.op_ends[..2]);
    let prefix_words = packed_1.op_ends[1].words;
    assert_eq!(
        &packed_2.range.words_slice()[..prefix_words],
        &packed_1.range.words_slice()[..prefix_words]
    );
    let fresh_2 = fresh_packed_at_block(&frame_2, [8.0, 10.0], None, blocks_2.start)?;
    assert_range_matches(&packed_2, &fresh_2);

    pack_leaf_at(&mut packer, &frame_3_shrunk, [8.0, 10.0], None, true)?;
    let (blocks_3, packed_3) = resident_blocks_and_packed(&packer, &frame_3_shrunk)?;
    assert_eq!(blocks_3, blocks_1);
    assert_eq!(packed_3.op_ends.as_ref(), &packed_1.op_ends[..2]);
    let fresh_3 = fresh_packed_at_block(&frame_3_shrunk, [8.0, 10.0], None, blocks_3.start)?;
    assert_range_matches(&packed_3, &fresh_3);
    Ok(())
}

#[test]
fn changed_prefix_changed_middle_and_changed_shapes_with_scroll_match_fresh_pack()
-> Result<(), LeafPackTestFailure> {
    let bg = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 56.0, 24.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let mid_a = RoundedRect::sharp(PixelRect::from_origin_size(4.0, 4.0, 16.0, 16.0)?);
    let mid_b = RoundedRect::new(
        PixelRect::from_origin_size(4.0, 4.0, 28.0, 16.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let cap = RoundedRect::new(
        PixelRect::from_origin_size(36.0, 6.0, 14.0, 12.0)?,
        CornerRadii::uniform(3.0)?,
    );
    let dark = Paint::solid(WorkingColor::from_srgb_u8(36, 42, 54, 255));
    let alt_dark = Paint::solid(WorkingColor::from_srgb_u8(54, 42, 36, 255));
    let cyan = Paint::solid(WorkingColor::from_srgb_u8(60, 180, 220, 255));
    let amber = Paint::solid(WorkingColor::from_srgb_u8(230, 160, 50, 255));

    let base = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(bg, dark.clone());
        leaf.fill_rounded_rect(mid_a, cyan.clone());
        leaf.fill_rounded_rect(cap, amber.clone());
    })?;
    let resident_id = base.resident_id().clone();
    let middle_changed = RetainedLeaf::record_with_resident_id(resident_id.clone(), |leaf| {
        leaf.fill_rounded_rect(bg, dark.clone());
        leaf.fill_rounded_rect(mid_b, cyan.clone());
        leaf.fill_rounded_rect(cap, amber.clone());
    })?;
    let prefix_changed = RetainedLeaf::record_with_resident_id(resident_id, |leaf| {
        leaf.fill_rounded_rect(bg, alt_dark.clone());
        leaf.fill_rounded_rect(mid_b, cyan.clone());
        leaf.fill_rounded_rect(cap, amber.clone());
    })?;

    let mut packer = SurfacePacker::new(SIDE)?;
    pack_leaf_at(&mut packer, &base, [6.0, 8.0], None, true)?;
    let packed_base = resident_packed(&packer, &base)?;

    pack_leaf_at(&mut packer, &middle_changed, [6.0, 36.0], None, true)?;
    let (blocks_mid, packed_mid) = resident_blocks_and_packed(&packer, &middle_changed)?;
    assert_eq!(packed_mid.op_ends[0], packed_base.op_ends[0]);
    let fresh_mid = fresh_packed_at_block(&middle_changed, [6.0, 36.0], None, blocks_mid.start)?;
    assert_range_matches(&packed_mid, &fresh_mid);

    let curved_clip = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 48.0, 48.0)?,
        CornerRadii::uniform(14.0)?,
    );
    pack_leaf_at(
        &mut packer,
        &middle_changed,
        [0.0, 0.0],
        Some(curved_clip),
        true,
    )?;
    let (blocks_clipped, packed_clipped) = resident_blocks_and_packed(&packer, &middle_changed)?;
    let fresh_clipped = fresh_packed_at_block(
        &middle_changed,
        [0.0, 0.0],
        Some(curved_clip),
        blocks_clipped.start,
    )?;
    assert_range_matches(&packed_clipped, &fresh_clipped);

    pack_leaf_at(&mut packer, &prefix_changed, [6.0, 36.0], None, true)?;
    let (blocks_prefix, packed_prefix) = resident_blocks_and_packed(&packer, &prefix_changed)?;
    let fresh_prefix =
        fresh_packed_at_block(&prefix_changed, [6.0, 36.0], None, blocks_prefix.start)?;
    assert_range_matches(&packed_prefix, &fresh_prefix);
    Ok(())
}

#[test]
fn prefix_with_path_mask_and_gradient_ramp_reuses_until_evicted_or_changed()
-> Result<(), LeafPackTestFailure> {
    let atlas_side = 256;
    let path_a = curved_path(0.0)?;
    let path_b = curved_path(6.0)?;
    let ramp_paint = gradient_paint()?;
    let bar_a = RoundedRect::sharp(PixelRect::from_origin_size(28.0, 4.0, 12.0, 12.0)?);
    let bar_b = RoundedRect::sharp(PixelRect::from_origin_size(28.0, 4.0, 26.0, 12.0)?);
    let solid = Paint::solid(WorkingColor::from_srgb_u8(90, 200, 140, 255));

    let frame_1 = RetainedLeaf::record(|leaf| {
        leaf.fill_path(Arc::clone(&path_a), FillRule::NonZero, ramp_paint.clone());
        leaf.fill_rounded_rect(bar_a, solid.clone());
    })?;
    let resident_id = frame_1.resident_id().clone();
    let frame_2 = RetainedLeaf::record_with_resident_id(resident_id.clone(), |leaf| {
        leaf.fill_path(Arc::clone(&path_a), FillRule::NonZero, ramp_paint.clone());
        leaf.fill_rounded_rect(bar_b, solid.clone());
    })?;
    let frame_3 = RetainedLeaf::record_with_resident_id(resident_id, |leaf| {
        leaf.fill_path(Arc::clone(&path_b), FillRule::NonZero, ramp_paint.clone());
        leaf.fill_rounded_rect(bar_b, solid.clone());
    })?;

    let mut packer = SurfacePacker::new(atlas_side)?;
    pack_leaf_at(&mut packer, &frame_1, [8.0, 8.0], None, true)?;
    let (blocks_1, packed_1) = resident_blocks_and_packed(&packer, &frame_1)?;
    assert_eq!(packed_1.inputs.len(), 2);

    pack_leaf_at(&mut packer, &frame_2, [8.0, 8.0], None, true)?;
    let (blocks_2, packed_2) = resident_blocks_and_packed(&packer, &frame_2)?;
    assert_eq!(blocks_2, blocks_1);
    assert_eq!(packed_2.op_ends[0], packed_1.op_ends[0]);
    assert_eq!(packed_2.inputs, packed_1.inputs);
    assert_eq!(packer.frame.mask_uploads.len(), 0);

    let fresh_atlas = GlyphAtlas::new(&crate::packing::test_support::UnlimitedAtlasHost {
        side: atlas_side,
        frames: lavashell_draw::FramesInFlight::default(),
    });
    packer.atlas = fresh_atlas;
    pack_leaf_at(&mut packer, &frame_2, [8.0, 8.0], None, true)?;
    assert_eq!(packer.frame.mask_uploads.len(), 2);
    let packed_reloaded = resident_packed(&packer, &frame_2)?;
    let mut fresh_for_2 = SurfacePacker::new(atlas_side)?;
    pack_leaf_at(&mut fresh_for_2, &frame_2, [8.0, 8.0], None, true)?;
    let fresh_2 = resident_packed(&fresh_for_2, &frame_2)?;
    assert_range_matches(&packed_reloaded, &fresh_2);

    packer.atlas = GlyphAtlas::new(&crate::packing::test_support::UnlimitedAtlasHost {
        side: atlas_side,
        frames: lavashell_draw::FramesInFlight::default(),
    });
    pack_leaf_at(&mut packer, &frame_3, [8.0, 8.0], None, true)?;
    let packed_3 = resident_packed(&packer, &frame_3)?;
    let mut fresh_for_3 = SurfacePacker::new(atlas_side)?;
    pack_leaf_at(&mut fresh_for_3, &frame_3, [8.0, 8.0], None, true)?;
    let fresh_3 = resident_packed(&fresh_for_3, &frame_3)?;
    assert_range_matches(&packed_3, &fresh_3);
    Ok(())
}

#[test]
fn outgrowing_held_blocks_relocates_base_address_and_repacks_without_stale_pointers()
-> Result<(), LeafPackTestFailure> {
    let bg = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 48.0, 20.0)?,
        CornerRadii::uniform(5.0)?,
    );
    let dot = RoundedRect::sharp(PixelRect::from_origin_size(4.0, 4.0, 6.0, 6.0)?);
    let bg_paint = Paint::solid(WorkingColor::from_srgb_u8(40, 50, 70, 255));
    let accent = Paint::solid(WorkingColor::from_srgb_u8(210, 90, 80, 255));
    let blocker_paint = Paint::solid(WorkingColor::from_srgb_u8(70, 140, 190, 255));

    let small = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(bg, bg_paint.clone());
        leaf.fill_rounded_rect(dot, accent.clone());
    })?;
    let mut grown_rects = Vec::new();
    for step in 0..12 {
        let x = f64::from(step) * 3.0;
        grown_rects.push(RoundedRect::new(
            PixelRect::from_origin_size(x, 2.0, 10.0, 14.0)?,
            CornerRadii::uniform(2.0)?,
        ));
    }
    let grown = RetainedLeaf::record_with_resident_id(small.resident_id().clone(), |leaf| {
        leaf.fill_rounded_rect(bg, bg_paint.clone());
        for rect in &grown_rects {
            leaf.fill_rounded_rect(*rect, accent.clone());
        }
    })?;
    let blocker = RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(bg, blocker_paint))?;

    let extent = PixelExtent::new(SIDE, SIDE)?;
    let blocker_shift = AffineTransform::translation(0.0, 32.0)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut packer = SurfacePacker::new(SIDE)?;

    let mut pack_pair = |packer: &mut SurfacePacker,
                         first_leaf: &RetainedLeaf|
     -> Result<(), LeafPackTestFailure> {
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.place_retained(first_leaf);
            frame.transformed(blocker_shift, |moved| moved.place_retained(&blocker));
        });
        let plan = planner.plan(draft.finish_borrowed())?;
        packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, true)?;
        Ok(())
    };

    pack_pair(&mut packer, &small)?;
    let (blocks_small, packed_small) = resident_blocks_and_packed(&packer, &small)?;
    assert_eq!(packed_small.op_ends.len(), 2);

    pack_pair(&mut packer, &grown)?;
    let (blocks_grown, packed_grown) = resident_blocks_and_packed(&packer, &grown)?;
    assert_ne!(blocks_grown.start, blocks_small.start);
    let fresh_grown = fresh_packed_at_block(&grown, [0.0, 0.0], None, blocks_grown.start)?;
    assert_range_matches(&packed_grown, &fresh_grown);
    Ok(())
}

#[test]
fn changed_op_zero_reuses_unchanged_tail_ops_and_matches_fresh_pack()
-> Result<(), LeafPackTestFailure> {
    let atlas_side = 256;
    let bar_a = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 2.0, 8.0, 14.0)?,
        CornerRadii::uniform(2.0)?,
    );
    let bar_b = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 2.0, 8.0, 28.0)?,
        CornerRadii::uniform(2.0)?,
    );
    let bar_sharp = RoundedRect::sharp(PixelRect::from_origin_size(2.0, 2.0, 8.0, 20.0)?);
    let badge = RoundedRect::new(
        PixelRect::from_origin_size(40.0, 4.0, 20.0, 16.0)?,
        CornerRadii::uniform(5.0)?,
    );
    let icon = curved_path(12.0)?;
    let bar_paint = Paint::solid(WorkingColor::from_srgb_u8(64, 190, 240, 255));
    let bar_alt = Paint::solid(WorkingColor::from_srgb_u8(240, 140, 64, 255));
    let ramp_paint = gradient_paint()?;
    let badge_paint = Paint::solid(WorkingColor::from_srgb_u8(90, 120, 210, 255));

    let frame_1 = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(bar_a, bar_paint.clone());
        leaf.fill_path(Arc::clone(&icon), FillRule::NonZero, ramp_paint.clone());
        leaf.fill_rounded_rect(badge, badge_paint.clone());
    })?;
    let resident_id = frame_1.resident_id().clone();
    let frame_2 = RetainedLeaf::record_with_resident_id(resident_id.clone(), |leaf| {
        leaf.fill_rounded_rect(bar_b, bar_alt.clone());
        leaf.fill_path(Arc::clone(&icon), FillRule::NonZero, ramp_paint.clone());
        leaf.fill_rounded_rect(badge, badge_paint.clone());
    })?;
    let frame_3 = RetainedLeaf::record_with_resident_id(resident_id, |leaf| {
        leaf.fill_rounded_rect(bar_sharp, bar_paint.clone());
        leaf.fill_path(Arc::clone(&icon), FillRule::NonZero, ramp_paint.clone());
        leaf.fill_rounded_rect(badge, badge_paint.clone());
    })?;

    let mut packer = SurfacePacker::new(atlas_side)?;
    pack_leaf_at(&mut packer, &frame_1, [8.0, 8.0], None, true)?;
    let (blocks_1, packed_1) = resident_blocks_and_packed(&packer, &frame_1)?;
    assert_eq!(packed_1.inputs.len(), 2);

    let fresh_at = |leaf: &RetainedLeaf,
                    offset: [f64; 2],
                    target_block: usize|
     -> Result<Arc<PackedLeaf<StandInSampling>>, LeafPackTestFailure> {
        let mut fresh = SurfacePacker::new(atlas_side)?;
        if target_block > 0 {
            assert_eq!(fresh.space.allocate(target_block), 0);
        }
        pack_leaf_at(&mut fresh, leaf, offset, None, true)?;
        let (blocks, result) = resident_blocks_and_packed(&fresh, leaf)?;
        assert_eq!(blocks.start, target_block);
        Ok(result)
    };

    pack_leaf_at(&mut packer, &frame_2, [8.0, 8.0], None, true)?;
    let (blocks_2, packed_2) = resident_blocks_and_packed(&packer, &frame_2)?;
    assert_eq!(blocks_2, blocks_1);
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    assert_eq!(packed_2.op_ends[1..], packed_1.op_ends[1..]);
    let fresh_2 = fresh_at(&frame_2, [8.0, 8.0], blocks_2.start)?;
    assert_range_matches(&packed_2, &fresh_2);

    pack_leaf_at(&mut packer, &frame_3, [8.0, 24.0], None, true)?;
    let (blocks_3, packed_3) = resident_blocks_and_packed(&packer, &frame_3)?;
    assert_eq!(blocks_3, blocks_1);
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    let fresh_3 = fresh_at(&frame_3, [8.0, 24.0], blocks_3.start)?;
    assert_range_matches(&packed_3, &fresh_3);
    Ok(())
}

#[test]
fn shared_rounded_placement_clip_at_origin_repacks_tail_ops_bit_for_bit()
-> Result<(), LeafPackTestFailure> {
    let outer_clip = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 48.0, 48.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let corner_a = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 24.0, 24.0)?);
    let interior_a = RoundedRect::sharp(PixelRect::from_origin_size(14.0, 14.0, 12.0, 12.0)?);
    let rounded_a = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 24.0, 24.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let corner_b = RoundedRect::sharp(PixelRect::from_origin_size(24.0, 0.0, 24.0, 24.0)?);
    let blue = Paint::solid(WorkingColor::from_srgb_u8(60, 140, 220, 255));
    let coral = Paint::solid(WorkingColor::from_srgb_u8(220, 90, 70, 255));

    let frame_1 = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(corner_a, blue.clone());
        leaf.fill_rounded_rect(corner_b, coral.clone());
    })?;
    let resident_id = frame_1.resident_id().clone();
    let frame_2_unpromoted = RetainedLeaf::record_with_resident_id(resident_id.clone(), |leaf| {
        leaf.fill_rounded_rect(interior_a, blue.clone());
        leaf.fill_rounded_rect(corner_b, coral.clone());
    })?;
    let frame_3_rounded = RetainedLeaf::record_with_resident_id(resident_id, |leaf| {
        leaf.fill_rounded_rect(rounded_a, blue.clone());
        leaf.fill_rounded_rect(corner_b, coral.clone());
    })?;

    let mut packer = SurfacePacker::new(SIDE)?;
    pack_leaf_at(&mut packer, &frame_1, [0.0, 0.0], Some(outer_clip), true)?;
    let packed_1 = resident_packed(&packer, &frame_1)?;
    assert_ne!(
        packed_1.op_ends[1].reuse,
        crate::packing::leaves::prefix_reuse::OpReuseEligibility::PrefixAndTail
    );

    for mutated in [&frame_2_unpromoted, &frame_3_rounded] {
        pack_leaf_at(&mut packer, mutated, [0.0, 0.0], Some(outer_clip), true)?;
        let (blocks, actual) = resident_blocks_and_packed(&packer, mutated)?;
        let fresh = fresh_packed_at_block(mutated, [0.0, 0.0], Some(outer_clip), blocks.start)?;
        assert_range_matches(&actual, &fresh);
    }
    Ok(())
}
