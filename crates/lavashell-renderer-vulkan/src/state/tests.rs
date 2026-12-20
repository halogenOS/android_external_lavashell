// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestError;
use crate::{Error, ForeignImport, HeadlessPresentation};
use lavashell_actor::{DrainReceiver, DrainSender, drain_queue};
use lavashell_core::color::Gamut;
use lavashell_core::output::{HdrMetadata, OutputProfile, Precision};
use lavashell_core::prelude::{
    Brush, Color, Density, Dp, DpExt, DrawCommand, FrameTime, PixelScale, Presented, Rect,
    ScaledViewport, SceneTree, Size, Viewport,
};
use lavashell_core::surface::SurfaceChange;
use lavashell_draw::{CanvasBackend, OutputColorSpace, PathData, WorkingImage, WorkingPixel};
use lavashell_ids::IdsExhausted;
use lavashell_platform::{CommitOutcome, FrameOutcome, SurfaceAlpha};
use lavashell_renderer::text::TextConfiguration;
use lavashell_renderer::{
    FrameDevice, FrameRequest, PacketCaching, StreamFrames, SurfaceContents as PlannedContents,
    SurfacePaint, create_unregistered_fonts,
};
use lavashell_test_draw_reference::{
    ExternalPixels, HostTarget, ReferenceBackend, ReferencePrecision, ReferencePrograms,
    WriteCounts, register_reference_program,
};
use lavashell_test_fixtures::{
    StretchReference, issued_surface_id, stretch_sample_point, tree_with_leaf,
};
use lavashell_test_platform_stand_ins::NoControl;
use lavashell_test_vulkan::HeadlessWindow;
use std::convert::Infallible;
use std::sync::Arc;

mod captured_frames;
mod draw_failures;
mod foreign_streams;
mod gradient_strokes;
mod png_export;
mod scale;
mod scene_image;
mod shader_fills;
mod shaped_layers;
mod stretch;

const WORKING_STEP_PER_WRITE: f64 = 1.0 / 1024.0;

const CLEAR_AND_FILL_WRITES: f64 = 2.0;

pub(super) fn surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(0)
}

const WIDTH: u32 = 40;

const HEIGHT: u32 = 30;

const WHITE_SQUARE_SIDE: u32 = 10;

pub(super) fn viewport() -> Viewport {
    let size = Size::new(Dp::new(f64::from(WIDTH)), Dp::new(f64::from(HEIGHT)));
    Viewport::new(size, Density::ONE)
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
    Prepare(Viewport),
    BeforePresent(Viewport),
    AfterPresent(FrameOutcome),
    ImportStreams,
    ReleaseStreams,
    CommitState(SurfaceState),
}

#[derive(Clone)]
struct EventRecorder(DrainSender<Event>);

impl EventRecorder {
    fn push(&self, event: Event) {
        drop(self.0.send(event));
    }
}

pub(super) struct RecordedEvents {
    sender: DrainSender<Event>,
    receiver: DrainReceiver<Event>,
}

impl Default for RecordedEvents {
    fn default() -> Self {
        let (sender, receiver) = drain_queue();
        Self { sender, receiver }
    }
}

impl RecordedEvents {
    fn recorder(&self) -> EventRecorder {
        EventRecorder(self.sender.clone())
    }

    fn take(&self) -> Vec<Event> {
        let mut drained = Vec::new();
        self.receiver.drain(&mut drained);
        drained
    }
}

pub(super) struct RecordingControl {
    events: EventRecorder,
}

impl SurfaceControl for RecordingControl {
    type Error = Infallible;
    type Message = Infallible;

    fn receive(&mut self, message: Infallible) {
        match message {}
    }

    fn prepare(&mut self, frame: &PresentFrame) -> Result<(), Infallible> {
        self.events
            .push(Event::Prepare(frame.scaled_viewport.viewport));
        Ok(())
    }

    fn before_present(&mut self, frame: &PresentFrame) {
        self.events
            .push(Event::BeforePresent(frame.scaled_viewport.viewport));
    }

