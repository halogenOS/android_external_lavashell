// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::external_layouts::EXTERNAL_PAIR;
use lavashell_draw::{BlendMode, Program as DrawProgram, ProgramId, ProgramInput, ReadsCoverage};
use lavashell_draw_shaders::{
    BlendRoute, BlurOutput, BlurStep, Brushing, COPY_ENTRY, COVER_VERTEX_ENTRY, Coverage,
    DrawShaderError, DualSource, ExternalBrushing, MenuGroup, ProgramBrushing, ShaderTarget,
    VS_INDEXED_ENTRY,
};
use lavashell_test_draw_programs::{ProgramsFailure, every_program};
use lavashell_test_vulkan::{
    RelaxedOpKind, SpirvValError, UnreadableSpirv, inspect_relaxed_precision,
    validate_with_spirv_val,
};
use lavashell_vulkan::ShaderError;
use std::collections::HashSet;

#[derive(Debug, thiserror::Error)]
enum EntryPointWordsFailure {
    #[error(transparent)]
    Shaders(#[from] DrawShaderError),
    #[error(transparent)]
    Programs(#[from] ProgramsFailure),
    #[error(transparent)]
    Program(#[from] VulkanDrawError),
    #[error("the entry point {entry} does not compile into words")]
    Compile {
        entry: String,
        #[source]
        source: ShaderError,
    },
    #[error("the entry point {entry} runs in a stage no pipeline has")]
    Stage { entry: String },
    #[error("spirv-val refuses the words of the entry point {entry}")]
    SpirvVal {
        entry: String,
        #[source]
        source: SpirvValError,
    },
    #[error("the size queries of the entry point {entry} cannot be read")]
    SizeQueries {
        entry: String,
        #[source]
        source: UnreadableSpirv,
    },
    #[error("the relaxed precision decorations of the entry point {entry} cannot be read")]
    RelaxedAudit {
        entry: String,
        #[source]
        source: UnreadableSpirv,
    },
}

fn entry_point_words(
    program: &Program,
) -> impl Iterator<Item = Result<(&str, ValidatedShaderWords), EntryPointWordsFailure>> {
    program.module().entry_points.iter().map(|entry| {
        let stage = match entry.stage {
            naga::ShaderStage::Vertex => ShaderStage::Vertex,
            naga::ShaderStage::Fragment => ShaderStage::Fragment,
            _ => {
                return Err(EntryPointWordsFailure::Stage {
                    entry: entry.name.clone(),
                });
            }
        };
        let words = ValidatedShaderWords::compile(program.module(), stage, &entry.name).map_err(
            |source| EntryPointWordsFailure::Compile {
                entry: entry.name.clone(),
                source,
            },
        )?;
        Ok((entry.name.as_str(), words))
    })
}

fn validate_every_entry_point(program: &Program) -> Result<(), EntryPointWordsFailure> {
    for compiled in entry_point_words(program) {
        let (entry, words) = compiled?;
        validate_with_spirv_val(&words).map_err(|source| EntryPointWordsFailure::SpirvVal {
            entry: entry.to_owned(),
            source,
        })?;
    }
    Ok(())
}

#[test]
fn every_entry_point_of_every_program_compiles_into_words_spirv_val_accepts()
-> Result<(), EntryPointWordsFailure> {
    every_program(ShaderTarget::VULKAN)?
        .iter()
        .try_for_each(validate_every_entry_point)
}

#[test]
fn every_external_fragment_entry_with_its_sampler_combined_passes_spirv_val()
-> Result<(), EntryPointWordsFailure> {
    let routes: HashSet<_> = (BlendMode::ALL.iter())
        .flat_map(|&mode| {
            Coverage::ALL.into_iter().flat_map(move |coverage| {
                DualSource::ALL.map(|dual_source| dual_source.route(mode, coverage))
            })
        })
        .collect();
    let entries: HashSet<_> = (ExternalBrushing::ALL.into_iter())
        .flat_map(|brushing| {
            routes
                .iter()
                .map(move |&route| brushing.fragment_entry(route))
        })
        .collect();
    let external = Program::parse_external(ShaderTarget::VULKAN)?;
    for entry in entries {
        validate_with_spirv_val(&combined_words(&external, entry, EXTERNAL_PAIR)?).map_err(
            |source| EntryPointWordsFailure::SpirvVal {
                entry: entry.to_owned(),
                source,
            },
        )?;
    }
    Ok(())
}

// https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html
const SPIRV_HEADER_WORDS: usize = 5;
const SPIRV_OP_LOOP_MERGE: u32 = 246;
const SPIRV_OP_LABEL: u32 = 248;
const SPIRV_OP_KILL: u32 = 252;
const SPIRV_OP_RETURN: u32 = 253;
const SPIRV_OP_RETURN_VALUE: u32 = 254;
const SPIRV_OP_TERMINATE_INVOCATION: u32 = 4416;
const SPIRV_OP_DEMOTE_TO_HELPER_INVOCATION: u32 = 5380;

fn spirv_instructions(words: &[u32]) -> Vec<(u32, &[u32])> {
    assert!(
        words.len() > SPIRV_HEADER_WORDS,
        "SPIR-V module shorter than header: {}",
        words.len()
    );
    let mut instructions = Vec::new();
    let mut at = SPIRV_HEADER_WORDS;
    while at < words.len() {
        let header = words[at];
        let [lo0, lo1, hi0, hi1] = header.to_le_bytes();
        let opcode = u32::from(u16::from_le_bytes([lo0, lo1]));
        let word_count = usize::from(u16::from_le_bytes([hi0, hi1]));
        assert!(
            word_count > 0 && at + word_count <= words.len(),
            "malformed SPIR-V instruction at word {at}: word_count={word_count}, len={}",
            words.len()
        );
        instructions.push((opcode, &words[at + 1..at + word_count]));
        at += word_count;
    }
    assert_eq!(at, words.len());
    assert_ne!(instructions.len(), 0);
    instructions
}

fn spirv_opcodes(words: &[u32]) -> Vec<u32> {
    spirv_instructions(words)
        .into_iter()
        .map(|(opcode, _)| opcode)
        .collect()
}

fn has_return_inside_loop(words: &[u32]) -> bool {
    let mut active_merges = Vec::new();
    for (opcode, operands) in spirv_instructions(words) {
        if opcode == SPIRV_OP_LABEL
            && let Some(&label) = operands.first()
        {
            active_merges.retain(|&merge| merge != label);
        } else if opcode == SPIRV_OP_LOOP_MERGE
            && let Some(&merge_label) = operands.first()
        {
            active_merges.push(merge_label);
        } else if (opcode == SPIRV_OP_RETURN || opcode == SPIRV_OP_RETURN_VALUE)
            && !active_merges.is_empty()
        {
            return true;
        }
    }
    false
}

#[test]
fn src_over_fragment_entries_emit_no_discard_or_demote_instructions()
-> Result<(), EntryPointWordsFailure> {
    let route = BlendRoute::SingleSource(BlendMode::SrcOver);
    for menu in [MenuGroup::Rects, MenuGroup::Full] {
        let program = Program::parse_draw(menu.group(), ShaderTarget::VULKAN)?;
        for brushing in Brushing::ALL {
            let entry = brushing.fragment_entry(route);
            let compiled = words(&program, ShaderStage::Fragment, entry)?;
            let opcodes = spirv_opcodes(compiled.words());
            assert!(
                !opcodes.contains(&SPIRV_OP_KILL)
                    && !opcodes.contains(&SPIRV_OP_TERMINATE_INVOCATION)
                    && !opcodes.contains(&SPIRV_OP_DEMOTE_TO_HELPER_INVOCATION),
                "{entry} in {menu:?} emitted a discard/demote opcode"
            );
        }
    }
    Ok(())
}

#[test]
fn ramp_entries_omit_image_sampling_functions() -> Result<(), EntryPointWordsFailure> {
    let program = Program::parse_draw(MenuGroup::Rects.group(), ShaderTarget::VULKAN)?;
    for brushing in [Brushing::Ramp, Brushing::GlyphRamp] {
        let entry = brushing.fragment_entry(BlendRoute::SingleSource(BlendMode::SrcOver));
        let module = program.entry_point(entry)?;
        let names: Vec<_> = module
            .module()
            .functions
            .iter()
            .filter_map(|(_handle, function)| function.name.as_deref())
            .collect();
        assert!(names.contains(&"ramp_source"), "{entry}: {names:?}");
        assert!(!names.contains(&"image_mipmapped"), "{entry}: {names:?}");
        assert!(!names.contains(&"image_bilinear"), "{entry}: {names:?}");
        assert!(!names.contains(&"paint_position"), "{entry}: {names:?}");
    }
    Ok(())
}

#[test]
fn compiled_spirv_has_no_returns_inside_loops_and_compacts_vertex_shaders()
-> Result<(), EntryPointWordsFailure> {
    for program in every_program(ShaderTarget::VULKAN)? {
        for compiled in entry_point_words(&program) {
            let (entry, words) = compiled?;
            assert!(
                !has_return_inside_loop(words.words()),
                "{entry} emitted OpReturn/OpReturnValue inside OpLoopMerge"
            );
        }
    }
    let full = Program::parse_draw(MenuGroup::Full.group(), ShaderTarget::VULKAN)?;
    for brushing in Brushing::ALL {
        let vertex = brushing.vertex_entry();
        let compiled = words(&full, ShaderStage::Vertex, vertex)?;
        let opcodes = spirv_opcodes(compiled.words());
        assert!(
            !opcodes.contains(&SPIRV_OP_LOOP_MERGE),
            "{vertex} retained dead fragment loops in compiled SPIR-V"
        );
    }
    Ok(())
}

#[test]
fn relaxed_precision_blur_and_draw_fragments_pass_spirv_val_and_decorate_color_ops()
-> Result<(), EntryPointWordsFailure> {
    let blur = Program::parse_blur(BlurOutput::Unorm8, ShaderTarget::VULKAN)?;
    for step in BlurStep::ALL {
        let entry = step.fragment_entry();
        let compiled = fragment_words(&blur, entry, ShaderPrecision::RelaxedFragmentColor)?;
        validate_with_spirv_val(&compiled).map_err(|source| EntryPointWordsFailure::SpirvVal {
            entry: entry.to_owned(),
            source,
        })?;
        let audit = inspect_relaxed_precision(compiled.words()).map_err(|source| {
            EntryPointWordsFailure::RelaxedAudit {
                entry: entry.to_owned(),
                source,
            }
        })?;
        assert_eq!(audit.violations, Vec::new(), "blur {entry}");
        assert!(
            audit.decorated_count > 1,
            "blur {entry} decorated only {} ids",
            audit.decorated_count
        );
        assert_eq!(audit.decorated_output_vars, 1, "blur {entry}");
        assert_eq!(audit.decorated_input_loads, 0, "blur {entry}");
        assert!(
            audit.op_kinds.contains(&RelaxedOpKind::ImageSampleOrFetch),
            "blur {entry}"
        );
        assert!(
            audit.op_kinds.contains(&RelaxedOpKind::ColorArithmetic),
            "blur {entry}"
        );
    }

    let routes = [
        BlendRoute::Overwrite,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        BlendRoute::SingleSource(BlendMode::Screen),
        BlendRoute::DualSource(BlendMode::Src),
        BlendRoute::DestinationRead,
    ];
    for menu in [MenuGroup::Rects, MenuGroup::Full] {
        let program = Program::parse_draw(menu.group(), ShaderTarget::VULKAN)?;
        for route in routes {
            for brushing in Brushing::ALL {
                let entry = brushing.fragment_entry(route);
                let compiled =
                    fragment_words(&program, entry, ShaderPrecision::RelaxedFragmentColor)?;
                validate_with_spirv_val(&compiled).map_err(|source| {
                    EntryPointWordsFailure::SpirvVal {
                        entry: entry.to_owned(),
                        source,
                    }
                })?;
                let audit = inspect_relaxed_precision(compiled.words()).map_err(|source| {
                    EntryPointWordsFailure::RelaxedAudit {
                        entry: entry.to_owned(),
                        source,
                    }
                })?;
                assert_eq!(
                    audit.violations,
                    Vec::new(),
                    "draw {menu:?} {route:?} {entry}"
                );
                assert!(
                    audit.decorated_count > 1,
                    "draw {menu:?} {route:?} {entry} decorated only {} ids",
                    audit.decorated_count
                );
                assert!(audit.decorated_output_vars >= 1, "draw {menu:?} {entry}");
                if matches!(brushing, Brushing::Ramp | Brushing::GlyphRamp) {
                    assert_eq!(
                        audit.decorated_input_loads, 0,
                        "ramp UV varying must stay full precision in {menu:?} {entry}"
                    );
                    assert!(
                        audit.op_kinds.contains(&RelaxedOpKind::ImageSampleOrFetch),
                        "{menu:?} {entry}"
                    );
                }
                if menu == MenuGroup::Rects
                    && brushing == Brushing::Shape
                    && route != BlendRoute::DestinationRead
                {
                    assert_eq!(
                        audit.decorated_input_loads, 1,
                        "shape color input must relax while geometry varyings stay full in {entry}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn builtin_spirv_words_are_cached_across_base_precision_and_combined_variants()
-> Result<(), EntryPointWordsFailure> {
    let copy = Program::parse_copy(ShaderTarget::VULKAN)?;
    let vertex_a = words(&copy, ShaderStage::Vertex, COVER_VERTEX_ENTRY)?;
    let vertex_b = words(&copy, ShaderStage::Vertex, COVER_VERTEX_ENTRY)?;
    assert!(std::ptr::eq(
        vertex_a.words().as_ptr(),
        vertex_b.words().as_ptr()
    ));

    let fragment_base = words(&copy, ShaderStage::Fragment, COPY_ENTRY)?;
    let fragment_full = fragment_words(&copy, COPY_ENTRY, ShaderPrecision::Full)?;
    assert!(std::ptr::eq(
        fragment_base.words().as_ptr(),
        fragment_full.words().as_ptr()
    ));

    let blur = Program::parse_blur(BlurOutput::Unorm8, ShaderTarget::VULKAN)?;
    let blur_entry = BlurStep::Downsample.fragment_entry();
    let blur_full = fragment_words(&blur, blur_entry, ShaderPrecision::Full)?;
    let blur_relaxed_a = fragment_words(&blur, blur_entry, ShaderPrecision::RelaxedFragmentColor)?;
    let blur_relaxed_b = fragment_words(&blur, blur_entry, ShaderPrecision::RelaxedFragmentColor)?;
    assert!(!std::ptr::eq(
        blur_full.words().as_ptr(),
        blur_relaxed_a.words().as_ptr()
    ));
    assert!(std::ptr::eq(
        blur_relaxed_a.words().as_ptr(),
        blur_relaxed_b.words().as_ptr()
    ));

    let external = Program::parse_external(ShaderTarget::VULKAN)?;
    let external_entry =
        ExternalBrushing::Image.fragment_entry(BlendRoute::SingleSource(BlendMode::SrcOver));
    let uncombined = words(&external, ShaderStage::Fragment, external_entry)?;
    let combined_a = combined_words(&external, external_entry, EXTERNAL_PAIR)?;
    let combined_b = combined_words(&external, external_entry, EXTERNAL_PAIR)?;
    let combined_full = combining_fragment_words(
        &external,
        external_entry,
        EXTERNAL_PAIR,
        ShaderPrecision::Full,
    )?;
    let combined_relaxed_a = combining_fragment_words(
        &external,
        external_entry,
        EXTERNAL_PAIR,
        ShaderPrecision::RelaxedFragmentColor,
    )?;
    let combined_relaxed_b = combining_fragment_words(
        &external,
        external_entry,
        EXTERNAL_PAIR,
        ShaderPrecision::RelaxedFragmentColor,
    )?;
    assert!(!std::ptr::eq(
        uncombined.words().as_ptr(),
        combined_a.words().as_ptr()
    ));
    assert!(std::ptr::eq(
        combined_a.words().as_ptr(),
        combined_b.words().as_ptr()
    ));
    assert!(std::ptr::eq(
        combined_a.words().as_ptr(),
        combined_full.words().as_ptr()
    ));
    assert!(!std::ptr::eq(
        combined_full.words().as_ptr(),
        combined_relaxed_a.words().as_ptr()
    ));
    assert!(std::ptr::eq(
        combined_relaxed_a.words().as_ptr(),
        combined_relaxed_b.words().as_ptr()
    ));
    Ok(())
}

#[test]
fn registered_spirv_words_are_not_cached_or_aliased_across_bodies()
-> Result<(), EntryPointWordsFailure> {
    struct SharedRegisteredProgram;

    impl DrawProgram for SharedRegisteredProgram {
        type Parameters = ();
        type Element = ();
        type Reads = ReadsCoverage;
    }

    let id = ProgramId::of::<SharedRegisteredProgram>();
    let target = ShaderTarget::VULKAN;
    let red_body =
        "fn run_program(at: vec2<f32>) -> vec4<f32> { return vec4<f32>(1.0, at.x, 0.0, 1.0); }";
    let blue_body =
        "fn run_program(at: vec2<f32>) -> vec4<f32> { return vec4<f32>(0.0, at.y, 1.0, 1.0); }";

    let red = Program::parse_registered(id, red_body, ProgramInput::Absent, target)?;
    let blue = Program::parse_registered(id, blue_body, ProgramInput::Absent, target)?;
    let entry = ProgramBrushing::Covered
        .fragment_entry(ProgramBrushing::Covered.route(DualSource::Supported));

    let vertex_a = words(&red, ShaderStage::Vertex, VS_INDEXED_ENTRY)?;
    let vertex_b = words(&red, ShaderStage::Vertex, VS_INDEXED_ENTRY)?;
    assert!(!std::ptr::eq(
        vertex_a.words().as_ptr(),
        vertex_b.words().as_ptr()
    ));
    assert_eq!(vertex_a.words(), vertex_b.words());

    let red_words = fragment_words(&red, entry, ShaderPrecision::Full)?;
    let blue_words = fragment_words(&blue, entry, ShaderPrecision::Full)?;
    assert!(!std::ptr::eq(
        red_words.words().as_ptr(),
        blue_words.words().as_ptr()
    ));
    assert_ne!(red_words.words(), blue_words.words());
    Ok(())
}

mod size_queries;
