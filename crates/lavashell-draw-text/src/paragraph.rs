// SPDX-License-Identifier: GPL-3.0-only
use crate::attributes::AttributedText;
use crate::breaking::{self, LineGraphemes};
use crate::error::TextError;
use crate::faces::{FaceKey, FaceMetrics, StyleTable};
use crate::layers::{CrossfadedText, TextLayers, crossfade};
use crate::placement::{PlacedLine, place_line};
use crate::segments::{self, Grapheme};
use crate::shaping::{self, ShapedGlyph, ShapingInput};
use crate::style::{Direction, ParagraphStyle};
use glyphs::LayerGlyphs;
pub use glyphs::{GlyphLayer, ParagraphGlyphs};
use lavashell_draw::{DrawError, FiniteScalar, NonNegativeScalar, PositiveScalar, UnitInterval};
use lavashell_draw_fonts::FontSet;
use std::ops::Range;
use unicode_bidi::{BidiInfo, Level};

mod glyphs;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    range: Range<usize>,
    top: NonNegativeScalar,
    height: NonNegativeScalar,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cluster {
    range: Range<usize>,
    line: usize,
    left: FiniteScalar,
    width: FiniteScalar,
    direction: Direction,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    offset: usize,
    x: FiniteScalar,
    line: usize,
}

#[derive(Clone)]
pub struct Paragraph {
    lines: Vec<Line>,
    clusters: Vec<Cluster>,
    carets: Vec<Caret>,
    words: Vec<usize>,
    length: usize,
    min_intrinsic_width: FiniteScalar,
    max_intrinsic_width: FiniteScalar,
    height: NonNegativeScalar,
    layers: TextLayers<GlyphLayer>,
}

struct Geometry {
    lines: Vec<Line>,
    clusters: Vec<Cluster>,
    carets: Vec<Caret>,
    height: NonNegativeScalar,
}

struct ShapedLayer<'a> {
    styles: StyleTable<'a>,
    graphemes: Vec<Grapheme>,
}

struct ShapedEllipsis {
    width: f64,
    metrics: FaceMetrics,
    glyphs: Vec<ShapedGlyph>,
    face: FaceKey,
}

impl Paragraph {
    pub fn layout(
        fonts: &FontSet,
        text: &AttributedText<'_>,
        style: &ParagraphStyle,
    ) -> Result<Self, TextError> {
        Self::lay_out(fonts, TextLayers::Single(text), style)
    }

    pub fn crossfaded_layout(
        fonts: &FontSet,
        text: &CrossfadedText<'_>,
        style: &ParagraphStyle,
    ) -> Result<Self, TextError> {
        Self::lay_out(fonts, text.layers(), style)
    }

