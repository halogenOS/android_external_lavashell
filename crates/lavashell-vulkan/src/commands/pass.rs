// SPDX-License-Identifier: GPL-3.0-only
use super::transition::{Access, Tracked, Unordered};
use super::{Commands, ImageState, QueueFamily, Recording, TrackedImages};
use crate::descriptor::DescriptorResource;
use crate::{
    Buffer, DescriptorSet, Error, Framebuffer, GraphicsPipeline, Image, KeepAlive, PassError,
    PushConstantRange, RenderTargetFramebuffer, SampledLayout, ShaderStage, ShaderStages,
};
use ash::vk;
use lavashell_enum_values::FlagSet;
use std::sync::Arc;

pub struct RenderPassRecording<'a> {
    commands: &'a Commands,
    images: &'a mut TrackedImages,
    buffers: &'a mut Vec<Arc<Buffer>>,
    kept_alive: &'a mut Vec<KeepAlive>,
    framebuffer: &'a Framebuffer,
    area: vk::Rect2D,
    scissor: vk::Rect2D,
    pipeline: Option<BoundPipeline>,
    bound_sets: Vec<Arc<DescriptorSet>>,
    scratch_set_handles: Vec<vk::DescriptorSet>,
}

struct BoundPipeline {
    pipeline: Arc<GraphicsPipeline>,
    sets_bound: bool,
    pushed: Vec<PushedRange>,
}

struct PushedRange {
    range: PushConstantRange,
    bytes: Option<Vec<u8>>,
}

impl Recording {
    pub fn record_render_pass(
        &mut self,
        framebuffer: &Arc<Framebuffer>,
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.record_render_pass_over(framebuffer, whole(framebuffer), record)
    }

    pub fn record_render_pass_over(
        &mut self,
        framebuffer: &Arc<Framebuffer>,
        area: vk::Rect2D,
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.record_pass(framebuffer, area, None, record)
    }

    pub fn record_render_target_pass_over(
        &mut self,
        framebuffer: &RenderTargetFramebuffer,
        area: vk::Rect2D,
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.record_pass(framebuffer.framebuffer(), area, None, record)
    }

    pub fn record_cleared_render_target_pass_over(
        &mut self,
        framebuffer: &RenderTargetFramebuffer,
        area: vk::Rect2D,
        color: [f32; 4],
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.record_pass(framebuffer.framebuffer(), area, Some(color), record)
    }

    pub fn record_cleared_render_pass(
        &mut self,
        framebuffer: &Arc<Framebuffer>,
        color: [f32; 4],
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.record_cleared_render_pass_over(framebuffer, whole(framebuffer), color, record)
    }

    pub fn record_cleared_render_pass_over(
        &mut self,
        framebuffer: &Arc<Framebuffer>,
        area: vk::Rect2D,
        color: [f32; 4],
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.record_pass(framebuffer, area, Some(color), record)
    }

