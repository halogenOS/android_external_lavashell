// SPDX-License-Identifier: GPL-3.0-only
use super::RangeId;
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::steps::GeometryRun;
use crate::workload::WorkloadTracker;
use coalesce::{AxisShapeRunState, OpenRunIndex, RunCandidates, RunKey, RunState};
use drawn_pixels::{CellSide, PassPixelBoxes, PixelBoxQuery, RunQueryBounds, finest_cell_side};
use lavashell_draw::{BlendMode, PixelExtent, PixelRange, PixelRect};
use lavashell_draw_shaders::{BlendRoute, DualSource, Partition};
use open_runs::{OpenRun, OpenRunPool, PlannedRun};
pub(super) use piece::{PieceBlend, PieceSource, PlacedDrawn, RunPiece};
use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::ops::Range;
use workload::AdjacentWorkload;

mod coalesce;
mod drawn_pixels;
mod open_runs;
mod piece;
mod workload;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BatchId(usize);

#[derive(Debug, Default)]
pub(super) struct QueuedPixelBoxes(PassPixelBoxes);

impl QueuedPixelBoxes {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn push_placed(
        &mut self,
        drawn: PlacedDrawn<'_>,
        extent: PixelExtent,
    ) -> (Option<PixelRect>, usize) {
        let index = self.0.item_count();
        let bounds =
            self.0
                .push_placed_drawn(drawn.quads, drawn.placement, drawn.encloses_box, extent);
        (bounds, index)
    }
}

#[derive(Debug)]
struct PassBatch {
    mode: BlendMode,
    reads: Option<PixelRange>,
}

#[derive(Debug)]
enum PassItem<Sampling> {
    Piece {
        batch: BatchId,
        piece: RunPiece<Sampling>,
    },
    Closed(Box<GeometryRun<Sampling>>),
}

#[derive(Debug)]
pub(super) struct PassPieces<Sampling> {
    extent: PixelExtent,
    batches: Vec<PassBatch>,
    items: Vec<PassItem<Sampling>>,
    drawn_boxes: PassPixelBoxes,
    sides: Vec<NonZeroU32>,
    planned: VecDeque<PlannedRun<Sampling>>,
    open_runs: OpenRunPool<Sampling>,
    open_index: OpenRunIndex<Sampling>,
}

enum CandidateSearch {
    Direct(usize),
    Bounded(RunQueryBounds),
}

pub struct PieceRouting<'frame> {
    pub partition: &'frame Partition,
    pub workload: Option<&'frame mut WorkloadTracker>,
}

struct RunPlanner<'pass, Sampling> {
    extent: PixelExtent,
    partition: &'pass Partition,
    workload: AdjacentWorkload<'pass, Sampling>,
    drawn_in_the_pass: &'pass PassPixelBoxes,
    sides: &'pass mut Vec<NonZeroU32>,
    finest_cell_side: Option<CellSide>,
    dual_source: DualSource,
    runs: &'pass mut VecDeque<PlannedRun<Sampling>>,
    open_runs: &'pass mut OpenRunPool<Sampling>,
    open_index: &'pass mut OpenRunIndex<Sampling>,
}

impl<Sampling> PassPieces<Sampling> {
    pub(super) fn new(extent: PixelExtent) -> Self {
        Self {
            extent,
            batches: Vec::new(),
            items: Vec::new(),
            drawn_boxes: PassPixelBoxes::default(),
            sides: Vec::new(),
            planned: VecDeque::new(),
            open_runs: OpenRunPool::default(),
            open_index: OpenRunIndex::default(),
        }
    }
}

impl<Sampling: ExternalSamplingKey> PassPieces<Sampling> {
    pub(super) fn reset(&mut self, extent: PixelExtent) {
        self.clear();
        self.extent = extent;
    }

    pub(super) fn clear(&mut self) {
        self.batches.clear();
        self.items.clear();
        self.drawn_boxes.clear();
        self.sides.clear();
        self.open_index.clear();
        for run in self.planned.drain(..) {
            if let PlannedRun::Open(run) = run {
                self.open_runs.recycle(run);
            }
        }
    }

