// SPDX-License-Identifier: GPL-3.0-only
use crate::blend_state::dual_source_of;
use crate::error::{BackendStep, VulkanDrawError};
use crate::pipelines::Shading;
use crate::texture_slots::texture_layout_bindings;
use ash::vk;
use lavashell_draw::{MaskPrecision, ProgramId};
use lavashell_draw_gpu::CountedValue;
use lavashell_draw_shaders::records::{
    BlurConstants, DecodeConstants, DrawConstants, EncodeConstants, LevelConstants,
    ShadowMaskConstants,
};
use lavashell_draw_shaders::{
    BlendRoute, BlurOutput, DualSource, FRAME_GROUP, ProgramBrushing, ShaderResource, TEXTURE_GROUP,
};
use lavashell_enum_values::{FlagSet, enum_with_values};
use lavashell_vulkan::{
    AttachmentLayout, AttachmentLoad, ColorAttachment, ColorFormat, DescriptorBinding,
    DescriptorKind, DescriptorSetLayout, Device, ImageFormat, PipelineLayout, PushConstantRange,
    RenderPass, Sampler, ShaderPrecision, ShaderStage, ShaderStages,
};
use std::num::NonZeroU32;
use std::sync::Arc;

pub(crate) const WORKING_FORMAT: ColorFormat = ColorFormat::R16G16B16A16Sfloat;
pub(crate) const BLUR_FORMAT: ColorFormat = ColorFormat::R16G16B16A16Sfloat;
pub(crate) const SRGB_WORKING_FORMAT: ColorFormat = ColorFormat::R8G8B8A8Srgb;
pub(crate) const LEVEL_FORMAT: ColorFormat = WORKING_FORMAT;

pub(crate) const SINGLE_IMAGE_BINDING: u32 = ShaderResource::SourceImage.binding().binding;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(crate) enum TargetFormat {
        Rgba16F,
        Rgba8Srgb,
        Bgra8Srgb,
    }

    pub(crate) const ALL;
}

impl TargetFormat {
    pub(crate) const fn color_format(self) -> ColorFormat {
        match self {
            Self::Rgba16F => WORKING_FORMAT,
            Self::Rgba8Srgb => ColorFormat::R8G8B8A8Srgb,
            Self::Bgra8Srgb => ColorFormat::B8G8R8A8Srgb,
        }
    }

    pub(crate) const fn blur_format(self) -> Self {
        match self {
            Self::Rgba16F => Self::Rgba16F,
            Self::Rgba8Srgb | Self::Bgra8Srgb => Self::Rgba8Srgb,
        }
    }

    pub(crate) const fn blur_output(self) -> BlurOutput {
        match self.blur_format() {
            Self::Rgba16F => BlurOutput::Float16,
            Self::Rgba8Srgb | Self::Bgra8Srgb => BlurOutput::Unorm8,
        }
    }

    pub(crate) const fn fragment_precision(self) -> ShaderPrecision {
        match self {
            Self::Rgba16F => ShaderPrecision::Full,
            Self::Rgba8Srgb | Self::Bgra8Srgb => ShaderPrecision::RelaxedFragmentColor,
        }
    }

    pub(crate) const fn color_space(self) -> vk::ColorSpaceKHR {
        match self {
            Self::Rgba16F => vk::ColorSpaceKHR::BT2020_LINEAR_EXT,
            Self::Rgba8Srgb | Self::Bgra8Srgb => vk::ColorSpaceKHR::SRGB_NONLINEAR,
        }
    }

    pub(crate) const fn unsupported_error(self) -> VulkanDrawError {
        VulkanDrawError::RenderTargetFormat {
            format: ImageFormat::Known(self.color_format().format()),
            color_space: self.color_space(),
        }
    }
}

pub(crate) struct SetLayouts {
    pub(crate) frame: Arc<DescriptorSetLayout>,
    pub(crate) textures: Arc<DescriptorSetLayout>,
    pub(crate) single_image: Arc<DescriptorSetLayout>,
    pub(crate) blur: Arc<DescriptorSetLayout>,
}

pub(crate) struct RenderPasses {
    pub(crate) loading: Arc<RenderPass>,
    pub(crate) clearing: Arc<RenderPass>,
    pub(crate) discarding: Arc<RenderPass>,
}

pub(super) struct DrawLayouts {
    untextured: Arc<PipelineLayout>,
    textured: Arc<PipelineLayout>,
}

pub(super) struct PipelineLayouts {
    pub(super) draws: DrawLayouts,
    pub(super) blur: Arc<PipelineLayout>,
    pub(super) encode: Arc<PipelineLayout>,
    pub(super) decode: Arc<PipelineLayout>,
    pub(super) copy: Arc<PipelineLayout>,
    pub(super) levels: Arc<PipelineLayout>,
    pub(super) shadow_mask: Arc<PipelineLayout>,
}

