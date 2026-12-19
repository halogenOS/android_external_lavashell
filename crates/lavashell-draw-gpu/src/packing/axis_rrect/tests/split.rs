// SPDX-License-Identifier: GPL-3.0-only
use super::{AxisGeometryTestFailure, make_shape};
use crate::packing::axis_rrect::split::{is_strictly_outside, split_axis_quads};
use crate::packing::axis_rrect::{AxisRrectGeometry, Containment};
use crate::packing::geometry::rect_area;
use crate::packing::test_support::assert_pairwise_disjoint;
use lavashell_draw::{
    AffineTransform, CornerRadii, CornerRadius, PixelExtent, PixelRect, RoundedRectShape,
};
use std::f64::consts::PI;

fn verify_exact_partition(
    shape: &RoundedRectShape,
    quad: PixelRect,
) -> Result<(f64, f64), AxisGeometryTestFailure> {
    let geometry = AxisRrectGeometry::of(shape).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let (record, is_sharp) = geometry
        .record()?
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    assert!(!is_sharp);
    let narrowed = AxisRrectGeometry::from_record(record);
    let split = split_axis_quads(&geometry, &narrowed, &[quad])?;
    let mut all = Vec::with_capacity(split.interior.len() + split.rim.len());
    for &rect in &split.interior {
        assert_eq!(
            geometry.contains_rect_with_narrowed(&narrowed, rect)?,
            Containment::Enclosed
        );
        assert_eq!(rect.min_x().fract(), 0.0);
        assert_eq!(rect.min_y().fract(), 0.0);
        assert_eq!(rect.max_x().fract(), 0.0);
        assert_eq!(rect.max_y().fract(), 0.0);
        all.push(rect);
    }
    for &rect in &split.rim {
        assert!(!is_strictly_outside(&narrowed, rect));
        assert_eq!(rect.min_x().fract(), 0.0);
        assert_eq!(rect.min_y().fract(), 0.0);
        assert_eq!(rect.max_x().fract(), 0.0);
        assert_eq!(rect.max_y().fract(), 0.0);
        all.push(rect);
    }
    assert_pairwise_disjoint(&all);
    for &rect in &all {
        assert!(rect.min_x() >= quad.min_x() && rect.max_x() <= quad.max_x());
        assert!(rect.min_y() >= quad.min_y() && rect.max_y() <= quad.max_y());
    }

    let limit = PixelExtent::new(4096, 4096)?;
    let shifted = |rect: PixelRect| {
        PixelRect::from_edges(
            rect.min_x() - quad.min_x(),
            rect.min_y() - quad.min_y(),
            rect.max_x() - quad.min_x(),
            rect.max_y() - quad.min_y(),
        )
    };
    let quad_range = shifted(quad)?
        .pixel_range(limit)
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let width = usize::try_from(quad_range.columns.end)?;
    let height = usize::try_from(quad_range.rows.end)?;
    let mut counts = vec![0_u8; width * height];
    for &rect in &all {
        let range = shifted(rect)?
            .pixel_range(limit)
            .ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
        for row in range.rows {
            let row_idx = usize::try_from(row)?;
            for col in range.columns.clone() {
                let col_idx = usize::try_from(col)?;
                counts[row_idx * width + col_idx] =
                    counts[row_idx * width + col_idx].saturating_add(1);
            }
        }
    }
    for row in 0..quad_range.rows.end {
        let row_idx = usize::try_from(row)?;
        let y = quad.min_y() + f64::from(row);
        for col in 0..quad_range.columns.end {
            let col_idx = usize::try_from(col)?;
            let x = quad.min_x() + f64::from(col);
            let hits = counts[row_idx * width + col_idx];
            let pixel = PixelRect::from_edges(x, y, x + 1.0, y + 1.0)?;
            if is_strictly_outside(&narrowed, pixel) {
                assert!(hits <= 1, "outside pixel ({x}, {y}) covered {hits} times");
            } else {
                assert_eq!(hits, 1, "pixel ({x}, {y}) covered {hits} times");
            }
        }
    }

    let interior_area: f64 = split.interior.iter().copied().map(rect_area).sum();
    let rim_area: f64 = split.rim.iter().copied().map(rect_area).sum();
    Ok((interior_area, rim_area))
}

#[test]
fn card_split_promotes_three_interior_strips_and_preserves_exact_partition()
-> Result<(), AxisGeometryTestFailure> {
    let shape = make_shape(
        [10.0, 20.0, 210.0, 140.0],
        CornerRadii::uniform(16.0)?,
        AffineTransform::IDENTITY,
    )?;
    let quad = shape.bounds().covered_pixels();
    let (interior, rim) = verify_exact_partition(&shape, quad)?;
    assert!(interior / rect_area(quad) > 0.94);
    assert!(rim < rect_area(quad) * 0.06);
    Ok(())
}

