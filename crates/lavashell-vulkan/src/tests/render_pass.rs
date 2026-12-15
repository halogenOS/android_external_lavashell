// SPDX-License-Identifier: GPL-3.0-only
use super::buffer::host_buffer;
use super::copy::{GREEN, RED, clear_value, image, read_back, unorm};
use super::*;
use crate::commands::unordered_writes::leave_write_unordered;
use lavashell_enum_values::FlagSet;
use std::num::NonZeroU32;

const SHADER: &str = "
struct Color { value: vec4<f32> }
struct Constants { mask: vec4<f32> }
@group(0) @binding(0) var<storage, read> color: Color;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var linear: sampler;
@group(0) @binding(3) var<storage, read> colors: array<vec4<f32>>;
@group(1) @binding(0) var<uniform> tint: vec4<f32>;
var<push_constant> constants: Constants;

@vertex
fn top_half(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 0.0),
        vec2(1.0, -1.0), vec2(1.0, 0.0), vec2(-1.0, 0.0),
    );
    return vec4<f32>(corners[index], 0.0, 1.0);
}

@vertex fn with_input(@location(0) position: vec4<f32>) -> @builtin(position) vec4<f32> { return position; }
@fragment fn masked() -> @location(0) vec4<f32> { return color.value * constants.mask; }
@fragment fn last_color() -> @location(0) vec4<f32> { return colors[arrayLength(&colors) - 1u]; }
@fragment fn color_at_pushed_index() -> @location(0) vec4<f32> { return colors[u32(constants.mask.x)]; }
@fragment fn sampled() -> @location(0) vec4<f32> { return textureSample(picture, linear, vec2(0.5, 0.5)); }
@fragment fn with_varying(@location(1) shade: vec4<f32>) -> @location(0) vec4<f32> { return shade; }
@fragment fn uniform_tint() -> @location(0) vec4<f32> { return tint; }
";

pub(super) const BLUE: [u8; 4] = [0, 0, 255, 255];
const FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

pub(super) struct Fixture {
    pub(super) image: Arc<Image>,
    pub(super) pass: Arc<RenderPass>,
    pub(super) cache: PipelineCache,
    pub(super) framebuffer: Arc<Framebuffer>,
    module: naga::Module,
    pub(super) device: ValidatedDevice,
}

pub(super) fn fixture() -> Result<Fixture, TestError> {
    let device = device()?;
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::TRANSFER_SRC
        | vk::ImageUsageFlags::TRANSFER_DST
        | vk::ImageUsageFlags::SAMPLED;
    let image = image(&device, FORMAT, usage)?;
    let pass = render_pass(&device, ColorFormat::R8G8B8A8Unorm)?;
    let framebuffer = Framebuffer::new(&pass, &ImageView::new(&image)?)?;
    let module = naga::front::wgsl::parse_str(SHADER).map_err(TestError::ParseShader)?;
    Ok(Fixture {
        cache: PipelineCache::new(&device, None)?,
        device,
        image,
        pass,
        framebuffer,
        module,
    })
}

pub(super) fn render_pass(
    device: &Arc<Device>,
    format: ColorFormat,
) -> Result<Arc<RenderPass>, Error> {
    let attachment = ColorAttachment {
        format,
        load: AttachmentLoad::Clear,
        final_layout: AttachmentLayout::ColorAttachment,
    };
    RenderPass::new(device, attachment)
}

pub(super) fn fragment_only() -> ShaderStages {
    ShaderStages::new([ShaderStage::Fragment])
}

pub(super) fn mask_range() -> Result<PushConstantRange, TestError> {
    let size = NonZeroU32::try_from(16).map_err(TestError::PushConstantSize)?;
    Ok(PushConstantRange {
        stages: fragment_only(),
        offset: 0,
        size,
    })
}

pub(super) fn bytes_of(values: [f32; 4]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect()
}

impl Fixture {
    pub(super) fn shader(
        &self,
        stage: ShaderStage,
        entry_point: &str,
    ) -> Result<ShaderModule, TestError> {
        let words = ValidatedShaderWords::compile(&self.module, stage, entry_point)?;
        Ok(ShaderModule::new(&self.device, &words)?)
    }

