// SPDX-License-Identifier: GPL-3.0-only
use super::super::{CellSide, DetailSpan, PixelBox, too_many};
use crate::error::{CountedValue, GpuDrawError};
use lavashell_draw::{PixelExtent, widen_u32_to_usize};
use std::num::NonZeroU32;
use std::ops::Range;

const WORD_SHIFT: u32 = u64::BITS.trailing_zeros();
pub(super) const WORD_BITS: usize = 1_usize << WORD_SHIFT;
const WORD_MASK: usize = WORD_BITS - 1;

#[derive(Debug)]
pub(super) struct GridLevel {
    pub(super) cell_side: CellSide,
    pub(super) columns: usize,
    pub(super) words_per_row: u32,
    pub(super) max_run: Option<RunStamp>,
    pub(super) bounds: Option<PixelBox>,
    pub(super) has_multi_box: bool,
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
    pub(super) detail: Option<DetailSpan>,
    pub(super) next: Option<LinkId>,
    pub(super) run: RunStamp,
    pub(super) tail_max_run: RunStamp,
}

pub(super) struct QueryRows<'level> {
    pub(super) row_max: &'level [Option<RunStamp>],
    pub(super) occupied: &'level [u64],
    pub(super) word_max: &'level [Option<RunStamp>],
    pub(super) heads: &'level [Option<LinkId>],
}

#[derive(Clone, Copy)]
struct RowInsert {
    row: u32,
    row_word_start: u32,
    span_col_base: usize,
    col_start: usize,
    col_end: usize,
    span: ColumnWordSpan,
    cell_side: CellSide,
    extent: PixelExtent,
    pixels: PixelBox,
    detail: Option<DetailSpan>,
    run: RunStamp,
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

impl RowInsert {
    fn cell_box(&self, col: u32) -> PixelBox {
        let side = self.cell_side.get();
        let left = col << self.cell_side.shift;
        let top = self.row << self.cell_side.shift;
        PixelBox {
            left,
            right: left.saturating_add(side).min(self.extent.width()),
            top,
            bottom: top.saturating_add(side).min(self.extent.height()),
        }
    }

    fn insert_existing_cell(
        &self,
        col: u32,
        head: &mut Option<LinkId>,
        links: &mut Vec<CellLink>,
    ) -> Result<(), GpuDrawError> {
        if let Some(existing) = head.and_then(|id| links.get_mut(id.link()))
            && existing.run == self.run
        {
            if existing.detail.is_none()
                && (existing.pixels.encloses(self.pixels)
                    || existing.pixels.encloses(self.cell_box(col)))
            {
                return Ok(());
            }
            if self.detail.is_none() && self.pixels.encloses(existing.pixels) {
                existing.pixels = self.pixels;
                existing.detail = None;
                return Ok(());
            }
        }
        let link = LinkId::of(links.len())?;
        let next = *head;
        *head = Some(link);
        let tail_max_run = next
            .and_then(|prev| links.get(prev.link()))
            .map_or(self.run, |entry| entry.tail_max_run.max(self.run));
        links.push(CellLink {
            pixels: self.pixels,
            detail: self.detail,
            next,
            run: self.run,
            tail_max_run,
        });
        Ok(())
    }

    fn apply(
        &self,
        occupied_span: &mut [u64],
        word_max_span: &mut [Option<RunStamp>],
        heads_row: &mut [Option<LinkId>],
        touched_words: &mut Vec<u32>,
        links: &mut Vec<CellLink>,
    ) -> Result<(), GpuDrawError> {
        let mut word_u32 = self.row_word_start;
        let mut word_col_start = self.span_col_base;
        for (word_offset, (occupied, word_max)) in occupied_span
            .iter_mut()
            .zip(word_max_span.iter_mut())
            .enumerate()
        {
            let word_mask = self.span.mask_for(word_offset);
            let c_start = self.col_start.max(word_col_start);
            let c_end = self.col_end.min(word_col_start.saturating_add(WORD_BITS));
            let heads = heads_row.get_mut(c_start..c_end).ok_or_else(too_many)?;
            let previous = *occupied;
            if previous & word_mask == 0 {
                links.reserve(heads.len());
                for head in heads {
                    let link = LinkId::of(links.len())?;
                    *head = Some(link);
                    links.push(CellLink {
                        pixels: self.pixels,
                        detail: self.detail,
                        next: None,
                        run: self.run,
                        tail_max_run: self.run,
                    });
                }
            } else {
                let mut col_u32 = u32::try_from(c_start).ok().ok_or_else(too_many)?;
                let mut bit = 1_u64 << (c_start & WORD_MASK);
                for head in heads {
                    if previous & bit == 0 {
                        let link = LinkId::of(links.len())?;
                        *head = Some(link);
                        links.push(CellLink {
                            pixels: self.pixels,
                            detail: self.detail,
                            next: None,
                            run: self.run,
                            tail_max_run: self.run,
                        });
                    } else {
                        self.insert_existing_cell(col_u32, head, links)?;
                    }
                    bit = bit.rotate_left(1);
                    col_u32 = col_u32.saturating_add(1);
                }
            }
            if previous == 0 {
                touched_words.push(word_u32);
                *word_max = Some(self.run);
            } else {
                *word_max = (*word_max).max(Some(self.run));
            }
            *occupied = previous | word_mask;
            word_u32 = word_u32.saturating_add(1);
            word_col_start = word_col_start.saturating_add(WORD_BITS);
        }
        Ok(())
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
            has_multi_box: false,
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

    pub(super) fn query_rows(&self, rows: Range<u32>) -> Option<QueryRows<'_>> {
        let row_start = widen_u32_to_usize(rows.start);
        let row_end = widen_u32_to_usize(rows.end).min(self.row_max_run.len());
        let row_max = self.row_max_run.get(row_start..row_end)?;
        if row_max.is_empty() {
            return None;
        }
        let words_per_row = widen_u32_to_usize(self.words_per_row);
        let word_start = row_start.checked_mul(words_per_row)?;
        let word_end = row_end.checked_mul(words_per_row)?;
        let cell_start = row_start.checked_mul(self.columns)?;
        let cell_end = row_end.checked_mul(self.columns)?;
        Some(QueryRows {
            row_max,
            occupied: self.occupied.get(word_start..word_end)?,
            word_max: self.word_max_run.get(word_start..word_end)?,
            heads: self.heads.get(cell_start..cell_end)?,
        })
    }

