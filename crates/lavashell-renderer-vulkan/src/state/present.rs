// SPDX-License-Identifier: GPL-3.0-only
use super::scene_source::ShownScene;
use super::targets::AttachedSurface;
use super::{Drawn, FrameError, StateError};
use crate::vulkan::{DrawnFrame, ForeignImport, PresentTarget, PresentingBackend, VulkanRenderer};
use lavashell_core::prelude::SceneSnapshot;
use lavashell_core::surface::SurfaceId;
use lavashell_error_chain::message_chain;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{FrameOutcome, PresentFrame, SurfaceControl};
use lavashell_renderer::{FrameDevice, FrameRequest};

#[derive(Clone, Copy)]
pub(super) struct FrameInputs<'a> {
    pub surface: SurfaceId,
    pub frame: PresentFrame<'a>,
    pub snapshot: &'a SceneSnapshot,
    pub scene: Option<&'a ShownScene>,
}

impl<C: SurfaceControl> AttachedSurface<C> {
    pub(super) fn prepare(&mut self, frame: &PresentFrame) -> Result<(), FrameError<C::Error>> {
        self.control.prepare(frame).map_err(FrameError::Control)
    }

    pub(super) fn present(
        &mut self,
        device: FrameDevice<'_, VulkanRenderer, ForeignImport>,
        backend: &mut PresentingBackend,
        inputs: FrameInputs<'_>,
    ) -> Result<Drawn, FrameError<C::Error>> {
        let FrameDevice {
            gpu,
            painter,
            streams,
            imports,
        } = device;
        let FrameInputs {
            surface,
            frame,
            snapshot,
            scene,
        } = inputs;
        let physical = (frame.scaled_viewport.buffer_size()).map_err(StateError::BufferSize)?;
        let bound: Vec<_> = (imports.iter())
            .map(|bound| (bound.image.clone(), bound.import.bound()))
            .chain(scene.map(|shown| (shown.image.clone(), shown.scene.content.bound().clone())))
            .collect();
        let scene = scene.map(ShownScene::frame);
        let request = FrameRequest {
            surface,
            scaled_viewport: frame.scaled_viewport,
            time: frame.time,
            snapshot,
            scene: scene.as_ref(),
            streams,
        };
        let Self {
            target,
            control,
            paint,
            rejected_scene,
            ..
        } = self;
        let outcome = if physical.width == 0 || physical.height == 0 {
            Ok(FrameOutcome::EmptySurface)
        } else {
            (painter.plan_frame(paint, request, || target.contents(physical, backend)))
                .map_err(FrameError::Plan)
                .and_then(|plan| {
                    let tracked_frame = control.tracks_presentation().then_some(frame.time);
                    let drawn = gpu.draw_in(
                        target,
                        backend,
                        PresentTarget {
                            size: physical,
                            time: frame.present_at,
                            tracked_frame,
                        },
                        |backend, target| {
                            for (id, image) in bound {
                                target.target_mut().bind_external(id, image);
                            }
                            backend.execute_plan(target, plan)
                        },
                        || control.before_present(&frame),
                    );
                    drawn.map_err(FrameError::Draw)
                })
                .map(|drawn| match drawn {
                    DrawnFrame::Skipped(skipped) => skipped.outcome(),
                    DrawnFrame::Drawn { outcome, painted } => {
                        painter.record_gpu_timings(surface, &painted.timings);
                        outcome
                    }
                })
        }
        .inspect_err(|_| paint.invalidate());
        for feedback in target.take_presentation_feedback() {
            control.presented(feedback);
        }
        let outcome = resolve_outcome(surface, outcome, rejected_scene, gpu, painter)?;
        let draw_failures = painter.take_draw_failures();
        control.after_present(outcome);
        match outcome {
            FrameOutcome::Shown => {}
            FrameOutcome::Pending => paint.keep_unpresented(),
            FrameOutcome::EmptySurface | FrameOutcome::Stale | FrameOutcome::RejectedScene => {
                paint.invalidate();
            }
        }
        let gpu_time = (outcome == FrameOutcome::Shown)
            .then(|| painter.take_gpu_frame_time(surface))
            .flatten();
        Ok(Drawn {
            outcome,
            stats: painter.render_stats(),
            draw_failures,
            gpu: gpu_time,
            output: target.output(),
            scene_generation: (scene.filter(|_| outcome == FrameOutcome::Shown))
                .map(|shown| shown.generation),
        })
    }
}

fn resolve_outcome<E: NamesNextStep + std::error::Error + 'static>(
    surface: SurfaceId,
    outcome: Result<FrameOutcome, FrameError<E>>,
    rejected_scene: &mut bool,
    gpu: &VulkanRenderer,
    painter: &lavashell_renderer::Painter,
) -> Result<FrameOutcome, FrameError<E>> {
    match outcome {
        Ok(outcome) => {
            *rejected_scene = false;
            Ok(outcome)
        }
        Err(error) if !gpu.is_lost() && error.next_step() == NextStep::ChangeTheScene => {
            if !std::mem::replace(rejected_scene, true) {
                log::error!(
                    "cannot draw a frame for surface {surface:?}: {}",
                    message_chain(&error)
                );
            }
            painter.record_rejected_scene(&error);
            Ok(FrameOutcome::RejectedScene)
        }
        Err(error) => {
            drop(painter.take_draw_failures());
            Err(error)
        }
    }
}
