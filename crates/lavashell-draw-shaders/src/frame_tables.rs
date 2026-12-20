// SPDX-License-Identifier: GPL-3.0-only
use crate::bindings::ShaderResource;
use crate::records::Words;
use std::fmt;

pub const TEXEL_TABLE_WORDS_PER_TEXEL: usize = size_of::<Words>() / size_of::<u32>();

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrameStorage {
    StorageBuffer,
    TexelTable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameTable {
    Words,
    InstanceOrder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameWordBounds {
    Omitted,
    Included,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrameTableSlot {
    pub(crate) table: FrameTable,
    pub(crate) resource: ShaderResource,
}

struct FrameTableDeclaration {
    storage: FrameStorage,
    slot: FrameTableSlot,
}

impl FrameTable {
    const fn variable(self) -> &'static str {
        match self {
            Self::Words => "frame_words",
            Self::InstanceOrder => "instance_order",
        }
    }

    const fn buffer_element(self) -> &'static str {
        match self {
            Self::Words => "vec4<u32>",
            Self::InstanceOrder => "u32",
        }
    }
}

impl FrameStorage {
    const fn shared_source(self) -> Option<&'static str> {
        match self {
            Self::StorageBuffer => None,
            Self::TexelTable => Some(include_str!("shaders/frame_tables/texel_table.wgsl")),
        }
    }

    const fn accessor_source(self, table: FrameTable) -> &'static str {
        match (self, table) {
            (Self::StorageBuffer, FrameTable::Words) => {
                include_str!("shaders/frame_tables/buffer_words.wgsl")
            }
            (Self::StorageBuffer, FrameTable::InstanceOrder) => {
                include_str!("shaders/frame_tables/buffer_order.wgsl")
            }
            (Self::TexelTable, FrameTable::Words) => {
                include_str!("shaders/frame_tables/texel_words.wgsl")
            }
            (Self::TexelTable, FrameTable::InstanceOrder) => {
                include_str!("shaders/frame_tables/texel_order.wgsl")
            }
        }
    }

    const fn word_count_source(self) -> &'static str {
        match self {
            Self::StorageBuffer => include_str!("shaders/frame_tables/buffer_word_count.wgsl"),
            Self::TexelTable => include_str!("shaders/frame_tables/texel_word_count.wgsl"),
        }
    }

    pub(crate) fn declarations(self, slots: &[FrameTableSlot], bounds: FrameWordBounds) -> String {
        let shared = self.shared_source().filter(|_| !slots.is_empty());
        let tables = (slots.iter()).flat_map(|&slot| {
            [
                FrameTableDeclaration {
                    storage: self,
                    slot,
                }
                .to_string(),
                self.accessor_source(slot.table).to_owned(),
            ]
        });
        let word_bounds = (bounds == FrameWordBounds::Included).then(|| {
            [
                self.word_count_source().to_owned(),
                include_str!("shaders/frame_tables/word_bounds.wgsl").to_owned(),
            ]
        });
        (shared.map(str::to_owned).into_iter())
            .chain(tables)
            .chain(word_bounds.into_iter().flatten())
            .collect()
    }
}

impl fmt::Display for FrameTableDeclaration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let FrameTableSlot { table, resource } = self.slot;
        let naga::ResourceBinding { group, binding } = resource.binding();
        let variable = table.variable();
        write!(formatter, "@group({group}) @binding({binding}) ")?;
        match self.storage {
            FrameStorage::StorageBuffer => writeln!(
                formatter,
                "var<storage, read> {variable}: array<{}>;",
                table.buffer_element()
            ),
            FrameStorage::TexelTable => writeln!(formatter, "var {variable}: texture_2d<u32>;"),
        }
    }
}
