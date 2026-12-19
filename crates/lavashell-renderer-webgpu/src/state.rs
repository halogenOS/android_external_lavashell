// SPDX-License-Identifier: GPL-3.0-only
use crate::{CommitError, DrawError, StateError};
use lavashell_actor::{DrainReceiver, drain_queue};
use lavashell_core::output::{HdrMetadata, OutputInfo, OutputProfile, Precision};
use lavashell_core::prelude::{OutputRequest, PixelSize, ScaledViewport, SceneSnapshot};
use lavashell_core::surface::{SurfaceId, SurfaceState};
use lavashell_draw::{OutputColorSpace, PathData, SurfaceBackend, select_backend};
use lavashell_enum_values::FlagSet;
use lavashell_ids::SurfaceKey;
use lavashell_platform::{
    Attach, AttachError, CommitOutcome, Drawn, FrameOutcome, PresentFrame, Reattach, RendererSetup,
    StreamTask, SurfaceAlpha, SurfaceContents, SurfaceControl, SurfaceRenderer,
};
use lavashell_renderer::{DamageMode, FrameRequest, Painter, StreamFrames, SurfacePaint};
use lavashell_store::Store;
use lavashell_web::{WebCanvas, WebControl};
use lavashell_webgpu::{
    CanvasAlphaMode, CanvasConfiguration, CanvasFormat, TextureSize, TextureUse, TextureUses,
    UncapturedError, WebGpuCanvasSurface, WebGpuDevice, WebGpuRenderTarget,
};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::mem;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

pub(crate) type CanvasDrawing = dyn SurfaceBackend<WebGpuRenderTarget, CanvasFormat>;

pub(crate) fn select_canvas_drawing(
    device: &WebGpuDevice,
    registered: &Store,
    offered: &Store,
) -> Result<Box<CanvasDrawing>, StateError> {
    let selected = select_backend::<CanvasDrawing>(registered, offered)
        .map_err(StateError::SelectDrawBackend)?;
    let format = device.preferred_canvas_format();
    if selected.value.surface_encoding(format).is_none() {
        return Err(StateError::UnsupportedCanvasFormat { format });
    }
    Ok(selected.value)
}

fn output_info_for(requested: OutputRequest, encoding: OutputColorSpace) -> OutputInfo {
    let (profile, precision, color_bits, alpha_bits, floating_point) = match encoding {
        OutputColorSpace::SrgbRgba8 | OutputColorSpace::SrgbRgba8EncodedOnWrite => {
            (OutputProfile::Srgb, Precision::Eight, 8, 8, false)
        }
        OutputColorSpace::DisplayP3Rgba8 => {
            (OutputProfile::DisplayP3, Precision::Eight, 8, 8, false)
        }
        OutputColorSpace::Rec2020PqRgb10A2 => (OutputProfile::Hdr10, Precision::Ten, 10, 2, false),
        OutputColorSpace::ScRgbRgba16F => (OutputProfile::ScRgb, Precision::Float16, 16, 16, true),
        OutputColorSpace::WorkingRgba16F => {
            (OutputProfile::Rec2020, Precision::Float16, 16, 16, true)
        }
    };
    OutputInfo {
        requested,
        profile,
        color_bits,
        alpha_bits,
        floating_point,
        fallback: requested.profile != profile || requested.precision != precision,
    }
}

struct AttachedCanvas {
    canvas: WebCanvas,
    surface: WebGpuCanvasSurface,
    key: SurfaceKey,
    alpha: SurfaceAlpha,
    output: OutputRequest,
    hdr_metadata: Option<HdrMetadata>,
    control: WebControl,
    paint: SurfacePaint,
    shown_size: Option<PixelSize>,
}

impl AttachedCanvas {
    fn into_reattach(self, surface: SurfaceId) -> Reattach<WebControl, WebCanvas> {
        Reattach {
            attach: Attach {
                surface,
                alpha: self.alpha,
                output: self.output,
                hdr_metadata: self.hdr_metadata,
                window: self.canvas,
                control: self.control,
            },
            outline: self.paint.into_outline(),
        }
    }

    fn ensure_configured(&mut self, format: CanvasFormat) -> Result<(), DrawError> {
        let desired = CanvasConfiguration {
            format,
            alpha: canvas_alpha_mode(self.alpha),
            uses: TextureUses::new([TextureUse::RenderAttachment]),
        };
        if self.surface.configuration() != Some(desired) {
            self.surface
                .configure(desired)
                .map_err(DrawError::ConfigureCanvas)?;
        }
        Ok(())
    }

    fn output_info(&self, backend: &CanvasDrawing) -> Option<OutputInfo> {
        let configured = self.surface.configuration()?;
        let encoding = backend.surface_encoding(configured.format)?;
        Some(output_info_for(self.output, encoding))
    }

