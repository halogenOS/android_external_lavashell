// SPDX-License-Identifier: GPL-3.0-only
use super::paint::ColorGlyphPainter;
use super::*;
use crate::tests::{PROBE, TestError, probe_fonts};
use lavashell_draw::{
    CanvasBackend, FillRule, FramePlanner, FrameSession, GradientExtend, GradientKind,
    GradientSpec, GradientStop, GradientStops, InterpolationSpace, OutputColorSpace, Paint,
    PathData, PixelExtent, VectorPoint, WorkingImage,
};
use lavashell_draw_fonts::FaceStyle;
use lavashell_test_draw_reference::{HostTarget, ReferenceBackend, ReferencePrecision};
use skrifa::GlyphId;
use skrifa::font::Font;
use skrifa::font::glyph::color::{Brush, Color, ColorStop, CompositeMode, Extend, PaintSink};
use skrifa::raw::types::{BoundingBox, Matrix, Point};
use std::sync::Arc;

const PALETTE: [Color; 2] = [
    Color {
        red: 200,
        green: 40,
        blue: 30,
        alpha: 255,
    },
    Color {
        red: 20,
        green: 90,
        blue: 220,
        alpha: 255,
    },
];
const EM_IN_PIXELS: f64 = 32.0;
const ROUNDING_OF_A_LAYER_COMPOSITE: f64 = 1e-15;

fn probe_font() -> Result<Font, TestError> {
    let instance = (probe_fonts()?.fallback(&[PROBE], FaceStyle::default()))
        .into_iter()
        .next()
        .ok_or(TestError::Missing("probe face"))?;
    Ok(instance.font())
}

fn glyph_of(font: &Font, character: char) -> Result<GlyphId, TestError> {
    (font.charmap().map_unicode(character)).ok_or(TestError::Missing("glyph of the character"))
}

fn to_device(font: &Font) -> Result<AffineTransform, DrawError> {
    let scale = EM_IN_PIXELS / f64::from(font.units_per_em());
    AffineTransform::new([scale, 0.0, 0.0, -scale, 4.0, 40.0])
}

fn em_box(font: &Font) -> Result<PixelRect, DrawError> {
    let em = f64::from(font.units_per_em());
    PixelRect::from_edges(0.0, -0.25 * em, em, em)
}

fn render(draw: impl FnOnce(&mut LeafDraft)) -> Result<WorkingImage, TestError> {
    let extent = PixelExtent::new(48, 48)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(draw);
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut target = HostTarget::new(extent, OutputColorSpace::SrgbRgba8);
    let mut backend = ReferenceBackend::new(ReferencePrecision::ExactF64);
    let _frame = backend.execute_plan(&mut target, &plan)?;
    let root = (backend.root_image()).ok_or(TestError::Missing("root image"))?;
    Ok(root.clone())
}

fn painted(
    font: &Font,
    foreground: WorkingColor,
    paint: impl FnOnce(&mut ColorGlyphPainter<'_>),
) -> Result<WorkingImage, TestError> {
    let mut painter = ColorGlyphPainter::new(font, &PALETTE);
    paint(&mut painter);
    let drawing = painter.into_drawing(to_device(font)?, em_box(font)?)?;
    let mut recorded = Ok(());
    let image = render(|leaf| recorded = drawing.record(foreground, leaf))?;
    recorded?;
    Ok(image)
}

fn outline(font: &Font, glyph: GlyphId) -> Result<Arc<PathData>, TestError> {
    let elements = (crate::glyph_masks::outline_elements(font, glyph.to_u32(), None)?)
        .ok_or(TestError::Missing("outline"))?;
    let path = crate::glyph_masks::path_of(&elements, |x, y| {
        VectorPoint::new(f64::from(x), f64::from(y))
    })?;
    Ok(Arc::new(path))
}

fn palette_color(index: usize) -> Result<WorkingColor, TestError> {
    let color = PALETTE
        .get(index)
        .ok_or(TestError::Missing("palette colour"))?;
    Ok(WorkingColor::from_srgb_u8(
        color.red,
        color.green,
        color.blue,
        color.alpha,
    ))
}

fn foreground() -> WorkingColor {
    WorkingColor::from_srgb_u8(240, 240, 240, 255)
}

fn solid(palette_index: u16, alpha: f32) -> Brush<'static> {
    Brush::Solid {
        palette_index,
        alpha,
    }
}

