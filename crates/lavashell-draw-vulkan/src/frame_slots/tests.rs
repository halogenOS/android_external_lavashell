// SPDX-License-Identifier: GPL-3.0-only
use super::{FrameSlots, SetCounts, SlotAvailability};
use crate::FastHashSet;
use crate::error::{BackendStep, VulkanDrawError};
use crate::pipelines::SetLayouts;
use crate::steps::{DrawRun, ImageTexture, Shading, Step};
use crate::test_device::{
    DeviceTestFailure, open_isolated_test_device_and_queue, open_test_device,
};
use lavashell_draw::{
    AtlasFormat, ExternalImageId, FrameId, ImageHandle, PixelExtent, TimingLabel, WorkingImage,
    WorkingPixel,
};
use lavashell_draw_gpu::{AtlasPage, GeometryRun, ImageKey, ImageLevels, TimedSpan};
use lavashell_draw_shaders::{Brushing, ExternalBrushing, ShaderGroup};
use lavashell_test_draw_gpu::steps::{
    backdrop, blended, composite, copy_of, fades, geometry, reading, reading_its_destination,
    sampling, sight,
};
use lavashell_vulkan::{Commands, ExternalSampling, SpanEdge};
use std::sync::Arc;

mod in_flight_frames;

#[test]
fn every_frame_draws_in_the_least_recently_used_slot_even_when_the_device_finished_every_earlier_frame()
-> Result<(), DeviceTestFailure> {
    const DEPTH: usize = 3;
    let mut pooled = open_test_device()?;
    let (device, queue) = pooled.device_and_queue();
    let sets = SetLayouts::new(device)?;
    let mut slots = FrameSlots::default();
    let mut staged = Vec::new();
    for () in std::iter::repeat_n((), 2 * DEPTH) {
        slots.reclaim_finished(queue)?;
        let SlotAvailability::Ready(commands, mut slot) = slots.take(device, &sets, DEPTH)? else {
            return Err(DeviceTestFailure::Missing("available frame slot"));
        };
        staged.push(slot.stage(device, queue, &[0; 4])?);
        let submitted = commands.record()?.finish()?.submit(queue)?;
        slots.submitted(submitted, slot);
        queue.wait_until_idle()?;
    }
    let (first_round, second_round) = staged.split_at(DEPTH);
    for (index, buffer) in first_round.iter().enumerate() {
        let earlier = &first_round[..index];
        assert!(!earlier.iter().any(|other| Arc::ptr_eq(other, buffer)));
    }
    for (first, second) in first_round.iter().zip(second_round) {
        assert!(Arc::ptr_eq(first, second));
    }
    Ok(())
}

#[test]
fn take_returns_all_busy_without_waiting_when_every_slot_is_in_flight()
-> Result<(), DeviceTestFailure> {
    const DEPTH: usize = 2;
    let mut pooled = open_test_device()?;
    let (device, queue) = pooled.device_and_queue();
    let sets = SetLayouts::new(device)?;
    let mut slots = FrameSlots::default();
    for () in std::iter::repeat_n((), DEPTH) {
        let SlotAvailability::Ready(commands, slot) = slots.take(device, &sets, DEPTH)? else {
            return Err(DeviceTestFailure::Missing("available frame slot"));
        };
        let submitted = commands.record()?.finish()?.submit(queue)?;
        slots.submitted(submitted, slot);
    }
    assert!(!slots.has_available_slot(DEPTH));
    assert!(matches!(
        slots.take(device, &sets, DEPTH)?,
        SlotAvailability::AllBusy
    ));
    queue.wait_until_idle()?;
    slots.reclaim_finished(queue)?;
    assert!(slots.has_available_slot(DEPTH));
    assert!(matches!(
        slots.take(device, &sets, DEPTH)?,
        SlotAvailability::Ready(..)
    ));
    Ok(())
}

