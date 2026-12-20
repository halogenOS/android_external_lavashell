// SPDX-License-Identifier: GPL-3.0-only
use super::buffer::host_buffer;
use super::host_readback::{HostReadback, read_buffer};
use super::*;
use lavashell_enum_values::FlagSet;
use std::num::{NonZeroU32, NonZeroU64};

const TRANSFER: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::TRANSFER_SRC.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

pub(super) fn image(
    device: &Arc<Device>,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
) -> Result<Arc<Image>, TestError> {
    let extent = vk::Extent2D {
        width: 4,
        height: 4,
    };
    let description = ImageDescription {
        format,
        extent,
        usage,
    };
    Ok(Image::new(device, &description)?)
}

pub(super) fn whole() -> Result<CopyRegion, TestError> {
    Ok(CopyRegion::at_origin(extent(4, 4)?))
}

pub(super) fn extent(width: u32, height: u32) -> Result<CopyExtent, TestError> {
    let width = NonZeroU32::try_from(width).map_err(TestError::Extent)?;
    let height = NonZeroU32::try_from(height).map_err(TestError::Extent)?;
    Ok(CopyExtent { width, height })
}

pub(super) const RED: [u8; 4] = [255, 0, 0, 255];
pub(super) const GREEN: [u8; 4] = [0, 255, 0, 255];

pub(super) fn unorm(color: [u8; 4]) -> [f32; 4] {
    color.map(|channel| f32::from(channel) / 255.0)
}

pub(super) fn clear_value(color: [u8; 4]) -> vk::ClearColorValue {
    vk::ClearColorValue {
        float32: unorm(color),
    }
}

pub(super) fn read_back(
    queue: &mut DeviceQueue,
    mut recording: Recording,
    image: &Arc<Image>,
) -> Result<Vec<u8>, TestError> {
    let readback = HostReadback::new(recording.device(), 64)?;
    readback.record_image(&mut recording, image, whole()?)?;
    let submitted = recording.finish()?.submit(queue)?;
    let _commands: Commands = queue.wait_for(submitted)?;
    readback.read()
}

#[test]
fn a_readback_returns_the_color_of_the_last_clear_in_the_same_layout() -> Result<(), TestError> {
    let mut device = device()?;
    let image = image(&device, vk::Format::R8G8B8A8_UNORM, TRANSFER)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    recording.clear(&image, clear_value(RED))?;
    recording.clear(&image, clear_value(GREEN))?;
    assert_eq!(
        read_back(device.queue(), recording, &image)?,
        GREEN.repeat(16)
    );
    Ok(())
}

#[test]
fn an_image_without_the_transfer_destination_usage_is_not_cleared() -> Result<(), TestError> {
    let device = device()?;
    let usage = vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::COLOR_ATTACHMENT;
    let image = image(&device, vk::Format::R8G8B8A8_UNORM, usage)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    assert!(matches!(
        recording.clear(&image, clear_value(GREEN)),
        Err(Error::ImageUsage { required, .. }) if required == vk::ImageUsageFlags::TRANSFER_DST
    ));
    Ok(())
}

pub(super) fn region(x: u32, y: u32, width: u32, height: u32) -> Result<CopyRegion, TestError> {
    Ok(CopyRegion {
        x,
        y,
        extent: extent(width, height)?,
    })
}

#[test]
fn rows_written_into_an_image_from_a_buffer_read_back_into_a_buffer_unchanged()
-> Result<(), TestError> {
    let mut device = device()?;
    let image = image(&device, vk::Format::R8G8B8A8_UNORM, TRANSFER)?;
    let rows = region(0, 1, 4, 2)?;
    let uploaded = (0..32).collect::<Vec<u8>>();
    let uses = BufferUses::new([BufferUse::TransferSource]);
    let upload = host_buffer(&device, 32, uses, BufferMemoryKind::HostUpload)?;
    upload.write(device.queue(), 0, &uploaded)?;
    let readback = HostReadback::new(&device, 32)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    recording.copy_buffer_to_image(&upload, &image, rows)?;
    readback.record_image(&mut recording, &image, rows)?;
    let submitted = recording.finish()?.submit(device.queue())?;
    let _commands: Commands = device.queue().wait_for(submitted)?;
    assert_eq!(readback.read()?, uploaded);
    Ok(())
}

