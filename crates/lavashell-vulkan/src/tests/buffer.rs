// SPDX-License-Identifier: GPL-3.0-only
use super::copy::{image, region, whole};
use super::host_readback::read_buffer;
use super::*;
use lavashell_enum_values::FlagSet;
use std::num::NonZeroU64;

pub(super) fn host_buffer(
    device: &Arc<Device>,
    size: u64,
    uses: BufferUses,
    memory: BufferMemoryKind,
) -> Result<Arc<Buffer>, TestError> {
    let size = NonZeroU64::try_from(size).map_err(TestError::BufferSize)?;
    let description = BufferDescription { size, uses, memory };
    Ok(Buffer::new(device, description)?)
}

fn upload_buffer(device: &Arc<Device>, size: u64) -> Result<Arc<Buffer>, TestError> {
    let uses = BufferUses::new([BufferUse::TransferSource]);
    host_buffer(device, size, uses, BufferMemoryKind::HostUpload)
}

#[test]
fn a_host_buffer_holds_what_the_host_writes_into_it() -> Result<(), TestError> {
    let mut device = device()?;
    let buffer = upload_buffer(&device, 16)?;
    let (device_ref, queue) = device.device_and_queue();
    buffer.write(queue, 4, &[1, 2, 3, 4])?;
    let held = read_buffer(device_ref, queue, &buffer, 16)?;
    assert_eq!(held.get(4..8), Some([1, 2, 3, 4].as_slice()));
    Ok(())
}

#[test]
fn a_gpu_only_buffer_refuses_every_host_access() -> Result<(), TestError> {
    let uses = BufferUses::new([BufferUse::TransferSource]);
    let mut device = device()?;
    let buffer = host_buffer(&device, 16, uses, BufferMemoryKind::GpuOnly)?;
    assert!(matches!(
        buffer.write(device.queue(), 0, &[1, 2, 3, 4]),
        Err(BufferError::GpuOnly)
    ));
    Ok(())
}

#[test]
fn a_host_access_fails_outside_the_buffer() -> Result<(), TestError> {
    let mut device = device()?;
    let buffer = upload_buffer(&device, 16)?;
    assert!(matches!(
        buffer.write(device.queue(), 14, &[5, 6, 7, 8]),
        Err(BufferError::Range {
            offset: 14,
            length: 4,
            size: 16
        })
    ));
    assert!(matches!(
        buffer.write(device.queue(), usize::MAX, &[5, 6]),
        Err(BufferError::Range {
            offset: usize::MAX,
            length: 2,
            size: 16
        })
    ));
    Ok(())
}

#[test]
fn a_buffer_fails_without_a_use() -> Result<(), TestError> {
    let device = device()?;
    let created = host_buffer(
        &device,
        16,
        BufferUses::default(),
        BufferMemoryKind::HostUpload,
    );
    assert!(matches!(
        created,
        Err(TestError::Buffer(BufferError::WithoutUse))
    ));
    Ok(())
}

#[test]
fn a_host_access_fails_while_a_pending_submission_uses_the_buffer() -> Result<(), TestError> {
    let mut device = device()?;
    let image = image(
        &device,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::TRANSFER_DST,
    )?;
    let buffer = upload_buffer(&device, 64)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    recording.copy_buffer_to_image(&buffer, &image, whole()?)?;
    let submitted = recording.finish()?.submit(device.queue())?;
    assert!(matches!(
        buffer.write(device.queue(), 0, &[1]),
        Err(BufferError::InUse)
    ));
    let _commands: Commands = device.queue().wait_for(submitted)?;
    buffer.write(device.queue(), 0, &[1])?;
    Ok(())
}

#[test]
fn an_upload_fails_into_an_image_outside_the_color_formats() -> Result<(), TestError> {
    let device = device()?;
    let image = image(
        &device,
        vk::Format::D32_SFLOAT,
        vk::ImageUsageFlags::TRANSFER_DST,
    )?;
    let buffer = upload_buffer(&device, 64)?;
    let mut recording = Commands::new(&device)?.record()?;
    let copied = recording.copy_buffer_to_image(&buffer, &image, whole()?);
    assert!(matches!(
        copied,
        Err(Error::Copy(CopyError::UnreadableFormat(
            ImageFormat::Known(vk::Format::D32_SFLOAT)
        )))
    ));
    Ok(())
}

#[test]
fn an_upload_fails_into_an_image_without_the_transfer_destination_usage() -> Result<(), TestError> {
    let device = device()?;
    let image = image(
        &device,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::TRANSFER_SRC,
    )?;
    let buffer = upload_buffer(&device, 64)?;
    let mut recording = Commands::new(&device)?.record()?;
    let copied = recording.copy_buffer_to_image(&buffer, &image, whole()?);
    assert!(matches!(
        copied,
        Err(Error::ImageUsage {
            required: vk::ImageUsageFlags::TRANSFER_DST,
            usage: vk::ImageUsageFlags::TRANSFER_SRC,
        })
    ));
    Ok(())
}

#[test]
fn an_upload_fails_for_a_region_that_ends_outside_the_image() -> Result<(), TestError> {
    let device = device()?;
    let image = image(
        &device,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::TRANSFER_DST,
    )?;
    let buffer = upload_buffer(&device, 64)?;
    let mut recording = Commands::new(&device)?.record()?;
    let reaching_out = region(3, 0, 2, 4)?;
    let copied = recording.copy_buffer_to_image(&buffer, &image, reaching_out);
    assert!(matches!(
        copied,
        Err(Error::Copy(CopyError::OutsideImage { region, image: vk::Extent2D { width: 4, height: 4 } }))
            if region == reaching_out
    ));
    Ok(())
}

#[test]
fn an_upload_fails_from_a_buffer_without_the_transfer_source_use() -> Result<(), TestError> {
    let device = device()?;
    let image = image(
        &device,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::TRANSFER_DST,
    )?;
    let uses = BufferUses::new([BufferUse::Storage]);
    let buffer = host_buffer(&device, 64, uses, BufferMemoryKind::HostUpload)?;
    let mut recording = Commands::new(&device)?.record()?;
    let copied = recording.copy_buffer_to_image(&buffer, &image, whole()?);
    assert!(matches!(
        copied,
        Err(Error::Buffer(BufferError::Use {
            required: BufferUse::TransferSource,
            uses,
        })) if uses == BufferUses::new([BufferUse::Storage])
    ));
    Ok(())
}

#[test]
fn a_dropped_submission_retires_its_buffer_and_image_once_the_queue_completes()
-> Result<(), TestError> {
    let mut device = device()?;
    let buffer = upload_buffer(&device, 64)?;
    let image = image(
        &device,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::TRANSFER_DST,
    )?;
    let weak_buffer = Arc::downgrade(&buffer);
    let weak_image = Arc::downgrade(&image);
    let mut recording = Commands::new(&device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    recording.copy_buffer_to_image(&buffer, &image, whole()?)?;
    let submitted = recording.finish()?.submit(device.queue())?;
    drop((buffer, image));
    assert!(weak_buffer.upgrade().is_some());
    assert!(weak_image.upgrade().is_some());
    drop(submitted);
    device.queue().wait_until_idle()?;
    assert!(weak_buffer.upgrade().is_none());
    assert!(weak_image.upgrade().is_none());
    Ok(())
}
