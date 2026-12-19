// SPDX-License-Identifier: GPL-3.0-only
mod copy;
mod pass;
mod render_target;
mod resident_image;
mod timer_stamps;
mod transition;

#[cfg(test)]
pub(crate) mod unordered_writes;

use crate::buffer::BufferHolds;
use crate::render_target_claim::RenderTargetClaim;
use crate::sync::{Fence, SyncFdSemaphore};
use crate::{
    Buffer, Device, DeviceQueue, DiscardableImage, Error, Image, KeepAlive, RecordableImage,
    Status, Submission, SubmissionId,
};
use ash::vk;
pub use copy::{BufferRangeCopy, CopyError, CopyExtent, CopyRegion};
use lavashell_ids::SurfaceKey;
pub use pass::RenderPassRecording;
use render_target::TrackedRenderTarget;
pub use render_target::{ExternalBindings, QueuedTarget, RenderTarget, RenderTargetError};
pub use resident_image::ResidentImage;
use resident_image::TrackedResident;
pub(crate) use resident_image::{FOREIGN, Settled};
use std::any::Any;
use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use transition::{Access, Tracked};
pub use transition::{ImageState, QueueFamily};

pub struct Commands {
    buffer: vk::CommandBuffer,
    pool: CommandPool,
}

struct CommandPool {
    device: Arc<Device>,
    handle: vk::CommandPool,
}

pub struct Recording {
    commands: Commands,
    images: TrackedImages,
    buffers: Vec<Arc<Buffer>>,
    kept_alive: Vec<KeepAlive>,
    render_target: Option<TrackedRenderTarget>,
    residents: BTreeMap<vk::Image, TrackedResident>,
    timers: Vec<timer_stamps::ResetTimer>,
    discarded: Vec<Arc<Image>>,
}

#[derive(Default)]
struct TrackedImages {
    images: BTreeMap<vk::Image, (Arc<Image>, Tracked)>,
}

pub struct Recorded {
    commands: Commands,
    resources: Box<UsedResources>,
    render_target: Option<SurfaceKey>,
    settles: Vec<Settled>,
    timers: Vec<timer_stamps::ResetTimer>,
    discarded: Vec<Arc<Image>>,
}

#[derive(Default)]
struct UsedResources {
    images: TrackedImages,
    buffers: Vec<Arc<Buffer>>,
    _kept_alive: Vec<KeepAlive>,
}

struct PendingCommands {
    submission: Submission,
    recorded: Recorded,
    holds: BufferHolds,
}

pub struct Submitted {
    pending: Option<PendingCommands>,
}

impl Commands {
    pub fn new(device: &Arc<Device>) -> Result<Self, Error> {
        let info = vk::CommandPoolCreateInfo::default().queue_family_index(device.queue_family());
        // SAFETY: ash 0.38 offers vkCreateCommandPool only as an unsafe function. The device exists as long as its
        // `Arc`, and the queue of the device belongs to the family set in `info`.
        let handle = unsafe { device.ash().create_command_pool(&info, None) }
            .map_err(Error::CreateCommandPool)?;
        let pool = CommandPool {
            device: device.clone(),
            handle,
        };
        let info = vk::CommandBufferAllocateInfo::default()
            .command_pool(handle)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        // SAFETY: ash 0.38 offers vkAllocateCommandBuffers only as an unsafe function. The pool was created on the live
        // device just above, and nothing else uses it yet.
        let buffers = unsafe { device.ash().allocate_command_buffers(&info) }
            .map_err(Error::AllocateCommandBuffer)?;
        let buffer = buffers.first().copied().ok_or(Error::NoCommandBuffer)?;
        Ok(Self { buffer, pool })
    }

