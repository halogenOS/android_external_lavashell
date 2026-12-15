// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn linear_max_run_over_many(drawn: &[(PixelBox, usize)], boxes: &[PixelBox]) -> Option<usize> {
    drawn
        .iter()
        .filter(|&&(pixels, _)| boxes.iter().any(|&query_box| pixels.overlaps(query_box)))
        .map(|&(_, run)| run)
        .max()
}

fn assert_bounded_matches_truth(
    actual: Option<usize>,
    truth: Option<usize>,
    bounds: RunQueryBounds,
) {
    if truth <= bounds.after {
        assert_eq!(actual, None, "truth={truth:?} bounds={bounds:?}");
        return;
    }
    let Some(expected) = truth else {
        return;
    };
    if expected < bounds.stop_at {
        assert_eq!(actual, Some(expected), "truth={expected} bounds={bounds:?}");
    } else {
        assert!(
            actual.is_some_and(|hit| hit >= bounds.stop_at && hit <= expected),
            "expected hit in [{}, {}], got {actual:?} for bounds={bounds:?}",
            bounds.stop_at,
            expected
        );
    }
}

#[test]
fn strictly_interior_word_and_cell_shortcuts_match_brute_force_across_boundaries()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(600, 128)?;
    let mut grid = CellGrid::new(extent, cell_side(2)?)?;
    let mut drawn = Vec::new();
    let entries = [
        (rect_at(0, 0, 2, 2)?, 5_usize),
        (rect_at(1, 1, 2, 2)?, 12),
        (rect_at(126, 2, 2, 2)?, 30),
        (rect_at(128, 2, 2, 2)?, 7),
        (rect_at(130, 2, 1, 1)?, 44),
        (rect_at(254, 2, 2, 2)?, 21),
        (rect_at(256, 2, 2, 2)?, 19),
        (rect_at(380, 2, 2, 2)?, 60),
        (rect_at(130, 2, 1, 1)?, 15),
        (rect_at(131, 3, 1, 1)?, 9),
        (rect_at(140, 4, 2, 2)?, 80),
        (rect_at(140, 4, 2, 2)?, 25),
        (rect_at(500, 10, 4, 4)?, 33),
        (rect_at(40, 20, 32, 32)?, 70),
    ];
    for &(rect, run) in &entries {
        let pixels = pixel_box(rect, extent)?;
        drawn.push((pixels, run));
        grid.insert(pixels, run)?;
    }

    let queries = [
        rect_at(0, 0, 600, 128)?,
        rect_at(0, 2, 600, 2)?,
        rect_at(0, 2, 256, 2)?,
        rect_at(1, 2, 255, 2)?,
        rect_at(2, 2, 254, 2)?,
        rect_at(128, 2, 128, 2)?,
        rect_at(127, 2, 130, 2)?,
        rect_at(129, 2, 126, 2)?,
        rect_at(130, 2, 2, 2)?,
        rect_at(130, 2, 1, 1)?,
        rect_at(131, 2, 1, 1)?,
        rect_at(130, 3, 1, 1)?,
        rect_at(131, 3, 1, 1)?,
        rect_at(128, 1, 256, 3)?,
        rect_at(128, 2, 256, 4)?,
        rect_at(128, 3, 256, 2)?,
        rect_at(132, 4, 20, 2)?,
        rect_at(139, 4, 2, 2)?,
        rect_at(141, 4, 2, 2)?,
        rect_at(38, 18, 36, 36)?,
        rect_at(40, 20, 32, 32)?,
        rect_at(56, 36, 4, 4)?,
    ];
    let all_bounds = [
        UNBOUNDED,
        RunQueryBounds::at_least(10),
        RunQueryBounds::at_least(44),
        RunQueryBounds::between(15, 43),
        RunQueryBounds::between(44, 79),
        RunQueryBounds::between(80, 100),
    ];

    for rect in queries {
        let query_box = pixel_box(rect, extent)?;
        let truth = linear_max_run_over_many(&drawn, &[query_box]);
        for bounds in all_bounds {
            let actual = query_many(&grid, &[rect], extent, bounds)?;
            assert_bounded_matches_truth(actual, truth, bounds);
        }
    }
    Ok(())
}

#[test]
fn multi_box_union_once_query_matches_brute_force_when_union_hits_gaps()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 256)?;
    let mut grid = CellGrid::new(extent, cell_side(4)?)?;
    let mut drawn = Vec::new();
    let entries = [
        (rect_at(8, 8, 8, 8)?, 3_usize),
        (rect_at(40, 8, 20, 8)?, 99),
        (rect_at(80, 8, 8, 8)?, 17),
        (rect_at(120, 8, 24, 24)?, 50),
        (rect_at(160, 8, 8, 8)?, 22),
        (rect_at(20, 40, 160, 16)?, 41),
        (rect_at(200, 12, 8, 8)?, 65),
    ];
    for &(rect, run) in &entries {
        let pixels = pixel_box(rect, extent)?;
        drawn.push((pixels, run));
        grid.insert(pixels, run)?;
    }

    let query_sets: &[&[PixelRect]] = &[
        &[rect_at(8, 8, 6, 6)?, rect_at(82, 10, 4, 4)?],
        &[
            rect_at(0, 8, 6, 6)?,
            rect_at(70, 8, 6, 6)?,
            rect_at(150, 8, 6, 6)?,
        ],
        &[
            rect_at(8, 8, 4, 4)?,
            rect_at(162, 10, 4, 4)?,
            rect_at(202, 14, 4, 4)?,
        ],
        &[
            rect_at(10, 10, 4, 4)?,
            rect_at(18, 42, 4, 4)?,
            rect_at(180, 42, 4, 4)?,
        ],
    ];
    let all_bounds = [
        UNBOUNDED,
        RunQueryBounds::at_least(17),
        RunQueryBounds::between(3, 21),
        RunQueryBounds::between(22, 64),
        RunQueryBounds::between(65, 100),
    ];

    for &rects in query_sets {
        let boxes: Vec<PixelBox> = rects
            .iter()
            .map(|&rect| pixel_box(rect, extent))
            .collect::<Result<_, _>>()?;
        let truth = linear_max_run_over_many(&drawn, &boxes);
        for bounds in all_bounds {
            let actual = query_many(&grid, rects, extent, bounds)?;
            assert_bounded_matches_truth(actual, truth, bounds);
        }
    }
    Ok(())
}

