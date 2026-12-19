// SPDX-License-Identifier: GPL-3.0-only
use super::PackedLeaf;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::geometry::OpPiece;
use crate::packing::needs::PieceNeeds;
use crate::packing::outlines::{ClipRegion, encloses};
use crate::packing::{Packing, RangeId};
use lavashell_draw::{ExecutionPlan, Placement};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(in crate::packing) enum LeafClipInterior {
    PerPiece,
    ZeroNeeds {
        placement: Placement,
        encloses_box: bool,
    },
}

impl LeafClipInterior {
    pub(in crate::packing) fn fast_for(self, target: Placement) -> Option<(Placement, bool)> {
        match self {
            Self::ZeroNeeds {
                placement,
                encloses_box,
            } if target == placement => Some((placement, encloses_box)),
            Self::PerPiece | Self::ZeroNeeds { .. } => None,
        }
    }
}

pub(in crate::packing) struct LeafPiecesCursor<Sampling> {
    index: usize,
    ops: Range<usize>,
    packed: Arc<PackedLeaf<Sampling>>,
    clip_interior: LeafClipInterior,
}

pub(in crate::packing) struct OpPieceSink<'pieces, Sampling> {
    pieces: &'pieces mut Vec<OpPiece<Sampling>>,
    start: usize,
}

impl<'pieces, Sampling> OpPieceSink<'pieces, Sampling> {
    pub(in crate::packing) const fn from_vec(pieces: &'pieces mut Vec<OpPiece<Sampling>>) -> Self {
        let start = pieces.len();
        Self { pieces, start }
    }

    pub(in crate::packing) fn push(&mut self, piece: OpPiece<Sampling>) {
        self.pieces.push(piece);
    }

    pub(in crate::packing) fn extend(
        &mut self,
        pieces: impl IntoIterator<Item = OpPiece<Sampling>>,
    ) {
        self.pieces.extend(pieces);
    }

    pub(in crate::packing) const fn len(&self) -> usize {
        self.pieces.len() - self.start
    }
}

#[derive(Debug)]
pub(in crate::packing) struct LeafOpPiecesScratch<Sampling> {
    pieces: Vec<OpPiece<Sampling>>,
    ends: Vec<usize>,
}

impl<Sampling> Default for LeafOpPiecesScratch<Sampling> {
    fn default() -> Self {
        Self {
            pieces: Vec::new(),
            ends: Vec::new(),
        }
    }
}

impl<Sampling> LeafOpPiecesScratch<Sampling> {
    pub(super) fn clear(&mut self) {
        self.pieces.clear();
        self.ends.clear();
    }

    pub(super) fn reserve_ops(&mut self, ops: usize) {
        self.pieces.reserve(ops);
        self.ends.reserve(ops);
    }

    pub(super) fn push_op<T, E>(
        &mut self,
        fill: impl FnOnce(&mut OpPieceSink<'_, Sampling>) -> Result<T, E>,
    ) -> Result<T, E> {
        let start = self.pieces.len();
        let mut sink = OpPieceSink {
            pieces: &mut self.pieces,
            start,
        };
        match fill(&mut sink) {
            Ok(value) => {
                self.ends.push(self.pieces.len());
                Ok(value)
            }
            Err(error) => {
                self.pieces.truncate(start);
                Err(error)
            }
        }
    }

    pub(super) fn extend_op(&mut self, op_pieces: impl IntoIterator<Item = OpPiece<Sampling>>) {
        self.pieces.extend(op_pieces);
        self.ends.push(self.pieces.len());
    }

    pub(super) fn extend_prefix_with_range(
        &mut self,
        source: &LeafOpPieces<Sampling>,
        op_count: usize,
        range: RangeId,
    ) where
        Sampling: Clone,
    {
        if op_count == 0 {
            return;
        }
        let base = self.pieces.len();
        let piece_count = source.ends[op_count - 1];
        self.pieces.reserve(piece_count);
        self.pieces
            .extend(source.pieces[..piece_count].iter().map(|piece| OpPiece {
                range,
                ..piece.clone()
            }));
        self.ends.reserve(op_count);
        self.ends
            .extend(source.ends[..op_count].iter().map(|&end| base + end));
    }

    pub(super) fn take_packed(&mut self) -> LeafOpPieces<Sampling> {
        let pieces: Box<[OpPiece<Sampling>]> = self.pieces.drain(..).collect();
        let ends: Box<[usize]> = self.ends.drain(..).collect();
        LeafOpPieces { pieces, ends }
    }
}

#[derive(Clone, Debug)]
pub(in crate::packing) struct LeafOpPieces<Sampling> {
    pieces: Box<[OpPiece<Sampling>]>,
    ends: Box<[usize]>,
}

impl<Sampling> LeafOpPieces<Sampling> {
    pub(in crate::packing) const fn len(&self) -> usize {
        self.ends.len()
    }

