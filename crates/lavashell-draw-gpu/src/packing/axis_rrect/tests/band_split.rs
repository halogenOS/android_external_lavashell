// SPDX-License-Identifier: GPL-3.0-only
use super::{AxisGeometryTestFailure, make_shape, solid};
use crate::packing::axis_rrect::band_split::split_axis_band;
use crate::packing::axis_rrect::split::is_strictly_outside;
use crate::packing::axis_rrect::{AxisRrectGeometry, Containment};
use crate::packing::geometry::covered_hole;
use crate::packing::test_support::{assert_pairwise_disjoint, pack_specialized};
use lavashell_draw::{
    AffineTransform, BlendMode, CornerRadii, CornerRadius, PixelExtent, PixelRect, RoundedRect,
    RoundedRectShape,
};
use lavashell_draw_shaders::MenuGroup;
use lavashell_draw_shaders::shader_codes::{ShaderCode, ShapeKind};

fn verify_band_partition(
    outer: &RoundedRectShape,
    inner: &RoundedRectShape,
    domain: PixelRect,
) -> Result<(usize, usize), AxisGeometryTestFailure> {
    let outer_geo = AxisRrectGeometry::of(outer).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let inner_geo = AxisRrectGeometry::of(inner).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let outer_record = outer_geo
        .record()?
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?
        .0;
    let inner_record = inner_geo
        .record()?
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?
        .0;
    let outer_narrowed = AxisRrectGeometry::from_record(outer_record);
    let split = split_axis_band(
        outer_record,
        inner_record,
        &inner_geo,
        domain,
        covered_hole(inner),
        &[],
    )?
    .ok_or(AxisGeometryTestFailure::NotAxisAligned)?;

    let mut all = Vec::new();
    let mut strip_quads = 0usize;
    for strip in &split.strips {
        assert!(strip.bounds[0] < strip.bounds[2]);
        assert!(strip.bounds[1] < strip.bounds[3]);
        for &quad in &strip.quads {
            assert_eq!(quad.min_x().fract(), 0.0);
            assert_eq!(quad.min_y().fract(), 0.0);
            assert_eq!(quad.max_x().fract(), 0.0);
            assert_eq!(quad.max_y().fract(), 0.0);
            all.push(quad);
            strip_quads += 1;
        }
    }
    for &quad in &split.corners {
        assert_eq!(quad.min_x().fract(), 0.0);
        assert_eq!(quad.min_y().fract(), 0.0);
        assert_eq!(quad.max_x().fract(), 0.0);
        assert_eq!(quad.max_y().fract(), 0.0);
        all.push(quad);
    }
    assert_pairwise_disjoint(&all);
    for &rect in &all {
        assert!(rect.min_x() >= domain.min_x() && rect.max_x() <= domain.max_x());
        assert!(rect.min_y() >= domain.min_y() && rect.max_y() <= domain.max_y());
    }

    let limit = PixelExtent::new(4096, 4096)?;
    let shifted = |rect: PixelRect| {
        PixelRect::from_edges(
            rect.min_x() - domain.min_x(),
            rect.min_y() - domain.min_y(),
            rect.max_x() - domain.min_x(),
            rect.max_y() - domain.min_y(),
        )
    };
    let domain_range = shifted(domain)?
        .pixel_range(limit)
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let width = usize::try_from(domain_range.columns.end)?;
    let height = usize::try_from(domain_range.rows.end)?;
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
    for row in 0..domain_range.rows.end {
        let row_idx = usize::try_from(row)?;
        let y = domain.min_y() + f64::from(row);
        for col in 0..domain_range.columns.end {
            let col_idx = usize::try_from(col)?;
            let x = domain.min_x() + f64::from(col);
            let hits = counts[row_idx * width + col_idx];
            let pixel = PixelRect::from_edges(x, y, x + 1.0, y + 1.0)?;
            let outside_outer = is_strictly_outside(&outer_narrowed, pixel);
            let inside_inner = super::contains_rect(&inner_geo, pixel)? == Containment::Enclosed;
            if outside_outer || inside_inner {
                assert!(hits <= 1, "empty pixel ({x}, {y}) covered {hits} times");
            } else {
                assert_eq!(hits, 1, "band pixel ({x}, {y}) covered {hits} times");
            }
        }
    }
    Ok((strip_quads, split.corners.len()))
}