pub(crate) struct PipelineShapes {
    pub(crate) sets: SetLayouts,
    pub(crate) working: RenderPasses,
    pub(crate) srgb_rgba: RenderPasses,
    pub(crate) srgb_bgra: Option<RenderPasses>,
    pub(crate) blur_pass: Arc<RenderPass>,
    pub(crate) blur_pass_srgb: Arc<RenderPass>,
    pub(crate) linear_sampler: Arc<Sampler>,
    pub(crate) level_pass: Arc<RenderPass>,
    pub(crate) shadow_mask_r8_pass: Arc<RenderPass>,
    pub(crate) shadow_mask_r16f_pass: Arc<RenderPass>,
    pub(crate) dual_source: DualSource,
    pub(super) draw_constants: Vec<PushConstantRange>,
    pub(super) layouts: PipelineLayouts,
}

fn constant_bytes<Constants>() -> Result<NonZeroU32, VulkanDrawError> {
    let out_of_range = VulkanDrawError::range(CountedValue::BufferBytes);
    let bytes = u32::try_from(size_of::<Constants>()).map_err(&out_of_range)?;
    NonZeroU32::try_from(bytes).map_err(out_of_range)
}

impl SetLayouts {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, VulkanDrawError> {
        let create = VulkanDrawError::at(BackendStep::CreatePipelines);
        let all_stages = ShaderStages::new(ShaderStage::ALL);
        let fragment = ShaderStages::new([ShaderStage::Fragment]);
        let binding = |binding, kind, stages| DescriptorBinding {
            binding,
            kind,
            stages,
        };
        let storage = |at| binding(at, DescriptorKind::StorageBuffer, all_stages);
        let sampled = |at| binding(at, DescriptorKind::SampledImage, fragment);
        let layout = |bindings: &[DescriptorBinding]| DescriptorSetLayout::new(device, bindings);
        Ok(Self {
            frame: layout(&[
                storage(ShaderResource::FrameWords.binding().binding),
                storage(ShaderResource::InstanceOrder.binding().binding),
            ])
            .map_err(&create)?,
            textures: layout(&texture_layout_bindings()).map_err(&create)?,
            single_image: layout(&[sampled(SINGLE_IMAGE_BINDING)]).map_err(&create)?,
            blur: layout(&[
                sampled(SINGLE_IMAGE_BINDING),
                binding(
                    ShaderResource::SourceWords.binding().binding,
                    DescriptorKind::StorageBuffer,
                    fragment,
                ),
                binding(
                    ShaderResource::SourceSampler.binding().binding,
                    DescriptorKind::Sampler,
                    fragment,
                ),
            ])
            .map_err(&create)?,
        })
    }
}

pub(crate) fn render_pass(
    device: &Arc<Device>,
    format: ColorFormat,
    load: AttachmentLoad,
) -> Result<Arc<RenderPass>, VulkanDrawError> {
    let attachment = ColorAttachment {
        format,
        load,
        final_layout: AttachmentLayout::ColorAttachment,
    };
    RenderPass::new(device, attachment).map_err(VulkanDrawError::at(BackendStep::CreatePipelines))
}

fn fragment_layout<Constants>(
    device: &Arc<Device>,
    set: &Arc<DescriptorSetLayout>,
) -> Result<Arc<PipelineLayout>, VulkanDrawError> {
    PipelineLayout::new(
        device,
        vec![Arc::clone(set)],
        vec![PushConstantRange {
            stages: ShaderStages::new([ShaderStage::Fragment]),
            offset: 0,
            size: constant_bytes::<Constants>()?,
        }],
    )
    .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))
}

pub(crate) fn placed_set_layouts(
    placed: &[(u32, &Arc<DescriptorSetLayout>)],
) -> Vec<Arc<DescriptorSetLayout>> {
    let mut ordered: Vec<_> = placed.to_vec();
    ordered.sort_by_key(|(group, _)| *group);
    ordered
        .into_iter()
        .map(|(_, layout)| Arc::clone(layout))
        .collect()
}

impl DrawLayouts {
    fn new(
        device: &Arc<Device>,
        sets: &SetLayouts,
        constants: &[PushConstantRange],
    ) -> Result<Self, VulkanDrawError> {
        let untextured = PipelineLayout::new(
            device,
            placed_set_layouts(&[(FRAME_GROUP, &sets.frame)]),
            constants.to_vec(),
        )
        .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))?;
        let textured = PipelineLayout::new(
            device,
            placed_set_layouts(&[(FRAME_GROUP, &sets.frame), (TEXTURE_GROUP, &sets.textures)]),
            constants.to_vec(),
        )
        .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))?;
        Ok(Self {
            untextured,
            textured,
        })
    }

    pub(super) fn of(&self, shading: Shading, route: BlendRoute) -> &Arc<PipelineLayout> {
        if shading.samples_textures(route) {
            &self.textured
        } else {
            &self.untextured
        }
    }

    pub(super) fn of_program(
        &self,
        program: ProgramId,
        brushing: ProgramBrushing,
        dual_source: DualSource,
    ) -> &Arc<PipelineLayout> {
        self.of(
            Shading::Program(program, brushing),
            brushing.route(dual_source),
        )
    }
}

