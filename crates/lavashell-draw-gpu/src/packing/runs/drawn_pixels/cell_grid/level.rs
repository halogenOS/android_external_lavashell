// SPDX-License-Identifier: GPL-3.0-only
use super::super::{CellSide, PixelBox, too_many};
use crate::error::{CountedValue, GpuDrawError};
use lavashell_draw::{PixelExtent, widen_u32_to_usize};
use std::num::NonZeroU32;
use std::ops::Range;

pub(super) const WORD_SHIFT: u32 = u64::BITS.trailing_zeros();
pub(super) const WORD_BITS: usize = 1_usize << WORD_SHIFT;
pub(super) const WORD_MASK: usize = WORD_BITS - 1;

#[derive(Debug)]
pub(super) struct GridLevel {
    pub(super) cell_side: CellSide,
    pub(super) columns: usize,
    pub(super) words_per_row: u32,
    pub(super) max_run: Option<RunStamp>,
    pub(super) bounds: Option<PixelBox>,
    pub(super) row_max_run: Vec<Option<RunStamp>>,
    pub(super) touched_rows: Vec<u32>,
    pub(super) occupied: Vec<u64>,
    pub(super) word_max_run: Vec<Option<RunStamp>>,
    pub(super) touched_words: Vec<u32>,
    pub(super) heads: Vec<Option<LinkId>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RunStamp(NonZeroU32);

#[derive(Clone, Copy, Debug)]
pub(super) struct LinkId(NonZeroU32);

#[derive(Clone, Copy, Debug)]
pub(super) struct CellLink {
    pub(super) pixels: PixelBox,
    pub(super) next: Option<LinkId>,
    pub(super) run: RunStamp,
    pub(super) tail_max_run: RunStamp,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CellSlot {
    pub(super) cell: usize,
    pub(super) word: u32,
    pub(super) bit: u64,
}

pub(super) struct RowSlices<'level> {
    pub(super) occupied: &'level [u64],
    pub(super) word_max: &'level [Option<RunStamp>],
    pub(super) heads: &'level [Option<LinkId>],
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ColumnWordSpan {
    pub(super) word_start: usize,
    pub(super) word_end: usize,
    first_mask: u64,
    last_mask: u64,
    single_mask: u64,
}

impl ColumnWordSpan {
    pub(super) fn from_columns(
        columns: Range<u32>,
        max_columns: usize,
        words_per_row: usize,
    ) -> Option<Self> {
        let col_start = widen_u32_to_usize(columns.start);
        let col_end = widen_u32_to_usize(columns.end).min(max_columns);
        if col_start >= col_end {
            return None;
        }
        let word_start = col_start >> WORD_SHIFT;
        let word_end = col_end.div_ceil(WORD_BITS).min(words_per_row);
        if word_start >= word_end {
            return None;
        }
        let first_mask = u64::MAX << (col_start & WORD_MASK);
        let last_bits = col_end & WORD_MASK;
        let last_mask = if last_bits == 0 {
            u64::MAX
        } else {
            (1_u64 << last_bits) - 1
        };
        Some(Self {
            word_start,
            word_end,
            first_mask,
            last_mask,
            single_mask: first_mask & last_mask,
        })
    }

    pub(super) const fn mask_for(self, word_offset: usize) -> u64 {
        let word_count = self.word_end - self.word_start;
        if word_count == 1 {
            self.single_mask
        } else if word_offset == 0 {
            self.first_mask
        } else if word_offset + 1 == word_count {
            self.last_mask
        } else {
            u64::MAX
        }
    }
}

impl RunStamp {
    const MAX: Self = Self(NonZeroU32::MAX);

    pub(super) fn try_from_run(run: usize) -> Option<Self> {
        let run = u32::try_from(run).ok()?;
        NonZeroU32::MIN.checked_add(run).map(Self)
    }

    pub(super) fn of(run: usize) -> Result<Self, GpuDrawError> {
        Self::try_from_run(run).ok_or(GpuDrawError::TooLarge {
            value: CountedValue::DrawnRuns,
        })
    }

    pub(super) fn clamp_from(run: usize) -> Self {
        Self::try_from_run(run).unwrap_or(Self::MAX)
    }

    pub(super) const fn run(self) -> usize {
        widen_u32_to_usize(self.0.get() - 1)
    }
}

impl LinkId {
    fn of(link: usize) -> Result<Self, GpuDrawError> {
        (u32::try_from(link).ok())
            .and_then(|link| NonZeroU32::MIN.checked_add(link))
            .map(Self)
            .ok_or_else(too_many)
    }

