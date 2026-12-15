// SPDX-License-Identifier: GPL-3.0-only
use super::{CellSide, PixelBox, PixelBoxQuery, RunQueryBounds, too_many};
use crate::error::{CountedValue, GpuDrawError};
use lavashell_draw::{PixelExtent, widen_u32_to_usize};
use std::num::NonZeroU32;
use std::ops::{ControlFlow, Range};

const WORD_SHIFT: u32 = u64::BITS.trailing_zeros();
const WORD_BITS: usize = 1_usize << WORD_SHIFT;
const WORD_MASK: usize = WORD_BITS - 1;

#[derive(Debug)]
pub(super) struct CellGrid {
    extent: PixelExtent,
    levels: Vec<GridLevel>,
    start_level: usize,
    links: Vec<CellLink>,
    added: usize,
}

#[derive(Debug)]
struct GridLevel {
    cell_side: CellSide,
    columns: usize,
    words_per_row: u32,
    max_run: Option<RunStamp>,
    bounds: Option<PixelBox>,
    row_max_run: Vec<Option<RunStamp>>,
    touched_rows: Vec<u32>,
    occupied: Vec<u64>,
    word_max_run: Vec<Option<RunStamp>>,
    touched_words: Vec<u32>,
    heads: Vec<Option<LinkId>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RunStamp(NonZeroU32);

#[derive(Clone, Copy, Debug)]
struct LinkId(NonZeroU32);

#[derive(Clone, Copy, Debug)]
struct CellLink {
    pixels: PixelBox,
    next: Option<LinkId>,
    run: RunStamp,
    tail_max_run: RunStamp,
}

#[derive(Clone, Copy, Debug)]
struct CellSlot {
    cell: usize,
    word: u32,
    bit: u64,
}

struct RowSlices<'level> {
    occupied: &'level [u64],
    word_max: &'level [Option<RunStamp>],
    heads: &'level [Option<LinkId>],
}

#[derive(Clone, Copy, Debug)]
struct ColumnWordSpan {
    word_start: usize,
    word_end: usize,
    first_mask: u64,
    last_mask: u64,
    single_mask: u64,
}

