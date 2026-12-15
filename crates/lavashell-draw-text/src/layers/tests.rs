// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::pinned_font_tests::{pinned, pinned_fonts};
use crate::tests::{
    PROBE, TestError, attributes, baseline_from_line_metrics, one_line_with_ellipsis,
    paragraph_style, probe_fonts, same_but_for_rounding_of_sums,
};
use crate::{Direction, GlyphFaces, GlyphLayer, Paragraph, ParagraphStyle};
use lavashell_draw::{GlyphMaskKind, GlyphPositioning, PositiveScalar};
use lavashell_draw_fonts::{FaceStyle, FaceWeight, FontSet};
use std::sync::Arc;

const TEXT: &str = "HH HH";
const SIZE: f64 = 24.0;
const QUARTER_PIXEL_ROUNDING: f64 = 0.125;

fn at_weight(weight: f32) -> Result<TextAttributes, TestError> {
    Ok(TextAttributes {
        style: FaceStyle {
            weight: FaceWeight::new(weight),
            ..FaceStyle::default()
        },
        ..attributes(PROBE, SIZE)?
    })
}

fn sized(size: f64) -> Result<TextAttributes, TestError> {
    Ok(TextAttributes {
        size: PositiveScalar::new(size)?,
        ..at_weight(400.0)?
    })
}

fn alone(
    fonts: &FontSet,
    text: &str,
    attributes: TextAttributes,
    style: &ParagraphStyle,
) -> Result<Paragraph, TestError> {
    Ok(Paragraph::layout(
        fonts,
        &AttributedText::new(text, attributes),
        style,
    )?)
}

fn one_face(fonts: &FontSet, weight: f32, style: &ParagraphStyle) -> Result<Paragraph, TestError> {
    alone(fonts, TEXT, at_weight(weight)?, style)
}

fn crossfaded_between(
    fonts: &FontSet,
    text: &str,
    [from, to]: [TextAttributes; 2],
    progress: UnitInterval,
    style: &ParagraphStyle,
) -> Result<Paragraph, TestError> {
    let text = CrossfadedText::new(text, from, to, progress);
    Ok(Paragraph::crossfaded_layout(fonts, &text, style)?)
}

fn crossfaded(
    fonts: &FontSet,
    progress: f64,
    style: &ParagraphStyle,
) -> Result<Paragraph, TestError> {
    let weights = [at_weight(400.0)?, at_weight(800.0)?];
    crossfaded_between(fonts, TEXT, weights, UnitInterval::new(progress)?, style)
}

fn smaller_and_larger() -> Result<[TextAttributes; 2], TestError> {
    Ok([sized(SIZE)?, sized(2.0 * SIZE)?])
}

fn cluster_widths(paragraph: &Paragraph) -> Vec<f64> {
    (paragraph.clusters().iter())
        .map(|cluster| cluster.width().get())
        .collect()
}

fn single_layer(paragraph: &Paragraph) -> Result<&GlyphLayer, TestError> {
    match paragraph.layers() {
        TextLayers::Single(layer) => Ok(layer),
        TextLayers::Crossfade { .. } => Err(TestError::Missing("single layer")),
    }
}

fn drawn_baseline(layer: &GlyphLayer) -> Result<f64, TestError> {
    let run = (layer.glyphs(
        &Arc::new(GlyphFaces::default()),
        PositiveScalar::new(1.0)?,
        GlyphMaskKind::Grayscale,
        GlyphPositioning::QuarterPixel,
    )?)
    .run
    .ok_or(TestError::Missing("glyph run"))?;
    (run.glyphs().first())
        .map(|glyph| glyph.origin.y())
        .ok_or(TestError::Missing("glyph"))
}

fn both_layers(paragraph: &Paragraph) -> Result<[&GlyphLayer; 2], TestError> {
    match paragraph.layers() {
        TextLayers::Crossfade { from, to, .. } => Ok([from, to]),
        TextLayers::Single(_) => Err(TestError::Missing("crossfade of two layers")),
    }
}

