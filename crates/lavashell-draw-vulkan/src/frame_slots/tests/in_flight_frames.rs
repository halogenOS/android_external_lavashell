// SPDX-License-Identifier: GPL-3.0-only
use crate::VulkanDrawBackend;
use crate::test_device::{DeviceTestFailure, new_draw_backend, open_test_device_with};
use ash::vk;
use lavashell_draw::{
    BackdropBlur, BlurEdgeMode, CanvasBackend, CompletedFrame, CornerRadii, DrawError,
    ExecutionPlan, FrameId, FramePlanner, FrameSession, FrameTimings, Group, LeafDraft, Paint,
    PixelExtent, PixelRect, PositiveScalar, RoundedRect, TimingLabel, UnitInterval, WorkingColor,
};
use lavashell_enum_values::FlagSet;
use lavashell_test_vulkan::PooledTestDevice;
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableImageRequest, ReadableTarget, Reader, TargetRest,
};
use lavashell_vulkan::{
    ColorFormat, Device, DeviceFeature, DeviceQueue, Features, MemoryInUse, RenderTarget,
};
use std::collections::BTreeMap;
use std::num::NonZeroUsize;

const IN_FLIGHT_DEPTH: NonZeroUsize = NonZeroUsize::MIN.saturating_add(2);

const CARDS_PER_FRAME: [u32; 3] = [1, 12, 40];
const PRESENTED_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

struct PresentingDevice {
    backend: VulkanDrawBackend,
    reader: Reader,
    pooled: PooledTestDevice,
}

impl PresentingDevice {
    fn presented_target(
        &mut self,
        extent: PixelExtent,
    ) -> Result<ReadableTarget, DeviceTestFailure> {
        let request = ReadableImageRequest {
            format: ColorFormat::B8G8R8A8Unorm,
            extent: vk::Extent2D {
                width: extent.width(),
                height: extent.height(),
            },
            usage: PRESENTED_USAGE,
            contents: ImageContents::Cleared([0.0; 4]),
        };
        let resting = TargetRest::Kept(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        let (device, queue) = self.pooled.device_and_queue();
        Ok(self
            .reader
            .target(
                device,
                queue,
                &request,
                vk::ColorSpaceKHR::SRGB_NONLINEAR,
                resting,
            )?
            .with_image_count(IN_FLIGHT_DEPTH))
    }
}

fn on_validated_device<Tested>(
    test: impl FnOnce(&mut PresentingDevice) -> Result<Tested, DeviceTestFailure>,
) -> Result<Tested, DeviceTestFailure> {
    let mut pooled = open_test_device_with(Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::SamplerYcbcrConversion,
        DeviceFeature::RobustBufferAccess,
    ]))?;
    let backend = new_draw_backend(&mut pooled)?;
    let reader = Reader::new(&pooled)?;
    let mut presenting = PresentingDevice {
        backend,
        reader,
        pooled,
    };
    test(&mut presenting)
}

fn rounded(edges: [f64; 4], radius: f64) -> Result<RoundedRect, DeviceTestFailure> {
    let [min_x, min_y, max_x, max_y] = edges;
    Ok(RoundedRect::new(
        PixelRect::from_edges(min_x, min_y, max_x, max_y)?,
        CornerRadii::uniform(radius)?,
    ))
}

fn paint() -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(200, 80, 60, 255))
}

