// SPDX-License-Identifier: GPL-3.0-only
use super::render_pass::{Fixture, fixture, fragment_only, mask_range};
use super::*;
use crate::pipeline::require_descriptor_limits;
use crate::pipeline_cache::written_for;
use lavashell_enum_values::FlagSet;
use std::num::NonZeroU32;
use std::sync::Barrier;

const DUAL_SOURCE_SHADER: &str = "
enable dual_source_blending;

struct Output {
    @location(0) @blend_src(0) color: vec4<f32>,
    @location(0) @blend_src(1) coverage: vec4<f32>,
}

@fragment
fn dual() -> Output {
    return Output(vec4<f32>(1.0), vec4<f32>(1.0));
}

@fragment
fn dual_again() -> Output {
    return Output(vec4<f32>(0.5), vec4<f32>(1.0));
}
";

fn image_load_shader(coordinates: &str) -> String {
    format!(
        "
@group(0) @binding(0) var loaded: texture_2d<f32>;

fn load_at(position: vec4<f32>) -> vec4<f32> {{
    return textureLoad(loaded, {coordinates}(floor(position.xy)), 0);
}}

@fragment
fn fs_load(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {{
    return load_at(position);
}}
"
    )
}

fn compile_image_load(coordinates: &str) -> Result<ValidatedShaderWords, TestError> {
    let module = naga::front::wgsl::parse_str(&image_load_shader(coordinates))
        .map_err(TestError::ParseShader)?;
    Ok(ValidatedShaderWords::compile(
        &module,
        ShaderStage::Fragment,
        "fs_load",
    )?)
}

fn masked_layout(fixture: &Fixture) -> Result<Arc<PipelineLayout>, TestError> {
    let set_layouts = vec![fixture.storage_layout()?];
    Ok(PipelineLayout::new(
        &fixture.device,
        set_layouts,
        vec![mask_range()?],
    )?)
}

fn create(
    fixture: &Fixture,
    layout: &Arc<PipelineLayout>,
    vertex: &ShaderModule,
    fragment: &ShaderModule,
    blend: Option<Blend>,
) -> Result<Arc<GraphicsPipeline>, Error> {
    let spec = GraphicsPipelineSpec {
        cache: fixture.cache.cache_ref(),
        vertex,
        fragment,
        blend,
    };
    GraphicsPipeline::new(&fixture.pass, layout, spec)
}

fn refused_with(
    fixture: &Fixture,
    layout: &Arc<PipelineLayout>,
    vertex: &str,
    fragment: &str,
) -> Result<Error, TestError> {
    let vertex = fixture.shader(ShaderStage::Vertex, vertex)?;
    let fragment = fixture.shader(ShaderStage::Fragment, fragment)?;
    let created = create(fixture, layout, &vertex, &fragment, None);
    created.err().ok_or(TestError::Accepted)
}

fn one(stage: ShaderStage, count: u32) -> Result<PushConstantRange, TestError> {
    let size = NonZeroU32::try_from(16).map_err(TestError::PushConstantSize)?;
    Ok(PushConstantRange {
        stages: ShaderStages::new([stage]),
        offset: count * 16,
        size,
    })
}

#[test]
fn a_shader_fails_to_compile_without_an_entry_point_of_that_name_and_stage() -> Result<(), TestError>
{
    let fixture = fixture()?;
    let compiled = fixture.shader(ShaderStage::Vertex, "masked");
    assert!(matches!(
        compiled,
        Err(TestError::Shader(ShaderError::EntryPoint {
            stage: ShaderStage::Vertex,
            name,
        })) if name == "masked"
    ));
    Ok(())
}

#[test]
fn a_shader_that_loads_an_image_at_unsigned_vector_coordinates_fails_to_compile() {
    let compiled = compile_image_load("vec2<u32>");
    assert!(matches!(
        compiled,
        Err(TestError::Shader(ShaderError::UnsignedImageLoadCoordinates {
            function: Some(name),
        })) if name == "load_at"
    ));
}

#[test]
fn a_shader_that_loads_an_image_at_signed_vector_coordinates_compiles_into_words_spirv_val_accepts()
-> Result<(), TestError> {
    Ok(validate_with_spirv_val(&compile_image_load("vec2<i32>")?)?)
}

#[test]
fn a_shader_fails_to_compile_with_a_uniform_buffer() -> Result<(), TestError> {
    let compiled = fixture()?.shader(ShaderStage::Fragment, "uniform_tint");
    assert!(matches!(
        compiled,
        Err(TestError::Shader(ShaderError::Resource {
            set: 1,
            binding: 0
        }))
    ));
    Ok(())
}

#[test]
fn a_shader_module_fails_for_dual_source_output_on_a_device_without_the_feature()
-> Result<(), TestError> {
    let module =
        naga::front::wgsl::parse_str(DUAL_SOURCE_SHADER).map_err(TestError::ParseShader)?;
    let words = ValidatedShaderWords::compile(&module, ShaderStage::Fragment, "dual")?;
    let device = device()?;
    let created = ShaderModule::new(&device, &words);
    assert!(matches!(
        created,
        Err(Error::FeatureNotEnabled(DeviceFeature::DualSourceBlending))
    ));
    Ok(())
}

#[test]
fn a_shader_compiles_from_a_program_with_two_entry_points_of_dual_source_output()
-> Result<(), TestError> {
    let module =
        naga::front::wgsl::parse_str(DUAL_SOURCE_SHADER).map_err(TestError::ParseShader)?;
    for entry_point in ["dual", "dual_again"] {
        let _validated_words_are_the_result =
            ValidatedShaderWords::compile(&module, ShaderStage::Fragment, entry_point)?;
    }
    Ok(())
}

#[test]
fn a_pipeline_fails_with_a_fragment_shader_in_the_place_of_the_vertex_shader()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let fragment = fixture.shader(ShaderStage::Fragment, "masked")?;
    let created = create(
        &fixture,
        &masked_layout(&fixture)?,
        &fragment,
        &fragment,
        None,
    );
    assert!(matches!(
        created,
        Err(Error::Pipeline(PipelineError::Stage {
            expected: ShaderStage::Vertex,
            actual: ShaderStage::Fragment,
        }))
    ));
    Ok(())
}

