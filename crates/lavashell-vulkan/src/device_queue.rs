// SPDX-License-Identifier: GPL-3.0-only
mod fence_waiter;
mod held_buffers;
pub(crate) mod retirement;

pub use fence_waiter::{GpuProgress, SubmissionId};

use crate::commands::Settled;
use crate::fd::exported_fd;
use crate::sync::{Fence, SyncFdSemaphore};
use crate::{
    Commands, Device, Error, GpuTimer, ImageState, ResidentImage, Semaphore, SpanTime, Status,
    Submission, Submitted, SyncFdSignal,
};
use ash::vk;
use fence_waiter::{FenceWaiter, WaiterEvent, WatchedFence};
use held_buffers::HeldBuffers;
use lavashell_actor::{DrainReceiver, Outlet};
use lavashell_ids::UniqueId;
use retirement::{
    Cleanup, CloseOutcome, QueueUpdate, RetirementReceiver, RetirementWork, Retiring,
    UpdateReceiver, wait_fences,
};
use std::any::Any;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Instant;

struct PendingSemaphore {
    semaphore: Arc<Semaphore>,
    on_complete: Option<Cleanup>,
    payload: Box<dyn Any + Send>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchedStatus {
    Pending,
    Completed(Instant),
    Failed,
}

enum WatchedOutcome {
    Completed(Instant),
    Failed,
}

enum EntryFenceState {
    Complete,
    Pending,
    WaitFailed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameCompletion {
    None,
    FirstFrameSignaled(SubmissionId),
    Verified,
}

pub struct DeviceQueue {
    device: Arc<Device>,
    raw: vk::Queue,
    lost: bool,
    retired: bool,
    retirements_rx: Option<RetirementReceiver>,
    updates_rx: Option<UpdateReceiver>,
    waiter: Option<FenceWaiter>,
    waiter_events: Option<DrainReceiver<WaiterEvent, ()>>,
    next_submission_id: u64,
    active_watched: HashSet<SubmissionId>,
    frame_submissions: HashSet<SubmissionId>,
    watched_outcomes: HashMap<SubmissionId, WatchedOutcome>,
    frame_completion: FrameCompletion,
    pending: VecDeque<Retiring>,
    unsubmitted_semaphores: VecDeque<PendingSemaphore>,
    until_idle: Vec<Box<dyn Any + Send>>,
    rejected_present_fences: Vec<Fence>,
    held_buffers: HeldBuffers,
    residents: HashMap<UniqueId, ImageState>,
    claims: HashMap<UniqueId, usize>,
    retired_swapchains: HashSet<UniqueId>,
}

impl DeviceQueue {
    pub(crate) fn new(
        device: Arc<Device>,
        raw: vk::Queue,
        retirements_rx: RetirementReceiver,
        updates_rx: UpdateReceiver,
        progress: Option<Outlet<GpuProgress>>,
    ) -> Self {
        let (waiter, waiter_events) = FenceWaiter::spawn(Arc::clone(&device), progress);
        Self {
            device,
            raw,
            lost: false,
            retired: false,
            retirements_rx: Some(retirements_rx),
            updates_rx: Some(updates_rx),
            waiter: Some(waiter),
            waiter_events: Some(waiter_events),
            next_submission_id: 1,
            active_watched: HashSet::new(),
            frame_submissions: HashSet::new(),
            watched_outcomes: HashMap::new(),
            frame_completion: FrameCompletion::None,
            pending: VecDeque::new(),
            unsubmitted_semaphores: VecDeque::new(),
            until_idle: Vec::new(),
            rejected_present_fences: Vec::new(),
            held_buffers: HeldBuffers::new(),
            residents: HashMap::new(),
            claims: HashMap::new(),
            retired_swapchains: HashSet::new(),
        }
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    #[must_use]
    pub const fn is_lost(&self) -> bool {
        self.lost
    }

    #[must_use]
    pub const fn has_finished_a_frame(&self) -> bool {
        matches!(self.frame_completion, FrameCompletion::Verified)
    }

    fn note_frame_submission_completed(&mut self, id: SubmissionId) {
        if self.lost {
            return;
        }
        match self.frame_completion {
            FrameCompletion::None => {
                self.frame_completion = FrameCompletion::FirstFrameSignaled(id);
            }
            FrameCompletion::FirstFrameSignaled(first_id) if id != first_id => {
                self.frame_completion = FrameCompletion::Verified;
            }
            FrameCompletion::FirstFrameSignaled(_) | FrameCompletion::Verified => {}
        }
    }

    pub(crate) const fn note_verified_frame_completion(&mut self) {
        if !self.lost {
            self.frame_completion = FrameCompletion::Verified;
        }
    }

    pub(crate) fn track_frame_submission(&mut self, submission: &Submission) {
        self.poll_waiter_events();
        if self.lost {
            return;
        }
        if let Some(id) = submission.id() {
            if matches!(
                self.watched_outcomes.get(&id),
                Some(WatchedOutcome::Completed(_))
            ) {
                self.note_frame_submission_completed(id);
            } else {
                self.frame_submissions.extend([id]);
            }
        }
    }

    pub fn require_live(&mut self) -> Result<(), Error> {
        self.poll_retired();
        if self.lost {
            Err(Error::DeviceLost)
        } else {
            Ok(())
        }
    }

    pub(crate) const fn mark_lost(&mut self) {
        self.lost = true;
    }

    pub(crate) fn poll_waiter_events(&mut self) {
        let Some(receiver) = &self.waiter_events else {
            return;
        };
        let mut arrived = Vec::new();
        receiver.drain(&mut arrived);
        if arrived
            .iter()
            .any(|event| matches!(event, WaiterEvent::Lost))
        {
            self.lost = true;
        }
        for event in arrived {
            match event {
                WaiterEvent::Completed { id, signaled_at } => {
                    if !self.lost && self.frame_submissions.remove(&id) {
                        self.note_frame_submission_completed(id);
                    }
                    if self.active_watched.contains(&id) {
                        self.watched_outcomes
                            .extend([(id, WatchedOutcome::Completed(signaled_at))]);
                    }
                }
                WaiterEvent::WaitFailed { id } => {
                    if self.active_watched.contains(&id) {
                        self.watched_outcomes.extend([(id, WatchedOutcome::Failed)]);
                    }
                }
                WaiterEvent::Lost => {}
            }
        }
    }

    pub fn watched_status(&mut self, id: SubmissionId) -> WatchedStatus {
        self.poll_waiter_events();
        match self.watched_outcomes.get(&id) {
            Some(WatchedOutcome::Completed(signaled_at)) => WatchedStatus::Completed(*signaled_at),
            Some(WatchedOutcome::Failed) => WatchedStatus::Failed,
            None => WatchedStatus::Pending,
        }
    }

    pub(crate) fn forget_submission(&mut self, id: SubmissionId) {
        self.active_watched.retain(|watched| *watched != id);
        self.frame_submissions.retain(|watched| *watched != id);
        match self.watched_outcomes.remove(&id) {
            Some(WatchedOutcome::Completed(..) | WatchedOutcome::Failed) | None => {}
        }
    }

    fn forget_fences(&mut self, fences: &[Fence]) {
        for fence in fences {
            if let Some(id) = fence.submission_id() {
                self.forget_submission(id);
            }
        }
    }

    const fn next_submission_id(&mut self) -> SubmissionId {
        let id = SubmissionId(self.next_submission_id);
        self.next_submission_id = self.next_submission_id.saturating_add(1);
        id
    }

    fn watch_fence(&mut self, fence: &mut Fence) {
        if self.lost || fence.is_watched() {
            return;
        }
        let id = self.next_submission_id();
        let handed = self
            .waiter
            .as_ref()
            .is_some_and(|waiter| waiter.watch(id, fence.shared()));
        if handed {
            fence.set_submission_id(id);
            self.active_watched.extend([id]);
        }
    }

    pub(crate) fn note_status(&mut self, status: vk::Result) {
        if status == vk::Result::ERROR_DEVICE_LOST {
            self.lost = true;
        }
    }

    pub(crate) fn observe_result<T>(
        &mut self,
        result: ash::prelude::VkResult<T>,
    ) -> ash::prelude::VkResult<T> {
        if let Err(status) = result {
            self.note_status(status);
        }
        result
    }

    pub fn observe_error(&mut self, error: &Error) {
        if error.is_device_lost() {
            self.lost = true;
        }
    }

    pub(crate) fn fence_status(&mut self, fence: &Fence) -> Result<Status, Error> {
        self.poll_waiter_events();
        if self.lost {
            return Err(Error::FenceStatus(vk::Result::ERROR_DEVICE_LOST));
        }
        if let Some(id) = fence.submission_id()
            && matches!(
                self.watched_outcomes.get(&id),
                Some(WatchedOutcome::Completed(_))
            )
        {
            return Ok(Status::Complete);
        }
        let status = fence.status_raw();
        if let Ok(Status::Complete) = status
            && let Some(id) = fence.submission_id()
            && self.frame_submissions.remove(&id)
        {
            self.note_frame_submission_completed(id);
        }
        if let Err(error) = &status {
            self.observe_error(error);
        }
        status
    }

    pub(crate) fn wait_fence(&mut self, fence: &Fence) -> Result<(), Error> {
        self.poll_waiter_events();
        if self.lost {
            return Err(Error::WaitFence(vk::Result::ERROR_DEVICE_LOST));
        }
        if let Some(id) = fence.submission_id()
            && matches!(
                self.watched_outcomes.get(&id),
                Some(WatchedOutcome::Completed(_))
            )
        {
            return Ok(());
        }
        let waited = fence.wait_raw();
        if waited.is_ok()
            && let Some(id) = fence.submission_id()
            && self.frame_submissions.remove(&id)
        {
            self.note_frame_submission_completed(id);
        }
        if let Err(error) = &waited {
            self.observe_error(error);
        }
        waited
    }

    /// # Safety
    /// Every command buffer in `info` finished recording on `self.device` and lives until `fence` signals.
    /// Each semaphore in `info`'s wait list has a pending signal, and only this batch waits on it. Each
    /// semaphore in `info`'s signal list is unsignaled and has no pending operation. Every referenced
    /// resource and semaphore lives until `fence` signals. `fence` is unsignaled and unused.
    pub(crate) unsafe fn submit(
        &mut self,
        info: &vk::SubmitInfo<'_>,
        fence: &mut Fence,
    ) -> Result<(), Error> {
        self.poll_waiter_events();
        // SAFETY: `&mut self` grants exclusive access to `self.raw`, satisfying Vulkan external
        // synchronization on the queue. The caller guarantees the validity and lifetimes of `info`
        // and `fence`. ash 0.38 offers vkQueueSubmit only as an unsafe function.
        let result = unsafe {
            self.device
                .ash()
                .queue_submit(self.raw, std::slice::from_ref(info), fence.handle())
        };
        self.observe_result(result).map_err(Error::Submit)?;
        self.watch_fence(fence);
        Ok(())
    }

    /// # Safety
    /// The caller guarantees all `vkQueuePresentKHR` preconditions on `info` and `functions`,
    /// including swapchain external synchronization and semaphore/fence lifetimes.
    pub(crate) unsafe fn present(
        &mut self,
        functions: &ash::khr::swapchain::Device,
        info: &vk::PresentInfoKHR<'_>,
    ) -> ash::prelude::VkResult<bool> {
        // SAFETY: `&mut self` grants exclusive access to `self.raw`, satisfying Vulkan external
        // synchronization on the queue. The caller guarantees the `PresentInfoKHR` preconditions.
        // ash 0.38 offers vkQueuePresentKHR only as an unsafe function.
        let result = unsafe { functions.queue_present(self.raw, info) };
        self.observe_result(result)
    }

    pub fn signal(&mut self) -> Result<Submission, Error> {
        let mut fence = Fence::new(&self.device)?;
        // SAFETY: The batch has no command buffers, waits on nothing and signals nothing.
        unsafe { self.submit(&vk::SubmitInfo::default(), &mut fence) }?;
        Ok(Submission::new(fence))
    }

    pub fn signal_sync_fd(&mut self) -> Result<SyncFdSignal, Error> {
        let semaphore = SyncFdSemaphore::new(&self.device)?;
        let mut fence = Fence::new(&self.device)?;
        let signals = [semaphore.handle()];
        // SAFETY: The batch has no command buffers and waits on nothing. The semaphore it signals
        // was created just above, so it is unsignaled and has no pending operation. The submission
        // holds the semaphore until its fence signals.
        unsafe {
            self.submit(
                &vk::SubmitInfo::default().signal_semaphores(&signals),
                &mut fence,
            )
        }?;
        let submission = Submission::new(fence).signaling(semaphore);
        let fence = self.export_signal(&submission)?;
        Ok(SyncFdSignal { submission, fence })
    }

    pub(crate) fn export_signal(
        &mut self,
        submission: &Submission,
    ) -> Result<Option<OwnedFd>, Error> {
        let Some(semaphore) = submission.signaled() else {
            return Ok(None);
        };
        let functions = ash::khr::external_semaphore_fd::Device::new(
            self.device.instance().ash(),
            self.device.ash(),
        );
        let info = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(semaphore.handle())
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: ash 0.38 offers vkGetSemaphoreFdKHR only as an unsafe function. The device has the extension enabled,
        // as `SyncFdSemaphore::new` required. The semaphore was created exportable as a sync fd. A sync fd export needs
        // a pending signal operation: a submission holds its signaled semaphore only after a batch that signals it.
        let raw = self
            .observe_result(unsafe { functions.get_semaphore_fd(&info) })
            .map_err(Error::ExportSemaphore)?;
        // SAFETY: `raw` comes from the export above, and a sync fd export hands its descriptor to the caller alone.
        Ok(unsafe { exported_fd(raw) })
    }

    pub fn poll_retired(&mut self) {
        self.poll_waiter_events();
        self.apply_updates();
        self.intake_retirements();
        if self.lost {
            self.discard_all_on_device_loss();
            return;
        }
        if let Err(error) = self.retry_unsubmitted_semaphores() {
            if self.lost {
                self.discard_all_on_device_loss();
                return;
            }
            log::error!(
                "cannot submit a wait for a retired semaphore; deferring until retry: {error}"
            );
        }
        if self.lost {
            self.discard_all_on_device_loss();
            return;
        }
        if let Err(error) = self.promote_until_idle()
            && !self.lost
        {
            log::error!(
                "cannot submit a fence to promote Vulkan resources waiting for queue idle: {error}"
            );
        }
        if self.lost {
            self.discard_all_on_device_loss();
            return;
        }
        self.poll_pending_entries(false);
        if self.lost {
            return;
        }
        self.apply_updates();
        self.poll_rejected_present_fences();
    }

    pub fn poll_shutdown_drain(&mut self) -> bool {
        self.poll_waiter_events();
        self.apply_updates();
        self.intake_retirements();
        if self.lost {
            self.discard_all_on_device_loss();
            return true;
        }
        if let Err(error) = self.retry_unsubmitted_semaphores() {
            if self.lost {
                self.discard_all_on_device_loss();
                return true;
            }
            log::error!(
                "cannot submit a wait for a retired Vulkan semaphore during shutdown; keeping live handles alive: {error}"
            );
            std::mem::forget(std::mem::take(&mut self.unsubmitted_semaphores));
        }
        if self.lost {
            self.discard_all_on_device_loss();
            return true;
        }
        if let Err(error) = self.promote_until_idle() {
            if self.lost {
                self.discard_all_on_device_loss();
                return true;
            }
            log::error!(
                "cannot submit a fence to promote Vulkan resources waiting for queue idle during shutdown; keeping live handles alive: {error}"
            );
            std::mem::forget(std::mem::take(&mut self.until_idle));
        }
        if self.lost {
            self.discard_all_on_device_loss();
            return true;
        }
        self.poll_pending_entries(true);
        if self.lost {
            self.discard_all_on_device_loss();
            return true;
        }
        self.apply_updates();
        self.poll_rejected_present_fences();
        if !self.watch_unwatched_pending() {
            self.leak_unwatched_pending();
        }
        if self.lost {
            self.discard_all_on_device_loss();
            return true;
        }
        !self.has_watched_pending() && self.pending.is_empty()
    }

    fn poll_pending_entries(&mut self, leak_status_errors: bool) {
        let queued = std::mem::take(&mut self.pending);
        let mut remaining = VecDeque::new();
        let mut completed = Vec::new();
        for entry in queued {
            if self.lost {
                self.forget_fences(&entry.fences);
                drop(entry.cleanup);
                drop(entry.payload);
                drop(entry.fences);
                continue;
            }
            match self.entry_fence_state(&entry.fences, leak_status_errors) {
                EntryFenceState::Complete => completed.push(entry),
                EntryFenceState::Pending => remaining.push_back(entry),
                EntryFenceState::WaitFailed => {
                    self.forget_fences(&entry.fences);
                    std::mem::forget(entry);
                }
            }
        }
        self.pending = remaining;
        if self.lost {
            self.discard_all_on_device_loss();
            for entry in completed {
                self.forget_fences(&entry.fences);
                drop(entry.cleanup);
                drop(entry.payload);
                drop(entry.fences);
            }
            return;
        }
        for entry in completed {
            self.forget_fences(&entry.fences);
            if let Some(cleanup) = entry.cleanup {
                cleanup(self);
            }
            drop(entry.payload);
            drop(entry.fences);
        }
    }

    pub fn watch_unwatched_pending(&mut self) -> bool {
        if self.lost {
            return true;
        }
        let fences: Vec<_> = self
            .pending
            .iter()
            .flat_map(|entry| entry.fences.iter())
            .filter(|fence| !fence.is_watched())
            .map(Fence::shared)
            .collect();
        if fences.is_empty() {
            return true;
        }
        let mut unwatched = Vec::with_capacity(fences.len());
        let mut ids = Vec::with_capacity(fences.len());
        for fence in fences {
            let id = self.next_submission_id();
            ids.push(id);
            unwatched.push(WatchedFence { id, fence });
        }
        let handed = self
            .waiter
            .as_ref()
            .is_some_and(|waiter| waiter.drain_fences(unwatched));
        if handed {
            let mut next_id = ids.into_iter();
            for entry in &mut self.pending {
                for fence in &mut entry.fences {
                    if !fence.is_watched()
                        && let Some(id) = next_id.next()
                    {
                        fence.set_submission_id(id);
                        self.active_watched.extend([id]);
                    }
                }
            }
        }
        handed
    }

    fn leak_unwatched_pending(&mut self) {
        let queued = std::mem::take(&mut self.pending);
        for entry in queued {
            if entry.fences.iter().any(|fence| !fence.is_watched()) {
                self.forget_fences(&entry.fences);
                std::mem::forget(entry);
            } else {
                self.pending.push_back(entry);
            }
        }
    }

    pub fn wait_until_idle(&mut self) -> Result<(), Error> {
        self.poll_waiter_events();
        self.apply_updates();
        self.intake_retirements();
        if self.lost {
            self.discard_all_on_device_loss();
            return Err(Error::WaitIdle(vk::Result::ERROR_DEVICE_LOST));
        }
        let semaphore_error = self.retry_unsubmitted_semaphores().err();
        if self.lost {
            self.discard_all_on_device_loss();
            return Err(Error::WaitIdle(vk::Result::ERROR_DEVICE_LOST));
        }
        if let Err(error) = self.queue_wait_idle() {
            if self.lost {
                self.discard_all_on_device_loss();
            }
            return Err(error);
        }
        self.until_idle.clear();
        self.drain_pending_waiting()?;
        self.apply_updates();
        self.poll_rejected_present_fences();
        match semaphore_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn has_watched_pending(&self) -> bool {
        self.active_watched
            .iter()
            .any(|id| !self.watched_outcomes.contains_key(id))
    }

    pub fn begin_waiter_stop(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        if let Some(waiter) = &mut self.waiter {
            waiter.begin_stop(wake);
        } else {
            wake();
        }
    }

    pub fn begin_waiter_stop_lost(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        if let Some(waiter) = &mut self.waiter {
            waiter.begin_stop_lost(wake);
        } else {
            wake();
        }
    }

    pub fn poll_waiter_reaped(&mut self) -> bool {
        let Some(waiter) = &mut self.waiter else {
            return true;
        };
        if waiter.poll_reaped() {
            self.waiter = None;
            true
        } else {
            false
        }
    }

    pub fn retire_device(mut self) {
        self.finish_teardown();
        if let Some(waiter) = self.waiter.take() {
            waiter.stop_and_join();
        }
    }

    pub fn hand_to_waiter(mut self) {
        if self.retired {
            return;
        }
        self.poll_waiter_events();
        if self.lost {
            self.retire_lost();
            return;
        }
        let Some(waiter) = self.waiter.take() else {
            self.finish_teardown();
            return;
        };
        if let Some(events) = self.waiter_events.take() {
            events.close_and_clear(());
        }
        self.active_watched.clear();
        self.frame_submissions.clear();
        self.watched_outcomes.clear();
        waiter.hand_off(self);
    }

    pub fn retire_lost(mut self) {
        self.lost = true;
        if let Some(waiter) = self.waiter.take() {
            waiter.stop_lost_non_blocking();
        }
        self.finish_teardown();
    }

    pub fn wait_for(&mut self, submitted: Submitted) -> Result<Commands, Error> {
        submitted.wait_reclaim(self)
    }

    pub fn wait_for_timed(
        &mut self,
        submitted: Submitted,
        timer: &Arc<GpuTimer>,
    ) -> Result<(Commands, Vec<SpanTime>), Error> {
        submitted.wait_reclaim_timed(self, timer)
    }

    pub fn wait_for_submission(&mut self, submission: &Submission) -> Result<(), Error> {
        submission.wait_on(self)
    }

    pub(crate) fn push_retiring(&mut self, retiring: Retiring) {
        if self.lost {
            self.forget_fences(&retiring.fences);
            drop(retiring.cleanup);
            drop(retiring.payload);
            drop(retiring.fences);
            return;
        }
        self.pending.push_back(retiring);
    }

    fn promote_until_idle(&mut self) -> Result<(), Error> {
        if self.until_idle.is_empty() {
            return Ok(());
        }
        if self.lost {
            self.until_idle.clear();
            return Ok(());
        }
        match self.signal() {
            Ok(signal) => {
                let deferred = std::mem::take(&mut self.until_idle);
                if let Some((fence, signal_payload)) = signal.take_parts() {
                    self.pending.push_back(Retiring::new(
                        vec![fence],
                        None,
                        Box::new((signal_payload, deferred)),
                    ));
                }
                Ok(())
            }
            Err(error) => {
                if self.lost || error.is_device_lost() {
                    self.lost = true;
                    self.until_idle.clear();
                    return Ok(());
                }
                Err(error)
            }
        }
    }

    pub(crate) fn retire_until_idle(&mut self, payload: Box<dyn Any + Send>) {
        if self.lost {
            drop(payload);
        } else {
            self.until_idle.push(payload);
        }
    }

    pub(crate) fn track_rejected_present_fence(&mut self, fence: Fence) {
        if self.lost {
            drop(fence);
        } else {
            self.rejected_present_fences.push(fence);
        }
    }

    pub(crate) fn apply_updates(&mut self) {
        let Some(updates_rx) = &self.updates_rx else {
            return;
        };
        let mut arrived = Vec::new();
        updates_rx.drain(&mut arrived);
        for update in arrived {
            self.apply_update(update);
        }
    }

    fn apply_update(&mut self, update: QueueUpdate) {
        match update {
            QueueUpdate::ReleaseBuffers(buffers) => self.release_buffers(&buffers),
            QueueUpdate::ClaimRenderTarget(image) => {
                *self.claims.entry(image).or_insert(0) += 1;
            }
            QueueUpdate::ReleaseRenderTargetClaim(image) => {
                if let Entry::Occupied(mut entry) = self.claims.entry(image) {
                    if *entry.get() <= 1 {
                        drop(entry.remove_entry());
                    } else {
                        *entry.get_mut() -= 1;
                    }
                }
            }
            QueueUpdate::DropResident(resident) => {
                drop(self.residents.remove_entry(&resident));
            }
            QueueUpdate::RetireSwapchain(swapchain) => {
                self.retired_swapchains.extend([swapchain]);
            }
            QueueUpdate::ForgetSwapchain(swapchain) => {
                drop(self.retired_swapchains.take(&swapchain));
            }
        }
    }

    pub(crate) fn retire_swapchain(&mut self, swapchain: &UniqueId) -> bool {
        self.apply_updates();
        self.retired_swapchains.insert(swapchain.clone())
    }

    pub(crate) fn is_swapchain_retired(&mut self, swapchain: &UniqueId) -> bool {
        self.apply_updates();
        self.retired_swapchains.contains(swapchain)
    }

    pub(crate) fn hold_buffers(&mut self, buffers: &[UniqueId]) {
        self.held_buffers.hold(buffers);
    }

    pub(crate) fn release_buffers(&mut self, buffers: &[UniqueId]) {
        self.held_buffers.release(buffers);
    }

    pub(crate) fn holds_buffer(&self, buffer: &UniqueId) -> bool {
        self.held_buffers.contains(buffer)
    }

    pub(crate) fn resident_state(&self, resident: &ResidentImage) -> ImageState {
        self.residents
            .get(resident.id())
            .copied()
            .unwrap_or_else(|| resident.initial_state())
    }

    pub(crate) fn validate_residents(&self, settles: &[Settled]) -> Result<(), Error> {
        for settled in settles {
            let found = self
                .residents
                .get(settled.id())
                .copied()
                .unwrap_or_else(|| settled.initial_state());
            if found != settled.assumed() {
                return Err(Error::ResidentMoved {
                    assumed: settled.assumed(),
                    found,
                });
            }
        }
        Ok(())
    }

    pub(crate) fn apply_residents(&mut self, settles: &[Settled]) {
        self.residents.extend(
            settles
                .iter()
                .map(|settled| (settled.id().clone(), settled.state())),
        );
    }

    pub(crate) fn render_target_claims(&self, image: &UniqueId) -> usize {
        self.claims.get(image).copied().unwrap_or(0)
    }

    fn intake_retirements(&mut self) {
        let Some(retirements_rx) = &self.retirements_rx else {
            return;
        };
        let mut arrived = Vec::new();
        retirements_rx.drain(&mut arrived);
        for work in arrived {
            self.accept_work(work);
        }
    }

    fn accept_work(&mut self, work: RetirementWork) {
        match work {
            RetirementWork::Fenced(retiring) => self.push_retiring(retiring),
            RetirementWork::ConsumeSemaphore {
                semaphore,
                on_complete,
                payload,
            } => {
                self.consume_semaphore(PendingSemaphore {
                    semaphore,
                    on_complete,
                    payload,
                });
            }
            RetirementWork::AfterSubmitted(payload) => self.retire_after_submitted(payload),
            RetirementWork::DeviceLost => {
                self.lost = true;
            }
        }
    }

    fn retire_after_submitted(&mut self, payload: Box<dyn Any + Send>) {
        if self.lost {
            drop(payload);
            return;
        }
        match self.signal() {
            Ok(signal) => {
                if let Some((fence, signal_payload)) = signal.take_parts() {
                    self.push_retiring(Retiring::new(
                        vec![fence],
                        None,
                        Box::new((signal_payload, payload)),
                    ));
                }
            }
            Err(error) => {
                if !error.is_device_lost() {
                    log::error!(
                        "cannot submit a fence for a retired Vulkan resource; keeping it until queue idle: {error}"
                    );
                }
                self.retire_until_idle(payload);
            }
        }
    }

    fn retry_unsubmitted_semaphores(&mut self) -> Result<(), Error> {
        let queued = std::mem::take(&mut self.unsubmitted_semaphores);
        let mut first_error = None;
        for pending in queued {
            if let Err((pending, error)) = self.submit_semaphore_wait(pending) {
                self.unsubmitted_semaphores.push_back(pending);
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn consume_semaphore(&mut self, pending: PendingSemaphore) {
        if let Err((pending, error)) = self.submit_semaphore_wait(pending) {
            log::error!(
                "cannot submit a wait for a retired semaphore; deferring until retry: {error}"
            );
            self.unsubmitted_semaphores.push_back(pending);
        }
    }

    fn submit_semaphore_wait(
        &mut self,
        pending: PendingSemaphore,
    ) -> Result<(), (PendingSemaphore, Error)> {
        if self.lost {
            drop(pending.on_complete);
            drop(pending.payload);
            drop(pending.semaphore);
            return Ok(());
        }
        let mut fence = match Fence::new(&self.device) {
            Ok(fence) => fence,
            Err(error) => {
                self.observe_error(&error);
                if self.lost {
                    drop(pending.on_complete);
                    drop(pending.payload);
                    drop(pending.semaphore);
                    return Ok(());
                }
                return Err((pending, error));
            }
        };
        let waits = [pending.semaphore.handle()];
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
        let info = vk::SubmitInfo::default()
            .wait_semaphores(&waits)
            .wait_dst_stage_mask(&stages);
        // SAFETY: The semaphore has a pending signal that nothing else waits on, as the sender
        // guarantees. The batch has no command buffers and signals nothing. The retiring entry
        // holds `semaphore` until `fence` signals.
        if let Err(error) = unsafe { self.submit(&info, &mut fence) } {
            drop(fence);
            if self.lost {
                drop(pending.on_complete);
                drop(pending.payload);
                drop(pending.semaphore);
                return Ok(());
            }
            return Err((pending, error));
        }
        self.push_retiring(Retiring::new(
            vec![fence],
            pending.on_complete,
            Box::new((pending.semaphore, pending.payload)),
        ));
        Ok(())
    }

    fn fence_wait_failed(&self, fence: &Fence) -> bool {
        fence.submission_id().is_some_and(|id| {
            matches!(self.watched_outcomes.get(&id), Some(WatchedOutcome::Failed))
        })
    }

    fn entry_fence_state(&mut self, fences: &[Fence], leak_status_errors: bool) -> EntryFenceState {
        let mut any_pending = false;
        let mut any_failed = false;
        for fence in fences {
            match self.fence_status(fence) {
                Ok(Status::Complete) => {}
                Ok(Status::Pending) => {
                    if self.fence_wait_failed(fence) {
                        any_failed = true;
                    } else {
                        any_pending = true;
                    }
                }
                Err(error) => {
                    if self.lost || error.is_device_lost() {
                        return EntryFenceState::Pending;
                    }
                    log::error!("cannot read the status of a retiring fence: {error}");
                    if leak_status_errors || self.fence_wait_failed(fence) {
                        any_failed = true;
                    } else {
                        any_pending = true;
                    }
                }
            }
        }
        if !any_pending && !any_failed {
            EntryFenceState::Complete
        } else if any_failed {
            EntryFenceState::WaitFailed
        } else {
            EntryFenceState::Pending
        }
    }

    fn poll_rejected_present_fences(&mut self) {
        if self.lost {
            self.rejected_present_fences.clear();
            return;
        }
        let tracked = std::mem::take(&mut self.rejected_present_fences);
        let mut remaining = Vec::new();
        for fence in tracked {
            if self.lost {
                drop(fence);
                continue;
            }
            match self.fence_status(&fence) {
                Ok(Status::Complete) => drop(fence),
                Ok(Status::Pending) => remaining.push(fence),
                Err(error) => {
                    if self.lost {
                        drop(fence);
                    } else {
                        log::error!("cannot read the status of a rejected present fence: {error}");
                        remaining.push(fence);
                    }
                }
            }
        }
        if self.lost {
            drop(remaining);
        } else {
            self.rejected_present_fences = remaining;
        }
    }

    fn queue_wait_idle(&mut self) -> Result<(), Error> {
        if self.lost {
            return Err(Error::WaitIdle(vk::Result::ERROR_DEVICE_LOST));
        }
        // SAFETY: ash 0.38 offers vkQueueWaitIdle only as an unsafe function. `&mut self` grants
        // exclusive access to `self.raw`, satisfying Vulkan external synchronization on the queue.
        let result = unsafe { self.device.ash().queue_wait_idle(self.raw) };
        self.observe_result(result).map_err(Error::WaitIdle)
    }

    fn discard_all_on_device_loss(&mut self) {
        self.held_buffers.clear();
        self.until_idle.clear();
        self.active_watched.clear();
        self.frame_submissions.clear();
        self.watched_outcomes.clear();
        if matches!(
            self.frame_completion,
            FrameCompletion::FirstFrameSignaled(_)
        ) {
            self.frame_completion = FrameCompletion::None;
        }
        for pending in self.unsubmitted_semaphores.drain(..) {
            drop(pending.on_complete);
            drop(pending.payload);
            drop(pending.semaphore);
        }
        for entry in self.pending.drain(..) {
            drop(entry.cleanup);
            drop(entry.payload);
            drop(entry.fences);
        }
        self.rejected_present_fences.clear();
    }

    fn finish_teardown_rejected_present_fences(&mut self) {
        self.poll_rejected_present_fences();
        if self.lost {
            self.rejected_present_fences.clear();
            return;
        }
        if !self.rejected_present_fences.is_empty() {
            std::mem::forget(std::mem::take(&mut self.rejected_present_fences));
        }
    }

    fn leak_uncompleted(&mut self) {
        std::mem::forget(std::mem::take(&mut self.pending));
        std::mem::forget(std::mem::take(&mut self.unsubmitted_semaphores));
        std::mem::forget(std::mem::take(&mut self.until_idle));
        std::mem::forget(std::mem::take(&mut self.rejected_present_fences));
    }

    fn drain_pending_waiting(&mut self) -> Result<(), Error> {
        loop {
            self.intake_retirements();
            if self.pending.is_empty() {
                return Ok(());
            }
            if self.lost {
                self.discard_all_on_device_loss();
                return Ok(());
            }
            let Some(entry) = self.pending.pop_front() else {
                return Ok(());
            };
            match wait_fences(&entry.fences) {
                Ok(()) => {
                    self.forget_fences(&entry.fences);
                    if let Some(cleanup) = entry.cleanup {
                        cleanup(self);
                    }
                    drop(entry.payload);
                    drop(entry.fences);
                }
                Err(error) => {
                    self.observe_error(&error);
                    if self.lost {
                        self.forget_fences(&entry.fences);
                        drop(entry.cleanup);
                        drop(entry.payload);
                        drop(entry.fences);
                        self.discard_all_on_device_loss();
                    } else {
                        self.pending.push_front(entry);
                    }
                    return Err(error);
                }
            }
        }
    }

    fn drain_for_teardown(&mut self) -> Result<(), Error> {
        loop {
            self.intake_retirements();
            if self.lost {
                self.discard_all_on_device_loss();
                return Ok(());
            }
            if let Err(error) = self.retry_unsubmitted_semaphores() {
                if self.lost {
                    self.discard_all_on_device_loss();
                    return Ok(());
                }
                log::error!(
                    "cannot submit a wait for a retired Vulkan semaphore during teardown; keeping live handles alive: {error}"
                );
                return Err(error);
            }
            let own_device_refs = 1 + usize::from(self.waiter.is_some());
            let needs_idle = !self.until_idle.is_empty()
                || !self.rejected_present_fences.is_empty()
                || Arc::strong_count(&self.device) > own_device_refs;
            if needs_idle {
                if let Err(error) = self.queue_wait_idle() {
                    if self.lost {
                        self.discard_all_on_device_loss();
                        return Ok(());
                    }
                    log::error!(
                        "the Vulkan queue cannot finish its work during teardown; keeping live handles alive: {error}"
                    );
                    return Err(error);
                }
                self.until_idle.clear();
            }
            if let Err(error) = self.drain_pending_waiting() {
                if self.lost {
                    self.discard_all_on_device_loss();
                    return Ok(());
                }
                log::error!(
                    "cannot wait for retired Vulkan work during teardown; keeping live handles alive: {error}"
                );
                return Err(error);
            }
            self.intake_retirements();
            if self.pending.is_empty()
                && self.until_idle.is_empty()
                && self.unsubmitted_semaphores.is_empty()
            {
                return Ok(());
            }
        }
    }

    pub(super) fn finish_teardown(&mut self) {
        if self.retired {
            return;
        }
        self.retired = true;
        let first = self.drain_for_teardown();
        let close = if self.lost {
            CloseOutcome::Lost
        } else if first.is_ok() {
            CloseOutcome::Idle
        } else {
            CloseOutcome::WaitFailed
        };
        let mut remaining = Vec::new();
        if let Some(retirements_rx) = &self.retirements_rx {
            retirements_rx.close(close, &mut remaining);
        }
        for work in remaining {
            self.accept_work(work);
        }
        let second = self.drain_for_teardown();
        if self.lost {
            self.discard_all_on_device_loss();
        } else if first.is_ok() && second.is_ok() {
            self.finish_teardown_rejected_present_fences();
        } else {
            self.leak_uncompleted();
        }
        if let Some(updates_rx) = &self.updates_rx {
            updates_rx.close();
        }
        if let Some(events) = self.waiter_events.take() {
            events.close_and_clear(());
        }
        self.active_watched.clear();
        self.frame_submissions.clear();
        self.watched_outcomes.clear();
    }
}

impl Drop for DeviceQueue {
    fn drop(&mut self) {
        self.finish_teardown();
        if let Some(waiter) = self.waiter.take() {
            waiter.detach();
        }
    }
}

#[cfg(test)]
mod tests;