    fn after_present(&mut self, outcome: FrameOutcome) {
        self.events.push(Event::AfterPresent(outcome));
    }

    fn commit_state(&mut self, state: &SurfaceState) -> Result<CommitOutcome, Infallible> {
        self.events.push(Event::CommitState(state.clone()));
        Ok(CommitOutcome::AwaitsFrame)
    }
}

struct FailingStreams {
    events: EventRecorder,
}

impl StreamBackend for FailingStreams {
    type Gpu = VulkanRenderer;
    type Import = ForeignImport;
    type Error = Error;

    fn draw<T>(
        &mut self,
        gpu: &mut Self::Gpu,
        painter: &mut Painter,
        _: Presented<'_>,
        draw: impl FnOnce(FrameDevice<'_, Self::Gpu, Self::Import>) -> T,
    ) -> (T, Result<(), Error>) {
        self.events.push(Event::ImportStreams);
        let drawn = draw(FrameDevice {
            gpu,
            painter,
            streams: &StreamFrames::default(),
            imports: Vec::new(),
        });
        self.events.push(Event::ReleaseStreams);
        let device_lost = lavashell_vulkan::Error::Submit(ash::vk::Result::ERROR_DEVICE_LOST);
        (drawn, Err(Error::SignalRelease(device_lost)))
    }
}

impl RendererStreams for FailingStreams {
    type Carried = ();

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}
}

pub(super) fn setup_without_cache() -> RendererSetup {
    RendererSetup {
        fonts: create_unregistered_fonts(lavashell_renderer::SystemFonts::default()),
        text: TextConfiguration::QUARTER_PIXEL,
        frame_timing: lavashell_renderer::FrameTiming::Off,
        damage: DamageMode::Tracked,
        packet_caching: PacketCaching::Enabled,
        cache_store: None,
        cache_writers: lavashell_platform::CacheOutlets::default(),
        exported_surfaces: None,
        gpu_progress: None,
    }
}

pub(super) fn setup() -> RendererSetup {
    let mut cache_writers = lavashell_platform::CacheOutlets::default();
    if let Some(outlet) = crate::test_presenting::shared_pipeline_cache_outlet() {
        cache_writers.set(CacheEntry::PipelineCache, outlet);
    }
    RendererSetup {
        cache_writers,
        ..setup_without_cache()
    }
}

pub(super) fn registered() -> Store {
    let mut registered = Store::default();
    lavashell_renderer::register::register(&mut registered);
    lavashell_draw_vulkan::register::register(&mut registered);
    register_reference_program::<lavashell_renderer::StretchProgram>(
        &mut registered,
        |parameters, _no_elements, site| {
            let sampled = stretch_sample_point(
                StretchReference {
                    local_from_device: parameters.local_from_device,
                    device_from_local: parameters.device_from_local,
                    origin: parameters.origin,
                    size: parameters.size,
                    stretch: parameters.stretch,
                    sample_min: parameters.sample_min,
                    sample_max: parameters.sample_max,
                },
                site.local()?,
            )?;
            Ok(site.input_at(sampled)?)
        },
    );
    registered
}

fn state() -> Result<RendererState<RecordingControl>, TestError> {
    Ok(RendererState::new(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
    )?)
}

fn attach(events: &RecordedEvents) -> Result<Attach<RecordingControl, VulkanWindow>, IdsExhausted> {
    Ok(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: RecordingControl {
            events: events.recorder(),
        },
    })
}

pub(super) fn attach_recording<S: RendererStreams>(
    state: &mut RendererState<RecordingControl, S>,
    events: &RecordedEvents,
) -> Result<(), TestError> {
    state.attach(attach(events)?)?;
    Ok(())
}

const fn scaled_viewport(viewport: Viewport) -> ScaledViewport {
    ScaledViewport {
        viewport,
        scale: PixelScale::SQUARE,
    }
}

