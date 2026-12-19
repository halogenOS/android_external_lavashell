// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn place_range_masks(
    atlas: &mut GlyphAtlas,
    face: GlyphFaceId,
    glyphs: std::ops::Range<u32>,
    side: u32,
) -> Result<(usize, usize), AtlasTestFailure> {
    let mask = gray(side, side)?;
    let mut uploaded_count = 0_usize;
    let mut resident_count = 0_usize;
    for glyph in glyphs {
        match atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &mask) {
            AtlasPlacement::Uploaded(_) => uploaded_count += 1,
            AtlasPlacement::Resident(_) => resident_count += 1,
            AtlasPlacement::LargerThanAPage => {
                return Err(AtlasTestFailure::Missing("mask fitting on a page"));
            }
        }
    }
    Ok((uploaded_count, resident_count))
}

fn r8_check(atlas: &GlyphAtlas) -> Result<ConsolidationCheck, AtlasTestFailure> {
    (*atlas.consolidation_checks.get(AtlasFormat::R8))
        .ok_or(AtlasTestFailure::Missing("cached consolidation check"))
}

#[test]
fn steady_state_two_page_atlas_reuses_consolidation_check_and_rechecks_on_budget_or_drop()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_range_masks(&mut atlas, face, 0..12, 200)?, (12, 0));
    atlas.commit_frame();
    let initial_pages = page_sides(&atlas);
    assert!(initial_pages.len() > 1, "{initial_pages:?}");

    host.spare_memory_bytes = Some(page_bytes(1024, AtlasFormat::R8) - 1);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    let first_check = r8_check(&atlas)?;
    assert_eq!(first_check.working_set_count, 12);
    assert!(first_check.uniform_last_used);
    assert_eq!(place_range_masks(&mut atlas, face, 0..12, 200)?, (0, 12));
    atlas.commit_frame();

    for frame in 2..5 {
        host.drawing(frame, frame - 1)?;
        atlas.start_frame(&host);
        let reused = r8_check(&atlas)?;
        assert_eq!(reused.generation, first_check.generation);
        assert_eq!(reused.checked_at_submitted, Some(frame - 1));
        assert_eq!(place_range_masks(&mut atlas, face, 0..12, 200)?, (0, 12));
        atlas.commit_frame();
        assert_eq!(page_sides(&atlas), initial_pages);
    }

    host.spare_memory_bytes = Some(page_bytes(1024, AtlasFormat::R8));
    host.drawing(5, 4)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    assert!(atlas.consolidation_checks.get(AtlasFormat::R8).is_none());
    assert_eq!(place_range_masks(&mut atlas, face, 0..12, 200)?, (12, 0));
    atlas.commit_frame();
    assert_eq!(page_sides(&atlas), [1024]);
    Ok(())
}

#[test]
fn shrinking_working_set_invalidates_cached_consolidation_check() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(1024, 8);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_range_masks(&mut atlas, face, 0..12, 320)?, (12, 0));
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);

    for frame in 1..4 {
        host.drawing(frame, frame - 1)?;
        atlas.start_frame(&host);
        assert_eq!(place_range_masks(&mut atlas, face, 0..12, 320)?, (0, 12));
        atlas.commit_frame();
    }
    assert!(atlas.consolidation_checks.get(AtlasFormat::R8).is_some());

    host.drawing(4, 3)?;
    atlas.start_frame(&host);
    assert_eq!(place_range_masks(&mut atlas, face, 0..4, 320)?, (0, 4));
    atlas.commit_frame();

    host.drawing(5, 4)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    assert_eq!(place_range_masks(&mut atlas, face, 0..4, 320)?, (4, 0));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    Ok(())
}