    pub(super) const fn total_pieces(&self) -> usize {
        self.pieces.len()
    }

    fn op_range(&self, op_index: usize) -> Option<Range<usize>> {
        let &end = self.ends.get(op_index)?;
        let start = op_index.checked_sub(1).map_or(0, |prev| self.ends[prev]);
        Some(start..end)
    }

    pub(in crate::packing) fn get(&self, op_index: usize) -> Option<&[OpPiece<Sampling>]> {
        self.pieces.get(self.op_range(op_index)?)
    }

    pub(super) fn op_pieces(&self, op_index: usize) -> &[OpPiece<Sampling>] {
        self.get(op_index).unwrap_or(&[])
    }

    pub(super) fn op_pieces_mut(&mut self, op_index: usize) -> &mut [OpPiece<Sampling>] {
        self.op_range(op_index)
            .and_then(|range| self.pieces.get_mut(range))
            .unwrap_or(&mut [])
    }

    pub(in crate::packing) fn iter(&self) -> impl Iterator<Item = &[OpPiece<Sampling>]> {
        let mut start = 0;
        self.ends.iter().map(move |&end| {
            let slice = &self.pieces[start..end];
            start = end;
            slice
        })
    }
}

pub(in crate::packing) enum OpPieces<'pieces, Sampling> {
    Leaf {
        range: RangeId,
        pieces: &'pieces [OpPiece<Sampling>],
    },
    Frame(&'pieces mut Vec<OpPiece<Sampling>>),
}

impl<Sampling: ExternalSamplingKey> LeafPiecesCursor<Sampling> {
    pub(in crate::packing) fn select<'cursor>(
        cursor: &'cursor mut Option<Self>,
        packing: &mut Packing<'_, Sampling>,
        plan: &ExecutionPlan,
        op: usize,
    ) -> Result<Option<(OpPieces<'cursor, Sampling>, LeafClipInterior)>, GpuDrawError> {
        if !cursor.as_ref().is_some_and(|held| held.ops.contains(&op)) {
            let hint = cursor.as_ref().map(|held| held.index + 1);
            *cursor = Self::for_op(packing, plan, op, hint)?;
        }
        let Some(held) = cursor.as_ref() else {
            return Ok(None);
        };
        let Some(pieces) = held.packed.pieces.get(op - held.ops.start) else {
            return Ok(None);
        };
        Ok(Some((
            OpPieces::Leaf {
                range: RangeId::Leaf(held.index),
                pieces,
            },
            held.clip_interior,
        )))
    }

    fn for_op(
        packing: &mut Packing<'_, Sampling>,
        plan: &ExecutionPlan,
        op: usize,
        hint: Option<usize>,
    ) -> Result<Option<Self>, GpuDrawError> {
        let leaves = plan.leaves();
        let index =
            match hint.filter(|&i| leaves.get(i).is_some_and(|leaf| leaf.ops().contains(&op))) {
                Some(i) => i,
                None => leaves.partition_point(|leaf| leaf.ops().end <= op),
            };
        let Some(leaf) = leaves.get(index).filter(|leaf| leaf.ops().contains(&op)) else {
            return Ok(None);
        };
        let Some(placed) = packing.data.leaves.get(index) else {
            return Ok(None);
        };
        let packed = Arc::clone(&placed.packed);
        let clip_interior = leaf_clip_interior(packing, &packed, leaf.placement())?;
        Ok(Some(Self {
            index,
            ops: leaf.ops(),
            packed,
            clip_interior,
        }))
    }
}

