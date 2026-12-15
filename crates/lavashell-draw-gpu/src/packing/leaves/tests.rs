// SPDX-License-Identifier: GPL-3.0-only
mod lowering_shortcut;
mod prefix_reuse;
mod retention_and_runs;
mod tall_scroll;

use super::*;
use crate::error::GpuDrawError;
use crate::instance_space::ResidentLeaf;
use crate::packing::test_support::{NoExternalImages, SurfacePacker};
use lavashell_draw::{
    AffineTransform, CornerRadii, DrawError, FramePlanner, FrameSession, OutputHeadroom, Paint,
    PixelExtent, PixelRect, RetainedLeaf, RoundedRect, WorkingColor,
};
use lavashell_draw_shaders::records::PlacementRecord;
use lavashell_test_draw_gpu::StandInSampling;
use std::num::TryFromIntError;
use std::sync::Arc;

const SIDE: u32 = 128;

#[derive(Debug, thiserror::Error)]
enum LeafPackTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error(transparent)]
    IntegerRange(#[from] TryFromIntError),
    #[error("expected a resident packed leaf in instance space")]
    MissingResidentLeaf,
    #[error("no glyph face identifier is available")]
    ExhaustedGlyphFaces,
    #[error("expected a non-empty glyph run")]
    EmptyGlyphRun,
}

fn pack_leaf_at(
    packer: &mut SurfacePacker,
    leaf: &RetainedLeaf,
    offset: [f64; 2],
    outer_clip: Option<RoundedRect>,
    commit: bool,
) -> Result<(), LeafPackTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    let shift = AffineTransform::translation(offset[0], offset[1])?;
    draft.draw(|frame| {
        let place = |inner: &mut lavashell_draw::LeafDraft| {
            inner.transformed(shift, |moved| moved.place_retained(leaf));
        };
        match outer_clip {
            Some(clip) => frame.clipped(clip, place),
            None => place(frame),
        }
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, commit)?;
    Ok(())
}

fn resident_packed(
    packer: &SurfacePacker,
    leaf: &RetainedLeaf,
) -> Result<Arc<PackedLeaf<StandInSampling>>, LeafPackTestFailure> {
    let key = LeafKey {
        resident_id: leaf.resident_id().clone(),
        occurrence: 0,
    };
    packer
        .space
        .leaf(&key)
        .map(|resident| Arc::clone(&resident.packed))
        .ok_or(LeafPackTestFailure::MissingResidentLeaf)
}

fn card_leaf() -> Result<RetainedLeaf, DrawError> {
    let rect = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 40.0, 20.0)?);
    let paint = Paint::solid(WorkingColor::from_srgb_u8(180, 70, 90, 255));
    RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(rect, paint))
}

#[test]
fn integer_scrolling_a_retained_leaf_reuses_its_packed_body_and_writes_only_its_header()
-> Result<(), LeafPackTestFailure> {
    let leaf = card_leaf()?;
    let mut packer = SurfacePacker::new(SIDE)?;

    pack_leaf_at(&mut packer, &leaf, [10.25, 12.5], None, true)?;
    let initial_packed = resident_packed(&packer, &leaf)?;
    let initial_staged = packer.frame.staged_bytes.len();
    assert!(initial_staged > size_of::<PlacementRecord>());

    pack_leaf_at(&mut packer, &leaf, [10.25, 48.5], None, true)?;
    let scrolled_packed = resident_packed(&packer, &leaf)?;
    assert!(Arc::ptr_eq(&initial_packed, &scrolled_packed));
    assert_eq!(packer.frame.space_writes.len(), 1);
    assert_eq!(
        usize::try_from(packer.frame.space_writes[0].size.get())?,
        size_of::<PlacementRecord>()
    );

    pack_leaf_at(&mut packer, &leaf, [10.25, 48.5], None, true)?;
    assert!(Arc::ptr_eq(
        &initial_packed,
        &resident_packed(&packer, &leaf)?
    ));
    assert_eq!(packer.frame.space_writes, Vec::new());

    let clip = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 100.0, 100.0)?);
    pack_leaf_at(&mut packer, &leaf, [10.25, 64.5], Some(clip), true)?;
    assert!(Arc::ptr_eq(
        &initial_packed,
        &resident_packed(&packer, &leaf)?
    ));
    Ok(())
}

