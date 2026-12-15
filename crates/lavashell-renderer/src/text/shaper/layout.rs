// SPDX-License-Identifier: GPL-3.0-only
use super::crossfade::WeightRendering;
use crate::failure::{DrawFailure, Failures};
use crate::fonts::LoadedFonts;
use lavashell_core::prelude::{
    Dp, FontFeatures, FontWeight, HorizontalAlignment, LayoutDirection, TextStyle,
};
use lavashell_core::scene::ELLIPSIS;
use lavashell_draw::{
    DrawError, FiniteScalar, NonNegativeScalar, PositiveScalar, narrow_f64_to_f32,
};
use lavashell_draw_fonts::{FaceStyle, FaceWeight, Slope};
use lavashell_draw_text::{
    AttributedText, CrossfadedText, Direction, FeatureSetting, FeatureTag,
    HorizontalAlignment as Alignment, MisplacedSpan, Paragraph, ParagraphStyle, TextAttributes,
    TextError,
};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::Arc;

pub(super) fn lay_out_cached(
    fonts: &LoadedFonts,
    failures: &Failures,
    text: &str,
    style: &TextStyle<Dp>,
    width: Dp,
) -> Option<Arc<Paragraph>> {
    let (weighted, paragraph_style) = prepare_layout(fonts, failures, text, style, width)?;
    let laid_out = match &weighted {
        WeightedText::OneFace(attributed) => {
            fonts.paragraphs().layout(attributed, &paragraph_style)
        }
        WeightedText::Crossfade(crossfaded) => fonts
            .paragraphs()
            .crossfaded_layout(crossfaded, &paragraph_style),
    };
    finish_layout(fonts, failures, laid_out)
}

pub(super) fn lay_out_uncached(
    fonts: &LoadedFonts,
    failures: &Failures,
    text: &str,
    style: &TextStyle<Dp>,
    width: Dp,
) -> Option<Paragraph> {
    let (weighted, paragraph_style) = prepare_layout(fonts, failures, text, style, width)?;
    let laid_out = match &weighted {
        WeightedText::OneFace(attributed) => {
            Paragraph::layout(fonts.set(), attributed, &paragraph_style)
        }
        WeightedText::Crossfade(crossfaded) => {
            Paragraph::crossfaded_layout(fonts.set(), crossfaded, &paragraph_style)
        }
    };
    finish_layout(fonts, failures, laid_out)
}

fn prepare_layout<'t>(
    fonts: &LoadedFonts,
    failures: &Failures,
    text: &'t str,
    style: &TextStyle<Dp>,
    width: Dp,
) -> Option<(WeightedText<'t>, ParagraphStyle)> {
    let inputs = weighted_text(fonts, failures, text, style)
        .and_then(|weighted| Ok((weighted, paragraph_style(text, style, width)?)));
    inputs
        .inspect_err(|error| failures.record_caused(DrawFailure::of(error), error))
        .ok()
}

fn finish_layout<T>(
    fonts: &LoadedFonts,
    failures: &Failures,
    laid_out: Result<T, TextError>,
) -> Option<T> {
    fonts.record_system_failures();
    match laid_out {
        Ok(paragraph) => Some(paragraph),
        Err(error) => {
            failures.record_caused(failure_of(&error), &error);
            None
        }
    }
}

enum WeightedText<'t> {
    OneFace(AttributedText<'t>),
    Crossfade(CrossfadedText<'t>),
}

struct StyleAttributes {
    base: TextAttributes,
    spans: Vec<(Range<usize>, TextAttributes)>,
}

fn weighted_text<'t>(
    fonts: &LoadedFonts,
    failures: &Failures,
    text: &'t str,
    style: &TextStyle<Dp>,
) -> Result<WeightedText<'t>, DrawError> {
    let record_misplaced = |placed: Result<(), MisplacedSpan>| {
        if let Err(misplaced) = placed {
            failures.record_caused(DrawFailure::MisplacedTextSpan, &misplaced);
        }
    };
    Ok(match WeightRendering::showing(fonts, style)? {
        WeightRendering::OneFace => {
            let StyleAttributes { base, spans } = style_attributes(fonts, style, style.weight)?;
            let mut attributed = AttributedText::new(text, base);
            for (range, attributes) in spans {
                record_misplaced(attributed.add_span(range, attributes));
            }
            WeightedText::OneFace(attributed)
        }
        WeightRendering::TwoFaces {
            lighter,
            heavier,
            progress,
        } => {
            let from = style_attributes(fonts, style, lighter)?;
            let to = style_attributes(fonts, style, heavier)?;
            let mut crossfaded = CrossfadedText::new(text, from.base, to.base, progress);
            for ((range, from), (_same_range, to)) in from.spans.into_iter().zip(to.spans) {
                record_misplaced(crossfaded.add_span(range, from, to));
            }
            WeightedText::Crossfade(crossfaded)
        }
    })
}

