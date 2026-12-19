// SPDX-License-Identifier: GPL-3.0-only
mod consolidation;
mod consolidation_cache;
mod format_table;
mod lazy_eviction;
mod optional_masks;
mod resident_handle;
mod shelf_packing;
mod slab_rollback;

use super::*;
use crate::DrawError;
use crate::geometry::PixelExtent;
use crate::glyph::{GlyphFaceId, GlyphMaskKind, SubpixelOrigin};
use crate::scalar::PositiveScalar;

#[derive(Debug, thiserror::Error)]
enum AtlasTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("the test has no {0}")]
    Missing(&'static str),
}

struct Device {
    largest_image_side: u32,
    frames: FramesInFlight,
    spare_memory_bytes: Option<u64>,
}

impl Device {
    fn drawing(&mut self, drawing: u64, first_unfinished: u64) -> Result<(), DrawError> {
        self.frames = FramesInFlight::new(drawing, first_unfinished)?;
        Ok(())
    }
}

impl GlyphAtlasHost for Device {
    fn largest_image_side(&self) -> u32 {
        self.largest_image_side
    }

    fn frames_in_flight(&self) -> FramesInFlight {
        self.frames
    }

    fn spare_memory_bytes(&self) -> Option<u64> {
        self.spare_memory_bytes
    }
}

fn device(largest_image_side: u32, spare_gray_pages: u64) -> Device {
    Device {
        largest_image_side,
        frames: FramesInFlight::default(),
        spare_memory_bytes: Some(spare_gray_pages * u64::from(largest_image_side).pow(2)),
    }
}

fn roomy_atlas(page_side: u32) -> GlyphAtlas {
    GlyphAtlas::new(&device(page_side, 64))
}

fn face() -> Result<GlyphFaceId, AtlasTestFailure> {
    GlyphFaceId::next().ok_or(AtlasTestFailure::Missing("face id"))
}

fn key(face: GlyphFaceId, glyph: u32, kind: GlyphMaskKind) -> Result<GlyphMaskKey, DrawError> {
    Ok(GlyphMaskKey {
        face,
        glyph,
        size: PositiveScalar::new(12.0)?,
        subpixel: SubpixelOrigin::Zero,
        kind,
    })
}

fn gray(width: u32, height: u32) -> Result<GlyphMask, DrawError> {
    let extent = PixelExtent::new(width, height)?;
    GlyphMask::new(
        0,
        0,
        extent,
        GlyphMaskPixels::R8(vec![255; extent.pixel_count()]),
    )
}

fn uploaded(placement: AtlasPlacement) -> Option<AtlasSlot> {
    match placement {
        AtlasPlacement::Uploaded(slot) => Some(slot),
        AtlasPlacement::Resident(_) | AtlasPlacement::LargerThanAPage => None,
    }
}

fn overlaps(one: AtlasSlot, other: AtlasSlot) -> bool {
    one.format == other.format
        && one.page == other.page
        && one.left < other.left + other.width
        && other.left < one.left + one.width
        && one.top < other.top + other.height
        && other.top < one.top + one.height
}

#[test]
fn a_mask_uploads_once_and_stays_resident_under_its_key() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut atlas = roomy_atlas(64);
    let first = atlas.place(key(face, 1, GlyphMaskKind::Grayscale)?, &gray(8, 10)?);
    let again = atlas.place(key(face, 1, GlyphMaskKind::Grayscale)?, &gray(8, 10)?);
    let slot = uploaded(first).ok_or(AtlasTestFailure::Missing("uploaded slot"))?;
    assert_eq!(again, AtlasPlacement::Resident(slot));
    Ok(())
}

#[test]
fn a_resident_mask_is_found_by_its_key_with_the_offset_of_its_mask() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let mut atlas = roomy_atlas(64);
    let (placed, unknown) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
    );
    let extent = PixelExtent::new(3, 4)?;
    let below_and_left = GlyphMask::new(-1, -3, extent, GlyphMaskPixels::R8(vec![9; 12]))?;
    let slot = uploaded(atlas.place(placed, &below_and_left))
        .ok_or(AtlasTestFailure::Missing("uploaded slot"))?;
    assert_eq!([slot.mask_left, slot.mask_top], [-1, -3]);
    assert_eq!(atlas.resident(&placed), Some(slot));
    assert_eq!(atlas.resident(&unknown), None);
    Ok(())
}