#[test]
fn one_channel_rows_from_two_offsets_of_one_buffer_land_where_each_copy_names()
-> Result<(), TestError> {
    let mut device = device()?;
    let image = image(&device, vk::Format::R8_UNORM, TRANSFER)?;
    let uploaded = (1..=12).collect::<Vec<u8>>();
    let uses = BufferUses::new([BufferUse::TransferSource]);
    let upload = host_buffer(&device, 12, uses, BufferMemoryKind::HostUpload)?;
    upload.write(device.queue(), 0, &uploaded)?;
    let readback = HostReadback::new(&device, 16)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    recording.clear(&image, vk::ClearColorValue::default())?;
    recording.copy_buffer_range_to_image(&upload, 0, &image, region(0, 0, 4, 1)?)?;
    recording.copy_buffer_range_to_image(&upload, 4, &image, region(1, 2, 2, 2)?)?;
    readback.record_image(&mut recording, &image, whole()?)?;
    let submitted = recording.finish()?.submit(device.queue())?;
    let _commands: Commands = device.queue().wait_for(submitted)?;
    let expected = [[1, 2, 3, 4], [0; 4], [0, 5, 6, 0], [0, 7, 8, 0]].concat();
    assert_eq!(readback.read()?, expected);
    Ok(())
}

#[test]
fn a_copy_fails_from_a_buffer_offset_past_the_room_for_its_texels() -> Result<(), TestError> {
    let device = device()?;
    let image = image(&device, vk::Format::R8_UNORM, TRANSFER)?;
    let uses = BufferUses::new([BufferUse::TransferSource]);
    let upload = host_buffer(&device, 16, uses, BufferMemoryKind::HostUpload)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    let copied = recording.copy_buffer_range_to_image(&upload, 4, &image, whole()?);
    assert!(matches!(
        copied,
        Err(Error::Copy(CopyError::BufferSize {
            buffer_offset: 4,
            ..
        }))
    ));
    Ok(())
}

#[test]
fn a_one_channel_copy_fails_from_a_buffer_offset_that_starts_a_texel_off_a_multiple_of_four()
-> Result<(), TestError> {
    let device = device()?;
    let image = image(&device, vk::Format::R8_UNORM, TRANSFER)?;
    let uses = BufferUses::new([BufferUse::TransferSource]);
    let upload = host_buffer(&device, 64, uses, BufferMemoryKind::HostUpload)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    for buffer_offset in [1, 2, 3, 5, 7] {
        let copied = recording.copy_buffer_range_to_image(&upload, buffer_offset, &image, whole()?);
        assert!(
            matches!(
                copied,
                Err(Error::Copy(CopyError::MisalignedBufferOffset {
                    buffer_offset: refused,
                    alignment,
                })) if refused == buffer_offset && alignment.get() == 4
            ),
            "{buffer_offset}: {copied:?}"
        );
    }
    recording.copy_buffer_range_to_image(&upload, 8, &image, whole()?)?;
    Ok(())
}

#[test]
fn a_copy_fails_from_a_buffer_offset_inside_a_texel() -> Result<(), TestError> {
    let device = device()?;
    let image = image(&device, vk::Format::R8G8B8A8_UNORM, TRANSFER)?;
    let uses = BufferUses::new([BufferUse::TransferSource]);
    let upload = host_buffer(&device, 128, uses, BufferMemoryKind::HostUpload)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    let copied = recording.copy_buffer_range_to_image(&upload, 2, &image, whole()?);
    assert!(matches!(
        copied,
        Err(Error::Copy(CopyError::MisalignedBufferOffset {
            buffer_offset: 2,
            alignment,
        })) if alignment.get() == 4
    ));
    Ok(())
}

fn transfer_buffer(device: &Arc<Device>) -> Result<Arc<Buffer>, TestError> {
    let uses = BufferUses::new([BufferUse::TransferSource, BufferUse::TransferDestination]);
    host_buffer(device, 16, uses, BufferMemoryKind::HostUpload)
}

