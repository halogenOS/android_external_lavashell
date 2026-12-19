// SPDX-License-Identifier: GPL-3.0-only
use crate::FastHashSet;
use crate::error::VulkanDrawError;
use crate::frame_root::FrameRoot;
use crate::output_encode::OutputImage;
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat};
use crate::recorder::{DirectRenderTarget, DrawTarget};
use crate::steps::{DrawRun, FrameData, Shading, Step};
use crate::surface_state::{
    ResidentRoot, ResidentRootSpace, RootCommit, SurfaceImages, WorkingRoot,
};
use ash::vk;
use lavashell_draw::{
    DrawError, ExecutionPlan, GlyphAtlas, GlyphMaskKind, PassKind, PixelRange, PrimitiveOp,
    PrimitiveShape, TargetStart, WorkingTargetId,
};
use lavashell_draw_gpu::{BlurJob, PassClear, RootStart, WorkingImages, WorkingSpace};
use lavashell_draw_shaders::{Coverage, DualSource, MenuGroup, ShaderGroup};
use lavashell_ids::FastHashBuilder;
use lavashell_vulkan::{Device, Recording, RenderTarget};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FramePath {
    DirectSrgb(TargetFormat),
    WorkingRec2020,
}

pub(crate) enum ActiveRoot<'root> {
    Existing(&'root WorkingRoot),
    Created(WorkingRoot),
}

impl ActiveRoot<'_> {
    const fn root(&self) -> &WorkingRoot {
        match self {
            Self::Existing(root) => root,
            Self::Created(root) => root,
        }
    }
}

pub(crate) enum ActivePath<'root> {
    DirectSrgb(TargetFormat),
    WorkingRec2020(ActiveRoot<'root>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RootPromotion {
    None,
    DirectTargetToRec2020,
}

impl FramePath {
    pub(crate) const fn working_space(self) -> WorkingSpace {
        match self {
            Self::DirectSrgb(_) => WorkingSpace::LinearSrgb,
            Self::WorkingRec2020 => WorkingSpace::LinearRec2020,
        }
    }

    pub(crate) const fn target_format(self) -> TargetFormat {
        match self {
            Self::DirectSrgb(format) => format,
            Self::WorkingRec2020 => TargetFormat::Rgba16F,
        }
    }

    pub(crate) const fn encodes_output(self) -> bool {
        matches!(self, Self::WorkingRec2020)
    }

    pub(crate) fn activate<'root>(
        self,
        resident: &'root ResidentRoot,
        device: &Arc<Device>,
        pipelines: &Pipelines,
        extent: vk::Extent2D,
    ) -> Result<ActivePath<'root>, VulkanDrawError> {
        match self {
            Self::DirectSrgb(format) => Ok(ActivePath::DirectSrgb(format)),
            Self::WorkingRec2020 => {
                let working_root = match resident {
                    ResidentRoot::Rec2020(existing) => ActiveRoot::Existing(existing),
                    ResidentRoot::Empty
                    | ResidentRoot::UnpreservedDirect
                    | ResidentRoot::DirectTarget(_) => {
                        ActiveRoot::Created(WorkingRoot::new(device, pipelines, extent)?)
                    }
                };
                Ok(ActivePath::WorkingRec2020(working_root))
            }
        }
    }
}

impl ActivePath<'_> {
    pub(crate) const fn frame_path(&self) -> FramePath {
        match self {
            Self::DirectSrgb(format) => FramePath::DirectSrgb(*format),
            Self::WorkingRec2020(_) => FramePath::WorkingRec2020,
        }
    }

    pub(crate) const fn target_format(&self) -> TargetFormat {
        self.frame_path().target_format()
    }

    pub(crate) const fn working_root(&self) -> Option<&WorkingRoot> {
        match self {
            Self::DirectSrgb(_) => None,
            Self::WorkingRec2020(active) => Some(active.root()),
        }
    }

    pub(crate) fn into_commit(self, keeps_target_pixels: bool) -> RootCommit {
        match self {
            Self::DirectSrgb(format) => RootCommit::Replace(if keeps_target_pixels {
                ResidentRoot::DirectTarget(format)
            } else {
                ResidentRoot::UnpreservedDirect
            }),
            Self::WorkingRec2020(ActiveRoot::Existing(_)) => RootCommit::KeepRec2020,
            Self::WorkingRec2020(ActiveRoot::Created(root)) => {
                RootCommit::Replace(ResidentRoot::Rec2020(root))
            }
        }
    }

    pub(crate) fn working_images<'frame>(
        &'frame self,
        pipelines: &Pipelines,
        root: &'frame mut FrameRoot<'_>,
        images: &'frame SurfaceImages,
    ) -> Result<WorkingImages<DrawTarget<'frame>>, VulkanDrawError> {
        let format = self.target_format();
        let root_target = match self {
            Self::DirectSrgb(format) => {
                let framebuffers =
                    root.encoded
                        .direct_framebuffers(pipelines, root.target, *format)?;
                DrawTarget::Direct(DirectRenderTarget {
                    target: root.target,
                    framebuffers,
                })
            }
            Self::WorkingRec2020(active) => DrawTarget::Image(active.root().target()),
        };
        let targets = std::iter::once(root_target)
            .chain(images.offscreen_for(format).map(DrawTarget::Image))
            .collect();
        Ok(WorkingImages {
            targets,
            fade_views: images
                .fade_views_for(format)
                .map(DrawTarget::Image)
                .collect(),
            destination_copy: images.copy_for(format).map(DrawTarget::Image),
        })
    }

    pub(crate) fn finish_output(
        &self,
        recording: &mut Recording,
        pipelines: &Pipelines,
        root: &mut FrameRoot<'_>,
        plan: &ExecutionPlan,
    ) -> Result<(usize, usize), DrawError> {
        match self {
            Self::DirectSrgb(_) => Ok((0, 0)),
            Self::WorkingRec2020(active) => {
                let encoded = root.encode(recording, pipelines, active.root(), plan)?;
                Ok(if encoded.is_some() { (1, 1) } else { (0, 0) })
            }
        }
    }
}

