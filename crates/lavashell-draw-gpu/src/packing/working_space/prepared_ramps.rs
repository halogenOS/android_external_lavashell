// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::{
    AtlasMaskKey, AtlasSlot, FastHashBuilder, FrameCache, GlyphAtlas, GlyphMask, GradientStops,
    InterpolationSpace, LoweringIdentity, RampMaskKey, ValidatedSrgbStops,
};
use std::borrow::Borrow;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::ops::Range;

trait StopsCacheKey {
    fn stops(&self) -> &GradientStops;
    fn interpolation(&self) -> InterpolationSpace;
}

impl PartialEq for dyn StopsCacheKey + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.interpolation() == other.interpolation() && self.stops() == other.stops()
    }
}

impl Eq for dyn StopsCacheKey + '_ {}

impl Hash for dyn StopsCacheKey + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.stops().hash(state);
        self.interpolation().hash(state);
    }
}

struct OwnedStopsKey {
    stops: GradientStops,
    interpolation: InterpolationSpace,
}

impl OwnedStopsKey {
    fn as_key(&self) -> &dyn StopsCacheKey {
        self
    }
}

impl StopsCacheKey for OwnedStopsKey {
    fn stops(&self) -> &GradientStops {
        &self.stops
    }

    fn interpolation(&self) -> InterpolationSpace {
        self.interpolation
    }
}

impl PartialEq for OwnedStopsKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_key() == other.as_key()
    }
}

impl Eq for OwnedStopsKey {}

impl Hash for OwnedStopsKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_key().hash(state);
    }
}

impl<'a> Borrow<dyn StopsCacheKey + 'a> for OwnedStopsKey {
    fn borrow(&self) -> &(dyn StopsCacheKey + 'a) {
        self
    }
}

struct BorrowedStopsKey<'a> {
    stops: &'a GradientStops,
    interpolation: InterpolationSpace,
}

impl StopsCacheKey for BorrowedStopsKey<'_> {
    fn stops(&self) -> &GradientStops {
        self.stops
    }

    fn interpolation(&self) -> InterpolationSpace {
        self.interpolation
    }
}

pub(super) enum CachedRampOutcome {
    Ineligible,
    Rejected(RampMaskKey),
    Key(AtlasMaskKey),
}