#[test]
fn a_crossfade_gives_every_grapheme_the_crossfade_of_its_advances_in_both_faces()
-> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let unbounded = paragraph_style(None)?;
    let progress = UnitInterval::new(0.25)?;
    let (from, to) = (
        one_face(&fonts, 400.0, &unbounded)?,
        one_face(&fonts, 800.0, &unbounded)?,
    );
    let both = crossfaded(&fonts, progress.get(), &unbounded)?;
    let expected: Vec<f64> = (cluster_widths(&from).into_iter())
        .zip(cluster_widths(&to))
        .map(|(from, to)| crossfade(from, to, progress))
        .collect();
    assert_eq!(cluster_widths(&both), expected);
    assert!(same_but_for_rounding_of_sums(
        both.max_intrinsic_width().get(),
        crossfade(
            from.max_intrinsic_width().get(),
            to.max_intrinsic_width().get(),
            progress
        )
    ));
    Ok(())
}

fn pen_positions(layer: &GlyphLayer) -> Result<Vec<f64>, TestError> {
    let painted = layer.glyphs(
        &Arc::new(GlyphFaces::default()),
        PositiveScalar::new(1.0)?,
        GlyphMaskKind::Grayscale,
        GlyphPositioning::QuarterPixel,
    )?;
    Ok((painted.run.iter())
        .flat_map(|run| run.glyphs().iter().map(|glyph| glyph.origin.x()))
        .collect())
}

#[test]
fn a_crossfade_between_faces_of_different_line_metrics_gives_its_line_the_crossfade_of_their_heights_and_baselines()
-> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let unbounded = paragraph_style(None)?;
    let line_of = |paragraph: &Paragraph, layer: &GlyphLayer| -> Result<[f64; 2], TestError> {
        let [line] = paragraph.lines() else {
            return Err(TestError::Missing("single line"));
        };
        Ok([line.height().get(), drawn_baseline(layer)?])
    };
    let alone_line = |attributes| -> Result<[f64; 2], TestError> {
        let paragraph = alone(&fonts, TEXT, attributes, &unbounded)?;
        line_of(&paragraph, single_layer(&paragraph)?)
    };
    let [smaller, larger] = smaller_and_larger()?;
    let expected_baselines = [
        baseline_from_line_metrics(&fonts, &smaller)?,
        baseline_from_line_metrics(&fonts, &larger)?,
    ];
    let (from, to) = (alone_line(smaller)?, alone_line(larger)?);
    assert!(from[0] < to[0]);
    for (drawn, expected) in [from[1], to[1]].into_iter().zip(expected_baselines) {
        assert!((drawn - expected).abs() <= 0.5, "{drawn} {expected}");
    }
    for progress in [0.0, 0.001, 0.5, 0.999, 1.0] {
        let progress = UnitInterval::new(progress)?;
        let both = crossfaded_between(&fonts, TEXT, smaller_and_larger()?, progress, &unbounded)?;
        let line = line_of(&both, both_layers(&both)?[0])?;
        for ((both, from), to) in line.into_iter().zip(from).zip(to) {
            assert!(
                same_but_for_rounding_of_sums(both, crossfade(from, to, progress)),
                "{both} at {progress:?} between {from} and {to}"
            );
        }
        assert!(same_but_for_rounding_of_sums(both.height().get(), line[0]));
    }
    Ok(())
}

#[test]
fn an_empty_crossfade_lays_out_one_line_without_glyphs_at_the_crossfade_of_the_heights_of_both_faces()
-> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let unbounded = paragraph_style(None)?;
    let progress = UnitInterval::new(0.25)?;
    let [smaller, larger] = smaller_and_larger()?;
    let from = alone(&fonts, "", smaller, &unbounded)?.height().get();
    let to = alone(&fonts, "", larger, &unbounded)?.height().get();
    let both = crossfaded_between(&fonts, "", smaller_and_larger()?, progress, &unbounded)?;
    assert_eq!(both.lines().len(), 1);
    assert_eq!(both.clusters(), []);
    assert!(same_but_for_rounding_of_sums(
        both.height().get(),
        crossfade(from, to, progress)
    ));
    for layer in both_layers(&both)? {
        assert_eq!(pen_positions(layer)?, Vec::<f64>::new());
    }
    Ok(())
}

