// SPDX-License-Identifier: GPL-3.0-only
use super::buffer::host_buffer;
use super::copy::{GREEN, RED, clear_value, image, read_back, unorm};
use super::render_pass::{BLUE, bytes_of, column, fixture};
use super::*;
use std::num::NonZeroU32;

#[test]
fn a_set_layout_fails_for_a_binding_declared_twice() -> Result<(), TestError> {
    let fixture = fixture()?;
    let created = fixture.set_layout(&[(0, DescriptorKind::Sampler), (0, DescriptorKind::Sampler)]);
    assert!(matches!(
        created,
        Err(TestError::Descriptor(DescriptorError::DuplicateBinding(0)))
    ));
    Ok(())
}

#[test]
fn a_set_write_fails_for_a_kind_that_the_binding_does_not_declare() -> Result<(), TestError> {
    let fixture = fixture()?;
    let layout = fixture.storage_layout()?;
    let mut set = DescriptorPool::new(&layout, NonZeroU32::MIN)?.allocate()?;
    let written = set.write_sampler(0, &Sampler::linear_clamp(&fixture.device)?);
    assert!(matches!(
        written,
        Err(Error::Descriptor(DescriptorError::Binding {
            binding: 0,
            kind: DescriptorKind::Sampler,
        }))
    ));
    Ok(())
}

#[test]
fn a_pool_of_one_set_allocates_again_after_resetting_once_its_set_drops() -> Result<(), TestError> {
    let fixture = fixture()?;
    let mut pool = DescriptorPool::new(&fixture.storage_layout()?, NonZeroU32::MIN)?;
    for _ in 0..3 {
        let set = pool.allocate()?;
        assert!(matches!(pool.reset(), Err(DescriptorError::PoolInUse)));
        drop(set);
        pool.reset()?;
    }
    Ok(())
}

#[test]
fn a_storage_write_binds_the_whole_buffer_so_its_runtime_array_ends_at_the_last_element()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let layout = fixture.set_layout(&[(3, DescriptorKind::StorageBuffer)])?;
    let pipeline = fixture.pipeline(
        &fixture.pass,
        vec![layout.clone()],
        Vec::new(),
        "last_color",
    )?;
    let colors = [RED, GREEN, BLUE].map(unorm).into_iter().flat_map(bytes_of);
    let colors: Vec<u8> = colors.collect();
    let uses = BufferUses::new([BufferUse::Storage]);
    let size = u64::try_from(colors.len()).map_err(TestError::ContentsLength)?;
    let stored = host_buffer(&fixture.device, size, uses, BufferMemoryKind::HostUpload)?;
    stored.write(fixture.device.queue(), 0, &colors)?;
    let mut set = DescriptorPool::new(&layout, NonZeroU32::MIN)?.allocate()?;
    set.write_storage_buffer(3, &stored)?;
    let set = Arc::new(set);
    let mut recording = Commands::new(&fixture.device)?.record()?;
    recording.discard(&fixture.image, vk::ImageLayout::GENERAL)?;
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        drawing.bind_pipeline(&pipeline)?;
        drawing.bind_descriptor_sets(&[&set])?;
        drawing.draw(6, 1, 0)
    })?;
    let expected = [BLUE.repeat(8), GREEN.repeat(8)].concat();
    assert_eq!(
        read_back(fixture.device.queue(), recording, &fixture.image)?,
        expected
    );
    Ok(())
}

pub(super) fn color_buffer(
    device: &Arc<Device>,
    queue: &mut DeviceQueue,
    colors: &[[u8; 4]],
) -> Result<Arc<Buffer>, TestError> {
    let bytes: Vec<u8> = (colors.iter())
        .flat_map(|&color| bytes_of(unorm(color)))
        .collect();
    let size = u64::try_from(bytes.len()).map_err(TestError::ContentsLength)?;
    let uses = BufferUses::new([BufferUse::Storage]);
    let stored = host_buffer(device, size, uses, BufferMemoryKind::HostUpload)?;
    stored.write(queue, 0, &bytes)?;
    Ok(stored)
}

fn pool_capacity(sets: usize) -> Result<NonZeroU32, TestError> {
    (u32::try_from(sets).and_then(NonZeroU32::try_from)).map_err(TestError::PoolCapacity)
}

#[test]
fn a_set_layout_declared_out_of_binding_order_samples_the_image_written_to_its_binding()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let layout = fixture.set_layout(&[
        (2, DescriptorKind::Sampler),
        (0, DescriptorKind::StorageBuffer),
        (1, DescriptorKind::SampledImage),
    ])?;
    let pipeline = fixture.pipeline(&fixture.pass, vec![layout.clone()], Vec::new(), "sampled")?;
    let usage = vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED;
    let picture = image(&fixture.device, vk::Format::R8G8B8A8_UNORM, usage)?;
    let mut set = DescriptorPool::new(&layout, NonZeroU32::MIN)?.allocate()?;
    set.write_sampler(2, &Sampler::linear_clamp(&fixture.device)?)?;
    let (device_ref, queue) = fixture.device.device_and_queue();
    set.write_storage_buffer(0, &color_buffer(device_ref, queue, &[RED])?)?;
    set.write_sampled_image(1, &ImageView::new(&picture)?, SampledLayout::ShaderReadOnly)?;
    let set = Arc::new(set);
    let mut recording = Commands::new(device_ref)?.record()?;
    recording.discard(&fixture.image, vk::ImageLayout::GENERAL)?;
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
    assert_eq!(read_back(queue, recording, &fixture.image)?, expected);
    Ok(())
}

