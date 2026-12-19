// SPDX-License-Identifier: GPL-3.0-only
pub(crate) mod accessible_tree;
pub(crate) mod added_screens;
pub(crate) mod arrivals;
mod clip_transfers;
mod clipboard;
mod display_frame_delivery;
pub(crate) mod edited_field;
mod error;
mod frame_times;
pub(crate) mod host_window;
pub(crate) mod pipes;
mod screen;
mod screen_drags;
mod screen_keyboard;
pub(crate) mod screens;
mod served_capabilities;
pub(crate) mod served_screen;
mod shown_pointer_icon;
mod state;
mod stream_route;
mod surface_followers;
mod surface_in_window;
mod watches;
pub(crate) mod window_timing;

pub use display_frame_delivery::DisplayFrameDelivery;
pub use error::{AospError, AospHostError};
pub use pipes::PipeError;
pub use screen::HostScreen;
pub(crate) use screen::ScreenMessage;
pub(crate) use screen_drags::{DragMessage, DragPipesMessage};
pub(crate) use state::HostState;
pub use watches::WatchError;

use crate::display_frame_requests::DisplayFrameRequests;
use crate::drawn_families::DrawnFamilies;
use crate::input::MotionEvent;
use crate::key_input::KeyInput;
use crate::native_api::NativeApi;
use crate::native_window::{NativeWindow, Presentation};
use crate::output::HostDisplay;
use crate::presentation_timing::PresentationTiming;
use crate::settings::{HostConfiguration, report_animation_speed};
use crate::streams::AospStreams;
use added_screens::AddedScreens;
use clipboard::ClipboardMessage;
use frame_times::FrameTimes;
use lavashell_actor::{
    Clock, Closed, SteppedClock, SystemClock, lock_ignoring_poison, lock_unpoisoned,
};
use lavashell_core::platform::AnimationSpeed;
use lavashell_core::surface::SurfaceId;
use lavashell_draw_fonts::FontSource;
use lavashell_platform::{
    Capability, DisplayFrameTiming, OutputId, PlatformLinks, Reports, StreamTask,
};
use lavashell_renderer::Painter;
use lavashell_renderer_vulkan::VulkanBackend;
use lavashell_store::Store;
use served_capabilities::served_capabilities;
use state::execute_messages;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use stream_route::StreamRoute;
use window_timing::WindowTiming;

pub type AospBackend<P> = VulkanBackend<<P as NativeApi>::Presentation, AospStreams<P>>;
pub type AospLinks<P> = PlatformLinks<NativeWindow<P>, AospBackend<P>>;
pub(crate) type AospReports<P> = Reports<NativeWindow<P>, AospBackend<P>>;

#[must_use]
pub fn aosp_backend<P: NativeApi>(
    presentation: P::Presentation,
    registered: Arc<Store>,
) -> AospBackend<P> {
    VulkanBackend::new(presentation, registered, AospStreams::new)
}

pub(crate) enum HostMessage<P: NativeApi> {
    ScreensAdded,
    ScreenRemoved(OutputId),
    Screen(OutputId, ScreenMessage<P>),
    Motion(OutputId, MotionEvent),
    Key(OutputId, KeyInput),
    TimelineFrame {
        clock: SteppedClock,
        at: Duration,
    },
    AppFrame,
    DisplayFrame {
        requested: BTreeSet<SurfaceId>,
        timing: Option<DisplayFrameTiming>,
    },
    Failed(AospError),
    ConfigurationChanged(HostConfiguration),
    AnimationSpeedChanged(AnimationSpeed),
    Requests,
    WatchesEnded,
    Clipboard(ClipboardMessage),
    Drag(OutputId, DragMessage),
    DragPipes(DragPipesMessage),
}

struct HostStart<P: NativeApi> {
    messages: mpsc::Receiver<HostMessage<P>>,
    configuration: HostConfiguration,
    animation_speed: AnimationSpeed,
}

struct EndStreams<P: NativeApi>(Arc<Channel<P>>);

impl<P: NativeApi> Drop for EndStreams<P> {
    fn drop(&mut self) {
        self.0.streams.end();
    }
}

pub struct HostLink<P: NativeApi> {
    start: HostStart<P>,
    channel: Arc<Channel<P>>,
    end_streams: EndStreams<P>,
}

struct AwaitingRunEnd<P: NativeApi> {
    messages: mpsc::Receiver<HostMessage<P>>,
    destroying: Vec<mpsc::SyncSender<()>>,
}

impl<P: NativeApi> HostLink<P> {
    #[must_use]
    pub fn capabilities() -> BTreeSet<Capability> {
        served_capabilities()
    }

