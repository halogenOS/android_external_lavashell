// SPDX-License-Identifier: GPL-3.0-only
use super::pages::{Cell, PlannedCell};
use super::residents::UseOrder;
use super::{AtlasFormat, AtlasMaskKey, AtlasPlacement, AtlasSlot, GlyphAtlas, GlyphMask};
use crate::{DrawError, PixelExtent};

#[derive(Debug, PartialEq, Eq)]
pub enum OptionalAtlasPlacement {
    Uploaded(AtlasSlot, GlyphMask),
    Resident(AtlasSlot),
    Empty,
    NoRoom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionalAtlasReservation {
    Reserved(AtlasSlot),
    Resident(AtlasSlot),
    NoRoom,
}

#[derive(Clone, Copy)]
enum OptionalCellPlan {
    ExistingPage(PlannedCell),
    IdleResident { order: UseOrder, resident: usize },
    NewPage { side: u32 },
}

impl GlyphAtlas {
    pub fn try_place_all_optional<'mask>(
        &mut self,
        existing: impl IntoIterator<Item = &'mask AtlasMaskKey>,
        masks: impl IntoIterator<Item = (AtlasMaskKey, &'mask GlyphMask)>,
    ) -> Option<Vec<(AtlasMaskKey, AtlasPlacement)>> {
        let earlier = std::mem::take(&mut self.unsubmitted);
        for key in existing {
            if self.resident_mask(key).is_none() {
                self.undo_unsubmitted_changes();
                self.unsubmitted = earlier;
                return None;
            }
        }
        let spare_before = self.spare_memory_bytes;
        let mut placed = Vec::new();
        for (key, mask) in masks {
            let Some(placement) = self.try_place_optional(key.clone(), mask) else {
                self.undo_unsubmitted_changes();
                self.unsubmitted = earlier;
                self.spare_memory_bytes = spare_before;
                return None;
            };
            placed.push((key, placement));
        }
        let own = std::mem::replace(&mut self.unsubmitted, earlier);
        self.unsubmitted.merge_later(own);
        Some(placed)
    }

    pub fn try_place_optional(
        &mut self,
        key: AtlasMaskKey,
        mask: &GlyphMask,
    ) -> Option<AtlasPlacement> {
        if let Some(slot) = self.resident_mask(&key) {
            return Some(AtlasPlacement::Resident(slot));
        }
        let format = AtlasFormat::of(mask.pixels());
        let extent = mask.extent();
        let plan = self.plan_optional_cell(format, extent.width(), extent.height())?;
        let cell = self.claim_optional_cell(format, extent, plan)?;
        Some(AtlasPlacement::Uploaded(
            self.record_placement(key, format, cell, mask),
        ))
    }

    pub fn try_reserve_optional(
        &mut self,
        key: AtlasMaskKey,
        format: AtlasFormat,
        extent: PixelExtent,
    ) -> OptionalAtlasReservation {
        if let Some(slot) = self.resident_mask(&key) {
            return OptionalAtlasReservation::Resident(slot);
        }
        let Some(plan) = self.plan_optional_cell(format, extent.width(), extent.height()) else {
            return OptionalAtlasReservation::NoRoom;
        };
        let Some(cell) = self.claim_optional_cell(format, extent, plan) else {
            return OptionalAtlasReservation::NoRoom;
        };
        OptionalAtlasReservation::Reserved(self.record_placement_geometry(
            key,
            format,
            cell,
            extent,
            [0, 0],
        ))
    }

    pub fn try_place_optional_with(
        &mut self,
        key: AtlasMaskKey,
        format: AtlasFormat,
        extent: PixelExtent,
        rasterize: impl FnOnce() -> Result<Option<GlyphMask>, DrawError>,
    ) -> Result<OptionalAtlasPlacement, DrawError> {
        if let Some(slot) = self.resident_mask(&key) {
            return Ok(OptionalAtlasPlacement::Resident(slot));
        }
        let Some(plan) = self.plan_optional_cell(format, extent.width(), extent.height()) else {
            return Ok(OptionalAtlasPlacement::NoRoom);
        };
        let Some(mask) = rasterize()? else {
            return Ok(OptionalAtlasPlacement::Empty);
        };
        let actual_format = AtlasFormat::of(mask.pixels());
        let actual_extent = mask.extent();
        if actual_format != format || actual_extent != extent {
            return Err(DrawError::OptionalMaskMismatch {
                expected_format: format,
                expected_extent: extent,
                actual_format,
                actual_extent,
            });
        }
        let Some(cell) = self.claim_optional_cell(format, extent, plan) else {
            return Ok(OptionalAtlasPlacement::NoRoom);
        };
        let slot = self.record_placement(key, format, cell, &mask);
        Ok(OptionalAtlasPlacement::Uploaded(slot, mask))
    }

    fn plan_optional_cell(
        &mut self,
        format: AtlasFormat,
        width: u32,
        height: u32,
    ) -> Option<OptionalCellPlan> {
        if width > self.largest_page_side || height > self.largest_page_side {
            return None;
        }
        if let Some(planned) = self.pages.get(format).plan_cell(width, height) {
            return Some(OptionalCellPlan::ExistingPage(planned));
        }
        if let Some((order, resident)) = self.find_idle_resident(format, width, height) {
            return Some(OptionalCellPlan::IdleResident { order, resident });
        }
        self.optional_page_side(format, width, height)
            .map(|side| OptionalCellPlan::NewPage { side })
    }

    fn claim_optional_cell(
        &mut self,
        format: AtlasFormat,
        extent: PixelExtent,
        plan: OptionalCellPlan,
    ) -> Option<Cell> {
        let (width, height) = (extent.width(), extent.height());
        self.keep_pages_before_change(format);
        match plan {
            OptionalCellPlan::ExistingPage(planned) => self
                .pages
                .get_mut(format)
                .claim_cell(planned, width, height),
            OptionalCellPlan::IdleResident { order, resident } => {
                self.evict_idle_resident(format, order, resident)
            }
            OptionalCellPlan::NewPage { side } => {
                Some(self.allocate_new_page(format, side, width, height))
            }
        }
    }
}
