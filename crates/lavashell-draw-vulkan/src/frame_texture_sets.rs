// SPDX-License-Identifier: GPL-3.0-only
use crate::FastHashMap;
use crate::error::{BackendStep, VulkanDrawError};
use crate::external_layouts::EXTERNAL_BINDING;
use crate::pipelines::SINGLE_IMAGE_BINDING;
use crate::resources::ReservedSets;
use crate::steps::{DrawRun, Shading};
use lavashell_draw_shaders::{ShaderResource, TextureSlot};
use lavashell_vulkan::{
    DescriptorSet, ExternalSampling, ImageView, RenderTarget, SampledLayout, Sampler,
};
use std::collections::hash_map::Entry;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TextureLayout {
    Textures,
    External(ExternalSampling),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SampledImage<View> {
    Uploaded(View),
    External(View),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TextureViews<View> {
    pub(crate) layer: Option<View>,
    pub(crate) mask: Option<View>,
    pub(crate) image: Option<SampledImage<View>>,
    pub(crate) destination: Option<View>,
}

pub(crate) struct ReservedTextureSets<'pool> {
    pub(crate) textures: ReservedSets<'pool>,
    pub(crate) single_image: ReservedSets<'pool>,
    pub(crate) external: FastHashMap<ExternalSampling, ReservedSets<'pool>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WrittenSet {
    Draw(TextureLayout, TextureViews<usize>),
    SingleImage(usize),
}

#[derive(Default)]
pub(crate) struct WrittenTextureSets {
    entries: FastHashMap<WrittenSet, Arc<DescriptorSet>>,
}

pub(crate) struct FrameTextureSets<'pool> {
    blank: Arc<ImageView>,
    linear_sampler: Arc<Sampler>,
    reserved: ReservedTextureSets<'pool>,
    written: &'pool mut WrittenTextureSets,
}

impl ReservedTextureSets<'_> {
    fn total_sets(&self) -> usize {
        self.textures.remaining()
            + self.single_image.remaining()
            + self
                .external
                .values()
                .map(ReservedSets::remaining)
                .sum::<usize>()
    }
}

impl TextureLayout {
    pub(crate) fn of(run: &DrawRun) -> Option<Self> {
        match run.shading {
            Shading::External(_, sampling) => Some(Self::External(sampling)),
            shading => shading
                .samples_textures(run.route)
                .then_some(Self::Textures),
        }
    }
}

impl<View> SampledImage<View> {
    fn map<Mapped>(&self, mut mapped: impl FnMut(&View) -> Mapped) -> SampledImage<Mapped> {
        match self {
            Self::Uploaded(view) => SampledImage::Uploaded(mapped(view)),
            Self::External(view) => SampledImage::External(mapped(view)),
        }
    }
}

impl<View> TextureViews<View> {
    fn map<Mapped>(&self, mut mapped: impl FnMut(&View) -> Mapped) -> TextureViews<Mapped> {
        TextureViews {
            layer: self.layer.as_ref().map(&mut mapped),
            mask: self.mask.as_ref().map(&mut mapped),
            image: self.image.as_ref().map(|image| image.map(&mut mapped)),
            destination: self.destination.as_ref().map(&mut mapped),
        }
    }

    const fn in_slot(&self, slot: TextureSlot) -> Option<&View> {
        match (slot, &self.image) {
            (TextureSlot::Layer, _) => self.layer.as_ref(),
            (TextureSlot::Destination, _) => self.destination.as_ref(),
            (TextureSlot::Mask, _) => self.mask.as_ref(),
            (TextureSlot::Image, Some(SampledImage::Uploaded(view))) => Some(view),
            (TextureSlot::Image, Some(SampledImage::External(_)) | None) => None,
        }
    }

    const fn external(&self) -> Option<&View> {
        match &self.image {
            Some(SampledImage::External(view)) => Some(view),
            Some(SampledImage::Uploaded(_)) | None => None,
        }
    }
}

impl<'pool> FrameTextureSets<'pool> {
    pub(crate) fn new(
        blank: Arc<ImageView>,
        linear_sampler: Arc<Sampler>,
        reserved: ReservedTextureSets<'pool>,
        written: &'pool mut WrittenTextureSets,
    ) -> Self {
        written.entries.clear();
        written.entries.reserve(reserved.total_sets());
        Self {
            blank,
            linear_sampler,
            reserved,
            written,
        }
    }

    pub(crate) fn set(
        &mut self,
        layout: TextureLayout,
        views: &TextureViews<&Arc<ImageView>>,
    ) -> Result<Arc<DescriptorSet>, VulkanDrawError> {
        let written = WrittenSet::Draw(layout, views.map(|view| Arc::as_ptr(view).addr()));
        let missing = match self.written.entries.entry(written) {
            Entry::Occupied(written) => return Ok(Arc::clone(written.get())),
            Entry::Vacant(missing) => missing,
        };
        let reserved = match layout {
            TextureLayout::Textures => &mut self.reserved.textures,
            TextureLayout::External(sampling) => (self.reserved.external.get_mut(&sampling))
                .ok_or(VulkanDrawError::ExternalSamplingNotPrepared { sampling })?,
        };
        let bind = VulkanDrawError::at(BackendStep::BindFrameData);
        let mut set = reserved.allocate()?;
        set.write_batch(|writes| {
            for slot in TextureSlot::ALL {
                let view = views.in_slot(slot).copied().unwrap_or(&self.blank);
                writes.sampled_image(slot.binding(), view, SampledLayout::ShaderReadOnly)?;
            }
            writes.sampler(
                ShaderResource::LinearSampler.binding().binding,
                &self.linear_sampler,
            )?;
            if let Some(view) = views.external() {
                writes.combined_image(EXTERNAL_BINDING, view, SampledLayout::ShaderReadOnly)?;
            }
            Ok(())
        })
        .map_err(bind)?;
        Ok(Arc::clone(missing.insert(Arc::new(set))))
    }

    pub(crate) fn single_image(
        &mut self,
        view: &Arc<ImageView>,
    ) -> Result<Arc<DescriptorSet>, VulkanDrawError> {
        let missing = match self
            .written
            .entries
            .entry(WrittenSet::SingleImage(Arc::as_ptr(view).addr()))
        {
            Entry::Occupied(written) => return Ok(Arc::clone(written.get())),
            Entry::Vacant(missing) => missing,
        };
        let mut set = self.reserved.single_image.allocate()?;
        (set.write_sampled_image(SINGLE_IMAGE_BINDING, view, SampledLayout::ShaderReadOnly))
            .map_err(VulkanDrawError::at(BackendStep::BindFrameData))?;
        Ok(Arc::clone(missing.insert(Arc::new(set))))
    }

    pub(crate) fn single_render_target(
        &mut self,
        target: &RenderTarget,
    ) -> Result<Arc<DescriptorSet>, VulkanDrawError> {
        let mut set = self.reserved.single_image.allocate()?;
        (set.write_render_target(SINGLE_IMAGE_BINDING, target, SampledLayout::ShaderReadOnly))
            .map_err(VulkanDrawError::at(BackendStep::BindFrameData))?;
        Ok(Arc::new(set))
    }
}

impl Drop for FrameTextureSets<'_> {
    fn drop(&mut self) {
        self.written.entries.clear();
    }
}

#[cfg(test)]
mod tests;
