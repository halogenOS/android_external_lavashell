// SPDX-License-Identifier: GPL-3.0-only
use super::{CombineSamplerError, ImageSamplerPair, PairRole, ResourceSlot};
use crate::DescriptorKind;
use crate::shader::{ShaderBinding, ShaderError, ShaderStage, ValidatedShaderWords};
use rspirv::dr::{Module, Operand, load_words};
use rspirv::spirv::{Decoration, Op};

const EXTERNAL_IMAGE: ResourceSlot = ResourceSlot { set: 1, binding: 0 };
const EXTERNAL_SAMPLER: ResourceSlot = ResourceSlot { set: 1, binding: 1 };
const OTHER_IMAGE: ResourceSlot = ResourceSlot { set: 0, binding: 0 };
const OTHER_SAMPLER: ResourceSlot = ResourceSlot { set: 0, binding: 1 };

const PAIR: ImageSamplerPair = ImageSamplerPair {
    image: EXTERNAL_IMAGE,
    sampler: EXTERNAL_SAMPLER,
};

const DECLARATIONS: &str = "
@group(0) @binding(0) var other_image: texture_2d<f32>;
@group(0) @binding(1) var other_sampler: sampler;
@group(1) @binding(0) var external_image: texture_2d<f32>;
@group(1) @binding(1) var external_sampler: sampler;
";

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("the test shader is not WGSL")]
    Parse(#[source] naga::front::wgsl::ParseError),
    #[error(transparent)]
    Shader(#[from] ShaderError),
    #[error("cannot read the combined words back")]
    Read(#[source] rspirv::binary::ParseState),
    #[error(transparent)]
    SpirvVal(#[from] lavashell_test_ash::SpirvValError),
    #[error("the combination succeeded where the test expects a refusal")]
    Combined,
}

fn compile(body: &str) -> Result<ValidatedShaderWords, TestError> {
    let source = format!(
        "{DECLARATIONS}\n@fragment\nfn fs_main(@location(0) at: vec2<f32>) -> @location(0) vec4<f32> {{\n{body}\n}}"
    );
    let module = naga::front::wgsl::parse_str(&source).map_err(TestError::Parse)?;
    Ok(ValidatedShaderWords::compile(
        &module,
        ShaderStage::Fragment,
        "fs_main",
    )?)
}

fn sampling_both_pairs() -> Result<ValidatedShaderWords, TestError> {
    compile(
        "if (at.x > 0.5) { return textureSample(external_image, external_sampler, at); }
        return textureSample(other_image, other_sampler, at) + textureSample(external_image, external_sampler, at.yx);",
    )
}

fn refusal(body: &str) -> Result<CombineSamplerError, TestError> {
    match compile(body)?.combine_image_sampler(PAIR) {
        Ok(_) => Err(TestError::Combined),
        Err(ShaderError::CombineSampler(refused)) => Ok(refused),
        Err(other) => Err(other.into()),
    }
}

fn type_at(module: &Module, slot: ResourceSlot) -> Option<Op> {
    let decorated = |id: u32, decoration: Decoration, value: u32| {
        module.annotations.iter().any(|annotation| {
            annotation.operands
                == [
                    Operand::IdRef(id),
                    Operand::Decoration(decoration),
                    Operand::LiteralBit32(value),
                ]
        })
    };
    let variable = (module.types_global_values.iter()).find(|instruction| {
        (instruction.result_id).is_some_and(|id| {
            decorated(id, Decoration::DescriptorSet, slot.set)
                && decorated(id, Decoration::Binding, slot.binding)
        })
    })?;
    let defined = |id: Option<u32>| {
        (module.types_global_values.iter()).find(|instruction| instruction.result_id == id)
    };
    let pointer_type = defined(variable.result_type)?;
    let pointee = pointer_type.operands.get(1).and_then(Operand::id_ref_any);
    defined(pointee).map(|pointee| pointee.class.opcode)
}

#[test]
fn a_combined_pair_passes_the_vulkan_validator() -> Result<(), TestError> {
    let combined = sampling_both_pairs()?.combine_image_sampler(PAIR)?;
    Ok(lavashell_test_ash::validate_spirv_words(combined.words())?)
}

#[test]
fn combining_makes_the_image_a_combined_image_sampler_and_drops_its_sampler()
-> Result<(), TestError> {
    let combined = sampling_both_pairs()?.combine_image_sampler(PAIR)?;
    let module = load_words(combined.words()).map_err(TestError::Read)?;
    assert_eq!(type_at(&module, EXTERNAL_IMAGE), Some(Op::TypeSampledImage));
    assert_eq!(type_at(&module, EXTERNAL_SAMPLER), None);
    let combined_binding = ShaderBinding {
        set: EXTERNAL_IMAGE.set,
        binding: EXTERNAL_IMAGE.binding,
        kind: DescriptorKind::CombinedImageSampler,
    };
    let bindings = &combined.stage_interface().interface.bindings;
    assert!(bindings.contains(&combined_binding));
    assert!(!(bindings.iter()).any(|used| {
        (used.set, used.binding) == (EXTERNAL_SAMPLER.set, EXTERNAL_SAMPLER.binding)
    }));
    Ok(())
}

#[test]
fn combining_leaves_every_other_image_and_sampler_separate() -> Result<(), TestError> {
    let combined = sampling_both_pairs()?.combine_image_sampler(PAIR)?;
    let module = load_words(combined.words()).map_err(TestError::Read)?;
    assert_eq!(type_at(&module, OTHER_IMAGE), Some(Op::TypeImage));
    assert_eq!(type_at(&module, OTHER_SAMPLER), Some(Op::TypeSampler));
    let separate = [
        (OTHER_IMAGE, DescriptorKind::SampledImage),
        (OTHER_SAMPLER, DescriptorKind::Sampler),
    ]
    .map(|(slot, kind)| ShaderBinding {
        set: slot.set,
        binding: slot.binding,
        kind,
    });
    let bindings = &combined.stage_interface().interface.bindings;
    assert!(separate.iter().all(|used| bindings.contains(used)));
    Ok(())
}

#[test]
fn an_image_of_the_pair_read_other_than_by_sampling_fails_to_combine() -> Result<(), TestError> {
    let refused = refusal(
        "let size = vec2<f32>(textureDimensions(external_image));
        return textureSample(external_image, external_sampler, at / size);",
    )?;
    assert!(
        matches!(refused, CombineSamplerError::OtherUse { .. }),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn an_image_of_the_pair_sampled_with_another_sampler_fails_to_combine() -> Result<(), TestError> {
    let refused = refusal(
        "return textureSample(external_image, external_sampler, at)
            + textureSample(external_image, other_sampler, at)
            + textureSample(other_image, other_sampler, at);",
    )?;
    assert!(
        matches!(refused, CombineSamplerError::OtherUse { .. }),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn a_pair_the_entry_point_does_not_use_fails_to_combine() -> Result<(), TestError> {
    let refused = refusal("return textureSample(other_image, other_sampler, at);")?;
    assert!(
        matches!(
            refused,
            CombineSamplerError::Missing {
                role: PairRole::Image,
                ..
            }
        ),
        "{refused:?}"
    );
    Ok(())
}
