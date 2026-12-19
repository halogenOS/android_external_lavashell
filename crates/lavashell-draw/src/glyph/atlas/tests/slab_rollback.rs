// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::collections::HashSet;

fn assert_slab_consistent(atlas: &GlyphAtlas) {
    assert_eq!(atlas.residents.len(), atlas.resident_keys.len());
    let mut seen_live = HashSet::new();
    for (mask_key, &index) in &atlas.slots {
        assert!(seen_live.insert(index), "duplicate live slab index {index}");
        let entry = atlas.residents.get(index).and_then(Option::as_ref);
        assert!(entry.is_some(), "dangling slab index {index}");
        let stored_key = atlas.resident_keys.get(index).and_then(Option::as_ref);
        assert_eq!(stored_key, Some(mask_key));
    }
    let live_in_slab = atlas.residents.iter().flatten().count();
    assert_eq!(live_in_slab, atlas.slots.len());
    let live_keys_in_slab = atlas.resident_keys.iter().flatten().count();
    assert_eq!(live_keys_in_slab, atlas.slots.len());

    let mut seen_free = HashSet::new();
    for &index in &atlas.free_residents {
        assert!(seen_free.insert(index), "duplicate free slab index {index}");
        assert!(
            atlas.residents.get(index).is_some_and(Option::is_none),
            "free slab index {index} still occupied"
        );
        assert!(
            atlas.resident_keys.get(index).is_some_and(Option::is_none),
            "free slab key index {index} still occupied"
        );
    }
    assert_eq!(
        atlas.slots.len() + atlas.free_residents.len(),
        atlas.residents.len()
    );

    let mut by_use_count = 0_usize;
    for (format, by_use) in atlas.by_last_use.iter() {
        for (&order, &cell) in by_use {
            by_use_count += 1;
            let entry = atlas.residents.get(cell.resident).and_then(Option::as_ref);
            assert!(
                entry.is_some(),
                "by_last_use references empty slab index {}",
                cell.resident
            );
            if let Some(entry) = entry {
                assert_eq!(entry.mask.slot.format, format);
                assert_eq!(entry.mask.room, cell.room);
                assert_eq!(entry.mask.slot.page, order.page);
                assert_eq!(entry.mask.slot.top, order.top);
                assert_eq!(entry.mask.slot.left, order.left);
                assert!(order.last_used <= entry.mask.last_used);
            }
        }
    }
    assert_eq!(by_use_count, atlas.slots.len());
}

#[test]
fn rollback_via_start_frame_after_eviction_and_placement_restores_slab_and_order()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, second, third, fourth, fifth) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
        key(face, 5, GlyphMaskKind::Grayscale)?,
    );
    let half = gray(16, 8)?;
    let first_slot =
        uploaded(atlas.place(first, &half)).ok_or(AtlasTestFailure::Missing("first slot"))?;
    let second_slot =
        uploaded(atlas.place(second, &half)).ok_or(AtlasTestFailure::Missing("second slot"))?;
    atlas.commit_frame();
    assert_slab_consistent(&atlas);

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&second), Some(second_slot));
    atlas.commit_frame();
    assert_slab_consistent(&atlas);

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    assert!(uploaded(atlas.place(third, &half)).is_some());
    assert!(uploaded(atlas.place(fourth, &half)).is_some());
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(first)));
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(second)));

    atlas.start_frame(&host);
    assert_slab_consistent(&atlas);
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(third)));
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(fourth)));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(first)));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(second)));

    let fifth_slot =
        uploaded(atlas.place(fifth, &half)).ok_or(AtlasTestFailure::Missing("fifth slot"))?;
    assert_eq!(
        (fifth_slot.page, fifth_slot.left, fifth_slot.top),
        (first_slot.page, first_slot.left, first_slot.top)
    );
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(first)));
    assert_eq!(atlas.resident(&second), Some(second_slot));
    atlas.commit_frame();
    assert_slab_consistent(&atlas);
    Ok(())
}

#[test]
fn rollback_after_evicting_and_reinserting_same_key_restores_original_slot_and_slab()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, second, third) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
    );
    let half = gray(16, 8)?;
    let first_slot =
        uploaded(atlas.place(first, &half)).ok_or(AtlasTestFailure::Missing("first slot"))?;
    let second_slot =
        uploaded(atlas.place(second, &half)).ok_or(AtlasTestFailure::Missing("second slot"))?;
    atlas.commit_frame();
    assert_slab_consistent(&atlas);

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 1)?;
    atlas.start_frame(&host);
    let third_slot =
        uploaded(atlas.place(third, &half)).ok_or(AtlasTestFailure::Missing("third slot"))?;
    assert_eq!(
        (third_slot.page, third_slot.left, third_slot.top),
        (first_slot.page, first_slot.left, first_slot.top)
    );
    let reinserted_first = uploaded(atlas.place(first, &half))
        .ok_or(AtlasTestFailure::Missing("reinserted first slot"))?;
    assert_eq!(
        (
            reinserted_first.page,
            reinserted_first.left,
            reinserted_first.top
        ),
        (second_slot.page, second_slot.left, second_slot.top)
    );
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(second)));

    atlas.start_frame(&host);
    assert_slab_consistent(&atlas);
    assert_eq!(atlas.resident(&third), None);
    assert_eq!(atlas.resident(&first), Some(first_slot));
    assert_eq!(atlas.resident(&second), Some(second_slot));
    atlas.commit_frame();
    assert_slab_consistent(&atlas);
    Ok(())
}

