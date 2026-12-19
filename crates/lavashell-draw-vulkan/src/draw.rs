// SPDX-License-Identifier: GPL-3.0-only
use crate::blank_texture::BlankTexture;
use crate::error::{BackendStep, VulkanDrawError};
use crate::frame_path::{
    ActivePath, FramePath, RootPromotion, fall_back_unbuilt_specialized, frame_pipelines,
    prepare_frame_path, record_root_start,
};
use crate::frame_root::FrameRoot;
use crate::frame_slots::{
    FrameBindings, FrameSlot, FrameSlots, FrameTimer, PreparedBindings, SlotAvailability,
};
use crate::glyph_pages::mask_staging;
use crate::instance_buffer::{DeviceInstanceSpace, reserve_space};
use crate::level_generation::{GeneratedLevels, RecordedPasses};
use crate::pipelines::Pipelines;
use crate::recorder::Recorder;
use crate::resources::GrowingBuffer;
use crate::sampled_state::SAMPLED;
use crate::shader_routing::{ShaderRouting, SubmittedFrame};
use crate::shadow_masks::{frame_atlas_pages, record_shadow_masks, shadow_mask_pipelines};
use crate::staged_uploads::{SpaceWrites, StagedUploads};
use crate::steps::FrameData;
use crate::surface_state::{ResidentRoot, RootCommit, SurfaceImages, WorkingRoot};
use crate::uploaded_images::{FrameImages, UploadedImages};
use crate::{BACKEND_NAME, FastHashMap};
use lavashell_actor::Outlet;
use lavashell_draw::{
    CompletedFrame, DrawError, ExecutionPlan, ExternalImageId, FrameId, FrameMetrics,
    FramesInFlight, PassTimings, ThreadCpuStamp, UntimedPasses,
};
use lavashell_draw_gpu::{
    FrameShading, PathTileCache, StepWalker, SurfacePacking, TimedSpan, frame_cpu_time,
};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_ids::{FastHashBuilder, IdCounter};
use lavashell_vulkan::ExternalSampling;
use lavashell_vulkan::{
    BoundExternalImage, Commands, Device, DeviceQueue, ExternalBindings, GpuTimer, Recorded,
    Recording, SpanEdge, SubmissionId, TimestampClock,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) struct DrawResources {
    pub(crate) routing: ShaderRouting,
    pub(crate) device: Arc<Device>,
    pub(crate) pipelines: Pipelines,
    pipeline_cache: Option<Outlet<Vec<u8>>>,
    published_pipelines: u64,
    pass_clock: Result<TimestampClock, UntimedPasses>,
    frame: FrameData,
    frame_ids: IdCounter,
    images: UploadedImages,
    blank: BlankTexture,
    last_submitted: Option<Instant>,
}

pub(crate) struct SurfaceFrame<'surface> {
    pub(crate) root: &'surface mut ResidentRoot,
    pub(crate) images: &'surface mut SurfaceImages,
    pub(crate) slots: &'surface mut FrameSlots,
    pub(crate) space: &'surface mut DeviceInstanceSpace,
    pub(crate) path_tiles: &'surface mut PathTileCache,
}

pub(crate) type FrameExternals = FastHashMap<ExternalImageId, BoundExternalImage>;

struct RecordingInputs<'frame> {
    commands: Commands,
    bindings: FrameBindings<'frame>,
    externals: &'frame FrameExternals,
    timer: Option<FrameTimer>,
    staged: &'frame StagedUploads,
    images: &'frame FrameImages,
    path: &'frame ActivePath<'frame>,
    promotion: RootPromotion,
}

pub(crate) struct DrawnFrame {
    pub(crate) completed: CompletedFrame,
    pub(crate) submission: Option<SubmissionId>,
    pub(crate) submitted_at: Instant,
}

struct PreparedSubmission {
    images: FrameImages,
    generated: Option<GeneratedLevels>,
    staged: StagedUploads,
    commands: Commands,
    slot: Box<FrameSlot>,
    prepared: PreparedBindings,
}

struct RecordedFrame {
    recorded: Recorded,
    passes: usize,
    draws: usize,
}

