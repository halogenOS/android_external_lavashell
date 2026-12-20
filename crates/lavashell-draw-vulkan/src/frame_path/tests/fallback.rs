// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_device::open_test_device;
use lavashell_draw_gpu::GeometryRun;
use lavashell_draw_shaders::{BlendRoute, Brushing};
use lavashell_test_vulkan::record_pipeline_cache_bytes;

const SHAPE_ROUTE: BlendRoute = BlendRoute::SingleSource(BlendMode::SrcOver);

const fn draw_key(
    brushing: Brushing,
    route: BlendRoute,
    group: ShaderGroup,
    format: TargetFormat,
) -> PipelineKey {
    PipelineKey::Draw(brushing, route, group, format)
}

const fn shape_key(group: ShaderGroup, format: TargetFormat) -> PipelineKey {
    draw_key(Brushing::Shape, SHAPE_ROUTE, group, format)
}

fn step_with(brushing: Brushing, route: BlendRoute, group: ShaderGroup) -> Step {
    Step::Geometry {
        target: 0,
        start: None,
        runs: vec![GeometryRun::Draw(DrawRun {
            shading: Shading::Built(brushing, group),
            mode: BlendMode::SrcOver,
            route,
            instances: 0..1,
            reads: None,
            scissor: PixelRange {
                columns: 0..1,
                rows: 0..1,
            },
            mask: None,
            image: None,
        })],
    }
}

fn resolve_run(
    (brushing, route, format): (Brushing, BlendRoute, TargetFormat),
    requested: MenuGroup,
    pipelines: &Pipelines,
) -> Result<(Shading, Vec<PipelineKey>), DeviceTestFailure> {
    let mut steps = [step_with(brushing, route, requested.group())];
    let missing = fall_back_unbuilt_specialized(&mut steps, format, pipelines);
    let shading = (steps[0].runs().into_iter())
        .next()
        .ok_or(DeviceTestFailure::Missing("resolved draw run"))?
        .shading;
    Ok((shading, missing))
}

fn assert_falls_back(
    pipelines: &Pipelines,
    run: (Brushing, BlendRoute, TargetFormat),
    requested: MenuGroup,
    expected_fallback: MenuGroup,
) -> Result<(), DeviceTestFailure> {
    let (brushing, route, format) = run;
    let (shading, missing) = resolve_run(run, requested, pipelines)?;
    assert_eq!(shading, Shading::Built(brushing, expected_fallback.group()));
    assert_eq!(
        missing,
        vec![draw_key(brushing, route, requested.group(), format)]
    );
    Ok(())
}

fn assert_keeps_specialized(
    pipelines: &Pipelines,
    run: (Brushing, BlendRoute, TargetFormat),
    requested: MenuGroup,
) -> Result<(), DeviceTestFailure> {
    let (shading, missing) = resolve_run(run, requested, pipelines)?;
    assert_eq!(shading, Shading::Built(run.0, requested.group()));
    assert_eq!(missing, Vec::<PipelineKey>::new());
    Ok(())
}

#[test]
fn unbuilt_specialized_run_uses_smallest_built_superset_or_keeps_specialized()
-> Result<(), DeviceTestFailure> {
    let mut device = open_test_device()?;
    let mut pipelines = Pipelines::new(device.seed_pipeline_cache()?, &ProgramLayer::default())?;
    let f16 = TargetFormat::Rgba16F;
    let shape_f16 = (Brushing::Shape, SHAPE_ROUTE, f16);

    assert_keeps_specialized(&pipelines, shape_f16, MenuGroup::RectGradients)?;

    pipelines.prepare([
        shape_key(ShaderGroup::full(), f16),
        shape_key(MenuGroup::Shadows.group(), f16),
    ])?;
    assert_falls_back(
        &pipelines,
        shape_f16,
        MenuGroup::RectGradients,
        MenuGroup::Full,
    )?;
    assert_falls_back(
        &pipelines,
        shape_f16,
        MenuGroup::PureShadows,
        MenuGroup::Shadows,
    )?;

    pipelines.prepare([shape_key(MenuGroup::ClippedGradients.group(), f16)])?;
    assert_falls_back(
        &pipelines,
        shape_f16,
        MenuGroup::RectGradients,
        MenuGroup::ClippedGradients,
    )?;

    pipelines.prepare([
        shape_key(MenuGroup::Gradients.group(), f16),
        shape_key(MenuGroup::Curves.group(), f16),
    ])?;
    assert_falls_back(
        &pipelines,
        shape_f16,
        MenuGroup::RectGradients,
        MenuGroup::Gradients,
    )?;
    assert_falls_back(
        &pipelines,
        shape_f16,
        MenuGroup::AxisRounded,
        MenuGroup::Curves,
    )?;

    let (shading, missing) = resolve_run(shape_f16, MenuGroup::Curves, &pipelines)?;
    assert_eq!(
        shading,
        Shading::Built(Brushing::Shape, MenuGroup::Curves.group())
    );
    assert_eq!(missing, Vec::<PipelineKey>::new());

    assert_keeps_specialized(
        &pipelines,
        (Brushing::Shape, SHAPE_ROUTE, TargetFormat::Rgba8Srgb),
        MenuGroup::RectGradients,
    )?;
    assert_keeps_specialized(
        &pipelines,
        (Brushing::Glyph, SHAPE_ROUTE, f16),
        MenuGroup::AxisRounded,
    )?;
    assert_keeps_specialized(
        &pipelines,
        (Brushing::Shape, BlendRoute::Overwrite, f16),
        MenuGroup::AxisRounded,
    )?;
    record_pipeline_cache_bytes(pipelines.cache_bytes()?);

    Ok(())
}

#[test]
fn duplicate_unbuilt_specialized_runs_deduplicate_compile_requests() -> Result<(), DeviceTestFailure>
{
    let mut device = open_test_device()?;
    let mut pipelines = Pipelines::new(device.seed_pipeline_cache()?, &ProgramLayer::default())?;
    let f16 = TargetFormat::Rgba16F;
    pipelines.prepare([shape_key(ShaderGroup::full(), f16)])?;
    let mut steps = [
        step_with(
            Brushing::Shape,
            SHAPE_ROUTE,
            MenuGroup::RectGradients.group(),
        ),
        step_with(
            Brushing::Shape,
            SHAPE_ROUTE,
            MenuGroup::RectGradients.group(),
        ),
        step_with(Brushing::Shape, SHAPE_ROUTE, MenuGroup::AxisRounded.group()),
        step_with(
            Brushing::Shape,
            SHAPE_ROUTE,
            MenuGroup::RectGradients.group(),
        ),
    ];
    let missing = fall_back_unbuilt_specialized(&mut steps, f16, &pipelines);
    assert_eq!(
        missing,
        vec![
            shape_key(MenuGroup::RectGradients.group(), f16),
            shape_key(MenuGroup::AxisRounded.group(), f16),
        ]
    );
    for step in &steps {
        for run in step.runs() {
            assert_eq!(
                run.shading,
                Shading::Built(Brushing::Shape, ShaderGroup::full())
            );
        }
    }
    Ok(())
}
