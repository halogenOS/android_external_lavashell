// SPDX-License-Identifier: GPL-3.0-only
use super::{PipelineKey, Pipelines, TargetFormat};
use crate::resources::{ReservedSets, SetPool};
use crate::sampled_state::SAMPLED;
use crate::test_device::{DeviceTestFailure, open_test_device_with};
use ash::vk;
use lavashell_draw::{BlurEdgeMode, PixelExtent, ProgramLayer, WorkingPixel};
use lavashell_draw_shaders::records::BlurConstants;
use lavashell_draw_shaders::shader_codes::ShaderCode;
use lavashell_draw_shaders::{BlurStep, COVER_TRIANGLE_VERTICES, ShaderResource};
use lavashell_enum_values::FlagSet;
use lavashell_test_draw_reference::{from_f16_bits, to_f16_bits};
use lavashell_test_vulkan::record_pipeline_cache_bytes;
use lavashell_test_vulkan_readback::{ImageContents, ReadableImageRequest, Reader};
use lavashell_vulkan::{
    Buffer, BufferDescription, BufferMemoryKind, BufferUse, BufferUses, Commands, CopyExtent,
    CopyRegion, Device, DeviceFeature, DeviceQueue, Features, Framebuffer, Image, ImageDescription,
    ImageView, SampledLayout, ShaderStage,
};
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::Arc;

const WIDTH: u32 = 24;
const HEIGHT: u32 = 20;

fn gaussian_half_kernel(radius: u32, sigma: f32) -> Result<Vec<[f32; 4]>, DeviceTestFailure> {
    let radius_u16 = u16::try_from(radius)?;
    let count = usize::try_from(2 * radius + 1)?;
    let mut full = Vec::with_capacity(count);
    let mut sum = 0.0_f32;
    for tap in 0..=2 * radius_u16 {
        let offset = f32::from(tap) - f32::from(radius_u16);
        let weight = (-(offset * offset) / (2.0 * sigma * sigma)).exp();
        sum += weight;
        full.push(weight);
    }
    let radius_usize = usize::try_from(radius)?;
    Ok(full[radius_usize..]
        .chunks(4)
        .map(|chunk| {
            let at = |index| chunk.get(index).copied().unwrap_or(0.0) / sum;
            [at(0), at(1), at(2), at(3)]
        })
        .collect())
}

fn source_bytes(format: TargetFormat) -> Result<Vec<u8>, DeviceTestFailure> {
    let extent = PixelExtent::new(WIDTH, HEIGHT)?;
    let range = extent.pixel_range();
    match format {
        TargetFormat::Rgba16F => {
            let mut bytes = Vec::with_capacity(usize::try_from(WIDTH * HEIGHT * 8)?);
            for (x, y) in range.pixels() {
                let border = x < 3 || y < 3 || x + 3 >= WIDTH || y + 3 >= HEIGHT;
                let checker = ((x / 3) + (y / 3)).is_multiple_of(2);
                let red = if border {
                    0.95
                } else {
                    f64::from(x) / f64::from(WIDTH)
                };
                let green = if checker {
                    0.85
                } else {
                    f64::from(y) / f64::from(HEIGHT)
                };
                let blue = f64::from((x * 7 + y * 11) % 23) / 22.0;
                let alpha = if x == 0 || y == 0 { 0.5 } else { 1.0 };
                let bits = to_f16_bits(WorkingPixel::new([red, green, blue, alpha])?)?;
                bytes.extend_from_slice(bytemuck::cast_slice(&bits));
            }
            Ok(bytes)
        }
        TargetFormat::Rgba8Srgb | TargetFormat::Bgra8Srgb => {
            let mut bytes = Vec::with_capacity(usize::try_from(WIDTH * HEIGHT * 4)?);
            for (x, y) in range.pixels() {
                let border = x < 3 || y < 3 || x + 3 >= WIDTH || y + 3 >= HEIGHT;
                let checker = ((x / 3) + (y / 3)).is_multiple_of(2);
                let red = if border {
                    240
                } else {
                    u8::try_from((x * 255) / WIDTH)?
                };
                let green = if checker {
                    210
                } else {
                    u8::try_from((y * 255) / HEIGHT)?
                };
                let blue = u8::try_from(((x * 7 + y * 11) % 23) * 11)?;
                let alpha = if x == 0 || y == 0 { 128 } else { 255 };
                bytes.extend_from_slice(&[red, green, blue, alpha]);
            }
            Ok(bytes)
        }
    }
}

fn uploaded_buffer(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    bytes: &[u8],
    usage: BufferUse,
) -> Result<Arc<Buffer>, DeviceTestFailure> {
    let size = NonZeroU64::try_from(u64::try_from(bytes.len())?)?;
    let buffer = Buffer::new(
        device,
        BufferDescription {
            size,
            uses: BufferUses::new([usage]),
            memory: BufferMemoryKind::HostUpload,
        },
    )
    .map_err(lavashell_vulkan::Error::from)?;
    buffer
        .write(queue, 0, bytes)
        .map_err(lavashell_vulkan::Error::from)?;
    Ok(buffer)
}

