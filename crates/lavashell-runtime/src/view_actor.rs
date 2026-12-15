// SPDX-License-Identifier: GPL-3.0-only

mod actors;
#[cfg(unix)]
mod blocking;
mod error;
mod events;
mod facts;
mod frames;
mod hosted;
mod input;
mod layers;
mod open_surfaces;
mod outputs;
mod pacing;
mod panels;
mod reports;
mod stop;
mod surfaces;
mod text_input;
mod transfers;

pub use error::{Stopped, ViewError};
pub(crate) use frames::ComposedFrame;
pub(crate) use stop::{StopInputs, Stopping, ViewEnd, ViewStop};

use crate::controls_actor::ControlsOutput;
use crate::frame_work_hints::FrameWorkHintSessions;
use crate::input::InputRouter;
use crate::layers::Layers;
use crate::observers::Observers;
use crate::platform_facts::FactsInbox;
use crate::renderer_actor::{RendererOutput, RendererStopped};
use crate::run::{RunError, RuntimeSetup, SurfaceSetup};
use crate::run_end::RunEnd;
use crate::scene_pipeline::{BuilderReport, BuiltSurface};
use crate::scheduler::{Redraw, RedrawPolicy, SchedulerInput, SchedulerOutput};
use crate::session_lock::LockConfiguration;
use crate::start_failure::StartFailure;
use crate::stoppable_actor::StartedActors;
use crate::text_sessions::PublishedTextSessions;
use crate::view_actions::ActionQueue;
use crate::view_messages::ViewMessages;
use crate::window_requests::{WindowRequestRoute, route_window_request};
use actors::{ActorSetup, Actors};
use lavashell_actor::{ActorHome, Clock, Closed, Merge, MergeEffect, Outlet, Sender};
use lavashell_core::platform::PlatformFacts;
use lavashell_core::surface::SurfaceId;
use lavashell_platform::{
    Backend, Capability, FrameWorkHints, HostFacts, PlatformEvent, PlatformRequest,
    RenderedPlatform, Reports, SessionLockRequest,
};
use lavashell_renderer::SystemFonts;
use lavashell_renderer::text::Shaper;
use open_surfaces::OpenSurfaces;
use outputs::Outputs;
use pacing::FramePacing;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use transfers::Transfers;

pub(crate) enum ViewInput {
    Platform(PlatformEvent),
    Scheduler(SchedulerOutput),
    Renderer(RendererOutput),
    Controls(ControlsOutput),
    Builder(BuilderReport),
    SceneIntakeOpened,
    Messages,
    Facts,
    GuestArrival,
    Stopped(Stopped),
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum ViewKey {
    Platform(<PlatformEvent as Merge>::Key),
    SceneWake,
    SceneIntakeOpened,
    SchedulerWake,
    Messages,
    Facts,
    GuestArrival,
}

impl Merge for ViewInput {
    type Key = ViewKey;

    fn effect(&self) -> MergeEffect<ViewKey> {
        match self {
            Self::Platform(event) => event.effect().map(ViewKey::Platform),
            Self::Scheduler(SchedulerOutput::WakeAt(_)) => {
                MergeEffect::Overwrites(ViewKey::SchedulerWake)
            }
            Self::Renderer(RendererOutput::SceneWake(_)) => {
                MergeEffect::Overwrites(ViewKey::SceneWake)
            }
            Self::SceneIntakeOpened => MergeEffect::Overwrites(ViewKey::SceneIntakeOpened),
            Self::Messages => MergeEffect::Overwrites(ViewKey::Messages),
            Self::Facts => MergeEffect::Overwrites(ViewKey::Facts),
            Self::GuestArrival => MergeEffect::Overwrites(ViewKey::GuestArrival),
            Self::Scheduler(_)
            | Self::Renderer(_)
            | Self::Controls(_)
            | Self::Builder(_)
            | Self::Stopped(_) => MergeEffect::Appends,
        }
    }