pub(super) fn frame(sequence: u64, state: &SurfaceState) -> PresentFrame<'_> {
    PresentFrame {
        time: FrameTime {
            sequence,
            ..FrameTime::default()
        },
        scaled_viewport: scaled_viewport(viewport()),
        present_at: None,
        state,
    }
}

pub(super) fn scene() -> Result<SceneSnapshot, TestError> {
    let side = Dp::new(f64::from(WHITE_SQUARE_SIDE));
    let fill = DrawCommand::Fill {
        shape: Rect::new(0.dp(), 0.dp(), side, side).into(),
        brush: Brush::Solid(Color::WHITE),
    };
    Ok(tree_with_leaf([fill])?.snapshot())
}

fn pixels_unlike(
    working: &WorkingImage,
    expected: WorkingPixel,
    inside: impl Fn(u32, u32) -> bool,
) -> Vec<(u32, u32)> {
    (working.extent().pixels())
        .filter(|&(x, y)| inside(x, y))
        .filter(|&(x, y)| {
            (working.pixel(x, y).channels().into_iter())
                .zip(expected.channels())
                .any(|(drawn, expected)| {
                    (drawn - expected).abs()
                        > WORKING_STEP_PER_WRITE * CLEAR_AND_FILL_WRITES * expected.abs().max(1.0)
                })
        })
        .collect()
}

struct ReferenceFrame {
    working: WorkingImage,
    writes: WriteCounts,
}

struct ReferenceRequest<'a> {
    setup: &'a RendererSetup,
    scaled_viewport: ScaledViewport,
    snapshot: &'a SceneSnapshot,
    streams: &'a StreamFrames,
    external: ExternalPixels,
    outline: Option<PathData>,
}

impl ReferenceRequest<'_> {
    fn render(self) -> Result<ReferenceFrame, TestError> {
        let store = registered();
        let mut painter = self.setup.painter(&store)?;
        let programs = ReferencePrograms::registered_in(&store)?;
        let request = FrameRequest {
            surface: surface()?,
            scaled_viewport: self.scaled_viewport,
            time: FrameTime::default(),
            snapshot: self.snapshot,
            scene: None,
            streams: self.streams,
        };
        let mut paint = SurfacePaint::new(DamageMode::Whole, self.outline);
        let plan = painter.plan_frame(&mut paint, request, || {
            Ok::<_, Infallible>(PlannedContents::Outdated)
        })?;
        let mut target = HostTarget::new(plan.extent(), OutputColorSpace::WorkingRgba16F);
        *target.external_mut() = self.external;
        let completed =
            ReferenceBackend::with_programs(ReferencePrecision::WorkingRgba16F, programs)
                .execute_plan(&mut target, plan)?;
        assert_eq!(completed.metrics.pass_count, plan.passes().len());
        Ok(ReferenceFrame {
            working: target.working().clone(),
            writes: WriteCounts::of(plan)?,
        })
    }
}

fn pixels_beyond_the_reference(
    drawn: &WorkingImage,
    reference: &ReferenceFrame,
) -> Vec<(u32, u32)> {
    (drawn.extent().pixels())
        .filter(|&(x, y)| {
            let writes = f64::from(reference.writes.at(x, y));
            (drawn.pixel(x, y).channels().into_iter())
                .zip(reference.working.pixel(x, y).channels())
                .any(|(drawn, reference)| {
                    (drawn - reference).abs()
                        > WORKING_STEP_PER_WRITE * writes * reference.abs().max(1.0)
                })
        })
        .collect()
}

#[test]
fn each_shown_draw_prepares_requests_and_reports_its_present_in_order() -> Result<(), TestError> {
    let events = RecordedEvents::default();
    let mut state = state()?;
    attach_recording(&mut state, &events)?;
    let snapshot = scene()?;
    let surface_state = SurfaceState::default();
    for sequence in [1, 2] {
        let frame = frame(sequence, &surface_state);
        assert_eq!(
            state.draw(surface()?, frame, &snapshot)?.outcome,
            FrameOutcome::Shown
        );
        assert_eq!(
            events.take(),
            [
                Event::Prepare(frame.scaled_viewport.viewport),
                Event::BeforePresent(frame.scaled_viewport.viewport),
                Event::AfterPresent(FrameOutcome::Shown),
            ]
        );
    }
    Ok(())
}