fn blur_constants(edge: BlurEdgeMode, radius: u32) -> Result<BlurConstants, DeviceTestFailure> {
    let width = i32::try_from(WIDTH)?;
    let height = i32::try_from(HEIGHT)?;
    Ok(BlurConstants {
        source_offset: [0, 0],
        source_size: [width, height],
        valid_min: [0, 0],
        valid_max: [width, height],
        destination_offset: [0, 0],
        edge: edge.code(),
        first_weight: 0,
        radius,
        size_alignment: 0,
        tail_alignment: [0; 2],
    })
}

fn whole_region() -> Result<CopyRegion, DeviceTestFailure> {
    Ok(CopyRegion {
        x: 0,
        y: 0,
        extent: CopyExtent {
            width: NonZeroU32::try_from(WIDTH)?,
            height: NonZeroU32::try_from(HEIGHT)?,
        },
    })
}

struct BlurPassContext<'a> {
    pipelines: &'a Pipelines,
    words: &'a Arc<Buffer>,
    format: TargetFormat,
    constants: &'a BlurConstants,
}

fn run_blur_step(
    context: &BlurPassContext<'_>,
    recording: &mut lavashell_vulkan::Recording,
    sets: &mut ReservedSets,
    source: &Arc<ImageView>,
    target: &Arc<Framebuffer>,
    step: BlurStep,
) -> Result<(), DeviceTestFailure> {
    recording.transition(source.image(), SAMPLED)?;
    let mut set = sets.allocate()?;
    set.write_sampled_image(
        ShaderResource::SourceImage.binding().binding,
        source,
        SampledLayout::ShaderReadOnly,
    )?;
    set.write_storage_buffer(ShaderResource::SourceWords.binding().binding, context.words)?;
    set.write_sampler(
        ShaderResource::SourceSampler.binding().binding,
        &context.pipelines.shapes().linear_sampler,
    )?;
    let set = Arc::new(set);
    let pipeline = context
        .pipelines
        .pipeline(PipelineKey::Blur(step, context.format))?;
    recording.record_render_pass(target, |pass| {
        pass.bind_pipeline(pipeline)?;
        pass.bind_descriptor_sets(&[&set])?;
        pass.push_constants(ShaderStage::Fragment, bytemuck::bytes_of(context.constants))?;
        pass.draw(COVER_TRIANGLE_VERTICES, 1, 0)
    })?;
    Ok(())
}

fn assert_matching_outputs(
    format: TargetFormat,
    edge: BlurEdgeMode,
    radius: u32,
    separable_bytes: &[u8],
    combined_bytes: &[u8],
) -> Result<(), DeviceTestFailure> {
    assert_eq!(separable_bytes.len(), combined_bytes.len());
    match format {
        TargetFormat::Rgba16F => {
            let (separable_chunks, separable_tail) = separable_bytes.as_chunks::<8>();
            let (combined_chunks, combined_tail) = combined_bytes.as_chunks::<8>();
            assert_eq!(separable_tail, []);
            assert_eq!(combined_tail, []);
            let mut max_diff = 0.0_f64;
            for (&separable_pixel, &combined_pixel) in separable_chunks.iter().zip(combined_chunks)
            {
                let separable_channels = from_f16_bits(bytemuck::cast(separable_pixel))?.channels();
                let combined_channels = from_f16_bits(bytemuck::cast(combined_pixel))?.channels();
                for (separable_channel, combined_channel) in
                    separable_channels.into_iter().zip(combined_channels)
                {
                    max_diff = max_diff.max((separable_channel - combined_channel).abs());
                }
            }
            assert!(
                max_diff <= 0.005,
                "Rgba16F {edge:?} radius={radius} max_diff={max_diff}"
            );
        }
        TargetFormat::Rgba8Srgb | TargetFormat::Bgra8Srgb => {
            let max_diff = separable_bytes
                .iter()
                .zip(combined_bytes)
                .map(|(&separable_channel, &combined_channel)| {
                    separable_channel.abs_diff(combined_channel)
                })
                .max()
                .unwrap_or(0);
            assert!(
                max_diff <= 1,
                "Rgba8Srgb {edge:?} radius={radius} max_diff={max_diff}"
            );
        }
    }
    Ok(())
}

