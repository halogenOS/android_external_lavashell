// SPDX-License-Identifier: GPL-3.0-only
use crate::FastHashMap;
use crate::error::{BackendStep, VulkanDrawError};
use crate::external_layouts::EXTERNAL_PAIR;
use crate::spirv_programs::{combining_fragment_module, fragment_module, stage_module};
use lavashell_draw::{DrawError, ProgramId};
use lavashell_draw_shaders::{Program, ShaderProgram, ShaderTarget};
use lavashell_vulkan::{
    Blend, Device, GraphicsPipeline, GraphicsPipelineSpec, ImageSamplerPair, PipelineCacheRef,
    PipelineLayout, RenderPass, ShaderModule, ShaderPrecision, ShaderStage, ValidatedShaderWords,
};
use std::collections::hash_map::Entry;
use std::sync::Arc;

pub(crate) struct ValidatedProgram {
    program: ShaderProgram,
    vertex_entry: &'static str,
    vertex: ValidatedShaderWords,
    fragments: FastHashMap<&'static str, ValidatedShaderWords>,
}

#[derive(Clone)]
pub(crate) enum ProgramWords {
    Separate(Arc<Program>),
    Combining(Arc<Program>, ImageSamplerPair),
    Validated(Arc<ValidatedProgram>),
}

#[derive(Clone, Copy)]
pub(crate) struct PipelineShape<'shape> {
    pub(crate) pass: &'shape Arc<RenderPass>,
    pub(crate) layout: &'shape Arc<PipelineLayout>,
    pub(crate) vertex: &'static str,
    pub(crate) entry: &'static str,
    pub(crate) precision: ShaderPrecision,
    pub(crate) blend: Option<Blend>,
}

pub(crate) struct ProgramModules {
    words: ProgramWords,
    vertices: FastHashMap<&'static str, ShaderModule>,
    fragments: FastHashMap<(&'static str, ShaderPrecision), ShaderModule>,
}

impl ValidatedProgram {
    pub(crate) fn new(
        program: ShaderProgram,
        vertex_entry: &'static str,
        vertex: ValidatedShaderWords,
        fragments: FastHashMap<&'static str, ValidatedShaderWords>,
    ) -> Self {
        Self {
            program,
            vertex_entry,
            vertex,
            fragments,
        }
    }

    fn vertex_module(
        &self,
        device: &Arc<Device>,
        entry_point: &'static str,
    ) -> Result<ShaderModule, VulkanDrawError> {
        if entry_point != self.vertex_entry {
            return Err(VulkanDrawError::UncheckedEntryPoint {
                program: self.program,
                entry_point,
            });
        }
        ShaderModule::new(device, &self.vertex)
            .map_err(VulkanDrawError::compile(self.program, self.vertex_entry))
    }