    pub(super) const fn link(self) -> usize {
        widen_u32_to_usize(self.0.get() - 1)
    }
}

impl GridLevel {
    pub(super) fn new(extent: PixelExtent, cell_side: CellSide) -> Result<Self, GpuDrawError> {
        let columns_u32 = cell_side.div_ceil(extent.width());
        let rows_u32 = cell_side.div_ceil(extent.height());
        let words_per_row = columns_u32.div_ceil(u64::BITS);
        let word_count =
            widen_u32_to_usize(words_per_row.checked_mul(rows_u32).ok_or_else(too_many)?);
        let columns = widen_u32_to_usize(columns_u32);
        let rows = widen_u32_to_usize(rows_u32);
        let cell_count = columns.checked_mul(rows).ok_or_else(too_many)?;
        Ok(Self {
            cell_side,
            columns,
            words_per_row,
            max_run: None,
            bounds: None,
            row_max_run: vec![None; rows],
            touched_rows: Vec::new(),
            occupied: vec![0; word_count],
            word_max_run: vec![None; word_count],
            touched_words: Vec::new(),
            heads: vec![None; cell_count],
        })
    }

    pub(super) fn cells_of(&self, pixels: PixelBox) -> (Range<u32>, Range<u32>) {
        let rows = self.cell_side.div_floor(pixels.top)..self.cell_side.div_ceil(pixels.bottom);
        let columns = self.cell_side.div_floor(pixels.left)..self.cell_side.div_ceil(pixels.right);
        (rows, columns)
    }

    pub(super) fn cell_count(&self, pixels: PixelBox) -> u64 {
        let (rows, columns) = self.cells_of(pixels);
        u64::from(rows.end.saturating_sub(rows.start))
            * u64::from(columns.end.saturating_sub(columns.start))
    }

    pub(super) fn union_is_cheaper(
        &self,
        clipped_union: PixelBox,
        level_bounds: PixelBox,
        boxes: &[PixelBox],
    ) -> bool {
        let union_cells = self.cell_count(clipped_union);
        let mut sum_box_cells = 0_u64;
        for &query_box in boxes {
            let Some(clipped) = query_box.intersection(level_bounds) else {
                continue;
            };
            sum_box_cells = sum_box_cells.saturating_add(self.cell_count(clipped));
            if sum_box_cells >= union_cells {
                return true;
            }
        }
        union_cells <= sum_box_cells
    }

    pub(super) fn row_slices(&self, row: usize, span: ColumnWordSpan) -> Option<RowSlices<'_>> {
        let words_per_row = widen_u32_to_usize(self.words_per_row);
        let row_word = row.checked_mul(words_per_row)?;
        let word_start = row_word.checked_add(span.word_start)?;
        let word_end = row_word.checked_add(span.word_end)?;
        let row_cell = row.checked_mul(self.columns)?;
        let row_cell_end = row_cell.checked_add(self.columns)?;
        Some(RowSlices {
            occupied: self.occupied.get(word_start..word_end)?,
            word_max: self.word_max_run.get(word_start..word_end)?,
            heads: self.heads.get(row_cell..row_cell_end)?,
        })
    }

    pub(super) fn insert_cell(
        &mut self,
        slot: CellSlot,
        pixels: PixelBox,
        run: RunStamp,
        links: &mut Vec<CellLink>,
    ) -> Result<(), GpuDrawError> {
        let word_index = widen_u32_to_usize(slot.word);
        let occupied = self.occupied.get_mut(word_index).ok_or_else(too_many)?;
        let word_max = self.word_max_run.get_mut(word_index).ok_or_else(too_many)?;
        let head = self.heads.get_mut(slot.cell).ok_or_else(too_many)?;
        let previous = *occupied;
        if previous & slot.bit != 0
            && let Some(existing) = head.and_then(|id| links.get_mut(id.link()))
            && existing.run == run
        {
            if existing.pixels.encloses(pixels) {
                return Ok(());
            }
            if pixels.encloses(existing.pixels) {
                existing.pixels = pixels;
                return Ok(());
            }
        }
        let link = LinkId::of(links.len())?;
        if previous == 0 {
            self.touched_words.push(slot.word);
            *word_max = Some(run);
        } else {
            *word_max = (*word_max).max(Some(run));
        }
        let next = if previous & slot.bit == 0 {
            *occupied = previous | slot.bit;
            None
        } else {
            *head
        };
        *head = Some(link);
        let tail_max_run = next
            .and_then(|prev| links.get(prev.link()))
            .map_or(run, |entry| entry.tail_max_run.max(run));
        links.push(CellLink {
            pixels,
            next,
            run,
            tail_max_run,
        });
        Ok(())
    }

    pub(super) fn clear(&mut self) {
        if self.max_run.take().is_some() {
            self.bounds = None;
            for row in self.touched_rows.drain(..) {
                if let Some(slot) = self.row_max_run.get_mut(widen_u32_to_usize(row)) {
                    *slot = None;
                }
            }
            for word in self.touched_words.drain(..) {
                if let Some(slot) = self.occupied.get_mut(widen_u32_to_usize(word)) {
                    *slot = 0;
                }
            }
        }
    }
}