    pub(crate) fn lay_out(
        fonts: &FontSet,
        texts: TextLayers<&AttributedText<'_>>,
        style: &ParagraphStyle,
    ) -> Result<Self, TextError> {
        let source = texts.first().text();
        if u32::try_from(source.len()).is_err() {
            return Err(TextError::TextTooLong {
                length: source.len(),
            });
        }
        let base = style.direction.level();
        let bidi = BidiInfo::new(source, Some(base));
        let mut layers = texts.try_map(|text| ShapedLayer::shape(fonts, text, &bidi))?;
        if let TextLayers::Crossfade { from, to, progress } = &mut layers {
            share_advances(from, to, *progress);
        }
        let width = style.width.map(NonNegativeScalar::get);
        let wrapping = breaking::wrap(source, &layers.first().graphemes, width);
        let mut lines = wrapping.lines;
        if let Some(max_lines) = style.max_lines {
            breaking::truncate(&mut lines, max_lines);
        }
        let ellipses = match (lines.last_mut(), &style.ellipsis) {
            (Some(last), Some(ellipsis)) if !last.elided.is_empty() => {
                let shaped = layers
                    .as_mut()
                    .try_map(|layer| layer.shape_ellipsis(fonts, last.shown.end, ellipsis, base))?;
                let room = width.map(|width| width - shaped.blended(|ellipsis| ellipsis.width));
                breaking::make_room(last, &layers.first().graphemes, room);
                Some(shaped)
            }
            _ => None,
        };
        let ellipsis_of =
            |line: &LineGraphemes| ellipses.as_ref().filter(|_| !line.elided.is_empty());
        let graphemes = &layers.first().graphemes;
        let mut placed: Vec<PlacedLine> = (lines.iter())
            .map(|line| {
                let width =
                    ellipsis_of(line).map(|ellipsis| ellipsis.blended(|shaped| shaped.width));
                place_line(&bidi, graphemes, line, width, base)
            })
            .collect();
        let alignment_width = width.unwrap_or_else(|| {
            (placed.iter())
                .map(PlacedLine::content_width)
                .fold(0.0, f64::max)
        });
        for line in &mut placed {
            line.align(style.alignment, alignment_width);
        }
        let mut geometry = Geometry {
            lines: Vec::with_capacity(lines.len()),
            clusters: Vec::with_capacity(graphemes.len()),
            carets: Vec::with_capacity(graphemes.len() + lines.len()),
            height: NonNegativeScalar::ZERO,
        };
        let mut glyphs = layers.as_ref().map(|_| LayerGlyphs::default());
        let line_height = style.line_height.map(PositiveScalar::get);
        for (line, placed) in lines.iter().zip(&placed) {
            let ellipses = ellipsis_of(line);
            let metrics = line_metrics(layers.as_ref(), line, ellipses)?;
            let all = &graphemes[line.shown.start..line.elided.end];
            let baseline =
                geometry.push_line(all, placed, line.hard_break, metrics, line_height)?;
            place_line_glyphs(
                layers.as_ref(),
                glyphs.as_mut(),
                line,
                placed,
                ellipses,
                baseline,
            )?;
        }
        let Geometry {
            lines,
            clusters,
            carets,
            height,
        } = geometry;
        Ok(Self {
            lines,
            clusters,
            carets,
            words: segments::word_boundaries(source),
            length: source.len(),
            min_intrinsic_width: laid_out(wrapping.min_intrinsic_width)?,
            max_intrinsic_width: laid_out(wrapping.max_intrinsic_width)?,
            height,
            layers: glyphs.map(LayerGlyphs::into_layer),
        })
    }

    #[must_use]
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    #[must_use]
    pub fn clusters(&self) -> &[Cluster] {
        &self.clusters
    }

    #[must_use]
    pub fn carets(&self) -> &[Caret] {
        &self.carets
    }

    #[must_use]
    pub fn word_at(&self, offset: usize) -> Range<usize> {
        let after = self.words.partition_point(|&boundary| boundary <= offset);
        let start = after
            .checked_sub(1)
            .and_then(|before| self.words.get(before));
        match (start, self.words.get(after)) {
            (Some(&start), Some(&end)) => start..end,
            _ => self.length..self.length,
        }
    }

    #[must_use]
    pub fn min_intrinsic_width(&self) -> FiniteScalar {
        self.min_intrinsic_width
    }

    #[must_use]
    pub fn max_intrinsic_width(&self) -> FiniteScalar {
        self.max_intrinsic_width
    }

    #[must_use]
    pub fn height(&self) -> NonNegativeScalar {
        self.height
    }

    #[must_use]
    pub fn layers(&self) -> &TextLayers<GlyphLayer> {
        &self.layers
    }
}