#[test]
fn large_circle_split_covers_over_eighty_percent_with_rects_and_culls_outer_corners()
-> Result<(), AxisGeometryTestFailure> {
    let radius = 385.0;
    let diameter = radius * 2.0;
    let shape = make_shape(
        [0.0, 0.0, diameter, diameter],
        CornerRadii::uniform(radius)?,
        AffineTransform::IDENTITY,
    )?;
    let quad = shape.bounds().covered_pixels();
    let (interior, rim) = verify_exact_partition(&shape, quad)?;
    let circle_area = PI * radius * radius;
    let culled = rect_area(quad) - interior - rim;
    assert!(
        interior / circle_area > 0.88,
        "interior={interior} circle={circle_area}"
    );
    assert!(
        culled / rect_area(quad) > 0.13,
        "culled={culled} bbox={}",
        rect_area(quad)
    );
    assert!(
        rim / rect_area(quad) < 0.18,
        "rim={rim} bbox={}",
        rect_area(quad)
    );
    Ok(())
}

#[test]
fn small_circle_pills_asymmetric_subpixel_and_tiny_shapes_partition_exactly()
-> Result<(), AxisGeometryTestFailure> {
    let cases = [
        make_shape(
            [12.0, 14.0, 132.0, 134.0],
            CornerRadii::uniform(60.0)?,
            AffineTransform::IDENTITY,
        )?,
        make_shape(
            [10.25, 10.75, 130.5, 42.25],
            CornerRadii::uniform(16.0)?,
            AffineTransform::IDENTITY,
        )?,
        make_shape(
            [10.0, 10.0, 42.0, 130.0],
            CornerRadii::uniform(16.0)?,
            AffineTransform::IDENTITY,
        )?,
        make_shape(
            [6.4, 18.6, 88.2, 92.3],
            CornerRadii::new(
                CornerRadius::elliptical(3.5, 14.0)?,
                CornerRadius::elliptical(22.0, 6.5)?,
                CornerRadius::elliptical(0.0, 0.0)?,
                CornerRadius::elliptical(11.0, 19.0)?,
            ),
            AffineTransform::IDENTITY,
        )?,
        make_shape(
            [4.25, 4.75, 8.5, 8.25],
            CornerRadii::uniform(2.0)?,
            AffineTransform::IDENTITY,
        )?,
        make_shape(
            [-1420.25, -1420.5, 119.75, 119.5],
            CornerRadii::uniform(770.0)?,
            AffineTransform::IDENTITY,
        )?,
    ];
    for (index, shape) in cases.into_iter().enumerate() {
        let quad = shape
            .bounds()
            .intersect(PixelRect::from_edges(0.0, 0.0, 160.0, 160.0)?)
            .map(PixelRect::covered_pixels)
            .ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
        let (interior, rim) = verify_exact_partition(&shape, quad)?;
        if index == 5 {
            assert_eq!(interior + rim, 0.0);
        } else {
            assert!(interior + rim > 0.0);
        }
    }
    Ok(())
}

