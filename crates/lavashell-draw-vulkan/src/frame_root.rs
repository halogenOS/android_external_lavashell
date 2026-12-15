// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::external_sampling::SampledBindings;
use crate::output_encode::{OutputImage, SurfaceOutput, TargetPixels};
use crate::pipelines::{PipelineKey, Pipelines};
use crate::sampled_state::SAMPLED;
use crate::surface_state::{TargetImage, WorkingRoot};
use lavashell_draw::{DrawError, ExecutionPlan, PixelRange};
use lavashell_draw_gpu::{PassClear, RootInputs, RootStart};
use lavashell_vulkan::{
    DeviceQueue, ExternalSampling, Recorded, Recording, RenderTarget, Submitted,
};

pub(crate) struct FrameRoot<'frame> {
    pub(crate) target: &'frame mut RenderTarget,
    pub(crate) external: SampledBindings<'frame>,
    pub(crate) output: OutputImage,
    pub(crate) encoded: &'frame mut SurfaceOutput,
}

impl FrameRoot<'_> {
    pub(crate) fn inputs(&self) -> RootInputs<'_, ExternalSampling> {
        RootInputs {
            external: &self.external,
            start: if self.target.starts_from_its_pixels() {
                RootStart::HostPixels
            } else {
                RootStart::Planned
            },
            output_headroom: self.output.headroom(),
        }
    }

    pub(crate) fn decode(
        &mut self,
        recording: &mut Recording,
        pipelines: &Pipelines,
        into: &TargetImage,
        clear: &PassClear,
    ) -> Result<(usize, usize), DrawError> {
        (self.encoded).decode(recording, pipelines, into, self.target, &self.output, clear)
    }

    pub(crate) fn track(&self, recording: &mut Recording) -> Result<(), lavashell_vulkan::Error> {
        recording.track_render_target(self.target)
    }

    pub(crate) fn pipelines(
        &self,
        plan: &ExecutionPlan,
        decodes: bool,
        encodes_output: bool,
    ) -> Vec<PipelineKey> {
        let encodes = encodes_output && (decodes || self.encoded_region(plan).is_some());
        (decodes.then_some(PipelineKey::Decode))
            .into_iter()
            .chain(encodes.then(|| self.output.encoding()))
            .collect()
    }

    pub(crate) fn encoded_region(&self, plan: &ExecutionPlan) -> Option<PixelRange> {
        let extent = plan.extent();
        match self.output.target_pixels() {
            TargetPixels::Kept => (plan.scissor()).and_then(|damage| damage.pixel_range(extent)),
            TargetPixels::Replaced => Some(extent.pixel_range()),
        }
    }

    pub(crate) fn encode(
        &mut self,
        recording: &mut Recording,
        pipelines: &Pipelines,
        root: &WorkingRoot,
        plan: &ExecutionPlan,
    ) -> Result<Option<PixelRange>, DrawError> {
        let Some(region) = self.encoded_region(plan) else {
            return Ok(None);
        };
        (recording.transition(root.resident().image(), SAMPLED))
            .map_err(VulkanDrawError::at(BackendStep::RecordFrame))?;
        (self.encoded).record(
            recording,
            pipelines,
            root,
            self.target,
            &self.output,
            &region,
        )?;
        Ok(Some(region))
    }

    pub(crate) fn submit(
        &mut self,
        queue: &mut DeviceQueue,
        recorded: Recorded,
    ) -> Result<Submitted, VulkanDrawError> {
        (recorded.submit_with_render_target(queue, self.target))
            .map_err(VulkanDrawError::at(BackendStep::SubmitFrame))
    }
}
