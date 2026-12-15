// SPDX-License-Identifier: GPL-3.0-only
mod prepare;
mod registered;
mod scoped;
mod shapes;

use crate::blend_state::pipeline_blend;
use crate::drawn_pipelines::PersistablePipelineKey;
use crate::error::VulkanDrawError;
use crate::external_layouts::{ExternalBuild, ExternalLayouts, ExternalRoute};
use crate::output_encode::OutputTexels;
use crate::program_modules::{PipelineShape, ProgramModules, ProgramWords, ValidatedProgram};
use crate::steps::Shading;
use lavashell_draw::{DrawError, MaskPrecision, ProgramId, ProgramLayer};
use lavashell_draw_gpu::ProgramSupport;
use lavashell_draw_shaders::{
    BlendRoute, BlurStep, Brushing, COPY_ENTRY, COVER_VERTEX_ENTRY, DECODE_ENTRY, DualSource,
    ENCODE_ENTRY, HALVE_LEVEL_ENTRY, PLACE_LEVEL_ENTRY, ProgramBrushing, SHADOW_MASK_ENTRY,
    ShaderGroup, ShaderProgram, VS_INDEXED_ENTRY,
};
use lavashell_vulkan::{
    AttachmentLoad, Device, GraphicsPipeline, PipelineCache, PipelineCacheMerge, PipelineCacheRef,
    ShaderPrecision, WorkerPipelineCache,
};
use prepare::{ResolvedPipeline, prepare_batch};
use registered::validate_all_registered;
use scoped::PrepareConcurrency;
pub(crate) use shapes::{
    LEVEL_FORMAT, PipelineShapes, RenderPasses, SINGLE_IMAGE_BINDING, SetLayouts, TargetFormat,
    WORKING_FORMAT, placed_set_layouts, render_pass,
};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PipelineKey {
    Draw(Brushing, BlendRoute, ShaderGroup, TargetFormat),
    Program(ProgramId, ProgramBrushing),
    External(ExternalRoute),
    Blur(BlurStep, TargetFormat),
    Encode(OutputTexels),
    Decode,
    Copy(TargetFormat),
    HalveLevel,
    PlaceLevel,
    ShadowMask(MaskPrecision),
}

pub(crate) trait PipelineCacheHandle {
    fn device(&self) -> &Arc<Device>;
    fn cache_ref(&self) -> PipelineCacheRef<'_>;
}

impl PipelineCacheHandle for PipelineCache {
    fn device(&self) -> &Arc<Device> {
        Self::device(self)
    }

    fn cache_ref(&self) -> PipelineCacheRef<'_> {
        Self::cache_ref(self)
    }
}

impl PipelineCacheHandle for Arc<WorkerPipelineCache> {
    fn device(&self) -> &Arc<Device> {
        WorkerPipelineCache::device(self)
    }

    fn cache_ref(&self) -> PipelineCacheRef<'_> {
        WorkerPipelineCache::cache_ref(self)
    }
}

pub(crate) struct Pipelines<C = PipelineCache> {
    cache: C,
    concurrency: PrepareConcurrency,
    built_count: u64,
    shapes: Arc<PipelineShapes>,
    external: ExternalLayouts,
    registered: HashMap<ProgramId, Arc<ValidatedProgram>>,
    built: HashMap<PipelineKey, Arc<GraphicsPipeline>>,
}

impl PipelineKey {
    pub(crate) const fn of_run(shading: Shading, route: BlendRoute, format: TargetFormat) -> Self {
        match shading {
            Shading::Built(brushing, group) => Self::Draw(brushing, route, group, format),
            Shading::Program(program, brushing) => Self::Program(program, brushing),
            Shading::External(brushing, sampling) => Self::External((brushing, sampling, route)),
        }
    }

    const fn program(self) -> ShaderProgram {
        match self {
            Self::Draw(_, _, group, _) => ShaderProgram::Draw(group),
            Self::Program(program, _) => ShaderProgram::Registered(program),
            Self::External(_) => ShaderProgram::External,
            Self::Blur(_, format) => ShaderProgram::Blur(format.blur_output()),
            Self::Encode(_) => ShaderProgram::Encode,
            Self::Decode => ShaderProgram::Decode,
            Self::Copy(_) => ShaderProgram::Copy,
            Self::HalveLevel | Self::PlaceLevel => ShaderProgram::Levels,
            Self::ShadowMask(_) => ShaderProgram::ShadowMask,
        }
    }

