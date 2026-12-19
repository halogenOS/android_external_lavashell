// SPDX-License-Identifier: GPL-3.0-only
use super::{brushed_piece, page};
use crate::packing::runs::tests::{
    PieceRouting, RunTestFailure, add_piece, default_pass, pieces, planned_by,
};
use crate::steps::{ImageTexture, Shading};
use crate::workload::{DrawnShading, WorkloadTracker};
use lavashell_draw::{AtlasFormat, BlendMode};
use lavashell_draw_shaders::{
    BlendRoute, Brushing, MenuGroup, MenuGroups, Partition, ShaderFeature, ShaderFeatures,
};
use lavashell_enum_values::FlagSet;

fn uniform_cost(menu: MenuGroup, needs: ShaderFeatures) -> Option<u128> {
    menu.group().serves(needs).then_some(0)
}

#[test]
fn partition_without_axis_rounded_refuses_to_promote_partial_rects_into_full()
-> Result<(), RunTestFailure> {
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]);
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);
    let partition = Partition::of(
        MenuGroups::new([MenuGroup::PartialRects, MenuGroup::Full]),
        uniform_cost,
    );
    assert_eq!(partition.group_of(partial), MenuGroup::PartialRects.group());
    assert_eq!(partition.group_of(axis), MenuGroup::Full.group());

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut pass,
        batch,
        brushed_piece(0, None, None, partial, [0, 0, 40, 40])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(1, None, None, axis, [50, 0, 90, 40])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(2, None, None, partial, [100, 0, 120, 40])?,
    );

    let mut workload = WorkloadTracker::default();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: Some(&mut workload),
    };
    let planned = planned_by(&mut pass, &mut routing)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 2], &[1]]));
    let shadings: Vec<_> = planned.draw_runs().map(|run| run.shading).collect();
    assert_eq!(
        shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::PartialRects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::Full.group()),
        ]
    );
    assert_eq!(
        workload.adjacent().collect::<Vec<_>>(),
        [(partial, axis, 1), (axis, partial, 1)]
    );
    assert_eq!(
        workload.pixels().collect::<Vec<_>>(),
        [(partial, 2400), (axis, 1600)]
    );
    Ok(())
}

#[test]
fn partial_rects_run_refuses_promotion_when_combined_needs_map_to_full()
-> Result<(), RunTestFailure> {
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]);
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);
    let combined = partial.union(axis);
    let partition = Partition::of(
        MenuGroups::new([MenuGroup::PartialRects, MenuGroup::AxisRounded]),
        |menu, needs| {
            if menu == MenuGroup::AxisRounded && needs == combined {
                None
            } else {
                Some(0)
            }
        },
    );
    assert_eq!(partition.group_of(partial), MenuGroup::PartialRects.group());
    assert_eq!(partition.group_of(axis), MenuGroup::AxisRounded.group());
    assert_eq!(partition.group_of(combined), MenuGroup::Full.group());

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut pass,
        batch,
        brushed_piece(0, None, None, partial, [0, 0, 40, 40])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(1, None, None, axis, [50, 0, 90, 40])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(2, None, None, partial, [100, 0, 120, 40])?,
    );

    let mut workload = WorkloadTracker::default();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: Some(&mut workload),
    };
    let planned = planned_by(&mut pass, &mut routing)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 2], &[1]]));
    let shadings: Vec<_> = planned.draw_runs().map(|run| run.shading).collect();
    assert_eq!(
        shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::PartialRects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
        ]
    );
    assert_eq!(
        workload.adjacent().collect::<Vec<_>>(),
        [(partial, axis, 1), (axis, partial, 1)]
    );
    assert_eq!(
        workload.pixels().collect::<Vec<_>>(),
        [(partial, 2400), (axis, 1600)]
    );
    Ok(())
}

