// SPDX-License-Identifier: GPL-3.0-only
use super::super::{encloses, encloses_any};
use crate::error::GpuDrawError;
use crate::packing::axis_rrect::{AxisRrectGeometry, Containment, PrecomputedNarrowed};
use crate::packing::entry_count;
use crate::packing::needs::PieceNeeds;
use crate::word_space::{narrow_to_f32, rect_edges};
use lavashell_draw::{ClipStack, DrawError, PixelRect, Placement, RoundedRectShape};
use lavashell_draw_shaders::ShaderFeature;

const THE_WHOLE_PLANE: [f32; 4] = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::packing) struct ClipRegion {
    pub(in crate::packing) quad: PixelRect,
    pub(in crate::packing) axis_shape: Option<AxisRrectGeometry>,
}

impl ClipRegion {
    pub(in crate::packing) const fn rect(quad: PixelRect) -> Self {
        Self {
            quad,
            axis_shape: None,
        }
    }

    pub(in crate::packing) const fn axis_rrect(
        quad: PixelRect,
        geometry: AxisRrectGeometry,
    ) -> Self {
        Self {
            quad,
            axis_shape: Some(geometry),
        }
    }

    pub(in crate::packing) const fn with_axis_shape(
        quad: PixelRect,
        axis_shape: Option<AxisRrectGeometry>,
    ) -> Self {
        Self { quad, axis_shape }
    }

