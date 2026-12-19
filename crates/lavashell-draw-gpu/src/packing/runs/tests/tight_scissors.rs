// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn each_run_tightens_its_scissor_to_its_drawn_pieces_intersected_with_pass_scissor()
-> Result<(), RunTestFailure> {
    let extent = PixelExtent::new(1440, 3120)?;
    let pass_scissor = pixels(20..1420, 0..3120);
    let mut pass = PassPieces::new(extent);
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut pass,
        batch,
        shape(0, ShaderFeatures::default(), [10, 0, 500, 413])?,
    );
    add_piece(
        &mut pass,
        batch,
        shape(1, ShaderFeatures::default(), [600, 40, 1440, 300])?,
    );
    add_piece(&mut pass, batch, glyph(2, 0, [100, 2714, 1340, 3078])?);

    let planned = planned_in(&mut pass, &pass_scissor)?;
    let scissors: Vec<PixelRange> = planned.draw_runs().map(|run| run.scissor.clone()).collect();
    assert_eq!(
        scissors,
        [pixels(20..1420, 0..413), pixels(100..1340, 2714..3078)]
    );
    Ok(())
}

#[test]
fn fractional_bounds_expand_to_covered_pixels_and_disjoint_or_undrawn_runs_are_skipped()
-> Result<(), RunTestFailure> {
    let extent = PixelExtent::new(400, 400)?;
    let pass_scissor = pixels(15..300, 10..200);
    let mut pass = PassPieces::new(extent);
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut pass,
        batch,
        TestPiece {
            piece: RunPiece {
                coverage: Coverage::Shared,
                blend: PieceBlend::Batch,
                source: PieceSource::Brushed {
                    mask: None,
                    image: None,
                },
                drawn_bounds: None,
                range: RangeId::Frame,
                instances: 0..1,
                needs: ShaderFeatures::default(),
            },
            drawn: DrawnQuads::One(PixelRect::from_edges(10.25, 20.5, 45.75, 60.125)?),
        },
    );
    add_piece(&mut pass, batch, glyph(1, 0, [310, 210, 390, 290])?);
    add_piece(&mut pass, batch, glyph_drawing_no_pixel(2, 1));

    let planned = planned_in(&mut pass, &pass_scissor)?;
    let scissors: Vec<PixelRange> = planned.draw_runs().map(|run| run.scissor.clone()).collect();
    assert_eq!(scissors, [pixels(15..46, 20..61)]);
    assert_eq!(planned.order, [0]);
    Ok(())
}

#[test]
fn recycled_open_runs_clear_pieces_bounds_and_workload_pieces_across_passes()
-> Result<(), RunTestFailure> {
    let extent = PixelExtent::new(400, 400)?;
    let pass_scissor = pixels(0..100, 0..100);
    let plain = ShaderFeatures::default();
    let edged = ShaderFeatures::new([ShaderFeature::Edges]);
    let partition = Partition::full();
    let mut pass = PassPieces::new(extent);

    let first_batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, first_batch, glyph(0, 0, [200, 200, 240, 240])?);
    add_piece(&mut pass, first_batch, shape(1, edged, [10, 10, 30, 30])?);
    let mut first_workload = WorkloadTracker::default();
    let mut first_routing = PieceRouting {
        partition: &partition,
        workload: Some(&mut first_workload),
    };
    let first = planned_by_in(&mut pass, &pass_scissor, &mut first_routing)?;
    assert_eq!(first.drawn()?, pieces(&[&[1]]));
    assert_eq!(
        first_workload.pixels().collect::<Vec<_>>(),
        [(plain, 1600), (edged, 400)]
    );

    let second_batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, second_batch, shape(2, plain, [40, 40, 60, 60])?);
    let mut second_workload = WorkloadTracker::default();
    let mut second_routing = PieceRouting {
        partition: &partition,
        workload: Some(&mut second_workload),
    };
    let second = planned_by_in(&mut pass, &pass_scissor, &mut second_routing)?;
    assert_eq!(second.drawn()?, pieces(&[&[2]]));
    let draw_runs: Vec<&DrawRun<StandInSampling>> = second.draw_runs().collect();
    assert_eq!(draw_runs.len(), 1);
    assert_eq!(draw_runs[0].scissor, pixels(40..60, 40..60));
    assert_eq!(second_workload.pixels().collect::<Vec<_>>(), [(plain, 400)]);
    Ok(())
}