#[test]
fn enclosing_insert_in_same_run_updates_head_in_place_without_extra_link()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(128, 128)?;
    let mut grid = CellGrid::new(extent, cell_side(32)?)?;
    grid.insert(pixel_box(square(8, 8, 6)?, extent)?, 4)?;
    assert_eq!(grid.links.len(), 1);
    assert_eq!(query(&grid, square(2, 2, 4)?, extent)?, None);

    grid.insert(pixel_box(square(0, 0, 20)?, extent)?, 4)?;
    assert_eq!(grid.links.len(), 1);
    assert_eq!(query(&grid, square(2, 2, 4)?, extent)?, Some(4));
    assert_eq!(query(&grid, square(16, 16, 4)?, extent)?, Some(4));
    assert_eq!(query(&grid, square(22, 22, 4)?, extent)?, None);
    Ok(())
}

#[test]
fn occupied_levels_bitmask_tracks_inserts_finer_prepends_and_clear() -> Result<(), GridTestFailure>
{
    let extent = PixelExtent::new(256, 256)?;
    let mut grid = CellGrid::new(extent, cell_side(32)?)?;
    assert_eq!(grid.occupied_levels, 0);

    grid.insert(pixel_box(square(4, 4, 8)?, extent)?, 2)?;
    assert_eq!(grid.occupied_levels, 1_u32 << 0);

    grid.insert(pixel_box(square(0, 0, 128)?, extent)?, 5)?;
    assert_eq!(grid.occupied_levels, (1_u32 << 0) | (1_u32 << 2));

    grid.ensure_finest(cell_side(8)?)?;
    assert_eq!(grid.occupied_levels, (1_u32 << 2) | (1_u32 << 4));
    assert_eq!(query(&grid, square(6, 6, 4)?, extent)?, Some(5));
    assert_eq!(query(&grid, square(100, 100, 8)?, extent)?, Some(5));

    grid.insert(pixel_box(square(200, 200, 4)?, extent)?, 9)?;
    assert_eq!(
        grid.occupied_levels,
        (1_u32 << 0) | (1_u32 << 2) | (1_u32 << 4)
    );
    assert_eq!(query(&grid, square(200, 200, 4)?, extent)?, Some(9));

    grid.clear();
    assert_grid_cleared(&grid);
    Ok(())
}

#[test]
fn sparse_opposite_corner_multibox_queries_match_brute_force() -> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(1024, 1024)?;
    let mut grid = CellGrid::new(extent, cell_side(4)?)?;
    let mut drawn = Vec::new();
    let entries = [
        (rect_at(4, 4, 8, 8)?, 11_usize),
        (rect_at(1010, 1010, 8, 8)?, 23),
        (rect_at(480, 480, 16, 16)?, 95),
        (rect_at(500, 500, 128, 128)?, 88),
        (rect_at(1008, 6, 10, 10)?, 37),
        (rect_at(6, 1008, 10, 10)?, 42),
        (rect_at(0, 0, 260, 260)?, 19),
        (rect_at(760, 760, 264, 264)?, 29),
    ];
    for &(rect, run) in &entries {
        let pixels = pixel_box(rect, extent)?;
        drawn.push((pixels, run));
        grid.insert(pixels, run)?;
    }

    let query_sets: &[&[PixelRect]] = &[
        &[rect_at(4, 4, 6, 6)?, rect_at(1012, 1012, 6, 6)?],
        &[rect_at(0, 1000, 4, 4)?, rect_at(1000, 0, 4, 4)?],
        &[rect_at(2, 2, 12, 12)?, rect_at(1010, 8, 6, 6)?],
        &[
            rect_at(20, 20, 40, 40)?,
            rect_at(1010, 1010, 8, 8)?,
            rect_at(8, 1010, 6, 6)?,
        ],
        &[
            rect_at(4, 4, 4, 4)?,
            rect_at(1012, 8, 4, 4)?,
            rect_at(8, 1012, 4, 4)?,
            rect_at(1012, 1012, 4, 4)?,
        ],
    ];
    let all_bounds = [
        UNBOUNDED,
        RunQueryBounds::at_least(19),
        RunQueryBounds::at_least(37),
        RunQueryBounds::between(11, 28),
        RunQueryBounds::between(29, 41),
        RunQueryBounds::between(42, 100),
    ];

    for &rects in query_sets {
        let boxes: Vec<PixelBox> = rects
            .iter()
            .map(|&rect| pixel_box(rect, extent))
            .collect::<Result<_, _>>()?;
        let truth = linear_max_run_over_many(&drawn, &boxes);
        for bounds in all_bounds {
            let actual = query_many(&grid, rects, extent, bounds)?;
            assert_bounded_matches_truth(actual, truth, bounds);
        }
    }
    Ok(())
}
