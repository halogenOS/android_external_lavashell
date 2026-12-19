// SPDX-License-Identifier: GPL-3.0-only
use super::PieceSource;
use super::drawn_pixels::DrawnPixels;
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::AtlasPage;
use crate::steps::{ImageTexture, Shading};
use lavashell_draw::FastHashBuilder;
use lavashell_draw_shaders::{
    BlendRoute, Brushing, Partition, ShaderFeature, ShaderFeatures, ShaderGroup,
};
use lavashell_enum_values::FlagSet;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AxisShapeRunState {
    group: ShaderGroup,
    needs: ShaderFeatures,
    promoted_to_axis: bool,
}

#[derive(Debug)]
pub(super) enum RunCandidates {
    One(usize),
    Two([usize; 2]),
    Many(Vec<usize>),
}

impl RunCandidates {
    pub(super) const fn one(index: usize) -> Self {
        Self::One(index)
    }

    pub(super) fn push(&mut self, index: usize, pool: &mut Vec<Vec<usize>>) {
        match self {
            Self::One(first) => {
                *self = Self::Two([*first, index]);
            }
            Self::Two([first, second]) => {
                let mut list = pool.pop().unwrap_or_default();
                list.clear();
                list.extend_from_slice(&[*first, *second, index]);
                *self = Self::Many(list);
            }
            Self::Many(list) => list.push(index),
        }
    }

    pub(super) fn recycle_into(self, pool: &mut Vec<Vec<usize>>) {
        if let Self::Many(mut list) = self {
            list.clear();
            pool.push(list);
        }
    }

    pub(super) fn as_slice(&self) -> &[usize] {
        match self {
            Self::One(first) => std::slice::from_ref(first),
            Self::Two(pair) => pair.as_slice(),
            Self::Many(list) => list.as_slice(),
        }
    }

    pub(super) fn record_in<K: Eq + std::hash::Hash>(
        map: &mut HashMap<K, Self, FastHashBuilder>,
        key: K,
        index: usize,
        pool: &mut Vec<Vec<usize>>,
    ) {
        if let Some(entry) = map.get_mut(&key) {
            entry.push(index, pool);
        } else {
            map.extend([(key, Self::one(index))]);
        }
    }

    pub(super) fn first_at_or_after(&self, min_index: usize) -> Option<usize> {
        let slice = self.as_slice();
        let at = slice.partition_point(|&idx| idx < min_index);
        slice.get(at).copied()
    }
}

#[derive(Debug, Default)]
pub(super) struct AxisShapeRuns {
    by_route: Vec<(BlendRoute, RunCandidates)>,
}

pub(super) fn is_axis_coalescible(group: ShaderGroup) -> bool {
    let features = group.features();
    features.contains(ShaderFeature::PartialCoverage)
        && features.is_subset_of(ShaderFeatures::new([
            ShaderFeature::PartialCoverage,
            ShaderFeature::AxisRounded,
        ]))
}

pub(super) const fn is_solid_shape<Sampling>(source: &PieceSource<Sampling>) -> bool {
    matches!(
        source,
        PieceSource::Brushed {
            mask: None,
            image: None
        }
    )
}

impl AxisShapeRunState {
    pub(super) fn from_piece<Sampling>(
        source: &PieceSource<Sampling>,
        group: ShaderGroup,
        needs: ShaderFeatures,
    ) -> Option<Self> {
        (is_solid_shape(source) && is_axis_coalescible(group)).then_some(Self {
            group,
            needs,
            promoted_to_axis: false,
        })
    }

    pub(super) fn merge(self, incoming: Self, partition: &Partition) -> Option<Self> {
        let combined_needs = self.needs.union(incoming.needs);
        let (group, promoted_here) = if self.group == incoming.group {
            (self.group, false)
        } else {
            let promoted = partition.group_of(combined_needs);
            if !is_axis_coalescible(promoted) {
                return None;
            }
            (promoted, true)
        };
        Some(Self {
            group,
            needs: combined_needs,
            promoted_to_axis: self.promoted_to_axis || incoming.promoted_to_axis || promoted_here,
        })
    }

    pub(super) const fn shading<Sampling>(self) -> Shading<Sampling> {
        Shading::Built(Brushing::Shape, self.group)
    }

    pub(super) const fn promoted_to_axis(self) -> bool {
        self.promoted_to_axis
    }
}

impl AxisShapeRuns {
    pub(super) fn candidates(&self, route: BlendRoute) -> Option<&[usize]> {
        self.by_route
            .iter()
            .find(|(existing, _)| *existing == route)
            .map(|(_, candidates)| candidates.as_slice())
    }

    pub(super) fn record(&mut self, route: BlendRoute, index: usize, pool: &mut Vec<Vec<usize>>) {
        if let Some((_, existing)) = self
            .by_route
            .iter_mut()
            .find(|(existing, _)| *existing == route)
        {
            existing.push(index, pool);
        } else {
            self.by_route.push((route, RunCandidates::one(index)));
        }
    }