pub(crate) fn prepare_frame_path(
    frame: &mut FrameData,
    plan: &ExecutionPlan,
    root: &FrameRoot<'_>,
    resident: ResidentRootSpace,
    pipelines: &Pipelines,
    atlas: &mut GlyphAtlas,
) -> Result<(FramePath, RootPromotion), DrawError> {
    let input_start = root.inputs().start;
    let selection = PathSelectionInputs {
        plan,
        output: &root.output,
        target: root.target,
        input_start,
        resident,
        pipelines,
    };
    let clears_whole = clears_whole_frame(plan);
    let target_format = root.output.srgb_target_format();
    let fallback = || rec2020_fallback(clears_whole, resident, target_format);
    let Some(format) = direct_srgb_candidate(selection, clears_whole) else {
        return Ok(fallback());
    };
    let eligible = frame
        .prepare_working_space(plan, root.output.space(), input_start, atlas)
        .map_err(VulkanDrawError::from)?;
    if eligible == WorkingSpace::LinearSrgb && frame.try_place_prepared_ramps(atlas) {
        Ok((FramePath::DirectSrgb(format), RootPromotion::None))
    } else {
        Ok(fallback())
    }
}

pub(crate) fn record_root_start(
    frame: &FrameData,
    recording: &mut Recording,
    pipelines: &Pipelines,
    root: &mut FrameRoot<'_>,
    images: &SurfaceImages,
    (active_path, promotion, whole_range): (&ActivePath<'_>, RootPromotion, &PixelRange),
) -> Result<(usize, usize), DrawError> {
    let Some(working_root) = active_path.working_root() else {
        return Ok((0, 0));
    };
    let (mut extra_passes, mut extra_draws) =
        promotion.record(recording, pipelines, root, working_root, whole_range)?;
    if let Some((target_slot, clear)) = frame.clear_over_host_pixels() {
        let decode_target = if target_slot == 0 {
            working_root.target()
        } else {
            images
                .offscreen_for(TargetFormat::Rgba16F)
                .nth(target_slot - 1)
                .ok_or(VulkanDrawError::MissingOffscreenTarget { slot: target_slot })?
        };
        let (passes, draws) = root.decode(recording, pipelines, decode_target, clear)?;
        extra_passes += passes;
        extra_draws += draws;
    }
    Ok((extra_passes, extra_draws))
}

impl RootPromotion {
    pub(crate) const fn decodes(self) -> bool {
        matches!(self, Self::DirectTargetToRec2020)
    }

    fn record(
        self,
        recording: &mut Recording,
        pipelines: &Pipelines,
        root: &mut FrameRoot<'_>,
        working_root: &WorkingRoot,
        whole_range: &PixelRange,
    ) -> Result<(usize, usize), DrawError> {
        match self {
            Self::None => Ok((0, 0)),
            Self::DirectTargetToRec2020 => {
                let clear = PassClear {
                    color: [0.0; 4],
                    range: whole_range.clone(),
                };
                root.decode(recording, pipelines, working_root.target(), &clear)
            }
        }
    }
}

#[derive(Clone, Copy)]
struct PathSelectionInputs<'a> {
    plan: &'a ExecutionPlan,
    output: &'a OutputImage,
    target: &'a RenderTarget,
    input_start: RootStart,
    resident: ResidentRootSpace,
    pipelines: &'a Pipelines,
}

