// SPDX-License-Identifier: GPL-3.0-only
use super::super::test_support::{
    GridTestFailure, UNBOUNDED, cell_side, linear_last_run_over, pixel_box, rect_at, square,
};
use super::*;
use crate::CountedValue;
use lavashell_draw::PixelRect;

fn solid_entry(bounds: PixelBox, run: usize) -> DrawnEntry {
    DrawnEntry {
        bounds,
        detail: None,
        run,
    }
}

fn query_many_with_details(
    grid: &CellGrid,
    rects: &[PixelRect],
    extent: PixelExtent,
    multi_boxes: &[PixelBox],
    bounds: RunQueryBounds,
) -> Result<Option<usize>, GridTestFailure> {
    let boxes: Vec<PixelBox> = rects
        .iter()
        .map(|&rect| pixel_box(rect, extent))
        .collect::<Result<_, _>>()?;
    let Some(query) = PixelBoxQuery::from_boxes(&boxes) else {
        return Ok(None);
    };
    Ok(grid.last_run_over_many(query, multi_boxes, bounds))
}

fn query_many(
    grid: &CellGrid,
    rects: &[PixelRect],
    extent: PixelExtent,
    bounds: RunQueryBounds,
) -> Result<Option<usize>, GridTestFailure> {
    query_many_with_details(grid, rects, extent, &[], bounds)
}

fn query(
    grid: &CellGrid,
    rect: PixelRect,
    extent: PixelExtent,
) -> Result<Option<usize>, GridTestFailure> {
    query_many(grid, &[rect], extent, UNBOUNDED)
}

fn assert_grid_cleared(grid: &CellGrid) {
    assert!(grid.links.is_empty());
    assert_eq!(grid.added, 0);
    assert_eq!(grid.occupied_levels, 0);
    assert!(grid.levels.iter().all(|level| level.max_run.is_none()));
    assert!(grid.levels.iter().all(|level| level.bounds.is_none()));
    assert!(grid.levels.iter().all(|level| !level.has_multi_box));
    assert!(
        grid.levels
            .iter()
            .all(|level| level.touched_rows.is_empty())
    );
    assert!(
        grid.levels
            .iter()
            .all(|level| level.row_max_run.iter().all(Option::is_none))
    );
    assert!(
        grid.levels
            .iter()
            .all(|level| level.touched_words.is_empty())
    );
    assert!(
        grid.levels
            .iter()
            .all(|level| level.occupied.iter().all(|&word| word == 0))
    );
}

fn head_tail_max_run(grid: &CellGrid, level: usize, cell: usize) -> Option<usize> {
    let head = grid.levels[level].heads[cell]?;
    Some(grid.links[head.link()].tail_max_run.run())
}

fn stamp_run(stamp: Option<RunStamp>) -> Option<usize> {
    stamp.map(RunStamp::run)
}