#[test]
fn a_draw_at_an_empty_size_reports_an_empty_surface_without_presenting() -> Result<(), TestError> {
    let events = RecordedEvents::default();
    let mut state = state()?;
    attach_recording(&mut state, &events)?;
    let surface_state = SurfaceState::default();
    let empty = Viewport::new(Size::new(Dp::new(0.0), Dp::new(0.0)), Density::ONE);
    let frame = PresentFrame {
        scaled_viewport: ScaledViewport {
            viewport: empty,
            scale: PixelScale::SQUARE,
        },
        ..frame(1, &surface_state)
    };
    assert_eq!(
        state.draw(surface()?, frame, &scene()?)?.outcome,
        FrameOutcome::EmptySurface
    );
    assert_eq!(
        events.take(),
        [
            Event::Prepare(empty),
            Event::AfterPresent(FrameOutcome::EmptySurface),
        ]
    );
    Ok(())
}

#[test]
fn a_surface_attaches_once_and_draws_no_more_once_retired() -> Result<(), TestError> {
    let events = RecordedEvents::default();
    let mut state = state()?;
    attach_recording(&mut state, &events)?;
    let twice = state.attach(attach(&events)?);
    assert!(
        matches!(twice, Err(failed) if matches!(failed.error, StateError::AttachedTwice(attached) if attached == surface()?))
    );
    assert!(state.retire(surface()?).is_some());
    let drawn = state.draw(surface()?, frame(1, &SurfaceState::default()), &scene()?);
    assert!(matches!(
        drawn,
        Err(DrawError::Frame(FrameError::State(StateError::UnknownSurface(unknown))))
            if unknown == surface()?
    ));
    Ok(())
}

#[test]
fn streams_surround_the_present_and_fail_with_the_drawn_frame() -> Result<(), TestError> {
    let events = RecordedEvents::default();
    let streams = FailingStreams {
        events: events.recorder(),
    };
    let presentation = HeadlessPresentation::with_surfaces();
    let mut state = RendererState::with_streams(
        &presentation,
        &registered(),
        &setup(),
        RendererStart::Initial,
        None,
        |_| Ok(streams),
    )?;
    attach_recording(&mut state, &events)?;
    let surface_state = SurfaceState::default();
    let frame = frame(1, &surface_state);
    let drawn = state.draw(surface()?, frame, &scene()?);
    assert!(matches!(
        drawn,
        Err(DrawError::StreamsOfShownFrame {
            drawn,
            streams,
        }) if drawn.outcome == FrameOutcome::Shown && matches!(*streams, Error::SignalRelease(_))
    ));
    assert_eq!(
        events.take(),
        [
            Event::Prepare(frame.scaled_viewport.viewport),
            Event::ImportStreams,
            Event::BeforePresent(frame.scaled_viewport.viewport),
            Event::AfterPresent(FrameOutcome::Shown),
            Event::ReleaseStreams,
        ]
    );
    Ok(())
}

#[test]
fn a_committed_state_goes_to_the_control_of_its_surface_without_a_draw() -> Result<(), TestError> {
    let events = RecordedEvents::default();
    let mut state = state()?;
    attach_recording(&mut state, &events)?;
    let mut committed = SurfaceState::default();
    committed.apply(SurfaceChange::InputRegion(Some(Vec::new())));
    let outcome = state.commit_state(surface()?, &committed)?;
    assert_eq!(outcome, CommitOutcome::AwaitsFrame);
    assert_eq!(events.take(), [Event::CommitState(committed.clone())]);
    let unattached = issued_surface_id(1)?;
    let unknown = state.commit_state(unattached, &committed);
    assert!(matches!(
        unknown,
        Err(CommitError::State(StateError::UnknownSurface(refused))) if refused == unattached
    ));
    Ok(())
}

