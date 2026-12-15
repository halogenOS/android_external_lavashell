// SPDX-License-Identifier: GPL-3.0-only
use super::{DualSourceBlending, VulkanTestFailure, on_test_device, parity_on, record};
use lavashell_draw::{
    FiniteScalar, FrameSession, GlyphMaskKind, GlyphPositioning, OutputColorSpace, PixelExtent,
    PositiveScalar, WorkingColor,
};
use lavashell_draw_fonts::{FaceStyle, FontFace, FontSet, SystemFonts};
use lavashell_draw_text::{
    AttributedText, Direction, GlyphFaces, HorizontalAlignment, Paragraph, ParagraphGlyphs,
    ParagraphStyle, TextAttributes, TextLayers,
};
use lavashell_test_draw_reference::encode_png;
use lavashell_test_fixtures::bitmap_glyph_fonts::{
    bitmap_character, cbdt_font_file, four_by_two_bitmap, sbix_font_file,
};
use std::collections::BTreeMap;
use std::sync::Arc;

const COLOR_GLYPH_FONT: &str = "LAVASHELL_TEST_COLOR_GLYPH_FONT";
const COLOR_GLYPH_FAMILY: &str = "color glyphs";

fn color_glyph_face() -> Result<FontFace, VulkanTestFailure> {
    let path = (std::env::var_os(COLOR_GLYPH_FONT))
        .ok_or(VulkanTestFailure::UnsetFontVariable(COLOR_GLYPH_FONT))?;
    Ok(FontFace::new(std::fs::read(path)?, 0)?)
}

fn glyphs_of(face: FontFace, text: &str, size: f64) -> Result<ParagraphGlyphs, VulkanTestFailure> {
    let attributes = TextAttributes {
        families: vec![COLOR_GLYPH_FAMILY.to_owned()],
        style: FaceStyle::default(),
        size: PositiveScalar::new(size)?,
        letter_spacing: FiniteScalar::ZERO,
        features: Vec::new(),
    };
    let style = ParagraphStyle {
        width: None,
        alignment: HorizontalAlignment::Left,
        direction: Direction::LeftToRight,
        line_height: None,
        max_lines: None,
        ellipsis: None,
    };
    let families = BTreeMap::from([(COLOR_GLYPH_FAMILY.to_owned(), vec![face])]);
    let fonts = FontSet::new(families, SystemFonts::default());
    let paragraph = Paragraph::layout(&fonts, &AttributedText::new(text, attributes), &style)?;
    let TextLayers::Single(layer) = paragraph.layers() else {
        return Err(VulkanTestFailure::CrossfadedLayout);
    };
    Ok(layer.glyphs(
        &Arc::new(GlyphFaces::default()),
        PositiveScalar::new(1.0)?,
        GlyphMaskKind::Grayscale,
        GlyphPositioning::QuarterPixel,
    )?)
}

#[test]
fn vulkan_matches_reference_on_a_line_of_colour_glyphs() -> Result<(), VulkanTestFailure> {
    let text = "AG8";
    let glyphs = glyphs_of(color_glyph_face()?, text, 26.0)?;
    assert_eq!(glyphs.colored.len(), text.chars().count());
    let foreground = WorkingColor::from_srgb_u8(236, 238, 244, 255);
    for dual_source in DualSourceBlending::ALL {
        on_test_device(dual_source, |test_device| {
            let mut session = FrameSession::default();
            let mut recorded = Ok(());
            let scene = record(&mut session, PixelExtent::new(72, 40)?, |draft| {
                draft.draw(|leaf| {
                    recorded = (glyphs.colored.iter())
                        .try_for_each(|drawing| drawing.record(foreground, leaf));
                });
            });
            recorded?;
            parity_on(test_device, scene)?
                .assert_within_bounds(&format!("colour glyphs with {dual_source:?} dual source"));
            Ok(())
        })?;
    }
    Ok(())
}

fn assert_bitmap_run_matches_reference(font_file: Vec<u8>) -> Result<(), VulkanTestFailure> {
    let text = String::from_iter([bitmap_character(); 3]);
    let glyphs = glyphs_of(FontFace::new(font_file, 0)?, &text, 40.0)?;
    assert_eq!(glyphs.bitmaps.len(), text.chars().count());
    for dual_source in DualSourceBlending::ALL {
        on_test_device(dual_source, |test_device| {
            let mut session = FrameSession::default();
            let scene = record(&mut session, PixelExtent::new(80, 48)?, |draft| {
                draft.draw(|leaf| {
                    for bitmap in &glyphs.bitmaps {
                        leaf.draw_image(bitmap.clone());
                    }
                });
            });
            parity_on(test_device, scene)?
                .assert_within_bounds(&format!("bitmap glyphs with {dual_source:?} dual source"));
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn vulkan_matches_reference_on_a_run_of_sbix_png_glyphs() -> Result<(), VulkanTestFailure> {
    let png = encode_png(&four_by_two_bitmap()?, OutputColorSpace::SrgbRgba8)?;
    assert_bitmap_run_matches_reference(sbix_font_file(*b"png ", &png))
}

#[test]
fn vulkan_matches_reference_on_a_run_of_cbdt_png_glyphs() -> Result<(), VulkanTestFailure> {
    let png = encode_png(&four_by_two_bitmap()?, OutputColorSpace::SrgbRgba8)?;
    assert_bitmap_run_matches_reference(cbdt_font_file(32, 17, &png))
}

#[test]
fn vulkan_matches_reference_on_a_run_of_cbdt_bgra_glyphs() -> Result<(), VulkanTestFailure> {
    let bgra = (0..8_u8)
        .flat_map(|index| [90, 200 - index * 20, index * 30, 255])
        .collect::<Vec<u8>>();
    assert_bitmap_run_matches_reference(cbdt_font_file(32, 1, &bgra))
}
