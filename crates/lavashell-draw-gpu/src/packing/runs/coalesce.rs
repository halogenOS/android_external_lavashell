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
    Many(Vec<usize>),
}

impl RunCandidates {
    pub(super) const fn one(index: usize) -> Self {
        Self::One(index)
    }

    pub(super) fn push(&mut self, index: usize) {
        match self {
            Self::One(first) => *self = Self::Many(vec![*first, index]),
            Self::Many(list) => list.push(index),
        }
    }

    pub(super) fn as_slice(&self) -> &[usize] {
        match self {
            Self::One(first) => std::slice::from_ref(first),
            Self::Many(list) => list.as_slice(),
        }
    }

    pub(super) fn record_in<K: Eq + std::hash::Hash>(
        map: &mut HashMap<K, Self, FastHashBuilder>,
        key: K,
        index: usize,
    ) {
        if let Some(entry) = map.get_mut(&key) {
            entry.push(index);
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

    pub(super) fn record(&mut self, route: BlendRoute, index: usize) {
        if let Some((_, existing)) = self
            .by_route
            .iter_mut()
            .find(|(existing, _)| *existing == route)
        {
            existing.push(index);
        } else {
            self.by_route.push((route, RunCandidates::one(index)));
        }
    }

    pub(super) fn clear(&mut self) {
        self.by_route.clear();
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
}

impl<Sampling> Default for OpenRunIndex<Sampling> {
    fn default() -> Self {
        Self {
            runs_by_key: HashMap::with_hasher(FastHashBuilder::new()),
            axis_shape_runs: AxisShapeRuns::default(),
            drawn: DrawnPixels::default(),
        }
    }
}

impl<Sampling> OpenRunIndex<Sampling> {
    pub(super) fn clear(&mut self) {
        self.runs_by_key.clear();
        self.axis_shape_runs.clear();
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
        let routes = [BlendRoute::Overwrite, BlendRoute::DestinationRead]
            .into_iter()
            .chain(BlendMode::ALL.into_iter().map(BlendRoute::SingleSource))
            .chain(BlendMode::ALL.into_iter().map(BlendRoute::DualSource));

        for (index, route) in routes.enumerate() {
            runs.record(route, index);
            runs.record(route, index + 100);
            assert_eq!(runs.candidates(route), Some(&[index, index + 100][..]));
        }
        assert_eq!(runs.by_route.len(), 2 + 2 * BlendMode::ALL.len());

        let capacity_before_clear = runs.by_route.capacity();
        runs.clear();
        assert!(runs.by_route.is_empty());
        assert_eq!(runs.by_route.capacity(), capacity_before_clear);
        for route in [
            BlendRoute::Overwrite,
            BlendRoute::DestinationRead,
            BlendRoute::SingleSource(BlendMode::SrcOver),
            BlendRoute::DualSource(BlendMode::Src),
        ] {
            assert_eq!(runs.candidates(route), None);
        }
    }
}
