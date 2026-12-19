// SPDX-License-Identifier: GPL-3.0-only
mod probe_link;

use crate::drawn_pipelines::DrawnPipelinesStore;
use crate::pipeline_compiler::AsyncCompiler;
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat};
use crate::shader_calibration::{CalibrationStore, ProbeReply, ProbeRequest, StoredCalibration};
use crate::{FastHashMap, FastHashSet};
use lavashell_draw_gpu::{CostTable, PieceRouting, WorkloadTracker};
use lavashell_draw_shaders::Partition;
use lavashell_vulkan::ShaderProbes;
use probe_link::{ProbeLink, merge_probe_cache};
use std::sync::Arc;
use std::time::Duration;

const FRAMES_BETWEEN_EVALUATIONS: u32 = 120;
const PACE_SAMPLES: usize = 3;

pub(crate) struct ShaderRouting {
    partition: Arc<Partition>,
    compiler: Option<AsyncCompiler>,
    calibration: Option<Calibration>,
    drawn_pipelines: Option<DrawnPipelinesStore>,
}

struct Calibration {
    store: CalibrationStore,
    state: CalibrationState,
    reaping_probe: Option<ProbeLink>,
    workloads: FastHashMap<TargetFormat, WorkloadTracker>,
    app_frame_pace: AppFramePace,
    frames_since_evaluation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeHeadroom {
    Untimed,
    Waiting,
    Available(Duration),
    Saturated,
}

#[derive(Default)]
struct RecentDurations {
    samples: [Option<Duration>; PACE_SAMPLES],
    next: usize,
}

#[derive(Default)]
struct AppFramePace {
    recent_gpu: RecentDurations,
    recent_intervals: RecentDurations,
}

struct PendingPartitionSwitch {
    partition: Arc<Partition>,
    keys: FastHashSet<PipelineKey>,
}

enum CalibrationState {
    BeforeAFinishedFrame,
    Probing(ProbeLink),
    Calibrated {
        costs: CostTable,
        pending_switch: Option<PendingPartitionSwitch>,
    },
}

#[derive(Clone, Copy)]
struct FrameProgress {
    evaluates: bool,
    finished_a_frame: bool,
    refresh_cycle: Option<Duration>,
    has_timestamps: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct SubmittedFrame<'a> {
    pub(crate) finished_a_frame: bool,
    pub(crate) app_frame_gpu: &'a [Duration],
    pub(crate) frame_interval: Option<Duration>,
    pub(crate) refresh_cycle: Option<Duration>,
    pub(crate) has_timestamps: bool,
}

impl RecentDurations {
    fn push(&mut self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        self.samples[self.next] = Some(duration);
        self.next = (self.next + 1) % self.samples.len();
    }

    fn min(&self) -> Option<Duration> {
        self.samples.into_iter().flatten().min()
    }

    fn max(&self) -> Option<Duration> {
        self.samples.into_iter().flatten().max()
    }

    const fn clear(&mut self) {
        self.samples = [None; PACE_SAMPLES];
        self.next = 0;
    }
}

impl AppFramePace {
    fn record(&mut self, samples: &[Duration], frame_interval: Option<Duration>) {
        for &duration in samples {
            self.recent_gpu.push(duration);
        }
        if let Some(interval) = frame_interval {
            self.recent_intervals.push(interval);
        }
    }

    fn headroom(&self, has_timestamps: bool, refresh_cycle: Option<Duration>) -> ProbeHeadroom {
        if !has_timestamps {
            return ProbeHeadroom::Untimed;
        }
        let (Some(gpu), Some(min_interval)) = (self.recent_gpu.max(), self.recent_intervals.min())
        else {
            return ProbeHeadroom::Waiting;
        };
        let interval = match refresh_cycle.filter(|duration| !duration.is_zero()) {
            Some(refresh) => min_interval.min(refresh),
            None => min_interval,
        };
        let slack = interval.saturating_sub(gpu);
        let headroom = slack / 2;
        if slack < gpu || headroom.is_zero() {
            ProbeHeadroom::Saturated
        } else {
            ProbeHeadroom::Available(headroom)
        }
    }