    const fn vertex_entry(self) -> &'static str {
        match self {
            Self::Draw(brushing, ..) => brushing.vertex_entry(),
            Self::Program(..) | Self::External(_) => VS_INDEXED_ENTRY,
            Self::Blur(..)
            | Self::Encode(_)
            | Self::Decode
            | Self::Copy(_)
            | Self::HalveLevel
            | Self::PlaceLevel
            | Self::ShadowMask(_) => COVER_VERTEX_ENTRY,
        }
    }

    fn fragment_entry(self, dual_source: DualSource) -> &'static str {
        match self {
            Self::Draw(brushing, route, _, _) => brushing.fragment_entry(route),
            Self::Program(_, brushing) => brushing.fragment_entry(brushing.route(dual_source)),
            Self::External((brushing, _, route)) => brushing.fragment_entry(route),
            Self::Blur(step, _) => step.fragment_entry(),
            Self::Encode(_) => ENCODE_ENTRY,
            Self::Decode => DECODE_ENTRY,
            Self::Copy(_) => COPY_ENTRY,
            Self::HalveLevel => HALVE_LEVEL_ENTRY,
            Self::PlaceLevel => PLACE_LEVEL_ENTRY,
            Self::ShadowMask(_) => SHADOW_MASK_ENTRY,
        }
    }

    const fn fragment_precision(self) -> ShaderPrecision {
        match self {
            Self::Draw(_, _, _, format) | Self::Blur(_, format) => format.fragment_precision(),
            Self::Program(..)
            | Self::External(_)
            | Self::Encode(_)
            | Self::Decode
            | Self::Copy(_)
            | Self::HalveLevel
            | Self::PlaceLevel
            | Self::ShadowMask(_) => ShaderPrecision::Full,
        }
    }
}

impl Pipelines<PipelineCache> {
    pub(crate) fn new(
        cache: PipelineCache,
        programs: &ProgramLayer,
    ) -> Result<Self, VulkanDrawError> {
        Self::open(cache, programs, PrepareConcurrency::Parallel)
    }

    pub(crate) fn new_sequential(
        cache: PipelineCache,
        programs: &ProgramLayer,
    ) -> Result<Self, VulkanDrawError> {
        Self::open(cache, programs, PrepareConcurrency::Sequential)
    }

    fn open(
        cache: PipelineCache,
        programs: &ProgramLayer,
        concurrency: PrepareConcurrency,
    ) -> Result<Self, VulkanDrawError> {
        let shapes = PipelineShapes::new(cache.device())?;
        let registered = validate_all_registered(
            &shapes.layouts.draws,
            shapes.dual_source,
            programs,
            concurrency,
        )?;
        Ok(Self::with_shapes(
            cache,
            concurrency,
            Arc::new(shapes),
            registered,
        ))
    }

    pub(crate) fn sharing_shapes(
        &self,
        cache: Arc<WorkerPipelineCache>,
    ) -> Pipelines<Arc<WorkerPipelineCache>> {
        Pipelines::with_shapes(
            cache,
            PrepareConcurrency::Sequential,
            Arc::clone(&self.shapes),
            HashMap::new(),
        )
    }

    pub(crate) fn cache_bytes(&self) -> Result<Vec<u8>, lavashell_vulkan::Error> {
        self.cache.bytes()
    }

    pub(crate) fn worker_cache(&self) -> Result<Arc<WorkerPipelineCache>, lavashell_vulkan::Error> {
        self.cache.worker_copy()
    }

    pub(crate) fn merge_worker_cache(
        &mut self,
        source: &WorkerPipelineCache,
        built: u64,
    ) -> Result<(), lavashell_vulkan::Error> {
        self.cache.merge_from(source)?;
        self.built_count = self.built_count.saturating_add(built);
        Ok(())
    }

    pub(crate) fn merge_probe_bytes(
        &mut self,
        bytes: &[u8],
        built: u64,
    ) -> Result<PipelineCacheMerge, lavashell_vulkan::Error> {
        if built == 0 {
            return Ok(PipelineCacheMerge::NothingBuilt);
        }
        let outcome = self.cache.merge_bytes(bytes)?;
        if outcome == PipelineCacheMerge::Merged {
            self.built_count = self.built_count.saturating_add(built);
        }
        Ok(outcome)
    }

