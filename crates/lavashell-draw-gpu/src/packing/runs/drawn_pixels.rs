// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{CountedValue, GpuDrawError};
use cell_grid::CellGrid;
use lavashell_draw::PixelExtent;
use pixel_box::PixelBoxQuery;
pub(super) use pixel_box::{PassPixelBoxes, PixelBox, common_pixels};
use std::num::NonZeroU32;

mod cell_grid;
mod pixel_box;

#[cfg(test)]
mod test_support;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CellSide {
    shift: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RunQueryBounds {
    after: Option<usize>,
    stop_at: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RunBoundsIndex {
    #[default]
    Empty,
    Indexed {
        base_run: usize,
    },
    Disabled,
}

#[derive(Debug, Default)]
pub(super) struct DrawnPixels {
    drawn: Vec<(PixelBox, usize)>,
    run_bounds: Vec<Option<PixelBox>>,
    run_bounds_index: RunBoundsIndex,
    all_bounds: Option<PixelBox>,
    max_run: Option<usize>,
    grid: Option<CellGrid>,
}

fn too_many() -> GpuDrawError {
    GpuDrawError::TooLarge {
        value: CountedValue::DrawnPixelCells,
    }
}

impl CellSide {
    fn from_power_of_two(side: NonZeroU32) -> Option<Self> {
        side.is_power_of_two().then_some(Self {
            shift: side.trailing_zeros(),
        })
    }

    fn get(self) -> u32 {
        1_u32 << self.shift
    }

    fn mask(self) -> u32 {
        self.get() - 1
    }

    fn doubled(self) -> Option<Self> {
        let next = self.shift + 1;
        (next < u32::BITS).then_some(Self { shift: next })
    }

    fn div_floor(self, value: u32) -> u32 {
        value >> self.shift
    }

    fn div_ceil(self, value: u32) -> u32 {
        (value >> self.shift) + u32::from(value & self.mask() != 0)
    }
}

impl RunQueryBounds {
    pub(super) const fn at_least(run: usize) -> Self {
        Self {
            after: run.checked_sub(1),
            stop_at: run,
        }
    }

    pub(super) const fn between(first: usize, last: usize) -> Self {
        Self {
            after: Some(first),
            stop_at: last.saturating_add(1),
        }
    }
}

pub(super) fn finest_cell_side(
    drawn_in_the_pass: &[PixelBox],
    extent: PixelExtent,
    sides: &mut Vec<NonZeroU32>,
) -> Result<CellSide, GpuDrawError> {
    sides.clear();
    let mut pixels_drawn = 0_u64;
    for &pixels in drawn_in_the_pass {
        sides.extend(NonZeroU32::new(pixels.longest_side()));
        pixels_drawn = pixels_drawn
            .checked_add(pixels.pixel_count())
            .ok_or_else(too_many)?;
    }
    let middle = sides.len() / 2;
    let median_side = if sides.is_empty() {
        NonZeroU32::MIN
    } else {
        *sides.select_nth_unstable(middle).1
    };
    let cells = |side: CellSide| {
        u64::from(side.div_ceil(extent.width())) * u64::from(side.div_ceil(extent.height()))
    };
    let longest = extent.width().max(extent.height());
    let first_side = median_side
        .checked_next_power_of_two()
        .and_then(CellSide::from_power_of_two);
    std::iter::successors(first_side, |side| side.doubled())
        .find(|&side| side.get() >= longest || cells(side) <= pixels_drawn)
        .ok_or_else(too_many)
}

impl DrawnPixels {
    pub(super) fn add(&mut self, pixels: PixelBox, run: usize) {
        self.drawn.push((pixels, run));
        self.record_run_bounds(pixels, run);
        self.all_bounds = Some(match self.all_bounds {
            Some(bounds) => bounds.union(pixels),
            None => pixels,
        });
        self.max_run = self.max_run.max(Some(run));
    }

    fn disable_run_bounds(&mut self) {
        self.run_bounds_index = RunBoundsIndex::Disabled;
        self.run_bounds.clear();
    }

    fn record_run_bounds(&mut self, pixels: PixelBox, run: usize) {
        if u32::try_from(run)
            .ok()
            .and_then(|value| NonZeroU32::MIN.checked_add(value))
            .is_none()
        {
            self.disable_run_bounds();
            return;
        }
        let base = match self.run_bounds_index {
            RunBoundsIndex::Empty => {
                self.run_bounds_index = RunBoundsIndex::Indexed { base_run: run };
                run
            }
            RunBoundsIndex::Indexed { base_run } => base_run,
            RunBoundsIndex::Disabled => return,
        };
        let Some(slot) = run.checked_sub(base) else {
            self.disable_run_bounds();
            return;
        };
        let Some(needed_len) = slot.checked_add(1) else {
            self.disable_run_bounds();
            return;
        };
        if needed_len > self.run_bounds.len() {
            self.run_bounds.resize(needed_len, None);
        }
        if let Some(bounds) = self.run_bounds.get_mut(slot) {
            *bounds = Some(match *bounds {
                Some(existing) => existing.union(pixels),
                None => pixels,
            });
        }
    }

    pub(super) fn last_run_over(
        &mut self,
        boxes: &[PixelBox],
        extent: PixelExtent,
        finest_cell_side: CellSide,
        bounds: RunQueryBounds,
    ) -> Result<Option<usize>, GpuDrawError> {
        let Some(query) = PixelBoxQuery::from_boxes(boxes) else {
            return Ok(None);
        };
        let Some(all_bounds) = self.all_bounds else {
            return Ok(None);
        };
        if self.max_run <= bounds.after {
            return Ok(None);
        }
        let query_union = query.union();
        if !all_bounds.overlaps(query_union) {
            return Ok(None);
        }
        if let &[(pixels, run)] = self.drawn.as_slice() {
            return Ok(query
                .boxes()
                .iter()
                .any(|&box_query| pixels.overlaps(box_query))
                .then_some(run));
        }
        let tightened_bounds = match self.run_bounds_index {
            RunBoundsIndex::Indexed { base_run } => {
                let first_candidate = bounds.after.map_or(0, |after| after.saturating_add(1));
                let slice_start = first_candidate.saturating_sub(base_run);
                let Some(candidates) = self.run_bounds.get(slice_start..) else {
                    return Ok(None);
                };
                let Some(highest_offset) = candidates.iter().rposition(|run_bounds| {
                    run_bounds.is_some_and(|run_box| run_box.overlaps(query_union))
                }) else {
                    return Ok(None);
                };
                let highest_run = base_run
                    .saturating_add(slice_start)
                    .saturating_add(highest_offset);
                RunQueryBounds {
                    after: bounds.after,
                    stop_at: bounds.stop_at.min(highest_run),
                }
            }
            RunBoundsIndex::Empty | RunBoundsIndex::Disabled => bounds,
        };
        let grid = match &mut self.grid {
            Some(grid) if grid.extent() == extent => {
                grid.ensure_finest(finest_cell_side)?;
                grid
            }
            unfit => unfit.insert(CellGrid::new(extent, finest_cell_side)?),
        };
        grid.sync_from(&self.drawn)?;
        Ok(grid.last_run_over_many(query, tightened_bounds))
    }

    pub(super) fn clear(&mut self) {
        self.drawn.clear();
        self.run_bounds.clear();
        self.run_bounds_index = RunBoundsIndex::Empty;
        self.all_bounds = None;
        self.max_run = None;
        if let Some(grid) = &mut self.grid {
            grid.clear();
        }
    }
}

#[cfg(test)]
mod tests;