impl PipelineLayouts {
    fn new(
        device: &Arc<Device>,
        sets: &SetLayouts,
        draw_constants: &[PushConstantRange],
    ) -> Result<Self, VulkanDrawError> {
        let single_image = &sets.single_image;
        Ok(Self {
            draws: DrawLayouts::new(device, sets, draw_constants)?,
            blur: fragment_layout::<BlurConstants>(device, &sets.blur)?,
            encode: fragment_layout::<EncodeConstants>(device, single_image)?,
            decode: fragment_layout::<DecodeConstants>(device, single_image)?,
            copy: PipelineLayout::new(device, vec![Arc::clone(single_image)], Vec::new())
                .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))?,
            levels: fragment_layout::<LevelConstants>(device, single_image)?,
            shadow_mask: PipelineLayout::new(
                device,
                Vec::new(),
                vec![PushConstantRange {
                    stages: ShaderStages::new([ShaderStage::Fragment]),
                    offset: 0,
                    size: constant_bytes::<ShadowMaskConstants>()?,
                }],
            )
            .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))?,
        })
    }
}

impl RenderPasses {
    fn for_format(device: &Arc<Device>, format: ColorFormat) -> Result<Self, VulkanDrawError> {
        Ok(Self {
            loading: render_pass(device, format, AttachmentLoad::Load)?,
            clearing: render_pass(device, format, AttachmentLoad::Clear)?,
            discarding: render_pass(device, format, AttachmentLoad::DontCare)?,
        })
    }
}

impl PipelineShapes {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, VulkanDrawError> {
        let sets = SetLayouts::new(device)?;
        let draw_constants = vec![PushConstantRange {
            stages: ShaderStages::new(ShaderStage::ALL),
            offset: 0,
            size: constant_bytes::<DrawConstants>()?,
        }];
        let linear_sampler = Sampler::linear_clamp(device)
            .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))?;
        let srgb_bgra = (device
            .physical_device()
            .renders_into(ColorFormat::B8G8R8A8Srgb))
        .then(|| RenderPasses::for_format(device, ColorFormat::B8G8R8A8Srgb))
        .transpose()?;
        Ok(Self {
            working: RenderPasses::for_format(device, WORKING_FORMAT)?,
            srgb_rgba: RenderPasses::for_format(device, SRGB_WORKING_FORMAT)?,
            srgb_bgra,
            blur_pass: render_pass(device, BLUR_FORMAT, AttachmentLoad::DontCare)?,
            blur_pass_srgb: render_pass(device, SRGB_WORKING_FORMAT, AttachmentLoad::DontCare)?,
            linear_sampler,
            level_pass: render_pass(device, LEVEL_FORMAT, AttachmentLoad::DontCare)?,
            shadow_mask_r8_pass: render_pass(device, ColorFormat::R8Unorm, AttachmentLoad::Load)?,
            shadow_mask_r16f_pass: render_pass(
                device,
                ColorFormat::R16Sfloat,
                AttachmentLoad::Load,
            )?,
            dual_source: dual_source_of(device),
            layouts: PipelineLayouts::new(device, &sets, &draw_constants)?,
            sets,
            draw_constants,
        })
    }

    pub(crate) const fn passes_for(&self, format: TargetFormat) -> Option<&RenderPasses> {
        match format {
            TargetFormat::Rgba16F => Some(&self.working),
            TargetFormat::Rgba8Srgb => Some(&self.srgb_rgba),
            TargetFormat::Bgra8Srgb => self.srgb_bgra.as_ref(),
        }
    }

    pub(crate) const fn blur_pass_for(&self, format: TargetFormat) -> &Arc<RenderPass> {
        match format.blur_format() {
            TargetFormat::Rgba16F => &self.blur_pass,
            TargetFormat::Rgba8Srgb | TargetFormat::Bgra8Srgb => &self.blur_pass_srgb,
        }
    }

    pub(crate) const fn shadow_mask_pass(&self, precision: MaskPrecision) -> &Arc<RenderPass> {
        match precision {
            MaskPrecision::Unorm8 => &self.shadow_mask_r8_pass,
            MaskPrecision::Float16 => &self.shadow_mask_r16f_pass,
        }
    }
}