#[test]
fn a_pipeline_fails_for_a_binding_that_the_layout_lacks() -> Result<(), TestError> {
    let fixture = fixture()?;
    let layout = PipelineLayout::new(&fixture.device, Vec::new(), vec![mask_range()?])?;
    let refused = refused_with(&fixture, &layout, "top_half", "masked")?;
    assert!(matches!(
        refused,
        Error::Pipeline(PipelineError::Binding {
            stage: ShaderStage::Fragment,
            set: 0,
            binding: 0,
            kind: DescriptorKind::StorageBuffer,
        })
    ));
    Ok(())
}

#[test]
fn a_pipeline_fails_for_a_binding_that_the_layout_declares_for_another_stage()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let binding = DescriptorBinding {
        binding: 0,
        kind: DescriptorKind::StorageBuffer,
        stages: ShaderStages::new([ShaderStage::Vertex]),
    };
    let set_layout = DescriptorSetLayout::new(&fixture.device, &[binding])?;
    let layout = PipelineLayout::new(&fixture.device, vec![set_layout], vec![mask_range()?])?;
    let refused = refused_with(&fixture, &layout, "top_half", "masked")?;
    assert!(matches!(
        refused,
        Error::Pipeline(PipelineError::Binding {
            stage: ShaderStage::Fragment,
            ..
        })
    ));
    Ok(())
}

#[test]
fn a_pipeline_fails_for_push_constants_outside_every_range_of_the_stage() -> Result<(), TestError> {
    let fixture = fixture()?;
    let layout = PipelineLayout::new(&fixture.device, vec![fixture.storage_layout()?], Vec::new())?;
    let refused = refused_with(&fixture, &layout, "top_half", "masked")?;
    assert!(matches!(
        refused,
        Error::Pipeline(PipelineError::PushConstants {
            stage: ShaderStage::Fragment,
            size: 16,
        })
    ));
    Ok(())
}

