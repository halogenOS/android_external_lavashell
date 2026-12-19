// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn assert_bounded_matches_truth(
    result: Option<usize>,
    truth: Option<usize>,
    bounds: RunQueryBounds,
) {
    if truth <= bounds.after {
        assert_eq!(
            result, None,
            "truth={truth:?} is at or below after={:?}",
            bounds.after
        );
        return;
    }
    let Some(expected) = truth else {
        return;
    };
    if expected < bounds.stop_at {
        assert_eq!(
            result,
            Some(expected),
            "truth={expected} within ({:?}, {})",
            bounds.after,
            bounds.stop_at
        );
    } else {
        assert!(
            result.is_some_and(|hit| hit >= bounds.stop_at && hit <= expected),
            "expected hit in [{}, {}], got {result:?}",
            bounds.stop_at,
            expected
        );
    }
}

#[test]
fn bounded_queries_handle_zero_and_candidate_boundary_cases() -> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(256, 256)?;
    let side = cell_side(8)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(10, 10, 12)?, extent, 0)?;
    add_rect(&mut drawn, square(40, 10, 12)?, extent, 0)?;
    add_rect(&mut drawn, square(40, 10, 12)?, extent, 3)?;
    add_rect(&mut drawn, square(70, 10, 12)?, extent, 2)?;
    add_rect(&mut drawn, square(70, 10, 12)?, extent, 5)?;
    add_rect(&mut drawn, square(70, 10, 12)?, extent, 9)?;

    let on_zero = [square(12, 12, 4)?];
    let on_three = [square(42, 12, 4)?];
    let on_nine = [square(72, 12, 4)?];
    let empty_area = [square(200, 200, 4)?];
    let mut check =
        |rects: &[PixelRect], bounds| query_many(&mut drawn, rects, extent, side, bounds);

    assert_eq!(check(&on_zero, RunQueryBounds::at_least(0))?, Some(0));
    assert_eq!(check(&empty_area, RunQueryBounds::at_least(0))?, None);
    assert_eq!(check(&on_zero, RunQueryBounds::at_least(1))?, None);
    assert_eq!(check(&on_three, RunQueryBounds::at_least(3))?, Some(3));
    assert_eq!(check(&on_three, RunQueryBounds::at_least(4))?, None);
    assert_eq!(check(&on_zero, RunQueryBounds::between(0, 5))?, None);
    assert_eq!(check(&on_three, RunQueryBounds::between(3, 5))?, None);
    assert_eq!(check(&on_three, RunQueryBounds::between(2, 5))?, Some(3));
    assert_eq!(check(&on_nine, RunQueryBounds::between(1, 5))?, Some(9));
    assert_eq!(check(&on_nine, RunQueryBounds::between(1, 9))?, Some(9));
    assert_eq!(check(&[], RunQueryBounds::at_least(0))?, None);
    Ok(())
}

#[test]
fn multi_quad_bounded_queries_carry_best_and_short_circuit_at_stop_bound()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(256, 256)?;
    let side = cell_side(8)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(10, 10, 10)?, extent, 4)?;
    add_rect(&mut drawn, square(50, 10, 10)?, extent, 2)?;
    add_rect(&mut drawn, square(90, 10, 10)?, extent, 6)?;
    add_rect(&mut drawn, square(130, 10, 10)?, extent, 11)?;

    let descending = [square(12, 12, 4)?, square(52, 12, 4)?];
    assert_eq!(
        query_many(
            &mut drawn,
            &descending,
            extent,
            side,
            RunQueryBounds::between(1, 8)
        )?,
        Some(4)
    );

    let ascending = [square(12, 12, 4)?, square(92, 12, 4)?];
    assert_eq!(
        query_many(
            &mut drawn,
            &ascending,
            extent,
            side,
            RunQueryBounds::between(1, 8)
        )?,
        Some(6)
    );

    let early_stop = [
        square(132, 12, 4)?,
        square(92, 12, 4)?,
        square(300, 300, 10)?,
    ];
    let stopped = query_many(
        &mut drawn,
        &early_stop,
        extent,
        side,
        RunQueryBounds::between(1, 8),
    )?;
    assert!(stopped.is_some_and(|hit| hit >= 9));

    let leading_outside = [square(300, 300, 10)?, square(92, 12, 4)?];
    assert_eq!(
        query_many(
            &mut drawn,
            &leading_outside,
            extent,
            side,
            RunQueryBounds::between(1, 8)
        )?,
        Some(6)
    );

    let all_outside = [square(300, 300, 10)?, square(400, 400, 10)?];
    assert_eq!(
        query_many(
            &mut drawn,
            &all_outside,
            extent,
            side,
            RunQueryBounds::at_least(0)
        )?,
        None
    );
    Ok(())
}

