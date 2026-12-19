// SPDX-License-Identifier: GPL-3.0-only
use super::sizing::{page_bytes, unclamped_side_for_area};
use super::{AtlasFormat, FormatPages, GlyphAtlas, SIDE_HOLDING_MANY_GLYPHS, UseOrder};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FrameTouches {
    pub(super) working_set: usize,
    pub(super) woke_idle: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ConsolidationCheck {
    pub(super) generation: u64,
    pub(super) spare_memory_bytes: Option<u64>,
    pub(super) first_unfinished: u64,
    pub(super) checked_at_submitted: Option<u64>,
    pub(super) working_set_count: usize,
    pub(super) uniform_last_used: bool,
    pub(super) no_in_flight_reads: bool,
}

enum ConsolidationOutcome {
    SingleOrEmpty,
    Keep(ConsolidationCheck),
    Retire {
        target_side: u32,
        reclaimable_bytes: u64,
    },
}

fn spare_increased(previous: Option<u64>, current: Option<u64>) -> bool {
    match (previous, current) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(old), Some(new)) => new > old,
    }
}

fn fits_on_one_page(side: u32, rooms: &[[u32; 2]]) -> bool {
    let Some((&[first_width, first_height], rest)) = rooms.split_first() else {
        return false;
    };
    if first_width > side || first_height > side {
        return false;
    }
    let mut simulated = FormatPages::default();
    let first = simulated.new_page(side, first_width, first_height);
    first.page_side == side
        && rest.iter().all(|&[width, height]| {
            width <= side && height <= side && simulated.cell(width, height).is_some()
        })
}

impl GlyphAtlas {
    fn working_set_rooms(&self, format: AtlasFormat) -> (Vec<[u32; 2]>, bool) {
        let mut first_last_used: Option<u64> = None;
        let mut uniform_last_used = true;
        let mut ordered: Vec<(UseOrder, [u32; 2])> = self
            .working_set_residents(format)
            .map(|resident| {
                match first_last_used {
                    Some(first) if first != resident.last_used => uniform_last_used = false,
                    Some(_) => {}
                    None => first_last_used = Some(resident.last_used),
                }
                (resident.use_order(), resident.room)
            })
            .collect();
        ordered.sort_unstable_by_key(|&(order, _)| order);
        let rooms = ordered.into_iter().map(|(_, room)| room).collect();
        (rooms, uniform_last_used)
    }

    fn no_in_flight_reads(&self) -> bool {
        self.last_submitted
            .is_none_or(|submitted| !self.frames.may_still_read(submitted))
    }

    fn can_skip_consolidation_check(
        &mut self,
        format: AtlasFormat,
        remaining_spare: Option<u64>,
    ) -> bool {
        let generation = *self.format_generation.get(format);
        let first_unfinished = self.frames.first_unfinished();
        let last_submitted = self.last_submitted;
        let no_in_flight_reads = self.no_in_flight_reads();
        let touches = *self.last_frame_touches.get(format);
        let Some(check) = self.consolidation_checks.get_mut(format).as_mut() else {
            return false;
        };
        if check.generation != generation
            || spare_increased(check.spare_memory_bytes, remaining_spare)
            || (no_in_flight_reads && !check.no_in_flight_reads)
        {
            return false;
        }
        if last_submitted == check.checked_at_submitted {
            return first_unfinished == check.first_unfinished;
        }
        if first_unfinished >= check.first_unfinished
            && check.uniform_last_used
            && !touches.woke_idle
            && touches.working_set == check.working_set_count
        {
            check.checked_at_submitted = last_submitted;
            check.first_unfinished = first_unfinished;
            return true;
        }
        false
    }

    pub(super) fn consolidate_fragmented_pages(&mut self) {
        let mut remaining_spare = self.spare_memory_bytes;
        for format in AtlasFormat::ALL {
            if self.can_skip_consolidation_check(format, remaining_spare) {
                continue;
            }
            match self.evaluate_consolidation(format, remaining_spare) {
                ConsolidationOutcome::SingleOrEmpty => {
                    *self.consolidation_checks.get_mut(format) = None;
                }
                ConsolidationOutcome::Keep(check) => {
                    *self.consolidation_checks.get_mut(format) = Some(check);
                }
                ConsolidationOutcome::Retire {
                    target_side,
                    reclaimable_bytes,
                } => {
                    if let Some(spare) = &mut remaining_spare {
                        *spare = spare
                            .saturating_add(reclaimable_bytes)
                            .saturating_sub(page_bytes(target_side, format));
                    }
                    if let Some(spare) = &mut self.spare_memory_bytes {
                        *spare = spare.saturating_add(reclaimable_bytes);
                    }
                    self.retire_format_for_consolidation(format, target_side);
                }
            }
        }
    }