fn direct_srgb_candidate(
    inputs: PathSelectionInputs<'_>,
    clears_whole: bool,
) -> Option<TargetFormat> {
    if inputs.input_start != RootStart::Planned {
        return None;
    }
    let format = inputs.output.srgb_target_format()?;
    let shapes = inputs.pipelines.shapes();
    let may_need_sampling = inputs.target.keeps_its_pixels()
        || plan_has_backdrop(inputs.plan)
        || plan_may_read_destination(inputs.plan, shapes.dual_source);
    let supported = shapes.passes_for(format).is_some();
    let sampling_ok =
        !may_need_sampling || inputs.target.supports_usage(vk::ImageUsageFlags::SAMPLED);
    let root_compatible = clears_whole
        || (inputs.target.keeps_its_pixels()
            && inputs.resident == ResidentRootSpace::DirectTarget(format));
    (supported && sampling_ok && root_compatible).then_some(format)
}

fn rec2020_fallback(
    clears_whole: bool,
    resident: ResidentRootSpace,
    target_format: Option<TargetFormat>,
) -> (FramePath, RootPromotion) {
    let promotion = match resident {
        ResidentRootSpace::DirectTarget(stored_format)
            if !clears_whole && Some(stored_format) == target_format =>
        {
            RootPromotion::DirectTargetToRec2020
        }
        ResidentRootSpace::Empty
        | ResidentRootSpace::Rec2020
        | ResidentRootSpace::DirectTarget(_) => RootPromotion::None,
    };
    (FramePath::WorkingRec2020, promotion)
}

fn clears_whole_frame(plan: &ExecutionPlan) -> bool {
    let Some(PassKind::Geometry(first)) = plan.passes().first() else {
        return false;
    };
    first.target() == WorkingTargetId::ROOT
        && matches!(
            first.start(),
            Some(TargetStart::FrameClear(_) | TargetStart::Clear(_))
        )
        && first.scissor().pixel_range(plan.extent()) == Some(plan.extent().pixel_range())
}

fn plan_has_backdrop(plan: &ExecutionPlan) -> bool {
    (plan.passes().iter()).any(|pass| matches!(pass, PassKind::BackdropBlur(_)))
}

fn op_uses_per_channel_coverage(op: &PrimitiveOp) -> bool {
    matches!(
        op.shape(),
        PrimitiveShape::Glyphs(glyphs)
            if matches!(
                glyphs.run().kind(),
                GlyphMaskKind::SubpixelRgb | GlyphMaskKind::SubpixelBgr
            )
    )
}

fn plan_may_read_destination(plan: &ExecutionPlan, dual_source: DualSource) -> bool {
    plan.passes().iter().any(|pass| match pass {
        PassKind::Geometry(geometry) => plan.batches_of(geometry).iter().any(|batch| {
            let blend = batch.blend();
            dual_source
                .route(blend, Coverage::Shared)
                .reads_destination()
                || (dual_source
                    .route(blend, Coverage::PerChannel)
                    .reads_destination()
                    && plan.any_batch_op(batch, op_uses_per_channel_coverage))
        }),
        PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => false,
    })
}

const fn run_pipeline_key(run: &DrawRun, target_format: TargetFormat) -> PipelineKey {
    PipelineKey::of_run(run.shading, run.route, target_format)
}

pub(crate) fn fall_back_unbuilt_specialized(
    steps: &mut [Step],
    target_format: TargetFormat,
    pipelines: &Pipelines,
) -> Vec<PipelineKey> {
    let mut missing = Vec::new();
    let mut seen = FastHashSet::with_hasher(FastHashBuilder::new());
    for step in steps {
        for run in step.runs_mut() {
            let Shading::Built(brushing, group) = run.shading else {
                continue;
            };
            if group == ShaderGroup::full() {
                continue;
            }
            let key = run_pipeline_key(run, target_format);
            if pipelines.is_built(key) {
                continue;
            }
            if let Some(fallback) = MenuGroup::smallest_serving(group.features(), |menu| {
                pipelines.is_built(PipelineKey::Draw(
                    brushing,
                    run.route,
                    menu.group(),
                    target_format,
                ))
            }) {
                run.shading = Shading::Built(brushing, fallback.group());
                if seen.insert(key) {
                    missing.push(key);
                }
            }
        }
    }
    missing
}

pub(crate) fn frame_pipelines(
    steps: &[Step],
    target_format: TargetFormat,
) -> impl Iterator<Item = PipelineKey> + '_ {
    let blur_format = target_format.blur_format();
    steps.iter().flat_map(move |step| {
        let runs = (step.runs().into_iter()).map(move |run| run_pipeline_key(run, target_format));
        let blurs = (step.blurs().into_iter())
            .flat_map(BlurJob::pass_sequence)
            .map(move |pass| PipelineKey::Blur(pass.step, blur_format));
        let copies = (step.copy_passes() > 0).then_some(PipelineKey::Copy(target_format));
        runs.chain(blurs).chain(copies)
    })
}

#[cfg(test)]
mod tests;
