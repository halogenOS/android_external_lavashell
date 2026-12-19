// SPDX-License-Identifier: GPL-3.0-only
use super::PipelineKey;
use super::scoped::{map_with_workers, run_cache_chunks};
use crate::FastHashMap;
use crate::error::VulkanDrawError;
use crate::program_modules::{ProgramWords, ValidatedProgram, create_pipeline};
use lavashell_draw::{DrawError, ProgramId};
use lavashell_draw_shaders::{DualSource, ShaderProgram};
use lavashell_vulkan::{
    Blend, Device, GraphicsPipeline, PipelineCache, PipelineCacheRef, PipelineLayout, RenderPass,
    ShaderModule, ShaderPrecision,
};
use std::collections::hash_map::Entry;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::Arc;

pub(super) struct ResolvedPipeline {
    pub(super) key: PipelineKey,
    pub(super) pass: Arc<RenderPass>,
    pub(super) layout: Arc<PipelineLayout>,
    pub(super) blend: Option<Blend>,
}

pub(super) struct BatchBuild {
    pub(super) built: Vec<(PipelineKey, Arc<GraphicsPipeline>)>,
    pub(super) error: Option<DrawError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StageKind {
    Vertex(&'static str),
    Fragment(&'static str, ShaderPrecision),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct StageRequest {
    program: ShaderProgram,
    kind: StageKind,
}

#[derive(Clone, Copy)]
struct StagePair {
    vertex: usize,
    fragment: usize,
}

#[derive(Clone, Copy)]
struct PipelineJob<'a> {
    target: &'a ResolvedPipeline,
    stages: StagePair,
}

struct BatchPlan {
    programs: Vec<ShaderProgram>,
    stages: Vec<(usize, StageKind)>,
    pipeline_stages: Vec<StagePair>,
}

struct CompiledBatch {
    pipeline_stages: Vec<StagePair>,
    modules: Vec<ShaderModule>,
    error: Option<DrawError>,
}

fn intern_slot<K: Eq + Hash, V>(
    slots: &mut FastHashMap<K, usize>,
    items: &mut Vec<V>,
    key: K,
    value: V,
) -> usize {
    match slots.entry(key) {
        Entry::Occupied(existing) => *existing.get(),
        Entry::Vacant(missing) => {
            let slot = items.len();
            items.push(value);
            *missing.insert(slot)
        }
    }
}

fn plan_batch(resolved: &[ResolvedPipeline], dual_source: DualSource) -> BatchPlan {
    let mut programs = Vec::new();
    let mut program_slots = FastHashMap::default();
    let mut stages = Vec::new();
    let mut stage_slots = FastHashMap::default();
    let mut pipeline_stages = Vec::with_capacity(resolved.len());
    for target in resolved {
        let program = target.key.program();
        let program_slot = intern_slot(&mut program_slots, &mut programs, program, program);
        let vertex_kind = StageKind::Vertex(target.key.vertex_entry());
        let vertex = intern_slot(
            &mut stage_slots,
            &mut stages,
            StageRequest {
                program,
                kind: vertex_kind,
            },
            (program_slot, vertex_kind),
        );
        let fragment_kind = StageKind::Fragment(
            target.key.fragment_entry(dual_source),
            target.key.fragment_precision(),
        );
        let fragment = intern_slot(
            &mut stage_slots,
            &mut stages,
            StageRequest {
                program,
                kind: fragment_kind,
            },
            (program_slot, fragment_kind),
        );
        pipeline_stages.push(StagePair { vertex, fragment });
    }
    BatchPlan {
        programs,
        stages,
        pipeline_stages,
    }
}

fn take_ok_prefix<T, E>(results: Vec<Result<T, E>>) -> (Vec<T>, Option<E>) {
    let mut ok = Vec::with_capacity(results.len());
    for item in results {
        match item {
            Ok(value) => ok.push(value),
            Err(error) => return (ok, Some(error)),
        }
    }
    (ok, None)
}

fn compile_stage(
    device: &Arc<Device>,
    program: &ProgramWords,
    kind: StageKind,
) -> Result<ShaderModule, VulkanDrawError> {
    match kind {
        StageKind::Vertex(entry_point) => program.vertex_module(device, entry_point),
        StageKind::Fragment(entry_point, precision) => {
            program.fragment_module(device, entry_point, precision)
        }
    }
}

fn compile_batch_modules(
    device: &Arc<Device>,
    dual_source: DualSource,
    registered: &FastHashMap<ProgramId, Arc<ValidatedProgram>>,
    resolved: &[ResolvedPipeline],
    workers: NonZeroUsize,
) -> CompiledBatch {
    let mut plan = plan_batch(resolved, dual_source);
    let parsed_results = map_with_workers(&plan.programs, workers, |&program| {
        ProgramWords::of(program, registered)
    });
    let (parsed_programs, stage_one_error) = take_ok_prefix(parsed_results);
    let active_len = plan
        .pipeline_stages
        .iter()
        .position(|pair| plan.stages[pair.vertex].0 >= parsed_programs.len())
        .unwrap_or(resolved.len());
    let active_stage_count = plan.pipeline_stages[..active_len]
        .iter()
        .map(|pair| pair.vertex.max(pair.fragment) + 1)
        .max()
        .unwrap_or(0);
    if active_stage_count == 0 {
        return CompiledBatch {
            pipeline_stages: Vec::new(),
            modules: Vec::new(),
            error: stage_one_error,
        };
    }
    let stage_results = map_with_workers(
        &plan.stages[..active_stage_count],
        workers,
        |&(program_slot, kind)| {
            compile_stage(device, &parsed_programs[program_slot], kind).map_err(DrawError::from)
        },
    );
    drop(parsed_programs);
    let (modules, stage_two_error) = take_ok_prefix(stage_results);
    let build_len = plan.pipeline_stages[..active_len]
        .iter()
        .position(|pair| pair.vertex >= modules.len() || pair.fragment >= modules.len())
        .unwrap_or(active_len);
    plan.pipeline_stages.truncate(build_len);
    CompiledBatch {
        pipeline_stages: plan.pipeline_stages,
        modules,
        error: stage_two_error.or(stage_one_error),
    }
}

fn build_chunk(
    chunk: &[PipelineJob<'_>],
    modules: &[ShaderModule],
    cache: PipelineCacheRef<'_>,
) -> BatchBuild {
    let mut built = Vec::with_capacity(chunk.len());
    for job in chunk {
        match create_pipeline(
            &job.target.pass,
            &job.target.layout,
            cache,
            &modules[job.stages.vertex],
            &modules[job.stages.fragment],
            job.target.blend,
        ) {
            Ok(pipeline) => built.push((job.target.key, pipeline)),
            Err(error) => {
                return BatchBuild {
                    built,
                    error: Some(error.into()),
                };
            }
        }
    }
    BatchBuild { built, error: None }
}

pub(super) fn prepare_batch(
    cache: &mut PipelineCache,
    dual_source: DualSource,
    registered: &FastHashMap<ProgramId, Arc<ValidatedProgram>>,
    resolved: &[ResolvedPipeline],
    workers: NonZeroUsize,
) -> BatchBuild {
    let compiled =
        compile_batch_modules(cache.device(), dual_source, registered, resolved, workers);
    if compiled.pipeline_stages.is_empty() {
        drop(compiled.modules);
        return BatchBuild {
            built: Vec::new(),
            error: compiled.error,
        };
    }
    let jobs: Vec<PipelineJob<'_>> = (resolved.iter().zip(compiled.pipeline_stages))
        .map(|(target, stages)| PipelineJob { target, stages })
        .collect();
    let modules_ref = compiled.modules.as_slice();
    let (first_batch, rest_batches) = run_cache_chunks(
        cache,
        &jobs,
        workers,
        |chunk, cache_ref| build_chunk(chunk, modules_ref, cache_ref),
        |batch| !batch.built.is_empty(),
    );
    drop(compiled.modules);

    let mut built = Vec::with_capacity(jobs.len());
    built.extend(first_batch.built);
    let mut first_error = first_batch.error;
    for batch in rest_batches {
        built.extend(batch.built);
        if first_error.is_none() {
            first_error = batch.error;
        }
    }
    BatchBuild {
        built,
        error: first_error.or(compiled.error),
    }
}
