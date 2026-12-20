// SPDX-License-Identifier: GPL-3.0-only
use super::{PipelineKey, Pipelines, ResolvedPipeline, TargetFormat};
use crate::FastHashMap;
use crate::output_encode::OutputTexels;
use crate::test_device::{
    DeviceTestFailure, PooledPipelines, create_render_target, new_draw_backend, open_test_device,
    open_test_device_with,
};
use ash::vk;
use lavashell_draw::{
    BlendMode, CanvasBackend, CornerRadii, DrawError, FramePlanner, FrameSession, Paint,
    PixelExtent, PixelRect, Program, ProgramId, ProgramLayer, ReadsCoverage, RoundedRect,
    WorkingColor,
};
use lavashell_draw_shaders::{
    BlendRoute, BlurStep, Brushing, Coverage, DualSource, MenuGroup, ProgramBrushing, ShaderGroup,
};
use lavashell_enum_values::FlagSet;
use lavashell_error_chain::message_chain;
use lavashell_vulkan::{DeviceFeature, Features, PipelineCache, ShaderPrecision};
use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::Arc;

fn new_pipelines(features: Features) -> Result<PooledPipelines, DeviceTestFailure> {
    PooledPipelines::open(features)
}

const COVERAGE_FOLDS_INTO_SOURCE: [BlendMode; 7] = [
    BlendMode::Dst,
    BlendMode::SrcOver,
    BlendMode::DstOver,
    BlendMode::DstOut,
    BlendMode::SrcAtop,
    BlendMode::Xor,
    BlendMode::Screen,
];

const DUAL_SOURCE: [BlendMode; 7] = [
    BlendMode::Clear,
    BlendMode::Src,
    BlendMode::SrcIn,
    BlendMode::DstIn,
    BlendMode::SrcOut,
    BlendMode::DstAtop,
    BlendMode::Modulate,
];

fn designed_route(mode: BlendMode, per_channel: bool, dual_source: bool) -> BlendRoute {
    let folds = COVERAGE_FOLDS_INTO_SOURCE.contains(&mode) && !per_channel;
    let subpixel_text = per_channel && mode == BlendMode::SrcOver;
    match (
        folds,
        DUAL_SOURCE.contains(&mode) || subpixel_text,
        dual_source,
    ) {
        (true, _, _) => BlendRoute::SingleSource(mode),
        (false, true, true) => BlendRoute::DualSource(mode),
        (false, true, false) | (false, false, _) => BlendRoute::DestinationRead,
    }
}

fn designed_draws(dual_source: bool) -> HashSet<PipelineKey> {
    (Brushing::ALL.into_iter())
        .flat_map(|brushing| {
            let glyphs = matches!(
                brushing,
                Brushing::Glyph | Brushing::GlyphImage | Brushing::GlyphRamp
            );
            [false, glyphs].into_iter().flat_map(move |per_channel| {
                (BlendMode::ALL.iter()).map(move |&mode| {
                    PipelineKey::Draw(
                        brushing,
                        designed_route(mode, per_channel, dual_source),
                        ShaderGroup::full(),
                        TargetFormat::Rgba16F,
                    )
                })
            })
        })
        .collect()
}

fn every_draw_the_device_routes(pipelines: &Pipelines) -> Vec<PipelineKey> {
    let dual_source = pipelines.shapes().dual_source;
    (Brushing::ALL.into_iter())
        .flat_map(|brushing| {
            let glyphs = matches!(
                brushing,
                Brushing::Glyph | Brushing::GlyphImage | Brushing::GlyphRamp
            );
            let coverages: &[Coverage] = if glyphs {
                &Coverage::ALL
            } else {
                &[Coverage::Shared]
            };
            (BlendMode::ALL.iter()).flat_map(move |&mode| {
                (coverages.iter()).map(move |&coverage| {
                    PipelineKey::Draw(
                        brushing,
                        dual_source.route(mode, coverage),
                        ShaderGroup::full(),
                        TargetFormat::Rgba16F,
                    )
                })
            })
        })
        .collect()
}

