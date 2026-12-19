// SPDX-License-Identifier: GPL-3.0-only
use super::{GESTURES, HOST_ANIMATION_SPEED, configuration, display, window};
use crate::display_frame_requests::{
    DisplayFrameRequests, NextFrameCallback, RequestedDisplayFrames, display_frame_requests,
};
use crate::host::{AospError, AospHostError};
use crate::settings::HostConfiguration;
use crate::tests::simulated::{
    AospBackend, AospHost, AospStreams, DisplayFrameDelivery, DisplaySurface, HostLink, HostScreen,
    NativeWindow, SIDE,
};
use crate::tests::{TestError, warnings};
use lavashell_core::geometry::ScaledViewport;
use lavashell_core::platform::ColorScheme;
use lavashell_core::prelude::{Color, Density, DpExt, Modifier};
use lavashell_core::reactive::State;
use lavashell_core::scene::tree::SceneSnapshot;
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::PathData;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_platform::{
    Attach, AttachError, Backend, Capability, CommitOutcome, Connection, Drawn, FrameOutcome,
    HostFacts, Platform, PlatformLinks, PresentFrame, Reattach, RendererBackend, RendererSetup,
    RendererStart, Reports, StreamTask, SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use lavashell_renderer_vulkan::VulkanWindow;
use lavashell_runtime::view_messages::{self, MessageSender};
use lavashell_runtime::window::Window;
use lavashell_runtime::{App, RunError, SetupError};
use lavashell_store::Store;
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::panic;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const BACKGROUND: Color = Color::WHITE;

struct DrawnInto {
    control: NativeWindow,
    viewport: ScaledViewport,
    presentation_time: Option<Duration>,
    frame_presentation: Duration,
    drawn_at: Instant,
}

struct DrawingBackend(mpsc::Sender<DrawnInto>);

impl Backend for DrawingBackend {
    type Surface = VulkanWindow;
    type Streams = AospStreams;

    fn shows_scene(&self) -> bool {
        false
    }
}

impl RendererBackend<NativeWindow> for DrawingBackend {
    type Renderer = DrawingRenderer;
    type StartError = Infallible;

    fn start(&self, _: &RendererSetup, _: RendererStart) -> Result<DrawingRenderer, Infallible> {
        Ok(DrawingRenderer {
            drawn_into: self.0.clone(),
            attached: BTreeMap::new(),
        })
    }

    fn start_error_is_device_lost(&self, error: &Infallible) -> bool {
        match *error {}
    }
}

struct AttachedWindow {
    window: NativeWindow,
    drawn_at: Option<ScaledViewport>,
}

struct DrawingRenderer {
    drawn_into: mpsc::Sender<DrawnInto>,
    attached: BTreeMap<SurfaceId, AttachedWindow>,
}

#[derive(Debug, thiserror::Error)]
enum DrawingError {
    #[error("the surface {0:?} has no window attached")]
    NoWindow(SurfaceId),
    #[error("the surface {0:?} was attached while it had a window")]
    AttachedTwice(SurfaceId),
}

impl NamesNextStep for DrawingError {
    fn next_step(&self) -> NextStep {
        NextStep::ReportTheFailure
    }
}

impl DrawingRenderer {
    fn attached(&self, surface: SurfaceId) -> Result<&AttachedWindow, DrawingError> {
        (self.attached.get(&surface)).ok_or(DrawingError::NoWindow(surface))
    }
}

impl SurfaceRenderer<NativeWindow, VulkanWindow, AospStreams> for DrawingRenderer {
    type Error = DrawingError;
    type DrawError = DrawingError;
    type CommitError = DrawingError;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<NativeWindow, VulkanWindow>,
    ) -> Result<(), Box<AttachError<DrawingError, NativeWindow, VulkanWindow>>> {
        if self.attached.contains_key(&attach.surface) {
            let error = DrawingError::AttachedTwice(attach.surface);
            return Err(AttachError::boxed(error, attach));
        }
        let attached = AttachedWindow {
            window: attach.control,
            drawn_at: None,
        };
        drop(self.attached.insert(attach.surface, attached));
        Ok(())
    }

    fn into_reattachments(self) -> Vec<Reattach<NativeWindow, VulkanWindow>> {
        Vec::new()
    }

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}

    fn retire(&mut self, surface: SurfaceId) -> Option<NativeWindow> {
        (self.attached.remove(&surface)).map(|attached| attached.window)
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut NativeWindow> {
        (self.attached.get_mut(&surface)).map(|attached| &mut attached.window)
    }

    fn set_outline(&mut self, surface: SurfaceId, _: Option<PathData>) -> Result<(), DrawingError> {
        self.attached(surface).map(|_drawn_without_an_outline| ())
    }

    fn run_on_streams(&mut self, _: StreamTask<AospStreams>) {}

    fn scene_deadline(&self) -> Option<Duration> {
        None
    }

    fn advance_scene(&mut self, _: ScaledViewport, _: Duration) -> Result<(), DrawingError> {
        Ok(())
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        _: &SceneSnapshot,
    ) -> Result<Drawn, DrawingError> {
        let attached = (self.attached.get_mut(&surface)).ok_or(DrawingError::NoWindow(surface))?;
        attached.drawn_at = Some(frame.scaled_viewport);
        let Ok(()) = attached.window.prepare(&frame);
        attached.window.before_present(&frame);
        let drawn = DrawnInto {
            control: attached.window.clone(),
            viewport: frame.scaled_viewport,
            presentation_time: attached.window.presentation_time(&frame.time),
            frame_presentation: frame.time.presentation,
            drawn_at: Instant::now(),
        };
        let _test_reads_no_more_frames = self.drawn_into.send(drawn);
        Ok(Drawn::unmeasured(FrameOutcome::Shown))
    }

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, DrawingError> {
        Ok(
            if self.attached(surface)?.drawn_at == Some(scaled_viewport) {
                SurfaceContents::Current
            } else {
                SurfaceContents::Outdated
            },
        )
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        _: &SurfaceState,
    ) -> Result<CommitOutcome, DrawingError> {
        self.attached(surface)
            .map(|_committed_without_a_control| CommitOutcome::Committed)
    }

    fn device_lost(&self) -> bool {
        false
    }

    fn has_finished_a_frame(&self) -> bool {
        false
    }
}