fn range_copy(
    source_offset: u64,
    destination_offset: u64,
    size: u64,
) -> Result<BufferRangeCopy, TestError> {
    Ok(BufferRangeCopy {
        source_offset,
        destination_offset,
        size: NonZeroU64::try_from(size).map_err(TestError::BufferSize)?,
    })
}

#[test]
fn a_buffer_copy_moves_each_range_to_its_destination_offset() -> Result<(), TestError> {
    let mut device = device()?;
    let (source, destination) = (transfer_buffer(&device)?, transfer_buffer(&device)?);
    let (device_ref, queue) = device.device_and_queue();
    source.write(queue, 0, &(1..=16).collect::<Vec<u8>>())?;
    destination.write(queue, 0, &[0; 16])?;
    let mut recording = Commands::new(device_ref)?.record()?;
    recording.copy_buffer(
        &source,
        &destination,
        &[range_copy(0, 12, 4)?, range_copy(8, 2, 3)?],
    )?;
    let submitted = recording.finish()?.submit(queue)?;
    let _commands: Commands = queue.wait_for(submitted)?;
    assert_eq!(
        read_buffer(device_ref, queue, &destination, 16)?,
        [0, 0, 9, 10, 11, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]
    );
    Ok(())
}

#[test]
fn a_buffer_copy_reads_what_an_earlier_copy_wrote_into_its_source() -> Result<(), TestError> {
    let mut device = device()?;
    let (first, second, third) = (
        transfer_buffer(&device)?,
        transfer_buffer(&device)?,
        transfer_buffer(&device)?,
    );
    let (device_ref, queue) = device.device_and_queue();
    first.write(queue, 0, &(1..=16).collect::<Vec<u8>>())?;
    second.write(queue, 0, &[0; 16])?;
    third.write(queue, 0, &[0; 16])?;
    let mut recording = Commands::new(device_ref)?.record()?;
    recording.copy_buffer(&first, &second, &[range_copy(0, 0, 16)?])?;
    recording.copy_buffer(&second, &third, &[range_copy(4, 0, 4)?])?;
    let submitted = recording.finish()?.submit(queue)?;
    let _commands: Commands = queue.wait_for(submitted)?;
    assert_eq!(read_buffer(device_ref, queue, &third, 4)?, [5, 6, 7, 8]);
    Ok(())
}

#[test]
fn bytes_copied_through_a_gpu_only_buffer_read_back_unchanged() -> Result<(), TestError> {
    let mut device = device()?;
    let (upload, readback) = (transfer_buffer(&device)?, transfer_buffer(&device)?);
    let uses = BufferUses::new([BufferUse::TransferSource, BufferUse::TransferDestination]);
    let resident = host_buffer(&device, 16, uses, BufferMemoryKind::GpuOnly)?;
    let bytes = (1..=16).collect::<Vec<u8>>();
    let (device_ref, queue) = device.device_and_queue();
    upload.write(queue, 0, &bytes)?;
    readback.write(queue, 0, &[0; 16])?;
    let mut recording = Commands::new(device_ref)?.record()?;
    recording.copy_buffer(&upload, &resident, &[range_copy(0, 0, 16)?])?;
    recording.copy_buffer(&resident, &readback, &[range_copy(0, 0, 16)?])?;
    let submitted = recording.finish()?.submit(queue)?;
    let _commands: Commands = queue.wait_for(submitted)?;
    assert_eq!(read_buffer(device_ref, queue, &readback, 16)?, bytes);
    Ok(())
}

#[test]
fn a_buffer_copy_fails_within_one_buffer_and_outside_a_buffer() -> Result<(), TestError> {
    let device = device()?;
    let (source, destination) = (transfer_buffer(&device)?, transfer_buffer(&device)?);
    let mut recording = Commands::new(&device)?.record()?;
    let within = recording.copy_buffer(&source, &source, &[range_copy(0, 8, 4)?]);
    assert!(matches!(within, Err(Error::Copy(CopyError::WithinBuffer))));
    let outside = recording.copy_buffer(&source, &destination, &[range_copy(0, 14, 4)?]);
    assert!(matches!(
        outside,
        Err(Error::Copy(CopyError::OutsideBuffer { offset: 14, size, buffer }))
            if size.get() == 4 && buffer.get() == 16
    ));
    Ok(())
}
