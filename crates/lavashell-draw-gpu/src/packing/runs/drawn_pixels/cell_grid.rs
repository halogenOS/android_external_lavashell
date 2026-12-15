// SPDX-License-Identifier: GPL-3.0-only
mod level;

use super::{CellSide, PixelBox, PixelBoxQuery, RunQueryBounds, too_many};
use crate::error::GpuDrawError;
use lavashell_draw::{PixelExtent, widen_u32_to_usize};
use level::{
    CellLink, CellSlot, ColumnWordSpan, GridLevel, RunStamp, WORD_BITS, WORD_MASK, WORD_SHIFT,
};
use std::ops::{ControlFlow, Range};

#[derive(Debug)]
pub(super) struct CellGrid {
    extent: PixelExtent,
    levels: Vec<GridLevel>,
    start_level: u32,
    occupied_levels: u32,
    links: Vec<CellLink>,
    added: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueryExit {
    Continue,
    Word,
    Row,
    Level,
    Stop,
}

#[derive(Clone, Copy)]
struct QueryCaps {
    stop_at: RunStamp,
    level_max: Option<RunStamp>,
    row_max: Option<RunStamp>,
    word_max: Option<RunStamp>,
}

impl QueryCaps {
    fn exit_for(self, found: RunStamp, threshold: Option<RunStamp>) -> QueryExit {
        if found >= self.stop_at {
            QueryExit::Stop
        } else if self.level_max <= threshold {
            QueryExit::Level
        } else if self.row_max <= threshold {
            QueryExit::Row
        } else if self.word_max <= threshold {
            QueryExit::Word
        } else {
            QueryExit::Continue
        }
    }
}

trait LevelQuery {
    const SUPPORTS_INTERIOR: bool;
    fn interior_rows(&self) -> Range<usize>;
    fn interior_cols(&self) -> Range<usize>;
    fn overlaps(&self, entry: PixelBox) -> bool;
}

struct SingleBoxQuery {
    pixels: PixelBox,
    inner_rows: Range<usize>,
    inner_cols: Range<usize>,
}

impl SingleBoxQuery {
    fn new(cell_side: CellSide, pixels: PixelBox) -> Self {
        Self {
            pixels,
            inner_rows: widen_u32_to_usize(cell_side.div_ceil(pixels.top))
                ..widen_u32_to_usize(cell_side.div_floor(pixels.bottom)),
            inner_cols: widen_u32_to_usize(cell_side.div_ceil(pixels.left))
                ..widen_u32_to_usize(cell_side.div_floor(pixels.right)),
        }
    }
}

impl LevelQuery for SingleBoxQuery {
    const SUPPORTS_INTERIOR: bool = true;

    fn interior_rows(&self) -> Range<usize> {
        self.inner_rows.clone()
    }

    fn interior_cols(&self) -> Range<usize> {
        self.inner_cols.clone()
    }

    fn overlaps(&self, entry: PixelBox) -> bool {
        entry.overlaps(self.pixels)
    }
}

struct MultiBoxQuery<'boxes> {
    boxes: &'boxes [PixelBox],
    clipped_union: PixelBox,
}

impl LevelQuery for MultiBoxQuery<'_> {
    const SUPPORTS_INTERIOR: bool = false;

    fn interior_rows(&self) -> Range<usize> {
        0..0
    }

    fn interior_cols(&self) -> Range<usize> {
        0..0
    }

    fn overlaps(&self, entry: PixelBox) -> bool {
        entry.overlaps(self.clipped_union)
            && self
                .boxes
                .iter()
                .any(|&box_query| entry.overlaps(box_query))
    }
}