impl Geometry {
    fn push_line(
        &mut self,
        graphemes: &[Grapheme],
        placed: &PlacedLine,
        hard_break: bool,
        metrics: FaceMetrics,
        line_height: Option<f64>,
    ) -> Result<f64, TextError> {
        let index = self.lines.len();
        let start = self.lines.last().map_or(0, |line| line.range.end);
        let end = graphemes
            .last()
            .map_or(start, |grapheme| grapheme.range.end);
        for (grapheme, placed) in graphemes.iter().zip(&placed.boxes) {
            self.carets.push(Caret {
                offset: grapheme.range.start,
                x: laid_out(placed.leading_edge())?,
                line: index,
            });
            self.clusters.push(Cluster {
                range: grapheme.range.clone(),
                line: index,
                left: laid_out(placed.left)?,
                width: laid_out(placed.width)?,
                direction: placed.direction,
            });
        }
        if !hard_break {
            self.carets.push(Caret {
                offset: end,
                x: laid_out(placed.end_x)?,
                line: index,
            });
        }
        let FaceMetrics {
            ascent,
            descent,
            gap,
        } = metrics;
        let (height, leading) = match line_height {
            Some(height) => (height, height - (ascent + descent)),
            None => (ascent + descent + gap, gap),
        };
        let top = self.height.get();
        let baseline = top + leading / 2.0 + ascent;
        let line = Line {
            range: start..end,
            top: self.height,
            height: NonNegativeScalar::new(height).map_err(beyond_finite_range)?,
        };
        self.height = NonNegativeScalar::new(line.bottom()).map_err(beyond_finite_range)?;
        self.lines.push(line);
        Ok(baseline)
    }
}

fn laid_out(value: f64) -> Result<FiniteScalar, TextError> {
    FiniteScalar::new(value).map_err(beyond_finite_range)
}

fn beyond_finite_range(source: DrawError) -> TextError {
    TextError::LaidOutBeyondFiniteRange { source }
}

fn graphemes(
    fonts: &FontSet,
    text: &AttributedText<'_>,
    bidi: &BidiInfo<'_>,
    styles: &mut StyleTable<'_>,
) -> Result<Vec<Grapheme>, TextError> {
    let source = text.text();
    let ranges = segments::grapheme_ranges(source);
    let scripts = segments::resolved_scripts(source, &ranges);
    (ranges.into_iter().zip(scripts))
        .map(|(range, script)| {
            let characters = &source[range.clone()];
            let base = characters.chars().find(|character| !character.is_control());
            Ok(Grapheme {
                face: styles.face_mapping(fonts, styles.style_at(range.start), base)?,
                level: bidi.levels[range.start],
                script,
                hard_break: characters
                    .chars()
                    .next()
                    .is_some_and(segments::forces_a_break),
                whitespace: characters.chars().all(char::is_whitespace),
                advance: 0.0,
                glyphs: Vec::new(),
                cluster_graphemes: 1,
                range,
            })
        })
        .collect()
}

impl<'a> ShapedLayer<'a> {
    fn shape(
        fonts: &FontSet,
        text: &'a AttributedText<'a>,
        bidi: &BidiInfo<'_>,
    ) -> Result<Self, TextError> {
        let mut styles = StyleTable::new(fonts, text);
        let mut graphemes = graphemes(fonts, text, bidi, &mut styles)?;
        shaping::measure_graphemes(text.text(), &styles, &mut graphemes)?;
        Ok(Self { styles, graphemes })
    }

    fn shape_ellipsis(
        &mut self,
        fonts: &FontSet,
        cut: usize,
        ellipsis: &str,
        level: Level,
    ) -> Result<ShapedEllipsis, TextError> {
        let style = (self.graphemes.get(..cut))
            .and_then(<[Grapheme]>::last)
            .map_or(StyleTable::BASE, |grapheme| grapheme.face.style());
        let key = (self.styles).face_mapping(fonts, style, ellipsis.chars().next())?;
        let faces = self.styles.style(style);
        let face = self.styles.face(key);
        let input = ShapingInput {
            text: ellipsis,
            before: "",
            after: "",
            level,
            script: None,
            letter_spacing: faces.letter_spacing(),
            features: faces.features(),
        };
        let glyphs = shaping::shape(face, faces.size(), &input)?;
        Ok(ShapedEllipsis {
            width: glyphs.iter().map(|glyph| glyph.advance).sum::<f64>() + input.letter_spacing,
            metrics: face.metrics(faces.size()),
            glyphs,
            face: key,
        })
    }
}

