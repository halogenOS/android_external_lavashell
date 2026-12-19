// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::error::CountedValue;
use crate::glyph_pages::AtlasPage;
use crate::packing::drawn_quads::DrawnQuads;
use crate::steps::{DrawRun, ImageTexture, ProgramSight, Shading};
use lavashell_draw::{AtlasFormat, DrawError, PixelRect, Placement, ProgramId};
use lavashell_draw_shaders::{
    Brushing, Coverage, ProgramBrushing, ShaderFeature, ShaderFeatures, ShaderGroup,
};
use lavashell_enum_values::FlagSet;
use lavashell_test_draw_gpu::StandInSampling;
use std::collections::HashMap;
use std::num::TryFromIntError;

#[derive(Debug, thiserror::Error)]
enum RunTestFailure {
    #[error(transparent)]
    Backend(#[from] GpuDrawError),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("a test value is outside the integer range of the type it is converted to")]
    IntegerRange(#[from] TryFromIntError),
}

#[derive(Debug, PartialEq, Eq)]
enum Drawn {
    Pieces(Vec<u32>),
    ReadingDestination(Vec<u32>),
    Closed,
}

const PASS_SIDE: u32 = 400;

fn pass_extent() -> Result<PixelExtent, DrawError> {
    PixelExtent::new(PASS_SIDE, PASS_SIDE)
}

fn default_pass() -> Result<PassPieces<StandInSampling>, DrawError> {
    Ok(PassPieces::new(pass_extent()?))
}

#[derive(Clone, Debug)]
struct TestPiece {
    piece: RunPiece<StandInSampling>,
    drawn: DrawnQuads,
}

fn add_piece(pass: &mut PassPieces<StandInSampling>, batch: BatchId, test_piece: TestPiece) {
    pass.add_placed(
        batch,
        test_piece.piece,
        PlacedDrawn {
            quads: &test_piece.drawn,
            placement: Placement::ROOT,
            encloses_box: true,
        },
    );
}

fn glyph(
    id: u32,
    page: usize,
    [left, top, right, bottom]: [u32; 4],
) -> Result<TestPiece, DrawError> {
    let [left, top, right, bottom] = [left, top, right, bottom].map(f64::from);
    Ok(TestPiece {
        piece: RunPiece {
            coverage: Coverage::Shared,
            blend: PieceBlend::Batch,
            source: PieceSource::Brushed {
                mask: Some(AtlasPage {
                    format: AtlasFormat::R8,
                    index: page,
                }),
                image: None,
            },
            drawn_bounds: None,
            range: RangeId::Frame,
            instances: id..id + 1,
            needs: ShaderFeatures::default(),
        },
        drawn: DrawnQuads::One(PixelRect::from_edges(left, top, right, bottom)?),
    })
}

fn glyph_drawing_no_pixel(id: u32, page: usize) -> TestPiece {
    TestPiece {
        piece: RunPiece {
            coverage: Coverage::Shared,
            blend: PieceBlend::Batch,
            source: PieceSource::Brushed {
                mask: Some(AtlasPage {
                    format: AtlasFormat::R8,
                    index: page,
                }),
                image: None,
            },
            drawn_bounds: None,
            range: RangeId::Frame,
            instances: id..id + 1,
            needs: ShaderFeatures::default(),
        },
        drawn: DrawnQuads::Empty,
    }
}

fn shape(
    id: u32,
    needs: ShaderFeatures,
    [left, top, right, bottom]: [u32; 4],
) -> Result<TestPiece, DrawError> {
    let [left, top, right, bottom] = [left, top, right, bottom].map(f64::from);
    Ok(TestPiece {
        piece: RunPiece {
            coverage: Coverage::Shared,
            blend: PieceBlend::Batch,
            source: PieceSource::Brushed {
                mask: None,
                image: None,
            },
            drawn_bounds: None,
            range: RangeId::Frame,
            instances: id..id + 1,
            needs,
        },
        drawn: DrawnQuads::One(PixelRect::from_edges(left, top, right, bottom)?),
    })
}

struct PlannedPass {
    runs: Vec<GeometryRun<StandInSampling>>,
    order: Vec<u32>,
}

impl PlannedPass {
    fn pieces_of(&self, run: &DrawRun<StandInSampling>) -> Result<&[u32], TryFromIntError> {
        Ok(&self.order[usize::try_from(run.instances.start)?..usize::try_from(run.instances.end)?])
    }

    fn drawn(&self) -> Result<Vec<Drawn>, TryFromIntError> {
        (self.runs.iter())
            .map(|run| match run {
                GeometryRun::Draw(run) => {
                    let pieces = self.pieces_of(run)?.to_vec();
                    Ok(if run.route.reads_destination() {
                        Drawn::ReadingDestination(pieces)
                    } else {
                        Drawn::Pieces(pieces)
                    })
                }
                GeometryRun::Program { .. } => Ok(Drawn::Closed),
            })
            .collect()
    }

    fn draw_runs(&self) -> impl Iterator<Item = &DrawRun<StandInSampling>> {
        self.runs.iter().filter_map(|run| match run {
            GeometryRun::Draw(run) => Some(run),
            GeometryRun::Program { .. } => None,
        })
    }

    fn reads(&self) -> Vec<Option<PixelRange>> {
        self.draw_runs().map(|run| run.reads.clone()).collect()
    }
}

fn planned(pieces: &mut PassPieces<StandInSampling>) -> Result<PlannedPass, RunTestFailure> {
    let scissor = pieces.extent.pixel_range();
    planned_in(pieces, &scissor)
}

fn planned_in(
    pieces: &mut PassPieces<StandInSampling>,
    scissor: &PixelRange,
) -> Result<PlannedPass, RunTestFailure> {
    let partition = Partition::full();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: None,
    };
    planned_by_in(pieces, scissor, &mut routing)
}

fn planned_by(
    pieces: &mut PassPieces<StandInSampling>,
    routing: &mut PieceRouting<'_>,
) -> Result<PlannedPass, RunTestFailure> {
    let scissor = pieces.extent.pixel_range();
    planned_by_in(pieces, &scissor, routing)
}

fn planned_by_in(
    pieces: &mut PassPieces<StandInSampling>,
    scissor: &PixelRange,
    routing: &mut PieceRouting<'_>,
) -> Result<PlannedPass, RunTestFailure> {
    let mut order = Vec::new();
    let mut runs = Vec::new();
    let dual_source = DualSource::Supported;
    pieces.plan_runs_into(
        scissor,
        dual_source,
        routing,
        |pieces| {
            let count = |order: &Vec<u32>| {
                u32::try_from(order.len()).map_err(GpuDrawError::range(CountedValue::InstanceCount))
            };
            let first = count(&order)?;
            order.extend(pieces.iter().flat_map(|(_, instances)| instances.clone()));
            Ok(first..count(&order)?)
        },
        &mut runs,
    )?;
    Ok(PlannedPass { runs, order })
}

fn drawn(pieces: &mut PassPieces<StandInSampling>) -> Result<Vec<Drawn>, RunTestFailure> {
    Ok(planned(pieces)?.drawn()?)
}

fn reads(
    pieces: &mut PassPieces<StandInSampling>,
) -> Result<Vec<Option<PixelRange>>, RunTestFailure> {
    Ok(planned(pieces)?.reads())
}

fn pixels(columns: Range<u32>, rows: Range<u32>) -> PixelRange {
    PixelRange { columns, rows }
}

fn pieces(runs: &[&[u32]]) -> Vec<Drawn> {
    (runs.iter())
        .map(|pieces| Drawn::Pieces(pieces.to_vec()))
        .collect()
}

fn reading(runs: &[&[u32]]) -> Vec<Drawn> {
    (runs.iter())
        .map(|pieces| Drawn::ReadingDestination(pieces.to_vec()))
        .collect()
}

#[test]
fn a_pass_counts_the_pixels_of_each_need_and_the_changes_of_need_between_neighbouring_pieces()
-> Result<(), RunTestFailure> {
    let plain = ShaderFeatures::default();
    let edged = ShaderFeatures::new([ShaderFeature::Edges]);
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, shape(0, plain, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, shape(1, edged, [20, 0, 40, 10])?);
    add_piece(&mut pass, batch, shape(2, edged, [50, 0, 60, 5])?);
    add_piece(&mut pass, batch, shape(3, plain, [70, 0, 80, 10])?);
    let partition = Partition::full();
    let mut workload = WorkloadTracker::default();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: Some(&mut workload),
    };
    let mut planned_pieces = planned_by(&mut pass, &mut routing)?.order;
    planned_pieces.sort_unstable();
    assert_eq!(planned_pieces, [0, 1, 2, 3]);
    assert_eq!(
        workload.pixels().collect::<Vec<_>>(),
        [(plain, 200), (edged, 250)]
    );
    assert_eq!(
        workload.adjacent().collect::<Vec<_>>(),
        [(plain, edged, 1), (edged, plain, 1)]
    );
    Ok(())
}