    #[must_use]
    pub fn main_screen(&self) -> OutputId {
        self.channel.added.main()
    }

    pub fn start_clock(&self) -> Result<Arc<dyn Clock>, AospError> {
        self.channel.frames.start_clock()
    }

    #[must_use]
    pub fn display_frame_delivery(&self) -> Option<DisplayFrameDelivery<P>> {
        (self.channel.frames.follows_display())
            .then(|| DisplayFrameDelivery(self.channel.sender.clone()))
    }

    #[must_use]
    pub fn drawn_font_families(&self) -> Arc<dyn FontSource> {
        let drawn: Arc<DrawnFamilies> = Arc::clone(&self.channel.drawn_families);
        drawn
    }

    pub fn serve(
        self,
        links: AospLinks<P>,
        display_frames: Option<DisplayFrameRequests>,
    ) -> Result<(), AospError> {
        let Self {
            start,
            channel,
            end_streams,
        } = self;
        let HostStart {
            messages,
            configuration,
            animation_speed,
        } = start;
        let PlatformLinks { reports, requests } = links;
        channel.streams.connect(&reports.streams)?;
        let posted = channel.sender.clone();
        let presentation = channel.frames.presentation();
        let timing = WindowTiming {
            presentation,
            reports_presentation: channel.frames.follows_display(),
            display_frames,
        };
        let drawn_families = Arc::clone(&channel.drawn_families);
        let mut state = HostState::new(
            timing,
            channel.added.clone(),
            drawn_families,
            move |message| {
                if posted.send(message).is_err() {
                    log::debug!("the ended run did not read a message from its worker threads");
                }
            },
        );
        state.screens.admit_added(&reports);
        state.configure(configuration, &reports);
        report_animation_speed(animation_speed, &reports);
        let wake = channel.sender.clone();
        requests.on_arrival(move || {
            let _ended_platform_reads_nothing = wake.send(HostMessage::Requests);
        });
        let served = execute_messages(&messages, &requests, &reports, &mut state);
        drop(end_streams);
        let awaiting = AwaitingRunEnd {
            messages,
            destroying: state.screens.into_destroying(),
        };
        let kept =
            lock_unpoisoned(&channel.awaiting_run_end).map(|mut slot| *slot = Some(awaiting));
        served.and(kept.map_err(AospError::from))
    }
}

struct Served<P: NativeApi>(Arc<Channel<P>>);

impl<P: NativeApi> Drop for Served<P> {
    fn drop(&mut self) {
        self.0.streams.end();
        let awaiting = lock_ignoring_poison(&self.0.awaiting_run_end).take();
        if let Some(AwaitingRunEnd {
            messages,
            destroying,
        }) = awaiting
        {
            drop(messages);
            for retired in destroying {
                let _retiring_caller_may_have_left = retired.send(());
            }
        }
    }
}

struct Channel<P: NativeApi> {
    sender: mpsc::Sender<HostMessage<P>>,
    frames: FrameTimes,
    added: AddedScreens,
    unserved: Mutex<Option<HostStart<P>>>,
    awaiting_run_end: Mutex<Option<AwaitingRunEnd<P>>>,
    streams: StreamRoute<StreamTask<AospStreams<P>>>,
    drawn_families: Arc<DrawnFamilies>,
}

pub struct AospHost<P: NativeApi>(Arc<Channel<P>>);

impl<P: NativeApi> Clone for AospHost<P> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the run that was started inside `AospHost::serve` has ended")]
pub struct RunEnded;

pub struct FrameTimeline<P: NativeApi> {
    clock: SteppedClock,
    sender: mpsc::Sender<HostMessage<P>>,
}

impl<P: NativeApi> FrameTimeline<P> {
    pub fn frame(&self, at: Duration) {
        let clock = self.clock.clone();
        let _ended_run_reads_nothing = self.sender.send(HostMessage::TimelineFrame { clock, at });
    }
}

pub struct AppFrames<P: NativeApi> {
    sender: mpsc::Sender<HostMessage<P>>,
}

impl<P: NativeApi> Clone for AppFrames<P> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
        }
    }
}

impl<P: NativeApi> AppFrames<P> {
    pub fn frame(&self) {
        if self.sender.send(HostMessage::AppFrame).is_err() {
            log::debug!("app frame arrived after the host run ended");
        }
    }
}

impl<P: NativeApi> AospHost<P> {
    #[must_use]
    pub fn new(
        display: HostDisplay,
        configuration: HostConfiguration,
        animation_speed: AnimationSpeed,
    ) -> (Self, HostScreen<P>) {
        let (sender, messages) = mpsc::channel();
        Self::on_channel(
            sender,
            messages,
            display,
            configuration,
            animation_speed,
            FrameTimes::Display,
        )
    }

