// SPDX-License-Identifier: GPL-3.0-only
mod emit;
mod similarity;
mod summary;

use super::{ExecutionPlan, LoweringIdentity, OpenPass};
use crate::DrawError;
use crate::blend::BlendMode;
use crate::fast_hash::FastHashBuilder;
use crate::geometry::AffineTransform;
use crate::primitive::{
    LoweringScope, PathCache, normalized_matrix_bits, similarity_canonical_scale,
};
use crate::scene::{LeafId, ResidentLeafId, RetainedLeaf};
use crate::shape::LocalShapeArena;
use emit::{
    EmittedOps, emit_lowered_leaf, emit_ops_with_lowering, emit_similarity_state, lower_leaf_into,
};
use similarity::{
    CachedSimilarityLeaf, SimilarityLeafKey, SimilarityLeafState, SimilarityReuse,
    build_similarity_leaf, is_similarity_path_leaf, lower_similarity_paths,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
pub use summary::LoweredLeafOps;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CacheRetention {
    UsedThisFrame,
    IdleAfterUse,
    MissedOneFrame,
}

impl CacheRetention {
    fn advance_frame(&mut self) -> bool {
        match *self {
            Self::UsedThisFrame => {
                *self = Self::IdleAfterUse;
                true
            }
            Self::IdleAfterUse => {
                *self = Self::MissedOneFrame;
                true
            }
            Self::MissedOneFrame => false,
        }
    }
}

pub(super) struct CachedEmission {
    pub(super) lowering: Option<LoweringIdentity>,
    pub(super) cached_chunk: Option<usize>,
}

#[derive(Debug)]
struct CachedLoweredLeaf {
    leaf_id: LeafId,
    lowered: LoweredLeafOps,
    culled_count: usize,
    retention: CacheRetention,
}

#[derive(Debug)]
struct CachedLeafVariant {
    occurrence: u32,
    transform: [u64; 6],
    blend: BlendMode,
    cached: CachedLoweredLeaf,
}

impl CachedLeafVariant {
    fn matches(&self, occurrence: u32, transform: [u64; 6], blend: BlendMode) -> bool {
        self.occurrence == occurrence && self.transform == transform && self.blend == blend
    }
}

#[derive(Clone, Copy)]
enum VariantSlot {
    First,
    Extra(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FirstVariantReplacement {
    Replaced,
    Empty,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotOccupancy {
    Occupied,
    Empty,
}

#[derive(Debug)]
struct ResidentLeafSlot {
    used_count: u32,
    first: CachedLeafVariant,
    extra: Vec<CachedLeafVariant>,
}

impl ResidentLeafSlot {
    fn find(&self, occurrence: u32, transform: [u64; 6], blend: BlendMode) -> Option<VariantSlot> {
        if self.first.matches(occurrence, transform, blend) {
            Some(VariantSlot::First)
        } else {
            (self.extra.iter())
                .position(|variant| variant.matches(occurrence, transform, blend))
                .map(VariantSlot::Extra)
        }
    }

    fn get_mut(
        &mut self,
        occurrence: u32,
        transform: [u64; 6],
        blend: BlendMode,
    ) -> Option<&mut CachedLoweredLeaf> {
        match self.find(occurrence, transform, blend)? {
            VariantSlot::First => Some(&mut self.first.cached),
            VariantSlot::Extra(index) => Some(&mut self.extra[index].cached),
        }
    }

    fn insert_or_replace(
        &mut self,
        occurrence: u32,
        transform: [u64; 6],
        blend: BlendMode,
        cached: CachedLoweredLeaf,
    ) -> &CachedLoweredLeaf {
        match self.find(occurrence, transform, blend) {
            Some(VariantSlot::First) => {
                self.first.cached = cached;
                &self.first.cached
            }
            Some(VariantSlot::Extra(index)) => {
                self.extra[index].cached = cached;
                &self.extra[index].cached
            }
            None => {
                self.extra.push(CachedLeafVariant {
                    occurrence,
                    transform,
                    blend,
                    cached,
                });
                &self.extra[self.extra.len() - 1].cached
            }
        }
    }

    fn replace_first_from_extra(&mut self) -> FirstVariantReplacement {
        if self.extra.is_empty() {
            return FirstVariantReplacement::Empty;
        }
        self.first = self.extra.swap_remove(0);
        FirstVariantReplacement::Replaced
    }

    fn remove_variant(
        &mut self,
        occurrence: u32,
        transform: [u64; 6],
        blend: BlendMode,
    ) -> SlotOccupancy {
        match self.find(occurrence, transform, blend) {
            Some(VariantSlot::First) => match self.replace_first_from_extra() {
                FirstVariantReplacement::Replaced => SlotOccupancy::Occupied,
                FirstVariantReplacement::Empty => SlotOccupancy::Empty,
            },
            Some(VariantSlot::Extra(index)) => {
                drop(self.extra.swap_remove(index));
                SlotOccupancy::Occupied
            }
            None => SlotOccupancy::Occupied,
        }
    }

    fn advance_frame(&mut self) -> bool {
        self.used_count = 0;
        self.extra
            .retain_mut(|variant| variant.cached.retention.advance_frame());
        self.first.cached.retention.advance_frame()
            || self.replace_first_from_extra() == FirstVariantReplacement::Replaced
    }
}

#[derive(Debug, Default)]
pub(super) struct LeafLoweringCache {
    entries: HashMap<ResidentLeafId, ResidentLeafSlot, FastHashBuilder>,
    similarity: HashMap<SimilarityLeafKey, CachedSimilarityLeaf, FastHashBuilder>,
    similarity_occurrences: HashMap<ResidentLeafId, u32, FastHashBuilder>,
}

impl LeafLoweringCache {
    fn next_similarity_occurrence(&mut self, resident_id: &ResidentLeafId) -> u32 {
        if let Some(count) = self.similarity_occurrences.get_mut(resident_id) {
            let current = *count;
            *count = count.saturating_add(1);
            current
        } else {
            self.similarity_occurrences
                .extend([(resident_id.clone(), 1)]);
            0
        }
    }

    pub(super) fn emit_cached(
        &mut self,
        leaf: &RetainedLeaf,
        inside: LoweringScope,
        paths: &mut PathCache,
        plan: &mut ExecutionPlan,
        pass: &OpenPass,
    ) -> Result<CachedEmission, DrawError> {
        let placement = inside.placement();
        if !inside.transform.is_axis_aligned()
            && is_similarity_path_leaf(leaf.commands())
            && let Some(scale) = similarity_canonical_scale(inside.transform)
        {
            let sim_occurrence = self.next_similarity_occurrence(leaf.resident_id());
            let key = SimilarityLeafKey {
                resident_id: leaf.resident_id().clone(),
                occurrence: sim_occurrence,
                scale,
                blend: inside.blend,
            };
            if let SimilarityReuse::Reused(emitted) =
                self.try_emit_similarity(key, leaf, inside, paths, plan, pass)?
            {
                return Ok(emitted);
            }
        }
        let transform_bits = normalized_matrix_bits(inside.transform);
        let occurrence = if let Some(slot) = self.entries.get_mut(leaf.resident_id()) {
            let occurrence = slot.used_count;
            slot.used_count = occurrence.saturating_add(1);
            if let Some(cached) = slot.get_mut(occurrence, transform_bits, inside.blend)
                && cached.leaf_id == *leaf.id()
            {
                cached.retention = CacheRetention::UsedThisFrame;
                return Ok(emit_lowered_leaf(cached, placement, plan, pass));
            }
            occurrence
        } else {
            0
        };
        let cached = self.lower_exact(
            occurrence,
            transform_bits,
            leaf,
            inside.transform,
            inside.blend,
            paths,
        )?;
        Ok(emit_lowered_leaf(cached, placement, plan, pass))
    }

    fn try_emit_similarity(
        &mut self,
        key: SimilarityLeafKey,
        leaf: &RetainedLeaf,
        inside: LoweringScope,
        paths: &mut PathCache,
        plan: &mut ExecutionPlan,
        pass: &OpenPass,
    ) -> Result<SimilarityReuse, DrawError> {
        let transform_bits = normalized_matrix_bits(inside.transform);
        let placement = inside.placement();
        match self.similarity.entry(key) {
            Entry::Occupied(occupied) => {
                if occupied.get().leaf_id == *leaf.id() {
                    let entry = occupied.into_mut();
                    entry.retention = CacheRetention::UsedThisFrame;
                    let SimilarityLeafState::Eligible {
                        paths: cached_paths,
                        last_transform,
                        last_ops,
                    } = &mut entry.state
                    else {
                        return Ok(SimilarityReuse::Fallback);
                    };
                    if *last_transform != transform_bits {
                        let Some(ops) = lower_similarity_paths(cached_paths, inside.transform)?
                        else {
                            return Ok(SimilarityReuse::Fallback);
                        };
                        *last_transform = transform_bits;
                        *last_ops = LoweredLeafOps::new(ops, LocalShapeArena::default());
                    }
                    return Ok(SimilarityReuse::Reused(emit_ops_with_lowering(
                        EmittedOps {
                            lowered: last_ops,
                            shape_base: 0,
                            outline_base: 0,
                        },
                        placement,
                        plan,
                        pass,
                    )));
                }
                match build_similarity_leaf(leaf.commands(), inside.transform, paths) {
                    Ok(state) => {
                        let reuse = emit_similarity_state(&state, placement, plan, pass);
                        let entry = occupied.into_mut();
                        entry.leaf_id = leaf.id().clone();
                        entry.state = state;
                        entry.retention = CacheRetention::UsedThisFrame;
                        Ok(reuse)
                    }
                    Err(failure) => {
                        drop(occupied.remove());
                        Err(failure)
                    }
                }
            }
            Entry::Vacant(vacant) => {
                let state = build_similarity_leaf(leaf.commands(), inside.transform, paths)?;
                let inserted = vacant.insert(CachedSimilarityLeaf {
                    leaf_id: leaf.id().clone(),
                    state,
                    retention: CacheRetention::UsedThisFrame,
                });
                Ok(emit_similarity_state(
                    &inserted.state,
                    placement,
                    plan,
                    pass,
                ))
            }
        }
    }

    fn lower_exact(
        &mut self,
        occurrence: u32,
        transform_bits: [u64; 6],
        leaf: &RetainedLeaf,
        transform: AffineTransform,
        blend: BlendMode,
        paths: &mut PathCache,
    ) -> Result<&CachedLoweredLeaf, DrawError> {
        let mut ops = Vec::new();
        let lowered = lower_leaf_into(leaf, transform, blend, paths, &mut ops);
        match self.entries.entry(leaf.resident_id().clone()) {
            Entry::Occupied(mut occupied) => match lowered {
                Ok((shapes, culled_count)) => {
                    let cached = CachedLoweredLeaf {
                        leaf_id: leaf.id().clone(),
                        lowered: LoweredLeafOps::new(ops, shapes),
                        culled_count,
                        retention: CacheRetention::UsedThisFrame,
                    };
                    Ok(occupied.into_mut().insert_or_replace(
                        occurrence,
                        transform_bits,
                        blend,
                        cached,
                    ))
                }
                Err(failure) => {
                    if occupied
                        .get_mut()
                        .remove_variant(occurrence, transform_bits, blend)
                        == SlotOccupancy::Empty
                    {
                        drop(occupied.remove());
                    }
                    Err(failure)
                }
            },
            Entry::Vacant(vacant) => {
                let (shapes, culled_count) = lowered?;
                let slot = vacant.insert(ResidentLeafSlot {
                    used_count: 1,
                    first: CachedLeafVariant {
                        occurrence,
                        transform: transform_bits,
                        blend,
                        cached: CachedLoweredLeaf {
                            leaf_id: leaf.id().clone(),
                            lowered: LoweredLeafOps::new(ops, shapes),
                            culled_count,
                            retention: CacheRetention::UsedThisFrame,
                        },
                    },
                    extra: Vec::new(),
                });
                Ok(&slot.first.cached)
            }
        }
    }

    pub(super) fn forget_unused(&mut self) {
        self.similarity_occurrences.clear();
        self.entries.retain(|_, slot| slot.advance_frame());
        self.similarity
            .retain(|_, cached| cached.retention.advance_frame());
    }
}

#[cfg(test)]
mod tests;