    pub(super) fn set_layout(
        &self,
        bindings: &[(u32, DescriptorKind)],
    ) -> Result<Arc<DescriptorSetLayout>, TestError> {
        let bindings = (bindings.iter())
            .map(|&(binding, kind)| DescriptorBinding {
                binding,
                kind,
                stages: fragment_only(),
            })
            .collect::<Vec<_>>();
        Ok(DescriptorSetLayout::new(&self.device, &bindings)?)
    }

    pub(super) fn pipeline(
        &self,
        pass: &Arc<RenderPass>,
        set_layouts: Vec<Arc<DescriptorSetLayout>>,
        push_constants: Vec<PushConstantRange>,
        fragment: &str,
    ) -> Result<Arc<GraphicsPipeline>, TestError> {
        self.pipeline_into(
            self.cache.cache_ref(),
            pass,
            set_layouts,
            push_constants,
            fragment,
        )
    }

    pub(super) fn pipeline_into(
        &self,
        cache: PipelineCacheRef<'_>,
        pass: &Arc<RenderPass>,
        set_layouts: Vec<Arc<DescriptorSetLayout>>,
        push_constants: Vec<PushConstantRange>,
        fragment: &str,
    ) -> Result<Arc<GraphicsPipeline>, TestError> {
        let layout = PipelineLayout::new(&self.device, set_layouts, push_constants)?;
        let vertex = self.shader(ShaderStage::Vertex, "top_half")?;
        let fragment = self.shader(ShaderStage::Fragment, fragment)?;
        let spec = GraphicsPipelineSpec {
            cache,
            vertex: &vertex,
            fragment: &fragment,
            blend: None,
        };
        Ok(GraphicsPipeline::new(pass, &layout, spec)?)
    }

    pub(super) fn storage_layout(&self) -> Result<Arc<DescriptorSetLayout>, TestError> {
        self.set_layout(&[(0, DescriptorKind::StorageBuffer)])
    }

    pub(super) fn masked(
        &self,
    ) -> Result<(Arc<GraphicsPipeline>, Arc<DescriptorSetLayout>), TestError> {
        let layout = self.storage_layout()?;
        Ok((self.masked_with(&layout)?, layout))
    }

    pub(super) fn masked_into(
        &self,
        cache: PipelineCacheRef<'_>,
    ) -> Result<Arc<GraphicsPipeline>, TestError> {
        let layout = self.storage_layout()?;
        self.pipeline_into(
            cache,
            &self.pass,
            vec![layout],
            vec![mask_range()?],
            "masked",
        )
    }

    fn masked_pipeline(&self) -> Result<Arc<GraphicsPipeline>, TestError> {
        self.masked_with(&self.storage_layout()?)
    }

    fn masked_with(
        &self,
        layout: &Arc<DescriptorSetLayout>,
    ) -> Result<Arc<GraphicsPipeline>, TestError> {
        self.pipeline(
            &self.pass,
            vec![layout.clone()],
            vec![mask_range()?],
            "masked",
        )
    }

    pub(super) fn yellow_set(
        &mut self,
        layout: &Arc<DescriptorSetLayout>,
    ) -> Result<Arc<DescriptorSet>, TestError> {
        self.color_set(layout, [1.0, 1.0, 0.0, 1.0])
    }

    fn color_set(
        &mut self,
        layout: &Arc<DescriptorSetLayout>,
        color: [f32; 4],
    ) -> Result<Arc<DescriptorSet>, TestError> {
        let uses = BufferUses::new([BufferUse::Storage]);
        let stored = host_buffer(&self.device, 16, uses, BufferMemoryKind::HostUpload)?;
        stored.write(&mut self.device.queue, 0, &bytes_of(color))?;
        let mut set = DescriptorPool::new(layout, NonZeroU32::MIN)?.allocate()?;
        set.write_storage_buffer(0, &stored)?;
        Ok(Arc::new(set))
    }

    fn sampling(&self) -> Result<(Arc<GraphicsPipeline>, Arc<DescriptorSetLayout>), TestError> {
        let layout = self.set_layout(&[
            (1, DescriptorKind::SampledImage),
            (2, DescriptorKind::Sampler),
        ])?;
        let pipeline = self.pipeline(&self.pass, vec![layout.clone()], Vec::new(), "sampled")?;
        Ok((pipeline, layout))
    }

