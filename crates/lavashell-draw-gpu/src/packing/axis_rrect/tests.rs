// SPDX-License-Identifier: GPL-3.0-only
mod band_split;
mod clipped;
mod radial_disk;
mod retained_leaves;
mod split;

use super::*;
use crate::packing::geometry::{covered_hole, rect_area};
use crate::packing::test_support::{assert_pairwise_disjoint, pack_specialized, quad_rect};
use lavashell_draw::{
    AffineTransform, CornerRadii, CornerRadius, DrawError, GradientExtend, GradientKind,
    GradientSpec, GradientStop, GradientStops, InterpolationSpace, Paint, PixelRect, RoundedRect,
    RoundedRectShape, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::MenuGroup;
use lavashell_draw_shaders::records::AxisRrectRecord;
use lavashell_draw_shaders::shader_codes::{BrushKind, ShaderCode, ShapeKind};
use std::sync::Arc;

fn solid() -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(210, 90, 120, 255))
}

fn gradient() -> Result<Paint, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(240, 90, 40, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(40, 120, 240, 255),
        )],
    )?;
    Ok(Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(512.0, 512.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?)))
}

fn make_shape(
    edges: [f64; 4],
    radii: CornerRadii,
    transform: AffineTransform,
) -> Result<RoundedRectShape, DrawError> {
    let [min_x, min_y, max_x, max_y] = edges;
    RoundedRectShape::new(
        RoundedRect::new(PixelRect::from_edges(min_x, min_y, max_x, max_y)?, radii),
        transform,
    )
}

#[test]
fn axis_geometry_rejects_rotated_and_sheared_transforms() -> Result<(), DrawError> {
    let radii = CornerRadii::uniform(8.0)?;
    let rotated = make_shape(
        [0.0, 0.0, 40.0, 30.0],
        radii,
        AffineTransform::rotation(0.25)?,
    )?;
    assert!(AxisRrectGeometry::of(&rotated).is_none());
    let sheared = make_shape(
        [0.0, 0.0, 40.0, 30.0],
        radii,
        AffineTransform::new([1.0, 0.0, 0.2, 1.0, 0.0, 0.0])?,
    )?;
    assert!(AxisRrectGeometry::of(&sheared).is_none());
    Ok(())
}

#[test]
fn axis_geometry_flips_corners_under_negative_scales() -> Result<(), DrawError> {
    let radii = CornerRadii::new(
        CornerRadius::elliptical(2.0, 3.0)?,
        CornerRadius::elliptical(4.0, 5.0)?,
        CornerRadius::elliptical(6.0, 7.0)?,
        CornerRadius::elliptical(8.0, 9.0)?,
    );
    let flipped_x = make_shape(
        [10.0, 20.0, 110.0, 80.0],
        radii,
        AffineTransform::new([-2.0, 0.0, 0.0, 3.0, 300.0, 10.0])?,
    )?;
    let geometry_x = AxisRrectGeometry::of(&flipped_x);
    assert!(geometry_x.is_some());
    if let Some(geometry) = geometry_x {
        assert_eq!(geometry.bounds, [80.0, 70.0, 280.0, 250.0]);
        assert_eq!(
            geometry.corners,
            [[8.0, 15.0], [4.0, 9.0], [16.0, 27.0], [12.0, 21.0]]
        );
    }

    let flipped_both = make_shape(
        [10.0, 20.0, 110.0, 80.0],
        radii,
        AffineTransform::new([-1.0, 0.0, 0.0, -1.0, 200.0, 200.0])?,
    )?;
    let geometry_both = AxisRrectGeometry::of(&flipped_both);
    assert!(geometry_both.is_some());
    if let Some(geometry) = geometry_both {
        assert_eq!(geometry.bounds, [90.0, 120.0, 190.0, 180.0]);
        assert_eq!(
            geometry.corners,
            [[6.0, 7.0], [8.0, 9.0], [2.0, 3.0], [4.0, 5.0]]
        );
    }
    Ok(())
}