pub(in crate::packing) fn leaf_clip_interior<Sampling: ExternalSamplingKey>(
    packing: &mut Packing<'_, Sampling>,
    packed: &PackedLeaf<Sampling>,
    placement: Placement,
) -> Result<LeafClipInterior, GpuDrawError> {
    let Some(local_bounds) = packed.local_drawn_bounds else {
        return Ok(LeafClipInterior::ZeroNeeds {
            placement,
            encloses_box: true,
        });
    };
    let Some(clip) = placement.clip() else {
        return Ok(LeafClipInterior::ZeroNeeds {
            placement,
            encloses_box: true,
        });
    };
    let placed_bounds = placement.device_rect(local_bounds);
    let needs = packing.clip_needs_within(Some(clip), ClipRegion::rect(placed_bounds))?;
    if needs != PieceNeeds::default() {
        return Ok(LeafClipInterior::PerPiece);
    }
    let encloses_box = packed.all_drawn_non_empty
        && clip
            .bounds()
            .is_none_or(|bounds| encloses(bounds, placed_bounds));
    Ok(LeafClipInterior::ZeroNeeds {
        placement,
        encloses_box,
    })
}

impl<Sampling: ExternalSamplingKey> OpPieces<'_, Sampling> {
    pub(in crate::packing) const fn is_empty(&self) -> bool {
        match self {
            Self::Leaf { pieces, .. } => pieces.is_empty(),
            Self::Frame(pieces) => pieces.is_empty(),
        }
    }

    pub(in crate::packing) fn iter(&self) -> impl Iterator<Item = (RangeId, &OpPiece<Sampling>)> {
        let (pieces, override_range) = match self {
            Self::Leaf { range, pieces } => (*pieces, Some(*range)),
            Self::Frame(pieces) => (pieces.as_slice(), None),
        };
        pieces
            .iter()
            .map(move |piece| (override_range.unwrap_or(piece.range), piece))
    }

    pub(in crate::packing) fn into_owned_pieces(self) -> Vec<OpPiece<Sampling>> {
        match self {
            Self::Frame(pieces) => std::mem::take(pieces),
            Self::Leaf { range, pieces } => pieces
                .iter()
                .map(|piece| OpPiece {
                    range,
                    ..piece.clone()
                })
                .collect(),
        }
    }

    pub(in crate::packing) fn with_patched_slice<T>(
        &self,
        use_slice: impl FnOnce(&[OpPiece<Sampling>]) -> T,
    ) -> T {
        match self {
            Self::Frame(pieces) => use_slice(pieces.as_slice()),
            Self::Leaf {
                range,
                pieces: [piece],
            } => use_slice(&[OpPiece {
                range: *range,
                ..piece.clone()
            }]),
            Self::Leaf { pieces: [], .. } => use_slice(&[]),
            Self::Leaf { range, pieces } => {
                let owned: Vec<_> = pieces
                    .iter()
                    .map(|piece| OpPiece {
                        range: *range,
                        ..piece.clone()
                    })
                    .collect();
                use_slice(&owned)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packing::axis_rrect::AxisPlacementDependence;
    use crate::packing::drawn_quads::DrawnQuads;
    use lavashell_draw_shaders::Coverage;
    use lavashell_test_draw_gpu::StandInSampling;

    fn piece(range: RangeId, instances: Range<u32>) -> OpPiece<StandInSampling> {
        OpPiece {
            range,
            drawn: DrawnQuads::Empty,
            coverage: Coverage::Shared,
            mask: None,
            image: None,
            instances,
            needs: PieceNeeds::default(),
            axis_placement: AxisPlacementDependence::None,
        }
    }

    #[test]
    fn push_op_records_boundaries_rolls_back_on_error_and_extends_prefixes() -> Result<(), ()> {
        let mut scratch = LeafOpPiecesScratch::default();
        scratch.reserve_ops(3);
        scratch.push_op(|out| -> Result<(), ()> {
            assert_eq!(out.len(), 0);
            out.push(piece(RangeId::Leaf(0), 0..2));
            assert_eq!(out.len(), 1);
            Ok(())
        })?;
        scratch.push_op(|out| -> Result<(), ()> {
            assert_eq!(out.len(), 0);
            Ok(())
        })?;
        scratch.push_op(|out| -> Result<(), ()> {
            assert_eq!(out.len(), 0);
            out.extend([piece(RangeId::Leaf(0), 2..4), piece(RangeId::Leaf(0), 4..7)]);
            assert_eq!(out.len(), 2);
            Ok(())
        })?;
        assert!(
            scratch
                .push_op(|out| {
                    assert_eq!(out.len(), 0);
                    out.push(piece(RangeId::Leaf(0), 7..9));
                    assert_eq!(out.len(), 1);
                    Err::<(), ()>(())
                })
                .is_err()
        );
        let pieces_cap = scratch.pieces.capacity();
        let ends_cap = scratch.ends.capacity();
        let ops = scratch.take_packed();
        assert!(scratch.pieces.is_empty());
        assert_eq!(scratch.ends.as_slice(), &[]);
        assert_eq!(scratch.pieces.capacity(), pieces_cap);
        assert_eq!(scratch.ends.capacity(), ends_cap);
        assert_eq!(ops.len(), 3);
        assert_eq!(ops.total_pieces(), 3);
        assert_eq!(ops.get(0).map(<[_]>::len), Some(1));
        assert_eq!(ops.get(1).map(<[_]>::len), Some(0));
        assert_eq!(ops.get(2).map(<[_]>::len), Some(2));
        assert!(ops.get(3).is_none());
        assert_eq!(ops.op_pieces(0)[0].instances, 0..2);
        assert!(ops.op_pieces(1).is_empty());
        assert_eq!(ops.op_pieces(2)[1].instances, 4..7);
        let iterated: Vec<Vec<Range<u32>>> = ops
            .iter()
            .map(|slice| slice.iter().map(|entry| entry.instances.clone()).collect())
            .collect();
        assert_eq!(iterated, vec![vec![0..2], vec![], vec![2..4, 4..7]]);

        scratch.clear();
        scratch.extend_prefix_with_range(&ops, 0, RangeId::Leaf(5));
        assert_eq!(scratch.take_packed().len(), 0);
        scratch.extend_prefix_with_range(&ops, 3, RangeId::Leaf(5));
        let from_empty = scratch.take_packed();
        assert_eq!(from_empty.len(), 3);
        assert_eq!(from_empty.op_pieces(0)[0].range, RangeId::Leaf(5));
        assert_eq!(from_empty.op_pieces(2)[1].range, RangeId::Leaf(5));

        scratch.clear();
        scratch.extend_op([piece(RangeId::Leaf(9), 10..12)]);
        scratch.extend_prefix_with_range(&ops, 3, RangeId::Leaf(7));
        let non_empty = scratch.take_packed();
        assert_eq!(non_empty.len(), 4);
        assert_eq!(non_empty.total_pieces(), 4);
        assert_eq!(non_empty.op_pieces(0)[0].instances, 10..12);
        assert_eq!(non_empty.op_pieces(1)[0].range, RangeId::Leaf(7));
        assert_eq!(non_empty.op_pieces(1)[0].instances, 0..2);
        assert!(non_empty.op_pieces(2).is_empty());
        assert_eq!(non_empty.op_pieces(3)[0].instances, 2..4);
        assert_eq!(non_empty.op_pieces(3)[1].instances, 4..7);
        assert_eq!(non_empty.op_pieces(3)[1].range, RangeId::Leaf(7));
        Ok(())
    }
}
