// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::pipelines::{PipelineKey, Pipelines, SINGLE_IMAGE_BINDING, TargetFormat, render_pass};
use crate::recorder::written_area;
use crate::sampled_state::SAMPLED;
use crate::surface_state::{TargetImage, WorkingRoot, created};
use ash::vk;
use lavashell_draw::{DrawError, OutputColorSpace, OutputHeadroom, PixelRange};
use lavashell_draw_gpu::{PassClear, decode_constants, encode_constants};
use lavashell_draw_shaders::COVER_TRIANGLE_VERTICES;
use lavashell_draw_shaders::records::{DecodeConstants, EncodeConstants};
use lavashell_enum_values::enum_with_values;
use lavashell_vulkan::{
    AttachmentLoad, ColorFormat, DescriptorPool, DescriptorSet, Device, ImageFormat, Recording,
    RenderPass, RenderTarget, RenderTargetFramebuffer, SampledLayout, ShaderStage,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::num::NonZeroU32;
use std::sync::Arc;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(crate) enum OutputTexels {
        Rgba8,
        Bgra8,
        Rgba8Srgb,
        Bgra8Srgb,
        Rgb10A2,
        Bgr10A2,
        Rgba16F,
    }

    pub(crate) const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TargetPixels {
    Kept,
    Replaced,
}

impl TargetPixels {
    const fn of(target: &RenderTarget) -> Self {
        if target.keeps_its_pixels() {
            Self::Kept
        } else {
            Self::Replaced
        }
    }

    const fn load(self) -> AttachmentLoad {
        match self {
            Self::Kept => AttachmentLoad::Load,
            Self::Replaced => AttachmentLoad::DontCare,
        }
    }
}

struct OutputTarget {
    texels: OutputTexels,
    color_space: vk::ColorSpaceKHR,
    space: OutputColorSpace,
}

const fn output(
    texels: OutputTexels,
    color_space: vk::ColorSpaceKHR,
    space: OutputColorSpace,
) -> OutputTarget {
    OutputTarget {
        texels,
        color_space,
        space,
    }
}

const OUTPUT_TARGETS: [OutputTarget; 10] = [
    output(
        OutputTexels::Rgba8,
        vk::ColorSpaceKHR::SRGB_NONLINEAR,
        OutputColorSpace::SrgbRgba8,
    ),
    output(
        OutputTexels::Bgra8,
        vk::ColorSpaceKHR::SRGB_NONLINEAR,
        OutputColorSpace::SrgbRgba8,
    ),
    output(
        OutputTexels::Rgba8Srgb,
        vk::ColorSpaceKHR::SRGB_NONLINEAR,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
    ),
    output(
        OutputTexels::Bgra8Srgb,
        vk::ColorSpaceKHR::SRGB_NONLINEAR,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
    ),
    output(
        OutputTexels::Rgba8,
        vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT,
        OutputColorSpace::DisplayP3Rgba8,
    ),
    output(
        OutputTexels::Bgra8,
        vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT,
        OutputColorSpace::DisplayP3Rgba8,
    ),
    output(
        OutputTexels::Rgb10A2,
        vk::ColorSpaceKHR::HDR10_ST2084_EXT,
        OutputColorSpace::Rec2020PqRgb10A2,
    ),
    output(
        OutputTexels::Bgr10A2,
        vk::ColorSpaceKHR::HDR10_ST2084_EXT,
        OutputColorSpace::Rec2020PqRgb10A2,
    ),
    output(
        OutputTexels::Rgba16F,
        vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT,
        OutputColorSpace::ScRgbRgba16F,
    ),
    output(
        OutputTexels::Rgba16F,
        vk::ColorSpaceKHR::BT2020_LINEAR_EXT,
        OutputColorSpace::WorkingRgba16F,
    ),
];

fn output_target(
    format: ImageFormat,
    color_space: vk::ColorSpaceKHR,
) -> Option<&'static OutputTarget> {
    (OUTPUT_TARGETS.iter()).find(|output| {
        ImageFormat::Known(output.texels.format().format()) == format
            && output.color_space == color_space
    })
}

pub(crate) fn surface_encoding(format: vk::SurfaceFormatKHR) -> Option<OutputColorSpace> {
    output_target(ImageFormat::Known(format.format), format.color_space).map(|output| output.space)
}

impl OutputTexels {
    pub(crate) const fn format(self) -> ColorFormat {
        match self {
            Self::Rgba8 => ColorFormat::R8G8B8A8Unorm,
            Self::Bgra8 => ColorFormat::B8G8R8A8Unorm,
            Self::Rgba8Srgb => ColorFormat::R8G8B8A8Srgb,
            Self::Bgra8Srgb => ColorFormat::B8G8R8A8Srgb,
            Self::Rgb10A2 => ColorFormat::A2B10G10R10UnormPack32,
            Self::Bgr10A2 => ColorFormat::A2R10G10B10UnormPack32,
            Self::Rgba16F => ColorFormat::R16G16B16A16Sfloat,
        }
    }
}

