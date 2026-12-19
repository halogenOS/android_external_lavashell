// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn ring_shape(id: u32, needs: ShaderFeatures, quads: &[[u32; 4]]) -> Result<TestPiece, DrawError> {
    let rects = (quads.iter())
        .map(|&[left, top, right, bottom]| {
            let [left, top, right, bottom] = [left, top, right, bottom].map(f64::from);
            PixelRect::from_edges(left, top, right, bottom)
        })
        .collect::<Result<Vec<_>, DrawError>>()?;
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
        drawn: DrawnQuads::from_slice(&rects),
    })
}

#[test]
fn non_overlapping_alternating_feature_sets_join_their_earliest_feasible_runs()
-> Result<(), RunTestFailure> {
    let rects = ShaderFeatures::default();
    let edges = ShaderFeatures::new([ShaderFeature::Edges]);
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, shape(0, rects, [0, 0, 40, 40])?);
    add_piece(&mut pass, batch, shape(1, edges, [0, 0, 40, 40])?);
    add_piece(&mut pass, batch, shape(2, rects, [0, 0, 40, 40])?);
    add_piece(&mut pass, batch, shape(3, rects, [100, 0, 140, 40])?);
    add_piece(&mut pass, batch, shape(4, edges, [100, 0, 140, 40])?);
    add_piece(&mut pass, batch, shape(5, rects, [100, 0, 140, 40])?);
    let partition = Partition::specialized();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: None,
    };
    let planned = planned_by(&mut pass, &mut routing)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 3], &[1, 4], &[2, 5]]));

    let mut disjoint = default_pass()?;
    let batch = disjoint.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut disjoint, batch, shape(0, rects, [0, 0, 40, 40])?);
    add_piece(&mut disjoint, batch, shape(1, edges, [50, 0, 90, 40])?);
    add_piece(&mut disjoint, batch, shape(2, rects, [100, 0, 140, 40])?);
    add_piece(&mut disjoint, batch, shape(3, edges, [150, 0, 190, 40])?);
    let mut routing = PieceRouting {
        partition: &partition,
        workload: None,
    };
    let planned_disjoint = planned_by(&mut disjoint, &mut routing)?;
    assert_eq!(planned_disjoint.drawn()?, pieces(&[&[0, 2], &[1, 3]]));
    Ok(())
}

#[test]
fn a_piece_inside_the_hollow_middle_of_a_four_strip_ring_does_not_falsely_overlap_the_ring()
-> Result<(), RunTestFailure> {
    let rects = ShaderFeatures::default();
    let edges = ShaderFeatures::new([ShaderFeature::Edges]);
    let ring = [
        [10, 10, 110, 20],
        [10, 100, 110, 110],
        [10, 20, 20, 100],
        [100, 20, 110, 100],
    ];
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, shape(0, rects, [30, 30, 90, 90])?);
    add_piece(&mut pass, batch, ring_shape(1, edges, &ring)?);
    add_piece(&mut pass, batch, shape(2, rects, [35, 35, 85, 85])?);
    let partition = Partition::specialized();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: None,
    };
    let planned = planned_by(&mut pass, &mut routing)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 2], &[1]]));

    let mut overlapping = default_pass()?;
    let batch = overlapping.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut overlapping, batch, shape(0, rects, [30, 30, 90, 90])?);
    add_piece(&mut overlapping, batch, ring_shape(1, edges, &ring)?);
    add_piece(&mut overlapping, batch, shape(2, rects, [15, 15, 50, 50])?);
    let mut routing = PieceRouting {
        partition: &partition,
        workload: None,
    };
    let planned_overlap = planned_by(&mut overlapping, &mut routing)?;
    assert_eq!(planned_overlap.drawn()?, pieces(&[&[0], &[1], &[2]]));
    Ok(())
}

#[test]
fn multi_candidate_latest_run_still_picks_earliest_or_middle_or_latest_candidate()
-> Result<(), RunTestFailure> {
    let rects = ShaderFeatures::default();
    let edges = ShaderFeatures::new([ShaderFeature::Edges]);
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, shape(0, rects, [0, 0, 40, 40])?);
    add_piece(&mut pass, batch, shape(1, edges, [0, 0, 40, 40])?);
    add_piece(&mut pass, batch, shape(2, rects, [0, 0, 40, 40])?);
    add_piece(&mut pass, batch, shape(3, edges, [0, 0, 40, 40])?);
    add_piece(&mut pass, batch, shape(4, rects, [0, 0, 40, 40])?);
    add_piece(&mut pass, batch, shape(5, edges, [100, 0, 140, 40])?);
    add_piece(&mut pass, batch, shape(6, rects, [100, 0, 140, 40])?);
    add_piece(&mut pass, batch, shape(7, rects, [200, 0, 240, 40])?);
    add_piece(&mut pass, batch, shape(8, rects, [0, 0, 40, 40])?);
    let partition = Partition::specialized();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: None,
    };
    let planned = planned_by(&mut pass, &mut routing)?;
    assert_eq!(
        planned.drawn()?,
        pieces(&[&[0, 7], &[1, 5], &[2, 6], &[3], &[4, 8]])
    );
    Ok(())
}
