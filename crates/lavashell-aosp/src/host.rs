// SPDX-License-Identifier: GPL-3.0-only
use crate::ndk_api::Ndk;
use lavashell_aosp_host::{
    AospHostError, ClipboardAccess, HostConfiguration, HostDisplay, PresentationTiming, RunEnded,
};
use lavashell_core::platform::AnimationSpeed;
use lavashell_renderer::Painter;
use std::time::{Duration, Instant};

pub type AospStreams = lavashell_aosp_host::AospStreams<Ndk>;
pub type AppFrames = lavashell_aosp_host::AppFrames<Ndk>;
pub type Error = lavashell_aosp_host::Error<Ndk>;
pub type FrameTimeline = lavashell_aosp_host::FrameTimeline<Ndk>;
pub type HostScreen = lavashell_aosp_host::HostScreen<Ndk>;
pub type NativeWindow = lavashell_aosp_host::NativeWindow<Ndk>;
pub type SurfaceStream = lavashell_aosp_host::SurfaceStream<Ndk>;

#[derive(Clone)]
pub struct AospHost(lavashell_aosp_host::AospHost<Ndk>);

pub struct HostLink(pub(crate) lavashell_aosp_host::HostLink<Ndk>);

impl AospHost {
    #[must_use]
    pub fn new(
        display: HostDisplay,
        configuration: HostConfiguration,
        animation_speed: AnimationSpeed,
    ) -> (Self, HostScreen) {
        let (host, screen) =
            lavashell_aosp_host::AospHost::new(display, configuration, animation_speed);
        (Self(host), screen)
    }

    pub fn with_frame_timeline(
        display: HostDisplay,
        configuration: HostConfiguration,
        animation_speed: AnimationSpeed,
        start: Duration,
    ) -> Result<(Self, HostScreen, FrameTimeline), AospHostError> {
        let (host, screen, timeline) = lavashell_aosp_host::AospHost::with_frame_timeline(
            display,
            configuration,
            animation_speed,
            start,
        )?;
        Ok((Self(host), screen, timeline))
    }

    #[must_use]
    pub fn with_app_frames(
        display: HostDisplay,
        configuration: HostConfiguration,
        animation_speed: AnimationSpeed,
        epoch: Instant,
    ) -> (Self, HostScreen, AppFrames) {
        let (host, screen, frames) = lavashell_aosp_host::AospHost::with_app_frames(
            display,
            configuration,
            animation_speed,
            epoch,
        );
        (Self(host), screen, frames)
    }

    pub fn serve<T>(self, run: impl FnOnce(HostLink) -> T) -> Result<T, AospHostError> {
        self.0.serve(|link| run(HostLink(link)))
    }

    pub fn add_screen(&self, display: HostDisplay) -> Result<HostScreen, AospHostError> {
        self.0.add_screen(display)
    }

    pub fn configuration_changed(&self, configuration: HostConfiguration) {
        self.0.configuration_changed(configuration);
    }

    pub fn animation_speed_changed(&self, animation_speed: AnimationSpeed) {
        self.0.animation_speed_changed(animation_speed);
    }

    pub fn presentation_timing(&self) -> Result<PresentationTiming, RunEnded> {
        self.0.presentation_timing()
    }

    pub fn attach_clipboard(&self, access: impl ClipboardAccess + 'static) {
        self.0.attach_clipboard(access);
    }

    pub fn clipboard_changed(&self) {
        self.0.clipboard_changed();
    }
}

pub fn run_on_streams<T: Send + 'static>(
    host: &AospHost,
    task: impl FnOnce(&mut AospStreams, &Painter) -> T + Send + 'static,
) -> Result<T, RunEnded> {
    lavashell_aosp_host::run_on_streams(&host.0, task)
}
