// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::tests::{PROBE, TestError, probe_fonts};
use lavashell_draw::{GlyphMaskKind, GlyphMaskPixels, PositiveScalar, SubpixelOrigin};
use lavashell_draw_fonts::{FaceStyle, FaceWeight};

fn probe_instance(weight: FaceWeight) -> Result<FontInstance, TestError> {
    let style = FaceStyle {
        weight,
        ..FaceStyle::default()
    };
    let fallback = probe_fonts()?.fallback(&[PROBE], style);
    fallback
        .into_iter()
        .next()
        .ok_or(TestError::Missing("probe face"))
}

fn grayscale_key(
    face: GlyphFaceId,
    instance: &FontInstance,
    character: char,
) -> Result<GlyphMaskKey, TestError> {
    let glyph = (instance.font().charmap().map_unicode(character))
        .ok_or(TestError::Missing("glyph of the character"))?;
    Ok(GlyphMaskKey {
        face,
        glyph: glyph.to_u32(),
        size: PositiveScalar::new(20.0)?,
        subpixel: SubpixelOrigin::Zero,
        kind: GlyphMaskKind::Grayscale,
    })
}

fn run_fonts_of(instance: &FontInstance) -> Result<(GlyphFaceId, RunFonts), TestError> {
    let face = GlyphFaces::default().id_of(instance)?;
    Ok((*face, RunFonts::new(vec![(face, instance.font())])))
}

#[test]
fn a_glyph_on_the_baseline_rasterises_into_a_mask_that_ends_at_the_baseline()
-> Result<(), TestError> {
    let instance = probe_instance(FaceWeight::NORMAL)?;
    let (face, fonts) = run_fonts_of(&instance)?;
    let mask = fonts
        .rasterize(&grayscale_key(face, &instance, 'H')?)?
        .ok_or(TestError::Missing("mask of the glyph"))?;
    let height = i32::try_from(mask.extent().height())?;
    assert!(mask.top() < 0);
    assert_eq!(mask.top() + height, 0);
    let GlyphMaskPixels::R8(pixels) = mask.pixels() else {
        return Err(TestError::Missing("grayscale pixels"));
    };
    assert!(pixels.contains(&255) && pixels.contains(&0));
    Ok(())
}

#[test]
fn a_space_has_no_mask() -> Result<(), TestError> {
    let instance = probe_instance(FaceWeight::NORMAL)?;
    let (face, fonts) = run_fonts_of(&instance)?;
    assert_eq!(
        fonts.rasterize(&grayscale_key(face, &instance, ' ')?)?,
        None
    );
    Ok(())
}

#[test]
fn an_instance_keeps_its_face_id_and_another_location_gets_another() -> Result<(), TestError> {
    let faces = GlyphFaces::default();
    let normal = probe_instance(FaceWeight::NORMAL)?;
    let bold = probe_instance(FaceWeight::BOLD)?;
    let normal_id = faces.id_of(&normal)?;
    assert_eq!(faces.id_of(&normal)?, normal_id);
    assert_ne!(faces.id_of(&bold)?, normal_id);
    Ok(())
}

#[test]
fn a_live_face_keeps_its_id_across_idle_frames_and_drops_when_unreferenced() -> Result<(), TestError>
{
    let faces = GlyphFaces::default();
    let normal = probe_instance(FaceWeight::NORMAL)?;
    let retained = faces.id_of(&normal)?;
    let first = *retained;
    faces.start_frame();
    faces.start_frame();
    faces.start_frame();
    assert_eq!(*faces.id_of(&normal)?, first);
    drop(retained);
    faces.start_frame();
    assert_ne!(*faces.id_of(&normal)?, first);
    Ok(())
}

#[test]
fn a_face_the_run_does_not_hold_fails_to_rasterise() -> Result<(), TestError> {
    let (_face, fonts) = run_fonts_of(&probe_instance(FaceWeight::NORMAL)?)?;
    let key = GlyphMaskKey {
        face: GlyphFaceId::next().ok_or(TestError::Missing("face id"))?,
        glyph: 1,
        size: PositiveScalar::new(20.0)?,
        subpixel: SubpixelOrigin::Zero,
        kind: GlyphMaskKind::Grayscale,
    };
    assert!(fonts.rasterize(&key).is_err());
    Ok(())
}