fn built(pipelines: &Pipelines) -> HashSet<PipelineKey> {
    pipelines.built.keys().copied().collect()
}

fn assert_every_routed_draw_builds_only_the_pipelines_of_the_device_strategy(
    pipelines: &mut Pipelines,
) -> Result<(), DeviceTestFailure> {
    pipelines.prepare(every_draw_the_device_routes(pipelines))?;
    let designed = designed_draws(pipelines.shapes().dual_source == DualSource::Supported);
    assert_eq!(built(pipelines), designed);
    let blurs: Vec<_> = BlurStep::ALL
        .into_iter()
        .map(|step| PipelineKey::Blur(step, TargetFormat::Rgba16F))
        .collect();
    pipelines.prepare(blurs.iter().copied())?;
    assert_eq!(built(pipelines), &designed | &blurs.into_iter().collect());
    Ok(())
}

#[test]
fn new_pipelines_build_no_pipeline() -> Result<(), DeviceTestFailure> {
    let pipelines = new_pipelines(Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
    ]))?;
    assert!(pipelines.built.is_empty());
    assert_eq!(pipelines.pipelines_built(), 0);
    Ok(())
}

#[test]
fn a_device_with_dual_source_blending_gets_only_the_pipelines_of_its_routes()
-> Result<(), DeviceTestFailure> {
    let mut pipelines = new_pipelines(Features::new([
        DeviceFeature::DualSourceBlending,
        DeviceFeature::RobustBufferAccess,
    ]))?;
    assert_eq!(pipelines.shapes().dual_source, DualSource::Supported);
    assert_every_routed_draw_builds_only_the_pipelines_of_the_device_strategy(&mut pipelines)
}

#[test]
fn a_device_without_dual_source_blending_gets_no_dual_source_pipeline()
-> Result<(), DeviceTestFailure> {
    let mut pipelines = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
    assert_eq!(pipelines.shapes().dual_source, DualSource::Unsupported);
    assert_every_routed_draw_builds_only_the_pipelines_of_the_device_strategy(&mut pipelines)?;
    let dual_source_routes = (pipelines.built.keys())
        .filter(|key| matches!(key, PipelineKey::Draw(_, BlendRoute::DualSource(_), _, _)))
        .count();
    assert_eq!(dual_source_routes, 0);
    Ok(())
}

#[test]
fn a_frame_of_one_solid_rect_builds_only_the_pipelines_it_draws_with()
-> Result<(), DeviceTestFailure> {
    let mut device = open_test_device()?;
    let mut backend = new_draw_backend(&mut device)?;
    let extent = PixelExtent::new(32, 32)?;
    let rect = RoundedRect::new(
        PixelRect::from_origin_size(4.0, 6.0, 20.0, 12.0)?,
        CornerRadii::uniform(0.0)?,
    );
    let paint = Paint::solid(WorkingColor::from_srgb_u8(200, 30, 160, 255));
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(18, 22, 30, 255));
    draft.draw(|leaf| leaf.fill_rounded_rect(rect, paint));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let size = vk::Extent2D {
        width: extent.width(),
        height: extent.height(),
    };
    let (device_ref, queue) = device.device_and_queue();
    let mut target = create_render_target(device_ref, queue, size)?;
    let _completed = backend.execute_plan(&mut target.on(queue), &plan)?;
    let pipelines = &backend.resources.pipelines;
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    assert_eq!(
        built(pipelines),
        HashSet::from([
            PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba16F),
            PipelineKey::Encode(OutputTexels::Rgba16F),
        ])
    );
    Ok(())
}

#[test]
fn a_draw_group_built_before_the_full_group_builds_only_its_own_pipeline()
-> Result<(), DeviceTestFailure> {
    let mut pipelines = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    let key = PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba16F);
    pipelines.prepare([key])?;
    assert_eq!(built(&pipelines), HashSet::from([key]));
    assert_eq!(pipelines.pipelines_built(), 1);
    Ok(())
}

