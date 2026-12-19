// SPDX-License-Identifier: GPL-3.0-only
use super::added_screens::AddedScreens;
use super::clipboard::HostClipboard;
use super::screen_drags::HostDrags;
use super::screens::Screens;
use super::watches::HostWatches;
use super::window_timing::WindowTiming;
use super::{AospError, AospReports, HostMessage};
use crate::drawn_families::DrawnFamilies;
use crate::input::TouchSeats;
use crate::native_api::NativeApi;
use crate::scroll_factors::ScrollFactors;
use crate::settings::{HostConfiguration, apply_configuration, report_animation_speed};
use lavashell_actor::Closed;
use lavashell_platform::{InputRequest, InputSerials, PlatformRequest};
use std::ops::ControlFlow;
use std::sync::{Arc, mpsc};

pub(super) fn execute_messages<P: NativeApi>(
    messages: &mpsc::Receiver<HostMessage<P>>,
    requests: &lavashell_actor::Receiver<PlatformRequest>,
    reports: &AospReports<P>,
    state: &mut HostState<P>,
) -> Result<(), AospError> {
    for message in messages {
        if state.handle(message, requests, reports)?.is_break() {
            break;
        }
    }
    Ok(())
}

pub(crate) struct HostState<P: NativeApi> {
    pub(crate) screens: Screens<P>,
    watches: HostWatches,
    clipboard: HostClipboard,
    drags: HostDrags,
    touch_seats: TouchSeats,
    input_serials: InputSerials,
    scroll_factors: Option<ScrollFactors>,
    drawn_families: Arc<DrawnFamilies>,
}

impl<P: NativeApi> HostState<P> {
    pub(crate) fn new(
        timing: WindowTiming,
        added: AddedScreens,
        drawn_families: Arc<DrawnFamilies>,
        post: impl Fn(HostMessage<P>) + Send + Sync + 'static,
    ) -> Self {
        let post = Arc::new(post);
        let clipboard_post = Arc::clone(&post);
        let drag_post = Arc::clone(&post);
        Self {
            screens: Screens::new(timing, added),
            watches: HostWatches::new(move || post(HostMessage::WatchesEnded)),
            clipboard: HostClipboard::new(move |message| {
                clipboard_post(HostMessage::Clipboard(message));
            }),
            drags: HostDrags::new(move |message| drag_post(HostMessage::DragPipes(message))),
            touch_seats: TouchSeats::default(),
            input_serials: InputSerials::default(),
            scroll_factors: None,
            drawn_families,
        }
    }

    pub(crate) fn handle(
        &mut self,
        message: HostMessage<P>,
        requests: &lavashell_actor::Receiver<PlatformRequest>,
        reports: &AospReports<P>,
    ) -> Result<ControlFlow<()>, AospError> {
        match message {
            HostMessage::Requests => return self.execute_arrived(requests, reports),
            HostMessage::ScreensAdded => self.screens.admit_added(reports),
            HostMessage::ScreenRemoved(output) => {
                self.touch_seats.forget(output);
                self.drags.forget(output)?;
                self.screens.remove(output, reports)?;
            }
            HostMessage::Screen(output, message) => {
                self.screens.on_output(output)?.handle(message, reports)?;
            }
            HostMessage::Motion(output, event) => {
                let event = self.touch_seats.assign(output, event)?;
                let serial = (self.input_serials.issue()).map_err(AospError::NumberInputSerial)?;
                self.screens.on_output(output)?.report_motion(
                    event,
                    serial,
                    self.scroll_factors,
                    reports,
                );
            }
            HostMessage::Key(output, input) => {
                let screen = self.screens.on_output(output)?;
                screen.report_key(input, &mut self.input_serials, reports)?;
            }
            HostMessage::TimelineFrame { clock, at } => {
                clock.advance_to(at);
                self.screens.frame_main(reports);
            }
            HostMessage::AppFrame => self.screens.frame_main(reports),
            HostMessage::DisplayFrame { requested, timing } => {
                self.screens.frame_requested(&requested, timing, reports);
            }
            HostMessage::Failed(error) => return Err(error),
            HostMessage::ConfigurationChanged(configuration) => {
                self.configure(configuration, reports);
            }
            HostMessage::AnimationSpeedChanged(animation_speed) => {
                report_animation_speed(animation_speed, reports);
            }
            HostMessage::WatchesEnded => self.watches.join_ended_poller()?,
            HostMessage::Clipboard(message) => self.clipboard.handle(message, reports)?,
            HostMessage::Drag(output, message) => {
                let shown = self.screens.on_output(output)?.input_target();
                self.drags.handle(output, message, shown, reports)?;
            }
            HostMessage::DragPipes(message) => self.drags.handle_pipes(message, reports)?,
        }
        Ok(ControlFlow::Continue(()))
    }

    pub(super) fn configure(&mut self, configuration: HostConfiguration, reports: &AospReports<P>) {
        let reported = apply_configuration(configuration, &self.drawn_families, reports);
        self.scroll_factors = ScrollFactors::updated(self.scroll_factors, reported);
    }

    fn execute_arrived(
        &mut self,
        requests: &lavashell_actor::Receiver<PlatformRequest>,
        reports: &AospReports<P>,
    ) -> Result<ControlFlow<()>, AospError> {
        loop {
            match requests.take_arrived() {
                Ok(arrived) if arrived.is_empty() => return Ok(ControlFlow::Continue(())),
                Ok(arrived) => {
                    self.screens.admit_added(reports);
                    for request in arrived {
                        self.execute(request, reports)?;
                    }
                }
                Err(Closed) => return Ok(ControlFlow::Break(())),
            }
        }
    }

    fn execute(
        &mut self,
        request: PlatformRequest,
        reports: &AospReports<P>,
    ) -> Result<(), AospError> {
        match request {
            PlatformRequest::Surface(request) => self.screens.execute(request, reports),
            PlatformRequest::Watch(request) => Ok(self.watches.execute(request, reports)?),
            PlatformRequest::Input(InputRequest::SetCursor(mouse, cursor)) => {
                self.screens.show_cursor(mouse, cursor);
                Ok(())
            }
            PlatformRequest::FrameDemand(surface, demand) => {
                self.screens.report_frame_demand(surface, demand)
            }
            PlatformRequest::Clipboard(request) => Ok(self.clipboard.execute(request, reports)?),
            PlatformRequest::TextInput(request) => {
                self.screens.change_text_session(request, reports)
            }
            PlatformRequest::DragSource(request) => {
                (self.drags).execute_source(request, &mut self.screens, reports)
            }
            PlatformRequest::DragTarget(request) => {
                Ok(self.drags.execute_target(request, reports)?)
            }
            PlatformRequest::Accessibility(request) => self.screens.change_accessibility(request),
            unsupported => Err(AospError::Unsupported(Box::new(unsupported))),
        }
    }
}
