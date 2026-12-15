// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::error::VulkanDrawError;
use lavashell_draw::{Program, ProgramId, ReadsCoverage, ReadsLayer, register_program};
use lavashell_draw_shaders::{DrawShaderError, ProgramBrushing, ShaderProgram, VS_INDEXED_ENTRY};
use lavashell_enum_values::FlagSet;
use lavashell_store::Store;
use lavashell_vulkan::{DescriptorKind, PipelineError, ShaderError, ShaderStage};

macro_rules! program_reading {
    ($name:ident, $reads:ty) => {
        struct $name;

        impl Program for $name {
            type Parameters = [f32; 4];
            type Element = ();
            type Reads = $reads;
        }
    };
}

program_reading!(Tint, ReadsCoverage);
program_reading!(Glow, ReadsCoverage);
program_reading!(Misspelled, ReadsCoverage);
program_reading!(LayerPeek, ReadsCoverage);
program_reading!(UnusedBrokenHelper, ReadsCoverage);
program_reading!(Wash, ReadsLayer);

const TINT: &str = "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(program_parameter(0u), local.x * 0.0, 0.0, 1.0);
}
";

const GLOW: &str = "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(0.0, program_parameter(0u), local.y * 0.0, 1.0);
}
";

const WASH: &str = "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    return program_input() * program_parameter(0u);
}
";

const MISSPELLED: &str = "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(program_parametre(0u), 0.0, 0.0, 1.0);
}
";

const LAYER_PEEK: &str = "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    return textureLoad(layer_image, vec2<i32>(local), 0);
}
";

const UNUSED_BROKEN_HELPER: &str = "
fn unused_broken(flag: bool) -> f32 {
    if (flag) {
        return 1.0;
    }
}

fn run_program(local: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(program_parameter(0u), local.x * 0.0, 0.0, 1.0);
}
";

fn pipelines_for(
    register: impl FnOnce(&mut Store),
) -> Result<Result<Pipelines, VulkanDrawError>, DeviceTestFailure> {
    let mut store = Store::default();
    register(&mut store);
    let programs = ProgramLayer::registered_in(&store)?;
    let device = open_test_device_with(Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
    ]))?;
    let cache = PipelineCache::new(&device, None)?;
    Ok(Pipelines::new(cache, &programs))
}

#[test]
fn new_pipelines_check_every_registered_program_without_building_a_pipeline()
-> Result<(), DeviceTestFailure> {
    let pipelines = pipelines_for(|store| {
        register_program::<Tint>(store, TINT);
        register_program::<Glow>(store, GLOW);
        register_program::<Wash>(store, WASH);
    })??;
    assert!(pipelines.built.is_empty());
    assert_eq!(pipelines.registered.len(), 3);
    Ok(())
}

#[test]
fn a_registered_program_that_does_not_parse_fails_the_new_pipelines_with_its_parse_error()
-> Result<(), DeviceTestFailure> {
    let failed = pipelines_for(|store| {
        register_program::<Tint>(store, TINT);
        register_program::<Misspelled>(store, MISSPELLED);
    })?
    .err();
    assert!(
        matches!(
            failed,
            Some(VulkanDrawError::Shaders(DrawShaderError::ParseProgram {
                program: ShaderProgram::Registered(program),
                ..
            })) if program == ProgramId::of::<Misspelled>()
        ),
        "{failed:?}"
    );
    Ok(())
}

#[test]
fn a_coverage_program_that_reads_the_layer_image_fails_the_new_pipelines_on_the_binding_it_lacks()
-> Result<(), DeviceTestFailure> {
    let failed = pipelines_for(|store| register_program::<LayerPeek>(store, LAYER_PEEK))?.err();
    assert!(
        matches!(
            failed,
            Some(VulkanDrawError::ProgramInterface {
                program: ShaderProgram::Registered(program),
                entry_point: "fs_covered_program",
                source: PipelineError::Binding {
                    stage: ShaderStage::Fragment,
                    set: 1,
                    binding: 0,
                    kind: DescriptorKind::SampledImage,
                },
            }) if program == ProgramId::of::<LayerPeek>()
        ),
        "{failed:?}"
    );
    Ok(())
}

#[test]
fn a_registered_program_builds_its_pipeline_from_the_words_checked_when_the_pipelines_started()
-> Result<(), DeviceTestFailure> {
    let mut pipelines = pipelines_for(|store| {
        register_program::<Tint>(store, TINT);
        register_program::<Glow>(store, GLOW);
        register_program::<Wash>(store, WASH);
    })??;
    let device_refs_before = Arc::strong_count(pipelines.device());
    let keys = [
        PipelineKey::Program(ProgramId::of::<Tint>(), ProgramBrushing::Covered),
        PipelineKey::Program(ProgramId::of::<Glow>(), ProgramBrushing::Covered),
        PipelineKey::Program(ProgramId::of::<Wash>(), ProgramBrushing::Shape),
    ];
    pipelines.prepare(keys)?;
    for key in keys {
        assert!(pipelines.pipeline(key).is_ok());
    }
    assert_eq!(pipelines.pipelines_built(), 3);
    assert_eq!(Arc::strong_count(pipelines.device()), device_refs_before);
    Ok(())
}

#[test]
fn a_registered_program_with_an_invalid_unused_helper_fails_validation()
-> Result<(), DeviceTestFailure> {
    let failed = pipelines_for(|store| {
        register_program::<UnusedBrokenHelper>(store, UNUSED_BROKEN_HELPER);
    })?
    .err();
    assert!(
        matches!(
            failed,
            Some(VulkanDrawError::CompileProgram {
                program: ShaderProgram::Registered(program),
                entry_point: VS_INDEXED_ENTRY,
                source: lavashell_vulkan::Error::Shader(ShaderError::Validate(_)),
            }) if program == ProgramId::of::<UnusedBrokenHelper>()
        ),
        "{failed:?}"
    );
    Ok(())
}
