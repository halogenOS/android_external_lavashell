// SPDX-License-Identifier: GPL-3.0-only
use super::WorkingSpace;
use super::axis_rrect::AxisPlacementDependence;
use super::leaf_inputs::LeafInput;
use super::outlines::{ClipRegion, PlacementClipShape};
use super::path_mask::PathMaskClipSupport;
use super::range::{HEADER_RECORDS, RangePack};
use super::{Packing, RangeId};
use crate::error::{CountedValue, GpuDrawError};
use crate::frame_inputs::ExternalSamplingKey;
use crate::instance_space::{InstanceSpace, LeafKey};
use lavashell_draw::{
    ExecutionPlan, LoweringIdentity, PixelRect, Placement, PlannedLeaf, PrimitiveOp, PrimitiveShape,
};
use std::ops::Range;
use std::sync::Arc;

mod affine_update;
mod pieces;
mod prefix_reuse;
mod staging;
mod stored;

pub(super) use pieces::{
    LeafClipInterior, LeafOpPieces, LeafPiecesCursor, OpPieceSink, OpPieces, leaf_clip_interior,
};
use prefix_reuse::{HeldLeaf, OpPackEnd, PackedLeafOps};
use stored::{CachedLeafRunPiece, PlanLeafView, StoredLeafOps, build_cached_run_pieces};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlacementCompatibility {
    Compatible,
    Repack,
}

#[derive(Clone, Copy)]
struct LeafHeader {
    placements: [Placement; HEADER_RECORDS],
    len: usize,
}

impl LeafHeader {
    const fn from_parts(placements: [Placement; HEADER_RECORDS], len: usize) -> Self {
        Self { placements, len }
    }

    fn try_from_slice(slice: &[Placement]) -> Result<Self, GpuDrawError> {
        if slice.len() > HEADER_RECORDS {
            return Err(GpuDrawError::TooLarge {
                value: CountedValue::RecordEntries,
            });
        }
        let mut placements = [Placement::ROOT; HEADER_RECORDS];
        placements[..slice.len()].copy_from_slice(slice);
        Ok(Self {
            placements,
            len: slice.len(),
        })
    }

    fn as_slice(&self) -> &[Placement] {
        &self.placements[..self.len]
    }
}

pub(super) struct PlacedLeaf<Sampling> {
    key: LeafKey,
    blocks: Range<usize>,
    header: LeafHeader,
    pub(super) packed: Arc<PackedLeaf<Sampling>>,
    reused_in_place: bool,
}

pub(crate) struct PackedLeaf<Sampling> {
    working_space: WorkingSpace,
    lowering: Option<LoweringIdentity>,
    has_placement_dependence: bool,
    can_fast_reuse_under_box_placement: bool,
    placement_check_bounds: Option<PixelRect>,
    pub(super) local_drawn_bounds: Option<PixelRect>,
    pub(super) all_drawn_non_empty: bool,
    uniform_placement: Option<Placement>,
    ops: StoredLeafOps,
    path_mask_support: Vec<PathMaskClipSupport>,
    inputs: Box<[LeafInput<Sampling>]>,
    pub(super) pieces: LeafOpPieces<Sampling>,
    pub(super) cached_run_pieces: Box<[CachedLeafRunPiece<Sampling>]>,
    op_ends: Vec<OpPackEnd>,
    range: RangePack,
}

struct PackedLeafParts<Sampling> {
    working_space: WorkingSpace,
    lowering: Option<LoweringIdentity>,
    ops: StoredLeafOps,
    path_mask_support: Vec<PathMaskClipSupport>,
    inputs: Box<[LeafInput<Sampling>]>,
    pieces: LeafOpPieces<Sampling>,
    op_ends: Vec<OpPackEnd>,
    range: RangePack,
}