    pub fn record(self) -> Result<Recording, Error> {
        let device = &self.pool.device;
        // SAFETY: ash 0.38 offers vkResetCommandPool only as an unsafe function. The pool belongs to the live device,
        // and only `self` uses it. A `Commands` value exists only while no submission of its buffer is pending.
        unsafe {
            device
                .ash()
                .reset_command_pool(self.pool.handle, vk::CommandPoolResetFlags::empty())
        }
        .map_err(Error::ResetCommandPool)?;
        let info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: ash 0.38 offers vkBeginCommandBuffer only as an unsafe function. The buffer was reset with its pool,
        // and only `self` uses that pool.
        unsafe { device.ash().begin_command_buffer(self.buffer, &info) }
            .map_err(Error::BeginCommands)?;
        Ok(Recording {
            commands: self,
            images: TrackedImages::default(),
            buffers: Vec::new(),
            kept_alive: Vec::new(),
            render_target: None,
            residents: BTreeMap::new(),
            timers: Vec::new(),
            discarded: Vec::new(),
        })
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.pool.device
    }
}

impl Drop for CommandPool {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyCommandPool only as an unsafe function. The pool belongs to the live device.
        // A submitted buffer from this pool is inside a `Submitted`, which retires the pool with its submission fence
        // through `DeviceQueue` before the pool drops.
        unsafe { self.device.ash().destroy_command_pool(self.handle, None) };
    }
}

impl Recording {
    pub fn discard(
        &mut self,
        image: &impl DiscardableImage,
        layout: vk::ImageLayout,
    ) -> Result<(), Error> {
        let image = image.recorded_image().image();
        let from = ImageState::new(vk::ImageLayout::UNDEFINED, QueueFamily::Device);
        self.track(image, from)?;
        self.discarded.push(Arc::clone(image));
        self.transition(image, ImageState::new(layout, QueueFamily::Device))
    }

    /// # Safety
    /// When the commands run, `image` must be in `state`, and every earlier write to the image must be available.
    /// When the queue family of the image changes, the previous queue family must have released the image with the
    /// same layouts.
    pub unsafe fn assume(
        &mut self,
        image: &impl RecordableImage,
        state: ImageState,
    ) -> Result<(), Error> {
        self.track(image.recorded_image().image(), state)
    }

    pub fn transition(
        &mut self,
        image: &impl RecordableImage,
        to: ImageState,
    ) -> Result<(), Error> {
        self.access(image.recorded_image().image(), to, Access::Nothing)
    }

    pub fn clear(
        &mut self,
        image: &impl RecordableImage,
        color: vk::ClearColorValue,
    ) -> Result<(), Error> {
        let image = image.recorded_image().image();
        image.require_usage(vk::ImageUsageFlags::TRANSFER_DST)?;
        let to = transition::transfer_destination(self.images.state(image)?.state);
        self.access(image, to, Access::Write)?;
        let device = self.commands.device().ash();
        let buffer = self.commands.buffer;
        let ranges = [Image::subresources()];
        // SAFETY: ash 0.38 offers vkCmdClearColorImage only as an unsafe function. The buffer is recording. The image
        // belongs to the device of the buffer, exists as long as these commands, has the transfer destination usage,
        // and is in a layout that allows a clear.
        unsafe {
            device.cmd_clear_color_image(buffer, image.handle(), to.layout, &color, &ranges);
        }
        Ok(())
    }

    fn access(&mut self, image: &Arc<Image>, to: ImageState, access: Access) -> Result<(), Error> {
        let from = self.images.state(image)?;
        let family = self.commands.device().queue_family();
        let (barriers, accessed) = transition::barriers(from, to, access, family)?;
        let device = self.commands.device().ash();
        let buffer = self.commands.buffer;
        for planned in barriers {
            let barrier = planned
                .barrier
                .image(image.handle())
                .subresource_range(Image::subresources());
            // SAFETY: ash 0.38 offers vkCmdPipelineBarrier only as an unsafe function. The buffer is recording. The
            // image belongs to the device of the buffer and exists as long as these commands. The old states are the
            // states tracked by this recording.
            unsafe {
                device.cmd_pipeline_barrier(
                    buffer,
                    planned.src_stage,
                    planned.dst_stage,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
            };
        }
        self.images.set(image, accessed);
        Ok(())
    }

    pub fn finish(mut self) -> Result<Recorded, Error> {
        let settles = self.rest_residents()?;
        let render_target = self.rest_render_target()?;
        let device = self.commands.device().ash();
        // SAFETY: ash 0.38 offers vkEndCommandBuffer only as an unsafe function. The buffer is recording, and only
        // `self` uses its pool.
        unsafe { device.end_command_buffer(self.commands.buffer) }.map_err(Error::EndCommands)?;
        let resources = UsedResources {
            images: self.images,
            buffers: self.buffers,
            _kept_alive: self.kept_alive,
        };
        Ok(Recorded {
            commands: self.commands,
            resources: Box::new(resources),
            render_target,
            settles,
            timers: self.timers,
            discarded: self.discarded,
        })
    }

    pub(crate) fn buffer(&self) -> vk::CommandBuffer {
        self.commands.buffer
    }

    pub(crate) fn device(&self) -> &Arc<Device> {
        self.commands.device()
    }

    pub(crate) fn track(&mut self, image: &Arc<Image>, state: ImageState) -> Result<(), Error> {
        self.commands.device().require_same_device(image.device())?;
        self.images.set(image, Tracked::settled(state));
        Ok(())
    }
}

impl TrackedImages {
    fn state(&self, image: &Arc<Image>) -> Result<Tracked, Error> {
        (self.images.get(&image.handle()))
            .map(|(_, tracked)| *tracked)
            .ok_or(Error::UnknownImageState)
    }