#[test]
fn a_pipeline_fails_for_a_vertex_shader_that_reads_input_locations() -> Result<(), TestError> {
    let fixture = fixture()?;
    let refused = refused_with(&fixture, &masked_layout(&fixture)?, "with_input", "masked")?;
    assert!(matches!(
        refused,
        Error::Pipeline(PipelineError::VertexInput(0))
    ));
    Ok(())
}

#[test]
fn a_pipeline_fails_for_a_fragment_input_that_the_vertex_shader_does_not_write()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let layout = PipelineLayout::new(&fixture.device, Vec::new(), Vec::new())?;
    let refused = refused_with(&fixture, &layout, "top_half", "with_varying")?;
    assert!(matches!(
        refused,
        Error::Pipeline(PipelineError::FragmentInput(1))
    ));
    Ok(())
}

#[test]
fn a_pipeline_fails_to_blend_a_second_source_on_a_device_without_the_feature()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let vertex = fixture.shader(ShaderStage::Vertex, "top_half")?;
    let fragment = fixture.shader(ShaderStage::Fragment, "masked")?;
    let equation = BlendEquation {
        source: BlendFactor::One,
        destination: BlendFactor::SecondSourceColor,
        op: BlendOp::Add,
    };
    let blend = Blend {
        color: equation,
        alpha: equation,
    };
    let created = create(
        &fixture,
        &masked_layout(&fixture)?,
        &vertex,
        &fragment,
        Some(blend),
    );
    assert!(matches!(
        created,
        Err(Error::FeatureNotEnabled(DeviceFeature::DualSourceBlending))
    ));
    Ok(())
}

#[test]
fn a_pipeline_layout_fails_for_a_push_constant_range_off_the_4_byte_alignment()
-> Result<(), TestError> {
    let device = device()?;
    let range = PushConstantRange {
        offset: 2,
        ..mask_range()?
    };
    let created = PipelineLayout::new(&device, Vec::new(), vec![range]);
    assert!(matches!(
        created,
        Err(Error::Pipeline(PipelineError::PushConstantRange {
            offset: 2,
            ..
        }))
    ));
    Ok(())
}

#[test]
fn a_pipeline_layout_fails_for_two_push_constant_ranges_of_one_stage() -> Result<(), TestError> {
    let device = device()?;
    let ranges = vec![
        one(ShaderStage::Fragment, 0)?,
        one(ShaderStage::Fragment, 1)?,
    ];
    let created = PipelineLayout::new(&device, Vec::new(), ranges);
    assert!(matches!(
        created,
        Err(Error::Pipeline(PipelineError::SharedPushConstantStage(
            ShaderStage::Fragment
        )))
    ));
    Ok(())
}

#[test]
fn a_pipeline_layout_fails_for_push_constant_ranges_of_two_stages_that_share_bytes()
-> Result<(), TestError> {
    let device = device()?;
    let vertex = PushConstantRange {
        offset: 8,
        ..one(ShaderStage::Vertex, 0)?
    };
    let ranges = vec![one(ShaderStage::Fragment, 0)?, vertex];
    let created = PipelineLayout::new(&device, Vec::new(), ranges);
    assert!(matches!(
        created,
        Err(Error::Pipeline(PipelineError::SharedPushConstantBytes {
            first: 0,
            second: 8
        }))
    ));
    Ok(())
}

#[test]
fn a_pipeline_layout_keeps_push_constant_ranges_of_two_stages_where_one_ends_at_the_other()
-> Result<(), TestError> {
    let device = device()?;
    let ranges = vec![one(ShaderStage::Fragment, 0)?, one(ShaderStage::Vertex, 1)?];
    let created = PipelineLayout::new(&device, Vec::new(), ranges.clone())?;
    assert_eq!(created.push_constants(), ranges);
    Ok(())
}

