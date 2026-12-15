// SPDX-License-Identifier: GPL-3.0-only
use crate::attributes::{AttributedText, TextAttributes};
use crate::error::TextError;
use crate::shaping::features_of;
use harfrust::Feature;
use lavashell_draw::{DrawError, PixelRect};
use lavashell_draw_fonts::{FontInstance, FontSet};
use skrifa::Font;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FaceMetrics {
    pub ascent: f64,
    pub descent: f64,
    pub gap: f64,
}

impl FaceMetrics {
    pub fn largest(self, other: Self) -> Self {
        Self {
            ascent: self.ascent.max(other.ascent),
            descent: self.descent.max(other.descent),
            gap: self.gap.max(other.gap),
        }
    }
}

pub(crate) struct ChosenFace {
    pub instance: FontInstance,
    pub font: Font,
}

pub(crate) struct StyleFaces<'a> {
    pub attributes: &'a TextAttributes,
    features: Vec<Feature>,
    faces: Vec<ChosenFace>,
}

impl ChosenFace {
    fn new(instance: FontInstance) -> Self {
        Self {
            font: instance.font(),
            instance,
        }
    }

    pub fn units_to_size(&self, size: f64) -> f64 {
        size / f64::from(self.font.units_per_em())
    }

    pub fn metrics(&self, size: f64) -> FaceMetrics {
        let metrics = self.font.metrics();
        let (ascender, descender, gap) = metrics.h_line().map_or_else(
            || (metrics.bounds.y_max, metrics.bounds.y_min, None),
            |line| (line.ascender, line.descender, Some(line.line_gap)),
        );
        let scale = self.units_to_size(size);
        FaceMetrics {
            ascent: ascender.to_f64() * scale,
            descent: -descender.to_f64() * scale,
            gap: gap.map_or(0.0, |gap| gap.to_f64() * scale),
        }
    }
}

impl ChosenFace {
    pub fn ink_bounds(&self, size: f64) -> Result<PixelRect, DrawError> {
        let bounds = self.font.metrics().bounds;
        let scale = self.units_to_size(size);
        PixelRect::from_edges(
            bounds.x_min.to_f64() * scale,
            -bounds.y_max.to_f64() * scale,
            bounds.x_max.to_f64() * scale,
            -bounds.y_min.to_f64() * scale,
        )
    }
}

impl<'a> StyleFaces<'a> {
    fn new(fonts: &FontSet, attributes: &'a TextAttributes) -> Self {
        let fallback = fonts.fallback(&families(attributes), attributes.style);
        Self {
            attributes,
            features: features_of(attributes),
            faces: fallback.into_iter().map(ChosenFace::new).collect(),
        }
    }

    fn face_mapping(
        &mut self,
        fonts: &FontSet,
        character: Option<char>,
    ) -> Result<usize, TextError> {
        let Some(character) = character else {
            return self.first_face();
        };
        if let Some(mapping) = (self.faces.iter()).position(|face| face.instance.maps(character)) {
            return Ok(mapping);
        }
        match fonts.face_for(character, &families(self.attributes), self.attributes.style) {
            Some(instance) => {
                self.faces.push(ChosenFace::new(instance));
                Ok(self.faces.len() - 1)
            }
            None => self.first_face(),
        }
    }

    fn first_face(&self) -> Result<usize, TextError> {
        match self.faces.first() {
            Some(_) => Ok(0),
            None => Err(TextError::NoFace {
                families: self.attributes.families.clone(),
            }),
        }
    }

    pub fn size(&self) -> f64 {
        self.attributes.size.get()
    }

    pub fn letter_spacing(&self) -> f64 {
        self.attributes.letter_spacing.get()
    }

    pub fn features(&self) -> &[Feature] {
        &self.features
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct StyleIndex(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FaceKey {
    style: StyleIndex,
    face: usize,
}

impl FaceKey {
    pub fn style(self) -> StyleIndex {
        self.style
    }
}

pub(crate) struct StyleTable<'a> {
    text: &'a AttributedText<'a>,
    styles: Vec<StyleFaces<'a>>,
}

impl<'a> StyleTable<'a> {
    pub const BASE: StyleIndex = StyleIndex(0);

    pub fn new(fonts: &FontSet, text: &'a AttributedText<'a>) -> Self {
        Self {
            text,
            styles: (text.styles())
                .map(|attributes| StyleFaces::new(fonts, attributes))
                .collect(),
        }
    }

    pub fn style_at(&self, offset: usize) -> StyleIndex {
        StyleIndex(self.text.style_at(offset))
    }

    pub fn style(&self, StyleIndex(style): StyleIndex) -> &StyleFaces<'a> {
        &self.styles[style]
    }

    pub fn face(&self, key: FaceKey) -> &ChosenFace {
        &self.style(key.style).faces[key.face]
    }

    pub fn face_mapping(
        &mut self,
        fonts: &FontSet,
        style: StyleIndex,
        character: Option<char>,
    ) -> Result<FaceKey, TextError> {
        let StyleIndex(index) = style;
        let face = self.styles[index].face_mapping(fonts, character)?;
        Ok(FaceKey { style, face })
    }

    pub fn first_face(&self, style: StyleIndex) -> Result<FaceKey, TextError> {
        let face = self.style(style).first_face()?;
        Ok(FaceKey { style, face })
    }
}

fn families(attributes: &TextAttributes) -> Vec<&str> {
    attributes.families.iter().map(String::as_str).collect()
}
