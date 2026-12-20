// SPDX-License-Identifier: GPL-3.0-only
use super::*;

const FAMILY: u32 = 3;

fn state(layout: vk::ImageLayout, family: QueueFamily) -> ImageState {
    ImageState::new(layout, family)
}

fn transition(from: ImageState, to: ImageState) -> Result<Vec<PlannedBarrier>, Error> {
    barriers(Tracked::settled(from), to, Access::Nothing, FAMILY).map(|(barriers, _)| barriers)
}

fn summary(barriers: &[PlannedBarrier]) -> Vec<(vk::ImageLayout, vk::ImageLayout, u32, u32)> {
    (barriers.iter())
        .map(|planned| {
            let b = planned.barrier;
            (
                b.old_layout,
                b.new_layout,
                b.src_queue_family_index,
                b.dst_queue_family_index,
            )
        })
        .collect()
}

#[test]
fn an_unchanged_state_needs_no_barrier() -> Result<(), Error> {
    let general = state(vk::ImageLayout::GENERAL, QueueFamily::Device);
    assert!(transition(general, general)?.is_empty());
    Ok(())
}

#[test]
fn a_layout_change_on_the_queue_keeps_the_owner() -> Result<(), Error> {
    let from = state(vk::ImageLayout::UNDEFINED, QueueFamily::Device);
    let to = state(vk::ImageLayout::TRANSFER_DST_OPTIMAL, QueueFamily::Device);
    let ignored = vk::QUEUE_FAMILY_IGNORED;
    assert_eq!(
        summary(&transition(from, to)?),
        [(
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            ignored,
            ignored
        )]
    );
    Ok(())
}

#[test]
fn a_release_changes_the_layout_first_and_hands_over_in_the_new_layout() -> Result<(), Error> {
    let from = state(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);
    let to = state(vk::ImageLayout::GENERAL, QueueFamily::External);
    let ignored = vk::QUEUE_FAMILY_IGNORED;
    assert_eq!(
        summary(&transition(from, to)?),
        [
            (
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::GENERAL,
                ignored,
                ignored
            ),
            (
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::GENERAL,
                FAMILY,
                vk::QUEUE_FAMILY_EXTERNAL
            ),
        ]
    );
    Ok(())
}

#[test]
fn an_acquire_takes_over_in_the_source_layout_then_changes_the_layout() -> Result<(), Error> {
    let from = state(vk::ImageLayout::GENERAL, QueueFamily::External);
    let to = state(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::Device);
    let ignored = vk::QUEUE_FAMILY_IGNORED;
    assert_eq!(
        summary(&transition(from, to)?),
        [
            (
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::GENERAL,
                vk::QUEUE_FAMILY_EXTERNAL,
                FAMILY
            ),
            (
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                ignored,
                ignored
            ),
        ]
    );
    Ok(())
}

#[test]
fn an_image_outside_the_queue_cannot_change_its_layout() {
    let from = state(vk::ImageLayout::GENERAL, QueueFamily::External);
    let to = state(vk::ImageLayout::TRANSFER_SRC_OPTIMAL, QueueFamily::External);
    assert!(matches!(
        transition(from, to),
        Err(Error::ExternalTransition)
    ));
}

#[test]
fn no_image_moves_into_an_undefined_layout() {
    let from = state(vk::ImageLayout::GENERAL, QueueFamily::Device);
    let to = state(vk::ImageLayout::UNDEFINED, QueueFamily::Device);
    assert!(matches!(
        transition(from, to),
        Err(Error::TargetLayout(vk::ImageLayout::UNDEFINED))
    ));
}

#[test]
fn a_write_after_a_write_in_the_same_layout_waits_behind_a_barrier() -> Result<(), Error> {
    let general = state(vk::ImageLayout::GENERAL, QueueFamily::Device);
    let (first, written) = barriers(Tracked::settled(general), general, Access::Write, FAMILY)?;
    assert!(first.is_empty());
    let (second, written_again) = barriers(written, general, Access::Write, FAMILY)?;
    let ignored = vk::QUEUE_FAMILY_IGNORED;
    assert_eq!(
        summary(&second),
        [(
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::GENERAL,
            ignored,
            ignored
        )]
    );
    assert_eq!(written_again.unordered, Unordered::Write);
    Ok(())
}

#[test]
fn reads_in_the_same_layout_need_no_barrier_until_a_write_follows() -> Result<(), Error> {
    let sampled = state(
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        QueueFamily::Device,
    );
    let read = Tracked {
        state: sampled,
        unordered: Unordered::Reads,
    };
    let (moved_without_write, read_again) = barriers(read, sampled, Access::Nothing, FAMILY)?;
    assert!(moved_without_write.is_empty());
    assert_eq!(read_again.unordered, Unordered::Reads);
    let general = state(vk::ImageLayout::GENERAL, QueueFamily::Device);
    let (moved, after_write) = barriers(read_again, general, Access::Write, FAMILY)?;
    assert_eq!(moved.len(), 1);
    assert_eq!(
        after_write,
        Tracked {
            state: general,
            unordered: Unordered::Write,
        }
    );
    Ok(())
}

