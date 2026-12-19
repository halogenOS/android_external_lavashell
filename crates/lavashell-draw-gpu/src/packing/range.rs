// SPDX-License-Identifier: GPL-3.0-only
mod packed;

use super::axis_rrect::PackedAxisRrect;
use super::outlines::{ClipLists, PackedOutline};
use crate::error::{CountedValue, GpuDrawError};
use crate::staged_bytes::{SpaceWrite, StagedBytes, WordChunk};
use crate::word_space::{WordSpace, word_index};
use lavashell_draw::{ClipStack, FastHashBuilder, Placement, ShapeId};
use lavashell_draw_shaders::records::{
    BLOCK_WORDS, InstanceRecord, PlacementRecord, Words, words_of,
};
pub(super) use packed::{LeafHeader, PackedLeafRange};
use std::collections::HashMap;
use std::num::NonZeroU64;
use std::ops::Range;

pub(crate) struct RangePack {
    pub(super) words: WordSpace,
    pub(super) instances: Vec<InstanceRecord>,
    pub(super) outline_at: HashMap<ShapeId, PackedOutline, FastHashBuilder>,
    pub(super) axis_rrect_at: HashMap<ShapeId, PackedAxisRrect, FastHashBuilder>,
    clips: Vec<ClipLists>,
    clips_at: HashMap<ClipStack, usize, FastHashBuilder>,
    last_clip: Option<(ClipStack, usize)>,
    pub(super) filtered_clips_at: HashMap<Vec<u32>, u32, FastHashBuilder>,
    pub(super) empty_outlines_at: Option<u32>,
    pub(super) placement_at: HashMap<Placement, u32, FastHashBuilder>,
    pub(super) header: LeafHeader,
    header_records: usize,
    has_geometry_tables: bool,
    reused_geometry_record: bool,
}

impl Default for RangePack {
    fn default() -> Self {
        let hasher = FastHashBuilder::new();
        Self {
            words: WordSpace::default(),
            instances: Vec::new(),
            outline_at: HashMap::with_hasher(hasher),
            axis_rrect_at: HashMap::with_hasher(hasher),
            clips: Vec::new(),
            clips_at: HashMap::with_hasher(hasher),
            last_clip: None,
            filtered_clips_at: HashMap::with_hasher(hasher),
            empty_outlines_at: None,
            placement_at: HashMap::with_hasher(hasher),
            header: LeafHeader::EMPTY,
            header_records: 0,
            has_geometry_tables: false,
            reused_geometry_record: false,
        }
    }
}

pub(crate) const HEADER_RECORDS: usize = BLOCK_WORDS / words_of::<PlacementRecord>();

impl RangePack {
    pub(super) fn restart(&mut self, block: usize) {
        self.words.restart(block * BLOCK_WORDS);
        self.instances.clear();
        self.outline_at.clear();
        self.axis_rrect_at.clear();
        self.clips.clear();
        self.clips_at.clear();
        self.last_clip = None;
        self.filtered_clips_at.clear();
        self.empty_outlines_at = None;
        self.placement_at.clear();
        self.header.clear();
        self.header_records = 0;
        self.has_geometry_tables = false;
        self.reused_geometry_record = false;
    }

    pub(super) fn restart_leaf(&mut self, block: usize) -> Result<(), GpuDrawError> {
        self.restart(block);
        self.header_records = HEADER_RECORDS;
        self.words.append(std::iter::repeat_n([0; 4], BLOCK_WORDS))
    }

    fn clip_lists_index(&self, clip: ClipStack) -> Option<usize> {
        if let Some((last, index)) = self.last_clip
            && last == clip
        {
            return Some(index);
        }
        self.clips_at.get(&clip).copied()
    }

    pub(super) fn clip_lists(&self, clip: ClipStack) -> Option<&ClipLists> {
        self.clip_lists_index(clip).map(|index| &self.clips[index])
    }

    pub(super) fn cached_clip_lists(&mut self, clip: ClipStack) -> Option<&ClipLists> {
        let index = self.clip_lists_index(clip)?;
        self.reused_geometry_record = true;
        self.last_clip = Some((clip, index));
        Some(&self.clips[index])
    }

    pub(super) fn insert_clip_lists(&mut self, clip: ClipStack, lists: ClipLists) -> &ClipLists {
        let index = self.clips.len();
        self.clips.push(lists);
        self.clips_at.extend([(clip, index)]);
        self.last_clip = Some((clip, index));
        &self.clips[index]
    }

    pub(super) fn header_record(
        &mut self,
        placement: Placement,
    ) -> Result<Option<u32>, GpuDrawError> {
        if self.header.len() == self.header_records {
            return Ok(None);
        }
        let at = self.words.at() + self.header.len() * words_of::<PlacementRecord>();
        self.header.push(placement)?;
        Ok(Some(word_index(at)?))
    }

