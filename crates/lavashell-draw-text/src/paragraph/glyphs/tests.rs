// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::tests::{
    PROBE, TestError, attributes, baseline_from_line_metrics, family_of_font_named_by,
    one_line_with_ellipsis, paragraph_style, plain, probe_fonts,
};
use crate::{AttributedText, FeatureSetting, FeatureTag, Paragraph, TextAttributes, TextLayers};
use lavashell_draw_fonts::{FaceStyle, FontSet};

const QUARTER_PIXEL_ROUNDING: f64 = 0.125;
const COLOR_GLYPH_FONT: &str = "LAVASHELL_TEST_COLOR_GLYPH_FONT";
const COLOR_GLYPH_FAMILY: &str = "color glyphs";

fn only_layer(paragraph: &Paragraph) -> Result<&GlyphLayer, TestError> {
    match paragraph.layers() {
        TextLayers::Single(layer) => Ok(layer),
        TextLayers::Crossfade { .. } => Err(TestError::Missing("a single glyph layer")),
    }
}

fn grayscale_run(paragraph: &Paragraph, scale: f64) -> Result<Option<GlyphRun>, TestError> {
    let glyphs = only_layer(paragraph)?.glyphs(
        &Arc::new(GlyphFaces::default()),
        PositiveScalar::new(scale)?,
        GlyphMaskKind::Grayscale,
        GlyphPositioning::QuarterPixel,
    )?;
    Ok(glyphs.run)
}

fn pen_positions(run: &GlyphRun) -> Vec<f64> {
    (run.glyphs().iter())
        .map(|glyph| glyph.origin.x())
        .collect()
}

fn glyph_of(fonts: &FontSet, character: char) -> Result<u32, TestError> {
    let instance = (fonts
        .fallback(&[PROBE], FaceStyle::default())
        .into_iter()
        .next())
    .ok_or(TestError::Missing("probe face"))?;
    let glyph = (instance.font().charmap().map_unicode(character))
        .ok_or(TestError::Missing("glyph of the character"))?;
    Ok(glyph.to_u32())
}

#[test]
fn each_glyph_starts_at_its_cluster_on_the_baseline_within_a_quarter_pixel() -> Result<(), TestError>
{
    let fonts = probe_fonts()?;
    let probe = attributes(PROBE, 20.0)?;
    let baseline = baseline_from_line_metrics(&fonts, &probe)?;
    let paragraph = plain(&fonts, "Hi", probe, &paragraph_style(None)?)?;
    for scale in [1.0, 2.0] {
        let run = grayscale_run(&paragraph, scale)?.ok_or(TestError::Missing("glyph run"))?;
        let clusters = (paragraph.clusters().iter()).map(|cluster| cluster.left().get() * scale);
        for (pen, left) in pen_positions(&run).into_iter().zip(clusters) {
            assert!(
                (pen - left).abs() <= QUARTER_PIXEL_ROUNDING,
                "{scale}: {pen} {left}"
            );
        }
        for glyph in run.glyphs() {
            assert!((glyph.origin.y() - baseline * scale).abs() <= 0.5);
            assert!((glyph.glyph.size.get() - 20.0 * scale).abs() < f64::EPSILON * 40.0);
        }
    }
    Ok(())
}

#[test]
fn a_line_limit_draws_the_ellipsis_in_place_of_the_elided_text() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let text = "Display brightness and contrast";
    let laid_out_alone = |shown: &str| {
        plain(
            &fonts,
            shown,
            attributes(PROBE, 20.0)?,
            &paragraph_style(None)?,
        )
    };
    let full = laid_out_alone(text)?;
    let ellipsis_advance = laid_out_alone("…")?.max_intrinsic_width().get();
    let width = laid_out_alone("Display brightness")?
        .max_intrinsic_width()
        .get()
        + ellipsis_advance / 2.0;
    let cut = plain(
        &fonts,
        text,
        attributes(PROBE, 20.0)?,
        &one_line_with_ellipsis(width)?,
    )?;
    let full = grayscale_run(&full, 1.0)?.ok_or(TestError::Missing("full run"))?;
    let cut = grayscale_run(&cut, 1.0)?.ok_or(TestError::Missing("cut run"))?;
    assert!(cut.glyphs().len() < full.glyphs().len());
    let ellipsis = cut
        .glyphs()
        .last()
        .ok_or(TestError::Missing("ellipsis glyph"))?;
    assert_eq!(ellipsis.glyph.glyph, glyph_of(&fonts, '…')?);
    let ellipsis_right = ellipsis.origin.x() + ellipsis_advance;
    assert!(
        ellipsis_right <= width + QUARTER_PIXEL_ROUNDING,
        "{ellipsis_right} {width}"
    );
    Ok(())
}