    pub(super) fn clear_into(&mut self, pool: &mut Vec<Vec<usize>>) {
        for (_, candidates) in self.by_route.drain(..) {
            candidates.recycle_into(pool);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct RunKey<Sampling> {
    pub(super) route: BlendRoute,
    pub(super) source: PieceSource<Sampling>,
    pub(super) shading: Shading<Sampling>,
}

#[derive(Debug)]
pub(super) struct OpenRunIndex<Sampling> {
    pub(super) runs_by_key: HashMap<RunKey<Sampling>, RunCandidates, FastHashBuilder>,
    pub(super) axis_shape_runs: AxisShapeRuns,
    pub(super) drawn: DrawnPixels,
    candidate_pool: Vec<Vec<usize>>,
}

impl<Sampling> Default for OpenRunIndex<Sampling> {
    fn default() -> Self {
        Self {
            runs_by_key: HashMap::with_hasher(FastHashBuilder::new()),
            axis_shape_runs: AxisShapeRuns::default(),
            drawn: DrawnPixels::default(),
            candidate_pool: Vec::new(),
        }
    }
}

impl<Sampling> OpenRunIndex<Sampling> {
    pub(super) fn record_exact(&mut self, key: RunKey<Sampling>, index: usize)
    where
        Sampling: Eq + std::hash::Hash,
    {
        RunCandidates::record_in(&mut self.runs_by_key, key, index, &mut self.candidate_pool);
    }

    pub(super) fn record_axis_shape(&mut self, route: BlendRoute, index: usize) {
        self.axis_shape_runs
            .record(route, index, &mut self.candidate_pool);
    }

    pub(super) fn clear(&mut self) {
        for (_, candidates) in self.runs_by_key.drain() {
            candidates.recycle_into(&mut self.candidate_pool);
        }
        self.axis_shape_runs.clear_into(&mut self.candidate_pool);
        self.drawn.clear();
    }
}

#[derive(Debug)]
pub(super) enum RunState<Sampling> {
    AxisShape {
        route: BlendRoute,
        shape: AxisShapeRunState,
    },
    Exact(RunKey<Sampling>),
}

impl<Sampling> RunState<Sampling> {
    pub(super) fn clear_textures(&mut self) {
        if let Self::Exact(key) = self {
            key.source.clear_textures();
        }
    }
}

impl<Sampling: ExternalSamplingKey> RunState<Sampling> {
    pub(super) const fn route(&self) -> BlendRoute {
        match self {
            Self::AxisShape { route, .. } => *route,
            Self::Exact(key) => key.route,
        }
    }

    pub(super) fn shading(&self) -> Shading<Sampling> {
        match self {
            Self::AxisShape { shape, .. } => shape.shading(),
            Self::Exact(key) => key.shading,
        }
    }

    pub(super) fn promoted_to_axis(&self) -> bool {
        match self {
            Self::AxisShape { shape, .. } => shape.promoted_to_axis(),
            Self::Exact(_) => false,
        }
    }

    pub(super) fn take_textures(&mut self) -> (Option<AtlasPage>, Option<ImageTexture<Sampling>>) {
        match self {
            Self::AxisShape { .. } => (None, None),
            Self::Exact(key) => key.source.take_textures(),
        }
    }

    pub(super) fn matches_exact(&self, key: &RunKey<Sampling>) -> bool {
        matches!(self, Self::Exact(existing) if existing == key)
    }

    pub(super) const fn axis_shape(&self) -> Option<AxisShapeRunState> {
        match self {
            Self::AxisShape { shape, .. } => Some(*shape),
            Self::Exact(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavashell_draw::BlendMode;

    #[test]
    fn axis_shape_runs_tracks_every_blend_route_and_clears_warm_storage() {
        let mut runs = AxisShapeRuns::default();
        let mut pool = Vec::new();
        let routes = [BlendRoute::Overwrite, BlendRoute::DestinationRead]
            .into_iter()
            .chain(BlendMode::ALL.into_iter().map(BlendRoute::SingleSource))
            .chain(BlendMode::ALL.into_iter().map(BlendRoute::DualSource));

        for (index, route) in routes.enumerate() {
            runs.record(route, index, &mut pool);
            runs.record(route, index + 100, &mut pool);
            assert_eq!(runs.candidates(route), Some(&[index, index + 100][..]));
        }
        assert_eq!(runs.by_route.len(), 2 + 2 * BlendMode::ALL.len());

        let capacity_before_clear = runs.by_route.capacity();
        runs.clear_into(&mut pool);
        assert!(runs.by_route.is_empty());
        assert_eq!(runs.by_route.capacity(), capacity_before_clear);
        assert_eq!(pool, Vec::<Vec<usize>>::new());
        for route in [
            BlendRoute::Overwrite,
            BlendRoute::DestinationRead,
            BlendRoute::SingleSource(BlendMode::SrcOver),
            BlendRoute::DualSource(BlendMode::Src),
        ] {
            assert_eq!(runs.candidates(route), None);
        }
    }

    #[test]
    fn run_candidates_stays_inline_up_to_two_and_recycles_spilled_vecs() {
        let mut pool = Vec::new();
        let mut candidates = RunCandidates::one(1);
        assert!(matches!(candidates, RunCandidates::One(1)));
        assert_eq!(candidates.as_slice(), &[1]);

        candidates.push(3, &mut pool);
        assert!(matches!(candidates, RunCandidates::Two([1, 3])));
        assert_eq!(candidates.as_slice(), &[1, 3]);
        assert_eq!(candidates.first_at_or_after(2), Some(3));
        assert_eq!(candidates.first_at_or_after(4), None);

        candidates.push(5, &mut pool);
        assert!(matches!(candidates, RunCandidates::Many(_)));
        assert_eq!(candidates.as_slice(), &[1, 3, 5]);
        let spilled_ptr = candidates.as_slice().as_ptr();

        candidates.push(7, &mut pool);
        assert_eq!(candidates.as_slice(), &[1, 3, 5, 7]);
        assert_eq!(candidates.first_at_or_after(4), Some(5));
        assert_eq!(candidates.first_at_or_after(8), None);

        candidates.recycle_into(&mut pool);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool[0], Vec::<usize>::new());

        let mut reused = RunCandidates::one(10);
        for next in [20, 30] {
            reused.push(next, &mut pool);
        }
        assert_eq!(pool, Vec::<Vec<usize>>::new());
        assert_eq!(reused.as_slice(), &[10, 20, 30]);
        assert_eq!(reused.as_slice().as_ptr(), spilled_ptr);
    }
}
