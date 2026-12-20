// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{BackendStep, VulkanDrawError};
use crate::pipelines::{LEVEL_FORMAT, PipelineKey, Pipelines, SINGLE_IMAGE_BINDING};
use crate::sampled_state::SAMPLED;
use crate::staged_uploads::StagedCopy;
use crate::surface_state::created;
use crate::uploaded_images::level_copy_region;
use ash::vk;
use lavashell_draw::{DrawError, WorkingImage};
use lavashell_draw_gpu::{CountedValue, LevelPlace};
use lavashell_draw_shaders::COVER_TRIANGLE_VERTICES;
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{
    Buffer, BufferDescription, BufferMemoryKind, BufferUse, BufferUses, Commands, CopyRegion,
    DescriptorPool, DescriptorSet, Device, DeviceQueue, Framebuffer, Image, ImageDescription,
    ImageView, Recording, ResidentImage, SampledLayout, ShaderStage,
};
use std::num::{NonZeroU32, NonZeroU64};
use std::ops::Add;
use std::sync::Arc;

struct HalvedLevel {
    place: LevelPlace,
    framebuffer: Arc<Framebuffer>,
}

pub(crate) struct LevelGeneration {
    atlas: Arc<ImageView>,
    staging: Arc<Buffer>,
    staged_bytes: usize,
    staged_base: StagedCopy,
    base: LevelPlace,
    levels: Vec<HalvedLevel>,
}

pub(crate) struct GeneratedLevels {
    recorded: RecordedPasses,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct RecordedPasses {
    pub(crate) passes: usize,
    pub(crate) draws: usize,
}

impl Add for RecordedPasses {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            passes: self.passes + other.passes,
            draws: self.draws + other.draws,
        }
    }
}

impl HalvedLevel {
    fn new(
        device: &Arc<Device>,
        pipelines: &Pipelines,
        place: LevelPlace,
    ) -> Result<Self, VulkanDrawError> {
        let image = created(Image::new(
            device,
            &ImageDescription {
                format: LEVEL_FORMAT.format(),
                extent: level_extent(place),
                usage: vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC,
            },
        ))?;
        let view = created(ImageView::new(&image))?;
        Ok(Self {
            place,
            framebuffer: created(Framebuffer::new(&pipelines.shapes().level_pass, &view))?,
        })
    }

    fn image(&self) -> &Arc<Image> {
        self.framebuffer.view().image()
    }

    const fn in_own_image(&self) -> LevelPlace {
        LevelPlace {
            left: 0,
            top: 0,
            extent: self.place.extent,
        }
    }
}

const fn level_extent(place: LevelPlace) -> vk::Extent2D {
    vk::Extent2D {
        width: place.extent.width(),
        height: place.extent.height(),
    }
}

impl LevelGeneration {
    pub(crate) fn new(
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        pipelines: &Pipelines,
        atlas: &Arc<ImageView>,
        places: &[LevelPlace],
        pixels: &WorkingImage,
    ) -> Result<Option<Self>, DrawError> {
        let Some((&base, halved)) = places.split_first() else {
            return Ok(None);
        };
        if halved.is_empty() {
            return Ok(None);
        }
        let Some(region) = level_copy_region(base) else {
            return Ok(None);
        };
        let mut texels = vec![[0; 4]; pixels.pixels().len()];
        pixels.write_f16_texels(&mut texels)?;
        let bytes: &[u8] = bytemuck::cast_slice(&texels);
        let staging = staging_of(device, queue, bytes)?;
        Ok(Some(Self {
            atlas: Arc::clone(atlas),
            staged_base: StagedCopy {
                image: Arc::clone(atlas.image()),
                offset: 0,
                region,
            },
            staging,
            staged_bytes: bytes.len(),
            base,
            levels: (halved.iter())
                .map(|&place| HalvedLevel::new(device, pipelines, place))
                .collect::<Result<_, _>>()?,
        }))
    }

    pub(crate) const fn staged_bytes(&self) -> usize {
        self.staged_bytes
    }

