// SPDX-License-Identifier: GPL-3.0-only

use super::extract::{ExtractedOverlay, OverlayCamera, extract_overlay, prepare_overlay_targets};
use super::frame::{SentFrame, StartOverlayScene};
use crate::Error;
use crate::texture_types::{color_space, image_description};
use crate::timings::{OverlayOutcome, OverlayTiming};
use crate::vulkan_host::{SharedDeviceRequest, SharedQueue, image_of, signal_on_queue};
use ash::vk;
use bevy::{
    core_pipeline::core_3d::graph::{Core3d, Node3d},
    prelude::*,
    render::{
        ExtractSchedule, RenderApp,
        extract_component::ExtractComponentPlugin,
        render_graph::{
            NodeRunError, RenderGraphContext, RenderGraphExt, RenderLabel, ViewNode, ViewNodeRunner,
        },
        renderer::{RenderContext, RenderQueue},
        view::ViewTarget,
    },
};
use lavashell_actor::Latest;
use lavashell_core::prelude::{PixelScale, PixelSize, ScaledViewport};
use lavashell_draw::{ThreadCpuClockError, ThreadCpuStamp};
use lavashell_error_chain::message_chain;
use lavashell_renderer::text::TextConfiguration;
use lavashell_renderer::{
    DamageMode, Fonts, FrameRequest, Painter, StreamFrames, SurfaceContents, SurfacePaint,
};
use lavashell_renderer_vulkan::EmbeddedVulkanRenderer;
use lavashell_store::Store;
use lavashell_vulkan::{
    Device, DeviceQueue, HostImage, HostOwnedImage, ImageDescription, ImageState, QueueFamily,
    Semaphore, SignaledSemaphore,
};
use std::{cell::RefCell, convert::Infallible, num::NonZeroUsize, sync::Arc, time::Duration};

pub struct LavashellOverlayPlugin {
    painting: OverlayPainting,
    records: Arc<Latest<OverlayOutcome>>,
}

#[derive(Clone)]
struct OverlayPainting {
    registered: Arc<Store>,
    fonts: Fonts,
    text: TextConfiguration,
}

impl LavashellOverlayPlugin {
    /// # Safety
    /// Disable `PipelinedRenderingPlugin` and never submit to the `RenderQueue` of Bevy from another
    /// thread. The render schedule must order every submission to that queue before or after the
    /// overlay node, for the lifetime of the app, including shutdown.
    #[must_use]
    pub unsafe fn new(
        registered: Arc<Store>,
        fonts: Fonts,
        text: TextConfiguration,
        records: Arc<Latest<OverlayOutcome>>,
    ) -> Self {
        Self {
            painting: OverlayPainting {
                registered,
                fonts,
                text,
            },
            records,
        }
    }
}

struct InstallOverlay {
    painting: OverlayPainting,
    records: Arc<Latest<OverlayOutcome>>,
    shared_device: SharedDeviceRequest,
}

impl Command<Result<(), Error>> for InstallOverlay {
    fn apply(self, world: &mut World) -> Result<(), Error> {
        // SAFETY: No type of wgpu proves that the submissions to a queue are serialized, so opening the shared device
        // needs that promise from the caller and has no safe form. The contract of `LavashellOverlayPlugin::new`
        // forbids submissions from other threads and orders the submissions of Bevy with the overlay node. Opening
        // the device refuses an app with pipelined rendering.
        let device = unsafe { self.shared_device.open(world) }?;
        let OverlayPainting {
            registered,
            fonts,
            text,
        } = &self.painting;
        let gpu =
            EmbeddedVulkanRenderer::new(&device, registered).map_err(Error::OverlayRenderer)?;
        let painter = Painter::new(registered, fonts, *text).map_err(Error::OverlayPainter)?;
        let ready = Semaphore::new(&device).map_err(Error::OverlayReadySemaphore)?;
        world.insert_non_send_resource(RefCell::new(GpuOverlay {
            painter,
            paint: SurfacePaint::new(DamageMode::Whole, None),
            streams: StreamFrames::default(),
            gpu,
            device,
            ready,
            hosted: Vec::new(),
            records: self.records,
        }));
        Ok(())
    }
}

impl Plugin for LavashellOverlayPlugin {
    fn build(&self, app: &mut App) {
        let world = app.world_mut();
        world.commands().queue(StartOverlayScene);
        world.flush();
        let _app_returned_for_chaining = app
            .add_plugins(ExtractComponentPlugin::<OverlayCamera>::default())
            .add_systems(PostUpdate, prepare_overlay_targets);
        let _render_app_returned_for_chaining = app
            .sub_app_mut(RenderApp)
            .add_systems(ExtractSchedule, extract_overlay)
            .add_render_graph_node::<ViewNodeRunner<OverlayNode>>(Core3d, OverlayLabel)
            .add_render_graph_edges(
                Core3d,
                (
                    Node3d::EndMainPassPostProcessing,
                    OverlayLabel,
                    Node3d::Upscaling,
                ),
            );
    }