#[test]
fn a_mask_of_a_committed_frame_stays_resident_in_later_frames() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let device = device(64, 64);
    let mut atlas = GlyphAtlas::new(&device);
    let mask = key(face, 1, GlyphMaskKind::Grayscale)?;
    let slot = uploaded(atlas.place(mask, &gray(8, 10)?))
        .ok_or(AtlasTestFailure::Missing("uploaded slot"))?;
    atlas.commit_frame();
    atlas.start_frame(&device);
    assert_eq!(
        atlas.place(mask, &gray(8, 10)?),
        AtlasPlacement::Resident(slot)
    );
    Ok(())
}

#[test]
fn a_mask_of_a_frame_never_committed_uploads_again_into_its_slot() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let device = device(64, 64);
    let mut atlas = GlyphAtlas::new(&device);
    let mask = key(face, 1, GlyphMaskKind::Grayscale)?;
    let slot = uploaded(atlas.place(mask, &gray(8, 10)?))
        .ok_or(AtlasTestFailure::Missing("uploaded slot"))?;
    atlas.start_frame(&device);
    assert_eq!(atlas.resident(&mask), None);
    assert_eq!(
        atlas.place(mask, &gray(8, 10)?),
        AtlasPlacement::Uploaded(slot)
    );
    assert_eq!(atlas.resident(&mask), Some(slot));
    Ok(())
}

#[test]
fn a_mask_goes_onto_the_lowest_shelf_with_room_for_it() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut atlas = roomy_atlas(64);
    let mut place = |glyph: u32, width: u32, height: u32| -> Result<AtlasSlot, AtlasTestFailure> {
        let placement = atlas.place(
            key(face, glyph, GlyphMaskKind::Grayscale)?,
            &gray(width, height)?,
        );
        uploaded(placement).ok_or(AtlasTestFailure::Missing("uploaded slot"))
    };
    let tall = place(1, 48, 20)?;
    let low = place(2, 20, 10)?;
    assert_eq!((low.page, low.top), (tall.page, tall.height));
    let small = place(3, 6, 8)?;
    assert_eq!((small.page, small.top), (low.page, low.top));
    Ok(())
}

#[test]
fn masks_that_fill_a_page_spread_over_pages_without_overlapping() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut atlas = roomy_atlas(32);
    let mut slots = Vec::new();
    for glyph in 0..20 {
        let placement = atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &gray(10, 12)?);
        slots.extend(uploaded(placement));
    }
    assert_eq!(slots.len(), 20);
    assert!(atlas.page_count(AtlasFormat::R8) > 1);
    for (index, slot) in slots.iter().enumerate() {
        let side =
            (atlas.page_side(slot.format, slot.page)).ok_or(AtlasTestFailure::Missing("page"))?;
        assert!(slot.left + slot.width <= side && slot.top + slot.height <= side);
        assert_eq!(slot.page_side, side);
        assert!(
            !slots[index + 1..]
                .iter()
                .any(|other| overlaps(*slot, *other))
        );
    }
    Ok(())
}

#[test]
fn subpixel_masks_go_to_pages_of_their_own_format() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut atlas = roomy_atlas(32);
    let extent = PixelExtent::new(4, 4)?;
    let subpixel = GlyphMask::new(0, 0, extent, GlyphMaskPixels::Rgba8(vec![[255; 4]; 16]))?;
    let placed = atlas.place(key(face, 1, GlyphMaskKind::SubpixelRgb)?, &subpixel);
    assert_eq!(
        uploaded(placed).map(|slot| slot.format),
        Some(AtlasFormat::Rgba8)
    );
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    Ok(())
}

#[test]
fn the_largest_image_side_of_the_device_caps_the_page_side() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    for (largest_image_side, fits) in [(16, false), (32, true)] {
        let mut atlas = roomy_atlas(largest_image_side);
        let placed = atlas.place(key(face, 1, GlyphMaskKind::Grayscale)?, &gray(17, 4)?);
        assert_eq!(
            placed != AtlasPlacement::LargerThanAPage,
            fits,
            "{largest_image_side}"
        );
    }
    Ok(())
}

