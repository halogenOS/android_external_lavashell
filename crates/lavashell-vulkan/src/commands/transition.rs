// SPDX-License-Identifier: GPL-3.0-only
use crate::Error;
use crate::layout_access::LayoutAccess;
use ash::vk;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueFamily {
    Device,
    External,
    Foreign,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageState {
    pub layout: vk::ImageLayout,
    pub family: QueueFamily,
}

impl QueueFamily {
    const fn outside_index(self) -> Option<u32> {
        match self {
            Self::Device => None,
            Self::External => Some(vk::QUEUE_FAMILY_EXTERNAL),
            Self::Foreign => Some(vk::QUEUE_FAMILY_FOREIGN_EXT),
        }
    }
}

impl ImageState {
    #[must_use]
    pub const fn new(layout: vk::ImageLayout, family: QueueFamily) -> Self {
        Self { layout, family }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    Nothing,
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unordered {
    Nothing,
    Reads,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tracked {
    pub(super) state: ImageState,
    pub(super) unordered: Unordered,
}

impl Tracked {
    pub(super) const fn settled(state: ImageState) -> Self {
        Self {
            state,
            unordered: Unordered::Nothing,
        }
    }
}

pub(super) fn transfer_source(current: ImageState) -> ImageState {
    keep_general_or(current, vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
}

pub(super) fn transfer_destination(current: ImageState) -> ImageState {
    keep_general_or(current, vk::ImageLayout::TRANSFER_DST_OPTIMAL)
}

fn keep_general_or(current: ImageState, optimal: vk::ImageLayout) -> ImageState {
    let general =
        current.family == QueueFamily::Device && current.layout == vk::ImageLayout::GENERAL;
    let layout = if general { current.layout } else { optimal };
    ImageState::new(layout, QueueFamily::Device)
}

fn can_hold(layout: vk::ImageLayout) -> bool {
    ![vk::ImageLayout::UNDEFINED, vk::ImageLayout::PREINITIALIZED].contains(&layout)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PlannedBarrier {
    pub(super) src_stage: vk::PipelineStageFlags,
    pub(super) dst_stage: vk::PipelineStageFlags,
    pub(super) barrier: vk::ImageMemoryBarrier<'static>,
}

fn source_stage(from: vk::ImageLayout) -> vk::PipelineStageFlags {
    match from {
        vk::ImageLayout::UNDEFINED
        | vk::ImageLayout::PREINITIALIZED
        | vk::ImageLayout::PRESENT_SRC_KHR => vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        other => LayoutAccess::of(other).stage,
    }
}

pub(super) fn barriers(
    from: Tracked,
    to: ImageState,
    access: Access,
    family: u32,
) -> Result<(Vec<PlannedBarrier>, Tracked), Error> {
    if !can_hold(to.layout) && from.state != to {
        return Err(Error::TargetLayout(to.layout));
    }
    let unordered = match (from.unordered, access) {
        (Unordered::Write, _) | (Unordered::Reads, Access::Write) => true,
        (Unordered::Nothing | Unordered::Reads, Access::Nothing | Access::Read)
        | (Unordered::Nothing, Access::Write) => false,
    };
    let (earlier, later) = (
        LayoutAccess::of(from.state.layout),
        LayoutAccess::of(to.layout),
    );
    let layout = (from.state.layout != to.layout || unordered).then(|| PlannedBarrier {
        src_stage: source_stage(from.state.layout),
        dst_stage: later.stage,
        barrier: barrier(from.state.layout, to.layout)
            .src_access_mask(earlier.writes)
            .dst_access_mask(later.any()),
    });
    let outside = (from.state.family.outside_index(), to.family.outside_index());
    let barriers: Vec<_> = match outside {
        (None, None) => layout.into_iter().collect(),
        (Some(_), Some(_)) if from.state.family == to.family && layout.is_none() => Vec::new(),
        (Some(_), Some(_)) => return Err(Error::ExternalTransition),
        (None, Some(outside)) => {
            let release = PlannedBarrier {
                src_stage: later.stage,
                dst_stage: vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                barrier: barrier(to.layout, to.layout)
                    .src_queue_family_index(family)
                    .dst_queue_family_index(outside)
                    .src_access_mask(later.writes),
            };
            layout.into_iter().chain([release]).collect()
        }
        (Some(outside), None) => {
            let acquire = PlannedBarrier {
                src_stage: vk::PipelineStageFlags::TOP_OF_PIPE,
                dst_stage: earlier.stage,
                barrier: barrier(from.state.layout, from.state.layout)
                    .src_queue_family_index(outside)
                    .dst_queue_family_index(family)
                    .dst_access_mask(earlier.any()),
            };
            [acquire].into_iter().chain(layout).collect()
        }
    };
    let before = if barriers.is_empty() {
        from.unordered
    } else {
        Unordered::Nothing
    };
    let unordered = match (before, access) {
        (before, Access::Nothing) => before,
        (_, Access::Read) => Unordered::Reads,
        (_, Access::Write) => Unordered::Write,
    };
    Ok((
        barriers,
        Tracked {
            state: to,
            unordered,
        },
    ))
}

fn barrier(old: vk::ImageLayout, new: vk::ImageLayout) -> vk::ImageMemoryBarrier<'static> {
    vk::ImageMemoryBarrier::default()
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
}

#[cfg(test)]
mod tests;