    pub fn with_frame_timeline(
        display: HostDisplay,
        configuration: HostConfiguration,
        animation_speed: AnimationSpeed,
        start: Duration,
    ) -> Result<(Self, HostScreen<P>, FrameTimeline<P>), AospHostError> {
        if start.is_zero() {
            return Err(AospHostError::TimelineStartsAtZero);
        }
        let (sender, messages) = mpsc::channel();
        let clock = SteppedClock::starting_at(start);
        let timeline = FrameTimeline {
            clock: clock.clone(),
            sender: sender.clone(),
        };
        let frames = FrameTimes::Timeline(clock);
        let (host, screen) = Self::on_channel(
            sender,
            messages,
            display,
            configuration,
            animation_speed,
            frames,
        );
        Ok((host, screen, timeline))
    }

    #[must_use]
    pub fn with_app_frames(
        display: HostDisplay,
        configuration: HostConfiguration,
        animation_speed: AnimationSpeed,
        epoch: Instant,
    ) -> (Self, HostScreen<P>, AppFrames<P>) {
        let (sender, messages) = mpsc::channel();
        let app_frames = AppFrames {
            sender: sender.clone(),
        };
        let frames = FrameTimes::Epoch(SystemClock::from_instant(epoch));
        let (host, screen) = Self::on_channel(
            sender,
            messages,
            display,
            configuration,
            animation_speed,
            frames,
        );
        (host, screen, app_frames)
    }

    fn on_channel(
        sender: mpsc::Sender<HostMessage<P>>,
        messages: mpsc::Receiver<HostMessage<P>>,
        display: HostDisplay,
        configuration: HostConfiguration,
        animation_speed: AnimationSpeed,
        frames: FrameTimes,
    ) -> (Self, HostScreen<P>) {
        let added = AddedScreens::new(display);
        let main = added.main();
        let host = Self(Arc::new(Channel {
            sender,
            frames,
            added,
            unserved: Mutex::new(Some(HostStart {
                messages,
                configuration,
                animation_speed,
            })),
            awaiting_run_end: Mutex::new(None),
            streams: StreamRoute::default(),
            drawn_families: Arc::default(),
        }));
        let screen = HostScreen::new(main, host.clone());
        (host, screen)
    }

    pub fn serve<T>(self, run: impl FnOnce(HostLink<P>) -> T) -> Result<T, AospHostError> {
        let start =
            (lock_unpoisoned(&self.0.unserved)?.take()).ok_or(AospHostError::HostAlreadyServed)?;
        let _awaiting_messages_end_on_drop = Served(Arc::clone(&self.0));
        let end_streams = EndStreams(Arc::clone(&self.0));
        Ok(run(HostLink {
            start,
            channel: self.0,
            end_streams,
        }))
    }

    pub fn add_screen(&self, display: HostDisplay) -> Result<HostScreen<P>, AospHostError> {
        let output = (self.0.added.add(display)).map_err(AospHostError::NumberScreen)?;
        self.send(HostMessage::ScreensAdded);
        Ok(HostScreen::new(output, self.clone()))
    }

    pub fn configuration_changed(&self, configuration: HostConfiguration) {
        self.send(HostMessage::ConfigurationChanged(configuration));
    }

    pub fn animation_speed_changed(&self, animation_speed: AnimationSpeed) {
        self.send(HostMessage::AnimationSpeedChanged(animation_speed));
    }

    pub fn presentation_timing(&self) -> Result<PresentationTiming, RunEnded> {
        let presentation = self.0.frames.presentation();
        run_on_streams(self, move |streams, _painter| match presentation {
            Presentation::AtFrameTime if streams.supports_presentation_time() => {
                PresentationTiming::AtFrameTimes
            }
            Presentation::AtFrameTime | Presentation::AtOnce => PresentationTiming::AsSoonAsReady,
        })
    }

    fn send(&self, message: HostMessage<P>) {
        let _ended_run_reads_nothing = self.0.sender.send(message);
    }
}

pub fn run_on_streams<P: NativeApi, T: Send + 'static>(
    host: &AospHost<P>,
    task: impl FnOnce(&mut AospStreams<P>, &Painter) -> T + Send + 'static,
) -> Result<T, RunEnded> {
    let (reply, result) = mpsc::sync_channel(1);
    let task: StreamTask<AospStreams<P>> = Box::new(move |streams, painter| {
        let _caller_left = reply.send(task(streams, painter));
    });
    host.0.streams.send(task).map_err(|Closed| RunEnded)?;
    result.recv().map_err(|mpsc::RecvError| RunEnded)
}
