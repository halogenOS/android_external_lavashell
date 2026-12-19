// SPDX-License-Identifier: GPL-3.0-only
use super::clustered::BatchSink;
use super::{PlacedOp, piece_source};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::leaves::{
    LeafClipInterior, LeafPiecesCursor, OpPieceSink, OpPieces, leaf_clip_interior,
};
use crate::packing::runs::{PieceBlend, PlacedDrawn, RunPiece};
use crate::packing::{Packing, RangeId};
use crate::steps::PassStart;
use lavashell_draw::{
    BatchOpSegment, BlendMode, DeviceProgramRead, ExecutionPlan, GeometryPass, LoweredLeafOps,
    PixelRange, Placement, PlannedBatch, PrimitiveOp, PrimitivePaint, ShapeArena,
};
use std::sync::Arc;

pub(super) struct BatchEmitContext<'ctx, Sampling> {
    pub(super) geometry: &'ctx GeometryPass,
    pub(super) plan: &'ctx ExecutionPlan,
    pub(super) written: &'ctx PixelRange,
    pub(super) start: &'ctx mut Option<PassStart>,
    pub(super) overwrite_clear: &'ctx mut Option<PixelRange>,
    pub(super) sink: &'ctx mut BatchSink<'ctx, Sampling>,
}

#[derive(Clone, Copy)]
struct SharedLeafSegment<'seg> {
    leaf_index: usize,
    leaf: &'seg LoweredLeafOps,
    shape_base: usize,
    outline_base: usize,
    placement: Placement,
}

#[derive(Clone, Copy)]
struct SharedSliceSegment<'seg> {
    op_start: usize,
    slice_start: usize,
    leaf: &'seg LoweredLeafOps,
    shape_base: usize,
    outline_base: usize,
    placement: Placement,
    len: usize,
}

#[derive(Clone, Copy)]
enum EmittedOp<'op> {
    Direct(&'op PrimitiveOp),
    Shared {
        op: &'op PrimitiveOp,
        shapes: &'op ShapeArena,
        shape_base: usize,
        outline_base: usize,
        placement: Placement,
    },
}