#[test]
fn reclaim_finished_removes_a_completed_slot_when_reading_its_timings_fails()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let (device, queue) = pooled.device_and_queue();
    let Ok(clock) = device.timestamp_clock() else {
        return Ok(());
    };
    let sets = SetLayouts::new(device)?;
    let mut slots = FrameSlots::default();
    let label = TimingLabel::numbered(1);
    let spans = [TimedSpan { label, steps: 0..1 }];

    let SlotAvailability::Ready(commands, mut slot) = slots.take(device, &sets, 1)? else {
        return Err(DeviceTestFailure::Missing("available frame slot"));
    };
    assert!(
        slot.time(FrameId::numbered(1), &clock, &spans, false)?
            .is_some()
    );
    let submitted = commands.record()?.finish()?.submit(queue)?;
    slots.submitted(submitted, slot);
    queue.wait_until_idle()?;
    assert!(slots.reclaim_finished(queue).is_err());
    assert!(slots.in_flight.is_empty());

    let SlotAvailability::Ready(commands, mut slot) = slots.take(device, &sets, 1)? else {
        return Err(DeviceTestFailure::Missing("available frame slot"));
    };
    let timer = slot
        .time(FrameId::numbered(2), &clock, &spans, false)?
        .ok_or(DeviceTestFailure::Missing("frame timer"))?;
    let mut recording = commands.record()?;
    recording.reset_timer(&timer.timer)?;
    let submitted = recording.finish()?.submit(queue)?;
    slots.submitted(submitted, slot);
    queue.wait_until_idle()?;
    assert!(matches!(
        slots.reclaim_finished(queue),
        Err(VulkanDrawError::UnstampedPass { label: unstamped }) if unstamped == label
    ));
    assert!(slots.in_flight.is_empty());
    slots.reclaim_finished(queue)?;
    let SlotAvailability::Ready(commands, slot) = slots.take(device, &sets, 1)? else {
        return Err(DeviceTestFailure::Missing("available frame slot"));
    };
    assert!(Arc::ptr_eq(commands.device(), device));
    assert_eq!(slot.frame, 2);
    Ok(())
}

fn counts_of(steps: &[Step]) -> SetCounts {
    let mut scratch = FastHashSet::default();
    let counts = SetCounts::of(steps, &mut scratch);
    assert!(scratch.is_empty());
    counts
}

#[test]
fn a_frame_reserves_a_single_image_set_for_every_copy_pass_beside_the_texture_sets_of_its_runs() {
    let steps = [
        copy_of(),
        backdrop(fades([reading(), blended()]), blended()),
        composite(Some(blended()), reading()),
    ];
    let counts = counts_of(&steps);
    let copies = 1 + (2 + 1) + (1 + 1);
    let blended_runs = 1 + 1 + 1;
    let reading_runs = 1 + 1;
    assert_eq!(counts.single_image, copies);
    assert_eq!(counts.textures, blended_runs + reading_runs);
}

fn page(index: usize) -> AtlasPage {
    AtlasPage {
        format: AtlasFormat::R8,
        index,
    }
}

fn uploaded_image() -> Result<ImageTexture, DeviceTestFailure> {
    let extent = PixelExtent::new(1, 1)?;
    let pixels = vec![WorkingPixel::new([0.5, 0.25, 0.75, 1.0])?];
    let handle = ImageHandle::new(Arc::new(WorkingImage::from_pixels(extent, pixels)?))
        .ok_or(DeviceTestFailure::ImageIdsUsedUp)?;
    Ok(ImageTexture::Uploaded(ImageKey {
        id: handle.id(),
        levels: ImageLevels::Base,
    }))
}

fn glyphs_on(index: usize) -> DrawRun {
    sampling(
        Shading::Built(Brushing::Glyph, ShaderGroup::full()),
        Some(page(index)),
        None,
    )
}

fn drawn(runs: impl IntoIterator<Item = DrawRun>) -> Vec<GeometryRun<ExternalSampling>> {
    runs.into_iter().map(GeometryRun::Draw).collect()
}

