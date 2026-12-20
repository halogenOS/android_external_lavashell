// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayoutAccess {
    pub(crate) writes: vk::AccessFlags,
    pub(crate) reads: vk::AccessFlags,
    pub(crate) stage: vk::PipelineStageFlags,
}

impl LayoutAccess {
    const ANY: Self = Self {
        writes: vk::AccessFlags::from_raw(
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE.as_raw()
                | vk::AccessFlags::SHADER_WRITE.as_raw()
                | vk::AccessFlags::TRANSFER_WRITE.as_raw(),
        ),
        reads: vk::AccessFlags::from_raw(
            vk::AccessFlags::COLOR_ATTACHMENT_READ.as_raw()
                | vk::AccessFlags::SHADER_READ.as_raw()
                | vk::AccessFlags::TRANSFER_READ.as_raw(),
        ),
        stage: vk::PipelineStageFlags::from_raw(
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT.as_raw()
                | vk::PipelineStageFlags::FRAGMENT_SHADER.as_raw()
                | vk::PipelineStageFlags::TRANSFER.as_raw(),
        ),
    };

    pub(crate) const fn of(layout: vk::ImageLayout) -> Self {
        match layout {
            vk::ImageLayout::UNDEFINED | vk::ImageLayout::PREINITIALIZED => Self {
                writes: vk::AccessFlags::empty(),
                reads: vk::AccessFlags::empty(),
                stage: vk::PipelineStageFlags::TOP_OF_PIPE,
            },
            vk::ImageLayout::PRESENT_SRC_KHR => Self {
                writes: vk::AccessFlags::empty(),
                reads: vk::AccessFlags::empty(),
                stage: vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            },
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => Self {
                writes: vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                reads: vk::AccessFlags::COLOR_ATTACHMENT_READ,
                stage: vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            },
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => Self {
                writes: vk::AccessFlags::empty(),
                reads: vk::AccessFlags::SHADER_READ,
                stage: vk::PipelineStageFlags::from_raw(
                    vk::PipelineStageFlags::VERTEX_SHADER.as_raw()
                        | vk::PipelineStageFlags::FRAGMENT_SHADER.as_raw(),
                ),
            },
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL => Self {
                writes: vk::AccessFlags::empty(),
                reads: vk::AccessFlags::TRANSFER_READ,
                stage: vk::PipelineStageFlags::TRANSFER,
            },
            vk::ImageLayout::TRANSFER_DST_OPTIMAL => Self {
                writes: vk::AccessFlags::TRANSFER_WRITE,
                reads: vk::AccessFlags::empty(),
                stage: vk::PipelineStageFlags::TRANSFER,
            },
            _ => Self::ANY,
        }
    }

    pub(crate) fn any(self) -> vk::AccessFlags {
        self.writes | self.reads
    }
}