impl SurfaceFrame<'_> {
    fn start_packing(
        &mut self,
        device: &Device,
        progress: FramesInFlight,
    ) -> Result<SurfacePacking<'_, ExternalSampling, GrowingBuffer>, VulkanDrawError> {
        let atlas = (self.images.glyphs_mut()).start_frame(device, progress)?;
        self.space.start_frame();
        Ok(SurfacePacking {
            atlas,
            space: self.space,
            path_tiles: self.path_tiles,
        })
    }

    fn commit_frame(
        &mut self,
        root_commit: RootCommit,
        images: &FrameImages,
        progress: FramesInFlight,
    ) {
        self.root.apply(root_commit);
        self.images.glyphs_mut().commit_frame();
        (self.images.held_mut()).commit_frame(images.images(), progress);
        self.space.commit_frame();
    }
}

impl DrawResources {
    pub(crate) fn new(
        pipelines: Pipelines,
        routing: ShaderRouting,
        pipeline_cache: Option<Outlet<Vec<u8>>>,
    ) -> Result<Self, VulkanDrawError> {
        let device = Arc::clone(pipelines.device());
        let pass_clock =
            (device.timestamp_clock()).map_err(|cause| UntimedPasses::DeviceWithoutTimestamps {
                backend: BACKEND_NAME,
                cause: Arc::new(ErasedFailure::of(cause)),
            });
        Ok(Self {
            blank: BlankTexture::new(&device)?,
            frame: FrameData::new(mask_staging(device.buffer_offset_alignment())?),
            pipelines,
            pipeline_cache,
            published_pipelines: 0,
            routing,
            device,
            pass_clock,
            frame_ids: IdCounter::default(),
            images: UploadedImages::default(),
            last_submitted: None,
        })
    }

    fn publish_pipeline_cache(&mut self) {
        let Some(writer) = &self.pipeline_cache else {
            return;
        };
        if !writer.is_open() {
            self.pipeline_cache = None;
            return;
        }
        let built = self.pipelines.pipelines_built();
        if built == self.published_pipelines {
            return;
        }
        match self.pipelines.cache_bytes() {
            Ok(bytes) => {
                self.published_pipelines = built;
                if let Err(closed) = writer.push(bytes) {
                    log::warn!(
                        "the renderer cannot hand its pipeline cache to be written, so the app \
                         builds its GPU pipelines anew at the next start; the cause: {}. {}",
                        message_chain(closed),
                        NextStep::ReportTheFailure
                    );
                    self.pipeline_cache = None;
                }
            }
            Err(failure) => {
                if !failure.is_device_lost() {
                    log::warn!(
                        "the renderer cannot read its pipeline cache back from the GPU, so the app \
                         builds its GPU pipelines anew at the next start; the cause: {}. {}",
                        message_chain(&failure),
                        failure.next_step()
                    );
                }
            }
        }
    }

    pub(crate) fn pass_timing(&self) -> Result<(), UntimedPasses> {
        (self.pass_clock.as_ref())
            .map(|_clock| ())
            .map_err(UntimedPasses::clone)
    }

    pub(crate) fn begin_shutdown(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.routing.begin_shutdown(wake);
    }

    pub(crate) fn poll_shutdown(&mut self) -> bool {
        let finished = self.routing.poll_shutdown(&mut self.pipelines);
        self.publish_pipeline_cache();
        finished
    }