fn level_holding_index(levels: &[GridLevel], pixels: PixelBox) -> Option<usize> {
    let finest_shift = levels.first()?.cell_side.shift;
    let last_index = levels.len().checked_sub(1)?;
    let needed_shift = pixels.longest_side().saturating_sub(1).bit_width();
    let offset = needed_shift.saturating_sub(finest_shift);
    Some(widen_u32_to_usize(offset).min(last_index))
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
            occupied_levels: 0,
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
            let prepended = u32::try_from(extra.len()).ok().ok_or_else(too_many)?;
            extra.append(&mut self.levels);
            self.levels = extra;
            self.start_level = 0;
            self.occupied_levels = self
                .occupied_levels
                .checked_shl(prepended)
                .ok_or_else(too_many)?;
        } else {
            let last_level = self.levels.last().map_or(0, |last| {
                last.cell_side.shift.saturating_sub(existing_finest.shift)
            });
            let requested = finest_cell_side
                .shift
                .saturating_sub(existing_finest.shift)
                .min(last_level);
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
        let start_level = widen_u32_to_usize(self.start_level);
        let Some(active) = self.levels.get(start_level..) else {
            return Ok(());
        };
        let Some(relative_level) = level_holding_index(active, pixels) else {
            return Ok(());
        };
        let level_index = start_level
            .checked_add(relative_level)
            .ok_or_else(too_many)?;
        let level_bit = u32::try_from(level_index)
            .ok()
            .and_then(|shift| 1_u32.checked_shl(shift))
            .ok_or_else(too_many)?;
        let Some(level) = self.levels.get_mut(level_index) else {
            return Ok(());
        };
        let (rows, columns) = level.cells_of(pixels);
        level.max_run = level.max_run.max(Some(stamp));
        level.bounds = Some(match level.bounds {
            Some(bounds) => bounds.union(pixels),
            None => pixels,
        });
        self.occupied_levels |= level_bit;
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
        let mut occupied = self.occupied_levels & (u32::MAX << self.start_level);
        while occupied != 0 {
            let bit = (u32::BITS - 1) - occupied.leading_zeros();
            occupied &= !(1_u32 << bit);
            let Some(level) = self.levels.get(widen_u32_to_usize(bit)) else {
                continue;
            };
            if level.max_run <= threshold {
                continue;
            }
            let Some(level_bounds) = level.bounds else {
                continue;
            };
            let Some(clipped_union) = query.union().intersection(level_bounds) else {
                continue;
            };
            let flow = match query.boxes() {
                &[pixels] => {
                    let single = SingleBoxQuery::new(level.cell_side, pixels);
                    self.query_level(level, clipped_union, &single, stop_at, &mut threshold)
                }
                boxes if level.union_is_cheaper(clipped_union, level_bounds, boxes) => {
                    let many = MultiBoxQuery {
                        boxes,
                        clipped_union,
                    };
                    self.query_level(level, clipped_union, &many, stop_at, &mut threshold)
                }
                boxes => {
                    let mut flow = ControlFlow::Continue(());
                    for &pixels in boxes {
                        if level.max_run <= threshold {
                            break;
                        }
                        let Some(clipped) = pixels.intersection(level_bounds) else {
                            continue;
                        };
                        let single = SingleBoxQuery::new(level.cell_side, pixels);
                        flow = self.query_level(level, clipped, &single, stop_at, &mut threshold);
                        if flow.is_break() {
                            break;
                        }
                    }
                    flow
                }
            };
            if flow.is_break() {
                return found_better(threshold, after);
            }
        }
        found_better(threshold, after)
    }

    fn query_level<Q: LevelQuery>(
        &self,
        level: &GridLevel,
        clipped: PixelBox,
        query: &Q,
        stop_at: RunStamp,
        threshold: &mut Option<RunStamp>,
    ) -> ControlFlow<()> {
        let (rows, columns) = level.cells_of(clipped);
        let words_per_row = widen_u32_to_usize(level.words_per_row);
        let Some(span) = ColumnWordSpan::from_columns(columns, level.columns, words_per_row) else {
            return ControlFlow::Continue(());
        };
        let row_start = widen_u32_to_usize(rows.start);
        let row_end = widen_u32_to_usize(rows.end).min(level.row_max_run.len());
        let Some(row_max_slice) = level.row_max_run.get(row_start..row_end) else {
            return ControlFlow::Continue(());
        };
        let inner_rows = query.interior_rows();
        let inner_cols = query.interior_cols();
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
            let row_interior =
                Q::SUPPORTS_INTERIOR && row >= inner_rows.start && row < inner_rows.end;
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
                let word_col_end = first.saturating_add(WORD_BITS).min(level.columns);
                if row_interior
                    && first < word_col_end
                    && first >= inner_cols.start
                    && word_col_end <= inner_cols.end
                {
                    *threshold = word_max;
                    if word_max >= Some(stop_at) {
                        return ControlFlow::Break(());
                    }
                    if level.max_run <= *threshold {
                        break 'level;
                    }
                    if row_max <= *threshold {
                        continue 'level;
                    }
                    continue;
                }
                let caps = QueryCaps {
                    stop_at,
                    level_max: level.max_run,
                    row_max,
                    word_max,
                };
                'word: while word != 0 {
                    let Some(cell) = first.checked_add(widen_u32_to_usize(word.trailing_zeros()))
                    else {
                        break;
                    };
                    word &= word - 1;
                    let link = slices.heads.get(cell).copied().flatten();
                    let exit = if row_interior && cell >= inner_cols.start && cell < inner_cols.end
                    {
                        if let Some(entry) = link.and_then(|id| self.links.get(id.link()))
                            && Some(entry.tail_max_run) > *threshold
                        {
                            *threshold = Some(entry.tail_max_run);
                            caps.exit_for(entry.tail_max_run, *threshold)
                        } else {
                            QueryExit::Continue
                        }
                    } else {
                        self.query_cell_chain(link, query, caps, threshold)
                    };
                    match exit {
                        QueryExit::Stop => return ControlFlow::Break(()),
                        QueryExit::Level => break 'level,
                        QueryExit::Row => continue 'level,
                        QueryExit::Word => break 'word,
                        QueryExit::Continue => {}
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    fn query_cell_chain<Q: LevelQuery>(
        &self,
        mut link: Option<level::LinkId>,
        query: &Q,
        caps: QueryCaps,
        threshold: &mut Option<RunStamp>,
    ) -> QueryExit {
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
            if query.overlaps(entry.pixels) {
                *threshold = Some(entry.run);
                let exit = caps.exit_for(entry.run, *threshold);
                if exit != QueryExit::Continue {
                    return exit;
                }
                if entry.run == entry.tail_max_run {
                    break;
                }
            }
        }
        QueryExit::Continue
    }

    pub(super) fn clear(&mut self) {
        let mut occupied = self.occupied_levels;
        self.occupied_levels = 0;
        while occupied != 0 {
            let index = widen_u32_to_usize(occupied.trailing_zeros());
            occupied &= occupied - 1;
            if let Some(level) = self.levels.get_mut(index) {
                level.clear();
            }
        }
        self.links.clear();
        self.added = 0;
    }
}

#[cfg(test)]
mod tests;