#[test]
fn clear_resets_touched_words_rows_bounds_level_max_runs_and_head_tail_max_runs()
-> Result<(), GridTestFailure> {
    let packed_extent = PixelExtent::new(64, 64)?;
    let mut packed = CellGrid::new(packed_extent, cell_side(8)?)?;
    for run in 0..80 {
        let pixels = pixel_box(square((run % 8) * 8, (run / 8) * 6, 8)?, packed_extent)?;
        packed.insert(pixels, None, usize::try_from(run)? + 50)?;
    }
    assert_eq!(query(&packed, square(0, 0, 64)?, packed_extent)?, Some(129));
    assert_eq!(
        packed.levels[0].touched_words.len(),
        packed.levels[0].occupied.len()
    );
    packed.clear();
    assert_grid_cleared(&packed);
    packed.insert(pixel_box(square(0, 0, 8)?, packed_extent)?, None, 2)?;
    assert_eq!(query(&packed, square(0, 0, 64)?, packed_extent)?, Some(2));
    assert_eq!(stamp_run(packed.levels[0].max_run), Some(2));
    assert_eq!(packed.levels[0].touched_words.len(), 1);
    assert_eq!(head_tail_max_run(&packed, 0, 0), Some(2));
    packed.insert(pixel_box(square(8, 0, 8)?, packed_extent)?, None, 0)?;
    assert_eq!(query(&packed, square(8, 0, 8)?, packed_extent)?, Some(0));
    assert_eq!(packed.levels[0].touched_words.len(), 1);
    assert_eq!(head_tail_max_run(&packed, 0, 1), Some(0));

    let extent = PixelExtent::new(1024, 1024)?;
    let mut sparse = CellGrid::new(extent, cell_side(2)?)?;
    sparse.insert(pixel_box(square(100, 100, 2)?, extent)?, None, 42)?;
    sparse.insert(pixel_box(square(500, 500, 2)?, extent)?, None, 17)?;
    assert_eq!(query(&sparse, square(100, 100, 2)?, extent)?, Some(42));
    assert_eq!(sparse.levels[0].touched_words.len(), 2);
    sparse.clear();
    assert_grid_cleared(&sparse);
    sparse.insert(pixel_box(square(100, 100, 2)?, extent)?, None, 2)?;
    assert_eq!(query(&sparse, square(100, 100, 2)?, extent)?, Some(2));
    let sparse_level = &sparse.levels[0];
    assert_eq!(stamp_run(sparse_level.max_run), Some(2));
    assert_eq!(sparse_level.touched_words.len(), 1);
    assert_eq!(
        head_tail_max_run(&sparse, 0, 50 * sparse_level.columns + 50),
        Some(2)
    );
    assert_eq!(query(&sparse, square(500, 500, 2)?, extent)?, None);
    sparse.clear();
    assert_grid_cleared(&sparse);
    assert_eq!(query(&sparse, square(100, 100, 2)?, extent)?, None);
    Ok(())
}

#[test]
fn tail_max_run_tracks_chain_suffix_max_for_non_monotonic_insertions() -> Result<(), GridTestFailure>
{
    let extent = PixelExtent::new(128, 128)?;
    let mut grid = CellGrid::new(extent, cell_side(32)?)?;
    let entries = [
        (square(0, 0, 4)?, 5_usize),
        (square(8, 0, 4)?, 10),
        (square(0, 0, 4)?, 2),
        (square(16, 0, 4)?, 8),
        (square(0, 8, 4)?, 1),
        (square(8, 8, 4)?, 7),
        (square(16, 8, 4)?, 3),
    ];
    for &(piece, run) in &entries {
        grid.insert(pixel_box(piece, extent)?, None, run)?;
    }

    for &(x, y, expected) in &[
        (0, 0, Some(5)),
        (8, 0, Some(10)),
        (16, 0, Some(8)),
        (0, 8, Some(1)),
        (8, 8, Some(7)),
        (16, 8, Some(3)),
        (24, 24, None),
    ] {
        assert_eq!(query(&grid, square(x, y, 4)?, extent)?, expected);
    }

    for (x, y, bounds, expected) in [
        (0, 0, RunQueryBounds::between(4, 9), Some(5)),
        (0, 0, RunQueryBounds::between(5, 9), None),
        (0, 8, RunQueryBounds::at_least(2), None),
        (8, 8, RunQueryBounds::at_least(7), Some(7)),
        (
            8,
            8,
            RunQueryBounds {
                after: Some(usize::MAX),
                stop_at: usize::MAX,
            },
            None,
        ),
    ] {
        assert_eq!(
            query_many(&grid, &[square(x, y, 4)?], extent, bounds)?,
            expected
        );
    }

    let mut chain = Vec::new();
    let mut cursor = grid.levels[0].heads[0];
    while let Some(id) = cursor {
        let entry = grid.links[id.link()];
        chain.push((entry.run.run(), entry.tail_max_run.run()));
        cursor = entry.next;
    }
    assert_eq!(
        chain,
        vec![
            (3, 10),
            (7, 10),
            (1, 10),
            (8, 10),
            (2, 10),
            (10, 10),
            (5, 5),
        ]
    );
    Ok(())
}