fn line_metrics(
    layers: TextLayers<&ShapedLayer<'_>>,
    line: &LineGraphemes,
    ellipses: Option<&TextLayers<ShapedEllipsis>>,
) -> Result<FaceMetrics, TextError> {
    let shown = (line.shown.clone()).map(|index| {
        blended_metrics(
            &layers.map(|layer| face_metrics(&layer.styles, layer.graphemes[index].face)),
        )
    });
    let cut_off = ellipses
        .map(|ellipses| blended_metrics(&ellipses.as_ref().map(|ellipsis| ellipsis.metrics)));
    let tallest = match shown.chain(cut_off).reduce(FaceMetrics::largest) {
        Some(tallest) => tallest,
        None => blended_metrics(&layers.try_map(|layer| {
            let first = layer.styles.first_face(StyleTable::BASE)?;
            Ok::<_, TextError>(face_metrics(&layer.styles, first))
        })?),
    };
    Ok(tallest.largest(FaceMetrics::default()))
}

fn blended_metrics(metrics: &TextLayers<FaceMetrics>) -> FaceMetrics {
    FaceMetrics {
        ascent: metrics.blended(|metrics| metrics.ascent),
        descent: metrics.blended(|metrics| metrics.descent),
        gap: metrics.blended(|metrics| metrics.gap),
    }
}

fn place_line_glyphs(
    layers: TextLayers<&ShapedLayer<'_>>,
    mut glyphs: TextLayers<&mut LayerGlyphs>,
    line: &LineGraphemes,
    placed: &PlacedLine,
    ellipses: Option<&TextLayers<ShapedEllipsis>>,
    baseline: f64,
) -> Result<(), TextError> {
    for (layer, glyphs) in layers.into_iter().zip(glyphs.as_mut()) {
        let shown = &layer.graphemes[line.shown.clone()];
        glyphs.place(shown, &placed.boxes, baseline, &layer.styles)?;
    }
    if let (Some(ellipses), Some(left)) = (ellipses, placed.ellipsis_left) {
        let layered = (layers.into_iter()).zip(glyphs).zip(ellipses.as_ref());
        for ((layer, glyphs), ellipsis) in layered {
            glyphs.place_run(
                &layer.styles,
                ellipsis.face,
                &ellipsis.glyphs,
                left,
                baseline,
            )?;
        }
    }
    Ok(())
}

fn share_advances(from: &mut ShapedLayer<'_>, to: &mut ShapedLayer<'_>, progress: UnitInterval) {
    for (from, to) in from.graphemes.iter_mut().zip(&mut to.graphemes) {
        let advance = crossfade(from.advance, to.advance, progress);
        from.advance = advance;
        to.advance = advance;
    }
}

fn face_metrics(styles: &StyleTable<'_>, key: FaceKey) -> FaceMetrics {
    styles.face(key).metrics(styles.style(key.style()).size())
}

impl Line {
    #[must_use]
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    #[must_use]
    pub fn top(&self) -> NonNegativeScalar {
        self.top
    }

    #[must_use]
    pub fn height(&self) -> NonNegativeScalar {
        self.height
    }

    fn bottom(&self) -> f64 {
        self.top.get() + self.height.get()
    }
}

impl Cluster {
    #[must_use]
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    #[must_use]
    pub fn line(&self) -> usize {
        self.line
    }

    #[must_use]
    pub fn left(&self) -> FiniteScalar {
        self.left
    }

    #[must_use]
    pub fn width(&self) -> FiniteScalar {
        self.width
    }

    #[must_use]
    pub fn direction(&self) -> Direction {
        self.direction
    }
}

impl Caret {
    #[must_use]
    pub fn offset(&self) -> usize {
        self.offset
    }

    #[must_use]
    pub fn x(&self) -> FiniteScalar {
        self.x
    }

    #[must_use]
    pub fn line(&self) -> usize {
        self.line
    }
}
