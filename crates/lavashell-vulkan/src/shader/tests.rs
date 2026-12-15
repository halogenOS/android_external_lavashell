// SPDX-License-Identifier: GPL-3.0-only
use crate::shader::{ShaderError, ShaderStage, ValidatedShaderWords};

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("the test shader is not WGSL")]
    Parse(#[source] naga::front::wgsl::ParseError),
    #[error(transparent)]
    Shader(#[from] ShaderError),
    #[error("cannot parse the emitted SPIR-V words")]
    SpirvLoad(#[source] rspirv::binary::ParseState),
    #[error(transparent)]
    SpirvVal(#[from] lavashell_test_ash::SpirvValError),
}

const STANDALONE_SHADER: &str = "
@group(0) @binding(0) var<storage, read> live_words: array<u32>;

fn live_scale(index: u32) -> f32 {
    return f32(live_words[index]) * 0.25;
}

@fragment
fn fs_live() -> @location(0) vec4<f32> {
    return vec4<f32>(live_scale(0u), 0.0, 0.0, 1.0);
}
";

const MULTI_ENTRY_SHADER: &str = "
@group(0) @binding(0) var<storage, read> live_words: array<u32>;
@group(0) @binding(1) var<storage, read> dead_words: array<vec4<f32>>;

fn live_scale(index: u32) -> f32 {
    return f32(live_words[index]) * 0.25;
}

fn dead_mix(index: u32) -> vec4<f32> {
    let a = dead_words[index];
    let b = dead_words[index + 1u];
    return a * 0.5 + b * 0.5;
}

@fragment
fn fs_live() -> @location(0) vec4<f32> {
    return vec4<f32>(live_scale(0u), 0.0, 0.0, 1.0);
}

@fragment
fn fs_dead() -> @location(0) vec4<f32> {
    return dead_mix(0u);
}
";

#[test]
fn compile_compacts_dead_entry_points_functions_and_globals_from_spirv() -> Result<(), TestError> {
    let standalone_module =
        naga::front::wgsl::parse_str(STANDALONE_SHADER).map_err(TestError::Parse)?;
    let multi_module =
        naga::front::wgsl::parse_str(MULTI_ENTRY_SHADER).map_err(TestError::Parse)?;

    let standalone =
        ValidatedShaderWords::compile(&standalone_module, ShaderStage::Fragment, "fs_live")?;
    let compacted = ValidatedShaderWords::compile(&multi_module, ShaderStage::Fragment, "fs_live")?;

    lavashell_test_ash::validate_spirv_words(compacted.words())?;
    assert_eq!(compacted.words(), standalone.words());

    let parsed = rspirv::dr::load_words(compacted.words()).map_err(TestError::SpirvLoad)?;
    assert_eq!(parsed.entry_points.len(), 1);
    assert_eq!(parsed.functions.len(), 2);
    Ok(())
}

const UNUSED_INVALID_HELPER_SHADER: &str = "
fn dead_bad(flag: bool) -> f32 {
    if (flag) {
        return 1.0;
    }
}

@fragment
fn fs_live() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 0.0, 0.0, 1.0);
}
";

#[test]
fn compile_rejects_invalid_unused_helper_before_compacting() -> Result<(), TestError> {
    let module =
        naga::front::wgsl::parse_str(UNUSED_INVALID_HELPER_SHADER).map_err(TestError::Parse)?;
    assert!(matches!(
        ValidatedShaderWords::compile(&module, ShaderStage::Fragment, "fs_live"),
        Err(ShaderError::Validate(_))
    ));
    Ok(())
}