    fn sampled_sets(
        &self,
        pipelines: &Pipelines,
    ) -> Result<Vec<Arc<DescriptorSet>>, VulkanDrawError> {
        let bind = VulkanDrawError::at::<lavashell_vulkan::Error>(BackendStep::BindFrameData);
        let views = std::iter::once(&self.atlas).chain(
            self.levels
                .iter()
                .take(self.levels.len().saturating_sub(1))
                .map(|level| level.framebuffer.view()),
        );
        let count = u32::try_from(self.levels.len())
            .map_err(VulkanDrawError::range(CountedValue::DescriptorSets))?;
        let count = NonZeroU32::new(count)
            .ok_or(VulkanDrawError::too_large(CountedValue::DescriptorSets))?;
        let layout = &pipelines.shapes().sets.single_image;
        let mut pool =
            DescriptorPool::new(layout, count).map_err(|failure| bind(failure.into()))?;
        views
            .map(|view| {
                let mut set = (pool.allocate()).map_err(|failure| bind(failure.into()))?;
                (set.write_sampled_image(
                    SINGLE_IMAGE_BINDING,
                    view,
                    SampledLayout::ShaderReadOnly,
                ))
                .map_err(&bind)?;
                Ok(Arc::new(set))
            })
            .collect()
    }

    fn record(
        &self,
        recording: &mut Recording,
        pipelines: &Pipelines,
    ) -> Result<RecordedPasses, VulkanDrawError> {
        let record = VulkanDrawError::at(BackendStep::GenerateImageLevels);
        (self.staged_base.record(recording, &self.staging)).map_err(&record)?;
        let sets = self.sampled_sets(pipelines)?;
        let halve = pipelines.pipeline(PipelineKey::HalveLevel)?;
        let mut source = (self.atlas.image(), self.base);
        for (level, set) in self.levels.iter().zip(&sets) {
            let (source_image, source_place) = source;
            (recording.transition(source_image, SAMPLED)).map_err(&record)?;
            let drawn = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
            (recording.discard(level.image(), drawn)).map_err(&record)?;
            let constants = source_place.constants_into(level.in_own_image());
            (recording.record_render_pass(&level.framebuffer, |pass| {
                pass.bind_pipeline(halve)?;
                pass.bind_descriptor_sets(&[set])?;
                pass.push_constants(ShaderStage::Fragment, bytemuck::bytes_of(&constants))?;
                pass.draw(COVER_TRIANGLE_VERTICES, 1, 0)
            }))
            .map_err(&record)?;
            source = (level.image(), level.in_own_image());
        }
        for level in &self.levels {
            let Some(destination_region) = level_copy_region(level.place) else {
                continue;
            };
            let source_region = CopyRegion::at_origin(destination_region.extent);
            (recording.copy_image(
                level.image(),
                source_region,
                self.atlas.image(),
                destination_region,
            ))
            .map_err(&record)?;
        }
        (recording.transition(self.atlas.image(), SAMPLED)).map_err(record)?;
        Ok(RecordedPasses {
            passes: self.levels.len(),
            draws: self.levels.len(),
        })
    }
}

impl GeneratedLevels {
    pub(crate) fn submit(
        device: &Arc<Device>,
        queue: &mut DeviceQueue,
        pipelines: &Pipelines,
        generations: &[(&ResidentImage, &LevelGeneration)],
    ) -> Result<Option<Self>, VulkanDrawError> {
        if generations.is_empty() {
            return Ok(None);
        }
        let generate = VulkanDrawError::at(BackendStep::GenerateImageLevels);
        let mut recording = (Commands::new(device))
            .and_then(Commands::record)
            .map_err(&generate)?;
        let mut recorded = RecordedPasses::default();
        for &(resident, generation) in generations {
            (recording.track_resident(queue, resident)).map_err(&generate)?;
            recorded = recorded + generation.record(&mut recording, pipelines)?;
        }
        let submitted = (recording.finish())
            .and_then(|recorded| recorded.submit(queue))
            .map_err(generate)?;
        drop(submitted);
        Ok(Some(Self { recorded }))
    }

    pub(crate) const fn recorded(&self) -> RecordedPasses {
        self.recorded
    }
}

fn staging_of(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    bytes: &[u8],
) -> Result<Arc<Buffer>, VulkanDrawError> {
    let upload = VulkanDrawError::at(BackendStep::UploadFrameData);
    let size = (u64::try_from(bytes.len()).ok())
        .and_then(NonZeroU64::new)
        .ok_or(VulkanDrawError::too_large(CountedValue::BufferBytes))?;
    let description = BufferDescription {
        size,
        uses: BufferUses::new([BufferUse::TransferSource]),
        memory: BufferMemoryKind::HostUpload,
    };
    let staging = Buffer::new(device, description).map_err(&upload)?;
    staging.write(queue, 0, bytes).map_err(upload)?;
    Ok(staging)
}
