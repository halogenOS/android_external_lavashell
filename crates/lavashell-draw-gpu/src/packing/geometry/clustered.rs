// SPDX-License-Identifier: GPL-3.0-only
use super::super::runs::{BatchId, PassPieces, PlacedDrawn, QueuedPixelBoxes, RunPiece};
use super::super::{Packing, order_pieces};
use crate::draw_clusters::DrawClusters;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::pixel_ranges::non_empty_overlap;
use crate::steps::GeometryRun;
use lavashell_draw::{BlendMode, PixelExtent, PixelRange};

const EMPTY_SCISSOR: PixelRange = PixelRange {
    columns: 0..0,
    rows: 0..0,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct QueuedBatchId(usize);

struct QueuedBatch {
    mode: BlendMode,
    reads: Option<PixelRange>,
}

struct ClusteredPiece<Sampling> {
    batch: QueuedBatchId,
    piece: RunPiece<Sampling>,
    boxes_index: usize,
}

#[derive(Clone, Copy)]
struct QueuedPass<'a> {
    batches: &'a [QueuedBatch],
    drawn_boxes: &'a QueuedPixelBoxes,
}

pub(in crate::packing) struct ClusteredPassPieces<Sampling> {
    extent: PixelExtent,
    batches: Vec<QueuedBatch>,
    drawn_boxes: QueuedPixelBoxes,
    clusters: DrawClusters<ClusteredPiece<Sampling>>,
    unplaced: Vec<ClusteredPiece<Sampling>>,
    runs: Vec<GeometryRun<Sampling>>,
}

impl<Sampling> ClusteredPassPieces<Sampling> {
    fn new(extent: PixelExtent) -> Self {
        Self {
            extent,
            batches: Vec::new(),
            drawn_boxes: QueuedPixelBoxes::default(),
            clusters: DrawClusters::new(),
            unplaced: Vec::new(),
            runs: Vec::new(),
        }
    }
}

enum CollectorKind<Sampling> {
    Single(Box<PassPieces<Sampling>>),
    Clustered(ClusteredPassPieces<Sampling>),
}

pub(super) struct PassPieceCollector<Sampling>(CollectorKind<Sampling>);

enum BatchSinkKind<'collector, Sampling> {
    Single {
        pieces: &'collector mut PassPieces<Sampling>,
        batch: BatchId,
    },
    Clustered {
        pass: &'collector mut ClusteredPassPieces<Sampling>,
        batch: QueuedBatchId,
    },
}

pub(super) struct BatchSink<'collector, Sampling>(BatchSinkKind<'collector, Sampling>);

fn take_pass_pieces<Sampling: ExternalSamplingKey>(
    packing: &mut Packing<'_, Sampling>,
    extent: PixelExtent,
) -> Box<PassPieces<Sampling>> {
    match packing.data.pass_pieces.take() {
        Some(mut pieces) => {
            pieces.reset(extent);
            pieces
        }
        None => Box::new(PassPieces::new(extent)),
    }
}

fn take_clustered_pass_pieces<Sampling: ExternalSamplingKey>(
    packing: &mut Packing<'_, Sampling>,
    extent: PixelExtent,
    backdrop_regions: Vec<PixelRange>,
) -> ClusteredPassPieces<Sampling> {
    let mut clustered = packing
        .data
        .clustered_pass_pieces
        .take()
        .unwrap_or_else(|| ClusteredPassPieces::new(extent));
    clustered.reset(extent, backdrop_regions);
    clustered
}

fn plan_pieces<Sampling: ExternalSamplingKey>(
    pieces: &mut PassPieces<Sampling>,
    packing: &mut Packing<'_, Sampling>,
    written: &PixelRange,
) -> Result<Vec<GeometryRun<Sampling>>, GpuDrawError> {
    let mut runs = Vec::new();
    plan_pieces_into(pieces, packing, written, &mut runs)?;
    Ok(runs)
}

fn plan_pieces_into<Sampling: ExternalSamplingKey>(
    pieces: &mut PassPieces<Sampling>,
    packing: &mut Packing<'_, Sampling>,
    written: &PixelRange,
    runs: &mut Vec<GeometryRun<Sampling>>,
) -> Result<(), GpuDrawError> {
    pieces.plan_runs_into(
        written,
        packing.dual_source,
        &mut packing.routing,
        |ordered| order_pieces(&mut packing.data.order, ordered.iter().cloned()),
        runs,
    )
}

impl<Sampling: ExternalSamplingKey> PassPieceCollector<Sampling> {
    pub(super) fn for_pass(
        packing: &mut Packing<'_, Sampling>,
        backdrop_regions: Option<Vec<PixelRange>>,
    ) -> Self {
        let extent = packing.extent;
        Self(match backdrop_regions {
            Some(regions) => {
                CollectorKind::Clustered(take_clustered_pass_pieces(packing, extent, regions))
            }
            None => CollectorKind::Single(take_pass_pieces(packing, extent)),
        })
    }

    pub(super) fn start_batch(
        &mut self,
        mode: BlendMode,
        reads: Option<PixelRange>,
    ) -> BatchSink<'_, Sampling> {
        BatchSink(match &mut self.0 {
            CollectorKind::Single(pieces) => {
                let batch = pieces.start_batch(mode, reads);
                BatchSinkKind::Single { pieces, batch }
            }
            CollectorKind::Clustered(pass) => {
                let batch = pass.start_batch(mode, reads);
                BatchSinkKind::Clustered { pass, batch }
            }
        })
    }

    pub(super) fn finish(
        self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
    ) -> Result<Vec<GeometryRun<Sampling>>, GpuDrawError> {
        match self.0 {
            CollectorKind::Single(mut pieces) => {
                let runs = plan_pieces(&mut pieces, packing, written);
                packing.data.pass_pieces = Some(pieces);
                runs
            }
            CollectorKind::Clustered(mut pass) => {
                let runs = pass.finish_runs(packing, written);
                packing.data.clustered_pass_pieces = Some(pass);
                runs
            }
        }
    }
}