#[test]
fn a_pipeline_layout_fails_for_more_set_layouts_than_the_device_binds() -> Result<(), TestError> {
    let fixture = fixture()?;
    let maximum = fixture
        .device
        .physical_device()
        .properties()
        .limits
        .max_bound_descriptor_sets;
    let empty = DescriptorSetLayout::new(&fixture.device, &[])?;
    let layouts = (0..=maximum).map(|_| empty.clone()).collect::<Vec<_>>();
    let count = layouts.len();
    let created = PipelineLayout::new(&fixture.device, layouts, Vec::new());
    assert!(matches!(
        created,
        Err(Error::Pipeline(PipelineError::SetCount { count: refused, maximum: limit }))
            if refused == count && limit == maximum
    ));
    Ok(())
}

#[test]
fn a_pipeline_layout_fails_for_more_descriptors_of_a_kind_than_a_layout_allows() {
    let bindings = [(DescriptorKind::Sampler, fragment_only())];
    let limits = vk::PhysicalDeviceLimits::default();
    assert!(matches!(
        require_descriptor_limits(&bindings, &limits),
        Err(PipelineError::LayoutDescriptors {
            kind: DescriptorKind::Sampler,
            count: 1,
            maximum: 0,
        })
    ));
}

#[test]
fn a_pipeline_layout_fails_for_more_descriptors_of_a_kind_than_a_stage_allows() {
    let bindings = [(DescriptorKind::Sampler, fragment_only())];
    let limits = vk::PhysicalDeviceLimits {
        max_descriptor_set_samplers: 1,
        ..vk::PhysicalDeviceLimits::default()
    };
    assert!(matches!(
        require_descriptor_limits(&bindings, &limits),
        Err(PipelineError::StageDescriptors {
            stage: ShaderStage::Fragment,
            kind: DescriptorKind::Sampler,
            count: 1,
            maximum: 0,
        })
    ));
}

#[test]
fn a_pipeline_cache_reads_back_bytes_that_a_new_cache_of_the_device_starts_from()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let built = fixture.masked_into(fixture.cache.cache_ref())?;
    assert!(Arc::ptr_eq(built.render_pass(), &fixture.pass));
    let bytes = fixture.cache.bytes()?;
    let properties = fixture.device.physical_device().properties();
    assert!(written_for(&bytes, &properties));
    let restored = PipelineCache::new(&fixture.device, Some(&bytes))?;
    assert!(written_for(&restored.bytes()?, &properties));
    Ok(())
}

#[test]
fn a_worker_pipeline_cache_merges_into_the_owned_cache() -> Result<(), TestError> {
    let mut fixture = fixture()?;
    let empty_bytes = fixture.cache.bytes()?;
    let worker = fixture.cache.worker_copy()?;
    let first = fixture.masked_into(worker.cache_ref())?;
    assert_ne!(first.handle(), vk::Pipeline::null());
    fixture.cache.merge_from(&worker)?;
    let properties = fixture.device.physical_device().properties();
    let merged_bytes = fixture.cache.bytes()?;
    assert!(written_for(&merged_bytes, &properties));
    assert_ne!(merged_bytes, empty_bytes);
    assert!(merged_bytes.len() > empty_bytes.len());
    let restored = PipelineCache::new(&fixture.device, Some(&merged_bytes))?;
    let rebuilt = fixture.masked_into(restored.cache_ref())?;
    assert!(Arc::ptr_eq(rebuilt.render_pass(), &fixture.pass));
    let other_device = isolated_device()?;
    let other_cache = PipelineCache::new(&other_device, None)?;
    let foreign_worker = other_cache.worker_copy()?;
    assert!(matches!(
        fixture.cache.merge_from(&foreign_worker),
        Err(Error::ForeignObject)
    ));
    Ok(())
}