fn outline_filled(
    transform: AffineTransform,
    path: Arc<PathData>,
    paint: Paint,
) -> Result<WorkingImage, TestError> {
    render(|leaf| {
        leaf.transformed(transform, |glyph| {
            glyph.fill_path(path, FillRule::NonZero, paint);
        });
    })
}

#[test]
fn a_glyph_clip_filled_with_a_palette_colour_paints_the_outline_in_that_colour()
-> Result<(), TestError> {
    let font = probe_font()?;
    let glyph = glyph_of(&font, 'H')?;
    let drawn = painted(&font, foreground(), |painter| {
        painter.push_clip_glyph(glyph);
        painter.fill(solid(1, 1.0));
        painter.pop_clip();
    })?;
    let paint = Paint::solid(palette_color(1)?);
    let expected = outline_filled(to_device(&font)?, outline(&font, glyph)?, paint)?;
    assert_eq!(drawn, expected);
    Ok(())
}

#[test]
fn the_foreground_palette_index_paints_in_the_text_colour_at_the_alpha_of_the_paint()
-> Result<(), TestError> {
    let font = probe_font()?;
    let glyph = glyph_of(&font, 'H')?;
    let drawn = painted(&font, foreground(), |painter| {
        painter.push_clip_glyph(glyph);
        painter.fill(solid(0xFFFF, 0.5));
        painter.pop_clip();
    })?;
    let half = WorkingColor::new(foreground().rgb(), UnitInterval::new(0.5)?);
    let expected = outline_filled(
        to_device(&font)?,
        outline(&font, glyph)?,
        Paint::solid(half),
    )?;
    assert_eq!(drawn, expected);
    Ok(())
}

#[test]
fn a_linear_gradient_runs_between_its_points_in_font_units_through_its_palette_colours()
-> Result<(), TestError> {
    let font = probe_font()?;
    let glyph = glyph_of(&font, 'H')?;
    let em = f32::from(font.units_per_em());
    let stops = [
        ColorStop {
            offset: 0.0,
            palette_index: 0,
            alpha: 1.0,
        },
        ColorStop {
            offset: 1.0,
            palette_index: 1,
            alpha: 1.0,
        },
    ];
    let drawn = painted(&font, foreground(), |painter| {
        painter.push_clip_glyph(glyph);
        painter.fill(Brush::LinearGradient {
            p0: Point::new(0.0, 0.0),
            p1: Point::new(em, 0.0),
            color_stops: &stops,
            extend: Extend::Pad,
        });
        painter.pop_clip();
    })?;
    let spec = GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(f64::from(em), 0.0)?,
        },
        GradientStops::new(
            GradientStop::new(UnitInterval::ZERO, palette_color(0)?),
            vec![GradientStop::new(UnitInterval::ONE, palette_color(1)?)],
        )?,
        GradientExtend::Clamp,
        InterpolationSpace::Srgb,
    )?;
    let paint = Paint::gradient(Arc::new(spec));
    let expected = outline_filled(to_device(&font)?, outline(&font, glyph)?, paint)?;
    assert_eq!(drawn, expected);
    Ok(())
}

fn swept(
    font: &Font,
    [start_angle, end_angle]: [f32; 2],
    color_stops: &[ColorStop],
) -> Result<WorkingImage, TestError> {
    let glyph = glyph_of(font, 'H')?;
    let centre = Point::new(f32::from(font.units_per_em()) / 2.0, 0.0);
    painted(font, foreground(), |painter| {
        painter.push_clip_glyph(glyph);
        painter.fill(Brush::SweepGradient {
            c0: centre,
            start_angle,
            end_angle,
            color_stops,
            extend: Extend::Pad,
        });
        painter.pop_clip();
    })
}

fn stop(offset: f32, palette_index: u16) -> ColorStop {
    ColorStop {
        offset,
        palette_index,
        alpha: 1.0,
    }
}

#[test]
fn a_sweep_turns_counterclockwise_in_the_font_design_grid() -> Result<(), TestError> {
    let font = probe_font()?;
    let upper_half_in_blue = [stop(0.0, 1), stop(0.999, 1), stop(1.0, 0)];
    let drawn = swept(&font, [0.0, 180.0], &upper_half_in_blue)?;
    let [blue, red] = [true, false].map(|bluer| {
        (drawn.pixels().iter())
            .filter(|pixel| pixel.alpha() > 0.0)
            .filter(|pixel| {
                let [red, _green_tells_neither_hue, blue, _alpha_filtered_above] = pixel.channels();
                (blue > red) == bluer
            })
            .count()
    });
    assert!(blue > red, "{blue} blue, {red} red");
    Ok(())
}