#[test]
fn a_pool_allocates_every_set_it_holds_when_several_bindings_share_a_descriptor_type()
-> Result<(), TestError> {
    let mut fixture = fixture()?;
    let layout = fixture.set_layout(&[
        (3, DescriptorKind::StorageBuffer),
        (0, DescriptorKind::StorageBuffer),
    ])?;
    let pipeline = fixture.pipeline(
        &fixture.pass,
        vec![layout.clone()],
        Vec::new(),
        "last_color",
    )?;
    let columns = [RED, BLUE, RED, BLUE];
    let mut pool = DescriptorPool::new(&layout, pool_capacity(columns.len())?)?;
    let sets = (columns.iter())
        .map(|&color| {
            let mut set = pool.allocate()?;
            let (device_ref, queue) = fixture.device.device_and_queue();
            set.write_storage_buffer(0, &color_buffer(device_ref, queue, &[GREEN])?)?;
            set.write_storage_buffer(3, &color_buffer(device_ref, queue, &[GREEN, color])?)?;
            Ok(Arc::new(set))
        })
        .collect::<Result<Vec<_>, TestError>>()?;
    let mut recording = Commands::new(&fixture.device)?.record()?;
    recording.discard(&fixture.image, vk::ImageLayout::GENERAL)?;
    recording.record_cleared_render_pass(&fixture.framebuffer, unorm(GREEN), |drawing| {
        drawing.bind_pipeline(&pipeline)?;
        for (x, set) in (0..).zip(&sets) {
            drawing.set_scissor(column(x))?;
            drawing.bind_descriptor_sets(&[set])?;
            drawing.draw(6, 1, 0)?;
        }
        Ok(())
    })?;
    let expected = [columns.concat().repeat(2), GREEN.repeat(8)].concat();
    assert_eq!(
        read_back(fixture.device.queue(), recording, &fixture.image)?,
        expected
    );
    Ok(())
}

#[test]
fn a_pool_allocates_every_set_it_holds_of_a_layout_sampling_four_images() -> Result<(), TestError> {
    let fixture = fixture()?;
    let bindings = [3, 1, 0, 2];
    let sampled: Vec<_> = (bindings.iter())
        .map(|&binding| (binding, DescriptorKind::SampledImage))
        .collect();
    let layout = fixture.set_layout(&sampled)?;
    let picture = image(
        &fixture.device,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::SAMPLED,
    )?;
    let view = ImageView::new(&picture)?;
    let capacity = 5;
    let mut pool = DescriptorPool::new(&layout, pool_capacity(capacity)?)?;
    let sets = std::iter::repeat_with(|| {
        let mut set = pool.allocate()?;
        for binding in bindings {
            set.write_sampled_image(binding, &view, SampledLayout::ShaderReadOnly)?;
        }
        Ok(set)
    })
    .take(capacity)
    .collect::<Result<Vec<_>, TestError>>()?;
    assert!(sets.iter().all(|set| set.unwritten_binding().is_none()));
    Ok(())
}

#[test]
fn an_empty_write_batch_succeeds_without_writing_any_binding() -> Result<(), TestError> {
    let fixture = fixture()?;
    let layout = fixture.set_layout(&[(0, DescriptorKind::SampledImage)])?;
    let mut set = DescriptorPool::new(&layout, NonZeroU32::MIN)?.allocate()?;
    set.write_batch(|_| Ok(()))?;
    assert!(set.resources().is_empty());
    assert_eq!(set.unwritten_binding(), Some(0));
    Ok(())
}

#[test]
fn a_write_batch_that_fails_mid_batch_leaves_earlier_bindings_unwritten() -> Result<(), TestError> {
    let fixture = fixture()?;
    let layout = fixture.set_layout(&[
        (0, DescriptorKind::SampledImage),
        (1, DescriptorKind::SampledImage),
    ])?;
    let picture = image(
        &fixture.device,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::SAMPLED,
    )?;
    let view = ImageView::new(&picture)?;
    let mut set = DescriptorPool::new(&layout, NonZeroU32::MIN)?.allocate()?;
    let failed = set.write_batch(|writes| {
        writes.sampled_image(0, &view, SampledLayout::ShaderReadOnly)?;
        writes.sampled_image(99, &view, SampledLayout::ShaderReadOnly)
    });
    assert!(matches!(
        failed,
        Err(Error::Descriptor(DescriptorError::Binding {
            binding: 99,
            kind: DescriptorKind::SampledImage,
        }))
    ));
    assert!(set.resources().is_empty());
    assert_eq!(set.unwritten_binding(), Some(0));
    Ok(())
}