    pub(super) fn start_batch(&mut self, mode: BlendMode, reads: Option<PixelRange>) -> BatchId {
        self.batches.push(PassBatch { mode, reads });
        BatchId(self.batches.len() - 1)
    }

    pub(super) fn add_placed(
        &mut self,
        batch: BatchId,
        mut piece: RunPiece<Sampling>,
        drawn: PlacedDrawn<'_>,
    ) {
        if !piece.instances.is_empty() {
            piece.drawn_bounds = self.drawn_boxes.push_placed_drawn(
                drawn.quads,
                drawn.placement,
                drawn.encloses_box,
                self.extent,
            );
            self.items.push(PassItem::Piece { batch, piece });
        }
    }

    pub(super) fn add_from_queued(
        &mut self,
        batch: BatchId,
        piece: RunPiece<Sampling>,
        boxes: &QueuedPixelBoxes,
        index: usize,
    ) {
        if !piece.instances.is_empty() {
            self.drawn_boxes.push_boxes(boxes.0.item(index));
            self.items.push(PassItem::Piece { batch, piece });
        }
    }

    pub(super) fn add_closed(&mut self, run: GeometryRun<Sampling>) {
        self.drawn_boxes.push_empty();
        self.items.push(PassItem::Closed(Box::new(run)));
    }

    pub(super) fn plan_runs_into(
        &mut self,
        scissor: &PixelRange,
        dual_source: DualSource,
        routing: &mut PieceRouting<'_>,
        order: impl FnMut(&[(RangeId, Range<u32>)]) -> Result<Range<u32>, GpuDrawError>,
        runs: &mut Vec<GeometryRun<Sampling>>,
    ) -> Result<(), GpuDrawError> {
        let result = self.plan_runs_inner(scissor, dual_source, routing, order, runs);
        if result.is_err() {
            self.clear();
        }
        result
    }

    fn plan_runs_inner(
        &mut self,
        scissor: &PixelRange,
        dual_source: DualSource,
        routing: &mut PieceRouting<'_>,
        mut order: impl FnMut(&[(RangeId, Range<u32>)]) -> Result<Range<u32>, GpuDrawError>,
        runs: &mut Vec<GeometryRun<Sampling>>,
    ) -> Result<(), GpuDrawError> {
        let Self {
            extent,
            batches,
            items,
            drawn_boxes,
            sides,
            planned,
            open_runs,
            open_index,
        } = self;
        let extent = *extent;
        let mut planner = RunPlanner {
            extent,
            partition: routing.partition,
            workload: AdjacentWorkload::new(routing.partition, routing.workload.as_deref_mut()),
            drawn_in_the_pass: drawn_boxes,
            sides,
            finest_cell_side: None,
            dual_source,
            runs: planned,
            open_runs,
            open_index,
        };
        for (index, item) in items.drain(..).enumerate() {
            match item {
                PassItem::Piece { batch, piece } => {
                    planner.add(
                        batch,
                        &batches[batch.0],
                        piece,
                        drawn_boxes.item_query(index),
                    )?;
                }
                PassItem::Closed(run) => planner.add_closed(run),
            }
        }
        planner.close_runs();
        runs.reserve(planned.len());
        while let Some(run) = planned.pop_front() {
            match run {
                PlannedRun::Closed(run) => runs.push(*run),
                PlannedRun::Open(mut run) => {
                    let built = run.finish_draw_run(
                        batches,
                        extent,
                        scissor,
                        routing.workload.as_deref_mut(),
                        &mut order,
                    );
                    open_runs.recycle(run);
                    if let Some(draw_run) = built? {
                        runs.push(GeometryRun::Draw(draw_run));
                    }
                }
            }
        }
        batches.clear();
        drawn_boxes.clear();
        Ok(())
    }
}