#[test]
fn axis_geometry_f32_record_enforces_disjoint_corner_boxes_and_flushes_subnormals()
-> Result<(), DrawError> {
    let base = 1_000_000.0;
    let width = 3.0_f64.next_up();
    let shape = make_shape(
        [base, base, base + width, base + width],
        CornerRadii::uniform(width / 2.0)?,
        AffineTransform::IDENTITY,
    )?;
    let geometry = AxisRrectGeometry::of(&shape);
    assert!(geometry.is_some());
    if let Some(geometry) = geometry {
        let record = geometry.record()?;
        assert!(record.is_some());
        if let Some((
            AxisRrectRecord {
                bounds,
                top_radii,
                bottom_radii,
            },
            is_sharp,
        )) = record
        {
            assert!(!is_sharp);
            let w = bounds[2] - bounds[0];
            let h = bounds[3] - bounds[1];
            assert!(top_radii[0] + top_radii[2] <= w);
            assert!(bottom_radii[2] + bottom_radii[0] <= w);
            assert!(top_radii[1] + bottom_radii[3] <= h);
            assert!(top_radii[3] + bottom_radii[1] <= h);
        }
    }

    let subnormal = make_shape(
        [0.0, 0.0, 40.0, 40.0],
        CornerRadii::uniform(1e-40)?,
        AffineTransform::IDENTITY,
    )?;
    let subnormal_geometry = AxisRrectGeometry::of(&subnormal);
    assert!(subnormal_geometry.is_some());
    if let Some(geometry) = subnormal_geometry {
        let record = geometry.record()?;
        assert_eq!(
            record,
            Some((
                AxisRrectRecord {
                    bounds: [0.0, 0.0, 40.0, 40.0],
                    top_radii: [0.0; 4],
                    bottom_radii: [0.0; 4],
                },
                true,
            ))
        );
    }
    Ok(())
}

#[test]
fn axis_geometry_contains_accepts_concentric_and_rejects_protruding_corners()
-> Result<(), DrawError> {
    let outer = make_shape(
        [10.0, 10.0, 110.0, 90.0],
        CornerRadii::uniform(16.0)?,
        AffineTransform::IDENTITY,
    )?;
    let concentric = make_shape(
        [14.0, 14.0, 106.0, 86.0],
        CornerRadii::uniform(12.0)?,
        AffineTransform::IDENTITY,
    )?;
    let deep_sharp = make_shape(
        [26.0, 26.0, 94.0, 74.0],
        CornerRadii::uniform(0.0)?,
        AffineTransform::IDENTITY,
    )?;
    let protruding_sharp = make_shape(
        [12.0, 12.0, 108.0, 88.0],
        CornerRadii::uniform(0.0)?,
        AffineTransform::IDENTITY,
    )?;
    let outer_geometry = AxisRrectGeometry::of(&outer);
    let concentric_geometry = AxisRrectGeometry::of(&concentric);
    let deep_sharp_geometry = AxisRrectGeometry::of(&deep_sharp);
    let protruding_geometry = AxisRrectGeometry::of(&protruding_sharp);
    assert!(
        outer_geometry
            .zip(concentric_geometry)
            .is_some_and(|(o, i)| o.contains(&i))
    );
    assert!(
        outer_geometry
            .zip(deep_sharp_geometry)
            .is_some_and(|(o, i)| o.contains(&i))
    );
    assert!(
        outer_geometry
            .zip(protruding_geometry)
            .is_some_and(|(o, i)| !o.contains(&i))
    );
    Ok(())
}

#[test]
fn band_rechecks_containment_after_f32_narrowing() -> Result<(), GpuDrawError> {
    let inset = 3.0e-6;
    let outer = RoundedRect::new(
        PixelRect::from_edges(100.0, 100.0, 200.0, 200.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let inner = RoundedRect::new(
        PixelRect::from_edges(100.0 + inset, 100.0 + inset, 200.0 - inset, 200.0 - inset)?,
        CornerRadii::uniform(16.0 - inset)?,
    );
    let outer_shape = RoundedRectShape::new(outer, AffineTransform::IDENTITY)?;
    let inner_shape = RoundedRectShape::new(inner, AffineTransform::IDENTITY)?;
    let (Some(outer_geometry), Some(inner_geometry)) = (
        AxisRrectGeometry::of(&outer_shape),
        AxisRrectGeometry::of(&inner_shape),
    ) else {
        return Err(GpuDrawError::Draw(DrawError::TransformOverflow));
    };
    assert!(outer_geometry.contains(&inner_geometry));
    let (Some((outer_record, outer_sharp)), Some((inner_record, inner_sharp))) =
        (outer_geometry.record()?, inner_geometry.record()?)
    else {
        return Err(GpuDrawError::Draw(DrawError::TransformOverflow));
    };
    assert!(!outer_sharp && !inner_sharp);
    assert!(
        !AxisRrectGeometry::from_record(outer_record)
            .contains(&AxisRrectGeometry::from_record(inner_record))
    );
    let packed = pack_specialized(256, |leaf| {
        leaf.fill_band(outer, inner, solid());
        Ok(())
    })?;
    assert_eq!(packed.groups(), [MenuGroup::Clipped.group()]);
    assert!(
        packed.runs[0]
            .1
            .iter()
            .all(|instance| instance.shape[0] == ShapeKind::Band.code())
    );
    Ok(())
}

#[test]
fn unclipped_axis_rounded_rects_split_interior_rects_and_route_rims_to_axis_rounded()
-> Result<(), GpuDrawError> {
    let card_rect = PixelRect::from_edges(20.0, 20.0, 220.0, 140.0)?;
    let card = RoundedRect::new(card_rect, CornerRadii::uniform(16.0)?);
    let orb_rect = PixelRect::from_edges(260.0, 20.0, 420.0, 180.0)?;
    let orb = RoundedRect::new(orb_rect, CornerRadii::uniform(80.0)?);
    let clip_rect = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 500.0, 500.0)?);
    let grad = gradient()?;
    let packed = pack_specialized(512, |leaf| {
        leaf.clipped(clip_rect, |inside| {
            inside.fill_rounded_rect(card, solid());
            inside.fill_rounded_rect(orb, grad);
        });
        Ok(())
    })?;
    assert_eq!(
        packed.groups(),
        [
            MenuGroup::Rects.group(),
            MenuGroup::AxisRounded.group(),
            MenuGroup::Rects.group(),
            MenuGroup::AxisRounded.group(),
        ]
    );
    assert!(packed.runs[0].1.len() >= 3);
    assert!(packed.runs[0].1.iter().all(|instance| {
        instance.shape[0] == ShapeKind::Rect.code()
            && instance.shape[2] == 1
            && instance.paint[0] == BrushKind::Solid.code()
    }));
    assert!(packed.runs[1].1.len() >= 4);
    assert!(packed.runs[1].1.iter().all(|instance| {
        instance.shape[0] == ShapeKind::AxisRoundedRect.code()
            && instance.paint[0] == BrushKind::Solid.code()
    }));

    assert!(packed.runs[2].1.len() >= 5);
    assert!(packed.runs[2].1.iter().all(|instance| {
        instance.shape[0] == ShapeKind::Rect.code()
            && instance.shape[2] == 1
            && instance.paint[0] == BrushKind::Ramp.code()
    }));
    assert!(packed.runs[3].1.len() >= 4);
    assert!(packed.runs[3].1.iter().all(|instance| {
        instance.shape[0] == ShapeKind::AxisRoundedRect.code()
            && instance.paint[0] == BrushKind::Ramp.code()
    }));
    Ok(())
}

