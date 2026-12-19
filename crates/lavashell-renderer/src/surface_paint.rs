// SPDX-License-Identifier: GPL-3.0-only
use crate::{DamageMode, Error, Painter, StreamFrames, SurfaceFrame};
use lavashell_core::frame::FrameTime;
use lavashell_core::prelude::{
    Color, DamageTracker, NumberError, PixelScale, Presented, Rect, ScaledViewport, SceneSnapshot,
    Viewport,
};
use lavashell_core::scene::tree::TreeId;
use lavashell_core::surface::SurfaceId;
use lavashell_draw::{
    DrawError, ExecutionPlan, ExternalColor, ExternalImageId, PathData, PixelExtent,
};
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::sync::Arc;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceContents {
    Current,
    Unpreserved,
    Outdated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneFrame {
    pub image: ExternalImageId,
    pub generation: u64,
    pub color: ExternalColor,
}

#[derive(Clone, Copy)]
pub struct FrameRequest<'a> {
    pub surface: SurfaceId,
    pub scaled_viewport: ScaledViewport,
    pub time: FrameTime,
    pub snapshot: &'a SceneSnapshot,
    pub scene: Option<&'a SceneFrame>,
    pub streams: &'a StreamFrames,
}

#[derive(Debug, thiserror::Error)]
pub enum FramePlanError<E> {
    #[error("no buffer of whole pixels covers the size of a surface")]
    BufferSize(#[source] NumberError),
    #[error("the pixel size of a surface is no extent a backend draws")]
    Extent(#[source] DrawError),
    #[error("the contents of a drawn surface could not be checked")]
    ReadContents(#[source] E),
    #[error("a frame could not be painted")]
    Paint(#[source] Error),
}

impl<E: NamesNextStep> NamesNextStep for FramePlanError<E> {
    fn next_step(&self) -> NextStep {
        match self {
            Self::BufferSize(_) | Self::Extent(_) => NextStep::ReportTheFailure,
            Self::ReadContents(error) => error.next_step(),
            Self::Paint(error) => error.next_step(),
        }
    }
}

pub struct SurfacePaint {
    mode: DamageMode,
    damage: SurfaceDamage,
    outline: Option<Arc<PathData>>,
    plan: Option<ExecutionPlan>,
}

impl SurfacePaint {
    #[must_use]
    pub fn new(mode: DamageMode, outline: Option<PathData>) -> Self {
        Self {
            mode,
            damage: SurfaceDamage::default(),
            outline: outline.map(Arc::new),
            plan: None,
        }
    }

    pub fn set_outline(&mut self, outline: Option<PathData>) {
        self.outline = outline.map(Arc::new);
        self.damage.invalidate();
    }

    #[must_use]
    pub fn into_outline(self) -> Option<PathData> {
        self.outline.map(Arc::unwrap_or_clone)
    }

    pub fn invalidate(&mut self) {
        self.damage.invalidate();
    }

    pub fn keep_unpresented(&mut self) {
        self.damage.keep_unpresented();
    }
}

impl Painter {
    pub fn plan_frame<'paint, E>(
        &mut self,
        paint: &'paint mut SurfacePaint,
        request: FrameRequest<'_>,
        contents: impl FnOnce() -> Result<SurfaceContents, E>,
    ) -> Result<&'paint ExecutionPlan, FramePlanError<E>> {
        let FrameRequest {
            surface,
            scaled_viewport,
            time,
            snapshot,
            scene,
            streams,
        } = request;
        let physical = (scaled_viewport.buffer_size()).map_err(FramePlanError::BufferSize)?;
        let extent =
            PixelExtent::new(physical.width, physical.height).map_err(FramePlanError::Extent)?;
        let shown = snapshot.at(time.presentation);
        let dp_to_output = scaled_viewport.dp_to_output();
        let scene_generation = scene.map(|scene| scene.generation);
        paint.damage.draw_at(scaled_viewport.scale);
        let viewport = scaled_viewport.viewport;
        let damage = match paint.mode {
            DamageMode::Whole => Some(Rect::from_size(viewport.size)),
            DamageMode::Tracked => {
                let inputs = PixelInputs {
                    lineage: snapshot.lineage(),
                    scene_generation,
                };
                (paint.damage.area(shown, viewport, &inputs, contents))
                    .map_err(FramePlanError::ReadContents)?
            }
        };
        let plan = paint
            .plan
            .get_or_insert_with(|| ExecutionPlan::empty(extent));
        let frame = SurfaceFrame {
            surface,
            tree: shown,
            extent,
            dp_to_output,
            damage,
            clear: Color::TRANSPARENT,
            outline: paint.outline.as_ref(),
            scene,
            streams,
            sequence: time.sequence,
        };
        (self.paint_surface(frame, plan))
            .inspect_err(|_| paint.damage.invalidate())
            .map_err(FramePlanError::Paint)?;
        Ok(plan)
    }
}

struct PixelInputs {
    lineage: TreeId,
    scene_generation: Option<u64>,
}

#[derive(Default)]
enum DamageHistory {
    #[default]
    Reset,
    Preserved {
        lineage: TreeId,
        scene_generation: Option<u64>,
    },
    Unpreserved,
}

#[derive(Default)]
struct SurfaceDamage {
    tracker: DamageTracker,
    history: DamageHistory,
    scale: Option<PixelScale>,
    unpresented: Option<Rect>,
}

impl SurfaceDamage {
    fn area<E>(
        &mut self,
        shown: Presented<'_>,
        viewport: Viewport,
        inputs: &PixelInputs,
        contents: impl FnOnce() -> Result<SurfaceContents, E>,
    ) -> Result<Option<Rect>, E> {
        let preserved = || DamageHistory::Preserved {
            lineage: inputs.lineage.clone(),
            scene_generation: inputs.scene_generation,
        };
        match &self.history {
            DamageHistory::Reset => {
                self.history = preserved();
            }
            DamageHistory::Preserved {
                lineage,
                scene_generation,
            } if *lineage == inputs.lineage => {
                let same_generation = *scene_generation == inputs.scene_generation;
                match contents()? {
                    SurfaceContents::Current if same_generation => {}
                    SurfaceContents::Current | SurfaceContents::Outdated => {
                        self.invalidate();
                        self.history = preserved();
                    }
                    SurfaceContents::Unpreserved => {
                        self.invalidate();
                        self.history = DamageHistory::Unpreserved;
                        return Ok(Some(Rect::from_size(viewport.size)));
                    }
                }
            }
            DamageHistory::Preserved { .. } => {
                self.invalidate();
                self.history = preserved();
            }
            DamageHistory::Unpreserved => match contents()? {
                SurfaceContents::Unpreserved => {
                    return Ok(Some(Rect::from_size(viewport.size)));
                }
                SurfaceContents::Current | SurfaceContents::Outdated => {
                    self.history = preserved();
                }
            },
        }
        let damage = self.tracker.damage(shown, viewport);
        self.unpresented = damage;
        Ok(damage)
    }

    fn keep_unpresented(&mut self) {
        if let Some(damage) = self.unpresented.take() {
            self.tracker.carry(damage);
        }
    }

    fn draw_at(&mut self, scale: PixelScale) {
        if self.scale != Some(scale) {
            self.invalidate();
            self.scale = Some(scale);
        }
    }

    fn invalidate(&mut self) {
        self.tracker.invalidate();
        self.history = DamageHistory::Reset;
        self.unpresented = None;
    }
}