#[test]
fn glyphs_on_three_pages_drawn_in_turn_without_sharing_a_pixel_take_one_run_per_page()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    for id in 0..12 {
        let left = id * 10;
        let page = usize::try_from(id % 3)?;
        add_piece(&mut pass, batch, glyph(id, page, [left, 0, left + 10, 14])?);
    }
    assert_eq!(
        drawn(&mut pass)?,
        pieces(&[&[0, 3, 6, 9], &[1, 4, 7, 10], &[2, 5, 8, 11]])
    );
    Ok(())
}

#[test]
fn a_glyph_joins_the_run_of_its_page_only_when_no_later_run_draws_over_its_pixels()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, glyph(1, 1, [5, 0, 15, 10])?);
    add_piece(&mut pass, batch, glyph(2, 0, [14, 0, 24, 10])?);
    add_piece(&mut pass, batch, glyph(3, 1, [30, 0, 40, 10])?);
    add_piece(&mut pass, batch, glyph(4, 0, [40, 0, 50, 10])?);
    assert_eq!(drawn(&mut pass)?, pieces(&[&[0, 4], &[1, 3], &[2]]));
    Ok(())
}

#[test]
fn a_glyph_over_a_glyph_of_its_own_run_still_joins_that_run() -> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, glyph(1, 1, [20, 0, 30, 10])?);
    add_piece(&mut pass, batch, glyph(2, 0, [4, 0, 14, 10])?);
    assert_eq!(drawn(&mut pass)?, pieces(&[&[0, 2], &[1]]));
    Ok(())
}