    fn sampled_set(
        &self,
        layout: &Arc<DescriptorSetLayout>,
        picture: &Arc<Image>,
        sampled: SampledLayout,
    ) -> Result<Arc<DescriptorSet>, TestError> {
        let mut set = DescriptorPool::new(layout, NonZeroU32::MIN)?.allocate()?;
        set.write_sampled_image(1, &ImageView::new(picture)?, sampled)?;
        set.write_sampler(2, &Sampler::linear_clamp(&self.device)?)?;
        Ok(Arc::new(set))
    }

    fn picture(&self) -> Result<Arc<Image>, TestError> {
        image(
            &self.device,
            FORMAT,
            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
        )
    }

    fn record_discarded(&self) -> Result<Recording, TestError> {
        let mut recording = Commands::new(&self.device)?.record()?;
        recording.discard(&self.image, vk::ImageLayout::GENERAL)?;
        Ok(recording)
    }

    pub(super) fn refusal(
        &self,
        prepare: impl FnOnce(&mut Recording) -> Result<(), Error>,
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<Error, TestError> {
        let mut recording = self.record_discarded()?;
        prepare(&mut recording)?;
        (recording.record_cleared_render_pass(&self.framebuffer, unorm(GREEN), record))
            .err()
            .ok_or(TestError::Accepted)
    }

    fn read_back(&mut self, recording: Recording) -> Result<Vec<u8>, TestError> {
        read_back(&mut self.device.queue, recording, &self.image)
    }

    fn sampled_refusal(
        &self,
        picture: &Arc<Image>,
        sampled: SampledLayout,
        prepare: impl FnOnce(&mut Recording) -> Result<(), Error>,
    ) -> Result<Error, TestError> {
        let (pipeline, layout) = self.sampling()?;
        let set = self.sampled_set(&layout, picture, sampled)?;
        self.refusal(prepare, |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.bind_descriptor_sets(&[&set])
        })
    }
}

#[test]
fn a_pass_draws_the_top_half_inside_its_scissor_with_the_pushed_mask() -> Result<(), TestError> {
    let mut fixture = fixture()?;
    let (pipeline, layout) = fixture.masked()?;
    let set = fixture.yellow_set(&layout)?;
    let mut recording = fixture.record_discarded()?;
    let left_half = vk::Rect2D::default().extent(vk::Extent2D {
        width: 2,
        height: 4,
    });
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        drawing.set_scissor(left_half)?;
        drawing.bind_pipeline(&pipeline)?;
        drawing.bind_descriptor_sets(&[&set])?;
        let red_only = bytes_of([1.0, 0.0, 1.0, 1.0]);
        drawing.push_constants(ShaderStage::Fragment, &red_only)?;
        drawing.draw(6, 1, 0)
    })?;
    let top_row = [RED, RED, GREEN, GREEN].concat();
    let expected = [top_row.repeat(2), GREEN.repeat(8)].concat();
    assert_eq!(fixture.read_back(recording)?, expected);
    Ok(())
}

#[test]
fn a_pass_samples_an_image_that_a_clear_wrote_before_a_barrier() -> Result<(), TestError> {
    let mut fixture = fixture()?;
    let picture = fixture.picture()?;
    let (pipeline, layout) = fixture.sampling()?;
    let set = fixture.sampled_set(&layout, &picture, SampledLayout::ShaderReadOnly)?;
    let mut recording = fixture.record_discarded()?;
    recording.discard(&picture, vk::ImageLayout::GENERAL)?;
    recording.clear(&picture, clear_value(BLUE))?;
    let readable = ImageState::new(
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        QueueFamily::Device,
    );
    recording.transition(&picture, readable)?;
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        drawing.bind_pipeline(&pipeline)?;
        drawing.bind_descriptor_sets(&[&set])?;
        drawing.draw(6, 1, 0)
    })?;
    let expected = [BLUE.repeat(8), GREEN.repeat(8)].concat();
    assert_eq!(fixture.read_back(recording)?, expected);
    Ok(())
}