    fn finish(&self, app: &mut App) {
        let install = InstallOverlay {
            painting: self.painting.clone(),
            records: Arc::clone(&self.records),
            shared_device: SharedDeviceRequest::of(app),
        };
        let world = app.sub_app_mut(RenderApp).world_mut();
        world.commands().queue(install);
        world.flush();
    }
}

const COLOR_TARGET: ImageState = ImageState::new(
    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    QueueFamily::Device,
);

struct GpuOverlay {
    painter: Painter,
    paint: SurfacePaint,
    streams: StreamFrames,
    gpu: EmbeddedVulkanRenderer,
    device: Arc<Device>,
    ready: Arc<Semaphore>,
    hosted: Vec<HostOwnedImage>,
    records: Arc<Latest<OverlayOutcome>>,
}

impl GpuOverlay {
    fn draw(
        &mut self,
        view: &ViewTarget,
        queue: &RenderQueue,
        device_queue: &mut DeviceQueue,
        flush_host: impl FnOnce(),
        frame: &ExtractedOverlay,
        sent: SentFrame,
    ) -> Result<OverlayTiming, Error> {
        let Self {
            painter,
            paint,
            streams,
            gpu,
            device,
            ready,
            hosted,
            ..
        } = self;
        let texture = view.main_texture();
        let color_space = color_space(texture.format())?;
        let image_count = forget_textures_left_behind(hosted, gpu, view)?;
        let hosted = hosted_image(hosted, device, texture)?;
        signal_on_queue(queue, ready.handle())?;
        let host_started = ThreadCpuStamp::now();
        flush_host();
        let host_flush = cpu_time_since(host_started);
        // SAFETY: Only wgpu knows when its submissions signal, and a signal added to the queue of wgpu has no type, so
        // the pending signal is a promise and has no safe form. `signal_on_queue` added the semaphore to the next
        // submission of wgpu, and `flush_host` made that submission on the shared queue. Only this overlay has the
        // semaphore. The draw of the previous frame waited on it in a submission before that signal, or the
        // `SignaledSemaphore` of that frame consumed the signal when it dropped.
        let ready = unsafe { SignaledSemaphore::assume(Arc::clone(ready)) };
        // SAFETY: wgpu's types do not prove the state of a texture or the order of the queue, so the host states are a
        // promise and have no safe form. `flush_host` moved the texture to `COLOR_TARGET` in the tracker of wgpu and
        // submitted those commands before the signal of `ready`, which makes their writes visible to the commands that
        // wait on it. The overlay node moves the texture on from `COLOR_TARGET` after this draw, in a later submission
        // on the same queue, as the contract of `LavashellOverlayPlugin::new` requires.
        let image = unsafe { HostImage::new(hosted, COLOR_TARGET, COLOR_TARGET, ready) };
        let started = ThreadCpuStamp::now();
        let extent = PixelSize::new(texture.width(), texture.height());
        let scale = PixelScale::filling(sent.viewport, extent).map_err(Error::OverlayScale)?;
        let request = FrameRequest {
            surface: frame.surface,
            scaled_viewport: ScaledViewport {
                viewport: sent.viewport,
                scale,
            },
            time: sent.timing,
            snapshot: &frame.built.scene,
            scene: None,
            streams,
        };
        let replaced_by_the_host = || Ok::<_, Infallible>(SurfaceContents::Unpreserved);
        let plan = (painter.plan_frame(paint, request, replaced_by_the_host))
            .map_err(Error::OverlayPlan)?;
        let completed = (gpu.draw(device_queue, image, color_space, image_count, plan))
            .map_err(Error::OverlayDraw)?;
        Ok(OverlayTiming {
            submit: cpu_time_since(started),
            host_flush,
            drawn: completed.metrics,
        })
    }

    fn report(&self, sequence: u64, result: Result<OverlayTiming, Error>) {
        if let Err(error) = &result {
            log::error!(
                "the Lavashell overlay was not drawn: {}",
                message_chain(error)
            );
        }
        self.records.publish(OverlayOutcome { sequence, result });
    }
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, RenderLabel)]
struct OverlayLabel;

#[derive(Default)]
struct OverlayNode;

impl ViewNode for OverlayNode {
    type ViewQuery = (&'static ViewTarget, &'static OverlayCamera);

