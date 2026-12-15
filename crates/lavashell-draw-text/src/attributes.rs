// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{MisplacedSpan, SpanFault};
use lavashell_draw::{FiniteScalar, PositiveScalar};
use lavashell_draw_fonts::FaceStyle;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FeatureTag(pub [u8; 4]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FeatureSetting {
    pub feature: FeatureTag,
    pub value: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextAttributes {
    pub families: Vec<String>,
    pub style: FaceStyle,
    pub size: PositiveScalar,
    pub letter_spacing: FiniteScalar,
    pub features: Vec<FeatureSetting>,
}

#[derive(Clone, Debug)]
pub struct AttributedText<'t> {
    text: &'t str,
    base: TextAttributes,
    spans: Vec<(Range<usize>, TextAttributes)>,
}

impl<'t> AttributedText<'t> {
    #[must_use]
    pub fn new(text: &'t str, base: TextAttributes) -> Self {
        Self {
            text,
            base,
            spans: Vec::new(),
        }
    }

    pub fn add_span(
        &mut self,
        range: Range<usize>,
        attributes: TextAttributes,
    ) -> Result<(), MisplacedSpan> {
        let earlier_end = self.spans.last().map_or(0, |(earlier, _)| earlier.end);
        let fault = if range.is_empty() {
            Some(SpanFault::Empty)
        } else if range.end > self.text.len() {
            Some(SpanFault::OutsideText)
        } else if !self.text.is_char_boundary(range.start) || !self.text.is_char_boundary(range.end)
        {
            Some(SpanFault::SplitsCharacter)
        } else if range.start < earlier_end {
            Some(SpanFault::OverlapsEarlierSpan)
        } else {
            None
        };
        if let Some(fault) = fault {
            return Err(MisplacedSpan { range, fault });
        }
        self.spans.push((range, attributes));
        Ok(())
    }

    #[must_use]
    pub fn text(&self) -> &'t str {
        self.text
    }

    pub(crate) fn parts(&self) -> (&'t str, &TextAttributes, &[(Range<usize>, TextAttributes)]) {
        let Self { text, base, spans } = self;
        (text, base, spans)
    }

    pub(crate) fn styles(&self) -> impl Iterator<Item = &TextAttributes> {
        std::iter::once(&self.base).chain(self.spans.iter().map(|(_, attributes)| attributes))
    }

    pub(crate) fn style_at(&self, offset: usize) -> usize {
        let span = self.spans.partition_point(|(range, _)| range.end <= offset);
        (self.spans.get(span))
            .filter(|(range, _)| range.contains(&offset))
            .map_or(0, |_| span + 1)
    }
}
