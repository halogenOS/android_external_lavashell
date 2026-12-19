// SPDX-License-Identifier: GPL-3.0-only
#[cfg(target_arch = "wasm32")]
mod prepare;

#[cfg(target_arch = "wasm32")]
pub use prepare::{
    BackendPreparation, BackendPreparer, prepare_backends, register_backend_preparer,
};

use crate::DrawError;
use crate::color::OutputColorSpace;
use crate::planner::ExecutionPlan;
use crate::timing::{PassTimings, UntimedPasses};
use lavashell_ids::SurfaceKey;
use lavashell_store::{
    ContenderLayer, ContenderRank, ProbeOutcome, Selected, SelectionError, Store,
};
use lavashell_thread_cpu_clock::ThreadCpuClockError;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubmissionTimes {
    pub prepare: Duration,
    pub record_and_submit: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameCpuTime {
    pub total: Duration,
    pub submission: Option<SubmissionTimes>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMetrics {
    pub pass_count: usize,
    pub draw_calls: usize,
    pub uploaded_bytes: usize,
    pub cpu_time: Result<FrameCpuTime, ThreadCpuClockError>,
}

#[derive(Clone, Debug)]
pub struct CompletedFrame {
    pub metrics: FrameMetrics,
    pub timings: Result<PassTimings, UntimedPasses>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameSlotReadiness {
    Ready,
    Busy,
}

pub trait CanvasBackend<Target>: Send {
    fn pass_timing(&self) -> Result<(), UntimedPasses>;

    fn execute_plan(
        &mut self,
        target: &mut Target,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, DrawError>;

    fn retire(&mut self, surface: &SurfaceKey);

    fn begin_shutdown(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        drop(wake);
    }

    fn poll_shutdown(&mut self) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceHistory {
    Preserved,
    Unpreserved,
    Empty,
}

pub trait SurfaceBackend<Target, SurfaceFormat, Queue = ()>: CanvasBackend<Target> {
    fn surface_encoding(&self, format: SurfaceFormat) -> Option<OutputColorSpace>;

    fn surface_history(&self, surface: &SurfaceKey) -> SurfaceHistory;

    fn frame_slot_readiness(
        &self,
        surface: SurfaceKey,
        depth: usize,
        _: &mut Queue,
    ) -> Result<FrameSlotReadiness, DrawError> {
        drop(surface);
        Ok(if depth > 0 {
            FrameSlotReadiness::Ready
        } else {
            FrameSlotReadiness::Busy
        })
    }
}

pub type BackendFactory<Backend> =
    Arc<dyn Fn(&Store, &Store) -> ProbeOutcome<Box<Backend>, DrawError> + Send + Sync>;

pub type SelectedBackend<Backend> = Selected<Box<Backend>, DrawError>;

pub type BackendLayer<Backend> = ContenderLayer<BackendFactory<Backend>>;

pub fn register_backend<Backend: ?Sized + 'static>(
    registered: &mut Store,
    name: &'static str,
    rank: ContenderRank,
    factory: BackendFactory<Backend>,
) {
    BackendLayer::register(registered, name, rank, factory);
}

pub fn select_backend<Backend: ?Sized + 'static>(
    registered: &Store,
    offered: &Store,
) -> Result<SelectedBackend<Backend>, SelectionError<DrawError>> {
    BackendLayer::<Backend>::select_from(registered, |factory| factory(registered, offered))
}
