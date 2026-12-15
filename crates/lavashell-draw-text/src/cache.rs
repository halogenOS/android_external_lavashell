// SPDX-License-Identifier: GPL-3.0-only
use crate::attributes::{AttributedText, FeatureSetting, TextAttributes};
use crate::error::TextError;
use crate::layers::{CrossfadedText, TextLayers};
use crate::paragraph::Paragraph;
use crate::style::{Direction, HorizontalAlignment, ParagraphStyle};
use lavashell_draw::FastHashBuilder;
use lavashell_draw_fonts::{FaceStyle, FontSet, Slope};
use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError, Weak};

pub struct ParagraphCache {
    fonts: FontSet,
    paragraphs: Mutex<HashMap<ParagraphKey, Weak<Paragraph>, FastHashBuilder>>,
}

impl ParagraphCache {
    #[must_use]
    pub fn new(fonts: FontSet) -> Self {
        Self {
            fonts,
            paragraphs: Mutex::default(),
        }
    }

    #[must_use]
    pub fn fonts(&self) -> &FontSet {
        &self.fonts
    }

    pub fn layout(
        &self,
        text: &AttributedText<'_>,
        style: &ParagraphStyle,
    ) -> Result<Arc<Paragraph>, TextError> {
        self.lay_out(TextLayers::Single(text), style)
    }

    pub fn crossfaded_layout(
        &self,
        text: &CrossfadedText<'_>,
        style: &ParagraphStyle,
    ) -> Result<Arc<Paragraph>, TextError> {
        self.lay_out(text.layers(), style)
    }

    pub fn sweep(&self) {
        self.with_paragraphs(|paragraphs| paragraphs.retain(|_, entry| entry.strong_count() > 0));
    }

    fn lay_out(
        &self,
        texts: TextLayers<&AttributedText<'_>>,
        style: &ParagraphStyle,
    ) -> Result<Arc<Paragraph>, TextError> {
        let key = ParagraphKeyRef::new(texts, style);
        let lookup: &dyn ParagraphLookup = &key;
        if let Some(existing) =
            self.with_paragraphs(|paragraphs| paragraphs.get(lookup).and_then(Weak::upgrade))
        {
            return Ok(existing);
        }
        let created = Arc::new(Paragraph::lay_out(&self.fonts, texts, style)?);
        let shared = self.with_paragraphs(|paragraphs| {
            if let Some(existing) = paragraphs.get(lookup).and_then(Weak::upgrade) {
                return existing;
            }
            paragraphs.extend([(key.to_owned_key(), Arc::downgrade(&created))]);
            Arc::clone(&created)
        });
        Ok(shared)
    }

    fn with_paragraphs<R>(
        &self,
        use_paragraphs: impl FnOnce(&mut HashMap<ParagraphKey, Weak<Paragraph>, FastHashBuilder>) -> R,
    ) -> R {
        use_paragraphs(
            &mut self
                .paragraphs
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}

struct OwnedLayer {
    base: TextAttributes,
    spans: Vec<(Range<usize>, TextAttributes)>,
}

struct ParagraphKey {
    text: String,
    layers: TextLayers<OwnedLayer>,
    style: ParagraphStyle,
}

#[derive(Clone, Copy)]
struct LayerRef<'a> {
    base: &'a TextAttributes,
    spans: &'a [(Range<usize>, TextAttributes)],
}

#[derive(Clone, Copy)]
struct ParagraphKeyRef<'a> {
    text: &'a str,
    layers: TextLayers<LayerRef<'a>>,
    style: &'a ParagraphStyle,
}

trait ParagraphLookup {
    fn borrowed(&self) -> ParagraphKeyRef<'_>;
}

impl ParagraphLookup for ParagraphKey {
    fn borrowed(&self) -> ParagraphKeyRef<'_> {
        ParagraphKeyRef {
            text: &self.text,
            layers: self.layers.as_ref().map(|layer| LayerRef {
                base: &layer.base,
                spans: &layer.spans,
            }),
            style: &self.style,
        }
    }
}

impl ParagraphLookup for ParagraphKeyRef<'_> {
    fn borrowed(&self) -> ParagraphKeyRef<'_> {
        *self
    }
}

