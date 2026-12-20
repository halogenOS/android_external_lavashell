// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_enum_values::FlagSet;
use std::num::NonZeroU32;

const YCBCR: vk::Format = vk::Format::G8_B8R8_2PLANE_420_UNORM;

fn converting_device() -> Result<PooledDevice, TestError> {
    static CONVERTING_POOL: SlotPool<PooledDeviceSlot> = SlotPool::new(POOL_CAPACITY);
    pooled_device(&CONVERTING_POOL, |physical, queue_family| {
        let offered = physical.features();
        let mut requests = DeviceFeatureRequests::default();
        requests.request(RequestableFeature::SamplerYcbcrConversion);
        Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &[],
                features: requests.supported_by(offered),
            },
        )
    })
}

fn ycbcr_image(device: &Arc<Device>) -> Result<Arc<Image>, TestError> {
    let description = ImageDescription {
        format: YCBCR,
        ..description()
    };
    Ok(Image::new(device, &description)?)
}

fn ycbcr_conversion(device: &Arc<Device>) -> Result<Arc<SamplerConversion>, TestError> {
    let encoded = ForeignFormat {
        format: YCBCR,
        external_format: None,
        features: device.physical_device().optimal_tiling_features(YCBCR),
        components: vk::ComponentMapping::default(),
        model: vk::SamplerYcbcrModelConversion::YCBCR_709,
        range: vk::SamplerYcbcrRange::ITU_NARROW,
        chroma_offsets: [vk::ChromaLocation::COSITED_EVEN; 2],
    };
    let key = encoded.conversion(ForeignSampling::ReportedFormat);
    Ok(SamplerConversion::new(device, key)?)
}

#[test]
fn an_image_whose_format_samples_through_a_conversion_is_not_viewed_without_one()
-> Result<(), TestError> {
    let device = converting_device()?;
    let viewed = ImageView::new(&ycbcr_image(&device)?);
    assert!(matches!(viewed, Err(ViewError::ConversionRequired(YCBCR))));
    Ok(())
}

#[test]
fn a_conversion_does_not_view_an_image_of_another_format() -> Result<(), TestError> {
    let device = converting_device()?;
    let rgba = Image::new(&device, &description())?;
    let viewed = ImageView::converted(&rgba, &ycbcr_conversion(&device)?);
    assert!(matches!(
        viewed,
        Err(ViewError::ConversionFormat {
            image: ImageFormat::Known(vk::Format::R8G8B8A8_SRGB),
            conversion: ImageFormat::Known(YCBCR),
        })
    ));
    Ok(())
}

#[test]
fn a_converted_view_is_not_written_as_a_sampled_image() -> Result<(), TestError> {
    let device = converting_device()?;
    let view = ImageView::converted(&ycbcr_image(&device)?, &ycbcr_conversion(&device)?)?;
    let sampled = DescriptorBinding {
        binding: 0,
        kind: DescriptorKind::SampledImage,
        stages: ShaderStages::new([ShaderStage::Fragment]),
    };
    let layout = DescriptorSetLayout::new(&device, &[sampled])?;
    let mut set = DescriptorPool::new(&layout, NonZeroU32::MIN)?.allocate()?;
    let written = set.write_sampled_image(0, &view, SampledLayout::ShaderReadOnly);
    assert!(matches!(
        written,
        Err(Error::Descriptor(DescriptorError::Conversion(0)))
    ));
    Ok(())
}

#[test]
fn a_set_layout_does_not_declare_a_combined_image_sampler_without_its_sampler()
-> Result<(), TestError> {
    let device = device()?;
    let combined = DescriptorBinding {
        binding: 0,
        kind: DescriptorKind::CombinedImageSampler,
        stages: ShaderStages::new([ShaderStage::Fragment]),
    };
    let created = DescriptorSetLayout::new(&device, &[combined]);
    assert!(matches!(
        created,
        Err(DescriptorError::CombinedWithoutSampler(0))
    ));
    Ok(())
}
