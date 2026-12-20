// SPDX-License-Identifier: GPL-3.0-only
use super::copy::{GREEN, read_back, unorm};
use super::descriptor::color_buffer;
use super::render_pass::{bytes_of, fixture, mask_range};
use super::*;
use std::num::NonZeroU32;

const BUFFER_COLORS: [[u8; 4]; 4] = [[255; 4]; 4];
const BUFFER_BYTES: f32 = 64.0;
const COLOR_BYTES: f32 = 16.0;
const SIXTEEN_MIB: f32 = 16_777_216.0;
const INDEX_SIXTEEN_MIB_PAST_THE_END: f32 = (BUFFER_BYTES + SIXTEEN_MIB) / COLOR_BYTES;

const STORAGE_READ: &str = "
@group(0) @binding(0) var<storage, read> colors: array<vec4<f32>>;

@fragment
fn first_color() -> @location(0) vec4<f32> {
    return colors[0];
}
";

fn storage_read_words() -> Result<ValidatedShaderWords, TestError> {
    let module = naga::front::wgsl::parse_str(STORAGE_READ).map_err(TestError::ParseShader)?;
    Ok(ValidatedShaderWords::compile(
        &module,
        ShaderStage::Fragment,
        "first_color",
    )?)
}

#[test]
fn a_shader_module_reading_a_storage_buffer_fails_on_a_device_without_robust_buffer_access()
-> Result<(), TestError> {
    let device = device_with(&EXTERNAL, Features::default())?;
    let created = ShaderModule::new(&device, &storage_read_words()?);
    assert!(matches!(
        created,
        Err(Error::FeatureNotEnabled(DeviceFeature::RobustBufferAccess))
    ));
    Ok(())
}

#[test]
fn a_shader_module_reading_a_storage_buffer_is_created_on_a_device_with_robust_buffer_access()
-> Result<(), TestError> {
    let device = device()?;
    let module = ShaderModule::new(&device, &storage_read_words()?)?;
    assert_eq!(module.stage(), ShaderStage::Fragment);
    Ok(())
}

#[test]
fn a_device_opened_through_a_vulkan_1_0_instance_enables_requested_robust_buffer_access()
-> Result<(), TestError> {
    let robust = Features::new([DeviceFeature::RobustBufferAccess]);
    let device = validated_device_through(vk::API_VERSION_1_0, |physical, queue_family| {
        Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &[],
                features: robust,
            },
        )
    })?;
    assert_eq!(device.features(), robust);
    Ok(())
}

#[test]
fn a_draw_reading_sixteen_mib_past_the_end_of_a_storage_buffer_completes_and_keeps_the_rest_of_the_target()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let layout = fixture.set_layout(&[(3, DescriptorKind::StorageBuffer)])?;
    let pipeline = fixture.pipeline(
        &fixture.pass,
        vec![layout.clone()],
        vec![mask_range()?],
        "color_at_pushed_index",
    )?;
    let mut set = DescriptorPool::new(&layout, NonZeroU32::MIN)?.allocate()?;
    let (device_ref, queue) = fixture.device.device_and_queue();
    set.write_storage_buffer(3, &color_buffer(device_ref, queue, &BUFFER_COLORS)?)?;
    let set = Arc::new(set);
    let mut recording = Commands::new(device_ref)?.record()?;
    recording.discard(&fixture.image, vk::ImageLayout::GENERAL)?;
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        drawing.bind_pipeline(&pipeline)?;
        drawing.bind_descriptor_sets(&[&set])?;
        let index = bytes_of([INDEX_SIXTEEN_MIB_PAST_THE_END, 0.0, 0.0, 0.0]);
        drawing.push_constants(ShaderStage::Fragment, &index)?;
        drawing.draw(6, 1, 0)
    })?;
    let pixels = read_back(queue, recording, &fixture.image)?;
    let below_the_draw = pixels.get(pixels.len() / 2..);
    assert_eq!(below_the_draw, Some(GREEN.repeat(8).as_slice()));
    Ok(())
}