#[test]
fn relaxed_fragment_precision_applies_only_to_eight_bit_draw_and_blur_pipelines() {
    let route = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    assert_eq!(
        PipelineKey::Draw(Brushing::Shape, route, rects, TargetFormat::Rgba8Srgb)
            .fragment_precision(),
        ShaderPrecision::RelaxedFragmentColor
    );
    assert_eq!(
        PipelineKey::Draw(Brushing::Shape, route, rects, TargetFormat::Bgra8Srgb)
            .fragment_precision(),
        ShaderPrecision::RelaxedFragmentColor
    );
    assert_eq!(
        PipelineKey::Draw(Brushing::Shape, route, rects, TargetFormat::Rgba16F)
            .fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::Blur(BlurStep::Convolve2d, TargetFormat::Rgba8Srgb).fragment_precision(),
        ShaderPrecision::RelaxedFragmentColor
    );
    assert_eq!(
        PipelineKey::Blur(BlurStep::Convolve2d, TargetFormat::Rgba16F).fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::Copy(TargetFormat::Rgba8Srgb).fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::Encode(OutputTexels::Rgba8Srgb).fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::Decode.fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::HalveLevel.fragment_precision(),
        ShaderPrecision::Full
    );
    assert_eq!(
        PipelineKey::PlaceLevel.fragment_precision(),
        ShaderPrecision::Full
    );
}

#[test]
fn sharing_shapes_shares_pipeline_shapes_and_drops_shader_modules_after_prepare()
-> Result<(), DeviceTestFailure> {
    let mut main = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    main.prepare([PipelineKey::Draw(
        Brushing::Shape,
        source_over,
        rects,
        TargetFormat::Rgba16F,
    )])?;
    let worker_cache = main.worker_cache()?;
    let mut shared = main.sharing_shapes(worker_cache);
    assert!(Arc::ptr_eq(main.shapes(), shared.shapes()));
    assert!(shared.built.is_empty());
    let device_refs_before = Arc::strong_count(shared.device());
    let worker_key =
        PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba8Srgb);
    let mut modules = FastHashMap::default();
    let built_pipeline = shared.prepare_with_modules(worker_key, &mut modules)?;
    assert!(Arc::ptr_eq(&built_pipeline, shared.pipeline(worker_key)?));
    drop(modules);
    assert!(shared.is_built(worker_key));
    assert_eq!(Arc::strong_count(shared.device()), device_refs_before);
    Ok(())
}

#[test]
fn prepare_multiple_keys_builds_all_merges_cache_and_releases_shader_modules()
-> Result<(), DeviceTestFailure> {
    let device = open_test_device_with(Features::new([DeviceFeature::RobustBufferAccess]))?;
    let mut pipelines =
        Pipelines::new(PipelineCache::new(&device, None)?, &ProgramLayer::default())?;
    let empty_cache = pipelines.cache_bytes()?;
    let device_refs_before = Arc::strong_count(pipelines.device());
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    let keys = [
        PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba16F),
        PipelineKey::Draw(Brushing::Glyph, source_over, rects, TargetFormat::Rgba8Srgb),
        PipelineKey::Blur(BlurStep::Convolve2d, TargetFormat::Rgba16F),
        PipelineKey::Copy(TargetFormat::Rgba16F),
        PipelineKey::Decode,
        PipelineKey::HalveLevel,
        PipelineKey::PlaceLevel,
        PipelineKey::Copy(TargetFormat::Rgba16F),
        PipelineKey::Decode,
    ];
    let expected: HashSet<PipelineKey> = keys.into_iter().collect();
    let (resolved, resolve_error) = pipelines.resolve_missing(keys);
    assert!(resolve_error.is_none());
    let two_workers = NonZeroUsize::MIN.saturating_add(1);
    pipelines.prepare_resolved(&resolved, two_workers)?;
    assert_eq!(built(&pipelines), expected);
    assert_eq!(pipelines.pipelines_built(), u64::try_from(expected.len())?);
    assert_eq!(Arc::strong_count(pipelines.device()), device_refs_before);
    let merged_cache = pipelines.cache_bytes()?;
    assert!(merged_cache.len() > empty_cache.len());
    pipelines.prepare(keys)?;
    assert_eq!(pipelines.pipelines_built(), u64::try_from(expected.len())?);
    Ok(())
}