#[test]
fn disjoint_axis_rounded_rects_coalesce_interiors_and_rims_in_axis_rounded()
-> Result<(), GpuDrawError> {
    let first = RoundedRect::new(
        PixelRect::from_edges(20.0, 20.0, 180.0, 120.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let second = RoundedRect::new(
        PixelRect::from_edges(220.0, 20.0, 380.0, 120.0)?,
        CornerRadii::uniform(16.0)?,
    );
    let packed = pack_specialized(512, |leaf| {
        leaf.fill_rounded_rect(first, solid());
        leaf.fill_rounded_rect(second, solid());
        Ok(())
    })?;
    assert_eq!(
        packed.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );
    let rects = &packed.runs[0].1;
    let rims = &packed.runs[1].1;
    assert!(rects.len() >= 6);
    assert!(
        rects
            .iter()
            .all(|instance| instance.shape[0] == ShapeKind::Rect.code() && instance.shape[2] == 1)
    );
    assert!(rims.len() >= 8);
    assert!(
        rims.iter()
            .all(|instance| instance.shape[0] == ShapeKind::AxisRoundedRect.code())
    );
    Ok(())
}

#[test]
fn concentric_axis_band_splits_strips_to_rects_and_corners_to_axis_band_while_protruding_falls_back()
-> Result<(), GpuDrawError> {
    let outer = RoundedRect::new(
        PixelRect::from_edges(40.0, 40.0, 240.0, 180.0)?,
        CornerRadii::uniform(20.0)?,
    );
    let inner = RoundedRect::new(
        PixelRect::from_edges(46.0, 46.0, 234.0, 174.0)?,
        CornerRadii::uniform(14.0)?,
    );
    let packed = pack_specialized(512, |leaf| {
        leaf.fill_band(outer, inner, solid());
        Ok(())
    })?;
    assert_eq!(
        packed.groups(),
        [MenuGroup::Rects.group(), MenuGroup::AxisRounded.group()]
    );
    let expected_hole = covered_hole(&RoundedRectShape::new(inner, AffineTransform::IDENTITY)?);
    let mut quads = Vec::new();
    for instance in &packed.runs[0].1 {
        assert_eq!(instance.shape[0], ShapeKind::Rect.code());
        assert_eq!(instance.shape[2], 1);
        let rect = quad_rect(instance.quad)?;
        assert!(expected_hole.is_some_and(|hole| !rect.overlaps(hole)));
        quads.push(rect);
    }
    for instance in &packed.runs[1].1 {
        assert_eq!(instance.shape[0], ShapeKind::AxisBand.code());
        let rect = quad_rect(instance.quad)?;
        assert!(expected_hole.is_some_and(|hole| !rect.overlaps(hole)));
        quads.push(rect);
    }
    assert_eq!(packed.runs[0].1.len(), 4);
    assert!(packed.runs[1].1.len() >= 4);
    assert_pairwise_disjoint(&quads);
    let covered_area: f64 = quads.iter().copied().map(rect_area).sum();
    assert!(covered_area <= rect_area(outer.rect) - expected_hole.map_or(0.0, rect_area));

    let protruding_inner = RoundedRect::sharp(PixelRect::from_edges(42.0, 42.0, 238.0, 178.0)?);
    let fallback = pack_specialized(512, |leaf| {
        leaf.fill_band(outer, protruding_inner, solid());
        Ok(())
    })?;
    assert_eq!(fallback.groups(), [MenuGroup::Clipped.group()]);
    assert!(
        fallback.runs[0]
            .1
            .iter()
            .all(|instance| instance.shape[0] == ShapeKind::Band.code())
    );
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum AxisGeometryTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Index(#[from] std::num::TryFromIntError),
    #[error("expected axis-aligned rounded rect geometry")]
    NotAxisAligned,
}

fn contains_rect(
    geometry: &AxisRrectGeometry,
    rect: PixelRect,
) -> Result<Containment, lavashell_draw::DrawError> {
    geometry.contains_rect_using_narrowed(geometry.narrowed(), rect)
}

#[test]
fn axis_geometry_contains_rect_and_strict_handle_corners_degenerate_rects_and_translation()
-> Result<(), AxisGeometryTestFailure> {
    let tile = make_shape(
        [0.0, 0.0, 56.0, 56.0],
        CornerRadii::uniform(16.0)?,
        AffineTransform::IDENTITY,
    )?;
    let tile_geom = AxisRrectGeometry::of(&tile).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let icon_rect = PixelRect::from_edges(15.0, 15.0, 41.0, 41.0)?;
    assert!(AxisRrectGeometry::sharp_rect(icon_rect).is_some());
    assert_eq!(contains_rect(&tile_geom, icon_rect)?, Containment::Enclosed);

    let protruding_rect = PixelRect::from_edges(4.0, 4.0, 52.0, 52.0)?;
    assert_eq!(
        contains_rect(&tile_geom, protruding_rect)?,
        Containment::Protruding
    );

    let zero_width_inside = PixelRect::from_edges(15.0, 15.0, 15.0, 41.0)?;
    assert!(AxisRrectGeometry::sharp_rect(zero_width_inside).is_none());
    assert_eq!(
        contains_rect(&tile_geom, zero_width_inside)?,
        Containment::Enclosed
    );

    let zero_width_outside_corner = PixelRect::from_edges(3.0, 3.0, 3.0, 53.0)?;
    assert_eq!(
        contains_rect(&tile_geom, zero_width_outside_corner)?,
        Containment::Protruding
    );

    let pill = make_shape(
        [0.0, 0.0, 60.0, 20.0],
        CornerRadii::uniform(8.0)?,
        AffineTransform::IDENTITY,
    )?;
    let pill_geom = AxisRrectGeometry::of(&pill).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let padded_text = PixelRect::from_edges(7.0, 3.0, 53.0, 17.0)?;
    assert_eq!(
        contains_rect(&pill_geom, padded_text)?,
        Containment::Enclosed
    );

    let shifted_pill = pill_geom.translated([100.0, 50.0]);
    assert!(shifted_pill.is_some());
    if let Some(shifted) = shifted_pill {
        assert_eq!(shifted.contains_strict(&shifted)?, Containment::Enclosed);
        let shifted_text = PixelRect::from_edges(107.0, 53.0, 153.0, 67.0)?;
        assert_eq!(
            contains_rect(&shifted, shifted_text)?,
            Containment::Enclosed
        );
    }
    assert!(pill_geom.translated([f64::INFINITY, 0.0]).is_none());

    let inset = 3.0e-6;
    let outer_narrow = make_shape(
        [100.0, 100.0, 200.0, 200.0],
        CornerRadii::uniform(16.0)?,
        AffineTransform::IDENTITY,
    )?;
    let inner_narrow = make_shape(
        [100.0 + inset, 100.0 + inset, 200.0 - inset, 200.0 - inset],
        CornerRadii::uniform(16.0 - inset)?,
        AffineTransform::IDENTITY,
    )?;
    let outer_narrow_geom =
        AxisRrectGeometry::of(&outer_narrow).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    let inner_narrow_geom =
        AxisRrectGeometry::of(&inner_narrow).ok_or(AxisGeometryTestFailure::NotAxisAligned)?;
    assert!(outer_narrow_geom.contains(&inner_narrow_geom));
    assert_eq!(
        outer_narrow_geom.contains_strict(&inner_narrow_geom)?,
        Containment::Protruding
    );
    Ok(())
}