    fn record_pass(
        &mut self,
        framebuffer: &Arc<Framebuffer>,
        area: vk::Rect2D,
        clear: Option<[f32; 4]>,
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let pass = framebuffer.render_pass();
        self.commands.device().require_same_device(pass.device())?;
        if is_empty(area) || !lies_within(area, whole(framebuffer)) {
            return Err(PassError::RenderArea(area).into());
        }
        let image = framebuffer.view().image();
        let drawn = ImageState::new(
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            QueueFamily::Device,
        );
        let attachment = pass.attachment();
        let clear_values = attachment.load.clear_values(clear)?;
        self.access(image, drawn, Access::Write)?;
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(pass.handle())
            .framebuffer(framebuffer.handle())
            .render_area(area)
            .clear_values(&clear_values);
        let device = self.commands.device().ash();
        let commands = self.commands.buffer;
        // SAFETY: ash 0.38 offers vkCmdBeginRenderPass only as an unsafe function. The command buffer is recording
        // outside a render pass. The pass and the framebuffer belong to its device, and the framebuffer was made for
        // the pass. The render area is a non-empty rectangle inside the framebuffer, as checked above. The access step
        // above brought the image of the framebuffer into the initial layout of the pass. A clear value exists exactly
        // where the pass clears. The recording has an `Arc` of the framebuffer, which has an `Arc` of the pass and of
        // the view of the image.
        unsafe { device.cmd_begin_render_pass(commands, &begin, vk::SubpassContents::INLINE) };
        // SAFETY: ash 0.38 offers vkCmdSetViewport only as an unsafe function. The command buffer is inside the render
        // pass begun above, and the viewport covers the framebuffer.
        unsafe { device.cmd_set_viewport(commands, 0, &[framebuffer.viewport()]) };
        // SAFETY: ash 0.38 offers vkCmdSetScissor only as an unsafe function. The command buffer is inside the render
        // pass begun above, and the scissor is the render area, which lies inside the framebuffer at offsets of zero or
        // more.
        unsafe { device.cmd_set_scissor(commands, 0, &[area]) };
        self.kept_alive.push(framebuffer.clone());
        let recorded = record(&mut RenderPassRecording {
            commands: &self.commands,
            images: &mut self.images,
            buffers: &mut self.buffers,
            kept_alive: &mut self.kept_alive,
            framebuffer,
            area,
            scissor: area,
            pipeline: None,
            bound_sets: Vec::new(),
            scratch_set_handles: Vec::new(),
        });
        // SAFETY: ash 0.38 offers vkCmdEndRenderPass only as an unsafe function. The command buffer is inside the
        // render pass begun above, which has one subpass. The closure has no way to end the pass.
        unsafe { device.cmd_end_render_pass(commands) };
        let ended = ImageState::new(attachment.final_layout.layout(), QueueFamily::Device);
        let written = Tracked {
            state: ended,
            unordered: Unordered::Write,
        };
        self.images.set(image, written);
        recorded
    }
}