#[test]
fn waking_an_idle_resident_invalidates_cached_consolidation_check() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let mut host = device(1024, 8);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_range_masks(&mut atlas, face, 0..12, 320)?, (12, 0));
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);

    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(place_range_masks(&mut atlas, face, 0..9, 320)?, (0, 9));
    assert_eq!(place_range_masks(&mut atlas, face, 11..12, 320)?, (0, 1));
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    let idle_key = AtlasMaskKey::Glyph(key(face, 10, GlyphMaskKind::Grayscale)?);
    assert!(atlas.contains_mask(&idle_key));
    let before_wake = r8_check(&atlas)?;
    assert_eq!(before_wake.working_set_count, 10);
    assert!(before_wake.uniform_last_used);
    assert_eq!(place_range_masks(&mut atlas, face, 0..9, 320)?, (0, 9));
    assert_eq!(place_range_masks(&mut atlas, face, 11..12, 320)?, (0, 1));
    atlas.commit_frame();

    host.drawing(3, 2)?;
    atlas.start_frame(&host);
    let steady = r8_check(&atlas)?;
    assert_eq!(steady.generation, before_wake.generation);
    assert_eq!(steady.working_set_count, 10);
    assert_eq!(steady.checked_at_submitted, Some(2));
    assert_eq!(place_range_masks(&mut atlas, face, 0..9, 320)?, (0, 9));
    assert_eq!(place_range_masks(&mut atlas, face, 11..12, 320)?, (0, 1));
    assert_eq!(place_range_masks(&mut atlas, face, 10..11, 320)?, (0, 1));
    atlas.commit_frame();

    host.drawing(4, 3)?;
    atlas.start_frame(&host);
    let after_wake = r8_check(&atlas)?;
    assert_eq!(after_wake.working_set_count, 11);
    assert!(after_wake.uniform_last_used);
    assert_eq!(after_wake.checked_at_submitted, Some(3));
    assert_eq!(place_range_masks(&mut atlas, face, 0..4, 320)?, (0, 4));
    atlas.commit_frame();

    host.drawing(5, 5)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    assert_eq!(place_range_masks(&mut atlas, face, 0..4, 320)?, (4, 0));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    Ok(())
}

#[test]
fn restarting_an_uncommitted_frame_rechecks_after_changes_or_retired_frames()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_range_masks(&mut atlas, face, 0..12, 200)?, (12, 0));
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);

    host.spare_memory_bytes = Some(page_bytes(1024, AtlasFormat::R8) - 1);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    let initial = r8_check(&atlas)?;
    assert_eq!(place_range_masks(&mut atlas, face, 0..4, 200)?, (0, 4));

    atlas.start_frame(&host);
    let after_rollback = r8_check(&atlas)?;
    assert!(after_rollback.generation > initial.generation);
    assert_eq!(after_rollback.checked_at_submitted, Some(0));

    atlas.start_frame(&host);
    let skipped = r8_check(&atlas)?;
    assert_eq!(skipped.generation, after_rollback.generation);

    let mut shrinking_host = device(1024, 8);
    let mut shrinking = GlyphAtlas::new(&shrinking_host);
    assert_eq!(
        place_range_masks(&mut shrinking, face, 0..10, 320)?,
        (10, 0)
    );
    shrinking.commit_frame();
    shrinking_host.drawing(1, 0)?;
    shrinking.start_frame(&shrinking_host);
    assert_eq!(place_range_masks(&mut shrinking, face, 0..6, 320)?, (0, 6));
    shrinking.commit_frame();
    assert!(shrinking.page_count(AtlasFormat::R8) > 1);

    shrinking_host.drawing(2, 0)?;
    shrinking.start_frame(&shrinking_host);
    assert!(shrinking.page_count(AtlasFormat::R8) > 1);
    assert!(
        shrinking
            .consolidation_checks
            .get(AtlasFormat::R8)
            .is_some()
    );

    shrinking_host.drawing(2, 1)?;
    shrinking.start_frame(&shrinking_host);
    assert_eq!(shrinking.page_count(AtlasFormat::R8), 0);
    assert_eq!(place_range_masks(&mut shrinking, face, 0..6, 320)?, (6, 0));
    shrinking.commit_frame();
    assert_eq!(shrinking.page_count(AtlasFormat::R8), 1);
    Ok(())
}