struct Shuffled(u64);

impl Shuffled {
    fn below(&mut self, bound: u32) -> Result<u32, TryFromIntError> {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        u32::try_from(self.0 % u64::from(bound))
    }
}

fn share_a_pixel(one: &TestPiece, other: &TestPiece) -> bool {
    let (Some(a_bounds), Some(b_bounds)) = (one.drawn.bounds(), other.drawn.bounds()) else {
        return false;
    };
    if !a_bounds.overlaps(b_bounds) {
        return false;
    }
    (one.drawn.iter()).any(|a| other.drawn.iter().any(|b| a.overlaps(b)))
}

fn within(inner: &PixelRange, outer: &PixelRange) -> bool {
    let within = |inner: &Range<u32>, outer: &Range<u32>| {
        outer.start <= inner.start && inner.end <= outer.end
    };
    within(&inner.columns, &outer.columns) && within(&inner.rows, &outer.rows)
}

fn bounds_of(ranges: impl Iterator<Item = PixelRange>) -> Option<PixelRange> {
    ranges.reduce(|one, other| PixelRange {
        columns: one.columns.start.min(other.columns.start)..one.columns.end.max(other.columns.end),
        rows: one.rows.start.min(other.rows.start)..one.rows.end.max(other.rows.end),
    })
}