#[test]
fn finest_cell_side_clears_reused_scratch_between_passes() -> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(1920, 1080)?;
    let mut sides = Vec::new();
    let large_pass = squares_in_a_row(40, 120, 4)?;
    let small_pass = squares_in_a_row(120, 9, 4)?;
    let first = finest_cell_side(boxes_of(&large_pass, extent), extent, &mut sides)?;
    let second = finest_cell_side(boxes_of(&small_pass, extent), extent, &mut sides)?;
    assert_eq!(first, finest_side(&large_pass, extent)?);
    assert_eq!(second, finest_side(&small_pass, extent)?);
    assert!(second.get() < first.get());
    Ok(())
}

#[test]
fn randomized_bounded_single_and_multi_quad_queries_match_candidate_selection()
-> Result<(), GridTestFailure> {
    let mut rng = XorShift64(0xd1b5_4a32_d192_ed03);
    let max_sides = [3, 14, 48, 150];
    let configs = [
        (PixelExtent::new(256, 128)?, cell_side(2)?),
        (PixelExtent::new(384, 192)?, cell_side(4)?),
    ];
    let mut drawn = DrawnPixels::default();
    let mut expected = Vec::new();

    for (extent, side) in configs {
        for _ in 0..4_u32 {
            drawn.clear();
            expected.clear();
            for _ in 0..100_u32 {
                let max_side = max_sides[rng.next_usize_below(max_sides.len())?];
                let piece = rect_at(
                    rng.next_u32_below(extent.width() + 16)?,
                    rng.next_u32_below(extent.height() + 16)?,
                    rng.next_u32_below(max_side)? + 1,
                    rng.next_u32_below(max_side)? + 1,
                )?;
                let run = rng.next_usize_below(48)?;
                record_rect(&mut drawn, &mut expected, piece, extent, run)?;
            }
            for _ in 0..60_u32 {
                let quad_count = rng.next_usize_below(4)? + 1;
                let mut quads = Vec::with_capacity(quad_count);
                for _ in 0..quad_count {
                    quads.push(rect_at(
                        rng.next_u32_below(extent.width() + 16)?,
                        rng.next_u32_below(extent.height() + 16)?,
                        rng.next_u32_below(80)? + 1,
                        rng.next_u32_below(80)? + 1,
                    )?);
                }
                let truth = linear_last_run_over_many(&expected, &boxes_of(&quads, extent));
                let unbounded = query_many(&mut drawn, &quads, extent, side, UNBOUNDED)?;
                assert_eq!(unbounded, truth);

                let a = rng.next_usize_below(48)?;
                let b = rng.next_usize_below(48)?;
                let (first, last) = if a <= b { (a, b) } else { (b, a) };
                let mid = first + (last - first) / 2;
                let mut candidates = vec![first, mid, last];
                candidates.dedup();

                let between = RunQueryBounds::between(first, last);
                let bounded_between = query_many(&mut drawn, &quads, extent, side, between)?;
                assert_bounded_matches_truth(bounded_between, truth, between);
                assert_eq!(
                    candidates.partition_point(|&idx| idx < bounded_between.unwrap_or(0)),
                    candidates.partition_point(|&idx| idx < truth.unwrap_or(0)),
                );

                let at_least = RunQueryBounds::at_least(last);
                let bounded_at_least = query_many(&mut drawn, &quads, extent, side, at_least)?;
                assert_bounded_matches_truth(bounded_at_least, truth, at_least);
            }
        }
    }
    Ok(())
}

