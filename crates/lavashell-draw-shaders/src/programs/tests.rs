// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::{BlendMode, Program as DrawProgram, ProgramId, ProgramInput, ReadsCoverage};

use super::*;
use crate::{BlendRoute, DualSource, MenuGroup};

#[test]
fn a_covered_program_draws_single_source_over_with_and_without_dual_source_blending() {
    for dual_source in DualSource::ALL {
        assert_eq!(
            ProgramBrushing::Covered.route(dual_source),
            BlendRoute::SingleSource(BlendMode::SrcOver)
        );
    }
}

#[test]
fn unorm8_blur_omits_f16_rounding_and_compiles_every_blur_step() -> Result<(), DrawShaderError> {
    let target = ShaderTarget::webgpu(DualSource::Unsupported);
    let f16 = Program::parse_blur(BlurOutput::Float16, target)?;
    let unorm8 = Program::parse_blur(BlurOutput::Unorm8, target)?;
    for step in BlurStep::ALL {
        let entry = step.fragment_entry();
        let f16_wgsl = f16.entry_point(entry)?.write_wgsl()?;
        let unorm8_wgsl = unorm8.entry_point(entry)?.write_wgsl()?;
        assert!(f16_wgsl.contains("pack2x16float"), "{entry}");
        assert!(!unorm8_wgsl.contains("pack2x16float"), "{entry}");
        assert!(!unorm8_wgsl.contains("unpack2x16float"), "{entry}");
    }
    Ok(())
}

#[test]
fn shadow_mask_program_compiles_for_vulkan_and_webgpu() -> Result<(), DrawShaderError> {
    let vulkan = Program::parse_shadow_mask(ShaderTarget::VULKAN)?;
    let webgpu = Program::parse_shadow_mask(ShaderTarget::webgpu(DualSource::Unsupported))?;
    for entry in [COVER_VERTEX_ENTRY, SHADOW_MASK_ENTRY] {
        drop(vulkan.entry_point(entry)?);
        assert_ne!(webgpu.entry_point(entry)?.write_wgsl()?, "");
    }
    let fragment_wgsl = webgpu.entry_point(SHADOW_MASK_ENTRY)?.write_wgsl()?;
    assert!(fragment_wgsl.contains("pack2x16float"));
    Ok(())
}

#[test]
fn builtin_programs_share_cached_modules_per_program_and_target() -> Result<(), DrawShaderError> {
    let vulkan = ShaderTarget::VULKAN;
    let webgpu = ShaderTarget::webgpu(DualSource::Unsupported);

    let draw_rects_a = Program::parse_draw(MenuGroup::Rects.group(), vulkan)?;
    let draw_rects_b = Program::parse_draw(MenuGroup::Rects.group(), vulkan)?;
    let draw_full = Program::parse_draw(MenuGroup::Full.group(), vulkan)?;
    let draw_rects_webgpu = Program::parse_draw(MenuGroup::Rects.group(), webgpu)?;
    assert!(std::ptr::eq(draw_rects_a.module(), draw_rects_b.module()));
    assert!(!std::ptr::eq(draw_rects_a.module(), draw_full.module()));
    assert!(!std::ptr::eq(
        draw_rects_a.module(),
        draw_rects_webgpu.module()
    ));

    let same_pairs = [
        (
            Program::parse_external(vulkan)?,
            Program::parse_external(vulkan)?,
        ),
        (
            Program::parse_blur(BlurOutput::Float16, vulkan)?,
            Program::parse_blur(BlurOutput::Float16, vulkan)?,
        ),
        (
            Program::parse_blur(BlurOutput::Unorm8, vulkan)?,
            Program::parse_blur(BlurOutput::Unorm8, vulkan)?,
        ),
        (
            Program::parse_encode(vulkan)?,
            Program::parse_encode(vulkan)?,
        ),
        (
            Program::parse_decode(vulkan)?,
            Program::parse_decode(vulkan)?,
        ),
        (Program::parse_copy(vulkan)?, Program::parse_copy(vulkan)?),
        (
            Program::parse_levels(vulkan)?,
            Program::parse_levels(vulkan)?,
        ),
        (
            Program::parse_shadow_mask(vulkan)?,
            Program::parse_shadow_mask(vulkan)?,
        ),
    ];
    for (first, second) in &same_pairs {
        assert!(
            std::ptr::eq(first.module(), second.module()),
            "{:?}",
            first.id()
        );
    }
    assert!(!std::ptr::eq(
        same_pairs[1].0.module(),
        same_pairs[2].0.module()
    ));
    Ok(())
}

#[test]
fn registered_programs_are_not_cached_or_aliased_across_bodies() -> Result<(), DrawShaderError> {
    struct SharedProgramTag;

    impl DrawProgram for SharedProgramTag {
        type Parameters = ();
        type Element = ();
        type Reads = ReadsCoverage;
    }

    let id = ProgramId::of::<SharedProgramTag>();
    let target = ShaderTarget::VULKAN;
    let red_body =
        "fn run_program(at: vec2<f32>) -> vec4<f32> { return vec4<f32>(1.0, at.x, 0.0, 1.0); }";
    let green_body =
        "fn run_program(at: vec2<f32>) -> vec4<f32> { return vec4<f32>(0.0, 1.0, at.y, 1.0); }";

    let first_red = Program::parse_registered(id, red_body, ProgramInput::Absent, target)?;
    let second_red = Program::parse_registered(id, red_body, ProgramInput::Absent, target)?;
    let green = Program::parse_registered(id, green_body, ProgramInput::Absent, target)?;

    assert!(!std::ptr::eq(first_red.module(), second_red.module()));
    assert!(!std::ptr::eq(first_red.module(), green.module()));

    let entry = ProgramBrushing::Covered
        .fragment_entry(ProgramBrushing::Covered.route(DualSource::Supported));
    let red_wgsl = first_red.entry_point(entry)?.write_wgsl()?;
    let green_wgsl = green.entry_point(entry)?.write_wgsl()?;
    assert_ne!(red_wgsl, green_wgsl);
    Ok(())
}

mod constant_layouts;
mod field_resolution;
mod image_bindings;
mod instance_layout;
mod lean_varyings;