#[test]
fn uncommitted_scroll_and_eviction_roll_back_cleanly_on_the_next_frame()
-> Result<(), LeafPackTestFailure> {
    let first = card_leaf()?;
    let second = card_leaf()?;
    let mut packer = SurfacePacker::new(SIDE)?;

    pack_leaf_at(&mut packer, &first, [4.0, 8.0], None, true)?;
    let committed_packed = resident_packed(&packer, &first)?;
    let committed_end = packer.space.end();
    let first_key = LeafKey {
        resident_id: first.resident_id().clone(),
        occurrence: 0,
    };
    let committed_header = packer
        .space
        .leaf(&first_key)
        .ok_or(LeafPackTestFailure::MissingResidentLeaf)?
        .header;

    pack_leaf_at(&mut packer, &first, [4.0, 32.0], None, false)?;
    assert_ne!(
        packer
            .space
            .leaf(&first_key)
            .ok_or(LeafPackTestFailure::MissingResidentLeaf)?
            .header,
        committed_header
    );

    pack_leaf_at(&mut packer, &second, [4.0, 8.0], None, true)?;
    assert!(packer.space.leaf(&first_key).is_some());

    pack_leaf_at(&mut packer, &second, [4.0, 8.0], None, false)?;
    assert!(packer.space.leaf(&first_key).is_none());

    pack_leaf_at(&mut packer, &first, [4.0, 8.0], None, true)?;
    assert!(Arc::ptr_eq(
        &committed_packed,
        &resident_packed(&packer, &first)?
    ));
    assert_eq!(packer.frame.space_writes, Vec::new());
    pack_leaf_at(&mut packer, &first, [4.0, 8.0], None, true)?;
    assert_eq!(packer.space.end(), committed_end);
    Ok(())
}

fn clipped_card_leaf() -> Result<RetainedLeaf, DrawError> {
    let outer = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 40.0, 20.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let inner_clip = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 2.0, 36.0, 16.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let badge = RoundedRect::new(
        PixelRect::from_origin_size(6.0, 4.0, 20.0, 10.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let card_paint = Paint::solid(WorkingColor::from_srgb_u8(180, 70, 90, 255));
    let badge_paint = Paint::solid(WorkingColor::from_srgb_u8(60, 120, 220, 255));
    RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(outer, card_paint);
        leaf.clipped(inner_clip, |clipped| {
            clipped.fill_rounded_rect(badge, badge_paint);
        });
    })
}

#[test]
fn scrolling_past_earlier_culled_leaves_reuses_remaining_leaf_bodies_despite_shape_id_shifts()
-> Result<(), LeafPackTestFailure> {
    let top = clipped_card_leaf()?;
    let bottom = clipped_card_leaf()?;
    let mut packer = SurfacePacker::new(SIDE)?;
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();
    let extent = PixelExtent::new(SIDE, SIDE)?;

    let pack_scene = |packer: &mut SurfacePacker,
                      planner: &mut FramePlanner,
                      session: &mut FrameSession,
                      scroll_y: f64|
     -> Result<(), LeafPackTestFailure> {
        let top_shift = AffineTransform::translation(8.0, 10.0 + scroll_y)?;
        let bottom_shift = AffineTransform::translation(8.0, 70.0 + scroll_y)?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(top_shift, |placed| placed.place_retained(&top));
            frame.transformed(bottom_shift, |placed| placed.place_retained(&bottom));
        });
        let plan = planner.plan(draft.finish_borrowed())?;
        packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, true)?;
        Ok(())
    };

    pack_scene(&mut packer, &mut planner, &mut session, 0.0)?;
    let initial_bottom = resident_packed(&packer, &bottom)?;

    pack_scene(&mut packer, &mut planner, &mut session, -40.0)?;
    let scrolled_bottom = resident_packed(&packer, &bottom)?;
    assert!(Arc::ptr_eq(&initial_bottom, &scrolled_bottom));
    assert_eq!(packer.frame.space_writes.len(), 1);
    assert_eq!(
        usize::try_from(packer.frame.space_writes[0].size.get())?,
        size_of::<PlacementRecord>()
    );

    pack_scene(&mut packer, &mut planner, &mut session, -2.0)?;
    let returned_bottom = resident_packed(&packer, &bottom)?;
    assert!(Arc::ptr_eq(&initial_bottom, &returned_bottom));
    Ok(())
}

