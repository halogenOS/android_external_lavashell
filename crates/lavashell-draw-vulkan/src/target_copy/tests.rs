// SPDX-License-Identifier: GPL-3.0-only
use super::CopyPass;
use crate::FastHashMap;
use crate::blank_texture::BlankTexture;
use crate::error::VulkanDrawError;
use crate::frame_texture_sets::{FrameTextureSets, ReservedTextureSets, WrittenTextureSets};
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat, WORKING_FORMAT};
use crate::recorder::DrawTarget;
use crate::recorder::rect_of;
use crate::resources::{GrowingBuffer, SetPool};
use crate::surface_state::{ResidentTarget, TargetImage};
use crate::test_device::DeviceTestFailure;
use ash::vk;
use lavashell_draw::{PixelExtent, PixelRange, ProgramLayer, WorkingPixel};
use lavashell_draw_gpu::CopyOutside;
use lavashell_test_draw_reference::to_f16_bits;
use lavashell_test_vulkan::{checkout_test_device, open_test_device_reporting_render_area_tiles};
use lavashell_test_vulkan_readback::{
    ImageContents, ReadableHeldImage, ReadableImageRequest, Reader,
};
use lavashell_vulkan::{
    Commands, CopyExtent, CopyRegion, Device, DeviceQueue, Features, HeldImage, PipelineCache,
    Recording, Sampler,
};
use std::num::NonZeroU32;
use std::sync::Arc;

const WIDTH: u32 = 96;
const HEIGHT: u32 = 64;

#[derive(Clone, Copy)]
enum Filled {
    Source,
    Destination,
}

impl Filled {
    const fn mark(self) -> f64 {
        match self {
            Self::Source => 0.25,
            Self::Destination => 0.75,
        }
    }
}

fn copied() -> PixelRange {
    PixelRange {
        columns: 13..58,
        rows: 9..41,
    }
}

fn whole() -> Result<PixelRange, DeviceTestFailure> {
    Ok(PixelExtent::new(WIDTH, HEIGHT)?.pixel_range())
}

fn whole_region() -> Result<CopyRegion, DeviceTestFailure> {
    Ok(CopyRegion {
        x: 0,
        y: 0,
        extent: CopyExtent {
            width: NonZeroU32::try_from(WIDTH)?,
            height: NonZeroU32::try_from(HEIGHT)?,
        },
    })
}

fn texel(filled: Filled, (x, y): (u32, u32)) -> Result<[u16; 4], DeviceTestFailure> {
    let at = |coordinate: u32| f64::from(coordinate) / 16.0;
    Ok(to_f16_bits(WorkingPixel::new([
        at(x),
        at(y),
        filled.mark(),
        1.0,
    ])?)?)
}

fn texels(filled: Filled) -> Result<Vec<[u16; 4]>, DeviceTestFailure> {
    whole()?.pixels().map(|at| texel(filled, at)).collect()
}

fn expected(copied: &PixelRange) -> Result<Vec<[u16; 4]>, DeviceTestFailure> {
    let inside = |(x, y): (u32, u32)| copied.columns.contains(&x) && copied.rows.contains(&y);
    (whole()?.pixels())
        .map(|at| {
            let filled = if inside(at) {
                Filled::Source
            } else {
                Filled::Destination
            };
            texel(filled, at)
        })
        .collect()
}

fn copy_pipelines(device: &Arc<Device>) -> Result<Pipelines, DeviceTestFailure> {
    let mut pipelines =
        Pipelines::new(PipelineCache::new(device, None)?, &ProgramLayer::default())?;
    pipelines.prepare([PipelineKey::Copy(TargetFormat::Rgba16F)])?;
    Ok(pipelines)
}

struct CopyPools {
    textures: SetPool,
    single_image: SetPool,
    written: WrittenTextureSets,
    blank: BlankTexture,
    linear_sampler: Arc<Sampler>,
}

impl CopyPools {
    fn new(pipelines: &Pipelines) -> Result<Self, DeviceTestFailure> {
        let sets = &pipelines.shapes().sets;
        Ok(Self {
            textures: SetPool::new(Arc::clone(&sets.textures)),
            single_image: SetPool::new(Arc::clone(&sets.single_image)),
            written: WrittenTextureSets::default(),
            blank: BlankTexture::new(pipelines.device())?,
            linear_sampler: Arc::clone(&pipelines.shapes().linear_sampler),
        })
    }

    fn one_copy_source_set(&mut self) -> Result<FrameTextureSets<'_>, DeviceTestFailure> {
        let reserved = ReservedTextureSets {
            textures: self.textures.reserve(0)?,
            single_image: self.single_image.reserve(1)?,
            external: FastHashMap::default(),
        };
        Ok(FrameTextureSets::new(
            Arc::clone(self.blank.view()),
            Arc::clone(&self.linear_sampler),
            reserved,
            &mut self.written,
        ))
    }
}

const READABLE_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

const RESTING: vk::ImageLayout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;

fn target(
    device: &Arc<Device>,
    pipelines: &Pipelines,
    width: u32,
    height: u32,
) -> Result<ResidentTarget, DeviceTestFailure> {
    let extent = vk::Extent2D { width, height };
    Ok(ResidentTarget::new(
        device,
        &pipelines.shapes().working,
        WORKING_FORMAT,
        extent,
    )?)
}

struct HeldTarget {
    held: HeldImage,
    target: TargetImage,
}