fn style_attributes(
    fonts: &LoadedFonts,
    style: &TextStyle<Dp>,
    weight: FontWeight,
) -> Result<StyleAttributes, DrawError> {
    let size = PositiveScalar::new(style.size.get())?;
    let letter_spacing = FiniteScalar::new(style.letter_spacing.to_dp(style.size).get())?;
    let attributes_of =
        |family: &str, weight: FontWeight, slope: Slope, features: &FontFeatures| {
            Ok::<_, DrawError>(TextAttributes {
                families: fonts.families(family),
                style: FaceStyle {
                    weight: FaceWeight::new(narrow_f64_to_f32(weight.get())?),
                    slope,
                },
                size,
                letter_spacing,
                features: feature_settings(features),
            })
        };
    let base = attributes_of(&style.family, weight, Slope::Upright, &style.features)?;
    let spans = (style.spans.iter())
        .map(|span| {
            let slope = if span.italic {
                Slope::Italic
            } else {
                Slope::Upright
            };
            let family = span.family.as_deref().unwrap_or(&style.family);
            let features = span.features.as_ref().unwrap_or(&style.features);
            let attributes = attributes_of(family, span.weight.unwrap_or(weight), slope, features)?;
            Ok((span.range.clone(), attributes))
        })
        .collect::<Result<_, DrawError>>()?;
    Ok(StyleAttributes { base, spans })
}

fn feature_settings(features: &FontFeatures) -> Vec<FeatureSetting> {
    (features.iter())
        .map(|feature| FeatureSetting {
            feature: FeatureTag(feature.tag.get()),
            value: feature.value,
        })
        .collect()
}

fn paragraph_style(
    text: &str,
    style: &TextStyle<Dp>,
    width: Dp,
) -> Result<ParagraphStyle, DrawError> {
    let width = (width != Dp::INFINITY)
        .then(|| NonNegativeScalar::new(width.get()))
        .transpose()?;
    let line_height = (style.line_height)
        .map(|height| PositiveScalar::new(height.get().get()))
        .transpose()?;
    Ok(ParagraphStyle {
        width,
        alignment: match style.alignment.horizontal(style.layout_direction) {
            HorizontalAlignment::Left => Alignment::Left,
            HorizontalAlignment::Center => Alignment::Center,
            HorizontalAlignment::Right => Alignment::Right,
        },
        direction: match style.paragraph_direction(text) {
            LayoutDirection::LeftToRight => Direction::LeftToRight,
            LayoutDirection::RightToLeft => Direction::RightToLeft,
        },
        line_height,
        max_lines: style.max_lines.and_then(NonZeroUsize::new),
        ellipsis: style.max_lines.map(|_| ELLIPSIS.to_owned()),
    })
}

pub(crate) fn failure_of(error: &TextError) -> DrawFailure {
    match error {
        TextError::NoFace { .. } => DrawFailure::NoFamily,
        TextError::GeometryOverflow { source } | TextError::LaidOutBeyondFiniteRange { source } => {
            DrawFailure::of(source)
        }
        TextError::TextTooLong { .. } => DrawFailure::TextTooLong,
        TextError::FaceIdsUsedUp => DrawFailure::FaceIds,
        TextError::Shape { .. } => DrawFailure::TextShaping,
        TextError::PaintColorGlyph { .. } | TextError::PaintBitmapGlyph { .. } => {
            DrawFailure::ColorGlyph
        }
    }
}
