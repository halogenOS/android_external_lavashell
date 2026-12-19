// SPDX-License-Identifier: GPL-3.0-only
use super::{CellSide, DrawnPixels, PixelBox, PixelBoxQuery, RunQueryBounds};
use crate::error::GpuDrawError;
use lavashell_draw::{DrawError, PixelExtent, PixelRect};
use std::num::{NonZeroU32, TryFromIntError};

#[derive(Debug, thiserror::Error)]
pub(super) enum GridTestFailure {
    #[error(transparent)]
    Backend(#[from] GpuDrawError),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("a test value is outside the integer range of the type it is converted to")]
    IntegerRange(#[from] TryFromIntError),
    #[error("test cell side {0} is not a power of two")]
    NonPowerOfTwoSide(u32),
    #[error("expected a non-empty pixel box inside extent")]
    EmptyBox,
}

pub(super) const UNBOUNDED: RunQueryBounds = RunQueryBounds {
    after: None,
    stop_at: usize::MAX,
};

pub(super) fn cell_side(side: u32) -> Result<CellSide, GridTestFailure> {
    NonZeroU32::new(side)
        .and_then(CellSide::from_power_of_two)
        .ok_or(GridTestFailure::NonPowerOfTwoSide(side))
}

pub(super) fn rect_at(
    left: u32,
    top: u32,
    width: u32,
    height: u32,
) -> Result<PixelRect, DrawError> {
    let [left, top, width, height] = [left, top, width, height].map(f64::from);
    PixelRect::from_edges(left, top, left + width, top + height)
}

pub(super) fn square(left: u32, top: u32, side: u32) -> Result<PixelRect, DrawError> {
    rect_at(left, top, side, side)
}

pub(super) fn pixel_box(rect: PixelRect, extent: PixelExtent) -> Result<PixelBox, GridTestFailure> {
    PixelBox::from_rect(rect, extent).ok_or(GridTestFailure::EmptyBox)
}

pub(super) fn boxes_of(rects: &[PixelRect], extent: PixelExtent) -> Vec<PixelBox> {
    rects
        .iter()
        .filter_map(|&rect| PixelBox::from_rect(rect, extent))
        .collect()
}

pub(super) fn add_rect(
    drawn: &mut DrawnPixels,
    rect: PixelRect,
    extent: PixelExtent,
    run: usize,
) -> Result<(), GridTestFailure> {
    if let Some(pixels) = PixelBox::from_rect(rect, extent)
        && let Some(query) = PixelBoxQuery::from_boxes(&[pixels])
    {
        drawn.add_piece(query, run)?;
    }
    Ok(())
}

pub(super) fn add_rects(
    drawn: &mut DrawnPixels,
    rects: &[PixelRect],
    extent: PixelExtent,
    run: usize,
) -> Result<(), GridTestFailure> {
    let boxes = boxes_of(rects, extent);
    if let Some(query) = PixelBoxQuery::from_boxes(&boxes) {
        drawn.add_piece(query, run)?;
    }
    Ok(())
}

pub(super) fn linear_last_run_over(drawn: &[(PixelBox, usize)], query: PixelBox) -> Option<usize> {
    drawn
        .iter()
        .filter_map(|&(pixels, run)| pixels.overlaps(query).then_some(run))
        .max()
}

pub(super) fn linear_last_run_over_many(
    drawn: &[(PixelBox, usize)],
    queries: &[PixelBox],
) -> Option<usize> {
    queries
        .iter()
        .filter_map(|&query| linear_last_run_over(drawn, query))
        .max()
}
