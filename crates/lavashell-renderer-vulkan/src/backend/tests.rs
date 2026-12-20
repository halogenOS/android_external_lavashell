// SPDX-License-Identifier: GPL-3.0-only
use super::{HeadlessBackend, VulkanBackend};
use crate::Error;
use crate::vulkan::{HeadlessPresentation, PendingScene, SceneSource, VulkanRenderer};
use lavashell_actor::{Closed, Merge, MergeEffect, mailbox};
use lavashell_core::prelude::ScaledViewport;
use lavashell_platform::{
    Backend, ExportedAccess, ExportedBacking, ExportedFormat, ExportedSurfaceCommand,
    ExportedSurfaceEvent, ExportedSurfaceQueue, ExportedSurfaceQueueClosed, ExportedSurfaceRefusal,
    ExportedSurfaceService, ExportedSurfaceSpec, ExportedSurfaces, RendererBackend, RendererSetup,
    RendererStart, SurfaceRenderer,
};
use lavashell_renderer::text::TextConfiguration;
use lavashell_renderer::{
    DamageMode, FrameTiming, PacketCaching, SystemFonts, create_unregistered_fonts,
};
use lavashell_store::Store;
use lavashell_test_platform_stand_ins::NoControl;
use std::num::{NonZeroU8, NonZeroU32};
use std::sync::Arc;
use std::time::Duration;

struct EmptyScene;

impl SceneSource for EmptyScene {
    fn next_deadline(&self) -> Duration {
        Duration::ZERO
    }

    fn produce(
        &mut self,
        _: &mut VulkanRenderer,
        _: Duration,
        _: ScaledViewport,
    ) -> Result<Option<PendingScene>, Error> {
        Ok(None)
    }
}

#[test]
fn a_backend_shows_a_scene_only_once_one_is_set() {
    let backend = HeadlessBackend::without_surfaces(Arc::new(Store::default()));
    assert!(!backend.shows_scene());
    let with_scene = backend.with_scene(Box::new(|| Box::new(EmptyScene)));
    assert!(with_scene.shows_scene());
}

struct ReceivedEvent(ExportedSurfaceEvent);

impl Merge for ReceivedEvent {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

struct ReceivedReply(Result<lavashell_platform::ExportedSurface, ExportedSurfaceRefusal>);

impl Merge for ReceivedReply {
    type Key = ();

    fn effect(&self) -> MergeEffect<()> {
        MergeEffect::Appends
    }
}

#[derive(Debug, thiserror::Error)]
enum ExportedTestError {
    #[error("cannot start renderer")]
    Start(#[from] crate::StartError<crate::DmaBufStreamError>),
    #[error("channel closed")]
    Closed(#[from] Closed),
    #[error("exported surface queue closed")]
    QueueClosed(#[from] ExportedSurfaceQueueClosed),
    #[error("create refused: {0:?}")]
    Refused(ExportedSurfaceRefusal),
    #[error("no create reply arrived")]
    MissingReply,
}

fn start_exported_renderer(
    queue: ExportedSurfaceQueue,
) -> Result<crate::RendererState<NoControl, crate::DmaBufStreams>, ExportedTestError> {
    let mut store = Store::default();
    lavashell_renderer::register::register(&mut store);
    lavashell_draw_vulkan::register::register(&mut store);
    let backend = VulkanBackend::with_exported_surfaces(
        HeadlessPresentation::without_surfaces(),
        Arc::new(store),
    );
    let mut cache_writers = lavashell_platform::CacheOutlets::default();
    if let Some(outlet) = crate::test_presenting::shared_pipeline_cache_outlet() {
        cache_writers.set(lavashell_platform::CacheEntry::PipelineCache, outlet);
    }
    let setup = RendererSetup {
        fonts: create_unregistered_fonts(SystemFonts::default()),
        text: TextConfiguration::QUARTER_PIXEL,
        frame_timing: FrameTiming::Off,
        damage: DamageMode::Tracked,
        packet_caching: PacketCaching::Enabled,
        cache_store: None,
        cache_writers,
        exported_surfaces: Some(queue),
        gpu_progress: None,
    };
    Ok(backend.start(&setup, RendererStart::Initial)?)
}

struct CreatedCpuSurface {
    stream: lavashell_core::image::StreamId,
    events: lavashell_actor::Receiver<ReceivedEvent>,
}

fn create_cpu_surface(
    exporter: &ExportedSurfaces,
    renderer: &mut crate::RendererState<NoControl, crate::DmaBufStreams>,
) -> Result<CreatedCpuSurface, ExportedTestError> {
    let (events_tx, events_rx) = mailbox();
    let (reply_tx, reply_rx) = mailbox();
    exporter.send(ExportedSurfaceCommand::Create {
        spec: ExportedSurfaceSpec {
            width: NonZeroU32::MIN.saturating_add(15),
            height: NonZeroU32::MIN.saturating_add(15),
            format: ExportedFormat::Rgba8,
            access: ExportedAccess::Cpu,
            buffers: NonZeroU8::MIN,
            allowed_modifiers: None,
            guest_render_node: None,
        },
        events: events_tx.outlet(ReceivedEvent),
        reply: reply_tx.outlet(ReceivedReply),
    })?;
    assert_eq!(
        renderer.service_exported_surfaces(),
        ExportedSurfaceService::Serviced
    );
    let mut replies = reply_rx.take_arrived()?;
    let created = replies
        .pop()
        .ok_or(ExportedTestError::MissingReply)?
        .0
        .map_err(ExportedTestError::Refused)?;
    let ExportedBacking::DmaBuf { buffers, .. } = created.backing;
    assert_eq!(buffers.len(), 1);
    Ok(CreatedCpuSurface {
        stream: created.stream,
        events: events_rx,
    })
}

#[test]
fn taking_streams_for_device_replacement_reports_surface_loss() -> Result<(), ExportedTestError> {
    let (exporter, queue) = ExportedSurfaces::channel();
    let mut renderer = start_exported_renderer(queue)?;
    let created = create_cpu_surface(&exporter, &mut renderer)?;
    renderer.take_streams();
    let events = created.events.take_arrived()?;
    assert!(events.iter().any(|received| matches!(
        &received.0,
        ExportedSurfaceEvent::Lost { stream: lost } if *lost == created.stream
    )));
    Ok(())
}

#[test]
fn dropping_the_renderer_closes_exported_surface_event_channels() -> Result<(), ExportedTestError> {
    let (exporter, queue) = ExportedSurfaces::channel();
    let mut renderer = start_exported_renderer(queue)?;
    let created = create_cpu_surface(&exporter, &mut renderer)?;
    drop(renderer);
    assert!(matches!(created.events.take_arrived(), Err(Closed)));
    Ok(())
}
