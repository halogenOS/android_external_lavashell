// SPDX-License-Identifier: GPL-3.0-only
use super::{AtlasMaskKey, GlyphMask, GlyphMaskKey, GlyphMaskPixels};
use crate::{FramesInFlight, PixelExtent};
use lavashell_enum_values::enum_with_values;
use lavashell_ids::FastHashBuilder;
use std::collections::{BTreeMap, HashMap};
use unsubmitted::UnsubmittedChanges;

mod consolidation;
mod optional_masks;
mod pages;
mod residents;
mod sizing;
mod unsubmitted;
mod working_set;

pub use optional_masks::{OptionalAtlasPlacement, OptionalAtlasReservation};
pub use residents::ResidentHandle;

use consolidation::{ConsolidationCheck, FrameTouches};
use pages::{Cell, FormatPages};
use residents::{ResidentMask, ResidentSlot, UseOrder, UsedCell};
use sizing::page_bytes;

const SIDE_HOLDING_MANY_GLYPHS: u32 = 512;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum AtlasFormat {
        R8,
        Rgba8,
        Rgba8Srgb,
        R16F,
        Rgba16F,
    }

    pub const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasSlot {
    pub format: AtlasFormat,
    pub page: usize,
    pub page_side: u32,
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub mask_left: i32,
    pub mask_top: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtlasPlacement {
    Uploaded(AtlasSlot),
    Resident(AtlasSlot),
    LargerThanAPage,
}

pub trait GlyphAtlasHost {
    fn largest_image_side(&self) -> u32;

    fn frames_in_flight(&self) -> FramesInFlight;

    fn spare_memory_bytes(&self) -> Option<u64>;
}

#[derive(Clone, Debug, Default)]
pub(super) struct FormatTable<T> {
    r8: T,
    rgba8: T,
    rgba8_srgb: T,
    r16f: T,
    rgba16f: T,
}

impl<T> FormatTable<T> {
    pub(super) const fn get(&self, format: AtlasFormat) -> &T {
        match format {
            AtlasFormat::R8 => &self.r8,
            AtlasFormat::Rgba8 => &self.rgba8,
            AtlasFormat::Rgba8Srgb => &self.rgba8_srgb,
            AtlasFormat::R16F => &self.r16f,
            AtlasFormat::Rgba16F => &self.rgba16f,
        }
    }

    pub(super) const fn get_mut(&mut self, format: AtlasFormat) -> &mut T {
        match format {
            AtlasFormat::R8 => &mut self.r8,
            AtlasFormat::Rgba8 => &mut self.rgba8,
            AtlasFormat::Rgba8Srgb => &mut self.rgba8_srgb,
            AtlasFormat::R16F => &mut self.r16f,
            AtlasFormat::Rgba16F => &mut self.rgba16f,
        }
    }

    pub(super) fn clear(&mut self)
    where
        T: Default,
    {
        *self = Self::default();
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (AtlasFormat, &T)> {
        [
            (AtlasFormat::R8, &self.r8),
            (AtlasFormat::Rgba8, &self.rgba8),
            (AtlasFormat::Rgba8Srgb, &self.rgba8_srgb),
            (AtlasFormat::R16F, &self.r16f),
            (AtlasFormat::Rgba16F, &self.rgba16f),
        ]
        .into_iter()
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = (AtlasFormat, &mut T)> {
        [
            (AtlasFormat::R8, &mut self.r8),
            (AtlasFormat::Rgba8, &mut self.rgba8),
            (AtlasFormat::Rgba8Srgb, &mut self.rgba8_srgb),
            (AtlasFormat::R16F, &mut self.r16f),
            (AtlasFormat::Rgba16F, &mut self.rgba16f),
        ]
        .into_iter()
    }
}

#[derive(Debug)]
pub struct GlyphAtlas {
    largest_page_side: u32,
    frames: FramesInFlight,
    last_submitted: Option<u64>,
    spare_memory_bytes: Option<u64>,
    pages: FormatTable<FormatPages>,
    slots: HashMap<AtlasMaskKey, usize, FastHashBuilder>,
    residents: Vec<Option<ResidentSlot>>,
    resident_keys: Vec<Option<AtlasMaskKey>>,
    free_residents: Vec<usize>,
    next_resident_version: u64,
    by_last_use: FormatTable<BTreeMap<UseOrder, UsedCell>>,
    consolidated_side: FormatTable<Option<u32>>,
    format_generation: FormatTable<u64>,
    consolidation_checks: FormatTable<Option<ConsolidationCheck>>,
    current_frame_touches: FormatTable<FrameTouches>,
    last_frame_touches: FormatTable<FrameTouches>,
    kept_pages: FormatTable<Vec<bool>>,
    unsubmitted: UnsubmittedChanges,
}

impl AtlasFormat {
    #[must_use]
    pub const fn of(pixels: &GlyphMaskPixels) -> Self {
        match pixels {
            GlyphMaskPixels::R8(_) => Self::R8,
            GlyphMaskPixels::Rgba8(_) => Self::Rgba8,
            GlyphMaskPixels::Rgba8Srgb(_) => Self::Rgba8Srgb,
            GlyphMaskPixels::R16F(_) => Self::R16F,
            GlyphMaskPixels::Rgba16F(_) => Self::Rgba16F,
        }
    }

    const fn bytes_per_pixel(self) -> u64 {
        match self {
            Self::R8 => 1,
            Self::Rgba8 | Self::Rgba8Srgb => 4,
            Self::R16F => 2,
            Self::Rgba16F => 8,
        }
    }
}

impl GlyphAtlas {
    #[must_use]
    pub fn new(host: &dyn GlyphAtlasHost) -> Self {
        Self {
            largest_page_side: host.largest_image_side(),
            frames: host.frames_in_flight(),
            last_submitted: None,
            spare_memory_bytes: host.spare_memory_bytes(),
            pages: FormatTable::default(),
            slots: HashMap::with_hasher(FastHashBuilder::new()),
            residents: Vec::new(),
            resident_keys: Vec::new(),
            free_residents: Vec::new(),
            next_resident_version: 0,
            by_last_use: FormatTable::default(),
            consolidated_side: FormatTable::default(),
            format_generation: FormatTable::default(),
            consolidation_checks: FormatTable::default(),
            current_frame_touches: FormatTable::default(),
            last_frame_touches: FormatTable::default(),
            kept_pages: FormatTable::default(),
            unsubmitted: UnsubmittedChanges::default(),
        }
    }

    #[must_use]
    pub const fn largest_page_side(&self) -> u32 {
        self.largest_page_side
    }

    #[must_use]
    pub fn page_count(&self, format: AtlasFormat) -> usize {
        self.pages.get(format).pages.iter().flatten().count()
    }

    #[must_use]
    pub fn page_side(&self, format: AtlasFormat, page: usize) -> Option<u32> {
        self.pages
            .get(format)
            .pages
            .get(page)?
            .as_ref()
            .map(|page| page.side)
    }

    pub fn start_frame(&mut self, host: &dyn GlyphAtlasHost) {
        self.undo_unsubmitted_changes();
        self.current_frame_touches.clear();
        self.trim_trailing_free_residents();
        self.frames = host.frames_in_flight();
        self.spare_memory_bytes = host.spare_memory_bytes();
        if self
            .last_submitted
            .is_some_and(|submitted| self.frames.drawing() > submitted)
        {
            self.consolidate_fragmented_pages();
        }
    }

    pub fn commit_frame(&mut self) {
        self.unsubmitted.commit_into(&mut self.free_residents);
        self.last_frame_touches.clear();
        std::mem::swap(
            &mut self.last_frame_touches,
            &mut self.current_frame_touches,
        );
        self.last_submitted = Some(self.frames.drawing());
        self.drop_pages_outside_the_working_set();
        self.trim_trailing_free_residents();
        for format in AtlasFormat::ALL {
            if self.page_count(format) <= 1 {
                *self.consolidated_side.get_mut(format) = None;
                *self.consolidation_checks.get_mut(format) = None;
            }
        }
    }

    #[must_use]
    pub fn contains_mask(&self, key: &AtlasMaskKey) -> bool {
        self.slots.contains_key(key)
    }

    pub fn resident(&mut self, key: &GlyphMaskKey) -> Option<AtlasSlot> {
        self.resident_mask(&AtlasMaskKey::Glyph(*key))
    }

    pub fn place(&mut self, key: GlyphMaskKey, mask: &GlyphMask) -> AtlasPlacement {
        let key = AtlasMaskKey::Glyph(key);
        if let Some(slot) = self.resident_mask(&key) {
            return AtlasPlacement::Resident(slot);
        }
        let (width, height) = (mask.extent().width(), mask.extent().height());
        if width > self.largest_page_side || height > self.largest_page_side {
            return AtlasPlacement::LargerThanAPage;
        }
        let format = AtlasFormat::of(mask.pixels());
        self.keep_pages_before_change(format);
        let cell = if let Some(cell) = self.existing_or_idle_cell(format, width, height) {
            cell
        } else {
            let side = self.mandatory_page_side(format, width, height);
            self.allocate_new_page(format, side, width, height)
        };
        AtlasPlacement::Uploaded(self.record_placement(key, format, cell, mask))
    }

    fn existing_or_idle_cell(
        &mut self,
        format: AtlasFormat,
        width: u32,
        height: u32,
    ) -> Option<Cell> {
        self.pages
            .get_mut(format)
            .cell(width, height)
            .or_else(|| self.idle_cell(format, width, height))
    }

    fn allocate_new_page(
        &mut self,
        format: AtlasFormat,
        side: u32,
        width: u32,
        height: u32,
    ) -> Cell {
        if let Some(spare_memory_bytes) = &mut self.spare_memory_bytes {
            *spare_memory_bytes = spare_memory_bytes.saturating_sub(page_bytes(side, format));
        }
        self.mark_format_changed(format);
        self.pages.get_mut(format).new_page(side, width, height)
    }

    pub(super) fn mark_format_changed(&mut self, format: AtlasFormat) {
        *self.format_generation.get_mut(format) += 1;
    }

    fn allocate_resident_index(&mut self) -> usize {
        if let Some(index) = self.free_residents.pop() {
            return index;
        }
        let index = self.residents.len();
        self.residents.push(None);
        self.resident_keys.push(None);
        index
    }

    fn record_placement(
        &mut self,
        key: AtlasMaskKey,
        format: AtlasFormat,
        cell: Cell,
        mask: &GlyphMask,
    ) -> AtlasSlot {
        self.record_placement_geometry(key, format, cell, mask.extent(), [mask.left(), mask.top()])
    }

    fn record_placement_geometry(
        &mut self,
        key: AtlasMaskKey,
        format: AtlasFormat,
        cell: Cell,
        extent: PixelExtent,
        mask_origin: [i32; 2],
    ) -> AtlasSlot {
        let slot = AtlasSlot {
            format,
            page: cell.page,
            page_side: cell.page_side,
            left: cell.left,
            top: cell.top,
            width: extent.width(),
            height: extent.height(),
            mask_left: mask_origin[0],
            mask_top: mask_origin[1],
        };
        let resident = ResidentMask {
            slot,
            room: cell.room,
            last_used: self.frames.drawing(),
        };
        let resident_index = self.allocate_resident_index();
        let version = self.next_resident_version;
        self.next_resident_version += 1;
        self.residents[resident_index] = Some(ResidentSlot {
            version,
            mask: resident,
        });
        self.resident_keys[resident_index] = Some(key.clone());
        self.by_last_use.get_mut(format).extend([(
            resident.use_order(),
            UsedCell {
                resident: resident_index,
                room: cell.room,
            },
        )]);
        self.unsubmitted.record_placement(&key);
        self.slots.extend([(key, resident_index)]);
        self.mark_format_changed(format);
        slot
    }
}

#[cfg(test)]
mod tests;
