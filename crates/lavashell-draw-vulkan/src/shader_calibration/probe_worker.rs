// SPDX-License-Identifier: GPL-3.0-only
mod probing;

use super::probe_scenes::{PROBE_FRAME, PROBE_SIDE, ProbeScene, ProbeSize};
use crate::error::BackendStep;
use crate::output_encode::OutputTexels;
use crate::pipelines::Pipelines;
use crate::surface_state::created;
use crate::{VulkanDrawBackend, VulkanDrawError};
use ash::vk;
use lavashell_actor::{Actor, Closed, Flow, Merge, MergeEffect, Outlet, Sender};
use lavashell_draw::{DrawError, ExecutionPlan, FrameId, ProgramLayer};
use lavashell_draw_gpu::CostTable;
use lavashell_error_chain::message_chain;
use lavashell_vulkan::{
    Commands, Device, DeviceQueue, GpuProgress, Image, ImageDescription, PipelineCache,
    RenderTarget, SubmissionId, WatchedStatus,
};
use probing::{FrameTiming, ProbeFrame, Probing};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::num::TryFromIntError;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) enum ProbeRequest {
    Tick { gpu_headroom: Option<Duration> },
    GpuProgress(GpuProgress),
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ProbeRequestKind {
    Tick,
    GpuProgress,
}

pub(crate) enum ProbeReply {
    Calibrated {
        costs: CostTable,
        pipeline_bytes: Vec<u8>,
        built_pipelines: u64,
    },
    Stopped {
        pipeline_bytes: Vec<u8>,
        built_pipelines: u64,
    },
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProbeFailure {
    #[error("the probe session cannot start")]
    Start(#[source] DrawError),
    #[error("a probe frame ({scene:?} at {size:?}) cannot be drawn")]
    Draw {
        scene: ProbeScene,
        size: ProbeSize,
        #[source]
        source: DrawError,
    },
    #[error("a probe submission has no fence id")]
    MissingSubmission,
    #[error("the device times its frames but reported no time for a probe frame")]
    MissingTiming,
    #[error("a probe frame was measured to take no time")]
    ZeroFrameTime,
    #[error("a probe pair has no sample from a finished round")]
    MissingSamples,
    #[error("a probe count or time is beyond the range of its type")]
    Range(#[from] TryFromIntError),
    #[error("the renderer that asked for the calibration is gone")]
    RendererGone(#[from] Closed),
}

const PROBE_TEXELS: OutputTexels = OutputTexels::Rgba8;
const PROBE_COLOR_SPACE: vk::ColorSpaceKHR = vk::ColorSpaceKHR::SRGB_NONLINEAR;
const PROBE_RESTING: vk::ImageLayout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;

struct ProbeSession {
    probing: Probing,
    target: RenderTarget,
    plans: HashMap<ProbeScene, (ProbeSize, ExecutionPlan)>,
}

struct AwaitingProbeFrame {
    drawn: FrameId,
    submission: SubmissionId,
    submitted_at: Instant,
    scene: ProbeScene,
    size: ProbeSize,
    timed: bool,
}

enum ProbeRunState {
    Idle,
    AwaitingFrame(AwaitingProbeFrame),
    Draining { submission: SubmissionId },
}

struct OpenedProbe {
    session: ProbeSession,
    backend: VulkanDrawBackend,
    queue: DeviceQueue,
    run_state: ProbeRunState,
}

enum ProbeSessionState {
    Unstarted {
        device: Arc<Device>,
        cache_bytes: Vec<u8>,
        progress: Option<Outlet<GpuProgress>>,
    },
    Active(Box<OpenedProbe>),
    Finished,
}

pub(crate) struct ProbeWorker {
    session: ProbeSessionState,
    replies: Sender<ProbeReply>,
}

impl Merge for ProbeRequest {
    type Key = ProbeRequestKind;

    fn effect(&self) -> MergeEffect<Self::Key> {
        match self {
            Self::Tick { .. } => MergeEffect::Overwrites(ProbeRequestKind::Tick),
            Self::GpuProgress(_) => MergeEffect::Overwrites(ProbeRequestKind::GpuProgress),
            Self::Stop => MergeEffect::Appends,
        }
    }
}

impl Merge for ProbeReply {
    type Key = ();

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Appends
    }
}

fn probe_target(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
) -> Result<RenderTarget, VulkanDrawError> {
    let image = created(Image::new(
        device,
        &ImageDescription {
            format: PROBE_TEXELS.format().format(),
            extent: vk::Extent2D {
                width: PROBE_SIDE,
                height: PROBE_SIDE,
            },
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
        },
    ))?;
    let mut recording = created(Commands::new(device).and_then(Commands::record))?;
    created(recording.discard(&image, PROBE_RESTING))?;
    let (submitted, target) = created((recording.finish()).and_then(|recorded| {
        recorded.submit_as_render_target(queue, &image, PROBE_RESTING, PROBE_COLOR_SPACE)
    }))?;
    drop(submitted);
    Ok(target)
}

fn clock_floor(device: &Arc<Device>) -> Result<Duration, ProbeFailure> {
    let min_ticks = Probing::clock_floor_ticks()?;
    let nanosecond_floor = Duration::from_nanos(min_ticks);
    match device.timestamp_clock() {
        Ok(clock) => match clock.duration_of_ticks(min_ticks) {
            Ok(duration) => Ok(duration.max(nanosecond_floor)),
            Err(failure) => {
                log::info!(
                    "the draw backend uses nanosecond timing resolution for shader calibration, \
                     since the GPU timestamp period cannot be scaled: {}",
                    message_chain(&failure)
                );
                Ok(nanosecond_floor)
            }
        },
        Err(failure) => {
            log::info!(
                "the draw backend calibrates its shader groups with submission wall times, since \
                 GPU timestamps are unavailable: {}",
                message_chain(&failure)
            );
            Ok(nanosecond_floor)
        }
    }
}

impl ProbeSession {
    fn new(device: &Arc<Device>, queue: &mut DeviceQueue) -> Result<Self, ProbeFailure> {
        let clock_floor = clock_floor(device)?;
        Ok(Self {
            probing: Probing::new(clock_floor),
            target: probe_target(device, queue)
                .map_err(DrawError::from)
                .map_err(ProbeFailure::Start)?,
            plans: HashMap::new(),
        })
    }

    fn submit_frame(
        &mut self,
        backend: &mut VulkanDrawBackend,
        queue: &mut DeviceQueue,
        frame: ProbeFrame,
    ) -> Result<AwaitingProbeFrame, ProbeFailure> {
        backend.route_by(Arc::new(frame.partition()));
        let scene = frame.scene();
        let size = frame.size();
        let plan = match self.plans.entry(scene) {
            Entry::Occupied(existing) if existing.get().0 == size => &existing.into_mut().1,
            Entry::Occupied(mut existing) => {
                let built = scene.plan(size).map_err(|source| ProbeFailure::Draw {
                    scene,
                    size,
                    source,
                })?;
                *existing.get_mut() = (size, built);
                &existing.into_mut().1
            }
            Entry::Vacant(missing) => {
                let built = scene.plan(size).map_err(|source| ProbeFailure::Draw {
                    scene,
                    size,
                    source,
                })?;
                &missing.insert((size, built)).1
            }
        };
        let drawn = backend
            .draw_frame(&mut self.target, queue, plan)
            .map_err(|source| ProbeFailure::Draw {
                scene,
                size,
                source,
            })?;
        let submission = drawn.submission.ok_or(ProbeFailure::MissingSubmission)?;
        let (drawn_id, timed) = match drawn.completed.timings {
            Ok(timings) => (timings.drawn, true),
            Err(untimed) => {
                drop(untimed);
                (FrameId::numbered(0), false)
            }
        };
        Ok(AwaitingProbeFrame {
            drawn: drawn_id,
            submission,
            submitted_at: drawn.submitted_at,
            scene,
            size,
            timed,
        })
    }

    fn finish_frame(
        &self,
        backend: &mut VulkanDrawBackend,
        queue: &mut DeviceQueue,
        awaiting: &AwaitingProbeFrame,
        signaled_at: Instant,
    ) -> Result<FrameTiming, ProbeFailure> {
        queue.poll_retired();
        let finished = backend
            .reclaim_surface_timings(queue, self.target.key())
            .map_err(|source| ProbeFailure::Draw {
                scene: awaiting.scene,
                size: awaiting.size,
                source,
            })?;
        let wall = signaled_at.saturating_duration_since(awaiting.submitted_at);
        if awaiting.timed {
            (finished.iter())
                .filter(|timings| timings.frame == awaiting.drawn)
                .flat_map(|timings| &timings.passes)
                .find(|pass| pass.label == PROBE_FRAME)
                .map(|pass| FrameTiming {
                    gpu: pass.elapsed,
                    wall: Some(wall),
                })
                .ok_or(ProbeFailure::MissingTiming)
        } else {
            Ok(FrameTiming {
                gpu: wall,
                wall: Some(wall),
            })
        }
    }
}

impl ProbeWorker {
    pub(crate) const fn start(
        device: Arc<Device>,
        cache_bytes: Vec<u8>,
        replies: Sender<ProbeReply>,
        progress: Option<Outlet<GpuProgress>>,
    ) -> Self {
        Self {
            session: ProbeSessionState::Unstarted {
                device,
                cache_bytes,
                progress,
            },
            replies,
        }
    }

    fn ensure_session(&mut self) -> Result<(), ProbeFailure> {
        let ProbeSessionState::Unstarted { .. } = &self.session else {
            return Ok(());
        };
        let ProbeSessionState::Unstarted {
            device,
            cache_bytes,
            progress,
        } = std::mem::replace(&mut self.session, ProbeSessionState::Finished)
        else {
            return Ok(());
        };
        let (sibling_device, mut sibling_queue) = device
            .create_sibling(progress)
            .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))
            .map_err(DrawError::from)
            .map_err(ProbeFailure::Start)?;
        let sibling_cache = PipelineCache::new(&sibling_device, Some(&cache_bytes))
            .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))
            .map_err(DrawError::from)
            .map_err(ProbeFailure::Start)?;
        let sibling_pipelines = Pipelines::new_sequential(sibling_cache, &ProgramLayer::default())
            .map_err(DrawError::from)
            .map_err(ProbeFailure::Start)?;
        let backend = VulkanDrawBackend::probing(sibling_pipelines)
            .map_err(DrawError::from)
            .map_err(ProbeFailure::Start)?;
        let session = ProbeSession::new(&sibling_device, &mut sibling_queue)?;
        self.session = ProbeSessionState::Active(Box::new(OpenedProbe {
            session,
            backend,
            queue: sibling_queue,
            run_state: ProbeRunState::Idle,
        }));
        Ok(())
    }

    fn take_cache_and_retire(&mut self, join_waiter: bool) -> (Vec<u8>, u64) {
        let ProbeSessionState::Active(opened) =
            std::mem::replace(&mut self.session, ProbeSessionState::Finished)
        else {
            return (Vec::new(), 0);
        };
        let OpenedProbe {
            session,
            mut backend,
            queue,
            ..
        } = *opened;
        backend.retire_surface(session.target.key());
        let (pipeline_bytes, built_pipelines) = if queue.is_lost() {
            (Vec::new(), 0)
        } else {
            let built = backend.pipelines().pipelines_built();
            let bytes = match backend.pipelines().cache_bytes() {
                Ok(bytes) => bytes,
                Err(failure) => {
                    if !failure.is_device_lost() {
                        log::warn!(
                            "the draw backend does not keep the pipelines built during shader \
                             calibration in its pipeline cache; the cause: {}",
                            message_chain(&failure)
                        );
                    }
                    Vec::new()
                }
            };
            (bytes, built)
        };
        drop(session);
        drop(backend);
        if queue.is_lost() {
            queue.retire_lost();
        } else if join_waiter {
            queue.retire_device();
        } else {
            queue.hand_to_waiter();
        }
        (pipeline_bytes, built_pipelines)
    }

    fn finish_stopped(&mut self) -> Flow {
        let (pipeline_bytes, built_pipelines) = self.take_cache_and_retire(true);
        match self.replies.deliver(ProbeReply::Stopped {
            pipeline_bytes,
            built_pipelines,
        }) {
            Ok(()) | Err(Closed) => Flow::Stop,
        }
    }

    fn handle_tick(&mut self, gpu_headroom: Option<Duration>) -> Result<Flow, ProbeFailure> {
        self.ensure_session()?;
        let ProbeSessionState::Active(opened) = &mut self.session else {
            return Ok(Flow::Stop);
        };
        opened.queue.poll_retired();
        if opened.queue.is_lost() {
            return Ok(self.finish_stopped());
        }
        if !matches!(opened.run_state, ProbeRunState::Idle) {
            return Ok(Flow::Continue);
        }
        opened.session.probing.observe_gpu_headroom(gpu_headroom);
        let Some(frame) = opened.session.probing.next_frame() else {
            return Ok(Flow::Continue);
        };
        let awaiting =
            opened
                .session
                .submit_frame(&mut opened.backend, &mut opened.queue, frame)?;
        opened.run_state = ProbeRunState::AwaitingFrame(awaiting);
        Ok(Flow::Continue)
    }

    fn handle_progress(&mut self, progress: GpuProgress) -> Result<Flow, ProbeFailure> {
        let ProbeSessionState::Active(opened) = &mut self.session else {
            return Ok(Flow::Continue);
        };
        opened.queue.poll_retired();
        if progress == GpuProgress::Lost || opened.queue.is_lost() {
            return Ok(self.finish_stopped());
        }
        let state = std::mem::replace(&mut opened.run_state, ProbeRunState::Idle);
        match state {
            ProbeRunState::Idle => Ok(Flow::Continue),
            ProbeRunState::Draining { submission } => match opened.queue.watched_status(submission)
            {
                WatchedStatus::Completed(_) | WatchedStatus::Failed => Ok(self.finish_stopped()),
                WatchedStatus::Pending => {
                    opened.run_state = ProbeRunState::Draining { submission };
                    Ok(Flow::Continue)
                }
            },
            ProbeRunState::AwaitingFrame(awaiting) => {
                let signaled_at = match opened.queue.watched_status(awaiting.submission) {
                    WatchedStatus::Pending => {
                        opened.run_state = ProbeRunState::AwaitingFrame(awaiting);
                        return Ok(Flow::Continue);
                    }
                    WatchedStatus::Failed => return Ok(self.finish_stopped()),
                    WatchedStatus::Completed(signaled_at) => signaled_at,
                };
                let timing = opened.session.finish_frame(
                    &mut opened.backend,
                    &mut opened.queue,
                    &awaiting,
                    signaled_at,
                )?;
                let Some(costs) = opened.session.probing.record(timing)? else {
                    return Ok(Flow::Continue);
                };
                let (pipeline_bytes, built_pipelines) = self.take_cache_and_retire(true);
                self.replies.deliver(ProbeReply::Calibrated {
                    costs,
                    pipeline_bytes,
                    built_pipelines,
                })?;
                Ok(Flow::Stop)
            }
        }
    }

    fn handle_stop(&mut self) -> Flow {
        let ProbeSessionState::Active(opened) = &mut self.session else {
            return self.finish_stopped();
        };
        if opened.queue.is_lost() {
            return self.finish_stopped();
        }
        let state = std::mem::replace(&mut opened.run_state, ProbeRunState::Idle);
        match state {
            ProbeRunState::Idle => self.finish_stopped(),
            ProbeRunState::Draining { submission } => {
                opened.run_state = ProbeRunState::Draining { submission };
                Flow::Continue
            }
            ProbeRunState::AwaitingFrame(awaiting) => {
                opened.run_state = ProbeRunState::Draining {
                    submission: awaiting.submission,
                };
                Flow::Continue
            }
        }
    }
}

impl Drop for ProbeWorker {
    fn drop(&mut self) {
        drop(self.take_cache_and_retire(false));
    }
}

impl Actor for ProbeWorker {
    type Input = ProbeRequest;
    type Error = ProbeFailure;

    fn handle(&mut self, input: ProbeRequest) -> Result<Flow, ProbeFailure> {
        match input {
            ProbeRequest::Tick { gpu_headroom } => self.handle_tick(gpu_headroom),
            ProbeRequest::GpuProgress(progress) => self.handle_progress(progress),
            ProbeRequest::Stop => Ok(self.handle_stop()),
        }
    }
}

#[cfg(test)]
mod tests;