    pub(crate) fn draw(
        &mut self,
        plan: &ExecutionPlan,
        surface: &mut SurfaceFrame<'_>,
        mut root: FrameRoot<'_>,
        queue: &mut DeviceQueue,
    ) -> Result<DrawnFrame, DrawError> {
        let start = ThreadCpuStamp::now();
        self.routing.start_frame(&mut self.pipelines);
        queue.poll_retired();
        surface.slots.reclaim_finished(queue)?;
        let depth = root.target.image_count();
        if !surface.slots.has_available_slot(depth) {
            return Err(DrawError::TargetBusy);
        }
        let progress = surface.slots.progress()?;
        let (path, promotion) = self.pack_frame(plan, surface, &root, progress)?;
        let externals = bound_externals(root.external.bindings(), &self.frame.external_uses)?;
        let mut submission =
            self.prepare_submission(plan, surface, &root, queue, (path, promotion), depth)?;
        let active_path = path.activate(
            surface.root,
            &self.device,
            &self.pipelines,
            surface.images.extent(),
        )?;
        let uploaded_bytes = self.frame.uploaded_bytes() + submission.images.level_staged_bytes();
        let drawn =
            FrameId::numbered((self.frame_ids.next_id()).map_err(VulkanDrawError::NumberFrame)?);
        let (timer, timings_ready) = match self.frame_timer(&mut submission.slot, drawn)? {
            Ok(timer) => (timer, Ok(())),
            Err(untimed) => (None, Err(untimed)),
        };
        let prepared = ThreadCpuStamp::now();
        let inputs = RecordingInputs {
            commands: submission.commands,
            bindings: submission.slot.bind_pools(
                submission.prepared,
                &self.pipelines,
                self.blank.view(),
            )?,
            externals: &externals,
            timer,
            staged: &submission.staged,
            images: &submission.images,
            path: &active_path,
            promotion,
        };
        let frame = self.record(plan, surface.images, &mut root, queue, inputs)?;
        let root_commit = active_path.into_commit(root.target.keeps_its_pixels());
        let submitting = Instant::now();
        let submitted = root.submit(queue, frame.recorded)?;
        let submission_id = submitted.id();
        let frame_interval = (self.last_submitted.replace(submitting))
            .map(|prev| submitting.saturating_duration_since(prev));
        self.images.publish(&submission.images);
        surface.commit_frame(root_commit, &submission.images, progress);
        let submitted_at = ThreadCpuStamp::now();
        surface.slots.submitted(submitted, submission.slot);
        self.note_submitted_frame(
            surface.slots,
            frame_interval,
            root.target.refresh_cycle(),
            queue.is_lost(),
        );
        let generated_passes = (submission.generated.as_ref())
            .map_or_else(RecordedPasses::default, GeneratedLevels::recorded);
        let metrics = FrameMetrics {
            pass_count: frame.passes + generated_passes.passes,
            draw_calls: frame.draws + generated_passes.draws,
            uploaded_bytes,
            cpu_time: frame_cpu_time([start, prepared, submitted_at, ThreadCpuStamp::now()]),
        };
        Ok(DrawnFrame {
            completed: CompletedFrame {
                metrics,
                timings: timings_ready.map(|()| PassTimings {
                    drawn,
                    finished: surface.slots.take_finished_timings(),
                }),
            },
            submission: submission_id,
            submitted_at: submitting,
        })
    }

    pub(crate) const fn has_timestamps(&self) -> bool {
        self.pass_clock.is_ok()
    }

    fn pack_frame(
        &mut self,
        plan: &ExecutionPlan,
        surface: &mut SurfaceFrame<'_>,
        root: &FrameRoot<'_>,
        progress: FramesInFlight,
    ) -> Result<(FramePath, RootPromotion), DrawError> {
        let resident = surface.root.space();
        let packed_surface = surface.start_packing(&self.device, progress)?;
        let inputs = root.inputs();
        let (path, promotion) = prepare_frame_path(
            &mut self.frame,
            plan,
            root,
            resident,
            &self.pipelines,
            packed_surface.atlas,
        )?;
        let shading = FrameShading {
            dual_source: self.pipelines.shapes().dual_source,
            programs: &self.pipelines,
            routing: self.routing.pieces(path.target_format()),
        };
        (self.frame)
            .pack_in_space(
                plan,
                shading,
                inputs,
                packed_surface,
                progress,
                path.working_space(),
            )
            .map_err(VulkanDrawError::from)?;
        Ok((path, promotion))
    }

    fn frame_timer(
        &self,
        slot: &mut FrameSlot,
        drawn: FrameId,
    ) -> Result<Result<Option<FrameTimer>, UntimedPasses>, DrawError> {
        let measure_whole_frame = self.routing.observes_app_frame_gpu();
        match &self.pass_clock {
            Ok(clock) => Ok(Ok(slot.time(
                drawn,
                clock,
                &self.frame.timed_spans,
                measure_whole_frame,
            )?)),
            Err(untimed) => Ok(Err(untimed.clone())),
        }
    }

    fn note_submitted_frame(
        &mut self,
        slots: &mut FrameSlots,
        frame_interval: Option<Duration>,
        refresh_cycle: Option<Duration>,
        device_lost: bool,
    ) {
        self.routing.frame_submitted(
            &mut self.pipelines,
            SubmittedFrame {
                finished_a_frame: slots.finished_a_frame(),
                app_frame_gpu: &slots.take_finished_app_frame_gpu(),
                frame_interval,
                refresh_cycle,
                has_timestamps: self.pass_clock.is_ok(),
            },
        );
        if !device_lost {
            self.publish_pipeline_cache();
        }
    }

