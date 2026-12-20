// SPDX-License-Identifier: GPL-3.0-only
use super::copy::{GREEN, RED, clear_value, image, read_back, whole};
use super::host_readback::HostReadback;
use super::*;
use lavashell_ids::SurfaceKey;

const SRGB: vk::ColorSpaceKHR = vk::ColorSpaceKHR::SRGB_NONLINEAR;

const TRANSFER: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::TRANSFER_SRC.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

fn cleared(device: &Arc<Device>, color: [u8; 4]) -> Result<(Recording, Arc<Image>), TestError> {
    let image = image(device, vk::Format::R8G8B8A8_UNORM, TRANSFER)?;
    let mut recording = Commands::new(device)?.record()?;
    recording.discard(&image, vk::ImageLayout::GENERAL)?;
    recording.clear(&image, clear_value(color))?;
    Ok((recording, image))
}

fn read_back_target(
    queue: &mut DeviceQueue,
    target: &mut RenderTarget,
) -> Result<Vec<u8>, TestError> {
    let device = target.image().device().clone();
    let readback = HostReadback::new(&device, 64)?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.track_render_target(target)?;
    readback.record_image(&mut recording, target.image(), whole()?)?;
    let submitted = (recording.finish()?).submit_with_render_target(queue, target)?;
    let _commands: Commands = queue.wait_for(submitted)?;
    readback.read()
}

#[test]
fn a_render_target_carries_its_pixels_from_one_submission_into_the_next() -> Result<(), TestError> {
    let mut device = device()?;
    let (recording, image) = cleared(&device, RED)?;
    let (_created, mut target) = (recording.finish()?).submit_as_render_target(
        device.queue(),
        &image,
        vk::ImageLayout::GENERAL,
        SRGB,
    )?;
    assert_eq!(
        read_back_target(device.queue(), &mut target)?,
        RED.repeat(16)
    );
    let mut recording = Commands::new(&device)?.record()?;
    recording.track_render_target(&target)?;
    recording.clear(target.image(), clear_value(GREEN))?;
    let _drawn = (recording.finish()?).submit_with_render_target(device.queue(), &mut target)?;
    assert_eq!(
        read_back_target(device.queue(), &mut target)?,
        GREEN.repeat(16)
    );
    Ok(())
}

#[test]
fn a_render_target_is_not_made_from_a_recording_that_leaves_its_image_elsewhere()
-> Result<(), TestError> {
    let mut device = device()?;
    let (mut recording, image) = cleared(&device, RED)?;
    let copied_from = ImageState::new(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);
    recording.transition(&image, copied_from)?;
    let made = (recording.finish()?).submit_as_render_target(
        device.queue(),
        &image,
        vk::ImageLayout::GENERAL,
        SRGB,
    );
    assert!(matches!(
        made,
        Err(Error::RenderTarget(RenderTargetError::NotResting { state, .. })) if state == copied_from
    ));
    Ok(())
}

#[test]
fn a_recording_that_tracked_a_render_target_runs_only_with_that_target() -> Result<(), TestError> {
    let mut device = device()?;
    let (recording, image) = cleared(&device, RED)?;
    let (_created, target) = (recording.finish()?).submit_as_render_target(
        device.queue(),
        &image,
        vk::ImageLayout::GENERAL,
        SRGB,
    )?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.track_render_target(&target)?;
    assert!(matches!(
        recording.finish()?.submit(device.queue()),
        Err(Error::RenderTarget(RenderTargetError::NotSubmitted))
    ));
    let (recording, image) = cleared(&device, GREEN)?;
    let (_created, mut other) = (recording.finish()?).submit_as_render_target(
        device.queue(),
        &image,
        vk::ImageLayout::GENERAL,
        SRGB,
    )?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.track_render_target(&target)?;
    assert!(matches!(
        recording
            .finish()?
            .submit_with_render_target(device.queue(), &mut other),
        Err(Error::RenderTarget(RenderTargetError::NotTracked))
    ));
    Ok(())
}

#[test]
fn a_recording_tracks_a_render_target_once() -> Result<(), TestError> {
    let mut device = device()?;
    let (recording, image) = cleared(&device, RED)?;
    let (_created, target) = (recording.finish()?).submit_as_render_target(
        device.queue(),
        &image,
        vk::ImageLayout::GENERAL,
        SRGB,
    )?;
    let mut recording = Commands::new(&device)?.record()?;
    recording.track_render_target(&target)?;
    assert!(matches!(
        recording.track_render_target(&target),
        Err(Error::RenderTarget(RenderTargetError::SecondTarget))
    ));
    Ok(())
}