#[test]
fn evicting_an_idle_resident_invalidates_cached_consolidation_check() -> Result<(), AtlasTestFailure>
{
    let face = face()?;
    let mut host = device(2048, 2);
    host.spare_memory_bytes = Some(2 * page_bytes(1024, AtlasFormat::R8));
    let mut atlas = GlyphAtlas::new(&host);

    let key0 = key(face, 0, GlyphMaskKind::Grayscale)?;
    let key1 = key(face, 1, GlyphMaskKind::Grayscale)?;
    let key2 = key(face, 2, GlyphMaskKind::Grayscale)?;
    let key3 = key(face, 3, GlyphMaskKind::Grayscale)?;
    let mask_big = gray(600, 600)?;
    let mask_small = gray(200, 200)?;

    assert!(uploaded(atlas.place(key0, &mask_big)).is_some());
    let slot1 = uploaded(atlas.place(key1, &mask_big))
        .ok_or(AtlasTestFailure::Missing("evictable slot"))?;
    assert!(uploaded(atlas.place(key2, &mask_small)).is_some());
    atlas.commit_frame();
    assert_eq!(page_sides(&atlas), [1024, 1024]);

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert!(matches!(
        atlas.place(key0, &mask_big),
        AtlasPlacement::Resident(_)
    ));
    assert!(matches!(
        atlas.place(key2, &mask_small),
        AtlasPlacement::Resident(_)
    ));
    atlas.commit_frame();

    host.drawing(2, 1)?;
    atlas.start_frame(&host);
    let before_eviction = r8_check(&atlas)?;
    assert_eq!(before_eviction.working_set_count, 2);
    assert!(matches!(
        atlas.place(key0, &mask_big),
        AtlasPlacement::Resident(_)
    ));
    assert!(matches!(
        atlas.place(key2, &mask_small),
        AtlasPlacement::Resident(_)
    ));
    let slot3 = uploaded(atlas.place(key3, &mask_big))
        .ok_or(AtlasTestFailure::Missing("replacement slot"))?;
    assert_eq!(
        (slot3.page, slot3.left, slot3.top),
        (slot1.page, slot1.left, slot1.top)
    );
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(key1)));
    assert_eq!(page_sides(&atlas), [1024, 1024]);
    atlas.commit_frame();

    host.drawing(3, 2)?;
    atlas.start_frame(&host);
    let after_eviction = r8_check(&atlas)?;
    assert!(after_eviction.generation > before_eviction.generation);
    assert_eq!(after_eviction.working_set_count, 3);
    assert!(matches!(
        atlas.place(key0, &mask_big),
        AtlasPlacement::Resident(_)
    ));
    assert!(matches!(
        atlas.place(key2, &mask_small),
        AtlasPlacement::Resident(_)
    ));
    assert!(matches!(
        atlas.place(key3, &mask_big),
        AtlasPlacement::Resident(_)
    ));
    atlas.commit_frame();

    host.drawing(4, 3)?;
    atlas.start_frame(&host);
    let steady = r8_check(&atlas)?;
    assert_eq!(steady.generation, after_eviction.generation);
    assert_eq!(steady.checked_at_submitted, Some(3));
    assert!(matches!(
        atlas.place(key0, &mask_big),
        AtlasPlacement::Resident(_)
    ));
    assert!(matches!(
        atlas.place(key2, &mask_small),
        AtlasPlacement::Resident(_)
    ));
    assert!(matches!(
        atlas.place(key3, &mask_big),
        AtlasPlacement::Resident(_)
    ));
    atlas.commit_frame();

    host.spare_memory_bytes = Some(page_bytes(2048, AtlasFormat::R8));
    host.drawing(5, 4)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    assert!(uploaded(atlas.place(key0, &mask_big)).is_some());
    assert!(uploaded(atlas.place(key2, &mask_small)).is_some());
    assert!(uploaded(atlas.place(key3, &mask_big)).is_some());
    atlas.commit_frame();
    assert_eq!(page_sides(&atlas), [2048]);
    Ok(())
}

#[test]
fn non_uniform_last_used_rechecks_until_uniform_and_consolidates_when_old_frames_retire()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(1024, 8);
    let mut atlas = GlyphAtlas::new(&host);

    assert_eq!(place_range_masks(&mut atlas, face, 0..10, 320)?, (10, 0));
    atlas.commit_frame();

    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(place_range_masks(&mut atlas, face, 0..6, 320)?, (0, 6));
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);

    host.drawing(2, 0)?;
    atlas.start_frame(&host);
    let mixed = r8_check(&atlas)?;
    assert_eq!(mixed.working_set_count, 10);
    assert!(!mixed.uniform_last_used);
    assert_eq!(place_range_masks(&mut atlas, face, 0..10, 320)?, (0, 10));
    atlas.commit_frame();

    host.drawing(3, 0)?;
    atlas.start_frame(&host);
    let now_uniform = r8_check(&atlas)?;
    assert_eq!(now_uniform.working_set_count, 10);
    assert!(now_uniform.uniform_last_used);
    assert_eq!(now_uniform.checked_at_submitted, Some(2));
    assert_eq!(place_range_masks(&mut atlas, face, 0..10, 320)?, (0, 10));
    atlas.commit_frame();

    host.drawing(4, 1)?;
    atlas.start_frame(&host);
    let skipped = r8_check(&atlas)?;
    assert_eq!(skipped.generation, now_uniform.generation);
    assert_eq!(skipped.checked_at_submitted, Some(3));
    assert_eq!(skipped.first_unfinished, 1);
    assert!(skipped.uniform_last_used);
    assert_eq!(place_range_masks(&mut atlas, face, 0..6, 320)?, (0, 6));
    atlas.commit_frame();

    host.drawing(5, 3)?;
    atlas.start_frame(&host);
    let split = r8_check(&atlas)?;
    assert_eq!(split.working_set_count, 10);
    assert!(!split.uniform_last_used);
    assert_eq!(place_range_masks(&mut atlas, face, 0..6, 320)?, (0, 6));
    atlas.commit_frame();

    host.drawing(6, 4)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    assert_eq!(place_range_masks(&mut atlas, face, 0..6, 320)?, (6, 0));
    atlas.commit_frame();
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    Ok(())
}