#[test]
fn band_split_partitions_borders_across_widths_subpixel_origins_asymmetric_radii_and_pills()
-> Result<(), AxisGeometryTestFailure> {
    let uniform_cases = [
        ([10.0, 10.0, 110.0, 90.0], 16.0, 1.0),
        ([10.0, 10.0, 110.0, 90.0], 16.0, 1.5),
        ([10.0, 10.0, 110.0, 90.0], 16.0, 2.0),
        ([10.0, 10.0, 110.0, 90.0], 16.0, 4.0),
        ([10.25, 12.75, 110.5, 92.25], 12.0, 0.5),
        ([10.25, 12.75, 110.5, 92.25], 12.0, 1.5),
    ];
    for ([x0, y0, x1, y1], radius, stroke) in uniform_cases {
        let outer = make_shape(
            [x0, y0, x1, y1],
            CornerRadii::uniform(radius)?,
            AffineTransform::IDENTITY,
        )?;
        let inner = make_shape(
            [x0 + stroke, y0 + stroke, x1 - stroke, y1 - stroke],
            CornerRadii::uniform((radius - stroke).max(0.0))?,
            AffineTransform::IDENTITY,
        )?;
        let domain = outer.bounds().covered_pixels();
        let (strips, corners) = verify_band_partition(&outer, &inner, domain)?;
        assert_eq!(strips, 4);
        assert!(corners >= 4);
    }

    let asymmetric_outer = make_shape(
        [8.0, 8.0, 128.0, 98.0],
        CornerRadii::new(
            CornerRadius::elliptical(0.0, 0.0)?,
            CornerRadius::elliptical(20.0, 10.0)?,
            CornerRadius::elliptical(14.0, 24.0)?,
            CornerRadius::elliptical(8.0, 8.0)?,
        ),
        AffineTransform::IDENTITY,
    )?;
    let asymmetric_inner = make_shape(
        [10.0, 10.0, 126.0, 96.0],
        CornerRadii::new(
            CornerRadius::elliptical(0.0, 0.0)?,
            CornerRadius::elliptical(18.0, 8.0)?,
            CornerRadius::elliptical(12.0, 22.0)?,
            CornerRadius::elliptical(6.0, 6.0)?,
        ),
        AffineTransform::IDENTITY,
    )?;
    let (strips, corners) = verify_band_partition(
        &asymmetric_outer,
        &asymmetric_inner,
        asymmetric_outer.bounds().covered_pixels(),
    )?;
    assert_eq!(strips, 4);
    assert!(corners >= 4);

    let clipped_domain = PixelRect::from_edges(40.0, 8.0, 80.0, 14.0)?;
    let (clipped_strips, clipped_corners) =
        verify_band_partition(&asymmetric_outer, &asymmetric_inner, clipped_domain)?;
    assert_eq!(clipped_strips, 1);
    assert_eq!(clipped_corners, 0);
    Ok(())
}

#[test]
fn band_split_handles_pills_and_falls_back_for_circles() -> Result<(), AxisGeometryTestFailure> {
    let horizontal_pill_outer = make_shape(
        [4.0, 10.0, 124.0, 42.0],
        CornerRadii::uniform(16.0)?,
        AffineTransform::IDENTITY,
    )?;
    let horizontal_pill_inner = make_shape(
        [6.0, 12.0, 122.0, 40.0],
        CornerRadii::uniform(14.0)?,
        AffineTransform::IDENTITY,
    )?;
    let (h_strips, h_corners) = verify_band_partition(
        &horizontal_pill_outer,
        &horizontal_pill_inner,
        horizontal_pill_outer.bounds().covered_pixels(),
    )?;
    assert_eq!(h_strips, 2);
    assert!(h_corners >= 2);

    let vertical_pill_outer = make_shape(
        [10.0, 4.0, 42.0, 124.0],
        CornerRadii::uniform(16.0)?,
        AffineTransform::IDENTITY,
    )?;
    let vertical_pill_inner = make_shape(
        [12.0, 6.0, 40.0, 122.0],
        CornerRadii::uniform(14.0)?,
        AffineTransform::IDENTITY,
    )?;
    let (v_strips, v_corners) = verify_band_partition(
        &vertical_pill_outer,
        &vertical_pill_inner,
        vertical_pill_outer.bounds().covered_pixels(),
    )?;
    assert_eq!(v_strips, 2);
    assert!(v_corners >= 2);

    let circle_outer = make_shape(
        [10.0, 10.0, 50.0, 50.0],
        CornerRadii::uniform(20.0)?,
        AffineTransform::IDENTITY,
    )?;
    let circle_inner = make_shape(
        [12.0, 12.0, 48.0, 48.0],
        CornerRadii::uniform(18.0)?,
        AffineTransform::IDENTITY,
    )?;
    let outer_geo =
        AxisRrectGeometry::of(&circle_outer).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let inner_geo =
        AxisRrectGeometry::of(&circle_inner).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let outer_record = outer_geo
        .record()?
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?
        .0;
    let inner_record = inner_geo
        .record()?
        .ok_or(AxisGeometryTestFailure::NotAxisAligned)?
        .0;
    assert!(
        split_axis_band(
            outer_record,
            inner_record,
            &inner_geo,
            circle_outer.bounds().covered_pixels(),
            covered_hole(&circle_inner),
            &[],
        )?
        .is_none()
    );
    Ok(())
}

