// SPDX-License-Identifier: GPL-3.0-only
use super::{AtlasFormat, GlyphAtlas, ResidentMask};
use crate::FramesInFlight;

impl GlyphAtlas {
    fn in_the_working_set(&self, resident: &ResidentMask) -> bool {
        in_working_set_at(self.frames, self.last_submitted, resident.last_used)
    }

    pub(super) fn working_set_residents(
        &self,
        format: AtlasFormat,
    ) -> impl Iterator<Item = &ResidentMask> + '_ {
        self.residents
            .iter()
            .flatten()
            .map(|entry| &entry.mask)
            .filter(move |resident| {
                resident.slot.format == format && self.in_the_working_set(resident)
            })
    }

    pub(super) fn drop_pages_outside_the_working_set(&mut self) {
        let mut unread_pages = 0_usize;
        for (format, pages) in self.pages.iter() {
            let marks = self.kept_pages.get_mut(format);
            marks.clear();
            marks.resize(pages.pages.len(), false);
            unread_pages += pages.pages.iter().flatten().count();
        }
        if unread_pages == 0 {
            return;
        }
        let frames = self.frames;
        let last_submitted = self.last_submitted;
        for entry in self.residents.iter().flatten() {
            if in_working_set_at(frames, last_submitted, entry.mask.last_used)
                && let Some(marked) = self
                    .kept_pages
                    .get_mut(entry.mask.slot.format)
                    .get_mut(entry.mask.slot.page)
                && !*marked
            {
                *marked = true;
                unread_pages -= 1;
                if unread_pages == 0 {
                    return;
                }
            }
        }
        let mut dropped_formats = Vec::new();
        for (format, pages) in self.pages.iter_mut() {
            let marks = self.kept_pages.get(format);
            if pages.keep_only(|page| marks.get(page).is_some_and(|&kept| kept)) {
                dropped_formats.push(format);
            }
        }
        for format in dropped_formats {
            self.mark_format_changed(format);
        }
        self.remove_residents_without_live_pages();
        let pages = &self.pages;
        let residents = &self.residents;
        for (format, by_use) in self.by_last_use.iter_mut() {
            by_use.retain(|order, cell| {
                let kept = pages
                    .get(format)
                    .pages
                    .get(order.page)
                    .is_some_and(Option::is_some);
                assert_eq!(
                    residents.get(cell.resident).is_some_and(Option::is_some),
                    kept
                );
                kept
            });
        }
    }

    pub(super) fn remove_residents_without_live_pages(&mut self) {
        let mut removed = false;
        for (index, (slot, key_slot)) in self
            .residents
            .iter_mut()
            .zip(self.resident_keys.iter_mut())
            .enumerate()
        {
            if let Some(entry) = slot
                && !self
                    .pages
                    .get(entry.mask.slot.format)
                    .pages
                    .get(entry.mask.slot.page)
                    .is_some_and(Option::is_some)
            {
                let removed_index = key_slot.take().and_then(|key| self.slots.remove(&key));
                assert_eq!(removed_index, Some(index));
                *slot = None;
                self.free_residents.push(index);
                removed = true;
            }
        }
        if removed {
            self.trim_trailing_free_residents();
        }
    }

    pub(super) fn trim_trailing_free_residents(&mut self) {
        assert!(self.unsubmitted.is_empty());
        assert_eq!(self.residents.len(), self.resident_keys.len());
        let original_len = self.residents.len();
        while self.residents.last().is_some_and(Option::is_none) {
            assert!(self.residents.pop().is_some());
            assert_eq!(self.resident_keys.pop(), Some(None));
        }
        if self.residents.len() < original_len {
            let live_len = self.residents.len();
            self.free_residents.retain(|&index| index < live_len);
        }
    }
}

pub(super) fn in_working_set_at(
    frames: FramesInFlight,
    last_submitted: Option<u64>,
    last_used: u64,
) -> bool {
    frames.may_still_read(last_used) || last_submitted == Some(last_used)
}