struct DrawnAosp {
    link: HostLink,
    display_frames: Option<DisplayFrameRequests>,
}

struct DrawnSetup {
    link: HostLink,
    drawn_into: mpsc::Sender<DrawnInto>,
    display_frames: Option<DisplayFrameRequests>,
}

impl Platform for DrawnAosp {
    type Setup = DrawnSetup;
    type Error = AospError;
    type Backend = DrawingBackend;
    type Control = NativeWindow;

    fn connect(
        DrawnSetup {
            link,
            drawn_into,
            display_frames,
        }: DrawnSetup,
    ) -> Result<Connection<Self>, AospError> {
        Ok(Connection {
            host: HostFacts {
                outputs: vec![link.main_screen()],
                reports_presentation: false,
            },
            clock: link.start_clock()?,
            backend: Some(DrawingBackend(drawn_into)),
            platform: Self {
                link,
                display_frames,
            },
        })
    }

    fn capabilities(&self) -> BTreeSet<Capability> {
        BTreeSet::new()
    }

    fn frame_work_hints(&self) -> Option<std::sync::Arc<dyn lavashell_platform::FrameWorkHints>> {
        None
    }

    fn serve(self, links: PlatformLinks<NativeWindow, DrawingBackend>) -> Result<(), AospError> {
        let PlatformLinks { reports, requests } = links;
        let Reports {
            view,
            scheduler,
            renderer,
            streams,
            clock,
        } = reports;
        let reports: Reports<NativeWindow, AospBackend> = Reports {
            view,
            scheduler,
            renderer,
            streams,
            clock,
        };
        (self.link).serve(PlatformLinks { reports, requests }, self.display_frames)
    }
}