impl<Sampling: ExternalSamplingKey> RunPlanner<'_, Sampling> {
    fn add(
        &mut self,
        batch: BatchId,
        of_batch: &PassBatch,
        piece: RunPiece<Sampling>,
        query: Option<PixelBoxQuery<'_>>,
    ) -> Result<(), GpuDrawError> {
        let route = match piece.blend {
            PieceBlend::Overwrite => BlendRoute::Overwrite,
            PieceBlend::Batch => self.dual_source.route(of_batch.mode, piece.coverage),
        };
        let group = self.partition.group_of(piece.needs);
        let shading = piece.source.shading(group);
        let boxes = query.map_or(&[][..], PixelBoxQuery::boxes);
        let workload_piece = self
            .workload
            .track(route, &piece.source, piece.needs, boxes, shading);
        let reads_destination = route.reads_destination();
        let at = if reads_destination {
            let key = RunKey {
                route,
                source: piece.source,
                shading,
            };
            if let Some(at) = self.reading_run_to_join(&key, batch, query)? {
                at
            } else {
                self.close_runs();
                self.open_exact(key, batch)
            }
        } else if let Some(incoming) =
            AxisShapeRunState::from_piece(&piece.source, group, piece.needs)
        {
            if let Some((at, shape)) = self.joinable_axis_shape_run(route, incoming, query)? {
                if let Some(PlannedRun::Open(run)) = self.runs.get_mut(at) {
                    run.state = RunState::AxisShape { route, shape };
                }
                at
            } else {
                self.open_axis_shape(route, incoming, batch)
            }
        } else {
            let key = RunKey {
                route,
                source: piece.source,
                shading,
            };
            if let Some(at) = self.joinable_exact_run(&key, query)? {
                at
            } else {
                self.open_exact(key, batch)
            }
        };
        if let Some(PlannedRun::Open(run)) = self.runs.get_mut(at) {
            run.pieces.push((piece.range, piece.instances));
            run.drawn = (run.drawn.into_iter().chain(piece.drawn_bounds)).reduce(PixelRect::union);
            if let Some(workload_piece) = workload_piece {
                run.workload_pieces.push(workload_piece);
            }
        }
        if let Some(query) = query {
            self.open_index.drawn.add_piece(query, at)?;
        }
        Ok(())
    }

    fn add_closed(&mut self, run: Box<GeometryRun<Sampling>>) {
        self.workload.reset();
        self.runs.push_back(PlannedRun::Closed(run));
        self.close_runs();
    }

    fn last_open_run_of(&self, key: &RunKey<Sampling>) -> Option<(usize, &OpenRun<Sampling>)> {
        let last = self.runs.len().checked_sub(1)?;
        match &self.runs[last] {
            PlannedRun::Open(run) if run.state.matches_exact(key) => Some((last, run)),
            PlannedRun::Open(_) | PlannedRun::Closed(_) => None,
        }
    }

    fn reading_run_to_join(
        &mut self,
        key: &RunKey<Sampling>,
        batch: BatchId,
        query: Option<PixelBoxQuery<'_>>,
    ) -> Result<Option<usize>, GpuDrawError> {
        let Some(last) = (self.last_open_run_of(key))
            .filter(|(_, run)| run.batch == batch)
            .map(|(last, _)| last)
        else {
            return Ok(None);
        };
        let drawn_over = self.last_run_over(query, RunQueryBounds::at_least(last))? == Some(last);
        Ok((!drawn_over).then_some(last))
    }

    fn candidate_search(&self, candidates: &[usize]) -> Option<CandidateSearch> {
        let (&first, &last) = (candidates.first()?, candidates.last()?);
        Some(match candidates {
            [only] if *only + 1 == self.runs.len() => CandidateSearch::Direct(*only),
            [.., prev, last] if *last + 1 == self.runs.len() => {
                CandidateSearch::Bounded(RunQueryBounds::between(first, *prev))
            }
            _ => CandidateSearch::Bounded(RunQueryBounds::between(first, last)),
        })
    }

    fn joinable_exact_run(
        &mut self,
        key: &RunKey<Sampling>,
        query: Option<PixelBoxQuery<'_>>,
    ) -> Result<Option<usize>, GpuDrawError> {
        let Some(candidates) = self.open_index.runs_by_key.get(key) else {
            return Ok(None);
        };
        if let &RunCandidates::One(only) = candidates {
            if only + 1 == self.runs.len() {
                return Ok(Some(only));
            }
            let bounds = RunQueryBounds::between(only, only);
            return Ok(self.last_run_over(query, bounds)?.is_none().then_some(only));
        }
        let bounds = match self.candidate_search(candidates.as_slice()) {
            Some(CandidateSearch::Direct(only)) => return Ok(Some(only)),
            Some(CandidateSearch::Bounded(bounds)) => bounds,
            None => return Ok(None),
        };
        let min_index = self.last_run_over(query, bounds)?.unwrap_or(0);
        Ok((self.open_index.runs_by_key.get(key))
            .and_then(|candidates| candidates.first_at_or_after(min_index)))
    }

    fn joinable_axis_shape_run(
        &mut self,
        route: BlendRoute,
        incoming: AxisShapeRunState,
        query: Option<PixelBoxQuery<'_>>,
    ) -> Result<Option<(usize, AxisShapeRunState)>, GpuDrawError> {
        let Some(search) = (self.open_index.axis_shape_runs.candidates(route))
            .and_then(|candidates| self.candidate_search(candidates))
        else {
            return Ok(None);
        };
        let bounds = match search {
            CandidateSearch::Direct(only) => {
                return Ok(self
                    .merge_into_run(only, incoming)
                    .map(|merged| (only, merged)));
            }
            CandidateSearch::Bounded(bounds) => bounds,
        };
        let min_index = self.last_run_over(query, bounds)?.unwrap_or(0);
        let Some(candidates) = self.open_index.axis_shape_runs.candidates(route) else {
            return Ok(None);
        };
        let start = candidates.partition_point(|&idx| idx < min_index);
        Ok(candidates[start..].iter().find_map(|&idx| {
            self.merge_into_run(idx, incoming)
                .map(|merged| (idx, merged))
        }))
    }

    fn merge_into_run(
        &self,
        index: usize,
        incoming: AxisShapeRunState,
    ) -> Option<AxisShapeRunState> {
        let PlannedRun::Open(run) = self.runs.get(index)? else {
            return None;
        };
        run.state.axis_shape()?.merge(incoming, self.partition)
    }

    fn last_run_over(
        &mut self,
        query: Option<PixelBoxQuery<'_>>,
        bounds: RunQueryBounds,
    ) -> Result<Option<usize>, GpuDrawError> {
        let Some(query) = query else {
            return Ok(None);
        };
        let finest_cell_side = match self.finest_cell_side {
            Some(side) => side,
            None => *(self.finest_cell_side).insert(finest_cell_side(
                self.drawn_in_the_pass.piece_unions(),
                self.extent,
                self.sides,
            )?),
        };
        (self.open_index.drawn).last_run_over(query, self.extent, finest_cell_side, bounds)
    }

    fn open_exact(&mut self, key: RunKey<Sampling>, batch: BatchId) -> usize {
        let indexable = (!key.route.reads_destination()).then(|| key.clone());
        let at = self.push_open(RunState::Exact(key), batch);
        if let Some(key) = indexable {
            self.open_index.record_exact(key, at);
        }
        at
    }

    fn open_axis_shape(
        &mut self,
        route: BlendRoute,
        shape: AxisShapeRunState,
        batch: BatchId,
    ) -> usize {
        let at = self.push_open(RunState::AxisShape { route, shape }, batch);
        self.open_index.record_axis_shape(route, at);
        at
    }

    fn push_open(&mut self, state: RunState<Sampling>, batch: BatchId) -> usize {
        let at = self.runs.len();
        self.runs
            .push_back(PlannedRun::Open(self.open_runs.take(state, batch)));
        at
    }

    fn close_runs(&mut self) {
        self.open_index.clear();
    }
}

#[cfg(test)]
mod tests;