#[test]
fn a_sweep_turning_back_from_its_start_paints_as_the_forward_sweep_with_its_stops_reversed()
-> Result<(), TestError> {
    let font = probe_font()?;
    let backward = swept(
        &font,
        [120.0, 30.0],
        &[stop(0.0, 0), stop(0.25, 1), stop(1.0, 0)],
    )?;
    let forward = swept(
        &font,
        [30.0, 120.0],
        &[stop(0.0, 0), stop(0.75, 1), stop(1.0, 0)],
    )?;
    let rounding_of_angles_turned_from_either_end = 1e-14;
    let largest = (backward.pixels().iter().zip(forward.pixels()))
        .flat_map(|(backward, forward)| {
            (backward.channels().into_iter().zip(forward.channels()))
                .map(|(backward, forward)| (backward - forward).abs())
        })
        .fold(0.0, f64::max);
    assert!(
        largest <= rounding_of_angles_turned_from_either_end,
        "{largest}"
    );
    Ok(())
}

#[test]
fn a_transform_moves_the_clip_and_the_fill_inside_it() -> Result<(), TestError> {
    let font = probe_font()?;
    let glyph = glyph_of(&font, 'H')?;
    let half = Matrix {
        xx: 0.5,
        yx: 0.0,
        xy: 0.0,
        yy: 0.5,
        dx: 100.0,
        dy: 0.0,
    };
    let drawn = painted(&font, foreground(), |painter| {
        painter.push_transform(half);
        painter.push_clip_glyph(glyph);
        painter.fill(solid(0, 1.0));
        painter.pop_clip();
        painter.pop_transform();
    })?;
    let moved =
        to_device(&font)?.concat(AffineTransform::new([0.5, 0.0, 0.0, 0.5, 100.0, 0.0])?)?;
    let paint = Paint::solid(palette_color(0)?);
    assert_eq!(drawn, outline_filled(moved, outline(&font, glyph)?, paint)?);
    Ok(())
}

#[test]
fn a_layer_composited_out_of_its_backdrop_cuts_its_outline_out_of_the_backdrop()
-> Result<(), TestError> {
    let font = probe_font()?;
    let glyph = glyph_of(&font, 'H')?;
    let em = f32::from(font.units_per_em());
    let em_box_units = BoundingBox {
        x_min: 0.0,
        y_min: -0.25 * em,
        x_max: em,
        y_max: em,
    };
    let drawn = painted(&font, foreground(), |painter| {
        painter.push_clip_box(em_box_units);
        painter.fill(solid(0, 1.0));
        painter.push_layer(CompositeMode::DestOut);
        painter.push_clip_glyph(glyph);
        painter.fill(solid(1, 1.0));
        painter.pop_clip();
        painter.pop_layer();
        painter.pop_clip();
    })?;
    let backdrop = Paint::solid(palette_color(0)?);
    let cut = Paint::solid(palette_color(1)?).with_blend(BlendMode::DstOut);
    let transform = to_device(&font)?;
    let path = outline(&font, glyph)?;
    let area = RoundedRect::sharp(em_box(&font)?);
    let expected = render(|leaf| {
        leaf.transformed(transform, |glyph| {
            glyph.fill_rounded_rect(area, backdrop);
            glyph.fill_path(path, FillRule::NonZero, cut);
        });
    })?;
    let largest_difference = (drawn.pixels().iter().zip(expected.pixels()))
        .flat_map(|(drawn, expected)| drawn.channels().into_iter().zip(expected.channels()))
        .map(|(drawn, expected)| (drawn - expected).abs())
        .fold(0.0, f64::max);
    assert!(
        largest_difference < ROUNDING_OF_A_LAYER_COMPOSITE,
        "{largest_difference}"
    );
    Ok(())
}

#[test]
fn a_colour_beyond_the_palette_fails_naming_its_index() -> Result<(), TestError> {
    let font = probe_font()?;
    let mut painter = ColorGlyphPainter::new(&font, &PALETTE);
    painter.fill(solid(5, 1.0));
    let failure = painter
        .into_drawing(to_device(&font)?, em_box(&font)?)
        .err();
    assert!(matches!(
        failure,
        Some(ColorGlyphError::MissingPaletteColor { index: 5 })
    ));
    Ok(())
}