#[test]
fn pass_pixel_boxes_skips_off_screen_many_quads_and_keeps_visible_many_quads()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(100, 100)?;
    let off_screen_many = DrawnQuads::from_slice(&[
        square(120, 10, 10)?,
        square(140, 10, 10)?,
        square(160, 10, 10)?,
        square(180, 10, 10)?,
        square(200, 10, 10)?,
    ]);
    assert!(matches!(off_screen_many, DrawnQuads::Many { .. }));

    let partially_visible_many = DrawnQuads::from_slice(&[
        square(10, 10, 10)?,
        square(120, 10, 10)?,
        square(50, 20, 12)?,
        square(150, 10, 10)?,
        square(180, 10, 10)?,
    ]);
    assert!(matches!(partially_visible_many, DrawnQuads::Many { .. }));

    let mut boxes = PassPixelBoxes::default();
    assert_eq!(
        boxes.push_placed_drawn(
            &off_screen_many,
            lavashell_draw::Placement::ROOT,
            true,
            extent
        ),
        off_screen_many.bounds()
    );
    assert_eq!(
        boxes.push_placed_drawn(
            &partially_visible_many,
            lavashell_draw::Placement::ROOT,
            true,
            extent,
        ),
        partially_visible_many.bounds()
    );

    assert_eq!(boxes.item(0), []);
    assert_eq!(
        boxes.item(1),
        [
            PixelBox {
                left: 10,
                right: 20,
                top: 10,
                bottom: 20,
            },
            PixelBox {
                left: 50,
                right: 62,
                top: 20,
                bottom: 32,
            },
        ]
    );
    assert_eq!(
        boxes.piece_unions().collect::<Vec<_>>(),
        vec![PixelBox {
            left: 10,
            right: 62,
            top: 10,
            bottom: 32,
        }]
    );
    Ok(())
}

#[test]
fn per_run_bounds_skip_grid_preserve_capacity_and_handle_hollow_highest_run()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 512)?;
    let side = cell_side(8)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(10, 10, 20)?, extent, 2)?;
    add_rect(&mut drawn, square(40, 40, 20)?, extent, 4)?;
    add_rect(&mut drawn, square(20, 20, 10)?, extent, 9)?;
    add_rect(&mut drawn, square(100, 100, 10)?, extent, 9)?;
    add_rect(&mut drawn, square(400, 400, 20)?, extent, 15)?;

    assert_eq!(
        query_many(
            &mut drawn,
            &[square(15, 15, 5)?],
            extent,
            side,
            RunQueryBounds::between(9, 15),
        )?,
        None
    );
    assert!(drawn.grid.is_none());

    assert_eq!(
        query(&mut drawn, square(200, 200, 20)?, extent, side)?,
        None
    );
    assert!(drawn.grid.is_none());

    let hollow_hit = [square(45, 45, 10)?];
    assert_eq!(
        query_many(&mut drawn, &hollow_hit, extent, side, UNBOUNDED)?,
        Some(4)
    );
    assert!(drawn.grid.is_some());
    assert_eq!(
        query_many(
            &mut drawn,
            &hollow_hit,
            extent,
            side,
            RunQueryBounds::at_least(4),
        )?,
        Some(4)
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &hollow_hit,
            extent,
            side,
            RunQueryBounds::at_least(5),
        )?,
        None
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &hollow_hit,
            extent,
            side,
            RunQueryBounds::between(3, 15),
        )?,
        Some(4)
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &hollow_hit,
            extent,
            side,
            RunQueryBounds::between(4, 15),
        )?,
        None
    );
    assert_eq!(
        query_many(&mut drawn, &[square(102, 102, 4)?], extent, side, UNBOUNDED)?,
        Some(9)
    );

    let capacity_before_clear = drawn.run_bounds.capacity();
    assert_eq!(drawn.run_bounds.len(), 14);
    assert!(capacity_before_clear >= 14);
    drawn.clear();
    assert_eq!(drawn.run_bounds, [None; 0]);
    assert_eq!(drawn.run_bounds.capacity(), capacity_before_clear);

    add_rect(&mut drawn, square(10, 10, 20)?, extent, 1)?;
    add_rect(&mut drawn, square(200, 200, 20)?, extent, 3)?;
    assert_eq!(query(&mut drawn, square(102, 102, 4)?, extent, side)?, None);
    assert_eq!(
        query(&mut drawn, square(15, 15, 5)?, extent, side)?,
        Some(1)
    );
    Ok(())
}