#[test]
fn a_slot_is_not_reused_while_a_frame_in_flight_can_read_it() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut device = device(16, 1);
    let mut atlas = GlyphAtlas::new(&device);
    let idle = key(face, 1, GlyphMaskKind::Grayscale)?;
    let used = key(face, 2, GlyphMaskKind::Grayscale)?;
    let next = key(face, 3, GlyphMaskKind::Grayscale)?;
    let idle_slot =
        uploaded(atlas.place(idle, &gray(16, 8)?)).ok_or(AtlasTestFailure::Missing("idle slot"))?;
    let used_slot =
        uploaded(atlas.place(used, &gray(16, 8)?)).ok_or(AtlasTestFailure::Missing("used slot"))?;
    atlas.commit_frame();
    device.spare_memory_bytes = Some(0);
    for frame in 1..3 {
        device.drawing(frame, 0)?;
        atlas.start_frame(&device);
        assert_eq!(
            atlas.place(used, &gray(16, 8)?),
            AtlasPlacement::Resident(used_slot)
        );
        let placed = uploaded(atlas.place(next, &gray(8, 8)?))
            .ok_or(AtlasTestFailure::Missing("uploaded slot"))?;
        assert_eq!(placed.page, 1);
        assert_eq!(placed.page_side, 16);
        assert_eq!(atlas.resident(&idle), Some(idle_slot));
    }
    device.drawing(3, 1)?;
    atlas.start_frame(&device);
    assert_eq!(
        atlas.place(used, &gray(16, 8)?),
        AtlasPlacement::Resident(used_slot)
    );
    let reused = uploaded(atlas.place(next, &gray(8, 8)?))
        .ok_or(AtlasTestFailure::Missing("reused slot"))?;
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(
        (reused.page, reused.left, reused.top),
        (idle_slot.page, idle_slot.left, idle_slot.top)
    );
    Ok(())
}

#[test]
fn a_cell_a_submitted_frame_still_reads_is_not_reused_after_frames_that_failed()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut device = device(16, 1);
    let mut atlas = GlyphAtlas::new(&device);
    let submitted = key(face, 1, GlyphMaskKind::Grayscale)?;
    let shown_every_frame = key(face, 2, GlyphMaskKind::Grayscale)?;
    let later = key(face, 3, GlyphMaskKind::Grayscale)?;
    let submitted_slot = uploaded(atlas.place(submitted, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("submitted slot"))?;
    let shown_slot = uploaded(atlas.place(shown_every_frame, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("shown slot"))?;
    atlas.commit_frame();
    device.spare_memory_bytes = Some(0);
    device.drawing(1, 0)?;
    for _failed_frame in 0..2 {
        atlas.start_frame(&device);
        assert_eq!(
            atlas.place(shown_every_frame, &gray(16, 8)?),
            AtlasPlacement::Resident(shown_slot)
        );
    }
    atlas.start_frame(&device);
    assert_eq!(
        atlas.place(shown_every_frame, &gray(16, 8)?),
        AtlasPlacement::Resident(shown_slot)
    );
    let later_slot = uploaded(atlas.place(later, &gray(16, 8)?))
        .ok_or(AtlasTestFailure::Missing("later slot"))?;
    assert_ne!(later_slot.page, submitted_slot.page);
    assert_eq!(later_slot.page_side, 16);
    assert_eq!(atlas.resident(&submitted), Some(submitted_slot));
    Ok(())
}

#[test]
fn a_failed_frame_leaves_residency_as_the_last_submitted_frame_left_it()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut device = device(16, 2);
    let mut atlas = GlyphAtlas::new(&device);
    let (kept, also_kept, evicting, also_evicting) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let kept_slot = uploaded(atlas.place(kept, &gray(16, 16)?));
    let also_kept_slot = uploaded(atlas.place(also_kept, &gray(16, 16)?));
    atlas.commit_frame();
    device.spare_memory_bytes = Some(0);
    device.drawing(1, 1)?;
    atlas.start_frame(&device);
    assert!(uploaded(atlas.place(evicting, &gray(16, 16)?)).is_some());
    assert!(uploaded(atlas.place(also_evicting, &gray(16, 16)?)).is_some());
    assert_eq!(
        (atlas.resident(&kept), atlas.resident(&also_kept)),
        (None, None)
    );
    atlas.start_frame(&device);
    assert_eq!(atlas.resident(&evicting), None);
    assert_eq!(atlas.resident(&also_evicting), None);
    assert_eq!(atlas.resident(&kept), kept_slot);
    assert_eq!(atlas.resident(&also_kept), also_kept_slot);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
    Ok(())
}

#[test]
fn a_page_made_in_a_failed_frame_is_gone_after_it() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut device = device(16, 2);
    let mut atlas = GlyphAtlas::new(&device);
    let (submitted, failed) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
    );
    let submitted_slot = uploaded(atlas.place(submitted, &gray(16, 16)?));
    atlas.commit_frame();
    device.drawing(1, 0)?;
    atlas.start_frame(&device);
    assert!(uploaded(atlas.place(failed, &gray(16, 16)?)).is_some());
    assert_eq!(atlas.page_count(AtlasFormat::R8), 2);
    atlas.start_frame(&device);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.resident(&failed), None);
    assert_eq!(atlas.resident(&submitted), submitted_slot);
    Ok(())
}