#[test]
fn sparse_touched_words_deduplicate_cells_in_the_same_word_and_clear_completely()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(1024, 512)?;
    let mut grid = CellGrid::new(extent, cell_side(2)?)?;
    for (x, y, run) in [
        (0, 0, 3),
        (0, 0, 9),
        (20, 0, 4),
        (126, 0, 6),
        (128, 0, 11),
        (500, 400, 7),
    ] {
        grid.insert(pixel_box(square(x, y, 2)?, extent)?, None, run)?;
    }

    assert_eq!(query(&grid, square(0, 0, 2)?, extent)?, Some(9));
    assert_eq!(query(&grid, square(128, 0, 2)?, extent)?, Some(11));
    assert_eq!(query(&grid, square(500, 400, 2)?, extent)?, Some(7));
    assert_eq!(grid.levels[0].touched_words.len(), 3);

    grid.clear();
    assert_grid_cleared(&grid);

    grid.insert(pixel_box(square(0, 0, 2)?, extent)?, None, 1)?;
    assert_eq!(query(&grid, square(0, 0, 2)?, extent)?, Some(1));
    assert_eq!(query(&grid, square(128, 0, 2)?, extent)?, None);
    assert_eq!(query(&grid, square(500, 400, 2)?, extent)?, None);
    assert_eq!(grid.levels[0].touched_words.len(), 1);
    Ok(())
}

#[test]
fn grid_reuses_levels_across_coarser_and_finer_cell_sides_on_the_same_extent()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 512)?;
    let mut grid = CellGrid::new(extent, cell_side(64)?)?;

    grid.sync_from(&[solid_entry(pixel_box(square(10, 10, 20)?, extent)?, 4)])?;
    assert_eq!(query(&grid, square(15, 15, 4)?, extent)?, Some(4));
    let side_64_ptr = grid.levels[0].occupied.as_ptr();
    let side_256_ptr = grid.levels[2].occupied.as_ptr();
    assert_eq!(grid.start_level, 0);

    grid.clear();
    grid.ensure_finest(cell_side(256)?)?;
    grid.sync_from(&[solid_entry(pixel_box(square(100, 100, 40)?, extent)?, 7)])?;
    assert_eq!(query(&grid, square(110, 110, 8)?, extent)?, Some(7));
    assert_eq!(grid.levels[0].occupied.as_ptr(), side_64_ptr);
    assert_eq!(grid.levels[2].occupied.as_ptr(), side_256_ptr);
    assert_eq!(grid.start_level, 2);
    assert_eq!(grid.levels[0].max_run, None);
    assert_eq!(grid.levels[1].max_run, None);
    assert_eq!(grid.levels[0].touched_words, [0_u32; 0]);

    grid.clear();
    grid.ensure_finest(cell_side(2048)?)?;
    grid.sync_from(&[solid_entry(pixel_box(square(200, 200, 40)?, extent)?, 12)])?;
    assert_eq!(query(&grid, square(210, 210, 8)?, extent)?, Some(12));
    assert_eq!(grid.levels[0].occupied.as_ptr(), side_64_ptr);
    assert_eq!(widen_u32_to_usize(grid.start_level), grid.levels.len() - 1);

    grid.clear();
    grid.ensure_finest(cell_side(16)?)?;
    grid.sync_from(&[solid_entry(pixel_box(square(30, 30, 10)?, extent)?, 5)])?;
    assert_eq!(query(&grid, square(32, 32, 4)?, extent)?, Some(5));
    assert_eq!(grid.start_level, 0);
    assert_eq!(grid.levels[0].cell_side, cell_side(16)?);
    assert_eq!(grid.levels[2].cell_side, cell_side(64)?);
    assert_eq!(grid.levels[2].occupied.as_ptr(), side_64_ptr);
    assert_eq!(grid.levels[4].occupied.as_ptr(), side_256_ptr);
    Ok(())
}

