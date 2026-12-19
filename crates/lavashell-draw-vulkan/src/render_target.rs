// SPDX-License-Identifier: GPL-3.0-only
use crate::VulkanDrawBackend;
use crate::draw::{DrawnFrame, SurfaceFrame};
use crate::external_sampling::SampledBindings;
use crate::frame_root::FrameRoot;
use crate::output_encode::{OutputImage, SurfaceOutput, surface_encoding};
use crate::surface_state::{ResidentRoot, SurfaceState};
use ash::vk;
use lavashell_draw::{
    CanvasBackend, CompletedFrame, DrawError, ExecutionPlan, FrameSlotReadiness, FrameTimings,
    OutputColorSpace, PixelExtent, SurfaceBackend, SurfaceHistory, UntimedPasses,
};
use lavashell_ids::SurfaceKey;
use lavashell_vulkan::{DeviceQueue, QueuedTarget, RenderTarget};
use std::collections::hash_map::Entry;
use std::sync::Arc;

pub(crate) struct RenderSurface {
    pub(crate) state: SurfaceState,
    output: SurfaceOutput,
}

impl SurfaceBackend<QueuedTarget<'_>, vk::SurfaceFormatKHR, DeviceQueue> for VulkanDrawBackend {
    fn surface_encoding(&self, format: vk::SurfaceFormatKHR) -> Option<OutputColorSpace> {
        surface_encoding(format)
    }

    fn surface_history(&self, surface: &SurfaceKey) -> SurfaceHistory {
        match self.renders.get(surface) {
            Some(rendered) => match rendered.state.root {
                ResidentRoot::Rec2020(_) | ResidentRoot::DirectTarget(_) => {
                    SurfaceHistory::Preserved
                }
                ResidentRoot::UnpreservedDirect => SurfaceHistory::Unpreserved,
                ResidentRoot::Empty => SurfaceHistory::Empty,
            },
            None => SurfaceHistory::Empty,
        }
    }

    fn frame_slot_readiness(
        &self,
        surface: SurfaceKey,
        depth: usize,
        queue: &mut DeviceQueue,
    ) -> Result<FrameSlotReadiness, DrawError> {
        match self.renders.get(&surface) {
            Some(rendered) => Ok(rendered.state.slots.can_accept_frame(queue, depth)?),
            None => Ok(FrameSlotReadiness::Ready),
        }
    }
}

impl CanvasBackend<QueuedTarget<'_>> for VulkanDrawBackend {
    fn pass_timing(&self) -> Result<(), UntimedPasses> {
        self.resources.pass_timing()
    }

    fn execute_plan(
        &mut self,
        target: &mut QueuedTarget<'_>,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, DrawError> {
        let (target, queue) = target.parts_mut();
        (self.draw_frame(target, queue, plan)).map(|drawn| drawn.completed)
    }

    fn retire(&mut self, surface: &SurfaceKey) {
        self.retire_surface(surface);
    }

    fn begin_shutdown(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.resources.begin_shutdown(wake);
    }

    fn poll_shutdown(&mut self) -> bool {
        self.resources.poll_shutdown()
    }
}

impl VulkanDrawBackend {
    pub(crate) fn draw_frame(
        &mut self,
        target: &mut RenderTarget,
        queue: &mut DeviceQueue,
        plan: &ExecutionPlan,
    ) -> Result<DrawnFrame, DrawError> {
        let resources = &mut self.resources;
        let output = OutputImage::of(target, &resources.device)?;
        let extent = target.extent();
        plan.check_target_extent(PixelExtent::new(extent.width, extent.height)?)?;
        let surface = match self.renders.entry(target.key().clone()) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(missing) => {
                let state = SurfaceState::new(&resources.device, extent)?;
                missing.insert(RenderSurface {
                    output: SurfaceOutput::default(),
                    state,
                })
            }
        };
        let RenderSurface {
            state,
            output: encoded,
        } = surface;
        let mut frame = SurfaceFrame {
            root: &mut state.root,
            images: &mut state.images,
            slots: &mut state.slots,
            space: &mut state.space,
            path_tiles: &mut state.path_tiles,
        };
        let external = target.take_external_bindings();
        let root = FrameRoot {
            target,
            external: SampledBindings::of(&external),
            output,
            encoded,
        };
        resources.draw(plan, &mut frame, root, queue)
    }

    pub(crate) fn reclaim_surface_timings(
        &mut self,
        queue: &mut DeviceQueue,
        surface: &SurfaceKey,
    ) -> Result<Vec<FrameTimings>, DrawError> {
        let Some(rendered) = self.renders.get_mut(surface) else {
            return Ok(Vec::new());
        };
        rendered.state.slots.reclaim_finished(queue)?;
        let app_frame_gpu = rendered.state.slots.take_finished_app_frame_gpu();
        if rendered.state.slots.finished_a_frame() {
            let has_timestamps = self.resources.has_timestamps();
            self.resources.routing.note_frame_finished(
                &mut self.resources.pipelines,
                &app_frame_gpu,
                has_timestamps,
            );
        }
        Ok(rendered.state.slots.take_finished_timings())
    }
}