impl ColumnWordSpan {
    fn from_columns(columns: Range<u32>, max_columns: usize, words_per_row: usize) -> Option<Self> {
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

    const fn mask_for(self, word_offset: usize) -> u64 {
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

fn level_holding_mut(levels: &mut [GridLevel], pixels: PixelBox) -> Option<&mut GridLevel> {
    let finest_shift = levels.first()?.cell_side.shift;
    let last_index = levels.len().checked_sub(1)?;
    let needed_shift = pixels.longest_side().saturating_sub(1).bit_width();
    let offset = needed_shift.saturating_sub(finest_shift);
    let index = widen_u32_to_usize(offset).min(last_index);
    levels.get_mut(index)
}

impl RunStamp {
    const MAX: Self = Self(NonZeroU32::MAX);

    fn try_from_run(run: usize) -> Option<Self> {
        let run = u32::try_from(run).ok()?;
        NonZeroU32::MIN.checked_add(run).map(Self)
    }

    fn of(run: usize) -> Result<Self, GpuDrawError> {
        Self::try_from_run(run).ok_or(GpuDrawError::TooLarge {
            value: CountedValue::DrawnRuns,
        })
    }

    fn clamp_from(run: usize) -> Self {
        Self::try_from_run(run).unwrap_or(Self::MAX)
    }

    const fn run(self) -> usize {
        widen_u32_to_usize(self.0.get() - 1)
    }
}

fn found_better(threshold: Option<RunStamp>, after: Option<RunStamp>) -> Option<usize> {
    threshold
        .filter(|&found| Some(found) > after)
        .map(RunStamp::run)
}

const fn extent_box(extent: PixelExtent) -> PixelBox {
    PixelBox {
        left: 0,
        right: extent.width(),
        top: 0,
        bottom: extent.height(),
    }
}

impl LinkId {
    fn of(link: usize) -> Result<Self, GpuDrawError> {
        (u32::try_from(link).ok())
            .and_then(|link| NonZeroU32::MIN.checked_add(link))
            .map(Self)
            .ok_or_else(too_many)
    }

    const fn link(self) -> usize {
        widen_u32_to_usize(self.0.get() - 1)
    }
}

impl CellGrid {
    pub(super) fn new(
        extent: PixelExtent,
        finest_cell_side: CellSide,
    ) -> Result<Self, GpuDrawError> {
        let longest = extent.width().max(extent.height());
        let levels = std::iter::successors(Some(finest_cell_side), |side| {
            (side.get() < longest).then(|| side.doubled())?
        })
        .map(|cell_side| GridLevel::new(extent, cell_side))
        .collect::<Result<_, _>>()?;
        Ok(Self {
            extent,
            levels,
            start_level: 0,
            links: Vec::new(),
            added: 0,
        })
    }

    pub(super) const fn extent(&self) -> PixelExtent {
        self.extent
    }

    pub(super) fn ensure_finest(&mut self, finest_cell_side: CellSide) -> Result<(), GpuDrawError> {
        let Some(existing_finest) = self.levels.first().map(|level| level.cell_side) else {
            return Ok(());
        };
        if finest_cell_side.shift < existing_finest.shift {
            let mut extra = std::iter::successors(Some(finest_cell_side), |side| {
                side.doubled()
                    .filter(|next| next.shift < existing_finest.shift)
            })
            .map(|cell_side| GridLevel::new(self.extent, cell_side))
            .collect::<Result<Vec<_>, _>>()?;
            extra.append(&mut self.levels);
            self.levels = extra;
            self.start_level = 0;
        } else {
            let requested =
                widen_u32_to_usize(finest_cell_side.shift.saturating_sub(existing_finest.shift))
                    .min(self.levels.len().saturating_sub(1));
            self.start_level = if self.added == 0 {
                requested
            } else {
                self.start_level.min(requested)
            };
        }
        Ok(())
    }

    pub(super) fn sync_from(&mut self, drawn: &[(PixelBox, usize)]) -> Result<(), GpuDrawError> {
        let Some(pending) = drawn.get(self.added..) else {
            return Ok(());
        };
        for &(pixels, run) in pending {
            self.insert(pixels, run)?;
            self.added = self.added.checked_add(1).ok_or_else(too_many)?;
        }
        Ok(())
    }

    fn insert(&mut self, pixels: PixelBox, run: usize) -> Result<(), GpuDrawError> {
        let stamp = RunStamp::of(run)?;
        let Some(pixels) = pixels.intersection(extent_box(self.extent)) else {
            return Ok(());
        };
        let Some(active) = self.levels.get_mut(self.start_level..) else {
            return Ok(());
        };
        let Some(level) = level_holding_mut(active, pixels) else {
            return Ok(());
        };
        let (rows, columns) = level.cells_of(pixels);
        level.max_run = level.max_run.max(Some(stamp));
        level.bounds = Some(match level.bounds {
            Some(bounds) => bounds.union(pixels),
            None => pixels,
        });
        for row in rows {
            let row_index = widen_u32_to_usize(row);
            let Some(row_slot) = level.row_max_run.get_mut(row_index) else {
                break;
            };
            match row_slot {
                Some(max_run) => *max_run = (*max_run).max(stamp),
                slot @ None => {
                    *slot = Some(stamp);
                    level.touched_rows.push(row);
                }
            }
            let row_cell = row_index.checked_mul(level.columns).ok_or_else(too_many)?;
            let row_word = row.checked_mul(level.words_per_row).ok_or_else(too_many)?;
            for column in columns.clone() {
                let slot = CellSlot {
                    cell: row_cell
                        .checked_add(widen_u32_to_usize(column))
                        .ok_or_else(too_many)?,
                    word: row_word
                        .checked_add(column >> WORD_SHIFT)
                        .ok_or_else(too_many)?,
                    bit: 1_u64 << (widen_u32_to_usize(column) & WORD_MASK),
                };
                level.insert_cell(slot, pixels, stamp, &mut self.links)?;
            }
        }
        Ok(())
    }

    pub(super) fn last_run_over_many(
        &self,
        query: PixelBoxQuery<'_>,
        bounds: RunQueryBounds,
    ) -> Option<usize> {
        let after = match bounds.after {
            None => None,
            Some(after) => Some(RunStamp::try_from_run(after)?),
        };
        let mut threshold = after;
        let stop_at = RunStamp::clamp_from(bounds.stop_at);
        let active_levels = self.levels.get(self.start_level..)?;
        for level in active_levels.iter().rev() {
            if level.max_run <= threshold {
                continue;
            }
            let Some(level_bounds) = level.bounds else {
                continue;
            };
            if !level_bounds.overlaps(query.union()) {
                continue;
            }
            for &pixels in query.boxes() {
                let Some(clipped) = pixels.intersection(level_bounds) else {
                    continue;
                };
                if self
                    .query_level(level, clipped, stop_at, &mut threshold)
                    .is_break()
                {
                    return found_better(threshold, after);
                }
                if level.max_run <= threshold {
                    break;
                }
            }
        }
        found_better(threshold, after)
    }

    fn query_level(
        &self,
        level: &GridLevel,
        pixels: PixelBox,
        stop_at: RunStamp,
        threshold: &mut Option<RunStamp>,
    ) -> ControlFlow<()> {
        let (rows, columns) = level.cells_of(pixels);
        let words_per_row = widen_u32_to_usize(level.words_per_row);
        let Some(span) = ColumnWordSpan::from_columns(columns, level.columns, words_per_row) else {
            return ControlFlow::Continue(());
        };
        let row_start = widen_u32_to_usize(rows.start);
        let row_end = widen_u32_to_usize(rows.end).min(level.row_max_run.len());
        let Some(row_max_slice) = level.row_max_run.get(row_start..row_end) else {
            return ControlFlow::Continue(());
        };
        'level: for (row_offset, &row_max) in row_max_slice.iter().enumerate() {
            if row_max <= *threshold {
                continue;
            }
            let Some(row) = row_start.checked_add(row_offset) else {
                break;
            };
            let Some(slices) = level.row_slices(row, span) else {
                break;
            };
            for (word_offset, (&occupied_word, &word_max)) in
                slices.occupied.iter().zip(slices.word_max).enumerate()
            {
                let mut word = occupied_word & span.mask_for(word_offset);
                if word == 0 || word_max <= *threshold {
                    continue;
                }
                let Some(first) = span
                    .word_start
                    .checked_add(word_offset)
                    .and_then(|word_index| word_index.checked_mul(WORD_BITS))
                else {
                    break;
                };
                'word: while word != 0 {
                    let Some(cell) = first.checked_add(widen_u32_to_usize(word.trailing_zeros()))
                    else {
                        break;
                    };
                    word &= word - 1;
                    let mut link = slices.heads.get(cell).copied().flatten();
                    while let Some(id) = link {
                        let Some(&entry) = self.links.get(id.link()) else {
                            break;
                        };
                        if Some(entry.tail_max_run) <= *threshold {
                            break;
                        }
                        link = entry.next;
                        if Some(entry.run) <= *threshold {
                            continue;
                        }
                        if entry.pixels.overlaps(pixels) {
                            *threshold = Some(entry.run);
                            if entry.run >= stop_at {
                                return ControlFlow::Break(());
                            }
                            if level.max_run <= *threshold {
                                break 'level;
                            }
                            if row_max <= *threshold {
                                continue 'level;
                            }
                            if word_max <= *threshold {
                                break 'word;
                            }
                            if entry.run == entry.tail_max_run {
                                break;
                            }
                        }
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    pub(super) fn clear(&mut self) {
        for level in &mut self.levels {
            if level.max_run.take().is_some() {
                level.bounds = None;
                for row in level.touched_rows.drain(..) {
                    if let Some(slot) = level.row_max_run.get_mut(widen_u32_to_usize(row)) {
                        *slot = None;
                    }
                }
                for word in level.touched_words.drain(..) {
                    if let Some(slot) = level.occupied.get_mut(widen_u32_to_usize(word)) {
                        *slot = 0;
                    }
                }
            }
        }
        self.links.clear();
        self.added = 0;
    }
}

impl GridLevel {
    fn new(extent: PixelExtent, cell_side: CellSide) -> Result<Self, GpuDrawError> {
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

    fn cells_of(&self, pixels: PixelBox) -> (Range<u32>, Range<u32>) {
        let rows = self.cell_side.div_floor(pixels.top)..self.cell_side.div_ceil(pixels.bottom);
        let columns = self.cell_side.div_floor(pixels.left)..self.cell_side.div_ceil(pixels.right);
        (rows, columns)
    }

    fn row_slices(&self, row: usize, span: ColumnWordSpan) -> Option<RowSlices<'_>> {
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

    fn insert_cell(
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
            && let Some(existing) = head.and_then(|id| links.get(id.link()))
            && existing.run == run
            && existing.pixels.encloses(pixels)
        {
            return Ok(());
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
}

#[cfg(test)]
mod tests;
