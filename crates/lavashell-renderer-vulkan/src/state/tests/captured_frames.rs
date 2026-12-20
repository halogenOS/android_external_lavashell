// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::vulkan::PresentingBackend;
use ash::vk;
use lavashell_draw::{
    CompletedFrame, DrawError as CanvasError, ExecutionPlan, OutputColorSpace, PixelExtent,
    SurfaceBackend, SurfaceHistory, UntimedPasses, select_backend,
};
use lavashell_ids::SurfaceKey;
use lavashell_test_draw_reference::from_f16_bits;
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableImageRequest, ReadableTarget, Reader, TargetRest,
};
use lavashell_vulkan::{
    ColorFormat, Device, DeviceQueue, ExternalBindings, OfferedDevice, QueuedTarget,
};

const WORKING_FORMAT: ColorFormat = ColorFormat::R16G16B16A16Sfloat;

const WORKING_COLOR_SPACE: vk::ColorSpaceKHR = vk::ColorSpaceKHR::BT2020_LINEAR_EXT;

const RESTING: TargetRest = TargetRest::Kept(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);

const TWIN_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

pub(super) struct CapturedFrames {
    last: DrainReceiver<Result<WorkingImage, TestError>>,
}

impl CapturedFrames {
    pub(super) fn last(&self) -> Result<WorkingImage, TestError> {
        let mut captured = Vec::new();
        self.last.drain(&mut captured);
        (captured.pop()).unwrap_or(Err(TestError::Missing(
            "a frame drawn since the last capture",
        )))
    }
}

struct CapturingBackend {
    presenting: Box<PresentingBackend>,
    reader: Reader,
    twin: Option<ReadableTarget>,
    last: DrainSender<Result<WorkingImage, TestError>>,
}

pub(super) fn capturing<C: SurfaceControl, S>(
    state: &mut RendererState<C, S>,
    registered: &Store,
) -> Result<CapturedFrames, TestError> {
    let device = state.gpu.device();
    let mut offered = Store::default();
    offered.layer(|layer: &mut OfferedDevice| layer.offer(Arc::clone(device)));
    crate::test_presenting::offer_shared_pipeline_cache(&mut offered);
    let (sender, receiver) = drain_queue();
    state.backend = Box::new(CapturingBackend {
        presenting: select_backend::<PresentingBackend>(registered, &offered)?.value,
        reader: Reader::new(device)?,
        twin: None,
        last: sender,
    });
    Ok(CapturedFrames { last: receiver })
}

impl CapturingBackend {
    fn drawn_twin(
        &mut self,
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        extent: vk::Extent2D,
        external: &ExternalBindings,
        plan: &ExecutionPlan,
    ) -> Result<WorkingImage, TestError> {
        let Self {
            presenting,
            reader,
            twin,
            ..
        } = self;
        let twin = match twin.take() {
            Some(kept) if kept.extent() == extent => twin.insert(kept),
            earlier => {
                if let Some(earlier) = earlier {
                    presenting.retire(earlier.key());
                }
                let request = ReadableImageRequest {
                    format: WORKING_FORMAT,
                    extent,
                    usage: TWIN_USAGE,
                    contents: ImageContents::Cleared([0.0; 4]),
                };
                twin.insert(reader.target(device, queue, &request, WORKING_COLOR_SPACE, RESTING)?)
            }
        };
        let _twin_frame: CompletedFrame = twin.draw(|target| {
            for (id, image) in external {
                target.bind_external(id.clone(), image.clone());
            }
            presenting.execute_plan(&mut target.on(queue), plan)
        })??;
        working_of(reader, queue, twin, extent)
    }
}

fn working_of(
    reader: &mut Reader,
    queue: &mut DeviceQueue,
    twin: &ReadableTarget,
    extent: vk::Extent2D,
) -> Result<WorkingImage, TestError> {
    let bytes = reader.read(twin, queue)?;
    let (texels, _partial_texel) = bytes.as_chunks::<8>();
    let pixels = (texels.iter())
        .map(
            |&[
                red_low,
                red_high,
                green_low,
                green_high,
                blue_low,
                blue_high,
                alpha_low,
                alpha_high,
            ]| {
                from_f16_bits([
                    u16::from_le_bytes([red_low, red_high]),
                    u16::from_le_bytes([green_low, green_high]),
                    u16::from_le_bytes([blue_low, blue_high]),
                    u16::from_le_bytes([alpha_low, alpha_high]),
                ])
            },
        )
        .collect::<Result<_, _>>()?;
    let extent = PixelExtent::new(extent.width, extent.height)?;
    Ok(WorkingImage::from_pixels(extent, pixels)?)
}

impl CanvasBackend<QueuedTarget<'_>> for CapturingBackend {
    fn pass_timing(&self) -> Result<(), UntimedPasses> {
        self.presenting.pass_timing()
    }

    fn execute_plan(
        &mut self,
        queued: &mut QueuedTarget<'_>,
        plan: &ExecutionPlan,
    ) -> Result<CompletedFrame, CanvasError> {
        let (target, queue) = queued.parts_mut();
        let external = target.take_external_bindings();
        let twin = self.drawn_twin(target.device(), queue, target.extent(), &external, plan);
        drop(self.last.send(twin));
        for (id, image) in external {
            target.bind_external(id, image);
        }
        self.presenting.execute_plan(&mut target.on(queue), plan)
    }

    fn retire(&mut self, surface: &SurfaceKey) {
        self.presenting.retire(surface);
    }
}

impl SurfaceBackend<QueuedTarget<'_>, vk::SurfaceFormatKHR, DeviceQueue> for CapturingBackend {
    fn surface_encoding(&self, format: vk::SurfaceFormatKHR) -> Option<OutputColorSpace> {
        self.presenting.surface_encoding(format)
    }

    fn surface_history(&self, surface: &SurfaceKey) -> SurfaceHistory {
        self.presenting.surface_history(surface)
    }

    fn frame_slot_readiness(
        &self,
        surface: SurfaceKey,
        depth: usize,
        queue: &mut DeviceQueue,
    ) -> Result<lavashell_draw::FrameSlotReadiness, CanvasError> {
        self.presenting.frame_slot_readiness(surface, depth, queue)
    }
}
