// SPDX-License-Identifier: GPL-3.0-only
use super::PipelineKey;
use super::scoped::{PrepareConcurrency, try_map_with_workers};
use super::shapes::DrawLayouts;
use crate::error::VulkanDrawError;
use crate::program_modules::ValidatedProgram;
use crate::spirv_programs::words;
use lavashell_draw::{ProgramId, ProgramLayer, RegisteredProgram};
use lavashell_draw_shaders::{
    DualSource, Program, ProgramBrushing, ShaderProgram, ShaderTarget, VS_INDEXED_ENTRY,
};
use lavashell_vulkan::ShaderStage;
use std::collections::HashMap;
use std::sync::Arc;

fn validate_registered(
    layouts: &DrawLayouts,
    dual_source: DualSource,
    id: ProgramId,
    registered: &RegisteredProgram,
) -> Result<ValidatedProgram, VulkanDrawError> {
    let program = Program::parse_registered(
        id,
        registered.wgsl(),
        registered.input(),
        ShaderTarget::VULKAN,
    )?;
    let vertex_entry = VS_INDEXED_ENTRY;
    let vertex = words(&program, ShaderStage::Vertex, vertex_entry)?;
    let fragments = (ProgramBrushing::of_input(registered.input()).iter())
        .map(|&brushing| {
            let entry_point = PipelineKey::Program(id, brushing).fragment_entry(dual_source);
            let fragment = words(&program, ShaderStage::Fragment, entry_point)?;
            (layouts.of_program(id, brushing, dual_source))
                .require_shaders(&vertex, &fragment)
                .map_err(|source| VulkanDrawError::ProgramInterface {
                    program: ShaderProgram::Registered(id),
                    entry_point,
                    source,
                })?;
            Ok((entry_point, fragment))
        })
        .collect::<Result<_, VulkanDrawError>>()?;
    Ok(ValidatedProgram::new(
        ShaderProgram::Registered(id),
        vertex_entry,
        vertex,
        fragments,
    ))
}

pub(super) fn validate_all_registered(
    layouts: &DrawLayouts,
    dual_source: DualSource,
    programs: &ProgramLayer,
    concurrency: PrepareConcurrency,
) -> Result<HashMap<ProgramId, Arc<ValidatedProgram>>, VulkanDrawError> {
    let entries: Vec<(ProgramId, &RegisteredProgram)> = programs.programs().collect();
    let workers = concurrency.workers_for(entries.len());
    let validated = try_map_with_workers(&entries, workers, |&(id, registered)| {
        validate_registered(layouts, dual_source, id, registered)
            .map(|program| (id, Arc::new(program)))
    })?;
    Ok(validated.into_iter().collect())
}