#[test]
fn pixel_snapped_fractional_density_scroll_reuses_packed_body_with_header_only_write()
-> Result<(), LeafPackTestFailure> {
    let leaf = clipped_card_leaf()?;
    let mut packer = SurfacePacker::new(SIDE)?;
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let density = 3.5;
    let scale = AffineTransform::scale(density, density)?;

    let pack_at_logical_scroll = |packer: &mut SurfacePacker,
                                  planner: &mut FramePlanner,
                                  session: &mut FrameSession,
                                  base_dp: f64,
                                  scroll_dp: f64|
     -> Result<(), LeafPackTestFailure> {
        let snapped_dp = (scroll_dp * density).round() / density;
        let scroll = AffineTransform::translation(0.0, snapped_dp)?;
        let card_pos = AffineTransform::translation(4.0, base_dp)?;
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.transformed(scale, |scaled| {
                scaled.transformed(scroll, |scrolled| {
                    scrolled.transformed(card_pos, |placed| placed.place_retained(&leaf));
                });
            });
        });
        let plan = planner.plan(draft.finish_borrowed())?;
        packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, true)?;
        Ok(())
    };

    let base_dp = 1173.0;
    pack_at_logical_scroll(&mut packer, &mut planner, &mut session, base_dp, -1169.43)?;
    let initial = resident_packed(&packer, &leaf)?;

    for logical_scroll in [-1167.29, -1163.81, -1158.14] {
        pack_at_logical_scroll(
            &mut packer,
            &mut planner,
            &mut session,
            base_dp,
            logical_scroll,
        )?;
        assert!(Arc::ptr_eq(&initial, &resident_packed(&packer, &leaf)?));
        assert_eq!(packer.frame.space_writes.len(), 1);
        assert_eq!(
            usize::try_from(packer.frame.space_writes[0].size.get())?,
            size_of::<PlacementRecord>()
        );
    }
    Ok(())
}

fn clone_packed_with_range(
    source: &PackedLeaf<StandInSampling>,
    range: PackedLeafRange,
) -> Arc<PackedLeaf<StandInSampling>> {
    Arc::new(PackedLeaf::new(PackedLeafParts {
        working_space: source.working_space,
        lowering: source.lowering.clone(),
        ops: source.ops.clone(),
        path_mask_support: source.path_mask_support.clone(),
        inputs: source.inputs.clone(),
        pieces: source.pieces.clone(),
        op_ends: source.op_ends.clone(),
        range,
    }))
}

#[test]
fn body_placement_leaf_with_clip_repacks_instead_of_reusing_stale_body_records()
-> Result<(), LeafPackTestFailure> {
    let leaf = card_leaf()?;
    let clip = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 100.0, 100.0)?,
        CornerRadii::uniform(8.0)?,
    );
    let mut packer = SurfacePacker::new(SIDE)?;
    pack_leaf_at(&mut packer, &leaf, [10.0, 12.0], Some(clip), true)?;
    let key = LeafKey {
        resident_id: leaf.resident_id().clone(),
        occurrence: 0,
    };
    let (blocks, header, body_written_in, initial) = {
        let resident = packer
            .space
            .leaf(&key)
            .ok_or(LeafPackTestFailure::MissingResidentLeaf)?;
        (
            resident.blocks.clone(),
            resident.header,
            resident.body_written_in(),
            Arc::clone(&resident.packed),
        )
    };
    let mut range = crate::packing::range::RangePack::default();
    let op_placement = initial.ops.op_placement(&initial.ops.ops()[0]);
    range.placement_at.extend([(op_placement, 0_u32)]);
    let body_placed = clone_packed_with_range(&initial, range.snapshot_packed_leaf());
    packer.space.hold_leaf(
        key,
        ResidentLeaf::with_body(blocks, header, Arc::clone(&body_placed), body_written_in),
    );

    pack_leaf_at(&mut packer, &leaf, [10.0, 12.0], Some(clip), true)?;
    assert!(!Arc::ptr_eq(
        &body_placed,
        &resident_packed(&packer, &leaf)?
    ));
    Ok(())
}