    fn run<'w>(
        &self,
        _graph: &mut RenderGraphContext,
        context: &mut RenderContext<'w>,
        (target, OverlayCamera): (&'w ViewTarget, &'w OverlayCamera),
        world: &'w World,
    ) -> Result<(), NodeRunError> {
        let Some((frame, sent)) = world
            .get_resource::<ExtractedOverlay>()
            .and_then(|frame| Some((frame, frame.sent?)))
        else {
            return Ok(());
        };
        let Some(overlay) = world.get_non_send_resource::<RefCell<GpuOverlay>>() else {
            log::error!(
                "the Lavashell overlay was not drawn: the overlay renderer is not installed"
            );
            return Ok(());
        };
        let Ok(mut overlay) = overlay.try_borrow_mut() else {
            log::error!(
                "the Lavashell overlay was not drawn: the overlay renderer is already borrowed"
            );
            return Ok(());
        };
        let Some(shared_queue) = world.get_non_send_resource::<SharedQueue>() else {
            overlay.report(sent.sequence, Err(Error::SharedQueueMissing));
            return Ok(());
        };
        let mut device_queue = match shared_queue.try_borrow_mut() {
            Ok(queue) => queue,
            Err(error) => {
                overlay.report(sent.sequence, Err(error));
                return Ok(());
            }
        };
        let texture = target.main_texture();
        let queue = world.resource::<RenderQueue>();
        let flush_host = || flush_host_commands(context, texture, queue);
        let drawn = overlay.draw(target, queue, &mut device_queue, flush_host, frame, sent);
        overlay.report(sent.sequence, drawn);
        transition_texture(context, texture, wgpu::TextureUses::RESOURCE);
        Ok(())
    }
}

fn flush_host_commands(
    context: &mut RenderContext<'_>,
    texture: &wgpu::Texture,
    queue: &RenderQueue,
) {
    transition_texture(context, texture, wgpu::TextureUses::COLOR_TARGET);
    let pending = std::mem::replace(
        context,
        RenderContext::new(context.render_device().clone(), None),
    );
    let (commands, device, diagnostics) = pending.finish();
    *context = RenderContext::new(device, diagnostics);
    let _submission_ordered_by_queue = queue.submit(commands);
}

fn transition_texture(
    context: &mut RenderContext<'_>,
    texture: &wgpu::Texture,
    state: wgpu::TextureUses,
) {
    context.command_encoder().transition_resources(
        std::iter::empty(),
        std::iter::once(wgpu::TextureTransition {
            texture,
            selector: None,
            state,
        }),
    );
}

fn forget_textures_left_behind(
    hosted: &mut Vec<HostOwnedImage>,
    gpu: &mut EmbeddedVulkanRenderer,
    view: &ViewTarget,
) -> Result<NonZeroUsize, Error> {
    let main = image_of(view.main_texture())?;
    let other = image_of(view.main_texture_other())?;
    let held = [main, other];
    let left_behind = hosted.extract_if(.., |image| !held.contains(&image.handle()));
    if left_behind.count() > 0 {
        gpu.forget_host_images();
    }
    Ok(NonZeroUsize::MIN.saturating_add(usize::from(main != other)))
}

fn hosted_image<'hosted>(
    hosted: &'hosted mut Vec<HostOwnedImage>,
    device: &Arc<Device>,
    texture: &wgpu::Texture,
) -> Result<&'hosted HostOwnedImage, Error> {
    let handle = image_of(texture)?;
    if let Some(index) = (hosted.iter()).position(|image| image.handle() == handle) {
        return Ok(&hosted[index]);
    }
    let description = overlay_description(texture)?;
    // SAFETY: lavashell-vulkan cannot check an image that it did not create, so wrapping the image of a wgpu texture has
    // no safe form. `image_of` returned the image of a texture of the wgpu device that `device` borrows, and wgpu
    // creates its images with exclusive sharing. `overlay_description` read the format, extent and usage from the
    // texture and refused every texture with more than one sample, mip level or layer. The clone of the texture in the
    // keep-alive keeps the image alive.
    let image =
        unsafe { HostOwnedImage::new(device, handle, description, Arc::new(texture.clone())) };
    hosted.push(image);
    Ok(&hosted[hosted.len() - 1])
}

fn overlay_description(texture: &wgpu::Texture) -> Result<ImageDescription, Error> {
    let single = texture.dimension() == wgpu::TextureDimension::D2
        && texture.sample_count() == 1
        && texture.mip_level_count() == 1
        && texture.depth_or_array_layers() == 1;
    if !single {
        return Err(Error::OverlayTextureShape);
    }
    let extent = vk::Extent2D {
        width: texture.width(),
        height: texture.height(),
    };
    image_description(texture.format(), texture.usage(), extent)
}

fn cpu_time_since(
    start: Result<ThreadCpuStamp, ThreadCpuClockError>,
) -> Result<Duration, ThreadCpuClockError> {
    Ok(start?.until(ThreadCpuStamp::now()?))
}