#[test]
fn failed_try_place_all_optional_after_eviction_restores_residents_and_recycles_slab()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, second, opt_a, opt_b, opt_c, after) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
        key(face, 5, GlyphMaskKind::Grayscale)?,
        key(face, 6, GlyphMaskKind::Grayscale)?,
    );
    let half = gray(16, 8)?;
    let first_slot =
        uploaded(atlas.place(first, &half)).ok_or(AtlasTestFailure::Missing("first slot"))?;
    let second_slot =
        uploaded(atlas.place(second, &half)).ok_or(AtlasTestFailure::Missing("second slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&second), Some(second_slot));
    atlas.commit_frame();

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    let outcome = atlas.try_place_all_optional(
        [],
        [
            (AtlasMaskKey::Glyph(opt_a), &half),
            (AtlasMaskKey::Glyph(opt_b), &half),
            (AtlasMaskKey::Glyph(opt_c), &half),
        ],
    );
    assert_eq!(outcome, None);
    assert_slab_consistent(&atlas);
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(opt_a)));
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(opt_b)));
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(opt_c)));

    let slab_len_after_rollback = atlas.residents.len();
    let after_slot =
        uploaded(atlas.place(after, &half)).ok_or(AtlasTestFailure::Missing("after slot"))?;
    assert_eq!(
        (after_slot.page, after_slot.left, after_slot.top),
        (first_slot.page, first_slot.left, first_slot.top)
    );
    assert_eq!(atlas.residents.len(), slab_len_after_rollback);
    assert_eq!(atlas.resident(&second), Some(second_slot));
    atlas.commit_frame();
    assert_slab_consistent(&atlas);
    Ok(())
}

#[test]
fn repeated_eviction_and_commit_cycles_recycle_slab_indices_without_unbounded_growth()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let half = gray(16, 8)?;
    assert!(uploaded(atlas.place(key(face, 0, GlyphMaskKind::Grayscale)?, &half)).is_some());
    assert!(uploaded(atlas.place(key(face, 1, GlyphMaskKind::Grayscale)?, &half)).is_some());
    atlas.commit_frame();
    assert_slab_consistent(&atlas);

    host.spare_memory_bytes = Some(0);
    for frame in 1..=20_u32 {
        host.drawing(u64::from(frame), u64::from(frame))?;
        atlas.start_frame(&host);
        assert!(
            uploaded(atlas.place(key(face, frame + 1, GlyphMaskKind::Grayscale)?, &half)).is_some()
        );
        atlas.commit_frame();
        assert_slab_consistent(&atlas);
    }
    assert!(
        atlas.residents.len() <= 4,
        "slab grew to {} entries",
        atlas.residents.len()
    );
    Ok(())
}

#[test]
fn sequential_try_place_all_optional_merges_and_rolls_back_with_outer_frame()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, second, third, overflow) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let half = gray(16, 8)?;
    let first_slot =
        uploaded(atlas.place(first, &half)).ok_or(AtlasTestFailure::Missing("first slot"))?;
    let second_slot =
        uploaded(atlas.place(second, &half)).ok_or(AtlasTestFailure::Missing("second slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 1)?;
    atlas.start_frame(&host);
    let third_slot =
        uploaded(atlas.place(third, &half)).ok_or(AtlasTestFailure::Missing("third slot"))?;
    assert_eq!(
        (third_slot.page, third_slot.left, third_slot.top),
        (first_slot.page, first_slot.left, first_slot.top)
    );
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(first)));

    assert_eq!(
        atlas.try_place_all_optional(
            [],
            [
                (AtlasMaskKey::Glyph(first), &half),
                (AtlasMaskKey::Glyph(overflow), &half),
            ],
        ),
        None
    );
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(first)));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(second)));
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(third)));

    let merged = atlas.try_place_all_optional([], [(AtlasMaskKey::Glyph(first), &half)]);
    assert!(merged.is_some());
    assert!(atlas.contains_mask(&AtlasMaskKey::Glyph(first)));
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(second)));

    atlas.start_frame(&host);
    assert_slab_consistent(&atlas);
    assert_eq!(atlas.resident(&third), None);
    assert_eq!(atlas.resident(&overflow), None);
    assert_eq!(atlas.resident(&first), Some(first_slot));
    assert_eq!(atlas.resident(&second), Some(second_slot));
    atlas.commit_frame();
    assert_slab_consistent(&atlas);
    Ok(())
}

