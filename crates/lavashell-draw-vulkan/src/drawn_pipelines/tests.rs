// SPDX-License-Identifier: GPL-3.0-only
use super::codes::{ROUTE_OVERWRITE, ROUTE_SINGLE_SOURCE, shader_feature_bit};
use super::*;
use crate::output_encode::OutputTexels;
use crate::pipelines::TargetFormat;
use crate::test_device::{DeviceTestFailure, open_test_device};
use ash::vk;
use lavashell_draw::{BlendMode, MaskPrecision, Program, ProgramId, ProgramLayer, ReadsCoverage};
use lavashell_draw_shaders::{
    BlendRoute, BlurStep, Brushing, ExternalBrushing, MenuGroup, MenuGroups, ProgramBrushing,
    ShaderFeature, ShaderGroup,
};
use lavashell_vulkan::{ExternalSampling, PipelineCache, RecordedDrawnPipelines};

struct TestProgram;

impl Program for TestProgram {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsCoverage;
}

#[derive(Debug, thiserror::Error)]
enum ManifestTestFailure {
    #[error(transparent)]
    Encode(#[from] TryFromIntError),
    #[error(transparent)]
    Decode(#[from] DrawnPipelinesDefect),
    #[error(transparent)]
    Device(#[from] DeviceTestFailure),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Backend(#[from] crate::VulkanDrawError),
    #[error(transparent)]
    Draw(#[from] lavashell_draw::DrawError),
    #[error("expected a published manifest")]
    MissingManifest,
}

fn test_properties(driver_version: u32) -> vk::PhysicalDeviceProperties {
    vk::PhysicalDeviceProperties {
        vendor_id: 0x1234,
        device_id: 0x5678,
        driver_version,
        pipeline_cache_uuid: [0xA5; vk::UUID_SIZE],
        ..vk::PhysicalDeviceProperties::default()
    }
}

fn test_key(driver_version: u32) -> DeviceRecordKey {
    DeviceRecordKey::of(&test_properties(driver_version))
}

fn all_valid_routes() -> Vec<BlendRoute> {
    let mut routes = vec![BlendRoute::Overwrite, BlendRoute::DestinationRead];
    for mode in BlendMode::ALL {
        let single = BlendRoute::SingleSource(mode);
        if single.blend().is_some() {
            routes.push(single);
        }
        let dual = BlendRoute::DualSource(mode);
        if dual.blend().is_some() {
            routes.push(dual);
        }
    }
    routes
}

#[test]
fn manifest_round_trips_every_persistable_pipeline_key_variant() -> Result<(), ManifestTestFailure>
{
    let identity = test_key(100);
    let mut keys = Vec::new();
    for brushing in Brushing::ALL {
        keys.push(PersistablePipelineKey::Draw(
            brushing,
            BlendRoute::SingleSource(BlendMode::SrcOver),
            MenuGroup::Full.group(),
            TargetFormat::Rgba8Srgb,
        ));
    }
    for route in all_valid_routes() {
        keys.push(PersistablePipelineKey::Draw(
            Brushing::Shape,
            route,
            MenuGroup::Gradients.group(),
            TargetFormat::Rgba16F,
        ));
    }
    for group in ShaderGroup::every() {
        keys.push(PersistablePipelineKey::Draw(
            Brushing::Ramp,
            BlendRoute::SingleSource(BlendMode::SrcOver),
            group,
            TargetFormat::Rgba8Srgb,
        ));
    }
    for format in TargetFormat::ALL {
        keys.push(PersistablePipelineKey::Draw(
            Brushing::Shape,
            BlendRoute::Overwrite,
            MenuGroup::Rects.group(),
            format,
        ));
        keys.push(PersistablePipelineKey::Copy(format));
        for step in BlurStep::ALL {
            keys.push(PersistablePipelineKey::Blur(step, format));
        }
    }
    for texels in OutputTexels::ALL {
        keys.push(PersistablePipelineKey::Encode(texels));
    }
    keys.push(PersistablePipelineKey::Decode);
    keys.push(PersistablePipelineKey::HalveLevel);
    keys.push(PersistablePipelineKey::PlaceLevel);
    for precision in MaskPrecision::ALL {
        keys.push(PersistablePipelineKey::ShadowMask(precision));
    }

    let mut unique = Vec::new();
    let mut seen = FastHashSet::default();
    for key in keys {
        if seen.insert(key) {
            unique.push(key);
        }
    }

    let bytes = encode_manifest(&unique, &identity)?;
    let decoded = decode_manifest(&bytes, &identity)?;
    assert_eq!(decoded, unique);
    Ok(())
}

#[test]
fn persistable_conversion_accepts_only_persistable_keys_and_decoder_rejects_duplicates()
-> Result<(), ManifestTestFailure> {
    let identity = test_key(1);
    let draw = PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        MenuGroup::Rects.group(),
        TargetFormat::Rgba8Srgb,
    );
    let invalid_route = PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::Clear),
        MenuGroup::Rects.group(),
        TargetFormat::Rgba8Srgb,
    );
    let program = PipelineKey::Program(ProgramId::of::<TestProgram>(), ProgramBrushing::Covered);
    let external = PipelineKey::External((
        ExternalBrushing::Image,
        ExternalSampling::Rgba,
        BlendRoute::SingleSource(BlendMode::SrcOver),
    ));
    let persistable_draw = PersistablePipelineKey::try_from(draw)
        .ok()
        .ok_or(ManifestTestFailure::MissingManifest)?;
    assert_eq!(PipelineKey::from(persistable_draw), draw);
    assert_eq!(
        PersistablePipelineKey::try_from(invalid_route),
        Err(NonPersistablePipelineKey)
    );
    assert_eq!(
        PersistablePipelineKey::try_from(program),
        Err(NonPersistablePipelineKey)
    );
    assert_eq!(
        PersistablePipelineKey::try_from(external),
        Err(NonPersistablePipelineKey)
    );

    let duplicated = encode_manifest(
        &[
            persistable_draw,
            PersistablePipelineKey::Decode,
            persistable_draw,
        ],
        &identity,
    )?;
    assert_eq!(
        decode_manifest(&duplicated, &identity),
        Err(DrawnPipelinesDefect::DuplicateKey)
    );
    Ok(())
}

#[test]
fn manifest_rejects_corrupt_headers_truncation_and_trailing_bytes()
-> Result<(), ManifestTestFailure> {
    let identity = test_key(42);
    let sample = [
        PersistablePipelineKey::Draw(
            Brushing::Shape,
            BlendRoute::SingleSource(BlendMode::SrcOver),
            MenuGroup::RectGradients.group(),
            TargetFormat::Rgba8Srgb,
        ),
        PersistablePipelineKey::Blur(BlurStep::Downsample, TargetFormat::Rgba8Srgb),
        PersistablePipelineKey::Copy(TargetFormat::Rgba8Srgb),
        PersistablePipelineKey::Encode(OutputTexels::Rgba8Srgb),
        PersistablePipelineKey::Decode,
        PersistablePipelineKey::HalveLevel,
        PersistablePipelineKey::PlaceLevel,
    ];
    let valid = encode_manifest(&sample, &identity)?;

    for cut in 0..valid.len() {
        assert_eq!(
            decode_manifest(valid.get(..cut).unwrap_or_default(), &identity),
            Err(DrawnPipelinesDefect::Truncated),
            "truncated at {cut} bytes"
        );
    }

    let mut bad_magic = valid.clone();
    bad_magic[0] ^= 0xFF;
    assert_eq!(
        decode_manifest(&bad_magic, &identity),
        Err(DrawnPipelinesDefect::UnknownMagic)
    );

    let mut bad_version = valid.clone();
    bad_version[4..8].copy_from_slice(&99_u32.to_le_bytes());
    assert_eq!(
        decode_manifest(&bad_version, &identity),
        Err(DrawnPipelinesDefect::OtherFormat { version: 99 })
    );

    assert_eq!(
        decode_manifest(&valid, &test_key(43)),
        Err(DrawnPipelinesDefect::RecordedElsewhere)
    );

    let mut trailing = valid.clone();
    trailing.extend([0xDE, 0xAD]);
    assert_eq!(
        decode_manifest(&trailing, &identity),
        Err(DrawnPipelinesDefect::TrailingBytes { count: 2 })
    );

    let header_len = 4 + 4 + 4 + 4 + 4 + vk::UUID_SIZE;
    let mut huge_count = valid[..header_len].to_vec();
    huge_count.extend(u32::MAX.to_le_bytes());
    assert_eq!(
        decode_manifest(&huge_count, &identity),
        Err(DrawnPipelinesDefect::Truncated)
    );
    Ok(())
}

#[test]
fn manifest_rejects_unknown_or_invalid_entry_codes() -> Result<(), ManifestTestFailure> {
    let identity = test_key(42);
    let empty = encode_manifest(&[], &identity)?;
    let header_len = 4 + 4 + 4 + 4 + 4 + vk::UUID_SIZE;
    let with_single_entry = |entry: &[u8]| {
        let mut bytes = empty[..header_len].to_vec();
        bytes.extend(1_u32.to_le_bytes());
        bytes.extend(entry);
        bytes
    };
    assert_eq!(
        decode_manifest(&with_single_entry(&[99]), &identity),
        Err(DrawnPipelinesDefect::UnknownKind { tag: 99 })
    );
    assert_eq!(
        decode_manifest(
            &with_single_entry(&[KIND_DRAW, 99, ROUTE_OVERWRITE, 0, 0, 0, 1]),
            &identity
        ),
        Err(DrawnPipelinesDefect::UnknownBrushing { code: 99 })
    );
    assert_eq!(
        decode_manifest(
            &with_single_entry(&[KIND_DRAW, 1, 99, 0, 0, 0, 1]),
            &identity
        ),
        Err(DrawnPipelinesDefect::UnknownBlendRoute { code: 99 })
    );
    assert_eq!(
        decode_manifest(
            &with_single_entry(&[KIND_DRAW, 1, ROUTE_OVERWRITE, 1, 0, 0, 1]),
            &identity
        ),
        Err(DrawnPipelinesDefect::InvalidBlendRoute {
            route: ROUTE_OVERWRITE,
            mode: 1
        })
    );
    assert_eq!(
        decode_manifest(
            &with_single_entry(&[KIND_DRAW, 1, ROUTE_SINGLE_SOURCE, 1, 0, 0, 1]),
            &identity
        ),
        Err(DrawnPipelinesDefect::InvalidBlendRoute {
            route: ROUTE_SINGLE_SOURCE,
            mode: 1
        })
    );
    assert_eq!(
        decode_manifest(
            &with_single_entry(&[KIND_DRAW, 1, ROUTE_SINGLE_SOURCE, 99, 0, 0, 1]),
            &identity
        ),
        Err(DrawnPipelinesDefect::UnknownBlendMode { code: 99 })
    );
    let unclosed_bits = shader_feature_bit(ShaderFeature::Gradient);
    assert_eq!(
        decode_manifest(
            &with_single_entry(&[
                KIND_DRAW,
                1,
                ROUTE_OVERWRITE,
                0,
                unclosed_bits.to_le_bytes()[0],
                unclosed_bits.to_le_bytes()[1],
                1,
            ]),
            &identity
        ),
        Err(DrawnPipelinesDefect::UnknownShaderGroup {
            bits: unclosed_bits
        })
    );
    assert_eq!(
        decode_manifest(
            &with_single_entry(&[KIND_DRAW, 1, ROUTE_OVERWRITE, 0, 0, 0x80, 1]),
            &identity
        ),
        Err(DrawnPipelinesDefect::UnknownShaderGroup { bits: 0x8000 })
    );
    assert_eq!(
        decode_manifest(&with_single_entry(&[KIND_COPY, 99]), &identity),
        Err(DrawnPipelinesDefect::UnknownTargetFormat { code: 99 })
    );
    assert_eq!(
        decode_manifest(&with_single_entry(&[KIND_BLUR, 99, 1]), &identity),
        Err(DrawnPipelinesDefect::UnknownBlurStep { code: 99 })
    );
    assert_eq!(
        decode_manifest(&with_single_entry(&[KIND_ENCODE, 99]), &identity),
        Err(DrawnPipelinesDefect::UnknownOutputTexels { code: 99 })
    );
    assert_eq!(
        decode_manifest(&with_single_entry(&[KIND_SHADOW_MASK, 99]), &identity),
        Err(DrawnPipelinesDefect::UnknownShadowMaskFormat { code: 99 })
    );
    Ok(())
}

#[test]
fn store_filters_stale_partition_keys_skips_built_prebuilds_and_publishes_on_change()
-> Result<(), ManifestTestFailure> {
    let device = open_test_device()?;
    let cache = PipelineCache::new(&device, None)?;
    let mut pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let identity = DeviceRecordKey::of(&device.physical_device().properties());
    let rects = PersistablePipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        MenuGroup::Rects.group(),
        TargetFormat::Rgba8Srgb,
    );
    let clipped = PersistablePipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        MenuGroup::Clipped.group(),
        TargetFormat::Rgba8Srgb,
    );
    let curves = PersistablePipelineKey::Draw(
        Brushing::Ramp,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        MenuGroup::Curves.group(),
        TargetFormat::Rgba8Srgb,
    );
    let program = PipelineKey::Program(ProgramId::of::<TestProgram>(), ProgramBrushing::Covered);
    let partition = Partition::of(
        MenuGroups::new([MenuGroup::Rects, MenuGroup::Curves, MenuGroup::Full]),
        |_menu, _needs| Some(0),
    );

    let initial = encode_manifest(&[rects, clipped, curves], &identity)?;
    let recorded = RecordedDrawnPipelines::default();
    let mut store = DrawnPipelinesStore::restore(identity, Some(&initial), recorded.clone());
    store.retain_supported(&partition, &pipelines);
    assert_eq!(store.observed_order, vec![rects, curves]);
    assert_eq!(recorded.take(), None);

    pipelines.prepare([PipelineKey::from(rects)])?;
    assert_eq!(
        store.take_pending_prebuild(&pipelines),
        vec![PipelineKey::from(curves)]
    );
    assert_eq!(store.take_pending_prebuild(&pipelines), Vec::new());

    store.record(
        &[
            PipelineKey::from(rects),
            PipelineKey::from(clipped),
            program,
        ],
        &partition,
        &pipelines,
    );
    let cleaned = recorded
        .take()
        .ok_or(ManifestTestFailure::MissingManifest)?;
    assert_eq!(decode_manifest(&cleaned, &identity)?, vec![rects, curves]);

    store.record(
        &[PipelineKey::from(rects), PipelineKey::from(curves)],
        &partition,
        &pipelines,
    );
    assert_eq!(recorded.take(), None);

    store.record(&[PipelineKey::Decode], &partition, &pipelines);
    let updated = recorded
        .take()
        .ok_or(ManifestTestFailure::MissingManifest)?;
    assert_eq!(
        decode_manifest(&updated, &identity)?,
        vec![rects, curves, PersistablePipelineKey::Decode]
    );

    let corrupt_store =
        DrawnPipelinesStore::restore(identity, Some(b"not a valid manifest"), recorded.clone());
    assert_eq!(corrupt_store.observed_order, Vec::new());
    assert_eq!(recorded.take(), None);
    Ok(())
}