impl<Sampling: ExternalSamplingKey> PackedLeaf<Sampling> {
    fn new(parts: PackedLeafParts<Sampling>) -> Self {
        let mut has_placement_dependence = false;
        let mut can_fast_reuse_under_box_placement = true;
        let mut placement_check_bounds: Option<PixelRect> = None;
        let mut local_drawn_bounds: Option<PixelRect> = None;
        let mut all_drawn_non_empty = true;
        for (op_index, (op, op_pieces)) in
            parts.ops.ops().iter().zip(parts.pieces.iter()).enumerate()
        {
            for piece in op_pieces {
                match piece.axis_placement {
                    AxisPlacementDependence::None => {}
                    AxisPlacementDependence::RequiresBoxPlacementClip(region) => {
                        has_placement_dependence = true;
                        placement_check_bounds = Some(match placement_check_bounds {
                            Some(bounds) => bounds.union(region.quad),
                            None => region.quad,
                        });
                    }
                    AxisPlacementDependence::BlockedByCurvedPlacementClip(_)
                    | AxisPlacementDependence::PromotedPlacementClip(_) => {
                        has_placement_dependence = true;
                        can_fast_reuse_under_box_placement = false;
                    }
                }
                if let Some(bounds) = piece.drawn.bounds() {
                    local_drawn_bounds = Some(match local_drawn_bounds {
                        Some(existing) => existing.union(bounds),
                        None => bounds,
                    });
                    all_drawn_non_empty &= piece.drawn.all_non_empty();
                }
            }
            if matches!(op.shape(), PrimitiveShape::Path(_)) {
                has_placement_dependence = true;
                if let Some(quad) = op.visible_local_bounds().map(PixelRect::covered_pixels) {
                    let used_mask = op_pieces.iter().any(|piece| piece.mask.is_some());
                    if !used_mask
                        && parts.path_mask_support[op_index] != PathMaskClipSupport::Allowed
                    {
                        can_fast_reuse_under_box_placement = false;
                    }
                    placement_check_bounds = Some(match placement_check_bounds {
                        Some(bounds) => bounds.union(quad),
                        None => quad,
                    });
                }
            }
        }
        let uniform_placement = match parts.range.header.as_slice() {
            [only] if parts.range.placement_count() == 1 && parts.ops.all_have_placement(*only) => {
                Some(*only)
            }
            _ => None,
        };
        let cached_run_pieces = build_cached_run_pieces(parts.ops.ops(), &parts.pieces);
        Self {
            working_space: parts.working_space,
            lowering: parts.lowering,
            has_placement_dependence,
            can_fast_reuse_under_box_placement,
            placement_check_bounds,
            local_drawn_bounds,
            all_drawn_non_empty,
            uniform_placement,
            ops: parts.ops,
            path_mask_support: parts.path_mask_support,
            inputs: parts.inputs,
            pieces: parts.pieces,
            cached_run_pieces,
            op_ends: parts.op_ends,
            range: parts.range,
        }
    }
}

impl<Sampling: ExternalSamplingKey> PlacedLeaf<Sampling> {
    pub(super) fn range(&self) -> &RangePack {
        &self.packed.range
    }
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn place_leaves<Buffer: Clone>(
        &mut self,
        plan: &ExecutionPlan,
        space: &mut InstanceSpace<Sampling, Buffer>,
    ) -> Result<(), GpuDrawError> {
        let mut keys = space.take_leaf_keys();
        space.keep_planned_leaves(plan.leaves(), &mut keys);
        for (index, (leaf, key)) in plan.leaves().iter().zip(keys.drain(..)).enumerate() {
            let held = if let Some(resident) = space.leaf(&key) {
                let blocks = resident.blocks.clone();
                let packed = Arc::clone(&resident.packed);
                if let Some(header) = self.match_reused_header(&packed, plan, leaf)? {
                    self.use_inputs(&packed.inputs);
                    self.data.leaves.push(PlacedLeaf {
                        key,
                        blocks,
                        header,
                        packed,
                        reused_in_place: true,
                    });
                    continue;
                }
                if let Some((updated, header)) =
                    self.try_update_affine_path_leaf(&packed, plan, leaf)?
                {
                    self.use_inputs(&updated.inputs);
                    self.data.leaves.push(PlacedLeaf {
                        key,
                        blocks,
                        header,
                        packed: Arc::new(updated),
                        reused_in_place: true,
                    });
                    continue;
                }
                Some(HeldLeaf { blocks, packed })
            } else {
                None
            };
            let placed = self.pack_or_repack_leaf(plan, leaf, key, index, held.as_ref(), space)?;
            self.data.leaves.push(placed);
        }
        space.return_leaf_keys(keys);
        Ok(())
    }

