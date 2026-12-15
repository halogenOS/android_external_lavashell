// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_draw::{DrawError, FiniteScalar, NonNegativeScalar, PositiveScalar, ScalarError};
use lavashell_draw_fonts::{FaceStyle, FaceWeight, FontFace, FontSet, Slope, SystemFonts};
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::ops::Range;

const VARIABLE_FONT: &str = "LAVASHELL_TEST_FONT";
pub(crate) const PROBE: &str = "probe";

#[derive(Debug, thiserror::Error)]
pub(crate) enum TestError {
    #[error("the development shell does not set {0}")]
    UnsetVariable(&'static str),
    #[error("the layout gives no {0}")]
    Missing(&'static str),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Scalar(#[from] ScalarError),
    #[error(transparent)]
    Text(#[from] TextError),
    #[error(transparent)]
    Span(#[from] MisplacedSpan),
    #[error(transparent)]
    Font(#[from] lavashell_draw_fonts::FontError),
    #[error(transparent)]
    Read(#[from] std::io::Error),
    #[error(transparent)]
    Number(#[from] std::num::TryFromIntError),
    #[error(transparent)]
    Glyph(#[from] lavashell_error_chain::erased_failure::ErasedFailure),
    #[error(transparent)]
    ColorGlyph(#[from] crate::ColorGlyphError),
    #[error(transparent)]
    Outline(#[from] skrifa::font::Error),
}

pub(crate) fn probe_fonts() -> Result<FontSet, TestError> {
    family_of_font_named_by(VARIABLE_FONT, PROBE)
}

pub(crate) fn face_named_by(variable: &'static str) -> Result<FontFace, TestError> {
    let path = std::env::var_os(variable).ok_or(TestError::UnsetVariable(variable))?;
    Ok(FontFace::new(std::fs::read(path)?, 0)?)
}

pub(crate) fn family_of_font_named_by(
    variable: &'static str,
    family: &str,
) -> Result<FontSet, TestError> {
    let families = BTreeMap::from([(family.to_owned(), vec![face_named_by(variable)?])]);
    Ok(FontSet::new(families, SystemFonts::default()))
}

pub(crate) fn attributes(family: &str, size: f64) -> Result<TextAttributes, TestError> {
    Ok(TextAttributes {
        families: vec![family.to_owned()],
        style: FaceStyle::default(),
        size: PositiveScalar::new(size)?,
        letter_spacing: FiniteScalar::ZERO,
        features: Vec::new(),
    })
}

pub(crate) fn baseline_from_line_metrics(
    fonts: &FontSet,
    attributes: &TextAttributes,
) -> Result<f64, TestError> {
    let families: Vec<&str> = attributes.families.iter().map(String::as_str).collect();
    let instance = (fonts.fallback(&families, attributes.style))
        .into_iter()
        .next()
        .ok_or(TestError::Missing("face of the attributes"))?;
    let font = instance.font();
    let line = (font.metrics().h_line()).ok_or(TestError::Missing("horizontal line metrics"))?;
    let units_to_size = attributes.size.get() / f64::from(font.units_per_em());
    Ok((line.line_gap.to_f64() / 2.0 + line.ascender.to_f64()) * units_to_size)
}

pub(crate) fn paragraph_style(width: Option<f64>) -> Result<ParagraphStyle, TestError> {
    Ok(ParagraphStyle {
        width: width.map(NonNegativeScalar::new).transpose()?,
        alignment: HorizontalAlignment::Left,
        direction: Direction::LeftToRight,
        line_height: None,
        max_lines: None,
        ellipsis: None,
    })
}

pub(crate) fn one_line_with_ellipsis(width: f64) -> Result<ParagraphStyle, TestError> {
    Ok(ParagraphStyle {
        max_lines: NonZeroUsize::new(1),
        ellipsis: Some("…".to_owned()),
        ..paragraph_style(Some(width))?
    })
}

fn layout(
    fonts: &FontSet,
    text: &AttributedText<'_>,
    style: &ParagraphStyle,
) -> Result<Paragraph, TestError> {
    Ok(Paragraph::layout(fonts, text, style)?)
}

pub(crate) fn plain(
    fonts: &FontSet,
    text: &str,
    attributes: TextAttributes,
    style: &ParagraphStyle,
) -> Result<Paragraph, TestError> {
    layout(fonts, &AttributedText::new(text, attributes), style)
}

pub(crate) fn texts_of(text: &str, ranges: impl Iterator<Item = Range<usize>>) -> Vec<&str> {
    ranges.map(|range| &text[range]).collect()
}

pub(crate) fn same_but_for_rounding_of_sums(one: f64, other: f64) -> bool {
    (one - other).abs() < 1e-9
}

pub(crate) fn right_edge(clusters: &[Cluster]) -> f64 {
    (clusters.iter())
        .map(|cluster| cluster.left().get() + cluster.width().get())
        .fold(f64::MIN, f64::max)
}

pub(crate) fn left_edge(clusters: &[Cluster]) -> f64 {
    clusters
        .iter()
        .map(|cluster| cluster.left().get())
        .fold(f64::MAX, f64::min)
}

pub(crate) fn clusters_in<'p>(
    paragraph: &'p Paragraph,
    text: &str,
    part: &str,
) -> Vec<&'p Cluster> {
    let start = text.find(part).unwrap_or(text.len());
    let range = start..start + part.len();
    (paragraph.clusters().iter())
        .filter(|cluster| range.contains(&cluster.range().start))
        .collect()
}

#[test]
fn letter_spacing_adds_its_length_after_every_grapheme() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    for size in [20.0, 40.0] {
        let width = |spacing: f64| -> Result<f64, TestError> {
            let spaced = TextAttributes {
                letter_spacing: FiniteScalar::new(spacing)?,
                ..attributes(PROBE, size)?
            };
            Ok(plain(&fonts, "abc", spaced, &paragraph_style(None)?)?
                .max_intrinsic_width()
                .get())
        };
        let added = width(0.1 * size)? - width(0.0)?;
        assert!(
            same_but_for_rounding_of_sums(added, 3.0 * 0.1 * size),
            "{size}: {added}"
        );
    }
    Ok(())
}

#[test]
fn a_weight_between_two_named_weights_lays_out_between_them_on_a_font_with_a_weight_axis()
-> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let width = |weight: f32| -> Result<f64, TestError> {
        let weighted = TextAttributes {
            style: FaceStyle {
                weight: FaceWeight::new(weight),
                slope: Slope::Upright,
            },
            ..attributes(PROBE, 20.0)?
        };
        Ok(plain(&fonts, "Weight", weighted, &paragraph_style(None)?)?
            .max_intrinsic_width()
            .get())
    };
    let widths = [width(500.0)?, width(550.0)?, width(600.0)?];
    assert!(widths[0] < widths[1] && widths[1] < widths[2], "{widths:?}");
    Ok(())
}

#[test]
fn a_span_lays_out_its_part_of_the_text_in_its_own_attributes() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let text = "Open the app";
    let regular = plain(
        &fonts,
        text,
        attributes(PROBE, 16.0)?,
        &paragraph_style(None)?,
    )?;
    let mut bold_first_word = AttributedText::new(text, attributes(PROBE, 16.0)?);
    let bold = TextAttributes {
        style: FaceStyle {
            weight: FaceWeight::BOLD,
            slope: Slope::Upright,
        },
        ..attributes(PROBE, 16.0)?
    };
    bold_first_word.add_span(0..4, bold)?;
    let spanned = layout(&fonts, &bold_first_word, &paragraph_style(None)?)?;
    let word_width = |paragraph: &Paragraph, word: &str| -> f64 {
        (clusters_in(paragraph, text, word).iter())
            .map(|cluster| cluster.width().get())
            .sum()
    };
    assert!(word_width(&spanned, "Open") > word_width(&regular, "Open"));
    assert_eq!(
        word_width(&spanned, "the app"),
        word_width(&regular, "the app")
    );
    Ok(())
}

#[test]
fn a_span_that_is_empty_leaves_the_text_or_overlaps_an_earlier_span_is_refused()
-> Result<(), TestError> {
    let text = "é and more";
    let mut spanned = AttributedText::new(text, attributes(PROBE, 16.0)?);
    let fault = |spanned: &mut AttributedText<'_>, range: Range<usize>| {
        let span_attributes = attributes(PROBE, 16.0)?;
        Ok::<_, TestError>(
            spanned
                .add_span(range, span_attributes)
                .err()
                .map(|span| span.fault),
        )
    };
    assert_eq!(fault(&mut spanned, 3..3)?, Some(SpanFault::Empty));
    assert_eq!(fault(&mut spanned, 4..40)?, Some(SpanFault::OutsideText));
    assert_eq!(fault(&mut spanned, 1..4)?, Some(SpanFault::SplitsCharacter));
    assert_eq!(fault(&mut spanned, 3..6)?, None);
    assert_eq!(
        fault(&mut spanned, 5..8)?,
        Some(SpanFault::OverlapsEarlierSpan)
    );
    assert_eq!(fault(&mut spanned, 6..8)?, None);
    Ok(())
}

#[test]
fn text_sized_beyond_the_finite_range_fails_to_lay_out() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let laid_out = Paragraph::layout(
        &fonts,
        &AttributedText::new("Display", attributes(PROBE, f64::MAX)?),
        &paragraph_style(None)?,
    );
    assert!(matches!(
        laid_out,
        Err(TextError::LaidOutBeyondFiniteRange { .. })
    ));
    Ok(())
}

#[test]
fn text_without_any_face_fails_to_lay_out_with_its_families() -> Result<(), TestError> {
    let fonts = FontSet::new(BTreeMap::new(), SystemFonts::default());
    let laid_out = Paragraph::layout(
        &fonts,
        &AttributedText::new("", attributes("missing", 14.0)?),
        &paragraph_style(None)?,
    );
    assert!(matches!(
        laid_out,
        Err(TextError::NoFace { families }) if families == ["missing"]
    ));
    Ok(())
}

#[test]
fn each_line_with_a_line_height_is_one_line_height_tall() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let line = 24.0;
    let style = ParagraphStyle {
        line_height: Some(PositiveScalar::new(line)?),
        ..paragraph_style(Some(120.0))?
    };
    let wrapping = "Open the companion app on your phone and keep Bluetooth turned on";
    for (text, least_lines) in [
        ("", 1),
        ("Open\nthe\napp", 3),
        ("Open\n\napp", 3),
        ("Open\n", 2),
        (wrapping, 3),
    ] {
        let paragraph = plain(&fonts, text, attributes(PROBE, 16.0)?, &style)?;
        let lines = paragraph.lines();
        assert!(
            lines.len() >= least_lines,
            "{text:?}: {} lines",
            lines.len()
        );
        for (row, line_box) in (0_u32..).zip(lines) {
            assert_eq!(
                (line_box.top().get(), line_box.height().get()),
                (f64::from(row) * line, line),
                "{text:?}"
            );
        }
        assert_eq!(
            paragraph.height().get(),
            f64::from(u32::try_from(lines.len())?) * line
        );
    }
    Ok(())
}

#[test]
fn the_smallest_width_is_the_longest_word_and_the_largest_the_longest_line() -> Result<(), TestError>
{
    let fonts = probe_fonts()?;
    let style = paragraph_style(None)?;
    let width = |text| plain(&fonts, text, attributes(PROBE, 14.0)?, &style);
    let brightness = width("brightness")?.max_intrinsic_width().get();
    let sentence = width("Display brightness\nDim")?;
    assert!(brightness > 0.0);
    assert_eq!(sentence.min_intrinsic_width().get(), brightness);
    assert_eq!(
        sentence.max_intrinsic_width().get(),
        width("Display brightness")?.max_intrinsic_width().get()
    );
    Ok(())
}

#[test]
fn a_line_limit_ends_the_last_line_with_an_ellipsis_that_fits_the_width() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let text = "Display brightness";
    let width_of = |shown: &str| {
        plain(
            &fonts,
            shown,
            attributes(PROBE, 14.0)?,
            &paragraph_style(None)?,
        )
        .map(|paragraph| paragraph.max_intrinsic_width().get())
    };
    let ellipsis_width = width_of("…")?;
    let width = width_of("Display")? + ellipsis_width / 2.0;
    let cut = plain(
        &fonts,
        text,
        attributes(PROBE, 14.0)?,
        &one_line_with_ellipsis(width)?,
    )?;
    assert_eq!(cut.lines().len(), 1);
    assert_eq!(cut.lines().first().map(Line::range), Some(0..text.len()));
    let shown: Vec<_> = (cut.clusters().iter())
        .filter(|cluster| cluster.width().get() > 0.0)
        .collect();
    let shown_end = shown.last().map_or(0, |cluster| cluster.range().end);
    assert!(0 < shown_end && shown_end < text.len());
    let ellipsis_left = shown
        .last()
        .map_or(0.0, |cluster| cluster.left().get() + cluster.width().get());
    let elided = &cut.clusters()[shown.len()..];
    assert!(
        (elided.iter())
            .all(|cluster| same_but_for_rounding_of_sums(cluster.left().get(), ellipsis_left)),
        "{elided:?} {ellipsis_left}"
    );
    let ellipsis_right = ellipsis_left + ellipsis_width;
    assert!(ellipsis_right <= width, "{ellipsis_right} {width}");
    assert!(
        cut.carets()
            .last()
            .is_some_and(|caret| caret.offset() == text.len())
    );
    let at_nothing = plain(
        &fonts,
        text,
        attributes(PROBE, 14.0)?,
        &one_line_with_ellipsis(0.0)?,
    )?;
    assert!(
        at_nothing
            .clusters()
            .iter()
            .all(|cluster| cluster.width().get() == 0.0)
    );
    assert_eq!(at_nothing.lines().len(), 1);
    Ok(())
}

#[test]
fn a_text_within_its_line_limit_shows_no_ellipsis() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let text = "Display";
    let full = plain(
        &fonts,
        text,
        attributes(PROBE, 14.0)?,
        &paragraph_style(None)?,
    )?;
    let limited = plain(
        &fonts,
        text,
        attributes(PROBE, 14.0)?,
        &one_line_with_ellipsis(full.max_intrinsic_width().get())?,
    )?;
    assert_eq!(limited.clusters(), full.clusters());
    Ok(())
}