    const fn clear(&mut self) {
        self.recent_gpu.clear();
        self.recent_intervals.clear();
    }
}

impl ShaderRouting {
    pub(crate) const fn fixed(partition: Arc<Partition>) -> Self {
        Self {
            partition,
            compiler: None,
            calibration: None,
            drawn_pipelines: None,
        }
    }

    pub(crate) fn asynchronous(partition: Arc<Partition>) -> Self {
        Self {
            partition,
            compiler: Some(AsyncCompiler::new()),
            calibration: None,
            drawn_pipelines: None,
        }
    }

    pub(crate) fn calibrating(
        store: CalibrationStore,
        stored: Option<&[u8]>,
        probes: ShaderProbes,
    ) -> Self {
        let restored = store.restore(stored);
        let partition = Arc::new((restored.as_ref()).map_or_else(
            Partition::specialized,
            |StoredCalibration { costs, members }| costs.partition(*members),
        ));
        let calibration = match (restored, probes) {
            (_, ShaderProbes::Forbidden) => None,
            (Some(StoredCalibration { costs, .. }), ShaderProbes::Allowed) => Some(Calibration {
                store,
                state: CalibrationState::Calibrated {
                    costs,
                    pending_switch: None,
                },
                reaping_probe: None,
                workloads: FastHashMap::default(),
                app_frame_pace: AppFramePace::default(),
                frames_since_evaluation: 0,
            }),
            (None, ShaderProbes::Allowed) => Some(Calibration {
                store,
                state: CalibrationState::BeforeAFinishedFrame,
                reaping_probe: None,
                workloads: FastHashMap::default(),
                app_frame_pace: AppFramePace::default(),
                frames_since_evaluation: 0,
            }),
        };
        Self {
            partition,
            compiler: Some(AsyncCompiler::new()),
            calibration,
            drawn_pipelines: None,
        }
    }

    pub(crate) fn with_drawn_pipelines(
        mut self,
        mut store: DrawnPipelinesStore,
        pipelines: &Pipelines,
    ) -> Self {
        store.retain_supported(&self.partition, pipelines);
        self.drawn_pipelines = Some(store);
        self
    }

    pub(crate) const fn compiles_asynchronously(&self) -> bool {
        self.compiler.is_some()
    }

    pub(crate) const fn observes_app_frame_gpu(&self) -> bool {
        match &self.calibration {
            Some(calibration) => matches!(
                calibration.state,
                CalibrationState::BeforeAFinishedFrame | CalibrationState::Probing(_)
            ),
            None => false,
        }
    }

    pub(crate) fn route_by(&mut self, partition: Arc<Partition>) {
        self.partition = partition;
        if let Some(store) = &mut self.drawn_pipelines {
            store.retain_for_partition(&self.partition);
        }
    }

    pub(crate) fn pieces(&mut self, target_format: TargetFormat) -> PieceRouting<'_> {
        let workload = (self.calibration.as_mut())
            .map(|calibration| calibration.workloads.entry(target_format).or_default());
        PieceRouting {
            partition: &self.partition,
            workload,
        }
    }

    pub(crate) fn start_frame(&mut self, pipelines: &mut Pipelines) {
        self.compiler =
            (self.compiler.take()).and_then(|compiler| compiler.adopt_replies(pipelines));
        let previous_members = self.partition.members();
        let compiler = self.compiler.as_ref();
        self.calibration = (self.calibration.take()).and_then(|calibration| {
            calibration.take_replies(pipelines, compiler, &mut self.partition)
        });
        if self.partition.members() != previous_members
            && let Some(store) = &mut self.drawn_pipelines
        {
            store.retain_for_partition(&self.partition);
        }
    }