#[test]
fn run_bounds_rebases_after_clear_and_falls_back_on_out_of_order_or_overflow_runs()
-> Result<(), GridTestFailure> {
    let extent = PixelExtent::new(512, 512)?;
    let side = cell_side(8)?;
    let mut drawn = DrawnPixels::default();
    add_rect(&mut drawn, square(0, 0, 10)?, extent, 0)?;
    drawn.clear();

    add_rect(&mut drawn, square(10, 10, 20)?, extent, 500)?;
    add_rect(&mut drawn, square(50, 50, 20)?, extent, 502)?;
    add_rect(&mut drawn, square(100, 100, 20)?, extent, 505)?;
    assert_eq!(drawn.run_bounds.len(), 6);
    assert_eq!(
        query(&mut drawn, square(200, 200, 10)?, extent, side)?,
        None
    );
    assert!(drawn.grid.is_none());
    assert_eq!(
        query_many(
            &mut drawn,
            &[square(15, 15, 5)?],
            extent,
            side,
            RunQueryBounds::between(500, 505),
        )?,
        None
    );
    assert!(drawn.grid.is_none());
    assert_eq!(
        query_many(
            &mut drawn,
            &[square(55, 55, 5)?],
            extent,
            side,
            RunQueryBounds::between(500, 505),
        )?,
        Some(502)
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[square(105, 105, 5)?],
            extent,
            side,
            RunQueryBounds::at_least(502),
        )?,
        Some(505)
    );

    add_rect(&mut drawn, square(15, 15, 10)?, extent, 450)?;
    assert_eq!(drawn.run_bounds_index, RunBoundsIndex::Disabled);
    assert_eq!(drawn.run_bounds, [None; 0]);
    assert_eq!(
        query(&mut drawn, square(16, 16, 4)?, extent, side)?,
        Some(500)
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[square(16, 16, 4)?],
            extent,
            side,
            RunQueryBounds::between(449, 460),
        )?,
        Some(500)
    );

    drawn.clear();
    add_rect(&mut drawn, square(10, 10, 20)?, extent, 500)?;
    add_rect(&mut drawn, square(10, 10, 20)?, extent, usize::MAX)?;
    assert_eq!(drawn.run_bounds_index, RunBoundsIndex::Disabled);
    assert_eq!(drawn.run_bounds, [None; 0]);
    let overflow = query(&mut drawn, square(15, 15, 5)?, extent, side);
    assert!(matches!(
        overflow,
        Err(GpuDrawError::TooLarge {
            value: CountedValue::DrawnRuns,
        })
    ));
    Ok(())
}

#[test]
fn single_entry_hollow_multi_box_fast_path_and_clear_capacity_reuse() -> Result<(), GridTestFailure>
{
    let extent = PixelExtent::new(256, 256)?;
    let side = cell_side(8)?;
    let mut drawn = DrawnPixels::default();
    let corners = [rect_at(10, 10, 12, 12)?, rect_at(180, 180, 12, 12)?];
    add_rects(&mut drawn, &corners, extent, 6)?;

    assert_eq!(
        query_many(
            &mut drawn,
            &[rect_at(60, 60, 80, 80)?],
            extent,
            side,
            UNBOUNDED
        )?,
        None
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[rect_at(40, 40, 20, 20)?, rect_at(100, 100, 20, 20)?],
            extent,
            side,
            UNBOUNDED
        )?,
        None
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[rect_at(40, 40, 20, 20)?, rect_at(184, 184, 4, 4)?],
            extent,
            side,
            RunQueryBounds::at_least(6),
        )?,
        Some(6)
    );
    assert_eq!(
        query_many(
            &mut drawn,
            &[rect_at(14, 14, 4, 4)?],
            extent,
            side,
            RunQueryBounds::between(5, 10),
        )?,
        Some(6)
    );
    assert!(drawn.grid.is_none());

    let multi_capacity = drawn.multi_boxes.capacity();
    assert!(multi_capacity >= 2);
    drawn.clear();
    assert_eq!(drawn.multi_boxes, Vec::new());
    assert_eq!(drawn.multi_boxes.capacity(), multi_capacity);
    Ok(())
}