#[test]
fn changing_cell_side_without_clearing_preserves_previously_indexed_pieces()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(256, 256)?;
    let mut grid = CellGrid::new(extent, cell_side(32)?)?;
    let mut drawn = Vec::new();
    let mut expected = Vec::new();

    let first = pixel_box(square(10, 10, 6)?, extent)?;
    drawn.push(solid_entry(first, 2));
    expected.push((first, 2));
    grid.sync_from(&drawn)?;
    assert_eq!(query(&grid, square(12, 12, 4)?, extent)?, Some(2));

    let second = pixel_box(square(12, 12, 6)?, extent)?;
    drawn.push(solid_entry(second, 5));
    expected.push((second, 5));
    grid.ensure_finest(cell_side(128)?)?;
    grid.sync_from(&drawn)?;
    let probe_near = square(11, 11, 2)?;
    assert_eq!(
        query(&grid, probe_near, extent)?,
        linear_last_run_over(&expected, pixel_box(probe_near, extent)?)
    );

    let third = pixel_box(square(100, 100, 6)?, extent)?;
    drawn.push(solid_entry(third, 9));
    expected.push((third, 9));
    grid.ensure_finest(cell_side(8)?)?;
    grid.sync_from(&drawn)?;
    let probe_far = square(101, 101, 2)?;
    assert_eq!(
        query(&grid, probe_near, extent)?,
        linear_last_run_over(&expected, pixel_box(probe_near, extent)?)
    );
    assert_eq!(
        query(&grid, probe_far, extent)?,
        linear_last_run_over(&expected, pixel_box(probe_far, extent)?)
    );

    grid.ensure_finest(cell_side(64)?)?;
    assert_eq!(
        query(&grid, probe_near, extent)?,
        linear_last_run_over(&expected, pixel_box(probe_near, extent)?)
    );

    grid.clear();
    assert_grid_cleared(&grid);
    assert_eq!(query(&grid, probe_near, extent)?, None);
    Ok(())
}

#[test]
fn word_max_run_tracks_per_word_maximum_prunes_and_resets_after_clear()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 32)?;
    let mut grid = CellGrid::new(extent, cell_side(2)?)?;
    for (x, run) in [(0, 10), (4, 4), (128, 30), (132, 20), (256, 15)] {
        grid.insert(pixel_box(square(x, 0, 2)?, extent)?, None, run)?;
    }

    assert_eq!(query(&grid, rect_at(0, 0, 512, 2)?, extent)?, Some(30));
    let level = &grid.levels[0];
    assert_eq!(stamp_run(level.word_max_run[0]), Some(10));
    assert_eq!(stamp_run(level.word_max_run[1]), Some(30));
    assert_eq!(stamp_run(level.word_max_run[2]), Some(15));

    assert_eq!(
        query_many(
            &grid,
            &[rect_at(0, 0, 128, 2)?],
            extent,
            RunQueryBounds::between(10, 40)
        )?,
        None
    );
    assert_eq!(
        query_many(
            &grid,
            &[rect_at(0, 0, 256, 2)?],
            extent,
            RunQueryBounds::between(10, 40)
        )?,
        Some(30)
    );
    assert_eq!(
        query_many(
            &grid,
            &[rect_at(0, 0, 384, 2)?],
            extent,
            RunQueryBounds::between(29, 40)
        )?,
        Some(30)
    );

    grid.clear();
    assert_grid_cleared(&grid);
    grid.insert(pixel_box(square(0, 0, 2)?, extent)?, None, 1)?;
    grid.insert(pixel_box(square(128, 0, 2)?, extent)?, None, 2)?;
    assert_eq!(query(&grid, rect_at(0, 0, 128, 2)?, extent)?, Some(1));
    assert_eq!(query(&grid, rect_at(128, 0, 128, 2)?, extent)?, Some(2));
    assert_eq!(stamp_run(grid.levels[0].word_max_run[0]), Some(1));
    assert_eq!(stamp_run(grid.levels[0].word_max_run[1]), Some(2));
    assert_eq!(
        query_many(
            &grid,
            &[rect_at(0, 0, 256, 2)?],
            extent,
            RunQueryBounds::between(2, 40)
        )?,
        None
    );
    Ok(())
}