    pub(crate) fn record_drawn(&mut self, pipelines: &mut Pipelines, keys: &[PipelineKey]) {
        self.compiler =
            (self.compiler.take()).and_then(|compiler| compiler.mark_built(pipelines, keys));
        if let Some(store) = &mut self.drawn_pipelines {
            store.record(keys, &self.partition, pipelines);
        }
    }

    pub(crate) fn request_compile(&mut self, pipelines: &mut Pipelines, keys: Vec<PipelineKey>) {
        self.compiler =
            (self.compiler.take()).and_then(|compiler| compiler.request(pipelines, keys));
    }

    pub(crate) fn frame_submitted(
        &mut self,
        pipelines: &mut Pipelines,
        submitted: SubmittedFrame<'_>,
    ) {
        if let Some(keys) = self
            .drawn_pipelines
            .as_mut()
            .map(|store| store.take_pending_prebuild(pipelines))
            .filter(|keys| !keys.is_empty())
        {
            self.compiler =
                (self.compiler.take()).and_then(|compiler| compiler.prebuild(pipelines, keys));
        }
        let compiler = &mut self.compiler;
        self.calibration = (self.calibration.take()).and_then(|calibration| {
            calibration.request(pipelines, &self.partition, compiler, submitted)
        });
    }

    pub(crate) fn note_frame_finished(
        &mut self,
        pipelines: &mut Pipelines,
        app_frame_gpu: &[Duration],
        has_timestamps: bool,
    ) {
        let compiler = &mut self.compiler;
        self.calibration = (self.calibration.take()).and_then(|calibration| {
            calibration.note_frame_finished(pipelines, compiler, app_frame_gpu, has_timestamps)
        });
    }

    pub(crate) fn begin_shutdown(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        if let Some(compiler) = &mut self.compiler {
            compiler.begin_shutdown(Arc::clone(&wake));
        }
        if let Some(calibration) = &mut self.calibration {
            calibration.begin_shutdown(wake);
        }
    }

    pub(crate) fn poll_shutdown(&mut self, pipelines: &mut Pipelines) -> bool {
        if let Some(compiler) = self.compiler.take() {
            self.compiler = compiler.poll_shutdown(pipelines);
        }
        let compiler = self.compiler.as_ref();
        self.calibration = (self.calibration.take()).and_then(|calibration| {
            calibration.take_replies(pipelines, compiler, &mut self.partition)
        });
        let probe_running = self
            .calibration
            .as_ref()
            .is_some_and(Calibration::has_running_probe);
        self.compiler.is_none() && !probe_running
    }

    pub(crate) fn stop_and_merge(&mut self, pipelines: &mut Pipelines) {
        if let Some(compiler) = self.compiler.take() {
            drop(compiler.stop_and_merge(pipelines));
        }
        if let Some(mut calibration) = self.calibration.take() {
            calibration.request_stop();
            drop(calibration.take_replies(pipelines, None, &mut self.partition));
        }
    }
}

impl Calibration {
    const fn has_running_probe(&self) -> bool {
        matches!(self.state, CalibrationState::Probing(_)) || self.reaping_probe.is_some()
    }

    fn request_stop(&mut self) {
        if let CalibrationState::Probing(link) = &mut self.state {
            link.request_stop();
        }
        if let Some(link) = &mut self.reaping_probe {
            link.request_stop();
        }
    }

    fn begin_shutdown(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        if let CalibrationState::Probing(link) = &mut self.state {
            link.begin_shutdown(Arc::clone(&wake));
        }
        if let Some(link) = &mut self.reaping_probe {
            link.begin_shutdown(wake);
        }
    }

    fn take_replies(
        mut self,
        pipelines: &mut Pipelines,
        compiler: Option<&AsyncCompiler>,
        partition: &mut Arc<Partition>,
    ) -> Option<Self> {
        if let Some(link) = &mut self.reaping_probe {
            link.try_reap();
            if link.is_reaped() {
                self.reaping_probe = None;
            }
        }
        let (state, changed, newly_reaping) =
            self.state.take_replies(pipelines, compiler, partition)?;
        if let Some(link) = newly_reaping {
            self.reaping_probe = Some(link);
        }
        if let CalibrationState::Calibrated { costs, .. } = &state {
            self.app_frame_pace.clear();
            if changed {
                self.store.publish(costs, partition);
            }
        }
        Some(Self { state, ..self })
    }