#[test]
fn a_transfer_keeps_the_general_layout_and_otherwise_takes_the_optimal_one() {
    let general = state(vk::ImageLayout::GENERAL, QueueFamily::Device);
    let sampled = state(
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        QueueFamily::Device,
    );
    let released = state(vk::ImageLayout::GENERAL, QueueFamily::External);
    assert_eq!(transfer_destination(general), general);
    assert_eq!(
        transfer_destination(sampled),
        state(vk::ImageLayout::TRANSFER_DST_OPTIMAL, QueueFamily::Device)
    );
    assert_eq!(
        transfer_destination(released),
        state(vk::ImageLayout::TRANSFER_DST_OPTIMAL, QueueFamily::Device)
    );
}

fn access_masks(barriers: &[PlannedBarrier]) -> Vec<(vk::AccessFlags, vk::AccessFlags)> {
    (barriers.iter())
        .map(|planned| {
            (
                planned.barrier.src_access_mask,
                planned.barrier.dst_access_mask,
            )
        })
        .collect()
}

fn stage_masks(
    barriers: &[PlannedBarrier],
) -> Vec<(vk::PipelineStageFlags, vk::PipelineStageFlags)> {
    (barriers.iter())
        .map(|planned| (planned.src_stage, planned.dst_stage))
        .collect()
}

#[test]
fn a_sampled_read_after_drawing_makes_the_attachment_writes_visible_to_shader_reads()
-> Result<(), Error> {
    let drawn = Tracked {
        state: state(
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            QueueFamily::Device,
        ),
        unordered: Unordered::Write,
    };
    let sampled = state(
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        QueueFamily::Device,
    );
    let (moved, after_sample) = barriers(drawn, sampled, Access::Nothing, FAMILY)?;
    assert_eq!(after_sample, Tracked::settled(sampled));
    assert_eq!(
        access_masks(&moved),
        [(
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            vk::AccessFlags::SHADER_READ
        )]
    );
    Ok(())
}

#[test]
fn drawing_after_a_sampled_read_waits_without_making_writes_available() -> Result<(), Error> {
    let sampled = state(
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        QueueFamily::Device,
    );
    let drawn = state(
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        QueueFamily::Device,
    );
    let attachment_access =
        vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE;
    assert_eq!(
        access_masks(&transition(sampled, drawn)?),
        [(vk::AccessFlags::empty(), attachment_access)]
    );
    Ok(())
}

#[test]
fn a_release_after_a_transfer_makes_the_transfer_writes_available() -> Result<(), Error> {
    let written = state(vk::ImageLayout::TRANSFER_DST_OPTIMAL, QueueFamily::Device);
    let released = state(vk::ImageLayout::GENERAL, QueueFamily::External);
    let masks = access_masks(&transition(written, released)?);
    assert_eq!(masks.len(), 2, "a layout change and a release: {masks:?}");
    let ((layout_src, layout_dst), (release_src, release_dst)) = (masks[0], masks[1]);
    assert_eq!(layout_src, vk::AccessFlags::TRANSFER_WRITE);
    assert!(layout_dst.contains(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ));
    assert!(release_src.contains(vk::AccessFlags::TRANSFER_WRITE));
    assert_eq!(release_dst, vk::AccessFlags::empty());
    Ok(())
}

#[test]
fn no_barrier_names_a_memory_wide_access() -> Result<(), Error> {
    let layouts = [
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::GENERAL,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
    ];
    let memory_wide = vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE;
    for from in layouts {
        for to in layouts
            .into_iter()
            .filter(|to| *to != vk::ImageLayout::UNDEFINED)
        {
            let device = (
                state(from, QueueFamily::Device),
                state(to, QueueFamily::Device),
            );
            let released = state(to, QueueFamily::External);
            for (from, to) in [device, (device.0, released)] {
                let planned = transition(from, to)?;
                for (src, dst) in access_masks(&planned) {
                    assert!(
                        !(src | dst).intersects(memory_wide),
                        "{from:?} to {to:?} names {src:?} and {dst:?}"
                    );
                }
                for (src, dst) in stage_masks(&planned) {
                    assert!(
                        !(src | dst).intersects(vk::PipelineStageFlags::ALL_COMMANDS),
                        "{from:?} to {to:?} stalls ALL_COMMANDS: {src:?} -> {dst:?}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn transitions_use_narrow_pipeline_stages() -> Result<(), Error> {
    let undefined = state(vk::ImageLayout::UNDEFINED, QueueFamily::Device);
    let color = state(
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        QueueFamily::Device,
    );
    let sampled = state(
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        QueueFamily::Device,
    );
    let transfer_dst = state(vk::ImageLayout::TRANSFER_DST_OPTIMAL, QueueFamily::Device);
    let present = state(vk::ImageLayout::PRESENT_SRC_KHR, QueueFamily::Device);

    assert_eq!(
        stage_masks(&transition(undefined, color)?),
        [(
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        )]
    );
    assert_eq!(
        stage_masks(&transition(undefined, transfer_dst)?),
        [(
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::PipelineStageFlags::TRANSFER,
        )]
    );
    let sampled_stages =
        vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER;

    assert_eq!(
        stage_masks(&transition(undefined, sampled)?),
        [(
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            sampled_stages,
        )]
    );
    assert_eq!(
        stage_masks(&transition(color, sampled)?),
        [(
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            sampled_stages,
        )]
    );
    assert_eq!(
        stage_masks(&transition(sampled, color)?),
        [(
            sampled_stages,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        )]
    );
    assert_eq!(
        stage_masks(&transition(transfer_dst, sampled)?),
        [(vk::PipelineStageFlags::TRANSFER, sampled_stages)]
    );
    assert_eq!(
        stage_masks(&transition(color, present)?),
        [(
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
        )]
    );
    Ok(())
}