#[test]
fn pages_grow_for_a_large_working_set_and_shrink_back_when_it_falls() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let mut device = device(16, 8);
    let mut atlas = GlyphAtlas::new(&device);
    for glyph in 0..6 {
        assert!(
            uploaded(atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &gray(16, 16)?))
                .is_some()
        );
    }
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 6);
    let mut pages_at_frame_start = Vec::new();
    for frame in 1..4 {
        device.drawing(frame, frame)?;
        atlas.start_frame(&device);
        pages_at_frame_start.push(atlas.page_count(AtlasFormat::R8));
        assert!(matches!(
            atlas.place(key(face, 0, GlyphMaskKind::Grayscale)?, &gray(16, 16)?),
            AtlasPlacement::Resident(_)
        ));
        atlas.commit_frame();
    }
    assert_eq!(pages_at_frame_start, [6, 1, 1]);
    Ok(())
}

#[test]
fn a_failed_frame_drops_no_page() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut device = device(16, 8);
    let mut atlas = GlyphAtlas::new(&device);
    for glyph in 0..3 {
        assert!(
            uploaded(atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &gray(16, 16)?))
                .is_some()
        );
    }
    atlas.commit_frame();
    for frame in 1..3 {
        device.drawing(frame, frame)?;
        atlas.start_frame(&device);
        assert!(matches!(
            atlas.place(key(face, 0, GlyphMaskKind::Grayscale)?, &gray(16, 16)?),
            AtlasPlacement::Resident(_)
        ));
    }
    assert_eq!(atlas.page_count(AtlasFormat::R8), 3);
    Ok(())
}

fn page_sides(atlas: &GlyphAtlas) -> Vec<u32> {
    (0..atlas.page_count(AtlasFormat::R8))
        .filter_map(|page| atlas.page_side(AtlasFormat::R8, page))
        .collect()
}

fn place_glyphs(
    atlas: &mut GlyphAtlas,
    face: GlyphFaceId,
    glyphs: std::ops::Range<u32>,
) -> Result<(), AtlasTestFailure> {
    for glyph in glyphs {
        assert!(
            uploaded(atlas.place(
                key(face, glyph, GlyphMaskKind::Grayscale)?,
                &gray(TEXT_GLYPH_WIDTH, TEXT_GLYPH_HEIGHT)?,
            ))
            .is_some()
        );
    }
    Ok(())
}

const TEXT_GLYPH_WIDTH: u32 = 10;
const TEXT_GLYPH_HEIGHT: u32 = 14;
const GLYPHS_ON_A_SCREEN_OF_TEXT: u32 = 400;

#[test]
fn the_glyphs_of_a_screen_of_text_share_one_page_and_a_larger_working_set_gets_larger_pages()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let largest_image_side = 4096;
    let mut atlas = GlyphAtlas::new(&device(largest_image_side, 1));
    place_glyphs(&mut atlas, face, 0..GLYPHS_ON_A_SCREEN_OF_TEXT)?;
    let screen = page_sides(&atlas);
    assert_eq!(screen.len(), 1, "{screen:?}");
    place_glyphs(&mut atlas, face, GLYPHS_ON_A_SCREEN_OF_TEXT..4000)?;
    let many = page_sides(&atlas);
    assert!(
        many.iter().all(|&side| side < largest_image_side),
        "{many:?}"
    );
    assert!(
        many.iter()
            .any(|&side| screen.iter().all(|&first| side > first)),
        "{many:?}"
    );
    Ok(())
}

#[test]
fn an_atlas_on_a_device_without_a_memory_budget_puts_the_glyphs_of_a_screen_of_text_on_one_page()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut atlas = GlyphAtlas::new(&Device {
        largest_image_side: 4096,
        frames: FramesInFlight::default(),
        spare_memory_bytes: None,
    });
    place_glyphs(&mut atlas, face, 0..GLYPHS_ON_A_SCREEN_OF_TEXT)?;
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    Ok(())
}

#[test]
fn a_device_with_little_spare_memory_gets_a_page_that_fits_it() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let spare_memory_bytes = 40 * 40;
    let mut atlas = GlyphAtlas::new(&Device {
        largest_image_side: 4096,
        frames: FramesInFlight::default(),
        spare_memory_bytes: Some(spare_memory_bytes),
    });
    let placed = atlas.place(key(face, 0, GlyphMaskKind::Grayscale)?, &gray(8, 8)?);
    let slot = uploaded(placed).ok_or(AtlasTestFailure::Missing("uploaded slot"))?;
    assert!(slot.page_side >= 8, "{}", slot.page_side);
    assert!(
        u64::from(slot.page_side).pow(2) <= spare_memory_bytes,
        "{}",
        slot.page_side
    );
    Ok(())
}