fn verify_convolve_case(
    queue: &mut DeviceQueue,
    pipelines: &Pipelines,
    reader: &mut Reader,
    format: TargetFormat,
    input_bytes: &[u8],
    edge: BlurEdgeMode,
    (radius, sigma): (u32, f32),
) -> Result<(), DeviceTestFailure> {
    let device = &Arc::clone(queue.device());
    let color_format = format.color_format();
    let pass = pipelines.shapes().blur_pass_for(format);
    let extent = vk::Extent2D {
        width: WIDTH,
        height: HEIGHT,
    };
    let resting = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    let kernel_words = gaussian_half_kernel(radius, sigma)?;
    let words = uploaded_buffer(
        device,
        queue,
        bytemuck::cast_slice(&kernel_words),
        BufferUse::Storage,
    )?;
    let constants = blur_constants(edge, radius)?;
    let mut recording = Commands::new(device)?.record()?;

    let source_image = Image::new(
        device,
        &ImageDescription {
            format: color_format.format(),
            extent,
            usage: vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        },
    )?;
    recording.discard(&source_image, vk::ImageLayout::TRANSFER_DST_OPTIMAL)?;
    let staged = uploaded_buffer(device, queue, input_bytes, BufferUse::TransferSource)?;
    recording.copy_buffer_to_image(&staged, &source_image, whole_region()?)?;
    let source_view = ImageView::new(&source_image).map_err(lavashell_vulkan::Error::from)?;

    let intermediate_image = Image::new(
        device,
        &ImageDescription {
            format: color_format.format(),
            extent,
            usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        },
    )?;
    recording.discard(&intermediate_image, resting)?;
    let intermediate_view =
        ImageView::new(&intermediate_image).map_err(lavashell_vulkan::Error::from)?;
    let intermediate_framebuffer = Framebuffer::new(pass, &intermediate_view)?;

    let out_request = ReadableImageRequest {
        format: color_format,
        extent,
        usage: vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST,
        contents: ImageContents::Discarded,
    };
    let (mut readable_separable, separable_held) =
        reader.held_image(device, queue, &mut recording, &out_request, resting)?;
    let separable_view =
        ImageView::new(separable_held.resident().image()).map_err(lavashell_vulkan::Error::from)?;
    let separable_framebuffer = Framebuffer::new(pass, &separable_view)?;

    let (mut readable_combined, combined_held) =
        reader.held_image(device, queue, &mut recording, &out_request, resting)?;
    let combined_view =
        ImageView::new(combined_held.resident().image()).map_err(lavashell_vulkan::Error::from)?;
    let combined_framebuffer = Framebuffer::new(pass, &combined_view)?;

    let mut blur_pool = SetPool::new(Arc::clone(&pipelines.shapes().sets.blur));
    let mut sets = blur_pool.reserve(3)?;
    let context = BlurPassContext {
        pipelines,
        words: &words,
        format,
        constants: &constants,
    };
    run_blur_step(
        &context,
        &mut recording,
        &mut sets,
        &source_view,
        &intermediate_framebuffer,
        BlurStep::ConvolveRows,
    )?;
    run_blur_step(
        &context,
        &mut recording,
        &mut sets,
        &intermediate_view,
        &separable_framebuffer,
        BlurStep::ConvolveColumns,
    )?;
    run_blur_step(
        &context,
        &mut recording,
        &mut sets,
        &source_view,
        &combined_framebuffer,
        BlurStep::Convolve2d,
    )?;

    let submitted = recording.finish()?.submit(queue)?;
    let commands = queue.wait_for(submitted)?;
    readable_separable.hand_back(queue, separable_held, commands.record()?)?;
    readable_combined.hand_back(queue, combined_held, Commands::new(device)?.record()?)?;

    let separable_bytes = reader.read_held_image(&readable_separable, queue)?;
    let combined_bytes = reader.read_held_image(&readable_combined, queue)?;
    assert_matching_outputs(format, edge, radius, &separable_bytes, &combined_bytes)
}

#[test]
fn convolve_2d_matches_separable_rows_and_columns_on_interior_and_edges()
-> Result<(), DeviceTestFailure> {
    let mut device = open_test_device_with(Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
    ]))?;
    let mut pipelines = Pipelines::new(device.seed_pipeline_cache()?, &ProgramLayer::default())?;
    let formats = [TargetFormat::Rgba16F, TargetFormat::Rgba8Srgb];
    let steps = [
        BlurStep::ConvolveRows,
        BlurStep::ConvolveColumns,
        BlurStep::Convolve2d,
    ];
    pipelines.prepare(formats.into_iter().flat_map(|format| {
        steps
            .into_iter()
            .map(move |step| PipelineKey::Blur(step, format))
    }))?;
    record_pipeline_cache_bytes(pipelines.cache_bytes()?);
    let mut reader = Reader::new(&device)?;

    for format in formats {
        let input_bytes = source_bytes(format)?;
        for edge in BlurEdgeMode::ALL {
            for case in [(2_u32, 1.2_f32), (3_u32, 1.6_f32)] {
                verify_convolve_case(
                    device.queue(),
                    &pipelines,
                    &mut reader,
                    format,
                    &input_bytes,
                    edge,
                    case,
                )?;
            }
        }
    }

    Ok(())
}
