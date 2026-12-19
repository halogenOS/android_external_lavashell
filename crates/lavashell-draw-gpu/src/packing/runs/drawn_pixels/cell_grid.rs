// SPDX-License-Identifier: GPL-3.0-only
mod level;

use super::{CellSide, DetailSpan, DrawnEntry, PixelBox, PixelBoxQuery, RunQueryBounds, too_many};
use crate::error::GpuDrawError;
use lavashell_draw::{PixelExtent, widen_u32_to_usize};
use level::{CellLink, ColumnWordSpan, GridLevel, LinkId, RunStamp, WORD_BITS};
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
    fn exit_for(self, found: RunStamp) -> QueryExit {
        let threshold = Some(found);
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
    fn overlaps(&self, bounds: PixelBox, detail: Option<DetailSpan>) -> bool;
}

struct SingleBoxQuery<'boxes, const INTERIOR: bool> {
    pixels: PixelBox,
    multi_boxes: &'boxes [PixelBox],
    inner_rows: Range<usize>,
    inner_cols: Range<usize>,
}

impl<'boxes, const INTERIOR: bool> SingleBoxQuery<'boxes, INTERIOR> {
    fn new(cell_side: CellSide, pixels: PixelBox, multi_boxes: &'boxes [PixelBox]) -> Self {
        let (inner_rows, inner_cols) = if INTERIOR {
            (
                widen_u32_to_usize(cell_side.div_ceil(pixels.top))
                    ..widen_u32_to_usize(cell_side.div_floor(pixels.bottom)),
                widen_u32_to_usize(cell_side.div_ceil(pixels.left))
                    ..widen_u32_to_usize(cell_side.div_floor(pixels.right)),
            )
        } else {
            (0..0, 0..0)
        };
        Self {
            pixels,
            multi_boxes,
            inner_rows,
            inner_cols,
        }
    }
}

impl<const INTERIOR: bool> LevelQuery for SingleBoxQuery<'_, INTERIOR> {
    const SUPPORTS_INTERIOR: bool = INTERIOR;

    fn interior_rows(&self) -> Range<usize> {
        self.inner_rows.clone()
    }

    fn interior_cols(&self) -> Range<usize> {
        self.inner_cols.clone()
    }

    fn overlaps(&self, bounds: PixelBox, detail: Option<DetailSpan>) -> bool {
        bounds.overlaps(self.pixels)
            && detail.is_none_or(|span| span.overlaps_box(self.multi_boxes, self.pixels))
    }
}

