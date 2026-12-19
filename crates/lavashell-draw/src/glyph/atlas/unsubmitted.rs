// SPDX-License-Identifier: GPL-3.0-only
use super::{
    AtlasFormat, FormatPages, FormatTable, GlyphAtlas, ResidentMask, ResidentSlot, UsedCell,
};
use crate::glyph::AtlasMaskKey;
use lavashell_ids::FastHashBuilder;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
struct EvictedResident {
    index: usize,
    version: u64,
    mask: ResidentMask,
}

#[derive(Debug, Default)]
pub(super) struct UnsubmittedChanges {
    touches: Vec<(usize, u64)>,
    slots: HashMap<AtlasMaskKey, Option<EvictedResident>, FastHashBuilder>,
    freed_on_commit: Vec<usize>,
    pages: FormatTable<Option<FormatPages>>,
}

impl UnsubmittedChanges {
    pub(super) fn is_empty(&self) -> bool {
        self.touches.is_empty()
            && self.slots.is_empty()
            && self.freed_on_commit.is_empty()
            && self.pages.iter().all(|(_, pages)| pages.is_none())
    }
    pub(super) fn commit_into(&mut self, free_residents: &mut Vec<usize>) {
        free_residents.append(&mut self.freed_on_commit);
        self.touches.clear();
        self.slots.clear();
        self.pages.clear();
    }

    pub(super) fn record_touch(&mut self, resident_index: usize, previous_last_used: u64) {
        self.touches.push((resident_index, previous_last_used));
    }

    pub(super) fn record_placement(&mut self, key: &AtlasMaskKey) {
        if !self.slots.contains_key(key) {
            self.slots.extend([(key.clone(), None)]);
        }
    }

    pub(super) fn record_eviction(
        &mut self,
        key: AtlasMaskKey,
        resident_index: usize,
        version: u64,
        previous: ResidentMask,
    ) {
        self.freed_on_commit.push(resident_index);
        if !self.slots.contains_key(&key) {
            self.slots.extend([(
                key,
                Some(EvictedResident {
                    index: resident_index,
                    version,
                    mask: previous,
                }),
            )]);
        }
    }

    pub(super) fn merge_later(&mut self, mut later: Self) {
        self.touches.extend(later.touches);
        self.freed_on_commit.extend(later.freed_on_commit);
        for (key, slot) in later.slots {
            if !self.slots.contains_key(&key) {
                self.slots.extend([(key, slot)]);
            }
        }
        for (format, page) in later.pages.iter_mut() {
            if let Some(page) = page.take()
                && self.pages.get(format).is_none()
            {
                *self.pages.get_mut(format) = Some(page);
            }
        }
    }
}

impl GlyphAtlas {
    pub(super) fn keep_pages_before_change(&mut self, format: AtlasFormat) {
        let slot = self.unsubmitted.pages.get_mut(format);
        if slot.is_none() {
            *slot = Some(self.pages.get(format).clone());
        }
    }

    pub(super) fn undo_unsubmitted_changes(&mut self) {
        let mut changed_formats = Vec::new();
        for (format, before) in self.unsubmitted.pages.iter_mut() {
            if let Some(before) = before.take() {
                changed_formats.push(format);
                *self.pages.get_mut(format) = before;
            }
        }
        for (resident_index, previous_last_used) in self.unsubmitted.touches.drain(..).rev() {
            if let Some(entry) = self
                .residents
                .get_mut(resident_index)
                .and_then(Option::as_mut)
            {
                let format = entry.mask.slot.format;
                changed_formats.push(format);
                let current_order = entry.mask.use_order();
                entry.mask.last_used = previous_last_used;
                let by_use = self.by_last_use.get_mut(format);
                if let Some(cell) = by_use.remove(&current_order) {
                    by_use.extend([(entry.mask.use_order(), cell)]);
                }
            }
        }
        for (key, before) in self.unsubmitted.slots.drain() {
            if let Some(changed_index) = self.slots.remove(&key) {
                if let Some(changed) = self.residents.get_mut(changed_index).and_then(Option::take)
                {
                    let changed_key = self
                        .resident_keys
                        .get_mut(changed_index)
                        .and_then(Option::take);
                    assert_eq!(changed_key.as_ref(), Some(&key));
                    let format = changed.mask.slot.format;
                    changed_formats.push(format);
                    assert!(
                        self.by_last_use
                            .get_mut(format)
                            .remove(&changed.mask.use_order())
                            .is_some()
                    );
                }
                self.free_residents.push(changed_index);
            }
            if let Some(evicted) = before {
                let format = evicted.mask.slot.format;
                changed_formats.push(format);
                let used = UsedCell {
                    resident: evicted.index,
                    room: evicted.mask.room,
                };
                self.by_last_use
                    .get_mut(format)
                    .extend([(evicted.mask.use_order(), used)]);
                self.residents[evicted.index] = Some(ResidentSlot {
                    version: evicted.version,
                    mask: evicted.mask,
                });
                self.resident_keys[evicted.index] = Some(key.clone());
                self.slots.extend([(key, evicted.index)]);
            }
        }
        self.unsubmitted.freed_on_commit.clear();
        for format in changed_formats {
            self.mark_format_changed(format);
        }
    }
}