    fn set(&mut self, image: &Arc<Image>, tracked: Tracked) {
        let _earlier = (self.images).insert(image.handle(), (Arc::clone(image), tracked));
    }
}

impl Recorded {
    pub fn submit(self, queue: &mut DeviceQueue) -> Result<Submitted, Error> {
        if self.render_target.is_some() {
            return Err(RenderTargetError::NotSubmitted.into());
        }
        // SAFETY: The batch does not wait for a semaphore or signal one.
        unsafe { self.submit_batch(queue, &[], &[], &[]) }
    }

    pub fn submit_signaling_sync_fd(
        self,
        queue: &mut DeviceQueue,
    ) -> Result<(Submitted, Option<OwnedFd>), Error> {
        if self.render_target.is_some() {
            return Err(RenderTargetError::NotSubmitted.into());
        }
        let device = Arc::clone(self.commands.device());
        let semaphore = SyncFdSemaphore::new(&device)?;
        let signals = [semaphore.handle()];
        // SAFETY: The batch does not wait for a semaphore. The semaphore it signals was created just above, so it is
        // unsignaled and does not have a pending operation. The submission holds it until it completes.
        let mut submitted = unsafe { self.submit_batch(queue, &[], &[], &signals) }?;
        let Some(pending) = &mut submitted.pending else {
            return Err(Error::NoCommandBuffer);
        };
        pending.submission.set_signaled(semaphore);
        let fence = queue.export_signal(&pending.submission)?;
        Ok((submitted, fence))
    }

    fn discards_a_render_target_image(
        &self,
        queue: &DeviceQueue,
        claimed_by_batch: Option<&RenderTargetClaim>,
    ) -> bool {
        self.discarded.iter().any(|image| {
            let claimed_here = claimed_by_batch.is_some_and(|claim| Arc::ptr_eq(claim, image));
            queue.render_target_claims(image.id()) > usize::from(claimed_here)
        })
    }

    pub(crate) fn final_state(&self, image: &Arc<Image>) -> Option<ImageState> {
        let tracked = self.resources.images.state(image).ok()?;
        Some(tracked.state)
    }

    /// # Safety
    /// Each semaphore in `waits` has a pending signal, and only this batch waits on it. Each semaphore in `signals` is
    /// unsignaled and does not have a pending operation. Every semaphore lives until the returned submission
    /// completes.
    pub(crate) unsafe fn submit_batch(
        self,
        queue: &mut DeviceQueue,
        waits: &[vk::Semaphore],
        stages: &[vk::PipelineStageFlags],
        signals: &[vk::Semaphore],
    ) -> Result<Submitted, Error> {
        // SAFETY: The caller upholds the contract of `submit_batch`, which is the whole contract of
        // `submit_claiming_batch`.
        unsafe { self.submit_claiming_batch(queue, waits, stages, signals, None) }
    }