#[test]
fn workload_records_finalized_coalesced_shape_and_omits_only_eliminated_shape_axis_switches()
-> Result<(), RunTestFailure> {
    let r8 = page(AtlasFormat::R8, 0);
    let ramp = ImageTexture::Atlas(page(AtlasFormat::Rgba16F, 0));
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]).closed();
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]).closed();
    let edges = ShaderFeatures::new([ShaderFeature::Edges]).closed();
    let specs = [
        (None, None, partial, [0, 0, 20, 10]),
        (None, None, axis, [20, 0, 30, 10]),
        (None, None, edges, [30, 0, 40, 10]),
        (None, Some(ramp.clone()), partial, [40, 0, 50, 10]),
        (None, Some(ramp), axis, [50, 0, 60, 10]),
        (Some(r8), None, partial, [60, 0, 70, 10]),
        (Some(r8), None, axis, [70, 0, 80, 10]),
    ];

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    for (index, (mask, image, needs, bounds)) in specs.into_iter().enumerate() {
        add_piece(
            &mut pass,
            batch,
            brushed_piece(u32::try_from(index)?, mask, image, needs, bounds)?,
        );
    }

    let partition = Partition::specialized();
    let mut workload = WorkloadTracker::default();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: Some(&mut workload),
    };
    let planned = planned_by(&mut pass, &mut routing)?;
    assert_eq!(
        planned.drawn()?,
        pieces(&[&[0, 1], &[2], &[3], &[4], &[5], &[6]])
    );

    let route = BlendRoute::SingleSource(BlendMode::SrcOver);
    let drawn: Vec<_> = workload.drawn().collect();
    for (brushing, needs) in [
        (Brushing::Shape, axis),
        (Brushing::Ramp, partial),
        (Brushing::Ramp, axis),
        (Brushing::Glyph, partial),
        (Brushing::Glyph, axis),
    ] {
        assert!(drawn.contains(&DrawnShading {
            brushing,
            route,
            needs,
        }));
    }
    assert!(!drawn.contains(&DrawnShading {
        brushing: Brushing::Shape,
        route,
        needs: partial,
    }));
    assert_eq!(
        workload.pixels().collect::<Vec<_>>(),
        [(partial, 200), (axis, 500), (edges, 100)]
    );
    assert_eq!(
        workload.adjacent().collect::<Vec<_>>(),
        [(partial, axis, 2), (axis, edges, 1)]
    );
    Ok(())
}

#[test]
fn workload_under_specialized_keeps_plain_rects_separate_from_axis_rounded()
-> Result<(), RunTestFailure> {
    let plain = ShaderFeatures::default();
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]).closed();
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]).closed();

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut pass,
        batch,
        brushed_piece(0, None, None, plain, [0, 0, 20, 10])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(1, None, None, axis, [20, 0, 30, 10])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(2, None, None, partial, [30, 0, 50, 10])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(3, None, None, plain, [50, 0, 60, 10])?,
    );

    let partition = Partition::specialized();
    let mut workload = WorkloadTracker::default();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: Some(&mut workload),
    };
    let planned = planned_by(&mut pass, &mut routing)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 3], &[1, 2]]));
    let shadings: Vec<_> = planned.draw_runs().map(|run| run.shading).collect();
    assert_eq!(
        shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
        ]
    );

    let route = BlendRoute::SingleSource(BlendMode::SrcOver);
    let drawn: Vec<_> = workload.drawn().collect();
    assert!(drawn.contains(&DrawnShading {
        brushing: Brushing::Shape,
        route,
        needs: plain,
    }));
    assert!(drawn.contains(&DrawnShading {
        brushing: Brushing::Shape,
        route,
        needs: axis,
    }));
    assert!(!drawn.contains(&DrawnShading {
        brushing: Brushing::Shape,
        route,
        needs: partial,
    }));
    assert_eq!(
        workload.pixels().collect::<Vec<_>>(),
        [(plain, 300), (axis, 300)]
    );
    assert_eq!(
        workload.adjacent().collect::<Vec<_>>(),
        [(plain, axis, 1), (partial, plain, 1)]
    );
    Ok(())
}

#[test]
fn partition_without_rects_coalesces_axis_shapes_without_promoting_plain_workload_needs()
-> Result<(), RunTestFailure> {
    let plain = ShaderFeatures::default();
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);
    let partition = Partition::of(
        MenuGroups::new([MenuGroup::AxisRounded, MenuGroup::Full]),
        uniform_cost,
    );
    assert_eq!(partition.group_of(plain), MenuGroup::AxisRounded.group());
    assert_eq!(partition.group_of(axis), MenuGroup::AxisRounded.group());

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut pass,
        batch,
        brushed_piece(0, None, None, plain, [0, 0, 20, 10])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(1, None, None, axis, [20, 0, 30, 10])?,
    );

    let mut workload = WorkloadTracker::default();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: Some(&mut workload),
    };
    let planned = planned_by(&mut pass, &mut routing)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 1]]));
    assert_eq!(workload.adjacent().collect::<Vec<_>>(), []);
    assert_eq!(
        workload.pixels().collect::<Vec<_>>(),
        [(plain, 200), (axis, 100)]
    );
    Ok(())
}