    pub(super) fn insert(
        &mut self,
        pixels: PixelBox,
        detail: Option<DetailSpan>,
        run: RunStamp,
        extent: PixelExtent,
        links: &mut Vec<CellLink>,
    ) -> Result<(), GpuDrawError> {
        let (rows, columns) = self.cells_of(pixels);
        let words_per_row = widen_u32_to_usize(self.words_per_row);
        let Some(span) = ColumnWordSpan::from_columns(columns.clone(), self.columns, words_per_row)
        else {
            return Ok(());
        };
        let row_start = widen_u32_to_usize(rows.start);
        let row_end = widen_u32_to_usize(rows.end).min(self.row_max_run.len());
        let Some(row_max_slice) = self.row_max_run.get_mut(row_start..row_end) else {
            return Ok(());
        };
        if row_max_slice.is_empty() {
            return Ok(());
        }
        if detail.is_some() {
            self.has_multi_box = true;
        }
        let col_start = widen_u32_to_usize(columns.start);
        let col_end = widen_u32_to_usize(columns.end).min(self.columns);
        let word_slice_start = row_start.checked_mul(words_per_row).ok_or_else(too_many)?;
        let word_slice_end = row_end.checked_mul(words_per_row).ok_or_else(too_many)?;
        let cell_slice_start = row_start.checked_mul(self.columns).ok_or_else(too_many)?;
        let cell_slice_end = row_end.checked_mul(self.columns).ok_or_else(too_many)?;
        let occupied_rows = self
            .occupied
            .get_mut(word_slice_start..word_slice_end)
            .ok_or_else(too_many)?;
        let word_max_rows = self
            .word_max_run
            .get_mut(word_slice_start..word_slice_end)
            .ok_or_else(too_many)?;
        let head_rows = self
            .heads
            .get_mut(cell_slice_start..cell_slice_end)
            .ok_or_else(too_many)?;
        let span_col_base = span
            .word_start
            .checked_mul(WORD_BITS)
            .ok_or_else(too_many)?;
        let span_word_start_u32 = u32::try_from(span.word_start).ok().ok_or_else(too_many)?;
        let mut row_word_start = u32::try_from(word_slice_start)
            .ok()
            .and_then(|base| base.checked_add(span_word_start_u32))
            .ok_or_else(too_many)?;
        let cell_side = self.cell_side;
        let touched_rows = &mut self.touched_rows;
        let touched_words = &mut self.touched_words;
        let mut row_u32 = rows.start;
        for (((row_slot, occupied_row), word_max_row), heads_row) in row_max_slice
            .iter_mut()
            .zip(occupied_rows.chunks_exact_mut(words_per_row))
            .zip(word_max_rows.chunks_exact_mut(words_per_row))
            .zip(head_rows.chunks_exact_mut(self.columns))
        {
            match row_slot {
                Some(max_run) => *max_run = (*max_run).max(run),
                slot @ None => {
                    *slot = Some(run);
                    touched_rows.push(row_u32);
                }
            }
            let occupied_span = occupied_row
                .get_mut(span.word_start..span.word_end)
                .ok_or_else(too_many)?;
            let word_max_span = word_max_row
                .get_mut(span.word_start..span.word_end)
                .ok_or_else(too_many)?;
            RowInsert {
                row: row_u32,
                row_word_start,
                span_col_base,
                col_start,
                col_end,
                span,
                cell_side,
                extent,
                pixels,
                detail,
                run,
            }
            .apply(
                occupied_span,
                word_max_span,
                heads_row,
                touched_words,
                links,
            )?;
            row_u32 = row_u32.saturating_add(1);
            row_word_start = row_word_start.saturating_add(self.words_per_row);
        }
        Ok(())
    }

    pub(super) fn clear(&mut self) {
        if self.max_run.take().is_some() {
            self.bounds = None;
            self.has_multi_box = false;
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