#[test]
fn centered_lines_share_the_width_left_over_on_both_sides() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    let text = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron.";
    let width = 296.0;
    let start = plain(
        &fonts,
        text,
        attributes(PROBE, 10.0)?,
        &paragraph_style(Some(width))?,
    )?;
    let centered_style = ParagraphStyle {
        alignment: HorizontalAlignment::Center,
        ..paragraph_style(Some(width))?
    };
    let centered = plain(&fonts, text, attributes(PROBE, 10.0)?, &centered_style)?;
    assert!(centered.lines().len() > 1);
    let ranges = |paragraph: &Paragraph| {
        paragraph
            .lines()
            .iter()
            .map(Line::range)
            .collect::<Vec<_>>()
    };
    assert_eq!(ranges(&centered), ranges(&start));
    assert_eq!(centered.height(), start.height());
    for (index, line) in centered.lines().iter().enumerate() {
        let content = text[line.range()].trim_end();
        let clusters: Vec<_> = (centered.clusters().iter())
            .filter(|cluster| cluster.line() == index)
            .filter(|cluster| cluster.range().end <= line.range().start + content.len())
            .cloned()
            .collect();
        assert!(same_but_for_rounding_of_sums(
            left_edge(&clusters) + right_edge(&clusters),
            width
        ));
    }
    Ok(())
}

#[test]
fn a_line_separator_vertical_tab_and_form_feed_each_force_a_break() -> Result<(), TestError> {
    let fonts = probe_fonts()?;
    for separator in ['\u{2028}', '\u{b}', '\u{c}'] {
        let text = format!("one{separator}two");
        let paragraph = plain(
            &fonts,
            &text,
            attributes(PROBE, 16.0)?,
            &paragraph_style(None)?,
        )?;
        let lines: Vec<_> = paragraph.lines().iter().map(Line::range).collect();
        let after = 3 + separator.len_utf8();
        assert_eq!(lines, [0..after, after..text.len()], "{separator:?}");
    }
    Ok(())
}