#[test]
fn packed_band_strips_set_full_pixel_flag_and_destination_reading_stays_together()
-> Result<(), crate::error::GpuDrawError> {
    let outer_int = RoundedRect::new(
        PixelRect::from_edges(20.0, 20.0, 220.0, 120.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let inner_int = RoundedRect::new(
        PixelRect::from_edges(22.0, 22.0, 218.0, 118.0)?,
        CornerRadii::uniform(14.0)?,
    );
    let packed_int = pack_specialized(256, |leaf| {
        leaf.fill_band(outer_int, inner_int, solid());
        Ok(())
    })?;
    assert_eq!(
        packed_int.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );
    let int_rects = &packed_int.runs[0].1;
    let int_bands = &packed_int.runs[1].1;
    assert_eq!(int_rects.len(), 4);
    assert!(int_bands.len() >= 4);
    assert!(
        int_rects
            .iter()
            .all(|inst| inst.shape[0] == ShapeKind::Rect.code() && inst.shape[2] == 1)
    );
    assert!(
        int_bands
            .iter()
            .all(|inst| inst.shape[0] == ShapeKind::AxisBand.code())
    );

    let outer_frac = RoundedRect::new(
        PixelRect::from_edges(20.0, 20.0, 220.0, 120.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let inner_frac = RoundedRect::new(
        PixelRect::from_edges(21.5, 21.5, 218.5, 118.5)?,
        CornerRadii::uniform(14.5)?,
    );
    let packed_frac = pack_specialized(256, |leaf| {
        leaf.fill_band(outer_frac, inner_frac, solid());
        Ok(())
    })?;
    assert_eq!(packed_frac.groups(), [MenuGroup::AxisRounded.group()]);
    let frac_rects: Vec<_> = packed_frac.runs[0]
        .1
        .iter()
        .filter(|inst| inst.shape[0] == ShapeKind::Rect.code())
        .collect();
    let frac_bands: Vec<_> = packed_frac.runs[0]
        .1
        .iter()
        .filter(|inst| inst.shape[0] == ShapeKind::AxisBand.code())
        .collect();
    assert_eq!(frac_rects.len(), 4);
    assert!(frac_bands.len() >= 4);
    assert_eq!(
        frac_rects.len() + frac_bands.len(),
        packed_frac.runs[0].1.len()
    );
    assert!(frac_rects.iter().all(|inst| inst.shape[2] == 0));

    let straight_only_clip = RoundedRect::sharp(PixelRect::from_edges(60.0, 18.0, 160.0, 26.0)?);
    let packed_clipped_straight = pack_specialized(256, |leaf| {
        leaf.clipped(straight_only_clip, |inside| {
            inside.fill_band(outer_int, inner_int, solid());
        });
        Ok(())
    })?;
    assert_eq!(packed_clipped_straight.groups(), [MenuGroup::Rects.group()]);
    assert_eq!(packed_clipped_straight.runs[0].1.len(), 1);
    assert_eq!(
        packed_clipped_straight.runs[0].1[0].shape[0],
        ShapeKind::Rect.code()
    );

    let reading = pack_specialized(256, |leaf| {
        leaf.fill_band(
            outer_int,
            inner_int,
            solid().with_blend(BlendMode::Multiply),
        );
        Ok(())
    })?;
    assert_eq!(reading.groups(), [MenuGroup::AxisRounded.group()]);
    assert_eq!(reading.runs.len(), 1);
    assert!(
        reading.runs[0]
            .1
            .iter()
            .any(|inst| inst.shape[0] == ShapeKind::Rect.code())
    );
    assert!(
        reading.runs[0]
            .1
            .iter()
            .any(|inst| inst.shape[0] == ShapeKind::AxisBand.code())
    );
    Ok(())
}