#[derive(Debug, thiserror::Error)]
enum FirstFrameError {
    #[error("the app of the test could not add a window")]
    Setup(#[from] SetupError),
    #[error("the host of the test failed")]
    Host(#[from] AospHostError),
    #[error("the run of the test failed")]
    Run(#[from] RunError<DrawnAosp>),
    #[error("the app did not receive the background sent to it")]
    Message(#[from] view_messages::Error),
    #[error("the run ended before it drew into the awaited window")]
    NotDrawn,
    #[error("the warnings of the run could not be recorded")]
    Warnings(#[from] TestError),
    #[error("the run of the test never started")]
    NotRun,
    #[error("the host of the test does not draw at the frames of a display")]
    NoDisplayFrames,
    #[error("the stand-in display of the test cannot create the requests for its frames")]
    CreateRequestEvent(#[source] Errno),
    #[error("the stand-in display of the test cannot read the event that wakes it")]
    ReadRequestEvent(#[source] Errno),
    #[error("a frame was drawn without requesting the display frame after it, which {0:?}")]
    NoDisplayFrameRequested(NextFrameCallback),
    #[error("the channel of the test closed before delivering its next event")]
    Closed(#[from] mpsc::RecvError),
}

struct StandInDisplay {
    requested: RequestedDisplayFrames,
    delivery: DisplayFrameDelivery,
}

impl StandInDisplay {
    fn deliver_requested_frame(&mut self) -> Result<(), FirstFrameError> {
        match (self.requested.take_woken()).map_err(FirstFrameError::ReadRequestEvent)? {
            NextFrameCallback::Post => {
                self.delivery.deliver(self.requested.take_due(), None);
                Ok(())
            }
            unrequested @ (NextFrameCallback::AlreadyPosted | NextFrameCallback::Unneeded) => {
                Err(FirstFrameError::NoDisplayFrameRequested(unrequested))
            }
        }
    }
}

struct PhoneActivity {
    host: AospHost,
    screen: HostScreen,
    background: MessageSender<Color>,
    drawn_into: mpsc::Receiver<DrawnInto>,
    display: StandInDisplay,
}

impl PhoneActivity {
    fn configuration() -> HostConfiguration {
        configuration(ColorScheme::Light)
    }

    fn report_unchanged_settings(&self) -> Result<(), FirstFrameError> {
        self.screen.display_changed(display(Density::ONE));
        self.host.configuration_changed(Self::configuration());
        self.host.animation_speed_changed(HOST_ANIMATION_SPEED);
        Ok(self.background.send(BACKGROUND)?)
    }

    fn launch_cold(&mut self, surface: &DisplaySurface) -> Result<(), FirstFrameError> {
        self.screen.surface_created(window(surface));
        self.report_unchanged_settings()?;
        self.screen.surface_changed();
        self.await_frame_drawn_into(surface)
    }

    fn launch_hot(&mut self, surface: &DisplaySurface) -> Result<(), FirstFrameError> {
        self.report_unchanged_settings()?;
        self.screen.surface_created(window(surface));
        self.report_unchanged_settings()?;
        self.screen.surface_changed();
        self.await_frame_drawn_into(surface)
    }

    fn resize(&self, surface: &DisplaySurface, width: i32, height: i32) {
        surface.resize(width, height);
        self.screen.surface_changed();
    }

    fn await_frame_drawn_into(&mut self, surface: &DisplaySurface) -> Result<(), FirstFrameError> {
        let awaited = surface.window();
        self.await_drawn(|drawn| drawn.control.window == awaited)
    }

    fn await_frame_drawn_at_its_size(
        &mut self,
        surface: &DisplaySurface,
    ) -> Result<(), FirstFrameError> {
        let awaited = surface.window();
        let size = window(surface).size().map_err(TestError::from)?;
        self.await_drawn(|drawn| {
            drawn.control.window == awaited
                && drawn.viewport.buffer_size().is_ok_and(|at| at == size)
        })
    }

    fn await_drawn(&mut self, awaited: impl Fn(&DrawnInto) -> bool) -> Result<(), FirstFrameError> {
        for drawn in &self.drawn_into {
            self.display.deliver_requested_frame()?;
            if awaited(&drawn) {
                return Ok(());
            }
        }
        Err(FirstFrameError::NotDrawn)
    }
}

fn run_phone(
    before_run: impl FnOnce(&PhoneActivity),
    activity: impl FnOnce(&mut PhoneActivity) -> Result<(), FirstFrameError> + Send + 'static,
) -> Result<(), FirstFrameError> {
    let (host, screen) = AospHost::new(
        display(Density::ONE),
        PhoneActivity::configuration(),
        HOST_ANIMATION_SPEED,
    );
    let mut app = App::new();
    let shown = State::new(BACKGROUND);
    let changed = shown.clone();
    let background = app.on_message(move |color: Color| changed.set(color));
    let phone = Window::new("phone", "test.phone").size(SIDE.dp(), SIDE.dp());
    app.window(phone, move |ui| {
        ui.spacer(
            SIDE.dp(),
            SIDE.dp(),
            Modifier::new().background(shown.get()),
        );
    })?;
    let (drawn_into, drawn) = mpsc::channel();
    let (display_frames, requested) =
        display_frame_requests().map_err(FirstFrameError::CreateRequestEvent)?;
    let activity_host = host.clone();
    let (ran, activity_thread) = host.serve(|link| {
        let delivery = (link.display_frame_delivery()).ok_or(FirstFrameError::NoDisplayFrames)?;
        let mut phone_activity = PhoneActivity {
            host: activity_host,
            screen,
            background,
            drawn_into: drawn,
            display: StandInDisplay {
                requested,
                delivery,
            },
        };
        before_run(&phone_activity);
        let activity_thread = thread::spawn(move || activity(&mut phone_activity));
        let setup = DrawnSetup {
            link,
            drawn_into,
            display_frames: Some(display_frames),
        };
        let ran =
            lavashell_runtime::run::<DrawnAosp>(app, Store::default(), |_no_painter_reads_it| {
                setup
            });
        Ok::<_, FirstFrameError>((ran, activity_thread))
    })??;
    let launched = activity_thread
        .join()
        .unwrap_or_else(|panicked| panic::resume_unwind(panicked));
    ran?;
    launched
}

fn warnings_of_phone_run(
    before_run: impl FnOnce(&PhoneActivity),
    activity: impl FnOnce(&mut PhoneActivity) -> Result<(), FirstFrameError> + Send + 'static,
) -> Result<Vec<String>, FirstFrameError> {
    let mut ran = None;
    let warned = warnings(|| {
        ran = Some(run_phone(before_run, activity));
        Ok(())
    })?;
    ran.ok_or(FirstFrameError::NotRun)??;
    Ok(warned)
}

fn nothing_before_the_run(_activity: &PhoneActivity) {}

#[test]
fn a_static_view_is_drawn_into_the_window_of_a_cold_launch_without_a_display_frame()
-> Result<(), FirstFrameError> {
    let warned = warnings_of_phone_run(nothing_before_the_run, |activity| {
        activity.launch_cold(&DisplaySurface::new(SIDE, SIDE))
    })?;
    assert_eq!(warned, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_static_view_is_drawn_into_the_new_window_of_a_hot_launch_after_the_last_one_was_destroyed()
-> Result<(), FirstFrameError> {
    let warned = warnings_of_phone_run(nothing_before_the_run, |activity| {
        activity.launch_cold(&DisplaySurface::new(SIDE, SIDE))?;
        activity.screen.surface_destroyed();
        activity.launch_hot(&DisplaySurface::new(SIDE, SIDE))
    })?;
    assert_eq!(warned, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_window_shown_before_it_changes_is_drawn_at_its_changed_size_after_the_display_frame_its_first_frame_requested()
-> Result<(), FirstFrameError> {
    let surface = DisplaySurface::new(SIDE, SIDE);
    let created = window(&surface);
    let warned = warnings_of_phone_run(
        move |activity| activity.screen.surface_created(created),
        move |activity| {
            activity.await_frame_drawn_into(&surface)?;
            activity.resize(&surface, SIDE, SIDE / 2);
            activity.await_frame_drawn_at_its_size(&surface)
        },
    )?;
    assert_eq!(warned, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_resumed_window_is_drawn_at_its_changed_size_after_the_display_frame_its_first_frame_requested()
-> Result<(), FirstFrameError> {
    let warned = warnings_of_phone_run(nothing_before_the_run, |activity| {
        activity.launch_cold(&DisplaySurface::new(SIDE, SIDE))?;
        activity.screen.surface_destroyed();
        let resumed = DisplaySurface::new(SIDE, SIDE);
        activity.screen.surface_created(window(&resumed));
        activity.await_frame_drawn_into(&resumed)?;
        activity.resize(&resumed, SIDE, SIDE / 2);
        activity.await_frame_drawn_at_its_size(&resumed)
    })?;
    assert_eq!(warned, Vec::<String>::new());
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum HoldEvent {
    Demand(lavashell_core::frame::FrameDemand),
    Armed,
    Cancelled,
    Fired,
}

fn held_timer_app(events: mpsc::Sender<HoldEvent>) -> Result<App, SetupError> {
    use lavashell_core::geometry::Axis;
    use lavashell_core::platform::LONG_PRESS;
    use lavashell_core::prelude::{
        Arrangement, Dp, InteractionAppearance, InteractionState, ScrollState, StateStyles, Timer,
    };

    let scroll = ScrollState::new(Axis::Horizontal);
    let interaction = State::new(InteractionState::default());
    let armed = State::new(false);
    let fired = State::new(false);
    let mut app = App::new();
    app.window(Window::new("held timer", "test.held_timer"), move |ui| {
        let motion = ui.motion().clone();
        let timer: Timer = ui
            .state("hold-timer", || {
                let (interaction, armed, fired, events) = (
                    interaction.clone(),
                    armed.clone(),
                    fired.clone(),
                    events.clone(),
                );
                motion.timer(move || {
                    if armed.peek()
                        && interaction
                            .peek_with(|state| state.pointer.captured && state.pointer.active)
                    {
                        fired.set(true);
                        assert_eq!(events.send(HoldEvent::Fired), Ok(()));
                    }
                })
            })
            .peek();
        ui.scroll(
            scroll.clone(),
            Modifier::new().width(Dp::new(400.0)),
            |ui| {
                for index in 0..8 {
                    let mut cell = Modifier::new()
                        .size(Dp::new(100.0), Dp::new(64.0))
                        .on_activate(|_| {});
                    if index == 0 {
                        let styles = StateStyles::new(|state| {
                            if state.pointer.active {
                                InteractionAppearance::default()
                                    .tint(Color::WHITE.with_alpha(0.12), Dp::ZERO)
                            } else {
                                InteractionAppearance::default()
                            }
                        });
                        let fill = if fired.get() {
                            Color::WHITE.with_alpha(0.5)
                        } else {
                            Color::WHITE
                        };
                        cell = cell
                            .tag("cell0")
                            .background(fill)
                            .state_styles(styles)
                            .track_interaction(interaction.clone());
                    }
                    ui.layout(Arrangement::Overlay, cell, |ui| {
                        if index == 0 {
                            let (interaction, armed, timer, events) = (
                                interaction.clone(),
                                armed.clone(),
                                timer.clone(),
                                events.clone(),
                            );
                            ui.scoped("follow-hold", Modifier::new(), move |ui| {
                                let captured = interaction.with(|state| state.pointer.captured);
                                match (captured, armed.get()) {
                                    (true, false) => {
                                        timer.start(ui.local(&LONG_PRESS));
                                        armed.set(true);
                                        assert_eq!(events.send(HoldEvent::Armed), Ok(()));
                                    }
                                    (false, true) => {
                                        timer.cancel();
                                        armed.set(false);
                                        assert_eq!(events.send(HoldEvent::Cancelled), Ok(()));
                                    }
                                    _ => {}
                                }
                            });
                        }
                    });
                }
            },
        );
    })?;
    Ok(app)
}

fn finger_down(time: Duration, x: f64, y: f64) -> crate::input::MotionEvent {
    use crate::input::{MotionEvent, TouchAction, TouchPointer};
    use lavashell_core::prelude::{PointerKind, Px};
    use lavashell_core::view::InputTime;

    MotionEvent::touch(
        0,
        TouchAction::Down {
            time: InputTime(time),
            pointer: TouchPointer {
                id: 0,
                kind: PointerKind::Finger,
                x: Px::new(x),
                y: Px::new(y),
            },
        },
    )
}

fn finger_up(time: Duration, x: f64, y: f64) -> crate::input::MotionEvent {
    use crate::input::{MotionEvent, TouchAction, TouchPointer};
    use lavashell_core::prelude::{PointerKind, Px};
    use lavashell_core::view::InputTime;

    MotionEvent::touch(
        0,
        TouchAction::Up {
            time: InputTime(time),
            pointer: TouchPointer {
                id: 0,
                kind: PointerKind::Finger,
                x: Px::new(x),
                y: Px::new(y),
            },
        },
    )
}

fn finger_move(time: Duration, x: f64, y: f64) -> crate::input::MotionEvent {
    use crate::input::{MotionEvent, TouchAction, TouchPointer, TouchPositions};
    use lavashell_core::prelude::{PointerKind, Px};
    use lavashell_core::view::InputTime;

    MotionEvent::touch(
        0,
        TouchAction::Move {
            history: Vec::new(),
            current: TouchPositions {
                time: InputTime(time),
                pointers: vec![TouchPointer {
                    id: 0,
                    kind: PointerKind::Finger,
                    x: Px::new(x),
                    y: Px::new(y),
                }],
            },
        },
    )
}

#[test]
fn an_app_timed_on_change_surface_fires_a_motion_timer_while_touch_is_held_without_idle_gap()
-> Result<(), FirstFrameError> {
    use crate::HostDisplay;
    use lavashell_core::frame::{FrameDemand, FrameDueTimes};
    use lavashell_core::platform::LayoutDirection;
    use lavashell_core::prelude::Px;

    const INTERVAL: Duration = Duration::from_nanos(16_666_667);
    let first_frame = Duration::from_millis(100);
    let due_times = FrameDueTimes::new(INTERVAL, first_frame).map_err(TestError::from)?;
    let display = HostDisplay {
        width: Px::new(400.0),
        height: Px::new(200.0),
        density: Density::ONE,
        refresh: Some(INTERVAL),
    };
    let configuration = HostConfiguration {
        layout_direction: Some(LayoutDirection::LeftToRight),
        ..PhoneActivity::configuration()
    };
    let (host, screen, timeline) =
        AospHost::with_frame_timeline(display, configuration, HOST_ANIMATION_SPEED, first_frame)?;
    let (drawn_into, drawn) = mpsc::channel::<DrawnInto>();
    let (events_tx, events_rx) = mpsc::channel();
    let (display_frames, requested) =
        display_frame_requests().map_err(FirstFrameError::CreateRequestEvent)?;
    let host_for_driver = host.clone();

    let (ran, driver) = host.serve(move |link| {
        let app = held_timer_app(events_tx.clone())?;
        let surface = DisplaySurface::new(400, 200);
        let driver = thread::spawn(move || -> Result<Vec<HoldEvent>, mpsc::RecvError> {
            screen.app_timed_surface_created(window(&surface), due_times, move |demand| {
                if events_tx.send(HoldEvent::Demand(demand)).is_err() {
                    log::debug!("the test driver stopped reading frame demands");
                }
            });
            while events_rx.recv()? != HoldEvent::Demand(FrameDemand::Wanted) {}

            let mut now = first_frame;
            timeline.frame(now);
            assert!(drawn.recv()?.control.window == surface.window());
            assert_eq!(events_rx.recv()?, HoldEvent::Demand(FrameDemand::Idle));

            now += Duration::from_secs(2);
            screen.motion(finger_down(now, 50.0, 32.0));
            assert_eq!(events_rx.recv()?, HoldEvent::Demand(FrameDemand::Wanted));
            timeline.frame(now);
            assert_eq!(events_rx.recv()?, HoldEvent::Armed);
            assert!(drawn.recv()?.control.window == surface.window());

            let hold_until = now + GESTURES.long_press + INTERVAL * 2;
            now += INTERVAL;
            screen.motion(finger_move(now, 50.0, 42.0));
            while now <= hold_until {
                timeline.frame(now);
                now += INTERVAL;
            }
            assert_eq!(events_rx.recv()?, HoldEvent::Fired);
            assert!(drawn.recv()?.control.window == surface.window());
            assert_eq!(events_rx.recv()?, HoldEvent::Demand(FrameDemand::Idle));

            drop(screen);
            drop(host_for_driver);
            Ok(events_rx.into_iter().collect())
        });
        let setup = DrawnSetup {
            link,
            drawn_into,
            display_frames: Some(display_frames),
        };
        let ran =
            lavashell_runtime::run::<DrawnAosp>(app, Store::default(), |_no_painter_reads_it| {
                setup
            });
        Ok::<_, FirstFrameError>((ran, driver))
    })??;
    let remaining_events = driver
        .join()
        .unwrap_or_else(|panicked| panic::resume_unwind(panicked))?;
    ran?;
    drop(requested);
    assert_eq!(remaining_events, Vec::<HoldEvent>::new());
    Ok(())
}

fn press_timer_app(events: mpsc::Sender<HoldEvent>) -> Result<App, SetupError> {
    use lavashell_core::prelude::PointerPhase;

    const HOLD_DELAY: Duration = Duration::from_secs(10);

    let pressed = State::new(false);
    let mut app = App::new();
    let app_window = Window::new("app frames", "test.app_frames").size(SIDE.dp(), SIDE.dp());
    app.window(app_window, move |ui| {
        let motion = ui.motion().clone();
        let timer = ui
            .state("press-timer", || {
                let events = events.clone();
                motion.timer(move || {
                    assert_eq!(events.send(HoldEvent::Fired), Ok(()));
                })
            })
            .peek();
        let fill = if pressed.get() {
            Color::WHITE.with_alpha(0.5)
        } else {
            BACKGROUND
        };
        let pressed = pressed.clone();
        let events = events.clone();
        ui.spacer(
            SIDE.dp(),
            SIDE.dp(),
            Modifier::new()
                .background(fill)
                .on_pointer(move |input| match input.phase {
                    PointerPhase::Pressed => {
                        timer.start(HOLD_DELAY);
                        pressed.set(true);
                        assert_eq!(events.send(HoldEvent::Armed), Ok(()));
                    }
                    PointerPhase::Released => {
                        timer.cancel();
                        pressed.set(false);
                        assert_eq!(events.send(HoldEvent::Cancelled), Ok(()));
                    }
                    PointerPhase::Moved | PointerPhase::Cancelled => {}
                }),
        );
    })?;
    Ok(app)
}

#[test]
fn an_app_timed_surface_on_an_app_frames_host_draws_at_frame_time_and_becomes_idle()
-> Result<(), FirstFrameError> {
    use lavashell_core::frame::{FrameDemand, FrameDueTimes};

    const INTERVAL: Duration = Duration::from_nanos(16_666_667);
    let due_times = FrameDueTimes::new(INTERVAL, INTERVAL).map_err(TestError::from)?;
    let epoch = Instant::now();
    let (host, screen, frames) = AospHost::with_app_frames(
        display(Density::ONE),
        PhoneActivity::configuration(),
        HOST_ANIMATION_SPEED,
        epoch,
    );
    let (drawn_into, drawn) = mpsc::channel::<DrawnInto>();
    let (events_tx, events_rx) = mpsc::channel();
    let app = press_timer_app(events_tx.clone())?;
    let host_for_driver = host.clone();

    let (ran, driver) = host.serve(move |link| {
        assert!(link.display_frame_delivery().is_none());
        let surface = DisplaySurface::new(SIDE, SIDE);
        let driver = thread::spawn(move || -> Result<Vec<HoldEvent>, mpsc::RecvError> {
            let demand_events = events_tx;
            screen.app_timed_surface_created(window(&surface), due_times, move |demand| {
                if demand_events.send(HoldEvent::Demand(demand)).is_err() {
                    log::debug!("the test driver stopped reading frame demands");
                }
            });
            let first_demand = events_rx.recv()?;
            if first_demand == HoldEvent::Demand(FrameDemand::Idle) {
                assert_eq!(events_rx.recv()?, HoldEvent::Demand(FrameDemand::Wanted));
            } else {
                assert_eq!(first_demand, HoldEvent::Demand(FrameDemand::Wanted));
            }

            let requested_first = Instant::now();
            frames.frame();
            let first = drawn.recv()?;
            assert!(first.control.window == surface.window());
            assert!(first.drawn_at >= requested_first);
            assert!(first.frame_presentation >= INTERVAL);
            assert_eq!(first.presentation_time, Some(first.frame_presentation));
            assert!(!first.control.tracks_presentation());
            assert_eq!(events_rx.recv()?, HoldEvent::Demand(FrameDemand::Idle));

            let center = f64::from(SIDE) / 2.0;
            screen.motion(finger_down(epoch.elapsed(), center, center));
            assert_eq!(events_rx.recv()?, HoldEvent::Armed);
            assert_eq!(events_rx.recv()?, HoldEvent::Demand(FrameDemand::Wanted));

            let requested_second = Instant::now();
            frames.frame();
            let second = drawn.recv()?;
            assert!(second.control.window == surface.window());
            assert!(second.drawn_at >= requested_second);
            assert!(second.frame_presentation > first.frame_presentation);
            assert_eq!(second.presentation_time, Some(second.frame_presentation));
            assert!(!second.control.tracks_presentation());

            screen.motion(finger_up(epoch.elapsed(), center, center));
            assert_eq!(events_rx.recv()?, HoldEvent::Cancelled);

            let requested_third = Instant::now();
            frames.frame();
            let third = drawn.recv()?;
            assert!(third.control.window == surface.window());
            assert!(third.drawn_at >= requested_third);
            assert!(third.frame_presentation > second.frame_presentation);
            assert_eq!(third.presentation_time, Some(third.frame_presentation));
            assert_eq!(events_rx.recv()?, HoldEvent::Demand(FrameDemand::Idle));

            drop(frames);
            drop(screen);
            drop(host_for_driver);
            let remaining_events = events_rx.into_iter().collect();
            let remaining_draws = drawn.into_iter().count();
            assert_eq!(remaining_draws, 0);
            Ok(remaining_events)
        });
        let setup = DrawnSetup {
            link,
            drawn_into,
            display_frames: None,
        };
        let ran =
            lavashell_runtime::run::<DrawnAosp>(app, Store::default(), |_no_painter_reads_it| {
                setup
            });
        Ok::<_, FirstFrameError>((ran, driver))
    })??;
    let remaining_events = driver
        .join()
        .unwrap_or_else(|panicked| panic::resume_unwind(panicked))?;
    ran?;
    assert_eq!(remaining_events, Vec::<HoldEvent>::new());
    Ok(())
}