#[test]
fn an_empty_paragraph_has_no_glyph_run() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let paragraph = plain(
        &fonts,
        "",
        attributes(PROBE, 20.0)?,
        &paragraph_style(None)?,
    )?;
    assert_eq!(grayscale_run(&paragraph, 1.0)?, None);
    Ok(())
}

#[test]
fn a_paragraph_in_a_colour_font_draws_each_letter_as_a_colour_glyph() -> Result<(), TestError> {
    let fonts = family_of_font_named_by(COLOR_GLYPH_FONT, COLOR_GLYPH_FAMILY)?;
    let text = "Hi";
    let paragraph = plain(
        &fonts,
        text,
        attributes(COLOR_GLYPH_FAMILY, 20.0)?,
        &paragraph_style(None)?,
    )?;
    let glyphs = only_layer(&paragraph)?.glyphs(
        &Arc::new(GlyphFaces::default()),
        PositiveScalar::new(1.0)?,
        GlyphMaskKind::Grayscale,
        GlyphPositioning::QuarterPixel,
    )?;
    assert!(glyphs.run.is_none());
    assert_eq!(glyphs.colored.len(), text.chars().count());
    Ok(())
}

const SLASHED_ZERO: FeatureSetting = FeatureSetting {
    feature: FeatureTag(*b"zero"),
    value: 1,
};

fn drawn_glyphs(paragraph: &Paragraph) -> Result<Vec<u32>, TestError> {
    let run = grayscale_run(paragraph, 1.0)?.ok_or(TestError::Missing("glyph run"))?;
    Ok((run.glyphs().iter())
        .map(|glyph| glyph.glyph.glyph)
        .collect())
}

fn with_features(features: Vec<FeatureSetting>) -> Result<TextAttributes, TestError> {
    Ok(TextAttributes {
        features,
        ..attributes(PROBE, 20.0)?
    })
}

#[test]
fn a_style_that_turns_on_a_feature_draws_the_glyph_the_feature_substitutes() -> Result<(), TestError>
{
    let fonts = probe_fonts()?;
    let zero = glyph_of(&fonts, '0')?;
    let style = paragraph_style(None)?;
    let without = plain(&fonts, "0", with_features(Vec::new())?, &style)?;
    let with = plain(&fonts, "0", with_features(vec![SLASHED_ZERO])?, &style)?;
    let substituted = drawn_glyphs(&with)?;
    assert_eq!(drawn_glyphs(&without)?, [zero]);
    assert_eq!(substituted.len(), 1);
    assert_ne!(substituted, [zero]);
    Ok(())
}

#[test]
fn a_feature_of_a_span_reaches_only_the_text_inside_the_span() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let zero = glyph_of(&fonts, '0')?;
    let style = paragraph_style(None)?;
    let slashed = drawn_glyphs(&plain(
        &fonts,
        "0",
        with_features(vec![SLASHED_ZERO])?,
        &style,
    )?)?;
    let mut text = AttributedText::new("000", with_features(Vec::new())?);
    text.add_span(1..2, with_features(vec![SLASHED_ZERO])?)?;
    let paragraph = Paragraph::layout(&fonts, &text, &style)?;
    assert_eq!(
        drawn_glyphs(&paragraph)?,
        [vec![zero], slashed, vec![zero]].concat()
    );
    Ok(())
}