pub(crate) struct OutputImage {
    texels: OutputTexels,
    space: OutputColorSpace,
    pixels: TargetPixels,
}

impl OutputImage {
    pub(crate) fn of(target: &RenderTarget, device: &Device) -> Result<Self, VulkanDrawError> {
        let (format, color_space) = (target.format(), target.color_space());
        let found = (output_target(format, color_space))
            .filter(|found| device.physical_device().renders_into(found.texels.format()))
            .ok_or(VulkanDrawError::RenderTargetFormat {
                format,
                color_space,
            })?;
        Ok(Self {
            texels: found.texels,
            space: found.space,
            pixels: TargetPixels::of(target),
        })
    }

    pub(crate) const fn headroom(&self) -> OutputHeadroom {
        self.space.headroom()
    }

    pub(crate) const fn space(&self) -> OutputColorSpace {
        self.space
    }

    pub(crate) const fn srgb_target_format(&self) -> Option<TargetFormat> {
        match (self.texels, self.space) {
            (OutputTexels::Rgba8Srgb, OutputColorSpace::SrgbRgba8EncodedOnWrite) => {
                Some(TargetFormat::Rgba8Srgb)
            }
            (OutputTexels::Bgra8Srgb, OutputColorSpace::SrgbRgba8EncodedOnWrite) => {
                Some(TargetFormat::Bgra8Srgb)
            }
            _ => None,
        }
    }

    pub(crate) const fn format(&self) -> ColorFormat {
        self.texels.format()
    }

    pub(crate) const fn target_pixels(&self) -> TargetPixels {
        self.pixels
    }

    pub(crate) const fn encoding(&self) -> PipelineKey {
        PipelineKey::Encode(self.texels)
    }

    fn constants(&self) -> Result<EncodeConstants, DrawError> {
        encode_constants(self.space)
    }

    fn decode_constants(&self, clear: &PassClear) -> Result<DecodeConstants, DrawError> {
        decode_constants(self.space, clear.color)
    }
}

pub(crate) struct DirectTargetFramebuffers {
    pub(crate) loading: RenderTargetFramebuffer,
    pub(crate) clearing: RenderTargetFramebuffer,
    pub(crate) discarding: RenderTargetFramebuffer,
}

#[derive(Default)]
pub(crate) struct SurfaceOutput {
    passes: EncodePasses,
    targets: Vec<EncodedTarget>,
    direct_targets: Vec<(TargetFormat, DirectTargetFramebuffers)>,
}

#[derive(Default)]
struct EncodePasses(HashMap<(OutputTexels, TargetPixels), Arc<RenderPass>>);

impl EncodePasses {
    fn pass(
        &mut self,
        device: &Arc<Device>,
        output: &OutputImage,
    ) -> Result<Arc<RenderPass>, VulkanDrawError> {
        match self.0.entry((output.texels, output.pixels)) {
            Entry::Occupied(known) => Ok(Arc::clone(known.get())),
            Entry::Vacant(missing) => {
                let pass = render_pass(device, output.format(), output.pixels.load())?;
                Ok(Arc::clone(missing.insert(pass)))
            }
        }
    }
}

struct EncodedTarget {
    framebuffer: RenderTargetFramebuffer,
    pixels: Option<Arc<DescriptorSet>>,
}

impl SurfaceOutput {
    pub(crate) fn direct_framebuffers(
        &mut self,
        pipelines: &Pipelines,
        target: &RenderTarget,
        format: TargetFormat,
    ) -> Result<&DirectTargetFramebuffers, VulkanDrawError> {
        let known = (self.direct_targets.iter()).position(|(known_format, framebuffers)| {
            *known_format == format && framebuffers.loading.draws_into(target)
        });
        let index = if let Some(index) = known {
            index
        } else {
            let passes = (pipelines.shapes().passes_for(format)).ok_or(
                VulkanDrawError::RenderTargetFormat {
                    format: target.format(),
                    color_space: target.color_space(),
                },
            )?;
            let framebuffers = DirectTargetFramebuffers {
                loading: created(RenderTargetFramebuffer::new(&passes.loading, target))?,
                clearing: created(RenderTargetFramebuffer::new(&passes.clearing, target))?,
                discarding: created(RenderTargetFramebuffer::new(&passes.discarding, target))?,
            };
            self.direct_targets.push((format, framebuffers));
            self.direct_targets.len() - 1
        };
        Ok(&self.direct_targets[index].1)
    }