#[test]
fn a_pass_clears_a_rectangle_of_its_attachment_to_another_color() -> Result<(), TestError> {
    let mut fixture = fixture()?;
    let mut recording = fixture.record_discarded()?;
    let right_half = vk::Rect2D {
        offset: vk::Offset2D { x: 2, y: 0 },
        extent: vk::Extent2D {
            width: 2,
            height: 4,
        },
    };
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        drawing.clear_attachment(unorm(BLUE), right_half)
    })?;
    let row = [GREEN, GREEN, BLUE, BLUE].concat();
    assert_eq!(fixture.read_back(recording)?, row.repeat(4));
    Ok(())
}

#[test]
fn a_pass_refuses_to_clear_a_rectangle_outside_its_framebuffer() -> Result<(), TestError> {
    let reaching_out = vk::Rect2D {
        offset: vk::Offset2D { x: 3, y: 0 },
        extent: vk::Extent2D {
            width: 2,
            height: 4,
        },
    };
    let refused = fixture()?.refusal(
        |_| Ok(()),
        |drawing| drawing.clear_attachment(unorm(BLUE), reaching_out),
    )?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::ClearRect(rect)) if rect == reaching_out
    ));
    Ok(())
}

fn right_half() -> vk::Rect2D {
    vk::Rect2D {
        offset: vk::Offset2D { x: 2, y: 0 },
        extent: vk::Extent2D {
            width: 2,
            height: 4,
        },
    }
}

impl Fixture {
    fn loading_framebuffer(&self) -> Result<Arc<Framebuffer>, TestError> {
        let attachment = ColorAttachment {
            format: ColorFormat::R8G8B8A8Unorm,
            load: AttachmentLoad::Load,
            final_layout: AttachmentLayout::ColorAttachment,
        };
        let pass = RenderPass::new(&self.device, attachment)?;
        Ok(Framebuffer::new(&pass, &ImageView::new(&self.image)?)?)
    }

    fn green_before_a_pass(&self) -> Result<Recording, TestError> {
        let mut recording = Commands::new(&self.device)?.record()?;
        recording.discard(&self.image, vk::ImageLayout::GENERAL)?;
        recording.clear(&self.image, clear_value(GREEN))?;
        Ok(recording)
    }

    fn refusal_over(
        &self,
        area: vk::Rect2D,
        record: impl FnOnce(&mut RenderPassRecording<'_>) -> Result<(), Error>,
    ) -> Result<Error, TestError> {
        let framebuffer = self.loading_framebuffer()?;
        let mut recording = self.green_before_a_pass()?;
        let recorded = recording.record_render_pass_over(&framebuffer, area, record);
        recorded.err().ok_or(TestError::Accepted)
    }
}

#[test]
fn a_pass_over_a_rectangle_draws_inside_it_and_keeps_every_pixel_outside_it()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let framebuffer = fixture.loading_framebuffer()?;
    let (pipeline, layout) = fixture.masked()?;
    let set = fixture.yellow_set(&layout)?;
    let mut recording = fixture.green_before_a_pass()?;
    recording.record_render_pass_over(&framebuffer, right_half(), |drawing| {
        drawing.bind_pipeline(&pipeline)?;
        drawing.bind_descriptor_sets(&[&set])?;
        let red_only = bytes_of([1.0, 0.0, 1.0, 1.0]);
        drawing.push_constants(ShaderStage::Fragment, &red_only)?;
        drawing.draw(6, 1, 0)
    })?;
    let top_row = [GREEN, GREEN, RED, RED].concat();
    let expected = [top_row.repeat(2), GREEN.repeat(8)].concat();
    assert_eq!(fixture.read_back(recording)?, expected);
    Ok(())
}

#[test]
fn a_cleared_pass_over_a_rectangle_clears_inside_it_and_keeps_every_pixel_outside_it()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let mut recording = fixture.green_before_a_pass()?;
    recording.record_cleared_render_pass_over(
        &fixture.framebuffer,
        right_half(),
        unorm(BLUE),
        |_| Ok(()),
    )?;
    let row = [GREEN, GREEN, BLUE, BLUE].concat();
    assert_eq!(fixture.read_back(recording)?, row.repeat(4));
    Ok(())
}