    pub(crate) fn adopt(&mut self, prebuilt: Vec<(PipelineKey, Arc<GraphicsPipeline>)>) {
        for (key, pipeline) in prebuilt {
            if !self.built.contains_key(&key) {
                self.built.extend([(key, pipeline)]);
            }
        }
    }

    pub(crate) fn prepare(
        &mut self,
        keys: impl IntoIterator<Item = PipelineKey>,
    ) -> Result<(), DrawError> {
        let (resolved, resolve_error) = self.resolve_missing(keys);
        if !resolved.is_empty() {
            let workers = self.concurrency.workers_for(resolved.len());
            self.prepare_resolved(&resolved, workers)?;
        }
        resolve_error.map_or(Ok(()), Err)
    }

    fn prepare_resolved(
        &mut self,
        resolved: &[ResolvedPipeline],
        workers: NonZeroUsize,
    ) -> Result<(), DrawError> {
        let outcome = prepare_batch(
            &mut self.cache,
            self.shapes.dual_source,
            &self.registered,
            resolved,
            workers,
        );
        self.record_built(outcome.built);
        outcome.error.map_or(Ok(()), Err)
    }

    fn resolve_missing(
        &mut self,
        keys: impl IntoIterator<Item = PipelineKey>,
    ) -> (Vec<ResolvedPipeline>, Option<DrawError>) {
        let mut seen = HashSet::new();
        let mut resolved = Vec::new();
        for key in keys {
            if self.built.contains_key(&key) || !seen.insert(key) {
                continue;
            }
            match self.resolve(key) {
                Ok(target) => resolved.push(target),
                Err(error) => return (resolved, Some(error)),
            }
        }
        (resolved, None)
    }
}

impl Pipelines<Arc<WorkerPipelineCache>> {
    pub(crate) fn prepare_with_modules(
        &mut self,
        key: PipelineKey,
        modules: &mut HashMap<ShaderProgram, ProgramModules>,
    ) -> Result<Arc<GraphicsPipeline>, DrawError> {
        if let Some(existing) = self.built.get(&key) {
            return Ok(Arc::clone(existing));
        }
        let target = self.resolve(key)?;
        let program = target.key.program();
        let compiled_modules = match modules.entry(program) {
            Entry::Occupied(compiled) => compiled.into_mut(),
            Entry::Vacant(missing) => missing.insert(ProgramModules::new(ProgramWords::of(
                program,
                &self.registered,
            )?)),
        };
        let shape = PipelineShape {
            pass: &target.pass,
            layout: &target.layout,
            vertex: target.key.vertex_entry(),
            entry: target.key.fragment_entry(self.shapes.dual_source),
            precision: target.key.fragment_precision(),
            blend: target.blend,
        };
        let pipeline = compiled_modules.build(self.cache.cache_ref(), shape)?;
        self.record_built(vec![(key, Arc::clone(&pipeline))]);
        Ok(pipeline)
    }
}

impl<C: PipelineCacheHandle> Pipelines<C> {
    fn with_shapes(
        cache: C,
        concurrency: PrepareConcurrency,
        shapes: Arc<PipelineShapes>,
        registered: HashMap<ProgramId, Arc<ValidatedProgram>>,
    ) -> Self {
        Self {
            cache,
            concurrency,
            built_count: 0,
            shapes,
            external: ExternalLayouts::default(),
            registered,
            built: HashMap::new(),
        }
    }

    pub(crate) const fn pipelines_built(&self) -> u64 {
        self.built_count
    }

    pub(crate) fn device(&self) -> &Arc<Device> {
        self.cache.device()
    }

    pub(crate) const fn shapes(&self) -> &Arc<PipelineShapes> {
        &self.shapes
    }

    fn record_built(&mut self, built: Vec<(PipelineKey, Arc<GraphicsPipeline>)>) {
        for (key, pipeline) in built {
            self.built_count = self.built_count.saturating_add(1);
            self.built.extend([(key, pipeline)]);
        }
    }

    pub(crate) fn is_built(&self, key: PipelineKey) -> bool {
        self.built.contains_key(&key)
    }

