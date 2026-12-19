// SPDX-License-Identifier: GPL-3.0-only
use super::working_set::in_working_set_at;
use super::{AtlasFormat, AtlasMaskKey, AtlasSlot, Cell, GlyphAtlas};
use std::ops::Bound;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentHandle {
    index: usize,
    version: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct UseOrder {
    pub(super) last_used: u64,
    pub(super) page: usize,
    pub(super) top: u32,
    pub(super) left: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct UsedCell {
    pub(super) resident: usize,
    pub(super) room: [u32; 2],
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ResidentSlot {
    pub(super) version: u64,
    pub(super) mask: ResidentMask,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ResidentMask {
    pub(super) slot: AtlasSlot,
    pub(super) room: [u32; 2],
    pub(super) last_used: u64,
}

impl ResidentMask {
    pub(super) const fn use_order(&self) -> UseOrder {
        UseOrder {
            last_used: self.last_used,
            page: self.slot.page,
            top: self.slot.top,
            left: self.slot.left,
        }
    }
}

impl GlyphAtlas {
    fn touch_resident_at(
        &mut self,
        index: usize,
        expected_version: Option<u64>,
    ) -> Option<(u64, AtlasSlot)> {
        let entry = self.residents.get_mut(index)?.as_mut()?;
        if expected_version.is_some_and(|version| entry.version != version) {
            return None;
        }
        let drawing = self.frames.drawing();
        if entry.mask.last_used != drawing {
            let previous = entry.mask.last_used;
            self.unsubmitted.record_touch(index, previous);
            entry.mask.last_used = drawing;
            let touches = self.current_frame_touches.get_mut(entry.mask.slot.format);
            if in_working_set_at(self.frames, self.last_submitted, previous) {
                touches.working_set += 1;
            } else {
                touches.woke_idle = true;
            }
        }
        Some((entry.version, entry.mask.slot))
    }

    pub fn resident_mask(&mut self, key: &AtlasMaskKey) -> Option<AtlasSlot> {
        self.resident_mask_handle(key).map(|(_, slot)| slot)
    }

    pub fn resident_mask_handle(
        &mut self,
        key: &AtlasMaskKey,
    ) -> Option<(ResidentHandle, AtlasSlot)> {
        let index = *self.slots.get(key)?;
        let (version, slot) = self.touch_resident_at(index, None)?;
        Some((ResidentHandle { index, version }, slot))
    }

    pub fn touch_resident(&mut self, handle: ResidentHandle) -> Option<AtlasSlot> {
        self.touch_resident_at(handle.index, Some(handle.version))
            .map(|(_, slot)| slot)
    }

    pub(super) fn find_idle_resident(
        &mut self,
        format: AtlasFormat,
        width: u32,
        height: u32,
    ) -> Option<(UseOrder, usize)> {
        let frames = self.frames;
        let by_use = self.by_last_use.get_mut(format);
        let mut cursor = Bound::Unbounded;
        loop {
            let (&order, &used) = by_use.range((cursor, Bound::Unbounded)).next()?;
            if frames.may_still_read(order.last_used) {
                return None;
            }
            let Some(entry) = self.residents.get(used.resident).and_then(Option::as_ref) else {
                assert!(
                    self.residents
                        .get(used.resident)
                        .is_some_and(Option::is_some)
                );
                return None;
            };
            if entry.mask.last_used != order.last_used {
                let new_order = entry.mask.use_order();
                assert!(by_use.remove(&order).is_some());
                by_use.extend([(new_order, used)]);
                continue;
            }
            if used.room[0] >= width && used.room[1] >= height {
                return Some((order, used.resident));
            }
            cursor = Bound::Excluded(order);
        }
    }

    pub(super) fn evict_idle_resident(
        &mut self,
        format: AtlasFormat,
        order: UseOrder,
        resident_index: usize,
    ) -> Option<Cell> {
        let by_use = self.by_last_use.get_mut(format);
        let (entry, key) = match (
            self.residents
                .get_mut(resident_index)
                .and_then(Option::take),
            self.resident_keys
                .get_mut(resident_index)
                .and_then(Option::take),
        ) {
            (Some(entry), Some(key)) => (entry, key),
            (entry, key) => {
                assert!(entry.is_some() && key.is_some());
                return None;
            }
        };
        assert!(by_use.remove(&order).is_some());
        assert_eq!(self.slots.remove(&key), Some(resident_index));
        let resident = entry.mask;
        self.unsubmitted
            .record_eviction(key, resident_index, entry.version, resident);
        self.mark_format_changed(format);
        Some(Cell {
            page: resident.slot.page,
            page_side: resident.slot.page_side,
            left: resident.slot.left,
            top: resident.slot.top,
            room: resident.room,
        })
    }

    pub(super) fn idle_cell(
        &mut self,
        format: AtlasFormat,
        width: u32,
        height: u32,
    ) -> Option<Cell> {
        let (order, resident_index) = self.find_idle_resident(format, width, height)?;
        self.evict_idle_resident(format, order, resident_index)
    }
}
