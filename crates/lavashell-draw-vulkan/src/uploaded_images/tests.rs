// SPDX-License-Identifier: GPL-3.0-only
use super::UploadedImage;
use crate::VulkanDrawBackend;
use crate::pipelines::WORKING_FORMAT;
use crate::test_device::{
    DeviceTestFailure, copy_offset_alignment, create_render_target, new_draw_backend,
    open_test_device,
};
use ash::vk;
use lavashell_draw::{
    CanvasBackend, DrawError, FramePlanner, FrameSession, ImageBrush, ImageHandle, ImageSampling,
    ImageSource, PixelExtent, PixelRect, WorkingImage, WorkingPixel,
};
use lavashell_draw_gpu::{ImageKey, ImageLevels, ImageUse};
use lavashell_test_vulkan::PooledTestDevice;
use lavashell_vulkan::{QueuedTarget, RenderTarget};
use std::sync::Arc;

const SIDE: u32 = 32;
const IMAGE_WIDTH: u32 = 6;
const IMAGE_HEIGHT: u32 = 5;

fn checkered_image() -> Result<ImageHandle, DeviceTestFailure> {
    let pixels = (0..IMAGE_WIDTH * IMAGE_HEIGHT)
        .map(|at| WorkingPixel::new([f64::from(at % 2), 0.5, 0.25, 1.0]))
        .collect::<Result<Vec<_>, _>>()?;
    let extent = PixelExtent::new(IMAGE_WIDTH, IMAGE_HEIGHT)?;
    let image = WorkingImage::from_pixels(extent, pixels)?;
    ImageHandle::new(Arc::new(image)).ok_or(DeviceTestFailure::ImageIdsUsedUp)
}

fn linear_use(image: &ImageHandle) -> ImageUse {
    ImageUse {
        key: ImageKey {
            id: image.id(),
            levels: ImageLevels::Base,
        },
        handle: image.clone(),
    }
}

struct Surfaces {
    backend: VulkanDrawBackend,
    targets: Vec<RenderTarget>,
    device: PooledTestDevice,
}

impl Surfaces {
    fn new(count: usize) -> Result<Self, DeviceTestFailure> {
        let mut device = open_test_device()?;
        let backend = new_draw_backend(&mut device)?;
        let extent = vk::Extent2D {
            width: SIDE,
            height: SIDE,
        };
        let targets = {
            let (device_ref, queue) = device.device_and_queue();
            (0..count)
                .map(|_| create_render_target(device_ref, queue, extent))
                .collect::<Result<_, _>>()?
        };
        Ok(Self {
            backend,
            targets,
            device,
        })
    }

    fn draw(
        &mut self,
        surface: usize,
        image: Option<(&ImageHandle, ImageSampling)>,
    ) -> Result<usize, DeviceTestFailure> {
        let mut session = FrameSession::default();
        let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
        let brush = image
            .map(|(image, sampling)| {
                Ok::<_, DrawError>(ImageBrush {
                    image: ImageSource::Decoded {
                        image: image.clone(),
                        sampling,
                    },
                    source: PixelRect::from_extent(image.pixels().extent()),
                    destination: PixelRect::from_edges(2.0, 3.0, 26.0, 23.0)?,
                })
            })
            .transpose()?;
        draft.draw(|leaf| brush.into_iter().for_each(|brush| leaf.draw_image(brush)));
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        let target = (self.targets.get_mut(surface)).ok_or(DeviceTestFailure::Missing("target"))?;
        let completed = (self.backend).execute_plan(&mut target.on(self.device.queue()), &plan)?;
        Ok(completed.metrics.uploaded_bytes)
    }

    fn held(&self, surface: usize, key: ImageKey) -> Option<Arc<UploadedImage>> {
        let target = self.targets.get(surface)?;
        let held = &self.backend.renders.get(target.key())?.state.images;
        held.held().image(key)
    }

    fn retire(&mut self, surface: usize) -> Result<(), DeviceTestFailure> {
        let target = self
            .targets
            .get(surface)
            .ok_or(DeviceTestFailure::Missing("target"))?;
        CanvasBackend::<QueuedTarget<'_>>::retire(&mut self.backend, target.key());
        Ok(())
    }
}

fn image_bytes(image: &ImageHandle) -> Result<usize, DeviceTestFailure> {
    Ok(image.pixels().extent().pixel_count() * usize::try_from(WORKING_FORMAT.texel_bytes())?)
}