pub(super) enum CachedRamp<'a> {
    Ineligible,
    Rejected(&'a RampMaskKey),
    AlreadyPrepared(&'a AtlasMaskKey),
    Key(&'a AtlasMaskKey),
}

#[derive(Default)]
struct CachedStopsOutcome {
    stays_in_gamut: Option<bool>,
    unclamped_ramp: Option<CachedRampOutcome>,
    clamped_ramp: Option<CachedRampOutcome>,
}

impl CachedStopsOutcome {
    fn ramp(&self, clamped: bool) -> Option<&CachedRampOutcome> {
        if clamped {
            self.clamped_ramp.as_ref()
        } else {
            self.unclamped_ramp.as_ref()
        }
    }

    fn set_ramp(&mut self, clamped: bool, outcome: CachedRampOutcome) {
        if clamped {
            self.clamped_ramp = Some(outcome);
        } else {
            self.unclamped_ramp = Some(outcome);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CachedLeafRampState {
    Key(AtlasMaskKey),
    Rejected(RampMaskKey),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CachedLeafRamp {
    pub(super) op_index: usize,
    pub(super) state: CachedLeafRampState,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum LeafSrgbSupport {
    Eligible,
    EligibleWithRamps {
        largest_page_side: u32,
        ramps: Box<[CachedLeafRamp]>,
    },
    RequiresRec2020,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CachedLeafResolution {
    Uncached,
    Eligible,
    EvictedRamps,
    RequiresRec2020,
}

#[derive(Default)]
struct FramePreparedRamps {
    existing: Vec<AtlasMaskKey>,
    missing: Vec<(RampMaskKey, GlyphMask)>,
    uploaded: Vec<(RampMaskKey, AtlasSlot)>,
    existing_keys: HashSet<AtlasMaskKey, FastHashBuilder>,
    missing_keys: HashSet<RampMaskKey, FastHashBuilder>,
}

impl FramePreparedRamps {
    fn is_empty(&self) -> bool {
        self.existing.is_empty() && self.missing.is_empty()
    }

    fn clear(&mut self) {
        self.existing.clear();
        self.missing.clear();
        self.uploaded.clear();
        self.existing_keys.clear();
        self.missing_keys.clear();
    }

    fn is_prepared(&self, atlas_key: &AtlasMaskKey) -> bool {
        self.existing_keys.contains(atlas_key)
            || matches!(
                atlas_key,
                AtlasMaskKey::Ramp(ramp_key) if self.missing_keys.contains(ramp_key)
            )
    }

    fn note_existing(&mut self, key: AtlasMaskKey) {
        if self.existing_keys.insert(key.clone()) {
            self.existing.push(key);
        }
    }

    fn note_missing(&mut self, key: RampMaskKey, mask: GlyphMask) {
        if self.missing_keys.insert(key.clone()) {
            self.missing.push((key, mask));
        }
    }

    fn take_missing(&mut self, key: &RampMaskKey) -> Option<GlyphMask> {
        if !self.missing_keys.remove(key) {
            return None;
        }
        let index = (self.missing.iter()).position(|(held, _)| held == key)?;
        Some(self.missing.swap_remove(index).1)
    }
}

#[derive(Default)]
pub(in super::super) struct PreparedSrgbRamps {
    batch: FramePreparedRamps,
    cached_stops: FrameCache<OwnedStopsKey, CachedStopsOutcome>,
    cached_leaves: FrameCache<LoweringIdentity, LeafSrgbSupport>,
}

impl PreparedSrgbRamps {
    pub(in super::super) fn is_empty(&self) -> bool {
        self.batch.is_empty()
    }

    pub(in super::super) fn existing(&self) -> &[AtlasMaskKey] {
        &self.batch.existing
    }

    pub(in super::super) fn missing(&self) -> &[(RampMaskKey, GlyphMask)] {
        &self.batch.missing
    }

    pub(in super::super) fn set_uploaded(&mut self, uploaded: Vec<(RampMaskKey, AtlasSlot)>) {
        self.batch.uploaded = uploaded;
    }

    pub(in super::super) fn take_uploaded(&mut self) -> Vec<(RampMaskKey, AtlasSlot)> {
        std::mem::take(&mut self.batch.uploaded)
    }

    pub(in super::super) fn clear(&mut self) {
        self.batch.clear();
    }

    pub(super) fn start_frame(&mut self) {
        self.clear();
        self.cached_stops.start_frame();
        self.cached_leaves.start_frame();
    }

    pub(super) fn resolve_cached_leaf(
        &mut self,
        lowering: &LoweringIdentity,
        op_range: Option<&Range<usize>>,
        atlas: &GlyphAtlas,
        rejected_ramps: &mut FrameCache<RampMaskKey, ()>,
        evicted_ops: &mut Vec<usize>,
    ) -> CachedLeafResolution {
        let Some(support) = self.cached_leaves.get(lowering) else {
            return CachedLeafResolution::Uncached;
        };
        match support {
            LeafSrgbSupport::Eligible => CachedLeafResolution::Eligible,
            LeafSrgbSupport::RequiresRec2020 => CachedLeafResolution::RequiresRec2020,
            LeafSrgbSupport::EligibleWithRamps {
                largest_page_side,
                ramps,
            } => {
                if *largest_page_side != atlas.largest_page_side() {
                    return CachedLeafResolution::Uncached;
                }
                evicted_ops.clear();
                for ramp in ramps {
                    if op_range.is_some_and(|range| !range.contains(&ramp.op_index)) {
                        continue;
                    }
                    match &ramp.state {
                        CachedLeafRampState::Rejected(ramp_key) => {
                            if rejected_ramps.get(ramp_key).is_none() {
                                rejected_ramps.insert(ramp_key.clone(), ());
                            }
                        }
                        CachedLeafRampState::Key(atlas_key) => {
                            if self.batch.is_prepared(atlas_key) {
                                continue;
                            }
                            if atlas.contains_mask(atlas_key) {
                                self.batch.note_existing(atlas_key.clone());
                            } else {
                                evicted_ops.push(ramp.op_index);
                            }
                        }
                    }
                }
                if evicted_ops.is_empty() {
                    CachedLeafResolution::Eligible
                } else {
                    CachedLeafResolution::EvictedRamps
                }
            }
        }
    }

    pub(super) fn cache_leaf_srgb(&mut self, lowering: LoweringIdentity, support: LeafSrgbSupport) {
        self.cached_leaves.insert(lowering, support);
    }

    pub(in super::super) fn take_missing(&mut self, key: &RampMaskKey) -> Option<GlyphMask> {
        self.batch.take_missing(key)
    }

    pub(super) fn has_missing(&self, key: &RampMaskKey) -> bool {
        self.batch.missing_keys.contains(key)
    }

    pub(super) fn note_existing(&mut self, key: AtlasMaskKey) {
        self.batch.note_existing(key);
    }

    pub(super) fn note_missing(&mut self, key: RampMaskKey, mask: GlyphMask) {
        self.batch.note_missing(key, mask);
    }

    pub(super) fn stays_in_srgb_gamut(
        &mut self,
        srgb_stops: ValidatedSrgbStops<'_>,
        interpolation: InterpolationSpace,
    ) -> bool {
        if matches!(
            interpolation,
            InterpolationSpace::LinearRec2020 | InterpolationSpace::Srgb
        ) {
            return true;
        }
        let stops = srgb_stops.stops();
        let lookup = BorrowedStopsKey {
            stops,
            interpolation,
        };
        let lookup_key: &dyn StopsCacheKey = &lookup;
        if let Some(entry) = self.cached_stops.get_mut(lookup_key) {
            return *entry
                .stays_in_gamut
                .get_or_insert_with(|| srgb_stops.stays_in_srgb_gamut(interpolation));
        }
        let stays = srgb_stops.stays_in_srgb_gamut(interpolation);
        self.cached_stops.insert(
            OwnedStopsKey {
                stops: stops.clone(),
                interpolation,
            },
            CachedStopsOutcome {
                stays_in_gamut: Some(stays),
                unclamped_ramp: None,
                clamped_ramp: None,
            },
        );
        stays
    }

    pub(super) fn cached_ramp(
        &mut self,
        stops: &GradientStops,
        interpolation: InterpolationSpace,
        clamped: bool,
    ) -> Option<CachedRamp<'_>> {
        let lookup = BorrowedStopsKey {
            stops,
            interpolation,
        };
        let lookup_key: &dyn StopsCacheKey = &lookup;
        let outcome = self
            .cached_stops
            .get(lookup_key)
            .and_then(|entry| entry.ramp(clamped))?;
        Some(match outcome {
            CachedRampOutcome::Ineligible => CachedRamp::Ineligible,
            CachedRampOutcome::Rejected(ramp_key) => CachedRamp::Rejected(ramp_key),
            CachedRampOutcome::Key(atlas_key) => {
                if self.batch.is_prepared(atlas_key) {
                    CachedRamp::AlreadyPrepared(atlas_key)
                } else {
                    CachedRamp::Key(atlas_key)
                }
            }
        })
    }

    pub(super) fn cache_ramp(
        &mut self,
        stops: &GradientStops,
        interpolation: InterpolationSpace,
        clamped: bool,
        outcome: CachedRampOutcome,
    ) {
        let lookup = BorrowedStopsKey {
            stops,
            interpolation,
        };
        let lookup_key: &dyn StopsCacheKey = &lookup;
        if let Some(entry) = self.cached_stops.get_mut(lookup_key) {
            entry.set_ramp(clamped, outcome);
        } else {
            let mut entry = CachedStopsOutcome::default();
            entry.set_ramp(clamped, outcome);
            self.cached_stops.insert(
                OwnedStopsKey {
                    stops: stops.clone(),
                    interpolation,
                },
                entry,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavashell_draw::{DrawError, GradientStop, HuePath, UnitInterval, WorkingColor};

    fn two_stops(first: [u8; 4], second: [u8; 4]) -> Result<GradientStops, DrawError> {
        GradientStops::new(
            GradientStop::new(
                UnitInterval::ZERO,
                WorkingColor::from_srgb_u8(first[0], first[1], first[2], first[3]),
            ),
            vec![GradientStop::new(
                UnitInterval::ONE,
                WorkingColor::from_srgb_u8(second[0], second[1], second[2], second[3]),
            )],
        )
    }

    fn cached_gamut(
        ramps: &mut PreparedSrgbRamps,
        stops: &GradientStops,
        interpolation: InterpolationSpace,
    ) -> Option<bool> {
        let lookup = BorrowedStopsKey {
            stops,
            interpolation,
        };
        let lookup_key: &dyn StopsCacheKey = &lookup;
        ramps
            .cached_stops
            .get(lookup_key)
            .and_then(|entry| entry.stays_in_gamut)
    }

    #[test]
    fn stops_gamut_cache_stays_alive_for_pre_primed_stops_and_evicts_when_unused()
    -> Result<(), DrawError> {
        let mut ramps = PreparedSrgbRamps::default();
        let gray = two_stops([120, 125, 130, 180], [180, 185, 190, 180])?;
        let vivid = two_stops([255, 0, 0, 180], [0, 0, 255, 180])?;
        let longer = InterpolationSpace::Oklch(HuePath::Longer);

        assert!(gray.stays_in_srgb_gamut(InterpolationSpace::Oklab));
        assert!(!vivid.stays_in_srgb_gamut(longer));

        let gray_valid = gray.validate_srgb().ok_or(DrawError::GeometryOverflow)?;
        let vivid_valid = vivid.validate_srgb().ok_or(DrawError::GeometryOverflow)?;
        assert!(ramps.stays_in_srgb_gamut(gray_valid, InterpolationSpace::Oklab));
        assert!(!ramps.stays_in_srgb_gamut(vivid_valid, longer));
        assert_eq!(
            cached_gamut(&mut ramps, &gray, InterpolationSpace::Oklab),
            Some(true)
        );
        assert_eq!(cached_gamut(&mut ramps, &vivid, longer), Some(false));

        for _ in 0..3 {
            ramps.start_frame();
            assert!(ramps.stays_in_srgb_gamut(gray_valid, InterpolationSpace::Oklab));
            assert!(!ramps.stays_in_srgb_gamut(vivid_valid, longer));
        }

        let recreated_gray = two_stops([120, 125, 130, 180], [180, 185, 190, 180])?;
        let recreated_vivid = two_stops([255, 0, 0, 180], [0, 0, 255, 180])?;
        assert_eq!(
            cached_gamut(&mut ramps, &recreated_gray, InterpolationSpace::Oklab),
            Some(true)
        );
        assert_eq!(
            cached_gamut(&mut ramps, &recreated_vivid, longer),
            Some(false)
        );

        ramps.start_frame();
        ramps.start_frame();
        assert_eq!(
            cached_gamut(&mut ramps, &recreated_gray, InterpolationSpace::Oklab),
            None
        );
        assert_eq!(cached_gamut(&mut ramps, &recreated_vivid, longer), None);
        Ok(())
    }

    #[test]
    fn clamped_and_unclamped_ramp_slots_are_cached_independently() -> Result<(), DrawError> {
        let mut ramps = PreparedSrgbRamps::default();
        let stops = two_stops([10, 80, 160, 255], [220, 140, 40, 255])?;
        let space = InterpolationSpace::Oklab;
        ramps.cache_ramp(&stops, space, false, CachedRampOutcome::Ineligible);
        assert!(matches!(
            ramps.cached_ramp(&stops, space, false),
            Some(CachedRamp::Ineligible)
        ));
        assert!(ramps.cached_ramp(&stops, space, true).is_none());
        Ok(())
    }
}