    fn request(
        mut self,
        pipelines: &mut Pipelines,
        partition: &Partition,
        compiler: &mut Option<AsyncCompiler>,
        submitted: SubmittedFrame<'_>,
    ) -> Option<Self> {
        if matches!(
            self.state,
            CalibrationState::BeforeAFinishedFrame | CalibrationState::Probing(_)
        ) {
            self.app_frame_pace
                .record(submitted.app_frame_gpu, submitted.frame_interval);
        }
        self.frames_since_evaluation += 1;
        let evaluates = self.frames_since_evaluation >= FRAMES_BETWEEN_EVALUATIONS;
        let progress = FrameProgress {
            evaluates,
            finished_a_frame: submitted.finished_a_frame,
            refresh_cycle: submitted.refresh_cycle,
            has_timestamps: submitted.has_timestamps,
        };
        let state = (self.state).request(
            pipelines,
            partition,
            &self.workloads,
            compiler,
            progress,
            &self.app_frame_pace,
        )?;
        if evaluates {
            self.frames_since_evaluation = 0;
            for tracker in self.workloads.values_mut() {
                tracker.restart();
            }
        }
        Some(Self { state, ..self })
    }

    fn note_frame_finished(
        mut self,
        pipelines: &mut Pipelines,
        compiler: &mut Option<AsyncCompiler>,
        app_frame_gpu: &[Duration],
        has_timestamps: bool,
    ) -> Option<Self> {
        self.app_frame_pace.record(app_frame_gpu, None);
        if !matches!(self.state, CalibrationState::BeforeAFinishedFrame) {
            return Some(self);
        }
        let progress = FrameProgress {
            finished_a_frame: true,
            evaluates: false,
            refresh_cycle: None,
            has_timestamps,
        };
        let state = (self.state).request(
            pipelines,
            &Partition::specialized(),
            &self.workloads,
            compiler,
            progress,
            &self.app_frame_pace,
        )?;
        Some(Self { state, ..self })
    }
}

impl CalibrationState {
    fn take_replies(
        self,
        pipelines: &mut Pipelines,
        compiler: Option<&AsyncCompiler>,
        partition: &mut Arc<Partition>,
    ) -> Option<(Self, bool, Option<ProbeLink>)> {
        match self {
            Self::Probing(mut link) => {
                if link.is_stopped() {
                    link.try_reap();
                    return (!link.is_reaped()).then_some((Self::Probing(link), false, None));
                }
                let Ok(replies) = link.replies.take_arrived() else {
                    link.finish_stopped();
                    return (!link.is_reaped()).then_some((Self::Probing(link), false, None));
                };
                let mut measured = None;
                let mut stopped = false;
                for reply in replies {
                    match reply {
                        ProbeReply::Calibrated {
                            costs,
                            pipeline_bytes,
                            built_pipelines,
                        } => {
                            merge_probe_cache(pipelines, &pipeline_bytes, built_pipelines);
                            measured = Some(costs);
                        }
                        ProbeReply::Stopped {
                            pipeline_bytes,
                            built_pipelines,
                        } => {
                            merge_probe_cache(pipelines, &pipeline_bytes, built_pipelines);
                            stopped = true;
                        }
                    }
                }
                if let Some(costs) = measured {
                    link.finish_stopped();
                    let reaping = (!link.is_reaped()).then_some(link);
                    Some((
                        Self::Calibrated {
                            costs,
                            pending_switch: None,
                        },
                        true,
                        reaping,
                    ))
                } else if stopped {
                    link.finish_stopped();
                    (!link.is_reaped()).then_some((Self::Probing(link), false, None))
                } else {
                    Some((Self::Probing(link), false, None))
                }
            }
            Self::Calibrated {
                costs,
                pending_switch: Some(pending),
            } => {
                if compiler
                    .is_some_and(|active| pending.keys.iter().any(|&key| active.is_in_flight(key)))
                {
                    let state = Self::Calibrated {
                        costs,
                        pending_switch: Some(pending),
                    };
                    return Some((state, false, None));
                }
                let all_built = pending.keys.iter().all(|&key| pipelines.is_built(key));
                if all_built {
                    *partition = pending.partition;
                }
                let state = Self::Calibrated {
                    costs,
                    pending_switch: None,
                };
                Some((state, all_built, None))
            }
            Self::BeforeAFinishedFrame
            | Self::Calibrated {
                pending_switch: None,
                ..
            } => Some((self, false, None)),
        }
    }