struct MultiBoxQuery<'boxes> {
    boxes: &'boxes [PixelBox],
    multi_boxes: &'boxes [PixelBox],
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

    fn overlaps(&self, bounds: PixelBox, detail: Option<DetailSpan>) -> bool {
        if !bounds.overlaps(self.clipped_union) {
            return false;
        }
        match detail {
            None => self
                .boxes
                .iter()
                .any(|&box_query| bounds.overlaps(box_query)),
            Some(span) => span.overlaps_boxes(self.multi_boxes, self.clipped_union, self.boxes),
        }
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

fn word_interior_mask(first: usize, word_col_end: usize, inner_cols: &Range<usize>) -> u64 {
    if inner_cols.start >= inner_cols.end
        || first >= inner_cols.end
        || word_col_end <= inner_cols.start
    {
        return 0;
    }
    let lo = inner_cols.start.saturating_sub(first);
    let hi = inner_cols.end.saturating_sub(first).min(WORD_BITS);
    let hi_mask = if hi == WORD_BITS {
        u64::MAX
    } else {
        (1_u64 << hi) - 1
    };
    (u64::MAX << lo) & hi_mask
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

    pub(super) fn sync_from(&mut self, drawn: &[DrawnEntry]) -> Result<(), GpuDrawError> {
        let Some(pending) = drawn.get(self.added..) else {
            return Ok(());
        };
        for &entry in pending {
            self.insert(entry.bounds, entry.detail, entry.run)?;
            self.added = self.added.checked_add(1).ok_or_else(too_many)?;
        }
        Ok(())
    }

    fn insert(
        &mut self,
        pixels: PixelBox,
        detail: Option<DetailSpan>,
        run: usize,
    ) -> Result<(), GpuDrawError> {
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
        level.max_run = level.max_run.max(Some(stamp));
        level.bounds = Some(match level.bounds {
            Some(bounds) => bounds.union(pixels),
            None => pixels,
        });
        self.occupied_levels |= level_bit;
        level.insert(pixels, detail, stamp, self.extent, &mut self.links)
    }

    pub(super) fn last_run_over_many(
        &self,
        query: PixelBoxQuery<'_>,
        multi_boxes: &[PixelBox],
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
                &[pixels] => self.query_single_box_level(
                    level,
                    clipped_union,
                    pixels,
                    multi_boxes,
                    stop_at,
                    &mut threshold,
                ),
                boxes if level.union_is_cheaper(clipped_union, level_bounds, boxes) => {
                    let many = MultiBoxQuery {
                        boxes,
                        multi_boxes,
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
                        flow = self.query_single_box_level(
                            level,
                            clipped,
                            pixels,
                            multi_boxes,
                            stop_at,
                            &mut threshold,
                        );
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

    fn query_single_box_level(
        &self,
        level: &GridLevel,
        clipped: PixelBox,
        pixels: PixelBox,
        multi_boxes: &[PixelBox],
        stop_at: RunStamp,
        threshold: &mut Option<RunStamp>,
    ) -> ControlFlow<()> {
        if level.has_multi_box {
            let single = SingleBoxQuery::<false>::new(level.cell_side, pixels, multi_boxes);
            self.query_level(level, clipped, &single, stop_at, threshold)
        } else {
            let single = SingleBoxQuery::<true>::new(level.cell_side, pixels, multi_boxes);
            self.query_level(level, clipped, &single, stop_at, threshold)
        }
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
        let Some(query_rows) = level.query_rows(rows.clone()) else {
            return ControlFlow::Continue(());
        };
        let Some(first_word_col) = span.word_start.checked_mul(WORD_BITS) else {
            return ControlFlow::Continue(());
        };
        let row_start = widen_u32_to_usize(rows.start);
        let inner_rows = query.interior_rows();
        let inner_cols = query.interior_cols();
        'level: for (row_offset, (((&row_max, occupied_row), word_max_row), heads_row)) in
            query_rows
                .row_max
                .iter()
                .zip(query_rows.occupied.chunks_exact(words_per_row))
                .zip(query_rows.word_max.chunks_exact(words_per_row))
                .zip(query_rows.heads.chunks_exact(level.columns))
                .enumerate()
        {
            if row_max <= *threshold {
                continue;
            }
            let Some(occupied_span) = occupied_row.get(span.word_start..span.word_end) else {
                break;
            };
            let Some(word_max_span) = word_max_row.get(span.word_start..span.word_end) else {
                break;
            };
            let Some(heads_from_span) = heads_row.get(first_word_col..) else {
                break;
            };
            let row = row_start + row_offset;
            let row_interior =
                Q::SUPPORTS_INTERIOR && row >= inner_rows.start && row < inner_rows.end;
            let mut first = first_word_col;
            for (word_offset, ((&occupied_word, &word_max), word_heads)) in occupied_span
                .iter()
                .zip(word_max_span)
                .zip(heads_from_span.chunks(WORD_BITS))
                .enumerate()
            {
                let word = occupied_word & span.mask_for(word_offset);
                let word_col_end = first + word_heads.len();
                if word != 0 && word_max > *threshold {
                    if row_interior && first >= inner_cols.start && word_col_end <= inner_cols.end {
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
                    } else {
                        let caps = QueryCaps {
                            stop_at,
                            level_max: level.max_run,
                            row_max,
                            word_max,
                        };
                        let interior_mask = if row_interior {
                            word_interior_mask(first, word_col_end, &inner_cols)
                        } else {
                            0
                        };
                        match self.query_word(
                            word & interior_mask,
                            word & !interior_mask,
                            word_heads,
                            query,
                            caps,
                            threshold,
                        ) {
                            QueryExit::Stop => return ControlFlow::Break(()),
                            QueryExit::Level => break 'level,
                            QueryExit::Row => continue 'level,
                            QueryExit::Word | QueryExit::Continue => {}
                        }
                    }
                }
                first = word_col_end;
            }
        }
        ControlFlow::Continue(())
    }

    fn query_word<Q: LevelQuery>(
        &self,
        mut interior_bits: u64,
        mut border_bits: u64,
        word_heads: &[Option<LinkId>],
        query: &Q,
        caps: QueryCaps,
        threshold: &mut Option<RunStamp>,
    ) -> QueryExit {
        while interior_bits != 0 {
            let bit_index = widen_u32_to_usize(interior_bits.trailing_zeros());
            interior_bits &= interior_bits - 1;
            if let Some(entry) = word_heads
                .get(bit_index)
                .copied()
                .flatten()
                .and_then(|id| self.links.get(id.link()))
                && Some(entry.tail_max_run) > *threshold
            {
                *threshold = Some(entry.tail_max_run);
                let exit = caps.exit_for(entry.tail_max_run);
                if exit != QueryExit::Continue {
                    return exit;
                }
            }
        }
        while border_bits != 0 {
            let bit_index = widen_u32_to_usize(border_bits.trailing_zeros());
            border_bits &= border_bits - 1;
            let link = word_heads.get(bit_index).copied().flatten();
            let exit = self.query_cell_chain(link, query, caps, threshold);
            if exit != QueryExit::Continue {
                return exit;
            }
        }
        QueryExit::Continue
    }

    fn query_cell_chain<Q: LevelQuery>(
        &self,
        mut link: Option<LinkId>,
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
            if query.overlaps(entry.pixels, entry.detail) {
                *threshold = Some(entry.run);
                let exit = caps.exit_for(entry.run);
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
