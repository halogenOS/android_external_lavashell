// SPDX-License-Identifier: GPL-3.0-only
use crate::FastHashMap;
use crate::error::{BackendStep, VulkanDrawError};
use crate::pipelines::placed_set_layouts;
use crate::texture_slots::texture_layout_bindings;
use lavashell_draw_shaders::{
    BlendRoute, ExternalBrushing, FRAME_GROUP, ShaderResource, TEXTURE_GROUP,
};
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{
    DescriptorSetLayout, Device, ExternalSampler, ExternalSampling, ImageSamplerPair,
    PipelineLayout, PushConstantRange, ResourceSlot, ShaderStage, ShaderStages,
};
use std::collections::hash_map::Entry;
use std::sync::Arc;

const fn resource_slot(resource: ShaderResource) -> ResourceSlot {
    let place = resource.binding();
    ResourceSlot {
        set: place.group,
        binding: place.binding,
    }
}

pub(crate) const EXTERNAL_BINDING: u32 = ShaderResource::ExternalImage.binding().binding;
pub(crate) const EXTERNAL_PAIR: ImageSamplerPair = ImageSamplerPair {
    image: resource_slot(ShaderResource::ExternalImage),
    sampler: resource_slot(ShaderResource::ExternalSampler),
};

pub(crate) type ExternalRoute = (ExternalBrushing, ExternalSampling, BlendRoute);

pub(crate) struct ExternalBuild<'build> {
    pub(crate) device: &'build Arc<Device>,
    pub(crate) frame: &'build Arc<DescriptorSetLayout>,
    pub(crate) constants: &'build [PushConstantRange],
}

struct SampledThrough {
    set_layout: Arc<DescriptorSetLayout>,
    layout: Arc<PipelineLayout>,
}

#[derive(Default)]
pub(crate) struct ExternalLayouts {
    sets: FastHashMap<ExternalSampling, SampledThrough>,
}

impl SampledThrough {
    fn new(build: &ExternalBuild<'_>, sampling: ExternalSampling) -> Result<Self, VulkanDrawError> {
        let create = VulkanDrawError::at(BackendStep::CreatePipelines);
        let fragment = ShaderStages::new([ShaderStage::Fragment]);
        let sampler = ExternalSampler::new(build.device, sampling).map_err(&create)?;
        let sampled_images = texture_layout_bindings();
        let set_layout = (sampler.set_layout(&sampled_images, EXTERNAL_BINDING, fragment))
            .map_err(|error| create(error.into()))?;
        let layout = PipelineLayout::new(
            build.device,
            placed_set_layouts(&[(FRAME_GROUP, build.frame), (TEXTURE_GROUP, &set_layout)]),
            build.constants.to_vec(),
        )
        .map_err(&create)?;
        Ok(Self { set_layout, layout })
    }
}

impl ExternalLayouts {
    pub(crate) fn pipeline_layout(
        &mut self,
        build: &ExternalBuild<'_>,
        sampling: ExternalSampling,
    ) -> Result<&Arc<PipelineLayout>, VulkanDrawError> {
        let sampled = match self.sets.entry(sampling) {
            Entry::Occupied(created) => created.into_mut(),
            Entry::Vacant(missing) => missing.insert(SampledThrough::new(build, sampling)?),
        };
        Ok(&sampled.layout)
    }

    pub(crate) fn set_layout(
        &self,
        sampling: ExternalSampling,
    ) -> Result<&Arc<DescriptorSetLayout>, VulkanDrawError> {
        (self.sets.get(&sampling))
            .map(|sampled| &sampled.set_layout)
            .ok_or(VulkanDrawError::ExternalSamplingNotPrepared { sampling })
    }
}