fn assert_every_reading_run_copies_the_pixels_its_pieces_draw_within_its_batch_and_no_pixel_beyond_them(
    pass: &PlannedPass,
    added: &HashMap<u32, TestPiece>,
    extent: PixelExtent,
    batch_reads: Option<&PixelRange>,
) -> Result<(), RunTestFailure> {
    for run in pass.draw_runs() {
        if !run.route.reads_destination() {
            assert_eq!(run.reads, None, "{run:?} copies pixels it never reads");
            continue;
        }
        let drawn: Vec<PixelRange> = (pass.pieces_of(run)?.iter())
            .flat_map(|id| added[id].drawn.iter())
            .filter_map(|rect| rect.pixel_range(extent))
            .collect();
        for piece in &drawn {
            let read = batch_reads.and_then(|batch| drawn_pixels::common_pixels(piece, batch));
            assert!(
                read.is_none_or(|read| run
                    .reads
                    .as_ref()
                    .is_some_and(|reads| within(&read, reads))),
                "{run:?} misses pixels of {piece:?}"
            );
        }
        if let Some(reads) = &run.reads {
            assert!(
                batch_reads.is_some_and(|batch| within(reads, batch)),
                "{run:?} copies pixels beyond its batch"
            );
            assert!(
                bounds_of(drawn.into_iter()).is_some_and(|bounds| within(reads, &bounds)),
                "{run:?} copies pixels beyond its pieces"
            );
        }
    }
    Ok(())
}

struct RandomPass {
    extent: PixelExtent,
    batch_reads: Option<PixelRange>,
}

fn assert_random_pieces_keep_their_order_and_their_runs_copy_the_pixels_they_read(
    RandomPass {
        extent,
        batch_reads,
    }: RandomPass,
    mut side_of_a_piece: impl FnMut(&mut Shuffled) -> Result<u32, TryFromIntError>,
) -> Result<(), RunTestFailure> {
    let mut shuffled = Shuffled(0x9e37_79b9_7f4a_7c15);
    let mut pass = PassPieces::new(extent);
    let mut added = Vec::new();
    let modes = [BlendMode::SrcOver, BlendMode::Plus, BlendMode::Screen];
    for (batch_number, mode) in (0..6).zip(modes.into_iter().cycle()) {
        let batch = pass.start_batch(mode, batch_reads.clone());
        for id in batch_number * 400..(batch_number + 1) * 400 {
            let side = side_of_a_piece(&mut shuffled)?;
            let (left, top) = (
                shuffled.below(extent.width() - side)?,
                shuffled.below(extent.height() - side)?,
            );
            let page = usize::try_from(shuffled.below(4)?)?;
            let piece = glyph(id, page, [left, top, left + side, top + side])?;
            added.push(piece.clone());
            add_piece(&mut pass, batch, piece);
        }
    }
    let planned = planned(&mut pass)?;
    let by_id: HashMap<u32, TestPiece> = (added.iter())
        .map(|entry| (entry.piece.instances.start, entry.clone()))
        .collect();
    assert_every_reading_run_copies_the_pixels_its_pieces_draw_within_its_batch_and_no_pixel_beyond_them(
        &planned,
        &by_id,
        extent,
        batch_reads.as_ref(),
    )?;
    let runs = planned.drawn()?;
    let in_drawn_order: Vec<u32> = (runs.iter())
        .flat_map(|run| match run {
            Drawn::Pieces(pieces) | Drawn::ReadingDestination(pieces) => pieces.clone(),
            Drawn::Closed => Vec::new(),
        })
        .collect();
    let reading_run: HashMap<u32, usize> = (runs.iter().enumerate())
        .flat_map(|(at, run)| match run {
            Drawn::ReadingDestination(pieces) => pieces.iter().map(|&piece| (piece, at)).collect(),
            Drawn::Pieces(_) | Drawn::Closed => Vec::new(),
        })
        .collect();
    let position: HashMap<u32, usize> = (in_drawn_order.iter().copied()).zip(0..).collect();
    assert_eq!(in_drawn_order.len(), added.len());
    assert_eq!(position.len(), added.len());
    for (earlier, one) in added.iter().enumerate() {
        for other in &added[earlier + 1..] {
            if share_a_pixel(one, other) {
                let (one_id, other_id) = (one.piece.instances.start, other.piece.instances.start);
                assert!(
                    position[&one_id] < position[&other_id],
                    "{one:?} is drawn after {other:?}"
                );
                assert!(
                    !reading_run.contains_key(&one_id)
                        || reading_run.get(&one_id) != reading_run.get(&other_id),
                    "{one:?} and {other:?} read their destination in one run"
                );
            }
        }
    }
    Ok(())
}

