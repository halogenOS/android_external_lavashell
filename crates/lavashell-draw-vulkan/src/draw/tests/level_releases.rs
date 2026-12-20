// SPDX-License-Identifier: GPL-3.0-only
use crate::VulkanDrawBackend;
use crate::test_device::{
    DeviceTestFailure, create_render_target, new_draw_backend, open_test_device,
};
use ash::vk;
use lavashell_draw::{
    CanvasBackend, DrawError, ExecutionPlan, FramePlanner, FrameSession, ImageBrush, ImageHandle,
    ImageSampling, ImageSource, PixelExtent, PixelRect, WorkingImage, WorkingPixel,
};
use lavashell_vulkan::{DeviceQueue, RenderTarget};
use std::num::NonZeroUsize;
use std::sync::Arc;

const SIDE: u32 = 96;
const IN_FLIGHT_DEPTH: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

fn gradient_image(width: u32, height: u32) -> Result<ImageHandle, DeviceTestFailure> {
    let pixels = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| {
            WorkingPixel::new([
                f64::from(x) / f64::from(width),
                f64::from(y) / f64::from(height),
                0.5,
                1.0,
            ])
        })
        .collect::<Result<Vec<_>, _>>()?;
    let image = WorkingImage::from_pixels(PixelExtent::new(width, height)?, pixels)?;
    ImageHandle::new(Arc::new(image)).ok_or(DeviceTestFailure::ImageIdsUsedUp)
}

fn mipmapped(image: &ImageHandle, destination: PixelRect) -> ImageBrush {
    ImageBrush {
        image: ImageSource::Decoded {
            image: image.clone(),
            sampling: ImageSampling::Mipmapped,
        },
        source: PixelRect::from_extent(image.pixels().extent()),
        destination,
    }
}

fn mipmapped_pair([first, second]: [&ImageHandle; 2]) -> Result<ExecutionPlan, DeviceTestFailure> {
    let brushes = [
        mipmapped(first, PixelRect::from_edges(5.0, 7.0, 29.0, 25.0)?),
        mipmapped(second, PixelRect::from_edges(40.0, 33.0, 72.0, 57.0)?),
    ];
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
    draft.draw(|leaf| brushes.into_iter().for_each(|brush| leaf.draw_image(brush)));
    Ok(FramePlanner::default().plan(draft.finish_borrowed())?)
}

fn draw_on_every_slot(
    backend: &mut VulkanDrawBackend,
    queue: &mut DeviceQueue,
    target: &mut RenderTarget,
    plan: &ExecutionPlan,
) -> Result<(), DeviceTestFailure> {
    let depth = target.image_count();
    for () in std::iter::repeat_n((), depth) {
        match backend.execute_plan(&mut target.on(queue), plan) {
            Ok(drawn) => drop(drawn),
            Err(DrawError::TargetBusy) => {
                queue.wait_until_idle()?;
                let drawn = backend.execute_plan(&mut target.on(queue), plan)?;
                drop(drawn);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[test]
fn the_levels_a_draw_generated_go_once_their_generation_finished_while_the_surface_draws_no_more()
-> Result<(), DeviceTestFailure> {
    let mut pooled = open_test_device()?;
    let mut backend = new_draw_backend(&mut pooled)?;
    let (device, queue) = pooled.device_and_queue();
    let extent = vk::Extent2D {
        width: SIDE,
        height: SIDE,
    };
    let mut target = create_render_target(device, queue, extent)?.with_image_count(IN_FLIGHT_DEPTH);
    let (held, uploaded) = (gradient_image(64, 48)?, gradient_image(64, 48)?);
    let warm = mipmapped_pair([&held, &held])?;
    let generating = mipmapped_pair([&held, &uploaded])?;
    draw_on_every_slot(&mut backend, queue, &mut target, &warm)?;
    queue.wait_until_idle()?;
    draw_on_every_slot(&mut backend, queue, &mut target, &warm)?;
    queue.wait_until_idle()?;
    let _generating_frame = backend.execute_plan(&mut target.on(queue), &generating)?;
    let while_generating = device.memory_in_use().allocations;
    queue.wait_until_idle()?;
    let once_released = device.memory_in_use().allocations;
    assert!(
        while_generating > once_released,
        "{while_generating} {once_released}"
    );
    draw_on_every_slot(&mut backend, queue, &mut target, &generating)?;
    queue.wait_until_idle()?;
    assert_eq!(device.memory_in_use().allocations, once_released);
    Ok(())
}
