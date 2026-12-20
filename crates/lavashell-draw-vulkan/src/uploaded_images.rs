// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::level_generation::{GeneratedLevels, LevelGeneration};
use crate::pipelines::{PipelineKey, Pipelines, WORKING_FORMAT};
use crate::sampled_state::SAMPLED;
use crate::staged_uploads::{StagedCopy, texel_staging};
use crate::surface_state::created;
use ash::vk;
use lavashell_draw::DrawError;
use lavashell_draw_gpu::{HeldImages, ImageKey, ImageUse, LevelPlace, StagedBytes};
use lavashell_vulkan::{
    CopyExtent, CopyRegion, Device, DeviceQueue, ImageDescription, ImageView, Recording,
    ResidentImage,
};
use std::num::NonZeroU32;
use std::sync::Arc;

pub(crate) struct UploadedImage {
    image: ResidentImage,
    view: Arc<ImageView>,
}

#[derive(Default)]
pub(crate) struct UploadedImages {
    planned: lavashell_draw_gpu::UploadedImages<UploadedImage>,
}

pub(crate) struct FrameImages {
    planned: lavashell_draw_gpu::FrameImages<UploadedImage, LevelGeneration>,
}

fn image_usage() -> vk::ImageUsageFlags {
    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST
}

pub(crate) fn level_copy_region(place: LevelPlace) -> Option<CopyRegion> {
    Some(CopyRegion {
        x: place.left,
        y: place.top,
        extent: CopyExtent {
            width: NonZeroU32::new(place.extent.width())?,
            height: NonZeroU32::new(place.extent.height())?,
        },
    })
}

impl UploadedImage {
    fn stage(
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        pipelines: &Pipelines,
        image_use: &ImageUse,
        staged: &mut StagedBytes,
        copies: &mut Vec<StagedCopy>,
    ) -> Result<(Self, Option<LevelGeneration>), DrawError> {
        let base = image_use.handle.pixels();
        let levels = image_use.key.levels;
        let places = levels.places(base.extent())?;
        let reach = |edge: fn(&LevelPlace) -> u32| places.iter().map(edge).max().unwrap_or(0);
        let description = ImageDescription {
            format: WORKING_FORMAT.format(),
            extent: vk::Extent2D {
                width: reach(|place| place.left + place.extent.width()),
                height: reach(|place| place.top + place.extent.height()),
            },
            usage: image_usage(),
        };
        let image = created(ResidentImage::new(device, &description, SAMPLED.layout))?;
        let view = created(ImageView::new(image.image()))?;
        let generation = LevelGeneration::new(device, queue, pipelines, &view, &places, base)?;
        if generation.is_none() {
            let staging = texel_staging(device.buffer_offset_alignment(), WORKING_FORMAT)?;
            let size = [base.extent().width(), base.extent().height()];
            let (staged_texels, texels) =
                (staged.reserve_texels(staging, size)).map_err(VulkanDrawError::from)?;
            base.write_f16_texels(texels)?;
            let offset = staged_texels.offset;
            copies.extend(
                (places.first().copied())
                    .and_then(level_copy_region)
                    .map(|region| StagedCopy {
                        image: Arc::clone(image.image()),
                        offset,
                        region,
                    }),
            );
        }
        Ok((Self { image, view }, generation))
    }
}

impl UploadedImages {
    pub(crate) fn prepare(
        &mut self,
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        pipelines: &Pipelines,
        held: &HeldImages<UploadedImage>,
        uses: &[ImageUse],
        staged: &mut StagedBytes,
    ) -> Result<(FrameImages, Vec<StagedCopy>), DrawError> {
        let mut copies = Vec::new();
        let planned = self.planned.prepare(held, uses, |image_use| {
            UploadedImage::stage(device, queue, pipelines, image_use, staged, &mut copies)
        })?;
        Ok((FrameImages { planned }, copies))
    }

    pub(crate) fn publish(&mut self, frame: &FrameImages) {
        self.planned.publish(&frame.planned);
    }
}

impl FrameImages {
    pub(crate) fn images(&self) -> impl Iterator<Item = (&ImageKey, &Arc<UploadedImage>)> {
        self.planned.images()
    }

    pub(crate) fn pipelines(&self) -> impl Iterator<Item = PipelineKey> + use<> {
        let generates = self.planned.generations().next().is_some();
        generates.then_some(PipelineKey::HalveLevel).into_iter()
    }

    pub(crate) fn track(
        &self,
        recording: &mut Recording,
        queue: &DeviceQueue,
    ) -> Result<(), VulkanDrawError> {
        for (_, uploaded) in self.planned.images() {
            (recording.track_resident(queue, &uploaded.image))
                .map_err(VulkanDrawError::at(BackendStep::RecordFrame))?;
        }
        Ok(())
    }

    pub(crate) fn generate_levels(
        &self,
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        pipelines: &Pipelines,
    ) -> Result<Option<GeneratedLevels>, VulkanDrawError> {
        let generations: Vec<_> = self.generations().collect();
        GeneratedLevels::submit(device, queue, pipelines, &generations)
    }

    pub(crate) fn level_staged_bytes(&self) -> usize {
        self.generations()
            .map(|(_, generation)| generation.staged_bytes())
            .sum()
    }

    fn generations(&self) -> impl Iterator<Item = (&ResidentImage, &LevelGeneration)> {
        (self.planned.generations()).map(|(uploaded, generation)| (&uploaded.image, generation))
    }

    pub(crate) fn view(&self, key: ImageKey) -> Result<&Arc<ImageView>, VulkanDrawError> {
        Ok(&self.planned.image(key)?.view)
    }
}

#[cfg(test)]
mod tests;
