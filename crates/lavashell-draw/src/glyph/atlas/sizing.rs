// SPDX-License-Identifier: GPL-3.0-only
use super::{AtlasFormat, GlyphAtlas, SIDE_HOLDING_MANY_GLYPHS};

pub(super) fn page_bytes(side: u32, format: AtlasFormat) -> u64 {
    let side = u64::from(side);
    side.saturating_mul(side)
        .saturating_mul(format.bytes_per_pixel())
}

pub(super) fn unclamped_side_for_area(area: u64, smallest: u32, minimum_side: u32) -> Option<u32> {
    let root = area.isqrt();
    let side_holding_the_area = root + u64::from(root * root < area);
    let side = u32::try_from(side_holding_the_area)
        .ok()?
        .checked_next_power_of_two()?
        .max(minimum_side)
        .max(smallest);
    Some(side)
}

impl GlyphAtlas {
    fn working_set_area(&self, format: AtlasFormat) -> u64 {
        self.working_set_residents(format)
            .map(|resident| resident.room.map(u64::from).iter().product::<u64>())
            .fold(0_u64, u64::saturating_add)
    }

    fn minimum_page_side(&self, format: AtlasFormat) -> u32 {
        self.consolidated_side
            .get(format)
            .unwrap_or(SIDE_HOLDING_MANY_GLYPHS)
    }

    fn new_page_side_within(
        &self,
        format: AtlasFormat,
        width: u32,
        height: u32,
        smallest: u32,
        spare_memory_bytes: Option<u64>,
    ) -> Option<u32> {
        let working_area = self.working_set_area(format) + u64::from(width) * u64::from(height);
        let minimum_side = self.minimum_page_side(format);
        let holding_the_working_set = unclamped_side_for_area(working_area, smallest, minimum_side)
            .map_or(self.largest_page_side, |side| {
                side.min(self.largest_page_side)
            });
        let Some(spare_memory_bytes) = spare_memory_bytes else {
            return Some(holding_the_working_set);
        };
        std::iter::successors(Some(holding_the_working_set), |side| Some(side / 2))
            .take_while(|&side| side > smallest)
            .chain([smallest])
            .find(|&side| page_bytes(side, format) <= spare_memory_bytes)
    }

    pub(super) fn mandatory_page_side(&self, format: AtlasFormat, width: u32, height: u32) -> u32 {
        let smallest = width.max(height);
        self.new_page_side_within(format, width, height, smallest, self.spare_memory_bytes)
            .unwrap_or_else(|| {
                self.minimum_page_side(format)
                    .min(self.largest_page_side)
                    .max(smallest)
            })
    }

    pub(super) fn reserved_glyph_page_bytes(&self) -> u64 {
        let glyph_side = SIDE_HOLDING_MANY_GLYPHS.min(self.largest_page_side);
        page_bytes(glyph_side, AtlasFormat::R8)
            .saturating_add(page_bytes(glyph_side, AtlasFormat::Rgba8))
    }

    pub(super) fn optional_page_side(
        &self,
        format: AtlasFormat,
        width: u32,
        height: u32,
    ) -> Option<u32> {
        let budget = match self.spare_memory_bytes {
            Some(spare) => Some(spare.checked_sub(self.reserved_glyph_page_bytes())?),
            None => None,
        };
        self.new_page_side_within(format, width, height, width.max(height), budget)
    }
}