#[test]
fn an_aligned_area_covers_the_area_and_stays_inside_the_framebuffer() -> Result<(), TestError> {
    let fixture = fixture()?;
    let framebuffer = fixture.loading_framebuffer()?;
    let corner = vk::Rect2D {
        offset: vk::Offset2D { x: 1, y: 3 },
        extent: vk::Extent2D {
            width: 2,
            height: 1,
        },
    };
    let aligned = framebuffer.aligned_area(corner)?;
    let [start_x, start_y] = [aligned.offset.x, aligned.offset.y];
    assert!(start_x <= 1 && start_y <= 3 && start_x >= 0 && start_y >= 0);
    let end = |start: i32, length: u32| i64::from(start) + i64::from(length);
    assert!(end(start_x, aligned.extent.width) >= 3 && end(start_x, aligned.extent.width) <= 4);
    assert_eq!(end(start_y, aligned.extent.height), 4);
    let outside = vk::Rect2D {
        offset: vk::Offset2D { x: 3, y: 0 },
        extent: vk::Extent2D {
            width: 2,
            height: 1,
        },
    };
    assert!(matches!(
        framebuffer.aligned_area(outside),
        Err(Error::Pass(PassError::RenderArea(refused))) if refused == outside
    ));
    Ok(())
}

#[test]
fn a_pass_does_not_start_over_an_empty_area_or_one_reaching_outside_its_framebuffer()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let empty = vk::Rect2D {
        offset: vk::Offset2D { x: 1, y: 1 },
        extent: vk::Extent2D {
            width: 0,
            height: 2,
        },
    };
    let reaching_out = vk::Rect2D {
        offset: vk::Offset2D { x: -1, y: 0 },
        extent: vk::Extent2D {
            width: 2,
            height: 4,
        },
    };
    for area in [empty, reaching_out] {
        let refused = fixture.refusal_over(area, |_| Ok(()))?;
        assert!(matches!(
            refused,
            Error::Pass(PassError::RenderArea(refused)) if refused == area
        ));
    }
    Ok(())
}

#[test]
fn a_pass_over_a_rectangle_refuses_a_scissor_or_a_clear_reaching_outside_it()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let whole = vk::Rect2D::default().extent(vk::Extent2D {
        width: 4,
        height: 4,
    });
    let scissor = fixture.refusal_over(right_half(), |drawing| drawing.set_scissor(whole))?;
    assert!(matches!(
        scissor,
        Error::Pass(PassError::Scissor(refused)) if refused == whole
    ));
    let clear = fixture.refusal_over(right_half(), |drawing| {
        drawing.clear_attachment(unorm(BLUE), whole)
    })?;
    assert!(matches!(
        clear,
        Error::Pass(PassError::ClearRect(refused)) if refused == whole
    ));
    Ok(())
}

#[test]
fn a_pass_that_clears_its_attachment_does_not_start_without_a_clear_color() -> Result<(), TestError>
{
    let fixture = fixture()?;
    let mut recording = fixture.record_discarded()?;
    let started = recording.record_render_pass(&fixture.framebuffer, |_| Ok(()));
    assert!(matches!(
        started,
        Err(Error::Pass(PassError::ClearColor {
            load: AttachmentLoad::Clear,
            color: None
        }))
    ));
    Ok(())
}

#[test]
fn a_draw_fails_before_the_render_pass_binds_a_pipeline() -> Result<(), TestError> {
    let refused = fixture()?.refusal(|_| Ok(()), |drawing| drawing.draw(3, 1, 0))?;
    assert!(matches!(refused, Error::Pass(PassError::WithoutPipeline)));
    Ok(())
}

#[test]
fn a_draw_fails_before_the_render_pass_binds_the_sets_of_the_pipeline() -> Result<(), TestError> {
    let fixture = fixture()?;
    let pipeline = fixture.masked_pipeline()?;
    let refused = fixture.refusal(
        |_| Ok(()),
        |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.push_constants(ShaderStage::Fragment, &[0; 16])?;
            drawing.draw(3, 1, 0)
        },
    )?;
    assert!(matches!(refused, Error::Pass(PassError::SetsUnbound)));
    Ok(())
}

