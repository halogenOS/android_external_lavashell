// SPDX-License-Identifier: GPL-3.0-only
use crate::Error;
use ash::vk;
use lavashell_core::color;
use lavashell_core::prelude::{HdrMetadata, OutputInfo, OutputProfile, OutputRequest, PixelSize};
use lavashell_draw::{DrawError, SurfaceHistory, narrow_f64_to_f32};
use lavashell_ids::SurfaceKey;
use lavashell_platform::{FrameOutcome, PresentationFeedback, SurfaceAlpha, SurfaceContents};
use lavashell_vulkan::{
    Chromaticity, Device, DeviceQueue, ExtensionSet, ImageUsageSupport, MasteringDisplay, Status,
    Submission, Swapchain, SwapchainImageAccess, SwapchainRequest, Window,
};
use std::collections::VecDeque;
use std::mem;
use std::num::NonZeroUsize;
use std::sync::{Arc, Weak};
use std::time::Duration;

mod draw;
mod extent;
pub(super) mod present;

pub(in crate::vulkan) use draw::PresentSchedule;
pub use draw::PresentingBackend;

pub(super) use present::PresentationTime;
use present::{PendingPresentations, PresentationPolicy};

pub(crate) enum DrawnFrame<T> {
    Skipped(SkippedFrame),
    Drawn { outcome: FrameOutcome, painted: T },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameSlot {
    Ready,
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkippedFrame {
    ImageNotReady,
    ChainOutOfDate,
}

impl SkippedFrame {
    pub(crate) fn outcome(self) -> FrameOutcome {
        match self {
            Self::ImageNotReady => FrameOutcome::Pending,
            Self::ChainOutOfDate => FrameOutcome::Stale,
        }
    }
}

struct Chain {
    key: SurfaceKey,
    swapchain: Swapchain,
    frames: VecDeque<Arc<Submission>>,
    presentations: PendingPresentations,
    refresh_cycle: Option<Duration>,
    known_frame_refresh: Option<Duration>,
    depth: usize,
    requested_size: PixelSize,
    info: OutputInfo,
    presented: bool,
}

pub struct SurfaceTarget {
    surface: Arc<lavashell_vulkan::Surface>,
    chain: Option<Chain>,
    retired: Option<Chain>,
    alpha: SurfaceAlpha,
    stale: bool,
    request: OutputRequest,
    metadata: Option<HdrMetadata>,
    transform: Option<vk::SurfaceTransformFlagsKHR>,
    presentation: PresentationPolicy,
    feedback: Vec<PresentationFeedback>,
    device: Arc<Device>,
}

impl SurfaceTarget {
    pub(super) fn new(
        device: Arc<Device>,
        window: Arc<dyn Window>,
        alpha: SurfaceAlpha,
        transform: Option<vk::SurfaceTransformFlagsKHR>,
    ) -> Result<Self, Error> {
        let surface = lavashell_vulkan::Surface::new(device.instance(), window)
            .map_err(Error::CreateSurface)?;
        let presents = surface
            .presentation(&device)
            .map_err(Error::QuerySurfacePresentation)?;
        if presents == lavashell_vulkan::Presentation::Unsupported {
            return Err(Error::SurfacePresentation);
        }
        Ok(Self {
            device,
            surface,
            chain: None,
            retired: None,
            alpha,
            stale: true,
            request: OutputRequest::default(),
            metadata: None,
            transform,
            presentation: PresentationPolicy::Automatic,
            feedback: Vec::new(),
        })
    }

    pub(crate) fn take_presentation_feedback(&mut self) -> Vec<PresentationFeedback> {
        mem::take(&mut self.feedback)
    }

    pub(super) fn belongs_to(&self, device: &Arc<Device>) -> bool {
        Arc::ptr_eq(&self.device, device)
    }

    pub(super) fn downgrade_surface(&self) -> Weak<lavashell_vulkan::Surface> {
        Arc::downgrade(&self.surface)
    }

    #[must_use]
    pub fn output(&self) -> Option<OutputInfo> {
        self.chain.as_ref().map(|chain| chain.info)
    }

    #[must_use]
    pub fn drawn_key(&self) -> Option<&SurfaceKey> {
        self.chain.as_ref().map(|chain| &chain.key)
    }

    #[must_use]
    pub fn frames_in_flight(&self) -> Option<usize> {
        self.chain.as_ref().map(|chain| chain.depth)
    }

    pub fn contents(
        &self,
        size: PixelSize,
        backend: &PresentingBackend,
    ) -> Result<SurfaceContents, Error> {
        let Some(chain) = (!self.stale)
            .then_some(self.chain.as_ref())
            .flatten()
            .filter(|chain| chain.requested_size == size)
        else {
            return Ok(SurfaceContents::Outdated);
        };
        let contents = match backend.surface_history(&chain.key) {
            SurfaceHistory::Preserved => SurfaceContents::Current,
            SurfaceHistory::Unpreserved => SurfaceContents::Unpreserved,
            SurfaceHistory::Empty => return Ok(SurfaceContents::Outdated),
        };
        if self.extent_change()? == extent::ExtentChange::Kept {
            Ok(contents)
        } else {
            Ok(SurfaceContents::Outdated)
        }
    }

    #[must_use]
    pub(crate) fn alpha(&self) -> SurfaceAlpha {
        self.alpha
    }

    #[must_use]
    pub(crate) fn output_request(&self) -> OutputRequest {
        self.request
    }

    #[must_use]
    pub(crate) fn metadata(&self) -> Option<HdrMetadata> {
        self.metadata
    }

    pub fn request_output(&mut self, request: OutputRequest) {
        if self.request != request {
            self.request = request;
            self.stale = true;
        }
    }

    pub fn hdr_metadata(&mut self, metadata: HdrMetadata) -> Result<(), Error> {
        if !metadata.valid() {
            return Err(Error::InvalidHdrMetadata);
        }
        self.metadata = Some(metadata);
        self.stale = true;
        Ok(())
    }

    fn create_chain(
        &self,
        queue: &mut DeviceQueue,
        backend: &PresentingBackend,
        size: PixelSize,
        old: Option<&Chain>,
    ) -> Result<Chain, Error> {
        let capabilities = (self.surface.capabilities(&self.device))
            .inspect_err(|error| queue.observe_error(error))
            .map_err(Error::QuerySurfaceCapabilities)?;
        let formats = (self.surface.formats(&self.device))
            .inspect_err(|error| queue.observe_error(error))
            .map_err(Error::QuerySurfaceFormats)?;
        let access = self.surface.swapchain_image_access();
        let selected = crate::color::select(&formats, backend, self.request, self.alpha, access)
            .ok_or(Error::NoSurfaceFormat)?;
        let swapchain_extent = extent(&capabilities, size);
        let mut usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST;
        let sampled_usage = usage | vk::ImageUsageFlags::SAMPLED;
        if access == SwapchainImageAccess::SampledSrgb
            && self.alpha == SurfaceAlpha::Opaque
            && crate::color::is_hardware_srgb(selected.format)
            && capabilities
                .supported_usage_flags
                .contains(vk::ImageUsageFlags::SAMPLED)
            && Swapchain::image_usage_support(
                &self.device,
                selected.format,
                swapchain_extent,
                sampled_usage,
            )
            .inspect_err(|error| queue.observe_error(error))
            .map_err(Error::QuerySwapchainImageSupport)?
                == ImageUsageSupport::Supported
        {
            usage = sampled_usage;
        }
        let request = SwapchainRequest {
            min_image_count: image_count(&capabilities),
            format: vk::SurfaceFormatKHR {
                format: selected.format,
                color_space: selected.color_space,
            },
            extent: swapchain_extent,
            usage,
            transform: self.transform.unwrap_or(capabilities.current_transform),
            composite_alpha: composite_alpha(&capabilities, self.alpha)
                .ok_or(Error::NoCompositeAlpha)?,
            present_mode: vk::PresentModeKHR::FIFO,
        };
        let replaced = old.map(|old| &old.swapchain);
        let mut swapchain = Swapchain::new(queue, &self.surface, request, replaced)
            .map_err(Error::CreateSwapchain)?;
        if selected.info.profile == OutputProfile::Hdr10
            && self.device.contains(ash::ext::hdr_metadata::NAME)
            && let Some(metadata) = self.metadata
        {
            let display = mastering_display(metadata).map_err(Error::HdrMetadataRange)?;
            swapchain
                .set_mastering_display(queue, &display)
                .map_err(Error::SetHdrMetadata)?;
        }
        let refresh_cycle = match swapchain.refresh_cycle_duration(queue) {
            Ok(refresh) => refresh,
            Err(error) => {
                log::warn!("cannot read the refresh cycle duration of the swapchain: {error}");
                None
            }
        };
        let images = swapchain.images().len();
        let max_pending = NonZeroUsize::new(images.saturating_mul(4)).unwrap_or(NonZeroUsize::MIN);
        Ok(Chain {
            key: SurfaceKey::unique(),
            frames: VecDeque::new(),
            presentations: PendingPresentations::new(max_pending),
            refresh_cycle,
            known_frame_refresh: None,
            depth: images,
            requested_size: size,
            info: selected.info,
            swapchain,
            presented: false,
        })
    }
}

impl Chain {
    fn frame_slot(&mut self, queue: &mut DeviceQueue) -> Result<FrameSlot, Error> {
        while let Some(oldest) = self.frames.front()
            && oldest.status(queue).map_err(Error::WaitFrame)? == Status::Complete
        {
            drop(self.frames.pop_front());
        }
        let limit = self.depth.max(1);
        if self.frames.len() < limit {
            Ok(FrameSlot::Ready)
        } else {
            Ok(FrameSlot::Busy)
        }
    }

    fn refresh_if_changed(&mut self, queue: &mut DeviceQueue, frame_refresh: Option<Duration>) {
        if !self.swapchain.supports_display_timing() {
            return;
        }
        match self.known_frame_refresh {
            None => self.known_frame_refresh = frame_refresh,
            Some(known) if Some(known) != frame_refresh => {
                self.known_frame_refresh = frame_refresh;
                if frame_refresh != self.refresh_cycle {
                    match self.swapchain.refresh_cycle_duration(queue) {
                        Ok(refresh) => self.refresh_cycle = refresh,
                        Err(error) => log::warn!(
                            "cannot update the refresh cycle duration of the swapchain: {error}"
                        ),
                    }
                }
            }
            Some(_) => {}
        }
    }

    fn take_presentation_feedback(
        &mut self,
        queue: &mut DeviceQueue,
    ) -> Result<Vec<PresentationFeedback>, lavashell_vulkan::Error> {
        if self.presentations.is_empty() {
            return Ok(Vec::new());
        }
        let timings = self.swapchain.take_past_presentation_timings(queue)?;
        if timings.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .presentations
            .match_timings(&timings, self.refresh_cycle))
    }
}

fn image_count(capabilities: &vk::SurfaceCapabilitiesKHR) -> u32 {
    let count = capabilities.min_image_count.saturating_add(1);
    if capabilities.max_image_count == 0 {
        count
    } else {
        count.min(capabilities.max_image_count)
    }
}

fn extent(capabilities: &vk::SurfaceCapabilitiesKHR, size: PixelSize) -> vk::Extent2D {
    let (minimum, maximum) = (capabilities.min_image_extent, capabilities.max_image_extent);
    if capabilities.current_extent.width == u32::MAX {
        vk::Extent2D {
            width: size.width.clamp(minimum.width, maximum.width),
            height: size.height.clamp(minimum.height, maximum.height),
        }
    } else {
        capabilities.current_extent
    }
}

fn composite_alpha(
    capabilities: &vk::SurfaceCapabilitiesKHR,
    alpha: SurfaceAlpha,
) -> Option<vk::CompositeAlphaFlagsKHR> {
    let candidates: &[_] = match alpha {
        SurfaceAlpha::Transparent => &[
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::INHERIT,
        ],
        SurfaceAlpha::Opaque => &[
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::INHERIT,
        ],
    };
    (candidates.iter().copied())
        .find(|alpha| capabilities.supported_composite_alpha.contains(*alpha))
}

fn mastering_display(metadata: HdrMetadata) -> Result<MasteringDisplay, DrawError> {
    let xy = |color::Chromaticity { x, y }| -> Result<Chromaticity, DrawError> {
        Ok(Chromaticity {
            x: narrow_f64_to_f32(x)?,
            y: narrow_f64_to_f32(y)?,
        })
    };
    let primaries = metadata.mastering_gamut.primaries();
    Ok(MasteringDisplay {
        red: xy(primaries.red)?,
        green: xy(primaries.green)?,
        blue: xy(primaries.blue)?,
        white: xy(primaries.white)?,
        max_luminance: narrow_f64_to_f32(metadata.max_luminance)?,
        min_luminance: narrow_f64_to_f32(metadata.min_luminance)?,
        max_content_light_level: narrow_f64_to_f32(metadata.max_content_light_level)?,
        max_frame_average_light_level: narrow_f64_to_f32(metadata.max_frame_average_light_level)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    mod finished_frames;

    const REQUESTED_SURFACE: PixelSize = PixelSize {
        width: 800,
        height: 200,
    };

    fn capabilities(min_image_count: u32, max_image_count: u32) -> vk::SurfaceCapabilitiesKHR {
        vk::SurfaceCapabilitiesKHR {
            min_image_count,
            max_image_count,
            ..Default::default()
        }
    }

    #[test]
    fn a_swapchain_has_one_image_beyond_the_minimum() {
        assert_eq!(image_count(&capabilities(2, 8)), 3);
        assert_eq!(image_count(&capabilities(2, 0)), 3);
    }

    #[test]
    fn a_swapchain_keeps_to_the_maximum_of_the_surface() {
        assert_eq!(image_count(&capabilities(3, 3)), 3);
    }

    #[test]
    fn an_opaque_target_prefers_opaque_and_a_transparent_target_never_takes_it() {
        let every = vk::SurfaceCapabilitiesKHR {
            supported_composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE
                | vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            ..Default::default()
        };
        assert_eq!(
            composite_alpha(&every, SurfaceAlpha::Opaque),
            Some(vk::CompositeAlphaFlagsKHR::OPAQUE)
        );
        assert_eq!(
            composite_alpha(&every, SurfaceAlpha::Transparent),
            Some(vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED)
        );
        let opaque = vk::SurfaceCapabilitiesKHR {
            supported_composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
            ..Default::default()
        };
        assert_eq!(composite_alpha(&opaque, SurfaceAlpha::Transparent), None);
    }

    #[test]
    fn a_surface_without_a_current_extent_takes_the_size_within_its_limits() {
        let open = vk::SurfaceCapabilitiesKHR {
            current_extent: vk::Extent2D {
                width: u32::MAX,
                height: u32::MAX,
            },
            min_image_extent: vk::Extent2D {
                width: 1,
                height: 1,
            },
            max_image_extent: vk::Extent2D {
                width: 640,
                height: 480,
            },
            ..Default::default()
        };
        assert_eq!(
            extent(&open, REQUESTED_SURFACE),
            vk::Extent2D {
                width: 640,
                height: 200
            }
        );
        let fixed = vk::SurfaceCapabilitiesKHR {
            current_extent: vk::Extent2D {
                width: 320,
                height: 240,
            },
            ..open
        };
        assert_eq!(
            extent(&fixed, REQUESTED_SURFACE),
            vk::Extent2D {
                width: 320,
                height: 240
            }
        );
    }
}