    fn backing_matches(&self, size: PixelSize) -> bool {
        self.surface.backing_size().is_some_and(|backing| {
            backing.width.get() == size.width && backing.height.get() == size.height
        })
    }
}

pub struct WebGpuRendererState {
    painter: Painter,
    backend: Box<CanvasDrawing>,
    device: Arc<WebGpuDevice>,
    surfaces: BTreeMap<SurfaceId, AttachedCanvas>,
    damage: DamageMode,
    uncaptured_errors: DrainReceiver<UncapturedError>,
}

impl WebGpuRendererState {
    pub(crate) fn new(
        device: Arc<WebGpuDevice>,
        registered: &Store,
        backend: Box<CanvasDrawing>,
        setup: &RendererSetup,
    ) -> Result<Self, StateError> {
        let mut painter = setup
            .painter(registered)
            .map_err(StateError::CreatePainter)?;
        painter.time_passes_on(backend.pass_timing());
        let (sink, uncaptured_errors) = drain_queue();
        device.replace_uncaptured_error_reporter(move |error| {
            log::error!(
                "uncaptured WebGPU {:?} error: {}",
                error.kind,
                error.message
            );
            drop(sink.send(error));
        });
        Ok(Self {
            painter,
            backend,
            device,
            surfaces: BTreeMap::new(),
            damage: setup.damage,
            uncaptured_errors,
        })
    }

    fn take_uncaptured_error(&self) -> Option<UncapturedError> {
        let mut drained = Vec::new();
        self.uncaptured_errors.drain(&mut drained);
        drained.into_iter().next()
    }
}

impl SurfaceRenderer<WebControl, WebCanvas, ()> for WebGpuRendererState {
    type Error = StateError;
    type DrawError = DrawError;
    type CommitError = CommitError;
    type CarriedStreams = ();

    fn attach(
        &mut self,
        attach: Attach<WebControl, WebCanvas>,
    ) -> Result<(), Box<AttachError<StateError, WebControl, WebCanvas>>> {
        if self.surfaces.contains_key(&attach.surface) {
            let surface = attach.surface;
            return Err(AttachError::boxed(
                StateError::AttachedTwice(surface),
                attach,
            ));
        }
        let canvas_surface =
            match WebGpuCanvasSurface::new(&self.device, attach.window.element().clone()) {
                Ok(surface) => surface,
                Err(error) => {
                    return Err(AttachError::boxed(StateError::CreateSurface(error), attach));
                }
            };
        let Attach {
            surface,
            window,
            alpha,
            output,
            hdr_metadata,
            control,
        } = attach;
        self.surfaces.extend([(
            surface,
            AttachedCanvas {
                canvas: window,
                surface: canvas_surface,
                key: SurfaceKey::unique(),
                alpha,
                output,
                hdr_metadata,
                control,
                paint: SurfacePaint::new(self.damage, None),
                shown_size: None,
            },
        )]);
        Ok(())
    }

    fn into_reattachments(mut self) -> Vec<Reattach<WebControl, WebCanvas>> {
        (mem::take(&mut self.surfaces).into_iter())
            .map(|(surface, attached)| attached.into_reattach(surface))
            .collect()
    }

    fn take_streams(&mut self) {}

    fn adopt_streams(&mut self, (): ()) {}

    fn retire(&mut self, surface: SurfaceId) -> Option<WebControl> {
        self.painter.forget_surface(surface);
        let attached = self.surfaces.remove(&surface)?;
        self.backend.retire(&attached.key);
        Some(attached.control)
    }

    fn control_mut(&mut self, surface: SurfaceId) -> Option<&mut WebControl> {
        self.surfaces
            .get_mut(&surface)
            .map(|attached| &mut attached.control)
    }

    fn set_outline(
        &mut self,
        surface: SurfaceId,
        outline: Option<PathData>,
    ) -> Result<(), StateError> {
        attached_mut(&mut self.surfaces, surface)?
            .paint
            .set_outline(outline);
        Ok(())
    }

    fn run_on_streams(&mut self, task: StreamTask<()>) {
        task(&mut (), &self.painter);
    }

    fn scene_deadline(&self) -> Option<Duration> {
        None
    }

    fn advance_scene(&mut self, _: ScaledViewport, _: Duration) -> Result<(), StateError> {
        Ok(())
    }