pub(super) fn column(x: i32) -> vk::Rect2D {
    vk::Rect2D {
        offset: vk::Offset2D { x, y: 0 },
        extent: vk::Extent2D {
            width: 1,
            height: 4,
        },
    }
}

#[test]
fn a_draw_after_binding_the_bound_pipeline_again_keeps_its_sets_and_push_constants()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let (pipeline, layout) = fixture.masked()?;
    let set = fixture.yellow_set(&layout)?;
    let mut recording = fixture.record_discarded()?;
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        drawing.set_scissor(vk::Rect2D::default().extent(vk::Extent2D {
            width: 2,
            height: 4,
        }))?;
        drawing.bind_pipeline(&pipeline)?;
        drawing.bind_descriptor_sets(&[&set])?;
        drawing.push_constants(ShaderStage::Fragment, &bytes_of([1.0, 0.0, 1.0, 1.0]))?;
        drawing.draw(6, 1, 0)?;
        drawing.set_scissor(right_half())?;
        drawing.bind_pipeline(&pipeline)?;
        drawing.draw(6, 1, 0)
    })?;
    let expected = [RED.repeat(8), GREEN.repeat(8)].concat();
    assert_eq!(fixture.read_back(recording)?, expected);
    Ok(())
}

#[test]
fn a_draw_after_binding_another_pipeline_fails_until_the_render_pass_binds_its_sets_again()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let (pipeline, layout) = fixture.masked()?;
    let other = fixture.masked_with(&layout)?;
    let set = fixture.yellow_set(&layout)?;
    let red_only = bytes_of([1.0, 0.0, 1.0, 1.0]);
    let refused = fixture.refusal(
        |_| Ok(()),
        |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.bind_descriptor_sets(&[&set])?;
            drawing.push_constants(ShaderStage::Fragment, &red_only)?;
            drawing.draw(6, 1, 0)?;
            drawing.bind_pipeline(&other)?;
            drawing.push_constants(ShaderStage::Fragment, &red_only)?;
            drawing.draw(6, 1, 0)
        },
    )?;
    assert!(matches!(refused, Error::Pass(PassError::SetsUnbound)));
    let mut recording = fixture.record_discarded()?;
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        for bound in [&pipeline, &other] {
            drawing.bind_pipeline(bound)?;
            drawing.bind_descriptor_sets(&[&set])?;
            drawing.push_constants(ShaderStage::Fragment, &red_only)?;
            drawing.draw(6, 1, 0)?;
        }
        Ok(())
    })?;
    let expected = [RED.repeat(8), GREEN.repeat(8)].concat();
    assert_eq!(fixture.read_back(recording)?, expected);
    Ok(())
}

#[test]
fn each_draw_sees_the_bytes_pushed_last_when_equal_and_changed_pushes_alternate()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let (pipeline, layout) = fixture.masked()?;
    let set = fixture.yellow_set(&layout)?;
    let red_only = bytes_of([1.0, 0.0, 1.0, 1.0]);
    let green_only = bytes_of([0.0, 1.0, 1.0, 1.0]);
    let mut recording = fixture.record_discarded()?;
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(BLUE), |drawing| {
        drawing.bind_pipeline(&pipeline)?;
        drawing.bind_descriptor_sets(&[&set])?;
        for (x, mask) in (0..).zip([&red_only, &red_only, &green_only, &red_only]) {
            drawing.set_scissor(column(x))?;
            drawing.bind_pipeline(&pipeline)?;
            drawing.bind_descriptor_sets(&[&set])?;
            drawing.push_constants(ShaderStage::Fragment, mask)?;
            drawing.draw(6, 1, 0)?;
        }
        Ok(())
    })?;
    let top_row = [RED, RED, GREEN, RED].concat();
    let expected = [top_row.repeat(2), BLUE.repeat(8)].concat();
    assert_eq!(fixture.read_back(recording)?, expected);
    Ok(())
}