    pub(crate) fn record(
        &mut self,
        recording: &mut Recording,
        pipelines: &Pipelines,
        root: &WorkingRoot,
        target: &RenderTarget,
        output: &OutputImage,
        region: &PixelRange,
    ) -> Result<(), DrawError> {
        let constants = output.constants()?;
        let Some(area) = written_area(region)? else {
            return Ok(());
        };
        let pipeline = pipelines.pipeline(output.encoding())?;
        let framebuffer = &self
            .target_of(pipelines.device(), target, output)?
            .framebuffer;
        let record = VulkanDrawError::at(BackendStep::RecordFrame);
        let tiles = framebuffer.aligned_area(area).map_err(&record)?;
        (recording.record_render_target_pass_over(framebuffer, tiles, |pass| {
            pass.set_scissor(area)?;
            pass.bind_pipeline(pipeline)?;
            pass.bind_descriptor_sets(&[root.encode_set()])?;
            pass.push_constants(ShaderStage::Fragment, bytemuck::bytes_of(&constants))?;
            pass.draw(COVER_TRIANGLE_VERTICES, 1, 0)
        }))
        .map_err(record)?;
        Ok(())
    }

    pub(crate) fn decode(
        &mut self,
        recording: &mut Recording,
        pipelines: &Pipelines,
        into: &TargetImage,
        target: &RenderTarget,
        output: &OutputImage,
        clear: &PassClear,
    ) -> Result<(usize, usize), DrawError> {
        let constants = output.decode_constants(clear)?;
        let Some(area) = written_area(&clear.range)? else {
            return Ok((0, 0));
        };
        let pipeline = pipelines.pipeline(PipelineKey::Decode)?;
        let encoded = self.target_of(pipelines.device(), target, output)?;
        let pixels = match &encoded.pixels {
            Some(pixels) => Arc::clone(pixels),
            None => Arc::clone(encoded.pixels.insert(sampled_target(pipelines, target)?)),
        };
        let record = VulkanDrawError::at(BackendStep::RecordFrame);
        (recording.transition(target, SAMPLED)).map_err(&record)?;
        let loading = into.loading();
        let tiles = loading.aligned_area(area).map_err(&record)?;
        (recording.record_render_pass_over(loading, tiles, |pass| {
            pass.set_scissor(area)?;
            pass.bind_pipeline(pipeline)?;
            pass.bind_descriptor_sets(&[&pixels])?;
            pass.push_constants(ShaderStage::Fragment, bytemuck::bytes_of(&constants))?;
            pass.draw(COVER_TRIANGLE_VERTICES, 1, 0)
        }))
        .map_err(record)?;
        Ok((1, 1))
    }

    fn target_of(
        &mut self,
        device: &Arc<Device>,
        target: &RenderTarget,
        output: &OutputImage,
    ) -> Result<&mut EncodedTarget, VulkanDrawError> {
        let pass = self.passes.pass(device, output)?;
        let known = (self.targets.iter()).position(|known| {
            known.framebuffer.draws_into(target)
                && Arc::ptr_eq(known.framebuffer.render_pass(), &pass)
        });
        let index = if let Some(index) = known {
            index
        } else {
            self.targets.push(EncodedTarget {
                framebuffer: created(RenderTargetFramebuffer::new(&pass, target))?,
                pixels: None,
            });
            self.targets.len() - 1
        };
        Ok(&mut self.targets[index])
    }
}

fn allocate_single_image_set(pipelines: &Pipelines) -> Result<DescriptorSet, VulkanDrawError> {
    let layout = &pipelines.shapes().sets.single_image;
    created(DescriptorPool::new(layout, NonZeroU32::MIN).and_then(|mut pool| pool.allocate()))
}

pub(crate) fn sampled_working(
    pipelines: &Pipelines,
    target: &TargetImage,
) -> Result<Arc<DescriptorSet>, VulkanDrawError> {
    let mut set = allocate_single_image_set(pipelines)?;
    created(set.write_sampled_image(
        SINGLE_IMAGE_BINDING,
        target.view(),
        SampledLayout::ShaderReadOnly,
    ))?;
    Ok(Arc::new(set))
}

fn sampled_target(
    pipelines: &Pipelines,
    target: &RenderTarget,
) -> Result<Arc<DescriptorSet>, VulkanDrawError> {
    let mut set = allocate_single_image_set(pipelines)?;
    created(set.write_render_target(SINGLE_IMAGE_BINDING, target, SampledLayout::ShaderReadOnly))?;
    Ok(Arc::new(set))
}

#[cfg(test)]
mod tests;