#[test]
fn destination_reading_blend_keeps_split_axis_rounded_rect_in_one_axis_rounded_run()
-> Result<(), crate::error::GpuDrawError> {
    use super::{MenuGroup, ShapeKind, pack_specialized, solid};
    use lavashell_draw::{BlendMode, RoundedRect};
    use lavashell_draw_shaders::shader_codes::ShaderCode;

    let card = RoundedRect::new(
        PixelRect::from_edges(20.0, 20.0, 200.0, 140.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let packed = pack_specialized(256, |leaf| {
        leaf.fill_rounded_rect(card, solid().with_blend(BlendMode::Multiply));
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::AxisRounded.group()]);
    assert!(
        packed.runs[0]
            .1
            .iter()
            .any(|instance| instance.shape[0] == ShapeKind::Rect.code() && instance.shape[2] == 1)
    );
    assert!(
        packed.runs[0]
            .1
            .iter()
            .any(|instance| instance.shape[0] == ShapeKind::AxisRoundedRect.code())
    );
    Ok(())
}

#[test]
fn plain_interior_rects_stay_separate_from_axis_rounded_corner_rims()
-> Result<(), crate::error::GpuDrawError> {
    use super::{MenuGroup, ShapeKind, pack_specialized, solid};
    use crate::packing::test_support::{NoExternalImages, NoPrograms, SurfacePacker};
    use crate::packing::{FrameShading, PieceRouting, SurfacePacking};
    use crate::steps::RootStart;
    use crate::workload::WorkloadTracker;
    use crate::{RootInputs, WorkingSpace};
    use lavashell_draw::{
        FramePlanner, FrameSession, FramesInFlight, OutputHeadroom, PixelExtent, RoundedRect,
    };
    use lavashell_draw_shaders::shader_codes::ShaderCode;
    use lavashell_draw_shaders::{DualSource, Partition, ShaderFeature, ShaderFeatures};
    use lavashell_enum_values::FlagSet;

    let card = RoundedRect::new(
        PixelRect::from_edges(20.0, 20.0, 220.0, 140.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let inner_sharp = RoundedRect::sharp(PixelRect::from_edges(60.0, 40.0, 180.0, 120.0)?);
    let inner_rounded = RoundedRect::new(
        PixelRect::from_edges(80.0, 50.0, 160.0, 110.0)?,
        CornerRadii::uniform(8.0)?,
    );
    let packed = pack_specialized(256, |leaf| {
        leaf.fill_rounded_rect(card, solid());
        leaf.fill_rounded_rect(inner_sharp, solid());
        leaf.fill_rounded_rect(inner_rounded, solid());
        Ok(())
    })?;
    assert_eq!(
        packed.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );
    let rects = &packed.runs[0].1;
    let rims = &packed.runs[1].1;
    assert_ne!(rects.len(), 0);
    assert!(
        rects
            .iter()
            .all(|instance| instance.shape[0] == ShapeKind::Rect.code() && instance.shape[2] == 1)
    );
    assert_ne!(rims.len(), 0);
    assert!(
        rims.iter()
            .all(|instance| instance.shape[0] == ShapeKind::AxisRoundedRect.code())
    );

    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(256, 256)?);
    draft.draw(|leaf| leaf.fill_rounded_rect(card, solid()));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut surface = SurfacePacker::with_partition(256, Partition::specialized())?;
    let mut workload = WorkloadTracker::default();
    let progress = FramesInFlight::new(0, 0)?;
    surface.space.start_frame();
    surface.frame.pack_in_space(
        &plan,
        FrameShading {
            dual_source: DualSource::Supported,
            programs: &NoPrograms,
            routing: PieceRouting {
                partition: &Partition::specialized(),
                workload: Some(&mut workload),
            },
        },
        RootInputs {
            external: &NoExternalImages,
            start: RootStart::Planned,
            output_headroom: OutputHeadroom::Unbounded,
        },
        SurfacePacking {
            atlas: &mut surface.atlas,
            space: &mut surface.space,
            path_tiles: &mut surface.path_tiles,
        },
        progress,
        WorkingSpace::LinearRec2020,
    )?;
    let plain_pixels = workload
        .pixels()
        .find_map(|(needs, pixels)| (needs == ShaderFeatures::default()).then_some(pixels))
        .unwrap_or(0);
    let axis_pixels = workload
        .pixels()
        .find_map(|(needs, pixels)| {
            (needs == ShaderFeatures::new([ShaderFeature::AxisRounded]).closed()).then_some(pixels)
        })
        .unwrap_or(0);
    assert_eq!(axis_pixels, 4 * 16 * 16);
    assert_eq!(plain_pixels, 200 * 120 - 4 * 16 * 16);
    Ok(())
}

#[test]
fn program_paint_keeps_split_axis_rounded_rect_in_one_piece()
-> Result<(), crate::error::GpuDrawError> {
    use crate::frame_inputs::ProgramSupport;
    use crate::packing::test_support::{NoExternalImages, SurfacePacker};
    use crate::packing::{FrameShading, PieceRouting, SurfacePacking};
    use crate::steps::{GeometryRun, RootStart, Step};
    use crate::{RootInputs, WorkingSpace};
    use lavashell_draw::{
        FramePlanner, FrameSession, FramesInFlight, NonNegativeScalar, OutputHeadroom, PixelExtent,
        Program, ProgramCall, ProgramId, ReadsDestination, RoundedRect,
    };
    use lavashell_draw_shaders::{DualSource, Partition};

    struct BackdropProgram;

    impl Program for BackdropProgram {
        type Parameters = [f32; 4];
        type Element = ();
        type Reads = ReadsDestination;
    }

    struct AllowAllPrograms;

    impl ProgramSupport for AllowAllPrograms {
        fn draws_program(&self, _: ProgramId) -> bool {
            true
        }
    }

    let card = RoundedRect::new(
        PixelRect::from_edges(20.0, 20.0, 200.0, 140.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let call = ProgramCall::<BackdropProgram>::new(
        [0.0; 4],
        [],
        ReadsDestination {
            reach: NonNegativeScalar::ZERO,
            blur: None,
        },
    );
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(256, 256)?);
    draft.draw(|leaf| leaf.run_program(card, call));
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut packer = SurfacePacker::with_partition(256, Partition::specialized())?;
    let progress = FramesInFlight::new(0, 0)?;
    packer.space.start_frame();
    packer.frame.pack_in_space(
        &plan,
        FrameShading {
            dual_source: DualSource::Supported,
            programs: &AllowAllPrograms,
            routing: PieceRouting {
                partition: &Partition::specialized(),
                workload: None,
            },
        },
        RootInputs {
            external: &NoExternalImages,
            start: RootStart::Planned,
            output_headroom: OutputHeadroom::Unbounded,
        },
        SurfacePacking {
            atlas: &mut packer.atlas,
            space: &mut packer.space,
            path_tiles: &mut packer.path_tiles,
        },
        progress,
        WorkingSpace::LinearRec2020,
    )?;
    let program_draw_count = packer.frame.steps.iter().find_map(|step| match step {
        Step::Geometry { runs, .. } => runs.iter().find_map(|run| match run {
            GeometryRun::Program { runs, .. } => Some(runs.len()),
            GeometryRun::Draw(_) => None,
        }),
        _ => None,
    });
    assert_eq!(program_draw_count, Some(1));
    Ok(())
}

fn split_counts(
    shape: &RoundedRectShape,
    quad: PixelRect,
) -> Result<(usize, usize), AxisGeometryTestFailure> {
    let geometry = AxisRrectGeometry::of(shape).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let (record, is_sharp) = geometry
        .record()?
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    assert!(!is_sharp);
    let narrowed = AxisRrectGeometry::from_record(record);
    let split = split_axis_quads(&geometry, &narrowed, &[quad])?;
    Ok((split.interior.len(), split.rim.len()))
}

#[test]
fn circle_and_card_splits_stay_lean_without_micro_quads() -> Result<(), AxisGeometryTestFailure> {
    let thumb = make_shape(
        [0.0, 0.0, 36.0, 36.0],
        CornerRadii::uniform(18.0)?,
        AffineTransform::IDENTITY,
    )?;
    let thumb_quad = thumb.bounds().covered_pixels();
    let _thumb_areas = verify_exact_partition(&thumb, thumb_quad)?;
    let (thumb_interior, thumb_rim) = split_counts(&thumb, thumb_quad)?;
    assert_eq!((thumb_interior, thumb_rim), (1, 4));

    let large = make_shape(
        [0.0, 0.0, 770.0, 770.0],
        CornerRadii::uniform(385.0)?,
        AffineTransform::IDENTITY,
    )?;
    let large_quad = large.bounds().covered_pixels();
    let (large_interior, large_rim) = split_counts(&large, large_quad)?;
    assert_eq!((large_interior, large_rim), (13, 20));

    let orb = make_shape(
        [-300.0, -300.0, 1240.0, 1240.0],
        CornerRadii::uniform(770.0)?,
        AffineTransform::IDENTITY,
    )?;
    let orb_quad = orb
        .bounds()
        .intersect(PixelRect::from_edges(0.0, 0.0, 1080.0, 2400.0)?)
        .map(PixelRect::covered_pixels)
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let _orb_areas = verify_exact_partition(&orb, orb_quad)?;
    let (orb_interior, orb_rim) = split_counts(&orb, orb_quad)?;
    assert!(
        orb_interior >= 3 && orb_rim <= 16,
        "orb interior={orb_interior} rim={orb_rim}"
    );

    let card = make_shape(
        [10.0, 20.0, 210.0, 140.0],
        CornerRadii::uniform(16.0)?,
        AffineTransform::IDENTITY,
    )?;
    let card_quad = card.bounds().covered_pixels();
    let (card_interior, card_rim) = split_counts(&card, card_quad)?;
    assert_eq!((card_interior, card_rim), (3, 4));
    Ok(())
}

#[test]
fn small_viewport_cutting_uneven_corner_radii_partitions_exactly()
-> Result<(), AxisGeometryTestFailure> {
    let shape = make_shape(
        [0.0, 0.0, 220.0, 180.0],
        CornerRadii::new(
            CornerRadius::elliptical(95.0, 40.0)?,
            CornerRadius::elliptical(25.0, 80.0)?,
            CornerRadius::elliptical(70.0, 30.0)?,
            CornerRadius::elliptical(45.0, 90.0)?,
        ),
        AffineTransform::IDENTITY,
    )?;
    let viewports = [
        (PixelRect::from_edges(0.0, 0.0, 48.0, 28.0)?, true),
        (PixelRect::from_edges(185.0, 0.0, 220.0, 36.0)?, true),
        (PixelRect::from_edges(145.0, 140.0, 218.0, 178.0)?, false),
        (PixelRect::from_edges(2.0, 95.0, 52.0, 174.0)?, false),
    ];
    for (viewport, trims_margin) in viewports {
        let (interior, rim) = verify_exact_partition(&shape, viewport)?;
        assert!(interior + rim > 0.0);
        assert!(interior + rim <= rect_area(viewport));
        if trims_margin {
            assert!(interior + rim < rect_area(viewport));
        }
    }
    Ok(())
}