    pub(crate) fn supports_persistable(&self, key: PersistablePipelineKey) -> bool {
        match key {
            PersistablePipelineKey::Draw(_, route, _, format) => {
                let route_supported = !matches!(route, BlendRoute::DualSource(_))
                    || self.shapes.dual_source == DualSource::Supported;
                route_supported && self.shapes.passes_for(format).is_some()
            }
            PersistablePipelineKey::Copy(format) => self.shapes.passes_for(format).is_some(),
            PersistablePipelineKey::Encode(texels) => self
                .device()
                .physical_device()
                .renders_into(texels.format()),
            PersistablePipelineKey::Blur(..)
            | PersistablePipelineKey::Decode
            | PersistablePipelineKey::HalveLevel
            | PersistablePipelineKey::PlaceLevel
            | PersistablePipelineKey::ShadowMask(_) => true,
        }
    }

    fn resolve(&mut self, key: PipelineKey) -> Result<ResolvedPipeline, DrawError> {
        let shapes = &self.shapes;
        let layouts = &shapes.layouts;
        let dual_source = shapes.dual_source;
        let (pass, layout, blend) = match key {
            PipelineKey::Draw(brushing, route, group, format) => {
                let passes =
                    (shapes.passes_for(format)).ok_or_else(|| format.unsupported_error())?;
                let layout = Arc::clone(layouts.draws.of(Shading::Built(brushing, group), route));
                (Arc::clone(&passes.loading), layout, pipeline_blend(route))
            }
            PipelineKey::Program(program, brushing) => {
                let layout = Arc::clone(layouts.draws.of_program(program, brushing, dual_source));
                let blend = pipeline_blend(brushing.route(dual_source));
                (Arc::clone(&shapes.working.loading), layout, blend)
            }
            PipelineKey::External((.., sampling, route)) => {
                let build = ExternalBuild {
                    device: self.cache.device(),
                    frame: &shapes.sets.frame,
                    constants: &shapes.draw_constants,
                };
                let layout = Arc::clone(self.external.pipeline_layout(&build, sampling)?);
                (
                    Arc::clone(&shapes.working.loading),
                    layout,
                    pipeline_blend(route),
                )
            }
            PipelineKey::Blur(.., format) => (
                Arc::clone(shapes.blur_pass_for(format)),
                Arc::clone(&layouts.blur),
                None,
            ),
            PipelineKey::Encode(texels) => {
                let pass = render_pass(self.cache.device(), texels.format(), AttachmentLoad::Load)?;
                (pass, Arc::clone(&layouts.encode), None)
            }
            PipelineKey::Decode => (
                Arc::clone(&shapes.working.loading),
                Arc::clone(&layouts.decode),
                None,
            ),
            PipelineKey::Copy(format) => {
                let passes =
                    (shapes.passes_for(format)).ok_or_else(|| format.unsupported_error())?;
                (Arc::clone(&passes.loading), Arc::clone(&layouts.copy), None)
            }
            PipelineKey::HalveLevel => (
                Arc::clone(&shapes.level_pass),
                Arc::clone(&layouts.levels),
                None,
            ),
            PipelineKey::PlaceLevel => (
                Arc::clone(&shapes.working.loading),
                Arc::clone(&layouts.levels),
                None,
            ),
            PipelineKey::ShadowMask(precision) => (
                Arc::clone(shapes.shadow_mask_pass(precision)),
                Arc::clone(&layouts.shadow_mask),
                None,
            ),
        };
        Ok(ResolvedPipeline {
            key,
            pass,
            layout,
            blend,
        })
    }

    pub(crate) fn pipeline(
        &self,
        key: PipelineKey,
    ) -> Result<&Arc<GraphicsPipeline>, VulkanDrawError> {
        (self.built.get(&key)).ok_or(VulkanDrawError::PipelineNotPrepared {
            program: key.program(),
            entry_point: key.fragment_entry(self.shapes.dual_source),
        })
    }

    pub(crate) fn run(
        &self,
        shading: Shading,
        route: BlendRoute,
        format: TargetFormat,
    ) -> Result<&Arc<GraphicsPipeline>, VulkanDrawError> {
        self.pipeline(PipelineKey::of_run(shading, route, format))
    }

    pub(crate) const fn external(&self) -> &ExternalLayouts {
        &self.external
    }
}

impl<C> ProgramSupport for Pipelines<C> {
    fn draws_program(&self, program: ProgramId) -> bool {
        self.registered.contains_key(&program)
    }
}

#[cfg(test)]
mod tests;