fn held_target(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    reader: &mut Reader,
    recording: &mut Recording,
    pipelines: &Pipelines,
) -> Result<(ReadableHeldImage, HeldTarget), DeviceTestFailure> {
    let request = ReadableImageRequest {
        format: WORKING_FORMAT,
        extent: vk::Extent2D {
            width: WIDTH,
            height: HEIGHT,
        },
        usage: READABLE_USAGE,
        contents: ImageContents::Discarded,
    };
    let (readable, held) = reader.held_image(device, queue, recording, &request, RESTING)?;
    let target = TargetImage::of(&pipelines.shapes().working, held.resident().image())?;
    Ok((readable, HeldTarget { held, target }))
}

fn copied_texels(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    copied: &PixelRange,
) -> Result<Vec<[u16; 4]>, DeviceTestFailure> {
    let pipelines = copy_pipelines(device)?;
    let mut reader = Reader::new(device)?;
    let mut recording = Commands::new(device)?.record()?;
    let (_source_never_read, source) =
        held_target(device, queue, &mut reader, &mut recording, &pipelines)?;
    let (mut readable, destination) =
        held_target(device, queue, &mut reader, &mut recording, &pipelines)?;
    for (target, filled) in [
        (&source, Filled::Source),
        (&destination, Filled::Destination),
    ] {
        let (staged, _growth) = GrowingBuffer::staging().upload(
            device,
            queue,
            bytemuck::cast_slice(&texels(filled)?),
        )?;
        recording.copy_buffer_to_image(&staged, &target.held, whole_region()?)?;
    }
    let mut pools = CopyPools::new(&pipelines)?;
    let mut sets = pools.one_copy_source_set()?;
    let mut copy = CopyPass {
        pipeline: pipelines.pipeline(PipelineKey::Copy(TargetFormat::Rgba16F))?,
        sets: &mut sets,
    };
    copy.record(
        &mut recording,
        DrawTarget::Image(&source.target),
        DrawTarget::Image(&destination.target),
        rect_of(copied)?,
        CopyOutside::Keep,
    )?;
    let returned = (source.held)
        .release(queue, recording)
        .map_err(|(_held, failure)| failure)?;
    let _idle_commands: Commands = returned.finish(queue)?;
    readable.hand_back(queue, destination.held, Commands::new(device)?.record()?)?;
    let read = reader.read_held_image(&readable, queue)?;
    let (read, _partial_texel) = read.as_chunks::<{ size_of::<[u16; 4]>() }>();
    Ok(read.iter().map(|texel| bytemuck::cast(*texel)).collect())
}

fn assert_copy_keeps_the_destination_around_the_rectangle(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
) -> Result<(), DeviceTestFailure> {
    let copied = copied();
    let drawn = copied_texels(device, queue, &copied)?;
    let differing: Vec<(u32, u32)> = (whole()?.pixels())
        .zip(drawn.iter().zip(&expected(&copied)?))
        .filter(|(_, (drawn, expected))| drawn != expected)
        .map(|(at, _)| at)
        .collect();
    assert_eq!(differing, Vec::new());
    queue.wait_until_idle()?;
    Ok(())
}

#[test]
fn a_copy_writes_the_source_inside_its_rectangle_and_keeps_the_destination_around_it()
-> Result<(), DeviceTestFailure> {
    let mut pooled = checkout_test_device(Features::default())?;
    let (device, queue) = pooled.device_and_queue();
    assert_copy_keeps_the_destination_around_the_rectangle(device, queue)
}

#[test]
fn a_copy_over_render_areas_forced_to_32_by_16_tiles_keeps_the_destination_around_its_rectangle()
-> Result<(), DeviceTestFailure> {
    let (device, mut queue, messenger) =
        open_test_device_reporting_render_area_tiles::<32, 16>(Features::default())?;
    assert_copy_keeps_the_destination_around_the_rectangle(&device, &mut queue)?;
    assert_eq!(messenger.errors(), Vec::<String>::new());
    Ok(())
}

#[test]
fn a_copy_from_a_source_smaller_than_its_rectangle_fails_and_leaves_the_recording_submittable()
-> Result<(), DeviceTestFailure> {
    let mut pooled = checkout_test_device(Features::default())?;
    let (device, queue) = pooled.device_and_queue();
    let pipelines = copy_pipelines(device)?;
    let source = target(device, &pipelines, 32, 32)?;
    let destination = target(device, &pipelines, WIDTH, HEIGHT)?;
    let mut pools = CopyPools::new(&pipelines)?;
    let mut sets = pools.one_copy_source_set()?;
    let mut copy = CopyPass {
        pipeline: pipelines.pipeline(PipelineKey::Copy(TargetFormat::Rgba16F))?,
        sets: &mut sets,
    };
    let area = rect_of(&copied())?;
    let mut recording = Commands::new(device)?.record()?;
    recording.track_resident(queue, source.resident())?;
    recording.track_resident(queue, destination.resident())?;
    let copied = copy.record(
        &mut recording,
        DrawTarget::Image(source.target()),
        DrawTarget::Image(destination.target()),
        area,
        CopyOutside::Keep,
    );
    assert!(
        matches!(
            copied,
            Err(VulkanDrawError::CopyOutsideSource {
                area: refused,
                source_extent: vk::Extent2D {
                    width: 32,
                    height: 32
                },
            }) if refused == area
        ),
        "{copied:?}"
    );
    let submitted = recording.finish()?.submit(queue)?;
    let _idle: Commands = queue.wait_for(submitted)?;
    Ok(())
}
