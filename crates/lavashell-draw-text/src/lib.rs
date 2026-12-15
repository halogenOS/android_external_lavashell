// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod attributes;
mod bitmap_glyph;
mod breaking;
mod cache;
mod color_glyph;
mod error;
mod faces;
mod glyph_masks;
mod layers;
mod paragraph;
mod placement;
mod segments;
mod shaping;
mod style;

pub use attributes::{AttributedText, FeatureSetting, FeatureTag, TextAttributes};
pub use cache::ParagraphCache;
pub use color_glyph::ColorGlyphDrawing;
pub use error::{
    BitmapGlyphError, ColorGlyphError, GlyphMaskError, MisplacedSpan, SpanFault, TextError,
};
pub use glyph_masks::GlyphFaces;
pub use layers::{CrossfadedText, TextLayers};
pub use paragraph::{Caret, Cluster, GlyphLayer, Line, Paragraph, ParagraphGlyphs};
pub use style::{Direction, HorizontalAlignment, ParagraphStyle};

#[cfg(test)]
mod pinned_font_tests;
#[cfg(test)]
mod tests;