impl<Sampling: ExternalSamplingKey> BatchSink<'_, Sampling> {
    pub(super) fn add_piece(
        &mut self,
        piece: RunPiece<Sampling>,
        drawn: PlacedDrawn<'_>,
        written: &PixelRange,
    ) {
        match &mut self.0 {
            BatchSinkKind::Single { pieces, batch } => {
                pieces.add_placed(*batch, piece, drawn);
            }
            BatchSinkKind::Clustered { pass, batch } => {
                pass.add(*batch, piece, drawn, written);
            }
        }
    }

    pub(super) fn add_closed(
        &mut self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
        run: GeometryRun<Sampling>,
    ) -> Result<(), GpuDrawError> {
        match &mut self.0 {
            BatchSinkKind::Single { pieces, .. } => {
                pieces.add_closed(run);
                Ok(())
            }
            BatchSinkKind::Clustered { pass, .. } => pass.add_closed(packing, written, run),
        }
    }
}

impl<Sampling: ExternalSamplingKey> ClusteredPassPieces<Sampling> {
    fn clear(&mut self) {
        self.batches.clear();
        self.drawn_boxes.clear();
        self.clusters.clear();
        self.unplaced.clear();
        self.runs.clear();
    }

    fn reset(&mut self, extent: PixelExtent, backdrop_regions: Vec<PixelRange>) {
        self.clear();
        self.extent = extent;
        for region in backdrop_regions {
            self.clusters.seed_backdrop(region);
        }
    }

    fn start_batch(&mut self, mode: BlendMode, reads: Option<PixelRange>) -> QueuedBatchId {
        self.batches.push(QueuedBatch { mode, reads });
        QueuedBatchId(self.batches.len() - 1)
    }

    fn add(
        &mut self,
        batch: QueuedBatchId,
        mut piece: RunPiece<Sampling>,
        drawn: PlacedDrawn<'_>,
        written: &PixelRange,
    ) {
        if piece.instances.is_empty() {
            return;
        }
        let (drawn_bounds, boxes_index) = self.drawn_boxes.push_placed(drawn, self.extent);
        piece.drawn_bounds = drawn_bounds;
        let visible = drawn_bounds
            .and_then(|bounds| bounds.pixel_range(self.extent))
            .and_then(|range| non_empty_overlap(&range, written));
        let item = ClusteredPiece {
            batch,
            piece,
            boxes_index,
        };
        match visible {
            Some(range) => self.clusters.push_following(item, range),
            None => self.unplaced.push(item),
        }
    }

    fn add_closed(
        &mut self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
        run: GeometryRun<Sampling>,
    ) -> Result<(), GpuDrawError> {
        self.flush(packing, written)?;
        self.runs.push(run);
        Ok(())
    }

    fn plan_group(
        queued: QueuedPass<'_>,
        pieces: &mut PassPieces<Sampling>,
        items: impl IntoIterator<Item = ClusteredPiece<Sampling>>,
        packing: &mut Packing<'_, Sampling>,
        scissor: &PixelRange,
        runs: &mut Vec<GeometryRun<Sampling>>,
    ) -> Result<(), GpuDrawError> {
        let mut current_batch: Option<(QueuedBatchId, BatchId)> = None;
        for item in items {
            let batch_id = if let Some((queued_id, batch_id)) = current_batch
                && queued_id == item.batch
            {
                batch_id
            } else {
                let batch = &queued.batches[item.batch.0];
                let batch_id = pieces.start_batch(batch.mode, batch.reads.clone());
                current_batch = Some((item.batch, batch_id));
                batch_id
            };
            pieces.add_from_queued(batch_id, item.piece, queued.drawn_boxes, item.boxes_index);
        }
        plan_pieces_into(pieces, packing, scissor, runs)
    }

    fn flush(
        &mut self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
    ) -> Result<(), GpuDrawError> {
        let mut pieces = take_pass_pieces(packing, self.extent);
        let result = self.flush_into(&mut pieces, packing, written);
        packing.data.pass_pieces = Some(pieces);
        if result.is_err() {
            self.clear();
        }
        result
    }

    fn flush_into(
        &mut self,
        pieces: &mut PassPieces<Sampling>,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
    ) -> Result<(), GpuDrawError> {
        let queued = QueuedPass {
            batches: &self.batches,
            drawn_boxes: &self.drawn_boxes,
        };
        let runs = &mut self.runs;
        self.clusters.try_drain_items(|items| {
            if items.is_empty() {
                return Ok(());
            }
            Self::plan_group(
                queued,
                pieces,
                items.drain(..).map(|entry| entry.1),
                packing,
                written,
                runs,
            )
        })?;
        if !self.unplaced.is_empty() {
            if packing.routing.workload.is_some() {
                let queued = QueuedPass {
                    batches: &self.batches,
                    drawn_boxes: &self.drawn_boxes,
                };
                Self::plan_group(
                    queued,
                    pieces,
                    self.unplaced.drain(..),
                    packing,
                    &EMPTY_SCISSOR,
                    &mut self.runs,
                )?;
            } else {
                self.unplaced.clear();
            }
        }
        self.drawn_boxes.clear();
        Ok(())
    }

    fn finish_runs(
        &mut self,
        packing: &mut Packing<'_, Sampling>,
        written: &PixelRange,
    ) -> Result<Vec<GeometryRun<Sampling>>, GpuDrawError> {
        self.flush(packing, written)?;
        self.batches.clear();
        Ok(std::mem::take(&mut self.runs))
    }
}