impl<'a> Borrow<dyn ParagraphLookup + 'a> for ParagraphKey {
    fn borrow(&self) -> &(dyn ParagraphLookup + 'a) {
        self
    }
}

impl PartialEq for ParagraphKey {
    fn eq(&self, other: &Self) -> bool {
        self.borrowed() == other.borrowed()
    }
}

impl Eq for ParagraphKey {}

impl Hash for ParagraphKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.borrowed().hash(state);
    }
}

impl PartialEq for dyn ParagraphLookup + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.borrowed() == other.borrowed()
    }
}

impl Eq for dyn ParagraphLookup + '_ {}

impl Hash for dyn ParagraphLookup + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.borrowed().hash(state);
    }
}

impl<'a> ParagraphKeyRef<'a> {
    fn new(texts: TextLayers<&'a AttributedText<'_>>, style: &'a ParagraphStyle) -> Self {
        let split = texts.map(|layer| {
            let (text, base, spans) = layer.parts();
            (text, LayerRef { base, spans })
        });
        let text = split.first().0;
        let layers = split.map(|(_, layer)| layer);
        Self {
            text,
            layers,
            style,
        }
    }

    fn to_owned_key(self) -> ParagraphKey {
        ParagraphKey {
            text: self.text.to_owned(),
            layers: self.layers.map(|layer| OwnedLayer {
                base: layer.base.clone(),
                spans: layer.spans.to_vec(),
            }),
            style: self.style.clone(),
        }
    }

    fn comparable(&self) -> ComparableKey<'_> {
        let Self {
            text,
            layers,
            style,
        } = *self;
        ComparableKey {
            text,
            layers: match layers {
                TextLayers::Single(layer) => ComparableLayers::Single(layer),
                TextLayers::Crossfade { from, to, progress } => ComparableLayers::Crossfade {
                    from,
                    to,
                    progress: canonical_f64_bits(progress.get()),
                },
            },
            style: ParagraphStyleKeyRef::from(style),
        }
    }
}

impl PartialEq for ParagraphKeyRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.comparable() == other.comparable()
    }
}

impl Eq for ParagraphKeyRef<'_> {}

impl Hash for ParagraphKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.comparable().hash(state);
    }
}

#[derive(PartialEq, Eq, Hash)]
struct ComparableKey<'a> {
    text: &'a str,
    layers: ComparableLayers<'a>,
    style: ParagraphStyleKeyRef<'a>,
}

#[derive(PartialEq, Eq, Hash)]
enum ComparableLayers<'a> {
    Single(LayerRef<'a>),
    Crossfade {
        from: LayerRef<'a>,
        to: LayerRef<'a>,
        progress: u64,
    },
}

impl PartialEq for LayerRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            base: left_base,
            spans: left_spans,
        } = self;
        let Self {
            base: right_base,
            spans: right_spans,
        } = other;
        AttributesKeyRef::from(*left_base) == AttributesKeyRef::from(*right_base)
            && left_spans.len() == right_spans.len()
            && (left_spans.iter().zip(*right_spans)).all(
                |((left_range, left_attr), (right_range, right_attr))| {
                    left_range == right_range
                        && AttributesKeyRef::from(left_attr) == AttributesKeyRef::from(right_attr)
                },
            )
    }
}

impl Eq for LayerRef<'_> {}

impl Hash for LayerRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self { base, spans } = self;
        AttributesKeyRef::from(*base).hash(state);
        spans.len().hash(state);
        for (range, attributes) in *spans {
            range.hash(state);
            AttributesKeyRef::from(attributes).hash(state);
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct AttributesKeyRef<'a> {
    families: &'a [String],
    weight: u32,
    slope: Slope,
    size: u64,
    letter_spacing: u64,
    features: &'a [FeatureSetting],
}