impl RenderPassRecording<'_> {
    pub fn set_scissor(&mut self, scissor: vk::Rect2D) -> Result<(), Error> {
        if !lies_within(scissor, self.area) {
            return Err(PassError::Scissor(scissor).into());
        }
        if self.scissor == scissor {
            return Ok(());
        }
        // SAFETY: ash 0.38 offers vkCmdSetScissor only as an unsafe function. The command buffer is inside a render
        // pass. The check above shows that the scissor lies inside the render area, which lies inside the framebuffer,
        // so it starts at offsets of zero or more and ends inside the range of `i32`.
        unsafe { (self.device()).cmd_set_scissor(self.commands.buffer, 0, &[scissor]) };
        self.scissor = scissor;
        Ok(())
    }

    pub fn clear_attachment(&mut self, color: [f32; 4], rect: vk::Rect2D) -> Result<(), Error> {
        if is_empty(rect) || !lies_within(rect, self.area) {
            return Err(PassError::ClearRect(rect).into());
        }
        let attachment = vk::ClearAttachment::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .color_attachment(0)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue { float32: color },
            });
        let rect = vk::ClearRect::default().rect(rect).layer_count(1);
        // SAFETY: ash 0.38 offers vkCmdClearAttachments only as an unsafe function. The command buffer is inside a
        // render pass whose one subpass has the color attachment 0. The check above shows that the rectangle is not
        // empty and lies inside the render area, and the framebuffer has one layer.
        unsafe {
            (self.device()).cmd_clear_attachments(self.commands.buffer, &[attachment], &[rect]);
        };
        Ok(())
    }

    pub fn bind_pipeline(&mut self, pipeline: &Arc<GraphicsPipeline>) -> Result<(), Error> {
        if (self.pipeline.as_ref()).is_some_and(|bound| Arc::ptr_eq(&bound.pipeline, pipeline)) {
            return Ok(());
        }
        let pass = self.framebuffer.render_pass();
        pass.device()
            .require_same_device(pipeline.render_pass().device())?;
        let format = pass.attachment().format;
        let pipeline_format = pipeline.render_pass().attachment().format;
        if pipeline_format != format {
            return Err(PassError::PipelineFormat {
                pipeline: pipeline_format,
                pass: format,
            }
            .into());
        }
        let bind_point = vk::PipelineBindPoint::GRAPHICS;
        // SAFETY: ash 0.38 offers vkCmdBindPipeline only as an unsafe function. The command buffer is inside a render
        // pass of the device of the pipeline. The render pass of the pipeline has the one attachment format of this
        // pass, so the two passes are compatible. The recording has an `Arc` of the pipeline.
        unsafe {
            (self.device()).cmd_bind_pipeline(self.commands.buffer, bind_point, pipeline.handle());
        };
        self.kept_alive.push(pipeline.clone());
        self.bound_sets.clear();
        self.pipeline = Some(BoundPipeline::new(pipeline));
        Ok(())
    }

    pub fn bind_descriptor_sets(&mut self, sets: &[&Arc<DescriptorSet>]) -> Result<(), Error> {
        let pipeline = self.bound()?.pipeline.clone();
        let layout = pipeline.layout();
        let layouts = layout.set_layouts();
        if sets.len() != layouts.len() {
            let (sets, layouts) = (sets.len(), layouts.len());
            return Err(PassError::SetCount { sets, layouts }.into());
        }
        let kept = if self.bound()?.sets_bound {
            leading_sets_bound(&self.bound_sets, sets)
        } else {
            0
        };
        let Some(first_set) = (0_u32..).take(sets.len()).nth(kept) else {
            return Ok(());
        };
        let changed = || sets.iter().zip(layouts).enumerate().skip(kept);
        for (index, (set, expected)) in changed() {
            if !Arc::ptr_eq(set.layout(), expected) {
                return Err(PassError::SetLayout(index).into());
            }
            if let Some(binding) = set.unwritten_binding() {
                return Err(PassError::UnwrittenBinding {
                    set: index,
                    binding,
                }
                .into());
            }
        }
        for (index, (set, _)) in changed() {
            for (binding, resource) in set.resources() {
                match resource {
                    DescriptorResource::Image(view, layout) => {
                        self.sample(index, *binding, view.image(), *layout)?;
                    }
                    DescriptorResource::Buffer(buffer) => self.buffers.push(buffer.clone()),
                    DescriptorResource::Sampler { .. } => {}
                }
            }
        }
        self.scratch_set_handles.clear();
        self.scratch_set_handles
            .extend(changed().map(|(_, (set, _))| set.handle()));
        let bind_point = vk::PipelineBindPoint::GRAPHICS;
        // SAFETY: ash 0.38 offers vkCmdBindDescriptorSets only as an unsafe function. The command buffer is recording.
        // The sets come from the set layouts of the bound pipeline, in their order from `first_set`, and every binding
        // of each set was written. The sets below `first_set` were bound earlier in this pass with this pipeline, so
        // they stay bound through the same pipeline layout. Every sampled image is in the layout that its set names,
        // and earlier writes to it are ordered before the pass, which records no transition. The recording has an
        // `Arc` of each set, each set has an `Arc` of each of its resources, and no set can be written while such an
        // `Arc` exists.
        unsafe {
            (self.device()).cmd_bind_descriptor_sets(
                self.commands.buffer,
                bind_point,
                layout.handle(),
                first_set,
                &self.scratch_set_handles,
                &[],
            );
        };
        let kept_alive = changed().map(|(_, (set, _))| -> KeepAlive { (*set).clone() });
        self.kept_alive.extend(kept_alive);
        self.bound_sets.truncate(kept);
        self.bound_sets
            .extend(changed().map(|(_, (set, _))| Arc::clone(set)));
        self.bound()?.sets_bound = true;
        Ok(())
    }

    pub fn push_constants(&mut self, stage: ShaderStage, bytes: &[u8]) -> Result<(), Error> {
        let bound = self.pipeline.as_mut().ok_or(PassError::WithoutPipeline)?;
        let pushed = (bound.pushed.iter_mut())
            .find(|pushed| pushed.range.stages.contains(stage))
            .ok_or(PassError::PushConstantStage(stage))?;
        let range = pushed.range;
        if usize::try_from(range.size.get()).ok() != Some(bytes.len()) {
            let expected = range.size;
            let actual = bytes.len();
            return Err(PassError::PushConstantLength { expected, actual }.into());
        }
        if pushed.bytes.as_deref() == Some(bytes) {
            return Ok(());
        }
        // SAFETY: ash 0.38 offers vkCmdPushConstants only as an unsafe function. The command buffer is recording. The
        // layout of the bound pipeline has this range, and the bytes fill it exactly. No other range shares a stage or
        // a byte with it.
        unsafe {
            (self.commands.device().ash()).cmd_push_constants(
                self.commands.buffer,
                bound.pipeline.layout().handle(),
                range.stages.flags(),
                range.offset,
                bytes,
            );
        };
        let held = pushed.bytes.get_or_insert_with(Vec::new);
        held.clear();
        held.extend_from_slice(bytes);
        Ok(())
    }

    pub fn draw(
        &mut self,
        vertex_count: u32,
        instance_count: u32,
        first_instance: u32,
    ) -> Result<(), Error> {
        let bound = self.bound()?;
        if !bound.sets_bound {
            return Err(PassError::SetsUnbound.into());
        }
        let missing = ShaderStages::new(
            (bound.pushed.iter())
                .filter(|pushed| pushed.bytes.is_none())
                .flat_map(|pushed| pushed.range.stages.iter()),
        );
        if !missing.is_empty() {
            return Err(PassError::PushConstantsMissing(missing).into());
        }
        // SAFETY: ash 0.38 offers vkCmdDraw only as an unsafe function. The command buffer is inside a render pass
        // with a compatible pipeline bound, a set bound for each set layout of the pipeline, and every push constant
        // range pushed since the pipeline was bound. The viewport and the scissor, the dynamic states of every
        // pipeline, were set when the pass began.
        unsafe {
            (self.device()).cmd_draw(
                self.commands.buffer,
                vertex_count,
                instance_count,
                0,
                first_instance,
            );
        };
        Ok(())
    }

    fn sample(
        &mut self,
        set: usize,
        binding: u32,
        image: &Arc<Image>,
        layout: SampledLayout,
    ) -> Result<(), Error> {
        if Arc::ptr_eq(image, self.framebuffer.view().image()) {
            return Err(PassError::SampledAttachment { set, binding }.into());
        }
        let tracked = self.images.state(image)?;
        let expected = ImageState::new(layout.layout(), QueueFamily::Device);
        if tracked.state != expected {
            return Err(PassError::SampledLayout {
                set,
                binding,
                expected: layout,
                actual: tracked.state,
            }
            .into());
        }
        match tracked.unordered {
            Unordered::Write => Err(PassError::SampledWrite { set, binding }.into()),
            Unordered::Nothing | Unordered::Reads => {
                let read = Tracked {
                    state: expected,
                    unordered: Unordered::Reads,
                };
                self.images.set(image, read);
                Ok(())
            }
        }
    }

    fn bound(&mut self) -> Result<&mut BoundPipeline, Error> {
        Ok(self.pipeline.as_mut().ok_or(PassError::WithoutPipeline)?)
    }

    fn device(&self) -> &ash::Device {
        self.commands.device().ash()
    }
}

