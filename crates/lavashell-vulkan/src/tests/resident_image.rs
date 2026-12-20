// SPDX-License-Identifier: GPL-3.0-only
use super::buffer::host_buffer;
use super::copy::whole;
use super::host_readback::HostReadback;
use super::*;
use lavashell_enum_values::FlagSet;

const RESTING: vk::ImageLayout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;

fn resident(device: &Arc<Device>) -> Result<ResidentImage, TestError> {
    let description = ImageDescription {
        format: vk::Format::R8_UNORM,
        extent: vk::Extent2D {
            width: 4,
            height: 4,
        },
        usage: vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST,
    };
    Ok(ResidentImage::new(device, &description, RESTING)?)
}

#[test]
fn a_resident_image_keeps_the_texels_of_one_submission_for_the_next() -> Result<(), TestError> {
    let mut device = device()?;
    let image = resident(&device)?;
    let uploaded = (0..16).collect::<Vec<u8>>();
    let uses = BufferUses::new([BufferUse::TransferSource]);
    let upload = host_buffer(&device, 16, uses, BufferMemoryKind::HostUpload)?;
    upload.write(device.queue(), 0, &uploaded)?;
    let mut writing = Commands::new(&device)?.record()?;
    writing.track_resident(device.queue_ref(), &image)?;
    writing.copy_buffer_to_image(&upload, image.image(), whole()?)?;
    let written = writing.finish()?;
    assert_eq!(
        written.final_state(image.image()),
        Some(ImageState::new(RESTING, QueueFamily::Device))
    );
    let submitted = written.submit(device.queue())?;
    let commands = device.queue().wait_for(submitted)?;
    let readback = HostReadback::new(&device, 16)?;
    let mut reading = commands.record()?;
    reading.track_resident(device.queue_ref(), &image)?;
    reading.track_resident(device.queue_ref(), &image)?;
    readback.record_image(&mut reading, image.image(), whole()?)?;
    let submitted = reading.finish()?.submit(device.queue())?;
    let _commands: Commands = device.queue().wait_for(submitted)?;
    assert_eq!(readback.read()?, uploaded);
    Ok(())
}

fn cleared_resident(
    device: &Arc<Device>,
    usage: vk::ImageUsageFlags,
) -> Result<ResidentImage, Error> {
    let description = ImageDescription {
        format: vk::Format::R8_UNORM,
        extent: vk::Extent2D {
            width: 4,
            height: 4,
        },
        usage,
    };
    let white = vk::ClearColorValue {
        float32: [1.0, 1.0, 1.0, 1.0],
    };
    ResidentImage::cleared(device, &description, RESTING, white)
}

const TRANSFERS: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::TRANSFER_SRC.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

fn read_resident(
    queue: &mut DeviceQueue,
    commands: Commands,
    image: &ResidentImage,
) -> Result<(Commands, Vec<u8>), TestError> {
    let device = Arc::clone(commands.device());
    let readback = HostReadback::new(&device, 16)?;
    let mut reading = commands.record()?;
    reading.track_resident(queue, image)?;
    readback.record_image(&mut reading, image.image(), whole()?)?;
    let submitted = reading.finish()?.submit(queue)?;
    let commands = queue.wait_for(submitted)?;
    Ok((commands, readback.read()?))
}

#[test]
fn a_cleared_resident_image_is_cleared_before_its_first_use_and_never_again()
-> Result<(), TestError> {
    let mut device = device()?;
    let image = cleared_resident(&device, TRANSFERS)?;
    let mut unsubmitted = Commands::new(&device)?.record()?;
    unsubmitted.track_resident(device.queue_ref(), &image)?;
    drop(unsubmitted.finish()?);
    let first_commands = Commands::new(&device)?;
    let (commands, first) = read_resident(device.queue(), first_commands, &image)?;
    assert_eq!(first, [255; 16]);
    let written = (0..16).collect::<Vec<u8>>();
    let uses = BufferUses::new([BufferUse::TransferSource]);
    let upload = host_buffer(&device, 16, uses, BufferMemoryKind::HostUpload)?;
    upload.write(device.queue(), 0, &written)?;
    let mut writing = commands.record()?;
    writing.track_resident(device.queue_ref(), &image)?;
    writing.copy_buffer_to_image(&upload, image.image(), whole()?)?;
    let submitted = writing.finish()?.submit(device.queue())?;
    let commands = device.queue().wait_for(submitted)?;
    let (_commands, kept) = read_resident(device.queue(), commands, &image)?;
    assert_eq!(kept, written);
    Ok(())
}