    pub(super) fn has_geometry_tables(&self) -> bool {
        self.has_geometry_tables
            || !self.outline_at.is_empty()
            || !self.axis_rrect_at.is_empty()
            || !self.clips_at.is_empty()
            || !self.filtered_clips_at.is_empty()
            || self.empty_outlines_at.is_some()
    }

    pub(super) fn geometry_table_entries(&self) -> usize {
        self.outline_at.len()
            + self.axis_rrect_at.len()
            + self.clips_at.len()
            + self.filtered_clips_at.len()
            + usize::from(self.empty_outlines_at.is_some())
    }

    pub(super) fn has_shared_geometry_tables(&self) -> bool {
        !self.outline_at.is_empty()
            || !self.clips_at.is_empty()
            || !self.filtered_clips_at.is_empty()
            || self.empty_outlines_at.is_some()
    }

    pub(super) const fn mark_geometry_tables(&mut self) {
        self.has_geometry_tables = true;
    }

    pub(super) const fn clear_reused_geometry_record(&mut self) {
        self.reused_geometry_record = false;
    }

    pub(super) const fn mark_reused_geometry_record(&mut self) {
        self.reused_geometry_record = true;
    }

    pub(super) const fn reused_geometry_record(&self) -> bool {
        self.reused_geometry_record
    }

    pub(super) fn restore_header(&mut self, placements: &[Placement]) -> Result<(), GpuDrawError> {
        let base = self.words.at();
        for (slot, &placement) in placements.iter().enumerate() {
            let at = word_index(base + slot * words_of::<PlacementRecord>())?;
            self.header.push(placement)?;
            self.placement_at.extend([(placement, at)]);
        }
        Ok(())
    }

    pub(super) fn restore_header_slot(
        &mut self,
        slot: usize,
        placement: Placement,
    ) -> Result<(), GpuDrawError> {
        let at = word_index(self.words.at() + slot * words_of::<PlacementRecord>())?;
        self.header.push(placement)?;
        self.placement_at.extend([(placement, at)]);
        Ok(())
    }

    pub(super) fn snapshot_packed_leaf(&mut self) -> PackedLeafRange {
        let packed = PackedLeafRange::from_parts(
            self.words.at(),
            self.words.as_slice(),
            &self.instances,
            self.header,
            self.placement_at.len(),
            self.has_geometry_tables(),
        );
        self.restart(0);
        packed
    }

    fn padding(&self) -> usize {
        self.instances_block() * BLOCK_WORDS - self.words.end()
    }

    fn instances_block(&self) -> usize {
        self.words.end().div_ceil(BLOCK_WORDS)
    }

    pub(super) fn first_instance(&self) -> Result<u32, GpuDrawError> {
        u32::try_from(self.instances_block())
            .map_err(GpuDrawError::range(CountedValue::InstanceCount))
    }

    pub(super) fn end_block(&self) -> usize {
        self.instances_block() + self.instances.len()
    }

    pub(super) fn stage(
        &self,
        staged: &mut StagedBytes,
        writes: &mut Vec<SpaceWrite>,
    ) -> Result<(), GpuDrawError> {
        let bytes = staged.append_word_chunks(&[
            WordChunk::Words(self.words.as_slice()),
            WordChunk::Zeros(self.padding()),
            WordChunk::Words(bytemuck::cast_slice(&self.instances)),
        ])?;
        push_space_write(writes, self.words.at(), bytes)
    }
}

fn push_space_write(
    writes: &mut Vec<SpaceWrite>,
    at: usize,
    bytes: Range<usize>,
) -> Result<(), GpuDrawError> {
    let out_of_range = GpuDrawError::range(CountedValue::BufferBytes);
    let Some(size) = NonZeroU64::new(u64::try_from(bytes.len()).map_err(&out_of_range)?) else {
        return Ok(());
    };
    let source_offset = u64::try_from(bytes.start).map_err(&out_of_range)?;
    let destination_offset = u64::try_from(at * size_of::<Words>()).map_err(out_of_range)?;
    if let Some(previous) = writes.last_mut()
        && previous.source_offset.checked_add(previous.size.get()) == Some(source_offset)
        && previous.destination_offset.checked_add(previous.size.get()) == Some(destination_offset)
        && let Some(merged) = previous.size.checked_add(size.get())
    {
        previous.size = merged;
        return Ok(());
    }
    writes.push(SpaceWrite {
        source_offset,
        destination_offset,
        size,
    });
    Ok(())
}

pub(super) fn stage_word_slice(
    staged: &mut StagedBytes,
    writes: &mut Vec<SpaceWrite>,
    at: usize,
    words: &[Words],
) -> Result<(), GpuDrawError> {
    let bytes = staged.append_word_chunks(&[WordChunk::Words(words)])?;
    push_space_write(writes, at, bytes)
}

#[cfg(test)]
mod tests;
