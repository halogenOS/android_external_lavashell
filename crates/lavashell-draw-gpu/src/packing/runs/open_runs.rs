// SPDX-License-Identifier: GPL-3.0-only
use super::super::RangeId;
use super::coalesce::RunState;
use super::drawn_pixels::common_pixels;
use super::workload::{WorkloadPiece, record_run_workload};
use super::{BatchId, PassBatch};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::steps::{DrawRun, GeometryRun};
use crate::workload::WorkloadTracker;
use lavashell_draw::{PixelExtent, PixelRange, PixelRect};
use std::ops::Range;

#[derive(Debug)]
pub(super) struct OpenRun<Sampling> {
    pub(super) state: RunState<Sampling>,
    pub(super) batch: BatchId,
    pub(super) pieces: Vec<(RangeId, Range<u32>)>,
    pub(super) drawn: Option<PixelRect>,
    pub(super) workload_pieces: Vec<WorkloadPiece>,
}

#[derive(Debug)]
pub(super) enum PlannedRun<Sampling> {
    Open(Box<OpenRun<Sampling>>),
    Closed(Box<GeometryRun<Sampling>>),
}

#[derive(Debug)]
pub(super) struct OpenRunPool<Sampling> {
    free: Vec<Box<OpenRun<Sampling>>>,
}

impl<Sampling> Default for OpenRunPool<Sampling> {
    fn default() -> Self {
        Self { free: Vec::new() }
    }
}

impl<Sampling> OpenRunPool<Sampling> {
    pub(super) fn take(
        &mut self,
        state: RunState<Sampling>,
        batch: BatchId,
    ) -> Box<OpenRun<Sampling>> {
        match self.free.pop() {
            Some(mut run) => {
                run.state = state;
                run.batch = batch;
                run
            }
            None => Box::new(OpenRun {
                state,
                batch,
                pieces: Vec::new(),
                drawn: None,
                workload_pieces: Vec::new(),
            }),
        }
    }

    pub(super) fn recycle(&mut self, mut run: Box<OpenRun<Sampling>>) {
        run.state.clear_textures();
        run.pieces.clear();
        run.drawn = None;
        run.workload_pieces.clear();
        self.free.push(run);
    }
}

impl<Sampling: ExternalSamplingKey> OpenRun<Sampling> {
    fn pixels_read(&self, batch: &PassBatch, extent: PixelExtent) -> Option<PixelRange> {
        let reads = self
            .state
            .route()
            .reads_destination()
            .then_some(batch.reads.as_ref())
            .flatten()?;
        common_pixels(&self.drawn?.pixel_range(extent)?, reads)
    }

    fn scissor(&self, extent: PixelExtent, pass_scissor: &PixelRange) -> Option<PixelRange> {
        common_pixels(&self.drawn?.pixel_range(extent)?, pass_scissor)
    }

    pub(super) fn finish_draw_run(
        &mut self,
        batches: &[PassBatch],
        extent: PixelExtent,
        pass_scissor: &PixelRange,
        workload: Option<&mut WorkloadTracker>,
        order: &mut impl FnMut(&[(RangeId, Range<u32>)]) -> Result<Range<u32>, GpuDrawError>,
    ) -> Result<Option<DrawRun<Sampling>>, GpuDrawError> {
        let route = self.state.route();
        let shading = self.state.shading();
        let ordered = match self.scissor(extent, pass_scissor) {
            Some(scissor) => Some((scissor, order(&self.pieces)?)),
            None => None,
        };
        if let Some(workload) = workload {
            record_run_workload(
                workload,
                route,
                &shading,
                self.state.promoted_to_axis(),
                &self.workload_pieces,
            );
        }
        let Some((scissor, instances)) = ordered else {
            return Ok(None);
        };
        let batch = &batches[self.batch.0];
        let reads = self.pixels_read(batch, extent);
        let (mask, image) = self.state.take_textures();
        Ok(Some(DrawRun {
            shading,
            mode: batch.mode,
            route,
            instances,
            reads,
            scissor,
            mask,
            image,
        }))
    }
}