    fn evaluate_consolidation(
        &self,
        format: AtlasFormat,
        remaining_spare: Option<u64>,
    ) -> ConsolidationOutcome {
        let pages = self.pages.get(format);
        let mut live_pages = 0_usize;
        let mut min_page_side = u32::MAX;
        let mut current_pages_bytes = 0_u64;
        for page in pages.pages.iter().flatten() {
            live_pages += 1;
            min_page_side = min_page_side.min(page.side);
            current_pages_bytes = current_pages_bytes.saturating_add(page_bytes(page.side, format));
        }
        if live_pages <= 1 {
            return ConsolidationOutcome::SingleOrEmpty;
        }
        let no_in_flight_reads = self.no_in_flight_reads();
        let reclaimable_bytes = if no_in_flight_reads {
            current_pages_bytes
        } else {
            0
        };
        let (rooms, uniform_last_used) = self.working_set_rooms(format);
        let check = ConsolidationCheck {
            generation: *self.format_generation.get(format),
            spare_memory_bytes: remaining_spare,
            first_unfinished: self.frames.first_unfinished(),
            checked_at_submitted: self.last_submitted,
            working_set_count: rooms.len(),
            uniform_last_used,
            no_in_flight_reads,
        };
        match self.consolidation_target_side(
            format,
            min_page_side,
            &rooms,
            remaining_spare,
            reclaimable_bytes,
        ) {
            Some(target_side) => ConsolidationOutcome::Retire {
                target_side,
                reclaimable_bytes,
            },
            None => ConsolidationOutcome::Keep(check),
        }
    }

    fn consolidation_target_side(
        &self,
        format: AtlasFormat,
        min_page_side: u32,
        rooms: &[[u32; 2]],
        remaining_spare: Option<u64>,
        reclaimable_bytes: u64,
    ) -> Option<u32> {
        if rooms.is_empty() {
            return None;
        }
        let mut working_area = 0_u64;
        let mut max_mask_side = 0_u32;
        for &[width, height] in rooms {
            working_area = working_area.saturating_add(u64::from(width) * u64::from(height));
            max_mask_side = max_mask_side.max(width.max(height));
        }
        let start_side =
            unclamped_side_for_area(working_area, max_mask_side, SIDE_HOLDING_MANY_GLYPHS)?;
        let min_candidate = match *self.consolidated_side.get(format) {
            Some(previous) => start_side.max(previous.checked_mul(2)?),
            None => start_side,
        };
        let mut candidate = min_candidate;
        while candidate <= self.largest_page_side {
            let extra_needed = page_bytes(candidate, format).saturating_sub(reclaimable_bytes);
            if extra_needed > 0
                && remaining_spare.is_some_and(|spare| {
                    self.consolidation_budget(format, spare)
                        .is_none_or(|limit| extra_needed > limit)
                })
            {
                return None;
            }
            if fits_on_one_page(candidate, rooms) {
                return (min_page_side < candidate).then_some(candidate);
            }
            candidate = candidate.checked_mul(2)?;
        }
        None
    }

    fn consolidation_budget(&self, format: AtlasFormat, spare: u64) -> Option<u64> {
        match format {
            AtlasFormat::R8 | AtlasFormat::Rgba8 => Some(spare),
            AtlasFormat::R16F | AtlasFormat::Rgba8Srgb | AtlasFormat::Rgba16F => {
                spare.checked_sub(self.reserved_glyph_page_bytes())
            }
        }
    }

    fn retire_format_for_consolidation(&mut self, format: AtlasFormat, target_side: u32) {
        *self.pages.get_mut(format) = FormatPages::default();
        self.by_last_use.get_mut(format).clear();
        *self.consolidation_checks.get_mut(format) = None;
        self.remove_residents_without_live_pages();
        *self.consolidated_side.get_mut(format) = Some(target_side);
        self.mark_format_changed(format);
    }
}