#[test]
fn glyph_runs_reserve_one_set_for_each_atlas_page_they_sample_across_steps() {
    let steps = [
        geometry(drawn([0, 1, 2, 0, 1, 2, 2, 0].map(glyphs_on))),
        geometry(drawn([1, 0, 3].map(glyphs_on))),
    ];
    assert_eq!(counts_of(&steps).textures, 4);
}

#[test]
fn counting_runs_reuses_no_layer_scratch_without_retaining_entries() {
    let steps = [geometry(drawn([0, 1, 2, 3].map(glyphs_on)))];
    let mut scratch = FastHashSet::default();
    assert_eq!(SetCounts::of(&steps, &mut scratch).textures, 4);
    assert!(scratch.is_empty());
    let retained = scratch.capacity();
    assert!(retained >= 4);
    assert_eq!(SetCounts::of(&steps, &mut scratch).textures, 4);
    assert!(scratch.is_empty());
    assert_eq!(scratch.capacity(), retained);
}

#[test]
fn image_runs_reserve_one_set_for_each_image_and_page_they_sample_together()
-> Result<(), DeviceTestFailure> {
    let [first, second] = [uploaded_image()?, uploaded_image()?];
    let image = |texture: &ImageTexture| {
        sampling(
            Shading::Built(Brushing::Image, ShaderGroup::full()),
            None,
            Some(texture.clone()),
        )
    };
    let glyph_image = |index, texture: &ImageTexture| {
        let shading = Shading::Built(Brushing::GlyphImage, ShaderGroup::full());
        sampling(shading, Some(page(index)), Some(texture.clone()))
    };
    let steps = [geometry(drawn([
        image(&first),
        image(&second),
        image(&first),
        glyph_image(0, &first),
        glyph_image(1, &first),
        glyph_image(0, &first),
        glyph_image(0, &second),
    ]))];
    let images = 2;
    let pages_with_images = 3;
    assert_eq!(counts_of(&steps).textures, images + pages_with_images);
    Ok(())
}

#[test]
fn external_runs_reserve_one_set_for_each_external_image_they_sample() {
    let [first, second] = [ExternalImageId::unique(), ExternalImageId::unique()];
    let sampled = ExternalSampling::Rgba;
    let shading = Shading::External(ExternalBrushing::Image, sampled);
    let external = |image: &ExternalImageId| {
        let texture = ImageTexture::External {
            image: image.clone(),
            sampling: sampled,
        };
        sampling(shading, None, Some(texture))
    };
    let steps = [
        geometry(drawn([external(&first), external(&second)])),
        geometry(drawn([external(&first)])),
    ];
    assert_eq!(counts_of(&steps).external.get(&sampled), Some(&2));
}

#[test]
fn runs_reading_their_destination_share_sets_per_page_and_reserve_a_single_image_set_per_copy() {
    let steps = [geometry(drawn(
        [0, 0, 1, 0].map(|index| reading_its_destination(glyphs_on(index))),
    ))];
    let counts = counts_of(&steps);
    assert_eq!(counts.textures, 2);
    assert_eq!(counts.single_image, 4);
}

#[test]
fn one_atlas_page_sampled_with_and_without_the_destination_reserves_a_set_for_each() {
    let steps = [geometry(drawn([
        glyphs_on(0),
        reading_its_destination(glyphs_on(0)),
        glyphs_on(0),
    ]))];
    assert_eq!(counts_of(&steps).textures, 2);
}

#[test]
fn every_run_over_a_layer_reserves_a_set_of_its_own_even_beside_identical_runs() {
    let program = GeometryRun::Program {
        sight: sight(fades([blended()]), Some(blended())),
        runs: vec![blended(), blended()],
    };
    let steps = [geometry([program])];
    let counts = counts_of(&steps);
    let over_a_layer = 1 + 1 + 2;
    let copied_view_below = 1;
    assert_eq!(counts.textures, over_a_layer);
    assert_eq!(counts.single_image, copied_view_below);
}