    fn absorb(&mut self, later: Self) {
        match (self, later) {
            (Self::Platform(event), Self::Platform(later)) => event.absorb(later),
            (earlier, later) => *earlier = later,
        }
    }
}

pub(crate) struct StopNotice {
    inbox: Sender<ViewInput>,
    stopped: Stopped,
}

impl StopNotice {
    pub(crate) fn new(inbox: &Sender<ViewInput>, stopped: Stopped) -> Self {
        Self {
            inbox: inbox.clone(),
            stopped,
        }
    }
}

impl Drop for StopNotice {
    fn drop(&mut self) {
        if let Err(Closed) = self.inbox.offer(ViewInput::Stopped(self.stopped)) {
            log::debug!(
                "the views ended before receiving the notice that {}",
                self.stopped
            );
        }
    }
}

struct ActorOutlet<T> {
    outlet: Outlet<T>,
    _notice: StopNotice,
}

fn observer<T: 'static>(
    inbox: &Sender<ViewInput>,
    wrap: fn(T) -> ViewInput,
    stopped: Stopped,
) -> Box<dyn FnMut(T) -> Result<(), Closed> + Send> {
    let link = ActorOutlet {
        outlet: inbox.outlet(wrap),
        _notice: StopNotice::new(inbox, stopped),
    };
    Box::new(move |output| link.push(output))
}

impl<T> ActorOutlet<T> {
    fn push(&self, output: T) -> Result<(), Closed> {
        self.outlet.push(output)
    }
}

pub(crate) struct ViewActor<P: RenderedPlatform> {
    platform: PlatformFacts,
    surfaces: OpenSurfaces,
    built: BTreeMap<SurfaceId, Arc<BuiltSurface>>,
    layers: Layers,
    outputs: Outputs,
    actors: Actors<P>,
    shaper: Shaper,
    requests: Sender<PlatformRequest>,
    input: InputRouter,
    accessibility: bool,
    text_sessions: Option<PublishedTextSessions>,
    transfers: Transfers,
    action_queue: ActionQueue,
    messages: ViewMessages,
    facts: FactsInbox,
    observers: Observers,
    run_end: RunEnd,
    pacing: FramePacing,
    frame_work_hints: Option<FrameWorkHintSessions>,
    clock: Arc<dyn Clock>,
}

pub(crate) enum Next {
    Finished,
    WaitUntil(Option<Duration>),
}

pub(crate) struct ViewLinks<'a> {
    pub(crate) requests: Sender<PlatformRequest>,
    pub(crate) inbox: &'a Sender<ViewInput>,
    pub(crate) home: &'a ActorHome,
}

pub(crate) struct Connected<P: RenderedPlatform> {
    pub(crate) backend: Option<P::Backend>,
    pub(crate) host: HostFacts,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) frame_work_hints: Option<Arc<dyn FrameWorkHints>>,
}