    fn op_path_mask_support_with_placement(
        &self,
        op: &PrimitiveOp,
        placement: Placement,
    ) -> Result<PathMaskClipSupport, GpuDrawError> {
        if !matches!(op.shape(), PrimitiveShape::Path(_)) {
            return Ok(PathMaskClipSupport::Allowed);
        }
        let Some(quad) = op.visible_local_bounds().map(PixelRect::covered_pixels) else {
            return Ok(PathMaskClipSupport::Allowed);
        };
        self.placement_clip_path_mask_support(placement, quad)
    }

    fn match_reused_header(
        &mut self,
        packed: &PackedLeaf<Sampling>,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
    ) -> Result<Option<LeafHeader>, GpuDrawError> {
        if packed.working_space != self.working_space || packed.ops.ops().len() != leaf.ops().len()
        {
            return Ok(None);
        }
        let old_header = &packed.range.header;
        if old_header.len() > HEADER_RECORDS {
            return Ok(None);
        }
        let same_lowering =
            packed.lowering.is_some() && packed.lowering.as_ref() == leaf.lowering();
        if same_lowering
            && let Some(old_placement) = packed.uniform_placement
            && (!packed.has_placement_dependence
                || (old_placement.clip().is_none() && leaf.placement().clip().is_none())
                || (packed.can_fast_reuse_under_box_placement
                    && self.placement_allows_box_only_reuse(
                        leaf.placement(),
                        packed.placement_check_bounds,
                    )? == PlacementCompatibility::Compatible))
        {
            if !self.reads_the_same(&packed.inputs) {
                return Ok(None);
            }
            let mut placements = [Placement::ROOT; HEADER_RECORDS];
            placements[0] = leaf.placement();
            return Ok(Some(LeafHeader::from_parts(placements, 1)));
        }
        let leaf_view = PlanLeafView::of(plan, leaf);
        let ops = leaf_view.ops();
        let new_shapes = leaf_view.shapes(self.shapes);
        let has_body_placements = packed.range.placement_count() > old_header.len();
        let mut mapped = [None; HEADER_RECORDS];
        for (op_index, (old_op, new_op)) in packed.ops.ops().iter().zip(ops).enumerate() {
            if !same_lowering
                && !old_op.same_without_placement_in(packed.ops.shapes(), new_op, new_shapes)
            {
                return Ok(None);
            }
            let new_placement = leaf_view.op_placement(new_op);
            if self.op_placement_compatible_with_placement(
                packed,
                op_index,
                old_op,
                new_op,
                new_placement,
            )? != PlacementCompatibility::Compatible
            {
                return Ok(None);
            }
            let old_placement = packed.ops.op_placement(old_op);
            if let Some(slot) = old_header.iter().position(|&p| p == old_placement) {
                match mapped[slot] {
                    None => mapped[slot] = Some(new_placement),
                    Some(existing) if existing == new_placement => {}
                    Some(_) => return Ok(None),
                }
            } else if has_body_placements
                && (old_placement.offset() != new_placement.offset()
                    || old_placement.clip().is_some()
                    || new_placement.clip().is_some())
            {
                return Ok(None);
            }
        }
        if !self.reads_the_same(&packed.inputs) {
            return Ok(None);
        }
        let mut placements = [Placement::ROOT; HEADER_RECORDS];
        for (slot, mapped_placement) in mapped.iter().take(old_header.len()).enumerate() {
            let Some(placement) = *mapped_placement else {
                return Ok(None);
            };
            placements[slot] = placement;
        }
        Ok(Some(LeafHeader {
            placements,
            len: old_header.len(),
        }))
    }

    fn placement_allows_box_only_reuse(
        &self,
        placement: Placement,
        bounds: Option<PixelRect>,
    ) -> Result<PlacementCompatibility, GpuDrawError> {
        let Some(bounds) = bounds else {
            return Ok(PlacementCompatibility::Compatible);
        };
        Ok(
            match self.placement_clip_shape_within(placement, ClipRegion::rect(bounds))? {
                PlacementClipShape::BoxOnly => PlacementCompatibility::Compatible,
                PlacementClipShape::Curved => PlacementCompatibility::Repack,
            },
        )
    }