#[test]
fn can_accept_frame_propagates_device_loss_from_queue() -> Result<(), DeviceTestFailure> {
    const DEPTH: usize = 1;
    let (device, mut queue) = open_isolated_test_device_and_queue()?;
    let sets = SetLayouts::new(&device)?;
    let mut slots = FrameSlots::default();
    let SlotAvailability::Ready(commands, slot) = slots.take(&device, &sets, DEPTH)? else {
        return Err(DeviceTestFailure::Missing("available frame slot"));
    };
    let submitted = commands.record()?.finish()?.submit(&mut queue)?;
    slots.submitted(submitted, slot);
    queue.observe_error(&lavashell_vulkan::Error::DeviceLost);
    assert!(matches!(
        slots.can_accept_frame(&mut queue, DEPTH),
        Err(VulkanDrawError::Vulkan {
            step: BackendStep::WaitForFrame,
            source,
        }) if source.is_device_lost()
    ));
    Ok(())
}

#[test]
fn reclaiming_a_timed_frame_verifies_frame_completion_only_when_timestamps_measure()
-> Result<(), DeviceTestFailure> {
    let (device, mut queue) = open_isolated_test_device_and_queue()?;
    let clock = device.timestamp_clock()?;
    let sets = SetLayouts::new(&device)?;
    let mut slots = FrameSlots::default();
    let label = TimingLabel::numbered(1);
    let spans = [TimedSpan { label, steps: 0..1 }];

    let SlotAvailability::Ready(commands, mut slot) = slots.take(&device, &sets, 1)? else {
        return Err(DeviceTestFailure::Missing("available frame slot"));
    };
    let timer = slot
        .time(FrameId::numbered(1), &clock, &spans, true)?
        .ok_or(DeviceTestFailure::Missing("frame timer"))?;
    let mut recording = commands.record()?;
    recording.reset_timer(&timer.timer)?;
    recording.stamp_timer(&timer.timer, 0, SpanEdge::Start)?;
    recording.stamp_timer(&timer.timer, 0, SpanEdge::End)?;
    if let Some(whole) = timer.whole_frame_span {
        recording.stamp_timer(&timer.timer, whole, SpanEdge::Start)?;
        recording.stamp_timer(&timer.timer, whole, SpanEdge::End)?;
    }
    let submitted = recording.finish()?.submit(&mut queue)?;
    slots.submitted(submitted, slot);
    queue.wait_until_idle()?;

    let mut reset_only = Commands::new(&device)?.record()?;
    reset_only.reset_timer(&timer.timer)?;
    let reset_submitted = reset_only.finish()?.submit(&mut queue)?;
    queue.wait_until_idle()?;
    drop(queue.wait_for(reset_submitted)?);

    slots.reclaim_finished(&mut queue)?;
    assert_eq!(slots.take_finished_timings(), Vec::new());
    assert_eq!(slots.take_finished_app_frame_gpu(), Vec::new());
    assert!(!queue.has_finished_a_frame());

    let SlotAvailability::Ready(commands, mut slot) = slots.take(&device, &sets, 1)? else {
        return Err(DeviceTestFailure::Missing("available frame slot"));
    };
    let timer = slot
        .time(FrameId::numbered(2), &clock, &spans, true)?
        .ok_or(DeviceTestFailure::Missing("frame timer"))?;
    let mut recording = commands.record()?;
    recording.reset_timer(&timer.timer)?;
    recording.stamp_timer(&timer.timer, 0, SpanEdge::Start)?;
    recording.stamp_timer(&timer.timer, 0, SpanEdge::End)?;
    if let Some(whole) = timer.whole_frame_span {
        recording.stamp_timer(&timer.timer, whole, SpanEdge::Start)?;
        recording.stamp_timer(&timer.timer, whole, SpanEdge::End)?;
    }
    let submitted = recording.finish()?.submit(&mut queue)?;
    slots.submitted(submitted, slot);
    queue.wait_until_idle()?;
    assert!(!queue.has_finished_a_frame());
    slots.reclaim_finished(&mut queue)?;
    assert_eq!(slots.take_finished_timings().len(), 1);
    assert_eq!(slots.take_finished_app_frame_gpu().len(), 1);
    assert!(queue.has_finished_a_frame());
    Ok(())
}