    /// # Safety
    /// The contract of `submit_batch` holds.
    pub(crate) unsafe fn submit_claiming_batch(
        mut self,
        queue: &mut DeviceQueue,
        waits: &[vk::Semaphore],
        stages: &[vk::PipelineStageFlags],
        signals: &[vk::Semaphore],
        claimed_by_batch: Option<&RenderTargetClaim>,
    ) -> Result<Submitted, Error> {
        let device = Arc::clone(self.commands.device());
        device.require_same_device(queue.device())?;
        queue.apply_updates();
        let settles = std::mem::take(&mut self.settles);
        queue.validate_residents(&settles)?;
        if self.discards_a_render_target_image(queue, claimed_by_batch) {
            return Err(RenderTargetError::ImageDiscarded.into());
        }
        let mut fence = Fence::new(&device)?;
        let buffers = [self.commands.buffer];
        let info = vk::SubmitInfo::default()
            .wait_semaphores(waits)
            .wait_dst_stage_mask(stages)
            .command_buffers(&buffers)
            .signal_semaphores(signals);
        // SAFETY: The fence is new and unsignaled, and the commands were recorded completely on this device. The
        // caller guarantees the states and lifetimes of the semaphores. The returned `Submitted` keeps the pool and
        // all referenced resources alive until `fence` signals through `DeviceQueue` retirement or reclaim.
        unsafe { queue.submit(&info, &mut fence) }?;
        queue.apply_residents(&settles);
        self.resources
            .buffers
            .sort_unstable_by_key(|buffer| Arc::as_ptr(buffer).addr());
        self.resources
            .buffers
            .dedup_by(|left, right| Arc::ptr_eq(left, right));
        let held = self
            .resources
            .buffers
            .iter()
            .map(|buffer| buffer.id().clone())
            .collect();
        let holds = BufferHolds::new(queue, held);
        Ok(Submitted {
            pending: Some(PendingCommands {
                submission: Submission::new(fence),
                recorded: self,
                holds,
            }),
        })
    }
}

impl Submitted {
    #[must_use]
    pub fn id(&self) -> Option<SubmissionId> {
        self.pending
            .as_ref()
            .and_then(|pending| pending.submission.id())
    }

    pub fn status(&self, queue: &mut DeviceQueue) -> Result<Status, Error> {
        match &self.pending {
            Some(pending) => pending.submission.status(queue),
            None => Ok(Status::Complete),
        }
    }

    pub fn poll_status(&self) -> Result<Status, Error> {
        match &self.pending {
            Some(pending) => pending.submission.poll_status(),
            None => Ok(Status::Complete),
        }
    }

    pub fn try_reclaim(&mut self, queue: &mut DeviceQueue) -> Result<Option<Commands>, Error> {
        let Some(pending) = &self.pending else {
            return Ok(None);
        };
        if pending.submission.status(queue)? == Status::Pending {
            return Ok(None);
        }
        let Some(PendingCommands {
            submission,
            recorded,
            mut holds,
        }) = self.pending.take()
        else {
            return Ok(None);
        };
        holds.release_on(queue);
        submission.drop_completed_on(queue);
        Ok(Some(recorded.commands))
    }

    pub(crate) fn wait_reclaim(mut self, queue: &mut DeviceQueue) -> Result<Commands, Error> {
        let Some(pending) = &self.pending else {
            return Err(Error::NoCommandBuffer);
        };
        pending.submission.wait_on(queue)?;
        let Some(PendingCommands {
            submission,
            recorded,
            mut holds,
        }) = self.pending.take()
        else {
            return Err(Error::NoCommandBuffer);
        };
        holds.release_on(queue);
        submission.drop_completed_on(queue);
        Ok(recorded.commands)
    }

    pub(crate) fn hold_semaphore(&mut self, semaphore: Arc<crate::Semaphore>) {
        if let Some(pending) = &mut self.pending {
            pending.submission.push_held(semaphore);
        }
    }

    pub(crate) fn take_retirement(mut self) -> Option<(Fence, Box<dyn Any + Send>)> {
        let PendingCommands {
            submission,
            recorded,
            holds,
        } = self.pending.take()?;
        let (fence, sub_payload) = submission.take_parts()?;
        Some((fence, Box::new((holds, recorded, sub_payload))))
    }
}

impl Drop for Submitted {
    fn drop(&mut self) {
        if let Some(PendingCommands {
            submission,
            recorded,
            holds,
        }) = self.pending.take()
        {
            submission.retire_with(Box::new((holds, recorded)));
        }
    }
}