impl<P: RenderedPlatform> ViewActor<P> {
    pub(crate) fn start(
        mut setup: RuntimeSetup,
        system_fonts: SystemFonts,
        offered: &BTreeSet<Capability>,
        connected: Connected<P>,
        links: ViewLinks<'_>,
    ) -> Result<Self, StartFailure<P>> {
        let ViewLinks {
            requests,
            inbox,
            home,
        } = links;
        let Connected {
            backend,
            host,
            clock,
            frame_work_hints,
        } = connected;
        let view_thread = frame_work_hints
            .as_ref()
            .and_then(|hints| hints.current_thread());
        setup.provide_sent_platform();
        let redraw = choose_redraw(&setup, (backend.as_ref()).is_some_and(Backend::shows_scene));
        let RuntimeSetup {
            platform,
            surfaces,
            layers_per_output,
            session_lock,
            renderer: renderer_choices,
            run_end,
            preference_overrides,
            input_filter,
            observers,
            watches,
            clipboard,
            action_queue,
            messages,
            facts,
            drags,
            hosted,
            exported_surfaces,
        } = setup;
        let renderer_setup = (renderer_choices.into_setup(system_fonts, exported_surfaces))
            .map_err(RunError::RegisterFonts)?;
        let shaper = Shaper::new(&renderer_setup.fonts).map_err(RunError::CreateShaper)?;
        let actor_setup = ActorSetup {
            backend,
            renderer: renderer_setup,
            redraw,
            frame_work_hints: frame_work_hints.clone(),
        };
        let actors = Actors::start(home, actor_setup, &clock, inbox)?;
        let renderer_thread = actors
            .renderer()
            .and_then(crate::renderer_actor::Renderer::thread);
        let frame_work_hints = frame_work_hints.map(|hints| {
            let compose_threads = view_thread
                .into_iter()
                .chain(actors.scene.threads().iter().copied())
                .collect();
            let render_threads = renderer_thread.into_iter().collect();
            FrameWorkHintSessions::new(hints, compose_threads, render_threads)
        });
        messages.wake_on_arrival(&inbox.outlet(|()| ViewInput::Messages));
        facts.wake_on_arrival(inbox.outlet(|()| ViewInput::Facts));
        hosted.wake_on_arrival(&inbox.outlet(|()| ViewInput::GuestArrival));
        let mut actor = Self {
            platform,
            surfaces: OpenSurfaces::new(&preference_overrides, offered, hosted),
            built: BTreeMap::new(),
            layers: Layers::new(layers_per_output),
            outputs: Outputs::new(host),
            actors,
            shaper,
            requests,
            input: InputRouter::new(input_filter),
            accessibility: offered.contains(&Capability::Accessibility),
            text_sessions: (offered.contains(&Capability::InputMethods))
                .then(PublishedTextSessions::default),
            transfers: Transfers::new(clipboard, drags, watches, &action_queue, offered),
            action_queue,
            messages,
            facts,
            observers,
            run_end,
            pacing: FramePacing::default(),
            frame_work_hints,
            clock,
        };
        match actor.open_setup_surfaces(surfaces, session_lock) {
            Ok(()) => Ok(actor),
            Err(error) => Err(StartFailure::after_starting(error, actor.into_started())),
        }
    }

    pub(crate) fn into_started(self) -> StartedActors {
        self.actors.into_started()
    }

    pub(crate) fn reports(
        &self,
        inbox: &Sender<ViewInput>,
    ) -> Result<Reports<P::Control, P::Backend>, RendererStopped> {
        self.actors.reports(inbox, Arc::clone(&self.clock))
    }

    pub(crate) fn step(&mut self) -> Result<Next, ViewError> {
        self.turn()?;
        if self.finished() {
            return Ok(Next::Finished);
        }
        for request in self.transfers.watches.take_requests() {
            self.request(PlatformRequest::Watch(request))?;
        }
        Ok(Next::WaitUntil(self.take_deadline()))
    }

    fn open_setup_surfaces(
        &mut self,
        surfaces: Vec<SurfaceSetup>,
        session_lock: Option<LockConfiguration>,
    ) -> Result<(), ViewError> {
        for surface in surfaces {
            match surface {
                SurfaceSetup::Window(window, view) => {
                    self.update_layers()?;
                    self.open_window(window, *view)?;
                }
                SurfaceSetup::Panel(layer) => self.layers.add(layer),
            }
        }
        self.update_layers()?;
        if let Some(configuration) = session_lock {
            self.start_lock(configuration)?;
        }
        Ok(())
    }

    fn turn(&mut self) -> Result<(), ViewError> {
        self.update_layers()?;
        self.update_panels()?;
        self.update_lock()?;
        self.render()?;
        self.publish_text_sessions()?;
        for request in self.surfaces.focus_grab_requests() {
            self.request(PlatformRequest::FocusGrab(request))?;
        }
        self.carry_out_window_requests()
    }