#[test]
fn new_sequential_pipelines_builds_multiple_keys_and_drops_shader_modules()
-> Result<(), DeviceTestFailure> {
    let mut device = open_test_device_with(Features::new([DeviceFeature::RobustBufferAccess]))?;
    let mut pipelines =
        Pipelines::new_sequential(device.seed_pipeline_cache()?, &ProgramLayer::default())?;
    let device_refs_before = Arc::strong_count(pipelines.device());
    let keys = [
        PipelineKey::Copy(TargetFormat::Rgba16F),
        PipelineKey::Decode,
        PipelineKey::HalveLevel,
        PipelineKey::PlaceLevel,
    ];
    pipelines.prepare(keys)?;
    assert_eq!(built(&pipelines), keys.into_iter().collect());
    assert_eq!(pipelines.pipelines_built(), u64::try_from(keys.len())?);
    assert_eq!(Arc::strong_count(pipelines.device()), device_refs_before);
    Ok(())
}

#[test]
fn stage_one_and_stage_two_failures_match_across_one_and_two_workers()
-> Result<(), DeviceTestFailure> {
    struct MissingFirst;
    struct MissingSecond;

    impl Program for MissingFirst {
        type Parameters = [f32; 4];
        type Element = ();
        type Reads = ReadsCoverage;
    }

    impl Program for MissingSecond {
        type Parameters = [f32; 4];
        type Element = ();
        type Reads = ReadsCoverage;
    }

    let first_id = ProgramId::of::<MissingFirst>();
    let second_id = ProgramId::of::<MissingSecond>();
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    let curves = MenuGroup::Curves.group();
    let rects_key = PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba16F);
    let stage_one_keys = [
        rects_key,
        PipelineKey::Program(first_id, ProgramBrushing::Covered),
        PipelineKey::Draw(Brushing::Shape, source_over, curves, TargetFormat::Rgba16F),
        PipelineKey::Program(second_id, ProgramBrushing::Covered),
    ];
    let one_worker = NonZeroUsize::MIN;
    let two_workers = NonZeroUsize::MIN.saturating_add(1);
    for workers in [one_worker, two_workers] {
        let mut pipelines = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
        let device_refs_before = Arc::strong_count(pipelines.device());
        let (resolved, resolve_error) = pipelines.resolve_missing(stage_one_keys);
        assert!(resolve_error.is_none());
        let result = pipelines.prepare_resolved(&resolved, workers);
        assert!(matches!(
            result,
            Err(DrawError::UnregisteredProgram { program }) if program == first_id
        ));
        assert_eq!(built(&pipelines), HashSet::from([rects_key]));
        assert_eq!(pipelines.pipelines_built(), 1);
        assert_eq!(Arc::strong_count(pipelines.device()), device_refs_before);
    }

    let dual_source_src = BlendRoute::DualSource(BlendMode::Src);
    let stage_two_keys = [
        rects_key,
        PipelineKey::Draw(
            Brushing::Shape,
            dual_source_src,
            rects,
            TargetFormat::Rgba16F,
        ),
        PipelineKey::Draw(Brushing::Shape, source_over, curves, TargetFormat::Rgba16F),
        PipelineKey::Draw(
            Brushing::Shape,
            dual_source_src,
            curves,
            TargetFormat::Rgba16F,
        ),
    ];
    let mut stage_two_errors = Vec::new();
    for workers in [one_worker, two_workers] {
        let mut pipelines = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
        let device_refs_before = Arc::strong_count(pipelines.device());
        let (resolved, resolve_error) = pipelines.resolve_missing(stage_two_keys);
        assert!(resolve_error.is_none());
        let error = pipelines
            .prepare_resolved(&resolved, workers)
            .err()
            .ok_or(DeviceTestFailure::Missing("stage two dual-source error"))?;
        stage_two_errors.push(message_chain(&error));
        assert_eq!(built(&pipelines), HashSet::from([rects_key]));
        assert_eq!(pipelines.pipelines_built(), 1);
        assert_eq!(Arc::strong_count(pipelines.device()), device_refs_before);
    }
    assert_eq!(stage_two_errors[0], stage_two_errors[1]);

    let mut prepared = new_pipelines(Features::new([DeviceFeature::RobustBufferAccess]))?;
    let prepare_error = prepared.prepare(stage_one_keys);
    assert!(matches!(
        prepare_error,
        Err(DrawError::UnregisteredProgram { program }) if program == first_id
    ));
    assert_eq!(built(&prepared), HashSet::from([rects_key]));
    assert_eq!(prepared.pipelines_built(), 1);
    Ok(())
}