impl BoundPipeline {
    fn new(pipeline: &Arc<GraphicsPipeline>) -> Self {
        let layout = pipeline.layout();
        let pushed = (layout.push_constants().iter())
            .map(|&range| PushedRange { range, bytes: None })
            .collect();
        Self {
            pipeline: Arc::clone(pipeline),
            sets_bound: layout.set_layouts().is_empty(),
            pushed,
        }
    }
}

fn leading_sets_bound(bound_sets: &[Arc<DescriptorSet>], sets: &[&Arc<DescriptorSet>]) -> usize {
    bound_sets
        .iter()
        .zip(sets)
        .take_while(|(bound, set)| Arc::ptr_eq(bound, set))
        .count()
}

fn whole(framebuffer: &Framebuffer) -> vk::Rect2D {
    vk::Rect2D::default().extent(framebuffer.extent())
}

const fn is_empty(rect: vk::Rect2D) -> bool {
    rect.extent.width == 0 || rect.extent.height == 0
}

fn lies_within(rect: vk::Rect2D, area: vk::Rect2D) -> bool {
    let axes = [
        (
            rect.offset.x,
            rect.extent.width,
            area.offset.x,
            area.extent.width,
        ),
        (
            rect.offset.y,
            rect.extent.height,
            area.offset.y,
            area.extent.height,
        ),
    ];
    axes.into_iter()
        .all(|(start, length, area_start, area_length)| {
            let end = |start: i32, length: u32| i64::from(start) + i64::from(length);
            start >= area_start && end(start, length) <= end(area_start, area_length)
        })
}