fn glyph_side_or_now_and_then_a_large_side(
    shuffled: &mut Shuffled,
    glyph_sides: Range<u32>,
) -> Result<u32, TryFromIntError> {
    if shuffled.below(20)? == 0 {
        Ok(160)
    } else {
        Ok(glyph_sides.start + shuffled.below(glyph_sides.end - glyph_sides.start)?)
    }
}

#[test]
fn every_two_pieces_that_share_a_pixel_are_drawn_in_the_order_they_were_added_and_never_in_one_run_that_reads_its_destination()
-> Result<(), RunTestFailure> {
    assert_random_pieces_keep_their_order_and_their_runs_copy_the_pixels_they_read(
        RandomPass {
            extent: pass_extent()?,
            batch_reads: None,
        },
        |shuffled| glyph_side_or_now_and_then_a_large_side(shuffled, 4..28),
    )
}

#[test]
fn pieces_of_a_few_pixels_spread_over_more_cells_in_a_row_than_one_word_holds_keep_their_order()
-> Result<(), RunTestFailure> {
    assert_random_pieces_keep_their_order_and_their_runs_copy_the_pixels_they_read(
        RandomPass {
            extent: pass_extent()?,
            batch_reads: None,
        },
        |shuffled| glyph_side_or_now_and_then_a_large_side(shuffled, 1..4),
    )
}

#[test]
fn runs_of_pieces_that_read_their_destination_copy_every_pixel_their_pieces_draw_within_the_batch_and_no_pixel_beyond_their_pieces()
-> Result<(), RunTestFailure> {
    assert_random_pieces_keep_their_order_and_their_runs_copy_the_pixels_they_read(
        RandomPass {
            extent: pass_extent()?,
            batch_reads: Some(pixels(100..300, 50..350)),
        },
        |shuffled| glyph_side_or_now_and_then_a_large_side(shuffled, 4..28),
    )
}

#[test]
fn each_run_split_from_a_batch_that_reads_its_destination_copies_only_the_pixels_of_its_own_pieces()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::Multiply, Some(pixels(0..12, 0..PASS_SIDE)));
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, glyph(1, 0, [5, 0, 15, 10])?);
    assert_eq!(
        reads(&mut pass)?,
        [Some(pixels(0..10, 0..10)), Some(pixels(5..12, 0..10))]
    );
    Ok(())
}

#[test]
fn a_piece_that_reads_its_destination_and_draws_no_pixel_joins_the_run_before_it_without_widening_its_copy()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::Multiply, Some(pass_extent()?.pixel_range()));
    add_piece(&mut pass, batch, glyph(0, 0, [20, 0, 30, 10])?);
    add_piece(&mut pass, batch, glyph_drawing_no_pixel(1, 0));
    let planned = planned(&mut pass)?;
    assert_eq!(planned.drawn()?, reading(&[&[0, 1]]));
    assert_eq!(planned.reads(), [Some(pixels(20..30, 0..10))]);
    Ok(())
}

#[test]
fn a_run_of_pieces_that_read_their_destination_and_draw_no_pixel_is_omitted()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::Multiply, Some(pass_extent()?.pixel_range()));
    add_piece(&mut pass, batch, glyph_drawing_no_pixel(0, 0));
    assert_eq!(reads(&mut pass)?, []);
    Ok(())
}

#[test]
fn a_piece_that_draws_no_pixel_joins_the_earlier_run_of_its_page_across_a_later_run_over_its_place()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, glyph(1, 1, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, glyph_drawing_no_pixel(2, 0));
    assert_eq!(drawn(&mut pass)?, pieces(&[&[0, 2], &[1]]));
    Ok(())
}