#[test]
fn both_faces_of_a_right_to_left_crossfade_end_every_glyph_at_the_right_edge_of_its_cluster()
-> Result<(), TestError> {
    let fonts = pinned_fonts()?;
    let text = "אבג";
    let right_to_left = ParagraphStyle {
        direction: Direction::RightToLeft,
        ..paragraph_style(None)?
    };
    let progress = UnitInterval::new(0.5)?;
    let sizes = || Ok::<_, TestError>([pinned(16.0)?, pinned(24.0)?]);
    let [smaller, larger] = sizes()?;
    let alone_widths = [
        cluster_widths(&alone(&fonts, text, smaller, &right_to_left)?),
        cluster_widths(&alone(&fonts, text, larger, &right_to_left)?),
    ];
    let both = crossfaded_between(&fonts, text, sizes()?, progress, &right_to_left)?;
    let clusters = both.clusters();
    assert_eq!(clusters.len(), text.chars().count());
    assert!((clusters.iter()).all(|cluster| cluster.direction() == Direction::RightToLeft));
    assert!((clusters.windows(2)).all(|pair| pair[0].left().get() > pair[1].left().get()));
    for (layer, own_advances) in both_layers(&both)?.into_iter().zip(alone_widths) {
        let origins = pen_positions(layer)?;
        assert_eq!(origins.len(), clusters.len());
        for ((origin, advance), cluster) in origins.iter().zip(own_advances).zip(clusters) {
            let right = cluster.left().get() + cluster.width().get();
            assert!((origin + advance - right).abs() <= QUARTER_PIXEL_ROUNDING);
        }
    }
    Ok(())
}

#[test]
fn both_faces_of_a_crossfade_cut_the_same_graphemes_and_draw_the_ellipsis_at_one_place()
-> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let halfway = crossfaded(&fonts, 0.5, &paragraph_style(None)?)?.max_intrinsic_width();
    let both = crossfaded(&fonts, 0.5, &one_line_with_ellipsis(halfway.get() / 2.0)?)?;
    let [from, to] = both_layers(&both)?;
    let (from, to) = (pen_positions(from)?, pen_positions(to)?);
    assert!(!from.is_empty() && from.len() < TEXT.len());
    assert_eq!(from, to);
    Ok(())
}

#[test]
fn both_faces_of_a_crossfade_draw_on_the_lines_and_at_the_clusters_of_the_crossfade()
-> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let unbounded = paragraph_style(None)?;
    let halfway = crossfaded(&fonts, 0.5, &unbounded)?.max_intrinsic_width();
    let fitting_the_crossfade = paragraph_style(Some(halfway.get()))?;
    assert!(
        one_face(&fonts, 800.0, &fitting_the_crossfade)?
            .lines()
            .len()
            > 1
    );
    let both = crossfaded(&fonts, 0.5, &fitting_the_crossfade)?;
    let [line] = both.lines() else {
        return Err(TestError::Missing("single line"));
    };
    let baseline = crossfade(
        baseline_from_line_metrics(&fonts, &at_weight(400.0)?)?,
        baseline_from_line_metrics(&fonts, &at_weight(800.0)?)?,
        UnitInterval::new(0.5)?,
    ) + line.top().get();
    let lefts = (both.clusters().iter()).map(|cluster| cluster.left().get());
    for layer in both_layers(&both)? {
        let run = (layer.glyphs(
            &Arc::new(GlyphFaces::default()),
            PositiveScalar::new(1.0)?,
            GlyphMaskKind::Grayscale,
            GlyphPositioning::QuarterPixel,
        )?)
        .run
        .ok_or(TestError::Missing("glyph run"))?;
        assert_eq!(run.glyphs().len(), lefts.clone().count());
        for (glyph, left) in run.glyphs().iter().zip(lefts.clone()) {
            assert!((glyph.origin.x() - left).abs() <= QUARTER_PIXEL_ROUNDING);
            assert!((glyph.origin.y() - baseline).abs() <= 0.5);
        }
    }
    Ok(())
}
