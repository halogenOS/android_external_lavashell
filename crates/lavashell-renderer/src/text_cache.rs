// SPDX-License-Identifier: GPL-3.0-only
use lavashell_core::prelude::*;
use lavashell_draw::FastHashBuilder;
use lavashell_draw_text::Paragraph;
use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};

#[derive(Default)]
pub(crate) struct TextCache {
    paragraphs: HashMap<ParagraphKey, CachedEntry, FastHashBuilder>,
}

enum CachedEntry {
    Active {
        paragraph: Option<Arc<Paragraph>>,
        used: bool,
    },
    Retained(Weak<Paragraph>),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ParagraphStyleKey {
    size: u64,
    weight: FontWeight,
    max_lines: Option<usize>,
    letter_spacing: u64,
    line_height: Option<u64>,
    alignment: TextAlignment,
    layout_direction: LayoutDirection,
    width: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ParagraphKeyData<Text, Family, Features, Spans> {
    text: Text,
    family: Family,
    features: Features,
    spans: Spans,
    style: ParagraphStyleKey,
}

type ParagraphKey = ParagraphKeyData<String, String, FontFeatures, Vec<TextSpan>>;
type ParagraphKeyRef<'a> = ParagraphKeyData<&'a str, &'a str, &'a FontFeatures, &'a [TextSpan]>;

trait ParagraphLookup {
    fn borrowed(&self) -> ParagraphKeyRef<'_>;
}

impl ParagraphLookup for ParagraphKey {
    fn borrowed(&self) -> ParagraphKeyRef<'_> {
        ParagraphKeyData {
            text: &self.text,
            family: &self.family,
            features: &self.features,
            spans: &self.spans,
            style: self.style,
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

impl TextCache {
    pub fn start_frame(&mut self) -> bool {
        let before = self.paragraphs.len();
        self.paragraphs.retain(|_, cached| match cached {
            CachedEntry::Active { paragraph, used } => {
                if std::mem::take(used) {
                    return true;
                }
                let Some(weak) = paragraph.take().map(|paragraph| Arc::downgrade(&paragraph))
                else {
                    return false;
                };
                let alive = weak.strong_count() > 0;
                if alive {
                    *cached = CachedEntry::Retained(weak);
                }
                alive
            }
            CachedEntry::Retained(weak) => weak.strong_count() > 0,
        });
        self.paragraphs.len() < before
    }

    pub fn is_empty(&self) -> bool {
        self.paragraphs.is_empty()
    }

    pub fn paragraph(
        &mut self,
        text: &str,
        style: &TextStyle<Dp>,
        width: Dp,
        lay_out: impl FnOnce() -> Option<Arc<Paragraph>>,
    ) -> Option<Arc<Paragraph>> {
        let parts = ParagraphKeyRef::new(text, style, width);
        let lookup: &dyn ParagraphLookup = &parts;
        if let Some(cached) = self.paragraphs.get_mut(lookup) {
            match cached {
                CachedEntry::Active { paragraph, used } => {
                    *used = true;
                    return paragraph.clone();
                }
                CachedEntry::Retained(weak) => {
                    if let Some(paragraph) = weak.upgrade() {
                        *cached = CachedEntry::Active {
                            paragraph: Some(Arc::clone(&paragraph)),
                            used: true,
                        };
                        return Some(paragraph);
                    }
                    drop(self.paragraphs.remove(lookup));
                }
            }
        }
        let paragraph = lay_out();
        let inserted = CachedEntry::Active {
            paragraph: paragraph.clone(),
            used: true,
        };
        self.paragraphs.extend([(parts.to_owned_key(), inserted)]);
        paragraph
    }
}

impl<'a> ParagraphKeyRef<'a> {
    fn new(text: &'a str, style: &'a TextStyle<Dp>, width: Dp) -> Self {
        let TextStyle {
            size,
            color: _color_leaves_the_layout_unchanged,
            family,
            features,
            weight,
            max_lines,
            letter_spacing,
            line_height,
            alignment,
            layout_direction,
            spans,
        } = style;
        Self {
            text,
            family,
            features,
            spans,
            style: ParagraphStyleKey {
                size: size.get().to_bits(),
                weight: *weight,
                max_lines: *max_lines,
                letter_spacing: letter_spacing.get().to_bits(),
                line_height: line_height.map(|height| height.get().get().to_bits()),
                alignment: *alignment,
                layout_direction: *layout_direction,
                width: width.get().to_bits(),
            },
        }
    }

    fn to_owned_key(self) -> ParagraphKey {
        ParagraphKeyData {
            text: self.text.to_owned(),
            family: self.family.to_owned(),
            features: self.features.clone(),
            spans: self.spans.to_vec(),
            style: self.style,
        }
    }
}

#[cfg(test)]
mod tests;