    fn draw(
        &mut self,
        surface: SurfaceId,
        frame: PresentFrame<'_>,
        snapshot: &SceneSnapshot,
    ) -> Result<Drawn, DrawError> {
        if let Some(error) = self.take_uncaptured_error() {
            if let Some(attached) = self.surfaces.get_mut(&surface) {
                attached.shown_size = None;
                attached.paint.invalidate();
            }
            return Err(DrawError::Uncaptured(error));
        }
        let Self {
            painter,
            backend,
            device,
            surfaces,
            ..
        } = self;
        let attached = attached_mut(surfaces, surface)?;
        attached
            .control
            .prepare(&frame)
            .map_err(DrawError::Control)?;
        let physical = frame
            .scaled_viewport
            .buffer_size()
            .map_err(StateError::BufferSize)?;
        let streams = StreamFrames::default();
        let outcome = match NonZeroU32::new(physical.width).zip(NonZeroU32::new(physical.height)) {
            None => Ok(FrameOutcome::EmptySurface),
            Some((width, height)) => {
                let requested = TextureSize { width, height };
                match attached.surface.backing_size() {
                    None => Ok(FrameOutcome::EmptySurface),
                    Some(backing) if backing != requested => Ok(FrameOutcome::Stale),
                    Some(_) => {
                        let format = device.preferred_canvas_format();
                        attached.ensure_configured(format).and_then(|()| {
                            let request = FrameRequest {
                                surface,
                                scaled_viewport: frame.scaled_viewport,
                                time: frame.time,
                                snapshot,
                                scene: None,
                                streams: &streams,
                            };
                            let plan = painter
                                .plan_frame(&mut attached.paint, request, || {
                                    Ok::<_, Infallible>(SurfaceContents::Unpreserved)
                                })
                                .map_err(DrawError::Plan)?;
                            let mut target = WebGpuRenderTarget::current_canvas_texture(
                                attached.key.clone(),
                                &attached.surface,
                            )
                            .map_err(DrawError::CurrentTexture)?;
                            attached.control.before_present(&frame);
                            let completed = backend
                                .execute_plan(&mut target, plan)
                                .map_err(DrawError::Draw)?;
                            painter.record_gpu_timings(surface, &completed.timings);
                            Ok(FrameOutcome::Shown)
                        })
                    }
                }
            }
        }
        .inspect_err(|_| {
            attached.shown_size = None;
            attached.paint.invalidate();
        });
        let draw_failures = painter.take_draw_failures();
        let outcome = outcome?;
        attached.control.after_present(outcome);
        if outcome == FrameOutcome::Shown {
            device.note_frame_submitted();
            attached.shown_size = Some(physical);
        } else {
            attached.shown_size = None;
            attached.paint.invalidate();
        }
        let gpu = (outcome == FrameOutcome::Shown)
            .then(|| painter.take_gpu_frame_time(surface))
            .flatten();
        Ok(Drawn {
            outcome,
            stats: painter.render_stats(),
            draw_failures,
            gpu,
            output: attached.output_info(backend.as_ref()),
            scene_generation: None,
        })
    }

    fn contents(
        &self,
        surface: SurfaceId,
        scaled_viewport: ScaledViewport,
    ) -> Result<SurfaceContents, StateError> {
        let attached = self
            .surfaces
            .get(&surface)
            .ok_or(StateError::UnknownSurface(surface))?;
        let size = scaled_viewport
            .buffer_size()
            .map_err(StateError::BufferSize)?;
        if attached.shown_size == Some(size) && attached.backing_matches(size) {
            Ok(SurfaceContents::Unpreserved)
        } else {
            Ok(SurfaceContents::Outdated)
        }
    }

    fn commit_state(
        &mut self,
        surface: SurfaceId,
        state: &SurfaceState,
    ) -> Result<CommitOutcome, CommitError> {
        let attached = attached_mut(&mut self.surfaces, surface)?;
        attached
            .control
            .commit_state(state)
            .map_err(CommitError::Control)
    }

    fn device_lost(&self) -> bool {
        self.device.lost().is_some()
    }

    fn has_finished_a_frame(&self) -> bool {
        self.device.has_finished_a_frame()
    }
}

impl Drop for WebGpuRendererState {
    fn drop(&mut self) {
        self.painter.retire_gpu_resources();
    }
}

fn canvas_alpha_mode(alpha: SurfaceAlpha) -> CanvasAlphaMode {
    match alpha {
        SurfaceAlpha::Opaque => CanvasAlphaMode::Opaque,
        SurfaceAlpha::Transparent => CanvasAlphaMode::Premultiplied,
    }
}

fn attached_mut(
    surfaces: &mut BTreeMap<SurfaceId, AttachedCanvas>,
    surface: SurfaceId,
) -> Result<&mut AttachedCanvas, StateError> {
    surfaces
        .get_mut(&surface)
        .ok_or(StateError::UnknownSurface(surface))
}