#[test]
fn a_draw_that_changes_only_a_later_set_keeps_the_earlier_sets_and_sees_each_change()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let (colored, unread) = (fixture.storage_layout()?, fixture.storage_layout()?);
    let pipeline = fixture.pipeline(
        &fixture.pass,
        vec![colored.clone(), unread.clone()],
        vec![mask_range()?],
        "masked",
    )?;
    let yellow = fixture.yellow_set(&colored)?;
    let cyan = fixture.color_set(&colored, [0.0, 1.0, 1.0, 1.0])?;
    let [first, second] = [fixture.yellow_set(&unread)?, fixture.yellow_set(&unread)?];
    let mut recording = fixture.record_discarded()?;
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        drawing.bind_pipeline(&pipeline)?;
        drawing.push_constants(ShaderStage::Fragment, &bytes_of([1.0, 0.0, 1.0, 1.0]))?;
        let columns = [
            [&yellow, &first],
            [&yellow, &second],
            [&cyan, &second],
            [&yellow, &first],
        ];
        for (x, sets) in (0..).zip(columns) {
            drawing.set_scissor(column(x))?;
            drawing.bind_descriptor_sets(&sets)?;
            drawing.draw(6, 1, 0)?;
        }
        Ok(())
    })?;
    let top_row = [RED, RED, BLUE, RED].concat();
    let expected = [top_row.repeat(2), GREEN.repeat(8)].concat();
    assert_eq!(fixture.read_back(recording)?, expected);
    Ok(())
}

#[test]
fn a_draw_fails_before_the_render_pass_pushes_every_push_constant_range() -> Result<(), TestError> {
    let mut fixture = fixture()?;
    let (pipeline, layout) = fixture.masked()?;
    let set = fixture.yellow_set(&layout)?;
    let refused = fixture.refusal(
        |_| Ok(()),
        |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.bind_descriptor_sets(&[&set])?;
            drawing.draw(3, 1, 0)
        },
    )?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::PushConstantsMissing(missing)) if missing == fragment_only()
    ));
    Ok(())
}

#[test]
fn a_push_fails_for_a_stage_without_a_push_constant_range() -> Result<(), TestError> {
    let fixture = fixture()?;
    let pipeline = fixture.masked_pipeline()?;
    let refused = fixture.refusal(
        |_| Ok(()),
        |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.push_constants(ShaderStage::Vertex, &[0; 16])
        },
    )?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::PushConstantStage(ShaderStage::Vertex))
    ));
    Ok(())
}

#[test]
fn a_push_fails_for_bytes_that_do_not_fill_the_range() -> Result<(), TestError> {
    let fixture = fixture()?;
    let pipeline = fixture.masked_pipeline()?;
    let refused = fixture.refusal(
        |_| Ok(()),
        |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.push_constants(ShaderStage::Fragment, &[0; 8])
        },
    )?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::PushConstantLength { expected, actual: 8 }) if expected.get() == 16
    ));
    Ok(())
}

#[test]
fn a_scissor_fails_at_a_negative_offset() -> Result<(), TestError> {
    let scissor = vk::Rect2D::default().offset(vk::Offset2D { x: -1, y: 0 });
    let refused = fixture()?.refusal(|_| Ok(()), |drawing| drawing.set_scissor(scissor))?;
    assert!(matches!(refused, Error::Pass(PassError::Scissor(rect)) if rect == scissor));
    Ok(())
}

#[test]
fn a_pipeline_fails_to_bind_in_a_pass_of_another_format() -> Result<(), TestError> {
    let fixture = fixture()?;
    let other = render_pass(&fixture.device, ColorFormat::B8G8R8A8Unorm)?;
    let pipeline = fixture.pipeline(
        &other,
        vec![fixture.storage_layout()?],
        vec![mask_range()?],
        "masked",
    )?;
    let refused = fixture.refusal(|_| Ok(()), |drawing| drawing.bind_pipeline(&pipeline))?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::PipelineFormat {
            pipeline: ColorFormat::B8G8R8A8Unorm,
            pass: ColorFormat::R8G8B8A8Unorm,
        })
    ));
    Ok(())
}

#[test]
fn a_set_binding_fails_without_a_set_for_every_set_layout() -> Result<(), TestError> {
    let fixture = fixture()?;
    let pipeline = fixture.masked_pipeline()?;
    let refused = fixture.refusal(
        |_| Ok(()),
        |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.bind_descriptor_sets(&[])
        },
    )?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::SetCount {
            sets: 0,
            layouts: 1
        })
    ));
    Ok(())
}