    fn tick_or_wait(
        link: ProbeLink,
        compiling: bool,
        app_frame_pace: &AppFramePace,
        progress: FrameProgress,
    ) -> Self {
        if compiling || !link.is_active() {
            return Self::Probing(link);
        }
        let gpu_headroom =
            match app_frame_pace.headroom(progress.has_timestamps, progress.refresh_cycle) {
                ProbeHeadroom::Untimed => None,
                ProbeHeadroom::Available(headroom) => Some(headroom),
                ProbeHeadroom::Waiting | ProbeHeadroom::Saturated => {
                    return Self::Probing(link);
                }
            };
        link.send(ProbeRequest::Tick { gpu_headroom }, Self::Probing)
    }

    fn request(
        self,
        pipelines: &mut Pipelines,
        partition: &Partition,
        workloads: &FastHashMap<TargetFormat, WorkloadTracker>,
        compiler: &mut Option<AsyncCompiler>,
        progress: FrameProgress,
        app_frame_pace: &AppFramePace,
    ) -> Option<Self> {
        let compiling = compiler.as_ref().is_some_and(AsyncCompiler::has_in_flight);
        match self {
            Self::BeforeAFinishedFrame if progress.finished_a_frame => {
                let link = ProbeLink::start(pipelines)?;
                Some(Self::tick_or_wait(
                    link,
                    compiling,
                    app_frame_pace,
                    progress,
                ))
            }
            Self::Probing(link) => Some(Self::tick_or_wait(
                link,
                compiling,
                app_frame_pace,
                progress,
            )),
            Self::Calibrated {
                costs,
                pending_switch: None,
            } if progress.evaluates => {
                let mut combined = WorkloadTracker::default();
                for workload in workloads.values() {
                    combined.merge_counts(workload);
                }
                let Some(cheaper) = costs.cheaper_partition(partition, &combined) else {
                    return Some(Self::Calibrated {
                        costs,
                        pending_switch: None,
                    });
                };
                let mut required = FastHashSet::with_hasher(*workloads.hasher());
                let mut to_prebuild = Vec::new();
                for (&format, workload) in workloads {
                    for drawn in workload.drawn() {
                        let group = cheaper.group_of(drawn.needs);
                        let key = PipelineKey::Draw(drawn.brushing, drawn.route, group, format);
                        if !pipelines.is_built(key) && required.insert(key) {
                            to_prebuild.push(key);
                        }
                    }
                }
                if !to_prebuild.is_empty() {
                    *compiler = compiler
                        .take()
                        .and_then(|active| active.prebuild(pipelines, to_prebuild));
                    if compiler.is_none() {
                        return Some(Self::Calibrated {
                            costs,
                            pending_switch: None,
                        });
                    }
                }
                Some(Self::Calibrated {
                    costs,
                    pending_switch: Some(PendingPartitionSwitch {
                        partition: Arc::new(cheaper),
                        keys: required,
                    }),
                })
            }
            Self::BeforeAFinishedFrame | Self::Calibrated { .. } => Some(self),
        }
    }
}

#[cfg(test)]
mod tests;