    fn prepare_submission(
        &mut self,
        plan: &ExecutionPlan,
        surface: &mut SurfaceFrame<'_>,
        root: &FrameRoot<'_>,
        queue: &mut DeviceQueue,
        (path, promotion): (FramePath, RootPromotion),
        depth: usize,
    ) -> Result<PreparedSubmission, DrawError> {
        let (images, image_copies) = self.images.prepare(
            &self.device,
            queue,
            &self.pipelines,
            surface.images.held(),
            &self.frame.image_uses,
            &mut self.frame.staged_bytes,
        )?;
        let target_format = path.target_format();
        if self.routing.compiles_asynchronously() {
            let missing = fall_back_unbuilt_specialized(
                &mut self.frame.steps,
                target_format,
                &self.pipelines,
            );
            if !missing.is_empty() {
                self.routing.request_compile(&mut self.pipelines, missing);
            }
        }
        let decodes = self.frame.clear_over_host_pixels().is_some() || promotion.decodes();
        let used: Vec<_> = (frame_pipelines(&self.frame.steps, target_format))
            .chain(shadow_mask_pipelines(&self.frame.shadow_mask_renders))
            .chain(root.pipelines(plan, decodes, path.encodes_output()))
            .chain(images.pipelines())
            .collect();
        self.pipelines.prepare(used.iter().copied())?;
        self.routing.record_drawn(&mut self.pipelines, &used);
        let offscreen = plan.offscreen_target_count();
        (surface.images).prepare(
            &self.device,
            &self.pipelines,
            target_format,
            offscreen,
            &self.frame.steps,
        )?;
        let (commands, mut slot) =
            match surface
                .slots
                .take(&self.device, &self.pipelines.shapes().sets, depth)?
            {
                SlotAvailability::Ready(commands, slot) => (commands, slot),
                SlotAvailability::AllBusy => return Err(DrawError::TargetBusy),
            };
        let space = reserve_space(surface.space, &self.device, self.frame.space_bytes())?;
        let prepared = slot.prepare_bindings(&self.device, queue, &self.frame, &space.buffer)?;
        let mut copies = (surface.images.glyphs_mut()).prepare(
            &self.device,
            &self.frame.mask_uploads,
            &self.frame.shadow_mask_renders,
        )?;
        copies.extend(image_copies);
        let space = SpaceWrites::new(space, &self.frame.space_writes);
        let staged = StagedUploads::new(
            slot.stage(&self.device, queue, self.frame.staged_bytes.as_bytes())?,
            space,
            copies,
        );
        let generated = images.generate_levels(&self.device, queue, &self.pipelines)?;
        Ok(PreparedSubmission {
            images,
            generated,
            staged,
            commands,
            slot,
            prepared,
        })
    }