    pub(in crate::packing) fn placed_by(self, placement: Placement) -> Option<Self> {
        let quad = placement.visible(self.quad)?;
        let axis_shape = self
            .axis_shape
            .and_then(|shape| shape.translated(placement.offset().map(f64::from)));
        Some(Self { quad, axis_shape })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RoundedClipAxis {
    geometry: AxisRrectGeometry,
    narrowed: PrecomputedNarrowed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::packing) struct RoundedClipGeometry {
    bands: [Option<PixelRect>; 2],
    axis: Option<RoundedClipAxis>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RoundedClip {
    pub(super) outline_at: u32,
    pub(super) geometry: RoundedClipGeometry,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::packing) struct ClipLists {
    pub(super) at: [u32; 2],
    pub(super) needs: PieceNeeds,
    pub(super) outline_needs: PieceNeeds,
    pub(super) rounded: Vec<RoundedClip>,
    pub(super) cutout_holes: Vec<PixelRect>,
}

pub(super) enum FilteredRoundedClips {
    None {
        outlines_at: u32,
        outline_needs: PieceNeeds,
    },
    All {
        at: [u32; 2],
        count: usize,
        needs: PieceNeeds,
    },
    Subset {
        outlines_at: u32,
        outline_needs: PieceNeeds,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EdgeClips {
    Free,
    Present,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::packing) enum PlacementClipShape {
    BoxOnly,
    Curved,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::packing) struct PackedClip {
    pub(in crate::packing) words: [u32; 4],
    pub(in crate::packing) bounds: [f32; 4],
    pub(in crate::packing) needs: PieceNeeds,
}

impl PackedClip {
    pub(in crate::packing) const fn has_box_clip(&self) -> bool {
        self.words[2] != 0
    }

    pub(in crate::packing) fn intersect_box_bounds(
        self,
        bounds: [f32; 4],
    ) -> Result<Self, DrawError> {
        let existing = PixelRect::from_edges(
            f64::from(self.bounds[0]),
            f64::from(self.bounds[1]),
            f64::from(self.bounds[2]),
            f64::from(self.bounds[3]),
        )?;
        let added = PixelRect::from_edges(
            f64::from(bounds[0]),
            f64::from(bounds[1]),
            f64::from(bounds[2]),
            f64::from(bounds[3]),
        )?;
        let intersected = match existing.intersect(added) {
            Some(rect) => narrow_to_f32(rect_edges(rect))?,
            None => [0.0; 4],
        };
        Ok(Self {
            bounds: intersected,
            ..self
        })
    }

    pub(in crate::packing) fn without_redundant_box_clip(self, bounds: [f32; 4]) -> Self {
        let is_box_only = self.needs == PieceNeeds::default()
            && self.words[0] == 0
            && self.words[1] == 0
            && self.has_box_clip();
        let encloses_bounds = self.bounds[0] <= bounds[0]
            && self.bounds[1] <= bounds[1]
            && bounds[2] <= self.bounds[2]
            && bounds[3] <= self.bounds[3];
        if is_box_only && encloses_bounds {
            Self::default()
        } else {
            self
        }
    }
}

pub(super) fn clip_bounds(clip: ClipStack) -> Result<[f32; 4], DrawError> {
    match clip.bounds() {
        Some(bounds) => narrow_to_f32(rect_edges(bounds)),
        None => Ok(THE_WHOLE_PLANE),
    }
}

pub(super) fn clip_bounds_intersection(clip: ClipStack, quad: PixelRect) -> Option<PixelRect> {
    match clip.bounds() {
        Some(bounds) => quad.intersect(bounds),
        None => Some(quad),
    }
}

pub(super) fn effective_clip_quad(clip: ClipStack, quad: PixelRect) -> PixelRect {
    clip_bounds_intersection(clip, quad).unwrap_or(quad)
}

pub(super) fn edge_free_clip(
    clip: ClipStack,
    quad: PixelRect,
    outlines_at: impl FnOnce() -> Result<u32, GpuDrawError>,
    outline_needs: PieceNeeds,
) -> Result<PackedClip, GpuDrawError> {
    if outline_needs == PieceNeeds::default()
        && clip.bounds().is_none_or(|bounds| encloses(bounds, quad))
    {
        return Ok(PackedClip::default());
    }
    Ok(PackedClip {
        words: [0, 0, 1, outlines_at()?],
        bounds: clip_bounds(clip)?,
        needs: outline_needs.clipped(),
    })
}

impl RoundedClipGeometry {
    pub(super) fn from_shape(shape: &RoundedRectShape) -> Result<Self, DrawError> {
        Ok(Self {
            bands: shape.inscribed_bands()?,
            axis: AxisRrectGeometry::of(shape).map(|geometry| RoundedClipAxis {
                geometry,
                narrowed: geometry.narrowed(),
            }),
        })
    }

    pub(super) fn encloses(&self, region: ClipRegion) -> Result<Containment, DrawError> {
        if encloses_any(self.bands, region.quad) {
            return Ok(Containment::Enclosed);
        }
        let Some(clip_axis) = self.axis else {
            return Ok(Containment::Protruding);
        };
        if clip_axis
            .geometry
            .contains_rect_using_narrowed(clip_axis.narrowed, region.quad)?
            == Containment::Enclosed
        {
            return Ok(Containment::Enclosed);
        }
        match region.axis_shape {
            Some(drawn) => clip_axis
                .geometry
                .contains_strict_using_narrowed(clip_axis.narrowed, &drawn),
            None => Ok(Containment::Protruding),
        }
    }
}

pub(super) fn protruding_rounded_count(
    rounded: impl IntoIterator<Item = Result<RoundedClipGeometry, DrawError>>,
    region: ClipRegion,
) -> Result<usize, DrawError> {
    let mut remaining = 0;
    for geometry in rounded {
        if geometry?.encloses(region)? == Containment::Protruding {
            remaining += 1;
        }
    }
    Ok(remaining)
}

impl ClipLists {
    pub(super) fn remaining_rounded_count(&self, region: ClipRegion) -> Result<usize, DrawError> {
        protruding_rounded_count(self.rounded.iter().map(|entry| Ok(entry.geometry)), region)
    }

    pub(super) fn edge_clips(&self, region: ClipRegion) -> Result<EdgeClips, DrawError> {
        if self.outline_needs != PieceNeeds::default() || self.remaining_rounded_count(region)? > 0
        {
            Ok(EdgeClips::Present)
        } else {
            Ok(EdgeClips::Free)
        }
    }

    pub(super) fn needs_within(&self, region: ClipRegion) -> Result<PieceNeeds, GpuDrawError> {
        rounded_clip_needs(self.remaining_rounded_count(region)?, self.outline_needs)
    }

    pub(super) fn filter_for(
        &self,
        region: ClipRegion,
        outlines: &mut Vec<u32>,
    ) -> Result<FilteredRoundedClips, DrawError> {
        let [all_rounded_at, outlines_at] = self.at;
        let total = self.rounded.len();
        outlines.clear();
        for entry in &self.rounded {
            if entry.geometry.encloses(region)? == Containment::Protruding {
                outlines.push(entry.outline_at);
            }
        }
        let kept_count = outlines.len();
        if kept_count == 0 {
            Ok(FilteredRoundedClips::None {
                outlines_at,
                outline_needs: self.outline_needs,
            })
        } else if kept_count == total {
            Ok(FilteredRoundedClips::All {
                at: [all_rounded_at, outlines_at],
                count: total,
                needs: self.needs,
            })
        } else {
            Ok(FilteredRoundedClips::Subset {
                outlines_at,
                outline_needs: self.outline_needs,
            })
        }
    }
}

pub(super) fn rounded_clip_needs(
    remaining: usize,
    outline_needs: PieceNeeds,
) -> Result<PieceNeeds, GpuDrawError> {
    let rounded_needs = if remaining == 0 {
        PieceNeeds::default()
    } else {
        PieceNeeds::regions(ShaderFeature::Edges, entry_count(remaining)?)
    };
    Ok(rounded_needs.and(outline_needs).clipped())
}

pub(super) fn clip_region_needs_from(
    clip: ClipStack,
    region: ClipRegion,
    needs_for_target: impl FnOnce(ClipRegion) -> Result<PieceNeeds, GpuDrawError>,
) -> Result<PieceNeeds, GpuDrawError> {
    let Some(effective) = clip_bounds_intersection(clip, region.quad) else {
        return Ok(PieceNeeds::default());
    };
    let target = ClipRegion::with_axis_shape(effective, region.axis_shape);
    let needs = needs_for_target(target)?;
    let box_needs = match box_clip_coverage(Some(clip), [0, 0], &[region.quad.covered_pixels()])? {
        BoxClipCoverage::Partial => PieceNeeds::partial_coverage(),
        BoxClipCoverage::Full => PieceNeeds::default(),
    };
    Ok(needs.and(box_needs))
}

pub(super) fn clip_region_needs(
    lists: Option<&ClipLists>,
    clip: ClipStack,
    region: ClipRegion,
) -> Result<PieceNeeds, GpuDrawError> {
    clip_region_needs_from(clip, region, |target| match lists {
        Some(lists) => lists.needs_within(target),
        None => Ok(PieceNeeds::default()),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::packing) enum BoxClipCoverage {
    Full,
    Partial,
}

pub(in crate::packing) fn box_clip_coverage(
    clip: Option<ClipStack>,
    offset: [i32; 2],
    quads: &[PixelRect],
) -> Result<BoxClipCoverage, DrawError> {
    let Some(bounds) = clip.and_then(|stack| stack.bounds()) else {
        return Ok(BoxClipCoverage::Full);
    };
    let clip_bounds = narrow_to_f32(rect_edges(bounds))?;
    if clip_bounds[0] < clip_bounds[2]
        && clip_bounds[1] < clip_bounds[3]
        && clip_bounds.iter().all(|edge| edge.fract() == 0.0)
    {
        return Ok(BoxClipCoverage::Full);
    }
    let [dx, dy] = offset.map(f64::from);
    let cuts = quads.iter().any(|&quad| {
        let [min_x, min_y, max_x, max_y] = rect_edges(quad);
        f64::from(clip_bounds[0]) > min_x + dx
            || f64::from(clip_bounds[1]) > min_y + dy
            || f64::from(clip_bounds[2]) < max_x + dx
            || f64::from(clip_bounds[3]) < max_y + dy
    });
    Ok(if cuts {
        BoxClipCoverage::Partial
    } else {
        BoxClipCoverage::Full
    })
}