#[test]
fn randomized_mixed_single_and_multi_box_pieces_match_brute_force() -> Result<(), GridTestFailure> {
    let mut rng = XorShift64(0x7f4a_7c15_9e37_79b9);
    let max_sides = [4_u32, 12, 36, 96];
    let configs = [
        (PixelExtent::new(256, 128)?, cell_side(2)?),
        (PixelExtent::new(512, 256)?, cell_side(4)?),
        (PixelExtent::new(300, 200)?, cell_side(8)?),
    ];
    let mut drawn = DrawnPixels::default();
    let mut expected = Vec::new();

    for (extent, side) in configs {
        for pass in 0..4_u32 {
            drawn.clear();
            expected.clear();
            let run_limit = if pass % 2 == 0 { 8 } else { 32 };
            for step in 0..80_u32 {
                let run = rng.next_usize_below(run_limit)?;
                let kind = rng.next_u32_below(4)?;
                let mut piece_rects = Vec::new();
                if kind == 0 {
                    let max_side = max_sides[rng.next_usize_below(max_sides.len())?];
                    piece_rects.push(rect_at(
                        rng.next_u32_below(extent.width())?,
                        rng.next_u32_below(extent.height())?,
                        rng.next_u32_below(max_side)? + 1,
                        rng.next_u32_below(max_side)? + 1,
                    )?);
                } else if kind == 1 {
                    let origin_x = rng.next_u32_below(extent.width().saturating_sub(24).max(1))?;
                    let origin_y = rng.next_u32_below(extent.height().saturating_sub(24).max(1))?;
                    let count = rng.next_usize_below(6)? + 2;
                    for glyph in 0..count {
                        let gx = origin_x.saturating_add(u32::try_from(glyph)? * 14);
                        if gx < extent.width() {
                            piece_rects.push(rect_at(
                                gx,
                                origin_y,
                                rng.next_u32_below(8)? + 2,
                                rng.next_u32_below(14)? + 4,
                            )?);
                        }
                    }
                } else {
                    let count = rng.next_usize_below(4)? + 2;
                    for _ in 0..count {
                        let max_side = max_sides[rng.next_usize_below(2)?];
                        piece_rects.push(rect_at(
                            rng.next_u32_below(extent.width())?,
                            rng.next_u32_below(extent.height())?,
                            rng.next_u32_below(max_side)? + 1,
                            rng.next_u32_below(max_side)? + 1,
                        )?);
                    }
                }
                record_piece(&mut drawn, &mut expected, &piece_rects, extent, run)?;

                if step % 20 == 19 {
                    let probe = [rect_at(
                        rng.next_u32_below(extent.width())?,
                        rng.next_u32_below(extent.height())?,
                        rng.next_u32_below(64)? + 1,
                        rng.next_u32_below(64)? + 1,
                    )?];
                    let truth = linear_last_run_over_many(&expected, &boxes_of(&probe, extent));
                    assert_eq!(
                        query_many(&mut drawn, &probe, extent, side, UNBOUNDED)?,
                        truth
                    );
                }
            }

            for _ in 0..80_u32 {
                let quad_count = rng.next_usize_below(4)? + 1;
                let mut quads = Vec::with_capacity(quad_count);
                for _ in 0..quad_count {
                    quads.push(rect_at(
                        rng.next_u32_below(extent.width())?,
                        rng.next_u32_below(extent.height())?,
                        rng.next_u32_below(96)? + 1,
                        rng.next_u32_below(96)? + 1,
                    )?);
                }
                let truth = linear_last_run_over_many(&expected, &boxes_of(&quads, extent));
                let unbounded = query_many(&mut drawn, &quads, extent, side, UNBOUNDED)?;
                assert_eq!(unbounded, truth);

                let a = rng.next_usize_below(run_limit)?;
                let b = rng.next_usize_below(run_limit)?;
                let (first, last) = if a <= b { (a, b) } else { (b, a) };

                let between = RunQueryBounds::between(first, last);
                let bounded_between = query_many(&mut drawn, &quads, extent, side, between)?;
                assert_bounded_matches_truth(bounded_between, truth, between);

                let at_least = RunQueryBounds::at_least(last);
                let bounded_at_least = query_many(&mut drawn, &quads, extent, side, at_least)?;
                assert_bounded_matches_truth(bounded_at_least, truth, at_least);
            }
        }
    }
    Ok(())
}