#[test]
fn a_reattachment_carries_every_setting_the_surface_had() -> Result<(), TestError> {
    let events = RecordedEvents::default();
    let mut state = state()?;
    let output = OutputRequest::new(OutputProfile::Hdr10, Precision::Ten);
    let metadata = HdrMetadata {
        mastering_gamut: Gamut::Rec2020,
        max_luminance: 1000.0,
        min_luminance: 0.01,
        max_content_light_level: 800.0,
        max_frame_average_light_level: 400.0,
    };
    state.attach(Attach {
        alpha: SurfaceAlpha::Transparent,
        output,
        hdr_metadata: Some(metadata),
        ..attach(&events)?
    })?;
    let settings: Vec<_> = (state.into_reattachments().into_iter())
        .map(|Reattach { attach, .. }| {
            let Attach {
                surface,
                alpha,
                output,
                hdr_metadata,
                ..
            } = attach;
            (surface, alpha, output, hdr_metadata)
        })
        .collect();
    let attached = (
        surface()?,
        SurfaceAlpha::Transparent,
        output,
        Some(metadata),
    );
    assert_eq!(settings, [attached]);
    Ok(())
}

#[test]
fn begin_shutdown_drains_in_flight_surface_via_fence_waiter_and_emits_retired()
-> Result<(), TestError> {
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let progress = Outlet::new(move |()| match wake_tx.send(()) {
        Ok(()) => Ok(()),
        Err(std::sync::mpsc::SendError(())) => Err(Closed),
    });
    let shutdown_setup = RendererSetup {
        gpu_progress: Some(progress),
        ..setup()
    };
    let events = RecordedEvents::default();
    let mut state = RendererState::new(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &shutdown_setup,
    )?;
    attach_recording(&mut state, &events)?;
    let drawn = state.draw(surface()?, frame(1, &SurfaceState::default()), &scene()?)?;
    assert_eq!(drawn.outcome, FrameOutcome::Shown);

    let first = state.begin_shutdown();
    let mut retired = first.retired;
    let mut finished = first.finished;
    while !finished {
        wake_rx.recv()?;
        let progress = state.poll_shutdown();
        retired.extend(progress.retired);
        finished = progress.finished;
    }
    assert_eq!(retired, [surface()?]);
    assert_eq!(state.retiring_surfaces(), Vec::<SurfaceId>::new());
    drop(state);
    Ok(())
}

#[test]
fn detaching_a_surface_on_an_idle_renderer_wakes_and_completes_retirement() -> Result<(), TestError>
{
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    let progress = Outlet::new(move |()| match wake_tx.send(()) {
        Ok(()) => Ok(()),
        Err(std::sync::mpsc::SendError(())) => Err(Closed),
    });
    let idle_setup = RendererSetup {
        gpu_progress: Some(progress),
        ..setup()
    };
    let events = RecordedEvents::default();
    let mut state = RendererState::new(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &idle_setup,
    )?;
    attach_recording(&mut state, &events)?;
    let drawn = state.draw(surface()?, frame(1, &SurfaceState::default()), &scene()?)?;
    assert_eq!(drawn.outcome, FrameOutcome::Shown);

    assert!(state.retire(surface()?).is_some());
    let mut retired = state.retire_completed();
    while !state.retiring_surfaces().is_empty() {
        wake_rx.recv()?;
        retired.extend(state.retire_completed());
    }
    assert_eq!(state.retiring_surfaces(), Vec::<SurfaceId>::new());
    if !retired.is_empty() {
        assert_eq!(retired, [surface()?]);
    }
    drop(state);
    Ok(())
}

pub(super) fn stop_cache_writer(
    writer: &mut lavashell_platform::CacheWriter,
) -> lavashell_actor::JoinAttempt<Result<(), lavashell_actor::JoinError<Infallible>>> {
    writer.request_stop();
    loop {
        match writer.try_join() {
            lavashell_actor::JoinAttempt::Running => writer.wait_until_joinable(),
            ended => return ended,
        }
    }
}