#[test]
fn an_image_uploads_once_over_many_frames() -> Result<(), DeviceTestFailure> {
    let mut surfaces = Surfaces::new(1)?;
    let image = checkered_image()?;
    let drawn = Some((&image, ImageSampling::Linear));
    let first = surfaces.draw(0, drawn)?;
    let again = surfaces.draw(0, drawn)?;
    for _ in 0..3 {
        assert_eq!(surfaces.draw(0, drawn)?, again);
    }
    let alignment = copy_offset_alignment(&surfaces.device, WORKING_FORMAT)?;
    let padding_before_the_image = (first - again) - image_bytes(&image)?;
    assert!(
        padding_before_the_image < alignment,
        "the image starts at the first multiple of {alignment} bytes after the words of the frame, \
         but {padding_before_the_image} bytes of padding precede it"
    );
    assert!(surfaces.held(0, linear_use(&image).key).is_some());
    Ok(())
}

#[test]
fn a_mip_chain_uploads_only_its_base_level() -> Result<(), DeviceTestFailure> {
    let mut surfaces = Surfaces::new(1)?;
    let image = checkered_image()?;
    let drawn = Some((&image, ImageSampling::Mipmapped));
    let first = surfaces.draw(0, drawn)?;
    let again = surfaces.draw(0, drawn)?;
    let alignment = copy_offset_alignment(&surfaces.device, WORKING_FORMAT)?;
    let staged_for_the_image = first - again;
    let base = image_bytes(&image)?;
    assert!(
        (base..base + alignment).contains(&staged_for_the_image),
        "a mip chain stages its {base} bytes of base texels, but the frame staged {staged_for_the_image} bytes for it"
    );
    Ok(())
}

#[test]
fn an_image_goes_once_every_frame_that_drew_it_finished_and_the_next_frame_draws_without_it()
-> Result<(), DeviceTestFailure> {
    let mut surfaces = Surfaces::new(1)?;
    let image = checkered_image()?;
    let key = linear_use(&image).key;
    assert!(surfaces.draw(0, Some((&image, ImageSampling::Linear)))? >= image_bytes(&image)?);
    let uploaded = (surfaces.held(0, key).as_ref())
        .map(Arc::downgrade)
        .ok_or(DeviceTestFailure::Missing("held image"))?;
    surfaces.device.queue().wait_until_idle()?;
    assert_eq!(surfaces.draw(0, None)?, 0);
    assert!(surfaces.held(0, key).is_none());
    assert_eq!(uploaded.strong_count(), 0);
    Ok(())
}

#[test]
fn surfaces_of_one_device_upload_an_image_once_and_sample_the_same_texture()
-> Result<(), DeviceTestFailure> {
    let mut surfaces = Surfaces::new(3)?;
    let image = checkered_image()?;
    for sampling in [ImageSampling::Linear, ImageSampling::Mipmapped] {
        let drawn = Some((&image, sampling));
        let key = ImageKey {
            id: image.id(),
            levels: ImageLevels::of(sampling),
        };
        let uploading = surfaces.draw(0, drawn)?;
        let following = [surfaces.draw(1, drawn)?, surfaces.draw(2, drawn)?];
        let steady = surfaces.draw(0, drawn)?;
        assert!(uploading > steady);
        assert_eq!(following, [steady; 2]);
        let held = (0..3)
            .map(|surface| surfaces.held(surface, key))
            .collect::<Option<Vec<_>>>()
            .ok_or(DeviceTestFailure::Missing("held image"))?;
        assert!(held.iter().all(|image| Arc::ptr_eq(image, &held[0])));
    }
    Ok(())
}

#[test]
fn retiring_the_surface_that_uploaded_an_image_leaves_it_with_the_surfaces_still_drawing_it()
-> Result<(), DeviceTestFailure> {
    let mut surfaces = Surfaces::new(2)?;
    let image = checkered_image()?;
    let drawn = Some((&image, ImageSampling::Mipmapped));
    let key = ImageKey {
        id: image.id(),
        levels: ImageLevels::MipChain,
    };
    assert!(surfaces.draw(0, drawn)? >= image_bytes(&image)?);
    let steady = surfaces.draw(1, drawn)?;
    let uploaded = (surfaces.held(0, key).as_ref())
        .map(Arc::downgrade)
        .ok_or(DeviceTestFailure::Missing("held image"))?;
    surfaces.retire(0)?;
    assert_eq!(surfaces.draw(1, drawn)?, steady);
    let still_held = surfaces.held(1, key);
    assert!(
        (uploaded.upgrade().as_ref())
            .zip(still_held.as_ref())
            .is_some_and(|(uploaded, held)| Arc::ptr_eq(uploaded, held))
    );
    drop(still_held);
    surfaces.device.queue().wait_until_idle()?;
    assert_eq!(surfaces.draw(1, None)?, 0);
    assert_eq!(uploaded.strong_count(), 0);
    Ok(())
}