#[test]
fn a_held_image_becomes_a_render_target_that_keeps_what_was_drawn_into_it() -> Result<(), TestError>
{
    let mut producer = isolated_device()?;
    let mut consumer = isolated_device()?;
    let description = ImageDescription {
        format: vk::Format::R8G8B8A8_UNORM,
        extent: vk::Extent2D {
            width: 4,
            height: 4,
        },
        usage: TRANSFER,
    };
    let exportable = Image::exportable(&producer, &description)?;
    let mut recording = Commands::new(&producer)?.record()?;
    recording.discard(&exportable, vk::ImageLayout::GENERAL)?;
    let (release, _commands) = exportable
        .release(&mut producer.queue, recording)?
        .finish(&mut producer.queue)?;
    let imported = ImportedImage::new(&consumer, &release)?;
    let mut recording = Commands::new(&consumer)?.record()?;
    let (lender, taken) = super::taken_back();
    let held = recording.acquire(
        &imported,
        super::lent(release, &lender),
        vk::ImageLayout::GENERAL,
    )?;
    recording.clear(&held, clear_value(GREEN))?;
    let (_created, mut target) =
        held.submit_as_render_target(&mut consumer.queue, recording, SRGB)?;
    assert_eq!(
        read_back_target(&mut consumer.queue, &mut target)?,
        GREEN.repeat(16)
    );
    drop(taken);
    Ok(())
}

const TRANSFER_SOURCE: ImageState =
    ImageState::new(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);

fn hosted(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
) -> Result<(Arc<Image>, RenderTarget), TestError> {
    let image = image(device, vk::Format::R8G8B8A8_UNORM, TRANSFER)?;
    let host = HostImage::discarding(&image, TRANSFER_SOURCE, queue.signal_semaphore()?);
    Ok((
        image,
        RenderTarget::hosted(SurfaceKey::unique(), host, SRGB)?,
    ))
}

#[test]
fn a_hosted_render_target_leaves_what_was_drawn_into_it_in_its_exit_state() -> Result<(), TestError>
{
    let mut device = device()?;
    let (device_ref, queue) = device.device_and_queue();
    let (image, mut target) = hosted(device_ref, queue)?;
    let mut recording = Commands::new(device_ref)?.record()?;
    recording.track_render_target(&target)?;
    recording.clear(target.image(), clear_value(GREEN))?;
    let recorded = recording.finish()?;
    assert_eq!(recorded.final_state(&image), Some(TRANSFER_SOURCE));
    let submitted = recorded.submit_with_render_target(queue, &mut target)?;
    let _drawn: Commands = queue.wait_for(submitted)?;
    let mut recording = Commands::new(device_ref)?.record()?;
    // SAFETY: The submission of the hosted target above completed and left the image in its exit state.
    unsafe { recording.assume(&image, TRANSFER_SOURCE) }?;
    assert_eq!(read_back(queue, recording, &image)?, GREEN.repeat(16));
    Ok(())
}

#[test]
fn a_hosted_render_target_takes_one_frame() -> Result<(), TestError> {
    let mut device = device()?;
    let (device_ref, queue) = device.device_and_queue();
    let (_image, mut target) = hosted(device_ref, queue)?;
    let mut recording = Commands::new(device_ref)?.record()?;
    recording.track_render_target(&target)?;
    let submitted = (recording.finish()?).submit_with_render_target(queue, &mut target)?;
    let _drawn: Commands = queue.wait_for(submitted)?;
    let mut recording = Commands::new(device_ref)?.record()?;
    assert!(matches!(
        recording.track_render_target(&target),
        Err(Error::RenderTarget(RenderTargetError::Drawn))
    ));
    Ok(())
}

#[test]
fn a_hosted_render_target_refuses_a_ready_semaphore_of_another_device() -> Result<(), TestError> {
    let (device, mut other) = (isolated_device()?, isolated_device()?);
    let image = image(&device, vk::Format::R8G8B8A8_UNORM, TRANSFER)?;
    let host = HostImage::discarding(&image, TRANSFER_SOURCE, other.queue.signal_semaphore()?);
    assert!(matches!(
        RenderTarget::hosted(SurfaceKey::unique(), host, SRGB),
        Err(Error::ForeignObject)
    ));
    Ok(())
}

#[test]
fn a_host_image_from_a_recording_enters_its_render_target_with_the_pixels_the_recording_left()
-> Result<(), TestError> {
    let mut device = device()?;
    let (recording, image) = cleared(&device, RED)?;
    let (_cleared, host) =
        (recording.finish()?).submit_as_host_image(device.queue(), &image, TRANSFER_SOURCE)?;
    let mut target = RenderTarget::hosted(SurfaceKey::unique(), host, SRGB)?;
    assert!(target.starts_from_its_pixels());
    assert_eq!(
        read_back_target(device.queue(), &mut target)?,
        RED.repeat(16)
    );
    Ok(())
}