#[test]
fn a_pass_on_a_larger_surface_after_a_smaller_one_keeps_pieces_beyond_the_smaller_one_that_read_their_destination_apart()
-> Result<(), RunTestFailure> {
    let small_extent = PixelExtent::new(64, 64)?;
    let mut pass = PassPieces::new(small_extent);
    let batch = pass.start_batch(BlendMode::Multiply, None);
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, glyph(1, 0, [5, 0, 15, 10])?);
    let small = planned(&mut pass)?;
    assert_eq!(small.drawn()?, reading(&[&[0], &[1]]));
    let wide_extent = PixelExtent::new(4000, 40)?;
    pass.reset(wide_extent);
    let batch = pass.start_batch(BlendMode::Multiply, None);
    add_piece(&mut pass, batch, glyph(0, 0, [3000, 20, 3010, 30])?);
    add_piece(&mut pass, batch, glyph(1, 0, [3005, 20, 3015, 30])?);
    add_piece(&mut pass, batch, glyph(2, 0, [3020, 20, 3030, 30])?);
    let wide = planned(&mut pass)?;
    assert_eq!(wide.drawn()?, reading(&[&[0], &[1, 2]]));
    Ok(())
}

#[test]
fn pieces_that_read_their_destination_join_only_the_run_before_them_in_their_batch()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let first = pass.start_batch(BlendMode::Multiply, None);
    add_piece(&mut pass, first, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, first, glyph(1, 0, [10, 0, 20, 10])?);
    add_piece(&mut pass, first, glyph(2, 1, [20, 0, 30, 10])?);
    add_piece(&mut pass, first, glyph(3, 0, [30, 0, 40, 10])?);
    let second = pass.start_batch(BlendMode::Multiply, None);
    add_piece(&mut pass, second, glyph(4, 0, [40, 0, 50, 10])?);
    assert_eq!(drawn(&mut pass)?, reading(&[&[0, 1], &[2], &[3], &[4]]));
    Ok(())
}

#[test]
fn a_piece_that_reads_its_destination_opens_a_new_run_over_a_pixel_of_the_run_before_it()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::Plus, None);
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, glyph(1, 0, [10, 0, 20, 10])?);
    add_piece(&mut pass, batch, glyph(2, 0, [15, 0, 25, 10])?);
    add_piece(&mut pass, batch, glyph(3, 0, [0, 0, 10, 10])?);
    assert_eq!(drawn(&mut pass)?, reading(&[&[0, 1], &[2, 3]]));
    Ok(())
}

#[test]
fn pixels_drawn_in_an_earlier_pass_keep_no_glyph_from_joining_the_run_of_its_page()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let earlier = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, earlier, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, earlier, glyph(1, 1, [40, 0, 50, 10])?);
    assert_eq!(drawn(&mut pass)?, pieces(&[&[0], &[1]]));
    let later = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, later, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, later, glyph(1, 1, [20, 0, 30, 10])?);
    add_piece(&mut pass, later, glyph(2, 0, [40, 0, 50, 10])?);
    assert_eq!(drawn(&mut pass)?, pieces(&[&[0, 2], &[1]]));
    Ok(())
}

#[test]
fn a_piece_joins_no_run_drawn_before_a_run_that_reads_its_destination() -> Result<(), RunTestFailure>
{
    let mut pass = default_pass()?;
    let over = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, over, glyph(0, 0, [0, 0, 10, 10])?);
    let plus = pass.start_batch(BlendMode::Plus, None);
    add_piece(&mut pass, plus, glyph(1, 1, [20, 0, 30, 10])?);
    let over_again = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, over_again, glyph(2, 0, [40, 0, 50, 10])?);
    assert_eq!(
        drawn(&mut pass)?,
        [
            Drawn::Pieces(vec![0]),
            Drawn::ReadingDestination(vec![1]),
            Drawn::Pieces(vec![2])
        ]
    );
    Ok(())
}

#[test]
fn no_piece_joins_a_run_across_a_closed_run() -> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    pass.add_closed(GeometryRun::Program {
        sight: ProgramSight {
            fades: Vec::new(),
            read: pixels(13..58, 9..41),
            blur: None,
        },
        runs: Vec::new(),
    });
    add_piece(&mut pass, batch, glyph(1, 0, [20, 0, 30, 10])?);
    assert_eq!(
        drawn(&mut pass)?,
        [
            Drawn::Pieces(vec![0]),
            Drawn::Closed,
            Drawn::Pieces(vec![1])
        ]
    );
    Ok(())
}

mod coalescing;
mod coverage_program_pieces;
mod earliest_joining;
mod error_recovery;
mod tight_scissors;