#[test]
fn a_cleared_resident_image_needs_the_transfer_destination_usage() -> Result<(), TestError> {
    let device = device()?;
    assert!(matches!(
        cleared_resident(&device, vk::ImageUsageFlags::TRANSFER_SRC),
        Err(Error::ImageUsage { required, .. }) if required == vk::ImageUsageFlags::TRANSFER_DST
    ));
    Ok(())
}

const FOREIGN_HANDOVER: [&std::ffi::CStr; 2] = [
    ash::ext::queue_family_foreign::NAME,
    ash::khr::external_semaphore_fd::NAME,
];

fn foreign_handover_device() -> Result<PooledDevice, TestError> {
    static FOREIGN_HANDOVER_POOL: SlotPool<PooledDeviceSlot> = SlotPool::new(POOL_CAPACITY);
    pooled_device(&FOREIGN_HANDOVER_POOL, |physical, queue_family| {
        Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &FOREIGN_HANDOVER,
                features: Features::default(),
            },
        )
    })
}

#[test]
fn an_image_handed_to_the_foreign_queue_family_is_taken_over_by_the_commands_that_next_read_it_and_handed_back()
-> Result<(), TestError> {
    let mut device = foreign_handover_device()?;
    let image = resident(&device)?;
    let resting = ImageState::new(RESTING, QueueFamily::Device);
    let foreign = ImageState::new(vk::ImageLayout::GENERAL, QueueFamily::Foreign);
    let mut handing_over = Commands::new(&device)?.record()?;
    handing_over.hand_back_to_foreign(device.queue_ref(), &image)?;
    let handed_over = handing_over.finish()?;
    assert_eq!(handed_over.final_state(image.image()), Some(foreign));
    let submitted = handed_over.submit(device.queue())?;
    let commands = device.queue().wait_for(submitted)?;
    let mut reading = commands.record()?;
    reading.track_resident(device.queue_ref(), &image)?;
    let read = reading.finish()?;
    assert_eq!(read.final_state(image.image()), Some(resting));
    let mut unsubmitted = Commands::new(&device)?.record()?;
    unsubmitted.track_resident(device.queue_ref(), &image)?;
    unsubmitted.hand_back_to_foreign(device.queue_ref(), &image)?;
    assert_eq!(
        unsubmitted.finish()?.final_state(image.image()),
        Some(foreign)
    );
    let submitted = read.submit(device.queue())?;
    let commands = device.queue().wait_for(submitted)?;
    let mut handing_back = commands.record()?;
    handing_back.hand_back_to_foreign(device.queue_ref(), &image)?;
    let handed_back = handing_back.finish()?;
    assert_eq!(handed_back.final_state(image.image()), Some(foreign));
    let (submitted, _release_fence) = handed_back.submit_signaling_sync_fd(device.queue())?;
    let commands = device.queue().wait_for(submitted)?;
    let mut taking_over_again = commands.record()?;
    taking_over_again.track_resident(device.queue_ref(), &image)?;
    let submitted = taking_over_again.finish()?.submit(device.queue())?;
    let _commands: Commands = device.queue().wait_for(submitted)?;
    Ok(())
}

#[test]
fn a_recording_that_assumed_where_a_resident_image_was_is_refused_after_a_submission_moved_it()
-> Result<(), TestError> {
    let mut device = foreign_handover_device()?;
    let image = resident(&device)?;
    let mut handing_back = Commands::new(&device)?.record()?;
    handing_back.hand_back_to_foreign(device.queue_ref(), &image)?;
    let mut reading = Commands::new(&device)?.record()?;
    reading.track_resident(device.queue_ref(), &image)?;
    let (handed_back, read) = (handing_back.finish()?, reading.finish()?);
    let submitted = handed_back.submit(device.queue())?;
    let _commands: Commands = device.queue().wait_for(submitted)?;
    assert!(matches!(
        read.submit(device.queue()),
        Err(Error::ResidentMoved { assumed, found })
            if assumed.layout == vk::ImageLayout::UNDEFINED && found.family == QueueFamily::Foreign
    ));
    Ok(())
}