#[test]
fn drop_pages_outside_the_working_set_trims_trailing_slab_holes() -> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 8);
    let mut atlas = GlyphAtlas::new(&host);
    let (first, middle, last) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
    );
    let full = gray(16, 16)?;
    let first_slot =
        uploaded(atlas.place(first, &full)).ok_or(AtlasTestFailure::Missing("first slot"))?;
    let middle_slot =
        uploaded(atlas.place(middle, &full)).ok_or(AtlasTestFailure::Missing("middle slot"))?;
    assert!(uploaded(atlas.place(last, &full)).is_some());
    atlas.commit_frame();
    assert_slab_consistent(&atlas);
    assert_eq!(atlas.residents.len(), 3);

    host.drawing(1, 1)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&middle), Some(middle_slot));
    atlas.commit_frame();
    assert_slab_consistent(&atlas);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 1);
    assert_eq!(atlas.residents.len(), 2);
    assert_eq!(atlas.free_residents, vec![0]);

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    assert!(uploaded(atlas.place(first, &full)).is_some());
    atlas.commit_frame();
    assert_slab_consistent(&atlas);
    assert_eq!(atlas.residents.len(), 1);
    assert_eq!(atlas.free_residents, [0_usize; 0]);
    assert_eq!(
        atlas.resident(&first).map(|slot| slot.width),
        Some(first_slot.width)
    );
    Ok(())
}

#[test]
fn retire_format_for_consolidation_frees_and_trims_retired_residents()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(4096, 4);
    let mut atlas = GlyphAtlas::new(&host);
    let r8_mask = gray(200, 200)?;
    let rgba_mask = GlyphMask::new(
        0,
        0,
        PixelExtent::new(16, 16)?,
        GlyphMaskPixels::Rgba8(vec![[255; 4]; 16 * 16]),
    )?;
    let rgba_key = key(face, 100, GlyphMaskKind::SubpixelRgb)?;
    let rgba_slot = uploaded(atlas.place(rgba_key, &rgba_mask))
        .ok_or(AtlasTestFailure::Missing("rgba slot"))?;
    for glyph in 0..12_u32 {
        assert!(
            uploaded(atlas.place(key(face, glyph, GlyphMaskKind::Grayscale)?, &r8_mask)).is_some()
        );
    }
    atlas.commit_frame();
    assert!(atlas.page_count(AtlasFormat::R8) > 1);
    assert_slab_consistent(&atlas);

    host.spare_memory_bytes = Some(4 * page_bytes(4096, AtlasFormat::R8));
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_slab_consistent(&atlas);
    assert_eq!(atlas.page_count(AtlasFormat::R8), 0);
    assert_eq!(atlas.residents.len(), 1);
    assert_eq!(atlas.free_residents, [0_usize; 0]);
    assert_eq!(atlas.resident(&rgba_key), Some(rgba_slot));
    Ok(())
}

#[test]
fn idle_cell_lazy_refresh_then_start_frame_rollback_restores_slab_and_order()
-> Result<(), AtlasTestFailure> {
    let face = face()?;
    let mut host = device(16, 1);
    let mut atlas = GlyphAtlas::new(&host);
    let (older, newer, evicting, retry) = (
        key(face, 1, GlyphMaskKind::Grayscale)?,
        key(face, 2, GlyphMaskKind::Grayscale)?,
        key(face, 3, GlyphMaskKind::Grayscale)?,
        key(face, 4, GlyphMaskKind::Grayscale)?,
    );
    let half = gray(16, 8)?;
    let older_slot =
        uploaded(atlas.place(older, &half)).ok_or(AtlasTestFailure::Missing("older slot"))?;
    let newer_slot =
        uploaded(atlas.place(newer, &half)).ok_or(AtlasTestFailure::Missing("newer slot"))?;
    atlas.commit_frame();

    host.spare_memory_bytes = Some(0);
    host.drawing(1, 0)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&newer), Some(newer_slot));
    atlas.commit_frame();
    assert_slab_consistent(&atlas);

    host.drawing(2, 2)?;
    atlas.start_frame(&host);
    assert_eq!(atlas.resident(&older), Some(older_slot));
    let evicting_slot =
        uploaded(atlas.place(evicting, &half)).ok_or(AtlasTestFailure::Missing("evicting slot"))?;
    assert_eq!(
        (evicting_slot.page, evicting_slot.left, evicting_slot.top),
        (newer_slot.page, newer_slot.left, newer_slot.top)
    );

    atlas.start_frame(&host);
    assert_slab_consistent(&atlas);
    assert_eq!(atlas.residents.len(), 2);
    assert_eq!(atlas.free_residents, [0_usize; 0]);
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(evicting)));

    let retry_slot =
        uploaded(atlas.place(retry, &half)).ok_or(AtlasTestFailure::Missing("retry slot"))?;
    assert_eq!(
        (retry_slot.page, retry_slot.left, retry_slot.top),
        (older_slot.page, older_slot.left, older_slot.top)
    );
    assert!(!atlas.contains_mask(&AtlasMaskKey::Glyph(older)));
    assert_eq!(atlas.resident(&newer), Some(newer_slot));
    atlas.commit_frame();
    assert_slab_consistent(&atlas);
    Ok(())
}