#[test]
fn a_discarded_host_image_does_not_start_from_its_pixels() -> Result<(), TestError> {
    let mut device = device()?;
    let (device_ref, queue) = device.device_and_queue();
    let (_image, target) = hosted(device_ref, queue)?;
    assert!(!target.starts_from_its_pixels());
    Ok(())
}

fn submit_discard(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    image: &Arc<Image>,
) -> Result<Commands, Error> {
    let mut recording = Commands::new(device)?.record()?;
    recording.discard(image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL)?;
    let submitted = recording.finish()?.submit(queue)?;
    queue.wait_for(submitted)
}

fn refused_as_render_target_discard(submitted: &Result<Commands, Error>) -> bool {
    matches!(
        submitted,
        Err(Error::RenderTarget(RenderTargetError::ImageDiscarded))
    )
}

#[test]
fn a_recording_that_discards_the_image_of_a_kept_render_target_refuses_to_submit()
-> Result<(), TestError> {
    let mut device = device()?;
    let (recording, image) = cleared(&device, RED)?;
    let (device_ref, queue) = device.device_and_queue();
    let (_created, mut target) = (recording.finish()?).submit_as_render_target(
        queue,
        &image,
        vk::ImageLayout::GENERAL,
        SRGB,
    )?;
    assert!(refused_as_render_target_discard(&submit_discard(
        device_ref, queue, &image
    )));
    assert_eq!(read_back_target(queue, &mut target)?, RED.repeat(16));
    Ok(())
}

#[test]
fn a_recording_that_discarded_an_image_before_it_became_a_render_target_refuses_to_submit()
-> Result<(), TestError> {
    let mut device = device()?;
    let (recording, image) = cleared(&device, RED)?;
    let mut early = Commands::new(&device)?.record()?;
    early.discard(&image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL)?;
    let early = early.finish()?;
    let (_created, mut target) = (recording.finish()?).submit_as_render_target(
        device.queue(),
        &image,
        vk::ImageLayout::GENERAL,
        SRGB,
    )?;
    let early_result = early
        .submit(device.queue())
        .and_then(|submitted| device.queue().wait_for(submitted));
    assert!(refused_as_render_target_discard(&early_result));
    assert_eq!(
        read_back_target(device.queue(), &mut target)?,
        RED.repeat(16)
    );
    Ok(())
}

#[test]
fn a_recording_that_discards_the_image_of_a_host_image_refuses_to_submit() -> Result<(), TestError>
{
    let mut device = device()?;
    let (recording, image) = cleared(&device, RED)?;
    let (device_ref, queue) = device.device_and_queue();
    let (_cleared, host) =
        (recording.finish()?).submit_as_host_image(queue, &image, TRANSFER_SOURCE)?;
    assert!(refused_as_render_target_discard(&submit_discard(
        device_ref, queue, &image
    )));
    let mut target = RenderTarget::hosted(SurfaceKey::unique(), host, SRGB)?;
    assert!(refused_as_render_target_discard(&submit_discard(
        device_ref, queue, &image
    )));
    assert_eq!(read_back_target(queue, &mut target)?, RED.repeat(16));
    Ok(())
}

#[test]
fn an_image_is_discarded_again_once_its_render_target_is_gone() -> Result<(), TestError> {
    let mut device = device()?;
    let (recording, image) = cleared(&device, RED)?;
    let (device_ref, queue) = device.device_and_queue();
    let (created, target) = (recording.finish()?).submit_as_render_target(
        queue,
        &image,
        vk::ImageLayout::GENERAL,
        SRGB,
    )?;
    let _idle_commands: Commands = queue.wait_for(created)?;
    drop(target);
    let _discarded_commands: Commands = submit_discard(device_ref, queue, &image)?;
    Ok(())
}

enum Unconditionally {}

enum WhenDiscardable {}

trait AmbiguousWhenDiscardable<Implementation> {
    fn confirm_not_discardable() {}
}

impl<T> AmbiguousWhenDiscardable<Unconditionally> for T {}

impl<T: DiscardableImage> AmbiguousWhenDiscardable<WhenDiscardable> for T {}

#[test]
fn a_render_target_cannot_be_discarded_out_of_its_resting_layout() {
    <RenderTarget as AmbiguousWhenDiscardable<_>>::confirm_not_discardable();
}