fn plan_of(
    extent: PixelExtent,
    build: impl FnOnce(&mut LeafDraft),
) -> Result<ExecutionPlan, DeviceTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(build);
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn cards_over_a_backdrop(
    extent: PixelExtent,
    cards: u32,
) -> Result<ExecutionPlan, DeviceTestFailure> {
    let cards = (0..cards)
        .map(|index| {
            let x = f64::from(index % 10) * 16.0;
            let y = f64::from(index / 10) * 16.0;
            rounded([x, y, x + 12.0, y + 12.0], 3.0)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let backdrop = BackdropBlur {
        region: rounded([20.0, 12.0, 120.0, 52.0], 8.0)?,
        sigma: PositiveScalar::new(2.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    plan_of(extent, |leaf| {
        for card in cards {
            leaf.fill_rounded_rect(card, paint());
        }
        leaf.backdrop_blur(backdrop);
    })
}

fn draw_allowing_backpressure(
    backend: &mut VulkanDrawBackend,
    queue: &mut DeviceQueue,
    target: &mut RenderTarget,
    plan: &ExecutionPlan,
) -> Result<CompletedFrame, DeviceTestFailure> {
    match backend.execute_plan(&mut target.on(queue), plan) {
        Ok(completed) => Ok(completed),
        Err(DrawError::TargetBusy) => {
            queue.wait_until_idle()?;
            Ok(backend.execute_plan(&mut target.on(queue), plan)?)
        }
        Err(error) => Err(error.into()),
    }
}

fn memory_once_the_last_frame_alone_is_in_flight(
    device: &Device,
    queue: &mut DeviceQueue,
    backend: &mut VulkanDrawBackend,
    target: &mut RenderTarget,
    frames: &[&ExecutionPlan],
) -> Result<MemoryInUse, DeviceTestFailure> {
    let Some((last, drawn_without_waiting)) = frames.split_last() else {
        return Ok(device.memory_in_use());
    };
    for plan in drawn_without_waiting {
        let drawn = draw_allowing_backpressure(backend, queue, target, plan)?;
        drop(drawn);
    }
    queue.wait_until_idle()?;
    let last_frame = backend.execute_plan(&mut target.on(queue), last)?;
    drop(last_frame);
    Ok(device.memory_in_use())
}

#[test]
fn frames_drawn_without_waiting_hold_the_same_device_memory_once_every_slot_drew_every_frame()
-> Result<(), DeviceTestFailure> {
    let extent = PixelExtent::new(160, 64)?;
    let plans = (CARDS_PER_FRAME.into_iter())
        .map(|cards| cards_over_a_backdrop(extent, cards))
        .collect::<Result<Vec<_>, _>>()?;
    on_validated_device(|presenting| {
        let mut held = presenting.presented_target(extent)?;
        let depth = held.draw(|target| target.image_count())?;
        let every_slot_draws_every_frame = depth * plans.len();
        let PresentingDevice {
            pooled, backend, ..
        } = presenting;
        let (device, queue) = pooled.device_and_queue();
        let mut cycle = plans.iter().cycle();
        let warm_up: Vec<_> = (cycle.by_ref()).take((depth + 1) * plans.len()).collect();
        let steady: Vec<_> = (cycle.by_ref())
            .take(every_slot_draws_every_frame)
            .collect();
        let warmed_up = held.draw(|target| {
            memory_once_the_last_frame_alone_is_in_flight(device, queue, backend, target, &warm_up)
        })??;
        queue.wait_until_idle()?;
        let finished = held.draw(|target| {
            memory_once_the_last_frame_alone_is_in_flight(device, queue, backend, target, &steady)
        })??;
        let slots = &backend
            .renders
            .get(held.key())
            .ok_or(DeviceTestFailure::Missing("render surface"))?
            .state
            .slots;
        assert_eq!(slots.idle.len() + slots.in_flight.len(), depth);
        backend.retire_surface(held.key());
        assert_eq!(finished, warmed_up);
        Ok(())
    })
}

fn allocations_once_drawn(
    PresentingDevice {
        pooled, backend, ..
    }: &mut PresentingDevice,
    target: &mut RenderTarget,
    plan: &ExecutionPlan,
    frames: usize,
) -> Result<u64, DeviceTestFailure> {
    let (device, queue) = pooled.device_and_queue();
    for () in std::iter::repeat_n((), frames) {
        let drawn = draw_allowing_backpressure(backend, queue, target, plan)?;
        drop(drawn);
    }
    queue.wait_until_idle()?;
    Ok(device.memory_in_use().allocations)
}

#[test]
fn a_surface_gives_back_the_layer_images_its_frames_no_longer_draw_into()
-> Result<(), DeviceTestFailure> {
    let extent = PixelExtent::new(64, 64)?;
    let (card, overlap) = (
        rounded([4.0, 4.0, 40.0, 40.0], 4.0)?,
        rounded([20.0, 20.0, 56.0, 56.0], 4.0)?,
    );
    let plain = plan_of(extent, |leaf| leaf.fill_rounded_rect(card, paint()))?;
    let fade = Group::with_opacity(UnitInterval::new(0.5)?);
    let faded = plan_of(extent, |leaf| {
        leaf.grouped(fade, |grouped| {
            grouped.fill_rounded_rect(card, paint());
            grouped.fill_rounded_rect(overlap, paint());
        });
    })?;
    on_validated_device(|presenting| {
        let mut held = presenting.presented_target(extent)?;
        let every_slot = held.draw(|target| target.image_count())? + 1;
        let plain_only =
            held.draw(|target| allocations_once_drawn(presenting, target, &plain, every_slot))??;
        let with_a_layer =
            held.draw(|target| allocations_once_drawn(presenting, target, &faded, 1))??;
        let after_the_layer =
            held.draw(|target| allocations_once_drawn(presenting, target, &plain, every_slot))??;
        presenting.backend.retire_surface(held.key());
        assert!(with_a_layer > plain_only, "{with_a_layer} {plain_only}");
        assert_eq!(after_the_layer, plain_only);
        Ok(())
    })
}

fn labels_of(finished: &FrameTimings) -> (FrameId, Vec<TimingLabel>) {
    let labels = finished.passes.iter().map(|timing| timing.label).collect();
    (finished.frame, labels)
}

#[test]
fn the_gpu_times_of_a_frame_left_in_flight_arrive_under_that_frame_never_as_the_next_in_its_slot()
-> Result<(), DeviceTestFailure> {
    let extent = PixelExtent::new(64, 64)?;
    let card = rounded([4.0, 4.0, 40.0, 40.0], 4.0)?;
    on_validated_device(|presenting| {
        let mut held = presenting.presented_target(extent)?;
        let depth = held.draw(|target| target.image_count())?;
        let frames = (0..=depth)
            .map(|frame| {
                let label = TimingLabel::numbered(u64::try_from(frame)?);
                let plan = plan_of(extent, |leaf| {
                    leaf.timed(label, |timed| timed.fill_rounded_rect(card, paint()));
                })?;
                Ok((label, plan))
            })
            .collect::<Result<Vec<_>, DeviceTestFailure>>()?;
        let PresentingDevice {
            pooled, backend, ..
        } = presenting;
        let queue = pooled.queue();
        let mut label_of_frame = BTreeMap::new();
        let mut arrived = Vec::new();
        for (index, (label, plan)) in frames.iter().enumerate() {
            if index == depth {
                queue.wait_until_idle()?;
            }
            let timings = (held
                .draw(|target| draw_allowing_backpressure(backend, queue, target, plan))??)
            .timings?;
            let _first_frame_with_this_id = label_of_frame.insert(timings.drawn, *label);
            for finished in &timings.finished {
                assert_ne!(finished.frame, timings.drawn);
                arrived.push(labels_of(finished));
            }
        }
        backend.retire_surface(held.key());
        let drawn_under_their_frames: Vec<_> = (arrived.iter())
            .map(|(frame, _)| (*frame, Vec::from_iter(label_of_frame.get(frame).copied())))
            .collect();
        assert_ne!(arrived, Vec::new());
        assert_eq!(arrived, drawn_under_their_frames);
        Ok(())
    })
}