    fn record(
        &self,
        plan: &ExecutionPlan,
        surface_images: &mut SurfaceImages,
        root: &mut FrameRoot<'_>,
        queue: &DeviceQueue,
        inputs: RecordingInputs<'_>,
    ) -> Result<RecordedFrame, DrawError> {
        let RecordingInputs {
            commands,
            bindings,
            externals,
            timer,
            staged,
            images,
            path,
            promotion,
        } = inputs;
        let record = VulkanDrawError::at(BackendStep::RecordFrame);
        let mut recording = commands.record().map_err(&record)?;
        self.track_resources(
            &mut recording,
            queue,
            (surface_images, path.working_root()),
            root,
            externals,
            images,
        )?;
        staged.record(&mut recording)?;
        if let Some(frame_timer) = &timer {
            (recording.reset_timer(&frame_timer.timer))
                .map_err(VulkanDrawError::at(BackendStep::TimePasses))?;
            if let Some(span) = frame_timer.whole_frame_span {
                (recording.stamp_timer(&frame_timer.timer, span, SpanEdge::Start))
                    .map_err(VulkanDrawError::at(BackendStep::TimePasses))?;
            }
        }
        let extent = plan.extent();
        let (mask_passes, mask_draws) = record_shadow_masks(
            &mut recording,
            &self.pipelines,
            surface_images.glyphs_mut(),
            &self.frame.shadow_mask_renders,
        )?;
        let (extra_passes, extra_draws) = record_root_start(
            &self.frame,
            &mut recording,
            &self.pipelines,
            root,
            surface_images,
            (path, promotion, &extent.pixel_range()),
        )?;
        let target_format = path.target_format();
        let working = path.working_images(&self.pipelines, root, surface_images)?;
        let recorder = Recorder {
            recording: &mut recording,
            pipelines: &self.pipelines,
            bindings,
            images: &*surface_images,
            uploaded: images,
            externals,
            target_format,
            extent,
            passes: 0,
            draws: 0,
        };
        let mut walker = StepWalker::new(recorder, working, extent);
        let spans = &self.frame.timed_spans;
        let gpu_timer = timer.as_ref().map(|frame_timer| &frame_timer.timer);
        for (index, step) in self.frame.steps.iter().enumerate() {
            stamp_spans(
                walker.recorder().recording,
                gpu_timer,
                spans,
                index,
                SpanEdge::Start,
            )?;
            walker.record(step)?;
            stamp_spans(
                walker.recorder().recording,
                gpu_timer,
                spans,
                index + 1,
                SpanEdge::End,
            )?;
        }
        let recorder = walker.recorder();
        let (step_passes, step_draws) = (recorder.passes, recorder.draws);
        drop(walker);
        let (end_passes, end_draws) =
            path.finish_output(&mut recording, &self.pipelines, root, plan)?;
        if let Some(frame_timer) = &timer
            && let Some(span) = frame_timer.whole_frame_span
        {
            (recording.stamp_timer(&frame_timer.timer, span, SpanEdge::End))
                .map_err(VulkanDrawError::at(BackendStep::TimePasses))?;
        }
        Ok(RecordedFrame {
            recorded: recording
                .finish()
                .map_err(VulkanDrawError::at(BackendStep::SubmitFrame))?,
            passes: mask_passes + step_passes + extra_passes + end_passes,
            draws: mask_draws + step_draws + extra_draws + end_draws,
        })
    }

    fn track_resources(
        &self,
        recording: &mut Recording,
        queue: &DeviceQueue,
        (surface_images, working_root): (&SurfaceImages, Option<&WorkingRoot>),
        root: &FrameRoot<'_>,
        externals: &FrameExternals,
        images: &FrameImages,
    ) -> Result<(), DrawError> {
        let record = VulkanDrawError::at(BackendStep::RecordFrame);
        if let Some(working_root) = working_root {
            (recording.track_resident(queue, working_root.resident())).map_err(&record)?;
        }
        root.track(recording).map_err(&record)?;
        surface_images.track(recording, queue)?;
        (surface_images.glyphs()).track_pages(recording, queue, frame_atlas_pages(&self.frame))?;
        images.track(recording, queue)?;
        for bound in externals.values() {
            (recording.track_resident(queue, bound.image()))
                .and_then(|()| recording.transition(bound.image().image(), SAMPLED))
                .map_err(&record)?;
        }
        self.blank.track(recording, queue)?;
        Ok(())
    }
}

impl Drop for DrawResources {
    fn drop(&mut self) {
        self.routing.stop_and_merge(&mut self.pipelines);
        self.publish_pipeline_cache();
    }
}

fn bound_externals(
    bindings: &ExternalBindings,
    uses: &[ExternalImageId],
) -> Result<FrameExternals, DrawError> {
    let mut externals =
        FrameExternals::with_capacity_and_hasher(uses.len(), FastHashBuilder::new());
    for image in uses {
        let bound =
            (bindings.get(image)).ok_or_else(|| DrawError::UnboundExternalImage(image.clone()))?;
        externals.extend([(image.clone(), bound.clone())]);
    }
    Ok(externals)
}

fn stamp_spans(
    recording: &mut Recording,
    timer: Option<&Arc<GpuTimer>>,
    spans: &[TimedSpan],
    boundary: usize,
    edge: SpanEdge,
) -> Result<(), VulkanDrawError> {
    let Some(timer) = timer else {
        return Ok(());
    };
    for (span, timed) in (0..).zip(spans) {
        let at = match edge {
            SpanEdge::Start => timed.steps.start,
            SpanEdge::End => timed.steps.end,
        };
        if at == boundary {
            (recording.stamp_timer(timer, span, edge))
                .map_err(VulkanDrawError::at(BackendStep::TimePasses))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
