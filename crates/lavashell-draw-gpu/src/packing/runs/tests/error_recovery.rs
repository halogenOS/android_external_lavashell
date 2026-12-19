// SPDX-License-Identifier: GPL-3.0-only
use super::drawn_pixels::PixelBox;
use super::*;
use lavashell_draw_shaders::BlendRoute;

#[test]
fn reusing_pass_pieces_after_plan_error_leaks_no_runs_or_drawn_pixels_into_next_pass()
-> Result<(), RunTestFailure> {
    let extent = pass_extent()?;
    let scissor = extent.pixel_range();
    let partition = Partition::full();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: None,
    };
    let mut pass = PassPieces::new(extent);

    let first_batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, first_batch, glyph(0, 0, [0, 0, 20, 20])?);
    add_piece(&mut pass, first_batch, glyph(1, 1, [0, 0, 20, 20])?);
    let second_batch = pass.start_batch(BlendMode::Multiply, Some(pixels(0..40, 0..40)));
    add_piece(&mut pass, second_batch, glyph(2, 0, [20, 0, 40, 20])?);

    let mut ordered_runs = 0_usize;
    let mut partial = Vec::new();
    let failed = pass.plan_runs_into(
        &scissor,
        DualSource::Supported,
        &mut routing,
        |pieces| {
            assert_ne!(pieces, []);
            ordered_runs += 1;
            if ordered_runs == 2 {
                return Err(GpuDrawError::TooLarge {
                    value: CountedValue::InstanceCount,
                });
            }
            Ok(0..1)
        },
        &mut partial,
    );
    assert!(matches!(
        failed,
        Err(GpuDrawError::TooLarge {
            value: CountedValue::InstanceCount,
        })
    ));
    assert!(pass.planned.is_empty());
    assert!(pass.batches.is_empty());
    assert!(pass.items.is_empty());
    assert_eq!(pass.drawn_boxes.piece_unions().next(), None);
    assert_eq!(pass.drawn_boxes.item_count(), 0);
    assert!(pass.open_index.runs_by_key.is_empty());
    assert!(
        pass.open_index
            .axis_shape_runs
            .candidates(BlendRoute::SingleSource(BlendMode::SrcOver))
            .is_none()
    );

    let next_batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, next_batch, glyph(10, 0, [0, 0, 20, 20])?);
    add_piece(&mut pass, next_batch, glyph(11, 1, [40, 0, 60, 20])?);
    add_piece(&mut pass, next_batch, glyph(12, 0, [60, 0, 80, 20])?);
    assert_eq!(drawn(&mut pass)?, pieces(&[&[10, 12], &[11]]));
    Ok(())
}

#[test]
fn clear_discards_queued_batches_items_planned_runs_and_drawn_pixels_before_next_pass()
-> Result<(), RunTestFailure> {
    let extent = pass_extent()?;
    let partition = Partition::full();
    let mut pass = PassPieces::new(extent);
    let stale_batch = pass.start_batch(BlendMode::Multiply, Some(pixels(0..50, 0..50)));
    add_piece(&mut pass, stale_batch, glyph(0, 0, [0, 0, 20, 20])?);
    add_piece(&mut pass, stale_batch, glyph(1, 1, [20, 0, 40, 20])?);

    let source = PieceSource::Brushed {
        mask: Some(AtlasPage {
            format: AtlasFormat::R8,
            index: 0,
        }),
        image: None,
    };
    let shading = source.shading(partition.group_of(ShaderFeatures::default()));
    let key = RunKey {
        route: BlendRoute::SingleSource(BlendMode::SrcOver),
        source,
        shading,
    };
    let open = pass
        .open_runs
        .take(RunState::Exact(key.clone()), stale_batch);
    pass.planned.push_back(PlannedRun::Open(open));
    pass.open_index.record_exact(key, 0);
    pass.open_index
        .record_axis_shape(BlendRoute::SingleSource(BlendMode::SrcOver), 0);
    let stale_box = PixelBox::from_rect(PixelRect::from_edges(0.0, 0.0, 100.0, 100.0)?, extent);
    assert!(stale_box.is_some());
    if let Some(stale_box) = stale_box
        && let Some(query) = PixelBoxQuery::from_boxes(&[stale_box])
    {
        pass.open_index.drawn.add_piece(query, 99)?;
    }

    assert!(!pass.planned.is_empty());
    assert!(!pass.batches.is_empty());
    assert!(!pass.items.is_empty());
    assert!(!pass.open_index.runs_by_key.is_empty());
    assert!(
        pass.open_index
            .axis_shape_runs
            .candidates(BlendRoute::SingleSource(BlendMode::SrcOver))
            .is_some()
    );

    pass.clear();

    assert!(pass.planned.is_empty());
    assert!(pass.batches.is_empty());
    assert!(pass.items.is_empty());
    assert_eq!(pass.drawn_boxes.piece_unions().next(), None);
    assert_eq!(pass.drawn_boxes.item_count(), 0);
    assert!(pass.open_index.runs_by_key.is_empty());
    assert!(
        pass.open_index
            .axis_shape_runs
            .candidates(BlendRoute::SingleSource(BlendMode::SrcOver))
            .is_none()
    );

    let fresh_batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, fresh_batch, glyph(7, 0, [0, 0, 20, 20])?);
    add_piece(&mut pass, fresh_batch, glyph(8, 1, [40, 0, 60, 20])?);
    add_piece(&mut pass, fresh_batch, glyph(9, 0, [60, 0, 80, 20])?);
    assert_eq!(drawn(&mut pass)?, pieces(&[&[7, 9], &[8]]));
    Ok(())
}