#[test]
fn stage_three_failure_matches_error_order_and_keeps_built_pipelines_and_worker_cache()
-> Result<(), DeviceTestFailure> {
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects = MenuGroup::Rects.group();
    let copy_key = PipelineKey::Copy(TargetFormat::Rgba16F);
    let bad_draw_key =
        PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba16F);
    let decode_key = PipelineKey::Decode;
    let bad_blur_key = PipelineKey::Blur(BlurStep::Convolve2d, TargetFormat::Rgba16F);

    let build_resolved =
        |pipelines: &mut Pipelines| -> Result<Vec<ResolvedPipeline>, DeviceTestFailure> {
            let valid_copy = pipelines.resolve(copy_key)?;
            let mut bad_draw = pipelines.resolve(bad_draw_key)?;
            bad_draw.layout = Arc::clone(&pipelines.shapes().layouts.copy);
            let valid_decode = pipelines.resolve(decode_key)?;
            let mut bad_blur = pipelines.resolve(bad_blur_key)?;
            bad_blur.layout = Arc::clone(&pipelines.shapes().layouts.levels);
            Ok(vec![valid_copy, bad_draw, valid_decode, bad_blur])
        };

    let one_worker = NonZeroUsize::MIN;
    let two_workers = NonZeroUsize::MIN.saturating_add(1);
    let device = open_test_device_with(Features::new([DeviceFeature::RobustBufferAccess]))?;

    let mut seq = Pipelines::new(PipelineCache::new(&device, None)?, &ProgramLayer::default())?;
    let seq_refs_before = Arc::strong_count(seq.device());
    let seq_resolved = build_resolved(&mut seq)?;
    let seq_error = seq
        .prepare_resolved(&seq_resolved, one_worker)
        .err()
        .ok_or(DeviceTestFailure::Missing("sequential stage three error"))?;
    assert_eq!(built(&seq), HashSet::from([copy_key]));
    assert_eq!(seq.pipelines_built(), 1);
    assert_eq!(Arc::strong_count(seq.device()), seq_refs_before);

    let mut par = Pipelines::new(PipelineCache::new(&device, None)?, &ProgramLayer::default())?;
    let par_refs_before = Arc::strong_count(par.device());
    let par_resolved = build_resolved(&mut par)?;
    let par_error = par
        .prepare_resolved(&par_resolved, two_workers)
        .err()
        .ok_or(DeviceTestFailure::Missing("parallel stage three error"))?;
    assert_eq!(message_chain(&seq_error), message_chain(&par_error));
    assert_eq!(built(&par), HashSet::from([copy_key, decode_key]));
    assert_eq!(par.pipelines_built(), 2);
    assert_eq!(Arc::strong_count(par.device()), par_refs_before);
    assert!(par.cache_bytes()?.len() > seq.cache_bytes()?.len());
    Ok(())
}

mod convolve_2d;
mod registered_programs;