#[test]
fn scoped_workers_build_distinct_pipelines_concurrently_into_one_shared_pipeline_cache()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let empty_bytes = fixture.cache.bytes()?;
    let vertex = fixture.shader(ShaderStage::Vertex, "top_half")?;
    let masked_layout = masked_layout(&fixture)?;
    let masked_fragment = fixture.shader(ShaderStage::Fragment, "masked")?;
    let last_color_layout = PipelineLayout::new(
        &fixture.device,
        vec![fixture.set_layout(&[(3, DescriptorKind::StorageBuffer)])?],
        Vec::new(),
    )?;
    let last_color_fragment = fixture.shader(ShaderStage::Fragment, "last_color")?;
    let sampled_layout = PipelineLayout::new(
        &fixture.device,
        vec![fixture.set_layout(&[
            (1, DescriptorKind::SampledImage),
            (2, DescriptorKind::Sampler),
        ])?],
        Vec::new(),
    )?;
    let sampled_fragment = fixture.shader(ShaderStage::Fragment, "sampled")?;

    let jobs = [
        (&masked_layout, &masked_fragment),
        (&last_color_layout, &last_color_fragment),
        (&sampled_layout, &sampled_fragment),
    ];
    let barrier = Barrier::new(jobs.len());
    let cache = &fixture.cache;
    let pass = &fixture.pass;
    let vertex = &vertex;
    let built = std::thread::scope(|scope| {
        let handles = jobs
            .into_iter()
            .map(|(layout, fragment)| {
                scope.spawn(|| {
                    let leader = barrier.wait().is_leader();
                    let spec = GraphicsPipelineSpec {
                        cache: cache.cache_ref(),
                        vertex,
                        fragment,
                        blend: None,
                    };
                    GraphicsPipeline::new(pass, layout, spec).map(|pipeline| (leader, pipeline))
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
            })
            .collect::<Result<Vec<_>, Error>>()
    })?;

    assert_eq!(built.len(), 3);
    assert_eq!(built.iter().filter(|(leader, _)| *leader).count(), 1);
    for (_, pipeline) in &built {
        assert_ne!(pipeline.handle(), vk::Pipeline::null());
        assert!(Arc::ptr_eq(pipeline.render_pass(), &fixture.pass));
    }

    let properties = fixture.device.physical_device().properties();
    let cached_bytes = fixture.cache.bytes()?;
    assert!(written_for(&cached_bytes, &properties));
    assert_ne!(cached_bytes, empty_bytes);
    assert!(cached_bytes.len() > empty_bytes.len());
    let restored = PipelineCache::new(&fixture.device, Some(&cached_bytes))?;
    assert!(written_for(&restored.bytes()?, &properties));
    Ok(())
}

#[test]
fn pipeline_cache_bytes_of_another_device_or_cut_short_do_not_count_as_written_for_this_one()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let bytes = fixture.cache.bytes()?;
    let properties = fixture.device.physical_device().properties();
    let mut other_device = bytes.clone();
    if let Some(uuid_byte) = other_device.get_mut(16) {
        *uuid_byte = !*uuid_byte;
    }
    assert!(!written_for(&other_device, &properties));
    assert!(!written_for(&bytes[..20], &properties));
    let _starts_empty = PipelineCache::new(&fixture.device, Some(&other_device))?;
    Ok(())
}

#[test]
fn an_offered_cache_keeps_its_initial_bytes_for_each_device_opened_from_it() -> Result<(), TestError>
{
    let lost = isolated_device()?;
    let initial = PipelineCache::new(&lost, None)?.bytes()?;
    let mut offered = OfferedPipelineCache::default();
    offered.offer(initial.clone());
    assert_eq!(offered.initial(), Some(initial.as_slice()));
    let replacement = isolated_device()?;
    let restored = PipelineCache::new(&replacement, offered.initial())?;
    assert!(Arc::ptr_eq(restored.device(), &replacement));
    let properties = replacement.physical_device().properties();
    assert!(written_for(&restored.bytes()?, &properties));
    Ok(())
}