#[test]
fn unmapped_header_slot_prevents_leaf_reuse() -> Result<(), LeafPackTestFailure> {
    let leaf = card_leaf()?;
    let mut packer = SurfacePacker::new(SIDE)?;
    pack_leaf_at(&mut packer, &leaf, [10.0, 12.0], None, true)?;
    let key = LeafKey {
        resident_id: leaf.resident_id().clone(),
        occurrence: 0,
    };
    let (blocks, header, body_written_in, initial) = {
        let resident = packer
            .space
            .leaf(&key)
            .ok_or(LeafPackTestFailure::MissingResidentLeaf)?;
        (
            resident.blocks.clone(),
            resident.header,
            resident.body_written_in(),
            Arc::clone(&resident.packed),
        )
    };
    let mut range = crate::packing::range::RangePack::default();
    range.words.restart(initial.range.words_at());
    range
        .words
        .extend_record_body(initial.range.words_slice().iter().copied());
    range.instances = initial.range.instances.to_vec();
    let op_placement = initial.ops.op_placement(&initial.ops.ops()[0]);
    range.header.push(op_placement)?;
    range.header.push(Placement::ROOT)?;
    range
        .placement_at
        .extend([(op_placement, 0_u32), (Placement::ROOT, 1_u32)]);
    let unmapped = clone_packed_with_range(&initial, range.snapshot_packed_leaf());
    packer.space.hold_leaf(
        key,
        ResidentLeaf::with_body(blocks, header, Arc::clone(&unmapped), body_written_in),
    );

    pack_leaf_at(&mut packer, &leaf, [10.0, 24.0], None, true)?;
    assert!(!Arc::ptr_eq(&unmapped, &resident_packed(&packer, &leaf)?));
    Ok(())
}

#[test]
fn stable_resident_id_reuses_held_blocks_in_place_across_content_repaints()
-> Result<(), LeafPackTestFailure> {
    let rect = RoundedRect::sharp(PixelRect::from_origin_size(0.0, 0.0, 40.0, 20.0)?);
    let red = Paint::solid(WorkingColor::from_srgb_u8(200, 50, 70, 255));
    let green = Paint::solid(WorkingColor::from_srgb_u8(50, 190, 90, 255));
    let blue = Paint::solid(WorkingColor::from_srgb_u8(50, 90, 210, 255));
    let canvas_frame_1 = RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(rect, red))?;
    let canvas_frame_2 =
        RetainedLeaf::record_with_resident_id(canvas_frame_1.resident_id().clone(), |leaf| {
            leaf.fill_rounded_rect(rect, green);
        })?;
    let tail_leaf = RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(rect, blue))?;
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let mut packer = SurfacePacker::new(SIDE)?;
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();

    let tail_shift = AffineTransform::translation(0.0, 32.0)?;
    let mut pack_pair = |packer: &mut SurfacePacker,
                         first: &RetainedLeaf,
                         second: &RetainedLeaf|
     -> Result<(), LeafPackTestFailure> {
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.place_retained(first);
            frame.transformed(tail_shift, |moved| moved.place_retained(second));
        });
        let plan = planner.plan(draft.finish_borrowed())?;
        packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, true)?;
        Ok(())
    };

    pack_pair(&mut packer, &canvas_frame_1, &tail_leaf)?;
    let key = LeafKey {
        resident_id: canvas_frame_1.resident_id().clone(),
        occurrence: 0,
    };
    let (initial_blocks, initial_packed, initial_lowering) = {
        let resident = packer
            .space
            .leaf(&key)
            .ok_or(LeafPackTestFailure::MissingResidentLeaf)?;
        (
            resident.blocks.clone(),
            Arc::clone(&resident.packed),
            resident.packed.lowering.clone(),
        )
    };
    let initial_end = packer.space.end();
    assert!(initial_lowering.is_some());

    pack_pair(&mut packer, &canvas_frame_1, &tail_leaf)?;
    let unchanged_packed = packer
        .space
        .leaf(&key)
        .map(|resident| Arc::clone(&resident.packed))
        .ok_or(LeafPackTestFailure::MissingResidentLeaf)?;
    assert!(Arc::ptr_eq(&initial_packed, &unchanged_packed));
    assert_eq!(packer.frame.space_writes, Vec::new());

    pack_pair(&mut packer, &canvas_frame_2, &tail_leaf)?;
    let (repainted_blocks, repainted_packed, repainted_lowering) = {
        let resident = packer
            .space
            .leaf(&key)
            .ok_or(LeafPackTestFailure::MissingResidentLeaf)?;
        (
            resident.blocks.clone(),
            Arc::clone(&resident.packed),
            resident.packed.lowering.clone(),
        )
    };
    assert_eq!(repainted_blocks, initial_blocks);
    assert_eq!(packer.space.end(), initial_end);
    assert!(!Arc::ptr_eq(&initial_packed, &repainted_packed));
    assert_ne!(initial_lowering, repainted_lowering);
    assert_ne!(packer.frame.space_writes, Vec::new());
    Ok(())
}