    fn fragment_module(
        &self,
        device: &Arc<Device>,
        entry_point: &'static str,
        precision: ShaderPrecision,
    ) -> Result<ShaderModule, VulkanDrawError> {
        let words =
            (self.fragments.get(entry_point)).ok_or(VulkanDrawError::UncheckedEntryPoint {
                program: self.program,
                entry_point,
            })?;
        let compile_err = VulkanDrawError::compile(self.program, entry_point);
        match precision {
            ShaderPrecision::Full => ShaderModule::new(device, words).map_err(compile_err),
            ShaderPrecision::RelaxedFragmentColor => {
                let relaxed = words
                    .clone()
                    .with_precision(precision)
                    .map_err(|error| compile_err(error.into()))?;
                ShaderModule::new(device, &relaxed).map_err(compile_err)
            }
        }
    }
}

impl ProgramWords {
    pub(crate) fn of(
        program: ShaderProgram,
        registered: &FastHashMap<ProgramId, Arc<ValidatedProgram>>,
    ) -> Result<Self, DrawError> {
        let target = ShaderTarget::VULKAN;
        let parsed =
            |program: Result<Program, _>| program.map(Arc::new).map_err(VulkanDrawError::Shaders);
        Ok(match program {
            ShaderProgram::Draw(group) => {
                Self::Separate(parsed(Program::parse_draw(group, target))?)
            }
            ShaderProgram::Blur(output) => {
                Self::Separate(parsed(Program::parse_blur(output, target))?)
            }
            ShaderProgram::Encode => Self::Separate(parsed(Program::parse_encode(target))?),
            ShaderProgram::Decode => Self::Separate(parsed(Program::parse_decode(target))?),
            ShaderProgram::Copy => Self::Separate(parsed(Program::parse_copy(target))?),
            ShaderProgram::Levels => Self::Separate(parsed(Program::parse_levels(target))?),
            ShaderProgram::ShadowMask => {
                Self::Separate(parsed(Program::parse_shadow_mask(target))?)
            }
            ShaderProgram::External => {
                Self::Combining(parsed(Program::parse_external(target))?, EXTERNAL_PAIR)
            }
            ShaderProgram::Registered(id) => Self::Validated(Arc::clone(
                (registered.get(&id)).ok_or(DrawError::UnregisteredProgram { program: id })?,
            )),
        })
    }

    pub(crate) fn vertex_module(
        &self,
        device: &Arc<Device>,
        entry_point: &'static str,
    ) -> Result<ShaderModule, VulkanDrawError> {
        match self {
            Self::Separate(program) | Self::Combining(program, _) => {
                stage_module(device, program, ShaderStage::Vertex, entry_point)
            }
            Self::Validated(validated) => validated.vertex_module(device, entry_point),
        }
    }

    pub(crate) fn fragment_module(
        &self,
        device: &Arc<Device>,
        entry_point: &'static str,
        precision: ShaderPrecision,
    ) -> Result<ShaderModule, VulkanDrawError> {
        match self {
            Self::Separate(program) => fragment_module(device, program, entry_point, precision),
            Self::Combining(program, pair) => {
                combining_fragment_module(device, program, entry_point, *pair, precision)
            }
            Self::Validated(validated) => validated.fragment_module(device, entry_point, precision),
        }
    }
}

pub(crate) fn create_pipeline(
    pass: &Arc<RenderPass>,
    layout: &Arc<PipelineLayout>,
    cache: PipelineCacheRef<'_>,
    vertex: &ShaderModule,
    fragment: &ShaderModule,
    blend: Option<Blend>,
) -> Result<Arc<GraphicsPipeline>, VulkanDrawError> {
    let spec = GraphicsPipelineSpec {
        cache,
        vertex,
        fragment,
        blend,
    };
    GraphicsPipeline::new(pass, layout, spec)
        .map_err(VulkanDrawError::at(BackendStep::CreatePipelines))
}

impl ProgramModules {
    pub(crate) fn new(words: ProgramWords) -> Self {
        Self {
            words,
            vertices: FastHashMap::default(),
            fragments: FastHashMap::default(),
        }
    }

    pub(crate) fn build(
        &mut self,
        cache: PipelineCacheRef<'_>,
        shape: PipelineShape<'_>,
    ) -> Result<Arc<GraphicsPipeline>, VulkanDrawError> {
        let vertex = match self.vertices.entry(shape.vertex) {
            Entry::Occupied(compiled) => compiled.into_mut(),
            Entry::Vacant(missing) => {
                missing.insert(self.words.vertex_module(cache.device(), shape.vertex)?)
            }
        };
        let fragment = match self.fragments.entry((shape.entry, shape.precision)) {
            Entry::Occupied(compiled) => compiled.into_mut(),
            Entry::Vacant(missing) => missing.insert(self.words.fragment_module(
                cache.device(),
                shape.entry,
                shape.precision,
            )?),
        };
        create_pipeline(
            shape.pass,
            shape.layout,
            cache,
            vertex,
            fragment,
            shape.blend,
        )
    }
}