#[test]
fn row_max_run_and_level_bounds_prune_and_reset_after_clear() -> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(128, 128)?;
    let mut grid = CellGrid::new(extent, cell_side(8)?)?;
    grid.insert(pixel_box(square(0, 0, 8)?, extent)?, None, 3)?;
    grid.insert(pixel_box(square(16, 0, 8)?, extent)?, None, 3)?;
    grid.insert(pixel_box(square(0, 16, 8)?, extent)?, None, 9)?;
    grid.insert(pixel_box(square(16, 16, 8)?, extent)?, None, 9)?;
    grid.insert(pixel_box(square(64, 64, 32)?, extent)?, None, 5)?;

    let fine = &grid.levels[0];
    assert_eq!(stamp_run(fine.row_max_run[0]), Some(3));
    assert_eq!(stamp_run(fine.row_max_run[1]), None);
    assert_eq!(stamp_run(fine.row_max_run[2]), Some(9));
    assert_eq!(fine.touched_rows.len(), 2);
    assert_eq!(
        fine.bounds,
        Some(pixel_box(rect_at(0, 0, 24, 24)?, extent)?)
    );
    assert_eq!(
        grid.levels[2].bounds,
        Some(pixel_box(square(64, 64, 32)?, extent)?)
    );

    assert_eq!(
        query_many(
            &grid,
            &[square(40, 40, 8)?, square(16, 16, 4)?],
            extent,
            RunQueryBounds::between(4, 12)
        )?,
        Some(9)
    );
    assert_eq!(
        query_many(
            &grid,
            &[square(40, 40, 8)?, square(0, 0, 8)?],
            extent,
            RunQueryBounds::between(3, 12)
        )?,
        None
    );

    grid.clear();
    assert_grid_cleared(&grid);
    Ok(())
}

#[test]
fn malformed_and_out_of_extent_boxes_do_not_panic() -> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(64, 64)?;
    let mut grid = CellGrid::new(extent, cell_side(8)?)?;
    let inverted = PixelBox {
        left: 20,
        right: 10,
        top: 5,
        bottom: 15,
    };
    let outside = PixelBox {
        left: 100,
        right: 140,
        top: 100,
        bottom: 140,
    };
    let overflowing = PixelBox {
        left: 56,
        right: 200,
        top: 56,
        bottom: 200,
    };
    grid.insert(inverted, None, 1)?;
    grid.insert(outside, None, 2)?;
    grid.insert(overflowing, None, 7)?;
    assert_eq!(query(&grid, square(58, 58, 4)?, extent)?, Some(7));
    if let Some(bad_query) = PixelBoxQuery::from_boxes(&[inverted, outside]) {
        assert_eq!(grid.last_run_over_many(bad_query, &[], UNBOUNDED), None);
    }
    grid.sync_from(&[])?;
    Ok(())
}

#[test]
fn duplicate_enclosing_head_in_same_run_skips_link_while_non_enclosing_inserts()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(128, 128)?;
    let mut grid = CellGrid::new(extent, cell_side(32)?)?;
    grid.insert(pixel_box(square(0, 0, 16)?, extent)?, None, 4)?;
    let links_after_first = grid.links.len();
    grid.insert(pixel_box(square(2, 2, 10)?, extent)?, None, 4)?;
    assert_eq!(grid.links.len(), links_after_first);
    grid.insert(pixel_box(square(0, 0, 16)?, extent)?, None, 4)?;
    assert_eq!(grid.links.len(), links_after_first);
    assert_eq!(query(&grid, square(4, 4, 4)?, extent)?, Some(4));

    grid.insert(pixel_box(square(12, 12, 10)?, extent)?, None, 4)?;
    assert_eq!(grid.links.len(), links_after_first + 1);
    assert_eq!(query(&grid, square(18, 18, 4)?, extent)?, Some(4));

    grid.insert(pixel_box(square(2, 2, 10)?, extent)?, None, 5)?;
    assert_eq!(grid.links.len(), links_after_first + 2);
    assert_eq!(query(&grid, square(4, 4, 4)?, extent)?, Some(5));
    assert_eq!(query(&grid, square(18, 18, 4)?, extent)?, Some(4));

    grid.clear();
    grid.insert(pixel_box(square(2, 2, 10)?, extent)?, None, 4)?;
    assert_eq!(grid.links.len(), 1);
    assert_eq!(query(&grid, square(4, 4, 4)?, extent)?, Some(4));
    assert_eq!(query(&grid, square(14, 14, 2)?, extent)?, None);
    Ok(())
}

#[test]
fn run_stamp_overflow_reports_drawn_runs() {
    assert!(matches!(
        RunStamp::of(usize::MAX),
        Err(GpuDrawError::TooLarge {
            value: CountedValue::DrawnRuns,
        })
    ));
}

mod interior_and_multibox;