    fn placement_clip_matches_baked(
        &self,
        placement: Placement,
        region: ClipRegion,
    ) -> Result<PlacementCompatibility, GpuDrawError> {
        let (Some(mut clips), Some(baked_local_clip)) = (
            self.placement_local_axis_clips(placement),
            region.axis_shape,
        ) else {
            return Ok(PlacementCompatibility::Repack);
        };
        if clips.any(|(_, local)| local == baked_local_clip)
            && self.placement_clip_shape_within(placement, region)? == PlacementClipShape::BoxOnly
        {
            Ok(PlacementCompatibility::Compatible)
        } else {
            Ok(PlacementCompatibility::Repack)
        }
    }

    fn op_placement_compatible_with_placement(
        &self,
        packed: &PackedLeaf<Sampling>,
        op_index: usize,
        old_op: &PrimitiveOp,
        new_op: &PrimitiveOp,
        new_placement: Placement,
    ) -> Result<PlacementCompatibility, GpuDrawError> {
        let op_pieces = packed.pieces.op_pieces(op_index);
        for piece in op_pieces {
            let compatible = match piece.axis_placement {
                AxisPlacementDependence::None => true,
                AxisPlacementDependence::RequiresBoxPlacementClip(region) => {
                    self.placement_clip_shape_within(new_placement, region)?
                        == PlacementClipShape::BoxOnly
                }
                AxisPlacementDependence::BlockedByCurvedPlacementClip(region) => {
                    self.placement_clip_shape_within(new_placement, region)?
                        == PlacementClipShape::Curved
                }
                AxisPlacementDependence::PromotedPlacementClip(region) => {
                    self.placement_clip_matches_baked(new_placement, region)?
                        == PlacementCompatibility::Compatible
                }
            };
            if !compatible {
                return Ok(PlacementCompatibility::Repack);
            }
        }
        if matches!(old_op.shape(), PrimitiveShape::Path(_))
            && let Some(quad) = new_op.visible_local_bounds().map(PixelRect::covered_pixels)
        {
            let used_mask = op_pieces.iter().any(|piece| piece.mask.is_some());
            let clip_allows_mask = self.placement_clip_path_mask_support(new_placement, quad)?
                == PathMaskClipSupport::Allowed;
            if (used_mask && !clip_allows_mask)
                || (!used_mask
                    && clip_allows_mask
                    && packed.path_mask_support[op_index] != PathMaskClipSupport::Allowed)
            {
                return Ok(PlacementCompatibility::Repack);
            }
        }
        Ok(PlacementCompatibility::Compatible)
    }

    fn pack_leaf(
        &mut self,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        index: usize,
        block: usize,
    ) -> Result<PackedLeafOps<Sampling>, GpuDrawError> {
        self.target = RangeId::Leaf(index);
        self.data.inputs_scratch.clear();
        let result = self.fill_leaf(plan, leaf, block);
        self.target = RangeId::Frame;
        result
    }

    fn fill_leaf(
        &mut self,
        plan: &ExecutionPlan,
        leaf: &PlannedLeaf,
        block: usize,
    ) -> Result<PackedLeafOps<Sampling>, GpuDrawError> {
        self.range().restart_leaf(block)?;
        let leaf_view = PlanLeafView::of(plan, leaf);
        let ops = leaf_view.ops();
        let mut pieces = LeafOpPieces::with_op_capacity(ops.len());
        let mut op_ends = Vec::with_capacity(ops.len());
        let mut path_mask_support = Vec::with_capacity(ops.len());
        for (op_index, op) in ops.iter().enumerate() {
            let op_end = leaf_view.with_packed_op(op_index, |packed_op| {
                self.pack_leaf_op(packed_op, &mut pieces)
            })?;
            op_ends.push(op_end);
            let placement = leaf_view.op_placement(op);
            path_mask_support.push(self.op_path_mask_support_with_placement(op, placement)?);
        }
        Ok(PackedLeafOps {
            pieces,
            op_ends,
            path_mask_support,
            reused_input_ranges: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests;