impl<'a> From<&'a TextAttributes> for AttributesKeyRef<'a> {
    fn from(attributes: &'a TextAttributes) -> Self {
        let TextAttributes {
            families,
            style: FaceStyle { weight, slope },
            size,
            letter_spacing,
            features,
        } = attributes;
        Self {
            families,
            weight: canonical_f32_bits(weight.value()),
            slope: *slope,
            size: canonical_f64_bits(size.get()),
            letter_spacing: canonical_f64_bits(letter_spacing.get()),
            features,
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct ParagraphStyleKeyRef<'a> {
    width: Option<u64>,
    alignment: HorizontalAlignment,
    direction: Direction,
    line_height: Option<u64>,
    max_lines: Option<NonZeroUsize>,
    ellipsis: Option<&'a str>,
}

impl<'a> From<&'a ParagraphStyle> for ParagraphStyleKeyRef<'a> {
    fn from(style: &'a ParagraphStyle) -> Self {
        let ParagraphStyle {
            width,
            alignment,
            direction,
            line_height,
            max_lines,
            ellipsis,
        } = style;
        Self {
            width: width.map(|width| canonical_f64_bits(width.get())),
            alignment: *alignment,
            direction: *direction,
            line_height: line_height.map(|height| canonical_f64_bits(height.get())),
            max_lines: *max_lines,
            ellipsis: ellipsis.as_deref(),
        }
    }
}

fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

fn canonical_f64_bits(value: f64) -> u64 {
    if value == 0.0 {
        0.0_f64.to_bits()
    } else {
        value.to_bits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{PROBE, TestError, attributes, paragraph_style, probe_fonts};
    use lavashell_draw::UnitInterval;
    use lavashell_draw_fonts::{FaceStyle, FaceWeight};

    #[test]
    fn repeated_layout_returns_the_same_arc_while_live_and_sweeps_once_dropped()
    -> Result<(), TestError> {
        let cache = Arc::new(ParagraphCache::new(probe_fonts()?));
        let text = AttributedText::new("Shared paragraph", attributes(PROBE, 16.0)?);
        let style = paragraph_style(Some(240.0))?;
        let first = cache.layout(&text, &style)?;
        let second = cache.layout(&text, &style)?;
        assert!(Arc::ptr_eq(&first, &second));

        let cache_for_thread = Arc::clone(&cache);
        let from_other_thread = std::thread::spawn(move || {
            let text = AttributedText::new("Shared paragraph", attributes(PROBE, 16.0)?);
            let style = paragraph_style(Some(240.0))?;
            Ok::<_, TestError>(cache_for_thread.layout(&text, &style)?)
        })
        .join()
        .ok()
        .ok_or(TestError::Missing("worker thread result"))??;
        assert!(Arc::ptr_eq(&first, &from_other_thread));

        drop(first);
        drop(second);
        drop(from_other_thread);
        cache.sweep();
        assert_eq!(cache.with_paragraphs(|paragraphs| paragraphs.len()), 0);
        let rebuilt = cache.layout(&text, &style)?;
        assert_eq!(Arc::strong_count(&rebuilt), 1);
        Ok(())
    }

    #[test]
    fn direct_layout_against_shared_fonts_leaves_paragraph_cache_empty() -> Result<(), TestError> {
        let cache = ParagraphCache::new(probe_fonts()?);
        let text = AttributedText::new("Private secret", attributes(PROBE, 16.0)?);
        let style = paragraph_style(Some(240.0))?;
        let direct = Paragraph::layout(cache.fonts(), &text, &style)?;
        assert!(direct.height().get() > 0.0);
        assert_eq!(cache.with_paragraphs(|paragraphs| paragraphs.len()), 0);
        Ok(())
    }

    #[test]
    fn crossfaded_layout_shares_identical_requests_and_distinguishes_progress()
    -> Result<(), TestError> {
        let cache = ParagraphCache::new(probe_fonts()?);
        let regular = attributes(PROBE, 16.0)?;
        let bold = TextAttributes {
            style: FaceStyle {
                weight: FaceWeight::BOLD,
                ..regular.style
            },
            ..regular.clone()
        };
        let style = paragraph_style(None)?;
        let halfway = CrossfadedText::new(
            "Crossfade",
            regular.clone(),
            bold.clone(),
            UnitInterval::new(0.5)?,
        );
        let quarter = CrossfadedText::new("Crossfade", regular, bold, UnitInterval::new(0.25)?);
        let first = cache.crossfaded_layout(&halfway, &style)?;
        let second = cache.crossfaded_layout(&halfway, &style)?;
        let other = cache.crossfaded_layout(&quarter, &style)?;
        assert!(Arc::ptr_eq(&first, &second));
        assert!(!Arc::ptr_eq(&first, &other));
        Ok(())
    }
}