#[test]
fn a_set_binding_fails_for_a_set_of_another_set_layout() -> Result<(), TestError> {
    let mut fixture = fixture()?;
    let pipeline = fixture.masked_pipeline()?;
    let set = fixture.yellow_set(&fixture.storage_layout()?)?;
    let refused = fixture.refusal(
        |_| Ok(()),
        |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.bind_descriptor_sets(&[&set])
        },
    )?;
    assert!(matches!(refused, Error::Pass(PassError::SetLayout(0))));
    Ok(())
}

#[test]
fn a_set_binding_fails_for_a_set_with_an_unwritten_binding() -> Result<(), TestError> {
    let fixture = fixture()?;
    let (pipeline, layout) = fixture.masked()?;
    let set = Arc::new(DescriptorPool::new(&layout, NonZeroU32::MIN)?.allocate()?);
    let refused = fixture.refusal(
        |_| Ok(()),
        |drawing| {
            drawing.bind_pipeline(&pipeline)?;
            drawing.bind_descriptor_sets(&[&set])
        },
    )?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::UnwrittenBinding { set: 0, binding: 0 })
    ));
    Ok(())
}

#[test]
fn a_set_binding_fails_for_a_set_that_samples_the_framebuffer_image() -> Result<(), TestError> {
    let fixture = fixture()?;
    let refused =
        fixture.sampled_refusal(&fixture.image, SampledLayout::ShaderReadOnly, |_| Ok(()))?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::SampledAttachment { set: 0, binding: 1 })
    ));
    Ok(())
}

#[test]
fn a_set_binding_fails_for_an_image_in_another_layout_than_the_set_names() -> Result<(), TestError>
{
    let fixture = fixture()?;
    let picture = fixture.picture()?;
    let refused =
        fixture.sampled_refusal(&picture, SampledLayout::ShaderReadOnly, |recording| {
            recording.discard(&picture, vk::ImageLayout::GENERAL)
        })?;
    let general = ImageState::new(vk::ImageLayout::GENERAL, QueueFamily::Device);
    assert!(matches!(
        refused,
        Error::Pass(PassError::SampledLayout {
            set: 0,
            binding: 1,
            expected: SampledLayout::ShaderReadOnly,
            actual,
        }) if actual == general
    ));
    Ok(())
}

#[test]
fn a_set_binding_fails_for_an_image_written_without_a_barrier_before_the_pass()
-> Result<(), TestError> {
    let fixture = fixture()?;
    let picture = fixture.picture()?;
    let sampled = SampledLayout::ShaderReadOnly;
    let refused = fixture.sampled_refusal(&picture, sampled, |recording| {
        recording.discard(&picture, sampled.layout())?;
        leave_write_unordered(recording, &picture)
    })?;
    assert!(matches!(
        refused,
        Error::Pass(PassError::SampledWrite { set: 0, binding: 1 })
    ));
    Ok(())
}

#[test]
fn a_framebuffer_fails_for_a_view_of_another_format_than_the_pass() -> Result<(), TestError> {
    let fixture = fixture()?;
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT;
    let other = image(&fixture.device, vk::Format::B8G8R8A8_UNORM, usage)?;
    let created = Framebuffer::new(&fixture.pass, &ImageView::new(&other)?);
    assert!(matches!(
        created,
        Err(Error::Pass(PassError::ViewFormat {
            pass: ColorFormat::R8G8B8A8Unorm,
            view: vk::Format::B8G8R8A8_UNORM,
        }))
    ));
    Ok(())
}

#[test]
fn a_framebuffer_fails_for_an_image_without_the_color_attachment_usage() -> Result<(), TestError> {
    let fixture = fixture()?;
    let other = image(&fixture.device, FORMAT, vk::ImageUsageFlags::SAMPLED)?;
    let created = Framebuffer::new(&fixture.pass, &ImageView::new(&other)?);
    assert!(matches!(
        created,
        Err(Error::ImageUsage {
            required: vk::ImageUsageFlags::COLOR_ATTACHMENT,
            usage: vk::ImageUsageFlags::SAMPLED,
        })
    ));
    Ok(())
}