impl<'op> EmittedOp<'op> {
    const fn op(self) -> &'op PrimitiveOp {
        match self {
            Self::Direct(op) | Self::Shared { op, .. } => op,
        }
    }

    const fn placement(self) -> Placement {
        match self {
            Self::Direct(op) => op.placement(),
            Self::Shared { placement, .. } => placement,
        }
    }

    fn shapes<'a>(self, frame_shapes: &'a ShapeArena) -> &'a ShapeArena
    where
        'op: 'a,
    {
        match self {
            Self::Direct(_) => frame_shapes,
            Self::Shared { shapes, .. } => shapes,
        }
    }

    fn with_rebased<T>(self, use_op: impl FnOnce(&PrimitiveOp) -> T) -> T {
        match self {
            Self::Direct(op) => use_op(op),
            Self::Shared {
                op,
                shape_base,
                outline_base,
                placement,
                ..
            } => {
                let rebased = op.rebased(shape_base, outline_base, placement);
                use_op(&rebased)
            }
        }
    }
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn emit_batch(
        &mut self,
        batch: &PlannedBatch,
        current_leaf: &mut Option<LeafPiecesCursor<Sampling>>,
        ctx: &mut BatchEmitContext<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let blend = batch.blend();
        for segment in ctx.plan.batch_segments(batch) {
            match segment {
                BatchOpSegment::Direct { op_start, ops } => {
                    for (offset, op) in ops.iter().enumerate() {
                        self.emit_indexed_op(
                            op_start + offset,
                            EmittedOp::Direct(op),
                            blend,
                            current_leaf,
                            ctx,
                        )?;
                    }
                }
                BatchOpSegment::SharedLeaf {
                    leaf_index,
                    leaf,
                    shape_base,
                    outline_base,
                    placement,
                } => {
                    self.emit_shared_leaf(
                        SharedLeafSegment {
                            leaf_index,
                            leaf,
                            shape_base,
                            outline_base,
                            placement,
                        },
                        blend,
                        ctx,
                    )?;
                }
                BatchOpSegment::SharedSlice {
                    op_start,
                    slice_start,
                    leaf,
                    shape_base,
                    outline_base,
                    placement,
                    len,
                } => {
                    self.emit_shared_slice(
                        SharedSliceSegment {
                            op_start,
                            slice_start,
                            leaf,
                            shape_base,
                            outline_base,
                            placement,
                            len,
                        },
                        blend,
                        current_leaf,
                        ctx,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn emit_shared_slice(
        &mut self,
        segment: SharedSliceSegment<'_>,
        blend: BlendMode,
        current_leaf: &mut Option<LeafPiecesCursor<Sampling>>,
        ctx: &mut BatchEmitContext<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        for (offset, op) in segment.leaf.ops()
            [segment.slice_start..segment.slice_start + segment.len]
            .iter()
            .enumerate()
        {
            self.emit_indexed_op(
                segment.op_start + offset,
                EmittedOp::Shared {
                    op,
                    shapes: segment.leaf.shapes(),
                    shape_base: segment.shape_base,
                    outline_base: segment.outline_base,
                    placement: segment.placement,
                },
                blend,
                current_leaf,
                ctx,
            )?;
        }
        Ok(())
    }

    fn emit_shared_leaf(
        &mut self,
        segment: SharedLeafSegment<'_>,
        blend: BlendMode,
        ctx: &mut BatchEmitContext<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let Some(placed) = self.data.leaves.get(segment.leaf_index) else {
            return self.emit_shared_leaf_direct(segment, blend, ctx);
        };
        let packed = Arc::clone(&placed.packed);
        let clip_interior = leaf_clip_interior(self, &packed, segment.placement)?;
        let range = RangeId::Leaf(segment.leaf_index);
        if !segment.leaf.reads_destination()
            && ctx.overwrite_clear.is_none()
            && packed.pieces.len() == segment.leaf.ops().len()
            && let LeafClipInterior::ZeroNeeds {
                placement: fast_placement,
                encloses_box,
            } = clip_interior
            && fast_placement == segment.placement
        {
            let check_overwrite = matches!(blend, BlendMode::SrcOver | BlendMode::Src);
            let mut piece_index = 0_usize;
            for (op, op_pieces) in segment.leaf.ops().iter().zip(packed.pieces.iter()) {
                for piece in op_pieces {
                    let piece_blend = if check_overwrite
                        && packed
                            .overwrite_if_src_or_src_over
                            .is_overwrite(piece_index)
                    {
                        PieceBlend::Overwrite
                    } else {
                        PieceBlend::Batch
                    };
                    piece_index += 1;
                    ctx.sink.add_piece(
                        RunPiece {
                            coverage: piece.coverage,
                            blend: piece_blend,
                            source: piece_source(op.paint(), piece.mask, piece.image.clone()),
                            drawn_bounds: None,
                            range,
                            instances: piece.instances.clone(),
                            needs: piece.needs.shader_features(),
                        },
                        PlacedDrawn {
                            quads: &piece.drawn,
                            placement: segment.placement,
                            encloses_box,
                        },
                        ctx.written,
                    );
                }
            }
            return Ok(());
        }
        for (local_index, op) in segment.leaf.ops().iter().enumerate() {
            let emitted = EmittedOp::Shared {
                op,
                shapes: segment.leaf.shapes(),
                shape_base: segment.shape_base,
                outline_base: segment.outline_base,
                placement: segment.placement,
            };
            if let Some(pieces) = packed.pieces.get(local_index) {
                self.emit_op_pieces(
                    emitted,
                    blend,
                    OpPieces::Leaf { range, pieces },
                    clip_interior,
                    ctx,
                )?;
            } else {
                self.emit_frame_op(emitted, blend, ctx)?;
            }
        }
        Ok(())
    }

    fn emit_shared_leaf_direct(
        &mut self,
        segment: SharedLeafSegment<'_>,
        blend: BlendMode,
        ctx: &mut BatchEmitContext<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        for op in segment.leaf.ops() {
            let emitted = EmittedOp::Shared {
                op,
                shapes: segment.leaf.shapes(),
                shape_base: segment.shape_base,
                outline_base: segment.outline_base,
                placement: segment.placement,
            };
            self.emit_frame_op(emitted, blend, ctx)?;
        }
        Ok(())
    }

    fn emit_indexed_op(
        &mut self,
        index: usize,
        emitted: EmittedOp<'_>,
        blend: BlendMode,
        current_leaf: &mut Option<LeafPiecesCursor<Sampling>>,
        ctx: &mut BatchEmitContext<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        if let Some((op_pieces, clip_interior)) =
            LeafPiecesCursor::select(current_leaf, self, ctx.plan, index)?
        {
            return self.emit_op_pieces(emitted, blend, op_pieces, clip_interior, ctx);
        }
        self.emit_frame_op(emitted, blend, ctx)
    }

    fn emit_frame_op(
        &mut self,
        emitted: EmittedOp<'_>,
        blend: BlendMode,
        ctx: &mut BatchEmitContext<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let mut scratch = std::mem::take(&mut self.data.op_pieces_scratch);
        scratch.clear();
        let result = emitted
            .with_rebased(|rebased| {
                self.op_pieces_into(rebased, &mut OpPieceSink::from_vec(&mut scratch))
            })
            .and_then(|()| {
                self.emit_op_pieces(
                    emitted,
                    blend,
                    OpPieces::Frame(&mut scratch),
                    LeafClipInterior::PerPiece,
                    ctx,
                )
            });
        self.data.op_pieces_scratch = scratch;
        result
    }

    fn emit_op_pieces(
        &mut self,
        emitted: EmittedOp<'_>,
        blend: BlendMode,
        op_pieces: OpPieces<'_, Sampling>,
        clip_interior: LeafClipInterior,
        ctx: &mut BatchEmitContext<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let op = emitted.op();
        if let PrimitivePaint::Program(call) = op.paint()
            && let DeviceProgramRead::Destination { reach, blur } = call.read()
        {
            let sight = emitted.with_rebased(|rebased| {
                self.sight_run(
                    rebased,
                    call,
                    reach,
                    blur,
                    ctx.geometry,
                    op_pieces.into_owned_pieces(),
                )
            })?;
            if let Some(sight) = sight {
                *ctx.overwrite_clear = None;
                ctx.sink.add_closed(self, ctx.written, sight)?;
            }
            return Ok(());
        }
        if op_pieces.is_empty() {
            return Ok(());
        }
        if let Some(clear_range) = ctx.overwrite_clear.take()
            && let Some(run) = emitted.with_rebased(|rebased| {
                op_pieces.with_patched_slice(|slice| {
                    self.try_overwrite_clear_run(rebased, blend, &clear_range, ctx.written, slice)
                })
            })?
        {
            if matches!(ctx.start, Some(PassStart::Clear(_)))
                && let Some(PassStart::Clear(clear)) = ctx.start.take()
            {
                *ctx.start = Some(PassStart::ClearReplaced(clear));
            }
            ctx.sink.add_closed(self, ctx.written, run)?;
            return Ok(());
        }
        let shapes = emitted.shapes(self.shapes);
        self.add_op_pieces(
            PlacedOp {
                op,
                placement: emitted.placement(),
                shapes,
            },
            blend,
            &op_pieces,
            clip_interior,
            ctx.sink,
            ctx.written,
        )
    }
}

#[cfg(test)]
mod tests;
