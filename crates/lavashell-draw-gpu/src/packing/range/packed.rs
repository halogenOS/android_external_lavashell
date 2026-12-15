// SPDX-License-Identifier: GPL-3.0-only
use super::{HEADER_RECORDS, push_space_write};
use crate::error::{CountedValue, GpuDrawError};
use crate::instance_space::LeafHeaderRecords;
use crate::staged_bytes::{SpaceWrite, StagedBytes, WordChunk};
use crate::word_space::{RecordWrite, read_word_at, write_record_at};
use bytemuck::Pod;
use lavashell_draw::Placement;
use lavashell_draw_shaders::records::{BLOCK_WORDS, InstanceRecord, Words};

#[derive(Clone, Copy, Debug, Eq)]
pub(in crate::packing) struct LeafHeader {
    placements: [Placement; HEADER_RECORDS],
    len: usize,
}

impl Default for LeafHeader {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl PartialEq for LeafHeader {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl LeafHeader {
    pub(in crate::packing) const EMPTY: Self = Self {
        placements: [Placement::ROOT; HEADER_RECORDS],
        len: 0,
    };

    pub(in crate::packing) const fn single(placement: Placement) -> Self {
        let mut placements = [Placement::ROOT; HEADER_RECORDS];
        placements[0] = placement;
        Self { placements, len: 1 }
    }

    pub(in crate::packing) const fn try_from_parts(
        placements: [Placement; HEADER_RECORDS],
        len: usize,
    ) -> Option<Self> {
        if len > HEADER_RECORDS {
            return None;
        }
        Some(Self { placements, len })
    }

    pub(in crate::packing) fn clear(&mut self) {
        self.len = 0;
    }

    pub(in crate::packing) fn push(&mut self, placement: Placement) -> Result<(), GpuDrawError> {
        if self.len >= HEADER_RECORDS {
            return Err(GpuDrawError::TooLarge {
                value: CountedValue::RecordEntries,
            });
        }
        self.placements[self.len] = placement;
        self.len += 1;
        Ok(())
    }

    pub(in crate::packing) const fn len(&self) -> usize {
        self.len
    }

    pub(in crate::packing) fn as_slice(&self) -> &[Placement] {
        &self.placements[..self.len]
    }

    pub(in crate::packing) fn get(&self, index: usize) -> Option<&Placement> {
        self.as_slice().get(index)
    }
}

pub(crate) struct PackedLeafRange {
    words_at: usize,
    words: Box<[Words]>,
    pub(in crate::packing) instances: Box<[InstanceRecord]>,
    pub(in crate::packing) header: LeafHeader,
    placement_count: usize,
    has_geometry_tables: bool,
}

impl PackedLeafRange {
    pub(super) fn from_parts(
        words_at: usize,
        words: &[Words],
        instances: &[InstanceRecord],
        header: LeafHeader,
        placement_count: usize,
        has_geometry_tables: bool,
    ) -> Self {
        Self {
            words_at,
            words: words.into(),
            instances: instances.into(),
            header,
            placement_count,
            has_geometry_tables,
        }
    }

    pub(in crate::packing) const fn words_at(&self) -> usize {
        self.words_at
    }

    pub(in crate::packing) fn words_slice(&self) -> &[Words] {
        &self.words
    }

    pub(in crate::packing) const fn placement_count(&self) -> usize {
        self.placement_count
    }

    pub(in crate::packing) const fn has_geometry_tables(&self) -> bool {
        self.has_geometry_tables
    }

    pub(in crate::packing) fn read_word_at(&self, at: u32) -> Option<Words> {
        read_word_at(self.words_at, &self.words, at)
    }

    pub(in crate::packing) fn write_record_at<Record: Pod>(
        &mut self,
        at: u32,
        record: &Record,
    ) -> RecordWrite {
        write_record_at(self.words_at, &mut self.words, at, record)
    }

    pub(in crate::packing) const fn replace_header_placements(&mut self, header: LeafHeader) {
        self.header = header;
        self.placement_count = header.len();
    }

    pub(in crate::packing) fn clone_without_geometry_tables(&self) -> Option<Self> {
        if self.has_geometry_tables() {
            return None;
        }
        Some(Self {
            words_at: self.words_at,
            words: self.words.clone(),
            instances: self.instances.clone(),
            header: self.header,
            placement_count: self.placement_count,
            has_geometry_tables: false,
        })
    }

    fn words_end(&self) -> usize {
        self.words_at + self.words.len()
    }

    fn instances_block(&self) -> usize {
        self.words_end().div_ceil(BLOCK_WORDS)
    }

    fn padding(&self) -> usize {
        self.instances_block() * BLOCK_WORDS - self.words_end()
    }

    pub(in crate::packing) fn first_instance(&self) -> Result<u32, GpuDrawError> {
        u32::try_from(self.instances_block())
            .map_err(GpuDrawError::range(CountedValue::InstanceCount))
    }

    pub(in crate::packing) fn image(&self) -> impl Iterator<Item = Words> + '_ {
        (self.words.iter().copied())
            .chain(std::iter::repeat_n([0; 4], self.padding()))
            .chain(bytemuck::cast_slice(&self.instances).iter().copied())
    }

    pub(in crate::packing) fn body(&self) -> impl Iterator<Item = Words> + '_ {
        self.image().skip(BLOCK_WORDS)
    }

    pub(in crate::packing) fn body_eq(&self, other: &Self) -> bool {
        if self.words.len() == other.words.len()
            && self.words.len() >= BLOCK_WORDS
            && self.padding() == other.padding()
            && self.instances.len() == other.instances.len()
        {
            let self_instances: &[Words] = bytemuck::cast_slice(&self.instances);
            let other_instances: &[Words] = bytemuck::cast_slice(&other.instances);
            return self.words[BLOCK_WORDS..] == other.words[BLOCK_WORDS..]
                && self_instances == other_instances;
        }
        self.body().eq(other.body())
    }

    pub(in crate::packing) fn stage_with_header(
        &self,
        staged: &mut StagedBytes,
        writes: &mut Vec<SpaceWrite>,
        at: usize,
        header: &LeafHeaderRecords,
    ) -> Result<(), GpuDrawError> {
        let header_words: &[Words] = bytemuck::cast_slice(header.as_slice());
        let header_padding =
            BLOCK_WORDS
                .checked_sub(header_words.len())
                .ok_or(GpuDrawError::TooLarge {
                    value: CountedValue::RecordEntries,
                })?;
        let words = &self.words;
        let instances: &[Words] = bytemuck::cast_slice(&self.instances);
        let (body_words, body_padding, body_instances) =
            if let Some(rest) = words.get(BLOCK_WORDS..) {
                (rest, self.padding(), instances)
            } else {
                let skip_padding = BLOCK_WORDS.saturating_sub(words.len());
                let padding = self.padding();
                if let Some(remaining_padding) = padding.checked_sub(skip_padding) {
                    (&[][..], remaining_padding, instances)
                } else {
                    let skip_instances = skip_padding.saturating_sub(padding);
                    (&[][..], 0, instances.get(skip_instances..).unwrap_or(&[]))
                }
            };
        let bytes = staged.append_word_chunks(&[
            WordChunk::Words(header_words),
            WordChunk::Zeros(header_padding),
            WordChunk::Words(body_words),
            WordChunk::Zeros(body_padding),
            WordChunk::Words(body_instances),
        ])?;
        push_space_write(writes, at, bytes)
    }
}