    fn carry_out_window_requests(&mut self) -> Result<(), ViewError> {
        for (surface, request) in self.surfaces.records().take_window_requests() {
            match route_window_request(surface, request, self.input.last_press(surface)) {
                Some(WindowRequestRoute::Platform(control)) => {
                    self.request(PlatformRequest::WindowControl(control))?;
                }
                Some(WindowRequestRoute::CloseSurface) => {
                    if let Some(destroy) = self.surfaces.close(surface) {
                        self.execute_surface_request(destroy)?;
                    }
                }
                None => {}
            }
        }
        Ok(())
    }

    pub(crate) fn handle_batch(&mut self, inputs: Vec<ViewInput>) -> Result<(), ViewError> {
        for input in inputs {
            self.handle(input)?;
            self.surfaces.records_mut().deliver_to_guests();
            self.surfaces.records_mut().provide_reported_locals();
        }
        Ok(())
    }

    fn handle(&mut self, input: ViewInput) -> Result<(), ViewError> {
        match input {
            ViewInput::Platform(event) => self.platform_event(event),
            ViewInput::Scheduler(output) => self.scheduler_output(output),
            ViewInput::Renderer(output) => self.renderer_output(output),
            ViewInput::Controls(output) => self.controls_output(output),
            ViewInput::Builder(report) => {
                self.scene_report(report);
                Ok(())
            }
            ViewInput::SceneIntakeOpened => {
                self.actors.scene.intake_opened();
                Ok(())
            }
            ViewInput::Messages => {
                self.messages.deliver();
                Ok(())
            }
            ViewInput::Facts => {
                self.provide_sent_platform();
                Ok(())
            }
            ViewInput::GuestArrival => Ok(()),
            ViewInput::Stopped(stopped) => Err(stopped.into()),
        }
    }

    pub(super) fn built_surface(&self, surface: SurfaceId) -> Arc<BuiltSurface> {
        self.built
            .get(&surface)
            .cloned()
            .unwrap_or_else(BuiltSurface::empty)
    }

    fn request(&self, request: PlatformRequest) -> Result<(), ViewError> {
        (self.requests.deliver(request)).map_err(|Closed| ViewError::Stopped(Stopped::Platform))
    }

    fn schedule(&self, input: SchedulerInput) {
        if let Err(Closed) = self.actors.scheduler.send(input) {
            log::debug!("the frame scheduler ended before it received an input of the views");
        }
    }

    fn take_deadline(&mut self) -> Option<Duration> {
        let now = self.clock.now();
        let exit = (self.run_end.exit_in(now)).and_then(|wait| now.checked_add(wait));
        exit.into_iter().chain(self.pacing.take_deadline(now)).min()
    }

    fn finished(&mut self) -> bool {
        let anything_open = self.layers.keeps_run_going()
            || self.outputs.keeps_run_going()
            || self.surfaces.records().any_open();
        (self.run_end).finished(self.clock.now(), anything_open)
    }

    pub(super) fn sync_frame_work_target(&mut self) {
        if let Some(refresh) = self.outputs.shortest_refresh_any()
            && let Some(hints) = &mut self.frame_work_hints
        {
            hints.set_target(refresh);
        }
    }

    fn start_lock(&mut self, configuration: LockConfiguration) -> Result<(), ViewError> {
        let outputs = self.outputs.start_lock(configuration)?;
        self.request(PlatformRequest::Lock(SessionLockRequest::Lock))?;
        for output in outputs {
            self.open_lock_surface(output)?;
        }
        Ok(())
    }
}

fn choose_redraw(setup: &RuntimeSetup, shows_scene: bool) -> RedrawPolicy {
    let observers = &setup.observers;
    let scene = if shows_scene {
        Redraw::Continuous
    } else {
        Redraw::OnChange
    };
    let display_timed = if observers.tick.is_some() || observers.frame.is_some() {
        Redraw::Continuous
    } else {
        scene
    };
    RedrawPolicy {
        display_timed,
        app_timed: scene,
    }
}

#[cfg(test)]
mod tests;
