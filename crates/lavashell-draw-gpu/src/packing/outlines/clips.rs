// SPDX-License-Identifier: GPL-3.0-only
mod lists;

use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::axis_rrect::{AxisRrectGeometry, Containment};
use crate::packing::drawn_quads::DrawnQuads;
use crate::packing::needs::PieceNeeds;
use crate::packing::{Packing, entry_count};
use lavashell_draw::{ClipOutline, ClipSide, ClipStack, DrawError, PixelRect, Placement, ShapeId};
use lavashell_draw_shaders::ShaderFeature;
use lavashell_draw_shaders::records::{PlacementRecord, Words};
use lavashell_draw_shaders::shader_codes::{ClipOutlineKind, ShaderCode};
pub(in crate::packing) use lists::{
    BoxClipCoverage, ClipLists, ClipRegion, PackedClip, PlacementClipShape, RoundedClipGeometry,
    box_clip_coverage,
};
use lists::{
    EdgeClips, FilteredRoundedClips, RoundedClip, clip_bounds, clip_bounds_intersection,
    clip_region_needs, clip_region_needs_from, edge_free_clip, effective_clip_quad,
    protruding_rounded_count, rounded_clip_needs,
};
use std::collections::hash_map::Entry;

fn has_rounded_clips(clip: ClipStack) -> bool {
    clip.shape_ids().len() > 0
}

fn evaluate_drawn_clip_needs(
    quad: PixelRect,
    axis_shape: Option<AxisRrectGeometry>,
    drawn: &DrawnQuads,
    mut region_needs: impl FnMut(ClipRegion) -> Result<PieceNeeds, GpuDrawError>,
) -> Result<PieceNeeds, GpuDrawError> {
    let coarse = region_needs(ClipRegion::with_axis_shape(quad, axis_shape))?;
    if coarse == PieceNeeds::default() || axis_shape.is_some() || drawn.len() <= 1 {
        return Ok(coarse);
    }
    let mut refined = PieceNeeds::default();
    for rect in drawn.iter() {
        refined = refined.and(region_needs(ClipRegion::rect(rect))?);
    }
    Ok(refined)
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    fn is_box_only_clip(&self, clip: ClipStack) -> bool {
        !has_rounded_clips(clip) && self.shapes.outline_clips(clip).is_empty()
    }

    fn with_clip_lists<Value>(
        &mut self,
        clip: ClipStack,
        read: impl FnOnce(&ClipLists) -> Value,
    ) -> Result<Value, GpuDrawError> {
        if let Some(lists) = self.range().cached_clip_lists(clip) {
            return Ok(read(lists));
        }
        let lists = self.build_clip_lists(clip)?;
        let lists = self.range().insert_clip_lists(clip, lists);
        Ok(read(lists))
    }

    pub(in crate::packing) fn clip(
        &mut self,
        clip: Option<ClipStack>,
    ) -> Result<PackedClip, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(PackedClip::default());
        };
        if self.is_box_only_clip(clip) {
            return Ok(PackedClip {
                words: [0, 0, 1, self.empty_outline_clips()?],
                bounds: clip_bounds(clip)?,
                needs: PieceNeeds::default(),
            });
        }
        let ([rounded_at, outlines_at], count, needs) =
            self.with_clip_lists(clip, |lists| (lists.at, lists.rounded.len(), lists.needs))?;
        Ok(PackedClip {
            words: [rounded_at, entry_count(count)?, 1, outlines_at],
            bounds: clip_bounds(clip)?,
            needs,
        })
    }

    fn rounded_clip_geometry(&mut self, id: ShapeId) -> Result<RoundedClipGeometry, DrawError> {
        match self.data.rounded_clip_geometries.entry(id) {
            Entry::Occupied(entry) => Ok(*entry.get()),
            Entry::Vacant(entry) => {
                let shape = self.shapes.shape(id).ok_or(DrawError::MissingShape)?;
                let geometry = RoundedClipGeometry::from_shape(shape)?;
                Ok(*entry.insert(geometry))
            }
        }
    }

    fn remaining_rounded_count(
        &mut self,
        clip: ClipStack,
        target: ClipRegion,
    ) -> Result<usize, DrawError> {
        if let Some(lists) = self.range_ref().clip_lists(clip) {
            return lists.remaining_rounded_count(target);
        }
        protruding_rounded_count(
            clip.shape_ids().map(|id| self.rounded_clip_geometry(id)),
            target,
        )
    }

    fn clip_region_needs_uncached_rounded(
        &mut self,
        clip: ClipStack,
        region: ClipRegion,
    ) -> Result<PieceNeeds, GpuDrawError> {
        clip_region_needs_from(clip, region, |target| {
            let remaining = self.remaining_rounded_count(clip, target)?;
            rounded_clip_needs(remaining, PieceNeeds::default())
        })
    }

    pub(in crate::packing) fn clip_needs_within(
        &mut self,
        clip: Option<ClipStack>,
        region: ClipRegion,
    ) -> Result<PieceNeeds, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(PieceNeeds::default());
        };
        if clip_bounds_intersection(clip, region.quad).is_none() {
            return Ok(PieceNeeds::default());
        }
        if self.is_box_only_clip(clip) {
            return clip_region_needs(None, clip, region);
        }
        if let Some(lists) = self.range().cached_clip_lists(clip) {
            return clip_region_needs(Some(lists), clip, region);
        }
        if self.shapes.outline_clips(clip).is_empty() {
            return self.clip_region_needs_uncached_rounded(clip, region);
        }
        self.with_clip_lists(clip, |lists| clip_region_needs(Some(lists), clip, region))?
    }

    pub(in crate::packing) fn clip_needs_within_drawn(
        &mut self,
        clip: ClipStack,
        quad: PixelRect,
        axis_shape: Option<AxisRrectGeometry>,
        drawn: &DrawnQuads,
    ) -> Result<PieceNeeds, GpuDrawError> {
        if clip_bounds_intersection(clip, quad).is_none() {
            return Ok(PieceNeeds::default());
        }
        if self.is_box_only_clip(clip) {
            return evaluate_drawn_clip_needs(quad, axis_shape, drawn, |region| {
                clip_region_needs(None, clip, region)
            });
        }
        if let Some(lists) = self.range().cached_clip_lists(clip) {
            return evaluate_drawn_clip_needs(quad, axis_shape, drawn, |region| {
                clip_region_needs(Some(lists), clip, region)
            });
        }
        if self.shapes.outline_clips(clip).is_empty() {
            return evaluate_drawn_clip_needs(quad, axis_shape, drawn, |region| {
                self.clip_region_needs_uncached_rounded(clip, region)
            });
        }
        self.with_clip_lists(clip, |lists| {
            evaluate_drawn_clip_needs(quad, axis_shape, drawn, |region| {
                clip_region_needs(Some(lists), clip, region)
            })
        })?
    }

    fn rounded_clips_enclose(
        &mut self,
        clip: ClipStack,
        target: ClipRegion,
    ) -> Result<Containment, DrawError> {
        if !has_rounded_clips(clip) || self.remaining_rounded_count(clip, target)? == 0 {
            Ok(Containment::Enclosed)
        } else {
            Ok(Containment::Protruding)
        }
    }

    pub(in crate::packing) fn rounded_clips_enclose_quad(
        &mut self,
        clip: ClipStack,
        quad: PixelRect,
    ) -> Result<Containment, DrawError> {
        let effective = ClipRegion::rect(effective_clip_quad(clip, quad));
        self.rounded_clips_enclose(clip, effective)
    }

    pub(in crate::packing) fn sharp_clip_within(
        &mut self,
        clip: ClipStack,
        quad: PixelRect,
    ) -> Result<PackedClip, GpuDrawError> {
        edge_free_clip(
            clip,
            quad,
            || self.empty_outline_clips(),
            PieceNeeds::default(),
        )
    }

    pub(in crate::packing) fn box_clip_with_bounds(
        &mut self,
        clip: PackedClip,
        bounds: [f32; 4],
    ) -> Result<PackedClip, GpuDrawError> {
        if clip.has_box_clip() {
            Ok(clip.intersect_box_bounds(bounds)?)
        } else {
            Ok(PackedClip {
                words: [0, 0, 1, self.empty_outline_clips()?],
                bounds,
                needs: clip.needs,
            })
        }
    }

    pub(in crate::packing) fn placement_clip_shape_within(
        &mut self,
        placement: Placement,
        local: ClipRegion,
    ) -> Result<PlacementClipShape, GpuDrawError> {
        let Some(clip) = placement.clip() else {
            return Ok(PlacementClipShape::BoxOnly);
        };
        if !self.shapes.outline_clips(clip).is_empty() {
            return Ok(PlacementClipShape::Curved);
        }
        let Some(target) = local.placed_by(placement) else {
            return Ok(PlacementClipShape::BoxOnly);
        };
        Ok(match self.rounded_clips_enclose(clip, target)? {
            Containment::Enclosed => PlacementClipShape::BoxOnly,
            Containment::Protruding => PlacementClipShape::Curved,
        })
    }

    pub(in crate::packing) fn clip_if_edge_free(
        &mut self,
        clip: Option<ClipStack>,
        quad: PixelRect,
    ) -> Result<Option<PackedClip>, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(Some(PackedClip::default()));
        };
        if self.is_box_only_clip(clip) {
            return self.sharp_clip_within(clip, quad).map(Some);
        }
        if let Some(lists) = self.range().cached_clip_lists(clip) {
            if lists.edge_clips(ClipRegion::rect(effective_clip_quad(clip, quad)))?
                == EdgeClips::Present
            {
                return Ok(None);
            }
            let outlines_at = lists.at[1];
            return edge_free_clip(clip, quad, || Ok(outlines_at), PieceNeeds::default()).map(Some);
        }
        if self.shapes.outline_clips(clip).is_empty()
            && self.rounded_clips_enclose_quad(clip, quad)? == Containment::Enclosed
        {
            return self.sharp_clip_within(clip, quad).map(Some);
        }
        Ok(None)
    }

    pub(in crate::packing) fn clip_within(
        &mut self,
        clip: Option<ClipStack>,
        region: ClipRegion,
    ) -> Result<PackedClip, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(PackedClip::default());
        };
        if self.is_box_only_clip(clip) {
            return edge_free_clip(
                clip,
                region.quad,
                || self.empty_outline_clips(),
                PieceNeeds::default(),
            );
        }
        let mut scratch = std::mem::take(&mut self.data.filtered_clip_scratch);
        let result = self.pack_filtered_clip(clip, region, &mut scratch);
        self.data.filtered_clip_scratch = scratch;
        result
    }

    fn pack_filtered_clip(
        &mut self,
        clip: ClipStack,
        region: ClipRegion,
        scratch: &mut Vec<u32>,
    ) -> Result<PackedClip, GpuDrawError> {
        let target =
            ClipRegion::with_axis_shape(effective_clip_quad(clip, region.quad), region.axis_shape);
        let filtered = self.with_clip_lists(clip, |lists| lists.filter_for(target, scratch))??;
        match filtered {
            FilteredRoundedClips::None {
                outlines_at,
                outline_needs,
            } => edge_free_clip(clip, region.quad, || Ok(outlines_at), outline_needs),
            FilteredRoundedClips::All {
                at: [rounded_at, outlines_at],
                count,
                needs,
            } => Ok(PackedClip {
                words: [rounded_at, entry_count(count)?, 1, outlines_at],
                bounds: clip_bounds(clip)?,
                needs,
            }),
            FilteredRoundedClips::Subset {
                outlines_at,
                outline_needs,
            } => {
                let count = entry_count(scratch.len())?;
                let rounded_at = self.filtered_rounded_clips(scratch)?;
                let rounded_needs = PieceNeeds::regions(ShaderFeature::Edges, count);
                Ok(PackedClip {
                    words: [rounded_at, count, 1, outlines_at],
                    bounds: clip_bounds(clip)?,
                    needs: rounded_needs.and(outline_needs).clipped(),
                })
            }
        }
    }

    fn empty_outline_clips(&mut self) -> Result<u32, GpuDrawError> {
        if let Some(at) = self.range_ref().empty_outlines_at {
            self.range().mark_reused_geometry_record();
            return Ok(at);
        }
        let at = self.range().words.push(&[0_u32; 4])?;
        self.range().empty_outlines_at = Some(at);
        Ok(at)
    }

    fn build_clip_lists(&mut self, clip: ClipStack) -> Result<ClipLists, GpuDrawError> {
        let (rounded_at, rounded_needs, rounded) = self.rounded_clips(clip)?;
        let (outlines_at, outline_needs, cutout_holes) = self.outline_clips(clip)?;
        Ok(ClipLists {
            at: [rounded_at, outlines_at],
            needs: rounded_needs.and(outline_needs).clipped(),
            outline_needs,
            rounded,
            cutout_holes,
        })
    }

    fn filtered_rounded_clips(&mut self, outlines: &[u32]) -> Result<u32, GpuDrawError> {
        if let Some(&at) = self.range_ref().filtered_clips_at.get(outlines) {
            self.range().mark_reused_geometry_record();
            return Ok(at);
        }
        let at = (self.range().words).extend(outlines.iter().map(|&outline| [outline, 0, 0, 0]))?;
        self.range()
            .filtered_clips_at
            .extend([(outlines.to_vec(), at)]);
        Ok(at)
    }

    pub(in crate::packing) fn clip_cutout_holes(&self, clip: Option<ClipStack>) -> &[PixelRect] {
        let Some(clip) = clip else {
            return &[];
        };
        if self.shapes.outline_clips(clip).is_empty() {
            return &[];
        }
        self.range_ref()
            .clip_lists(clip)
            .map_or(&[], |lists| lists.cutout_holes.as_slice())
    }

    pub(in crate::packing) fn placement(
        &mut self,
        placement: Placement,
    ) -> Result<[u32; 4], GpuDrawError> {
        if let Some(at) = self.range().placement_at.get(&placement) {
            return Ok([*at, 0, 0, 0]);
        }
        let at = if let Some(at) = self.range().header_record(placement)? {
            at
        } else {
            let record = self.placement_record(placement)?;
            self.range().words.push(&record)?
        };
        self.range().placement_at.extend([(placement, at)]);
        Ok([at, 0, 0, 0])
    }

    pub(in crate::packing) fn placement_record(
        &mut self,
        placement: Placement,
    ) -> Result<PlacementRecord, GpuDrawError> {
        let clip = self.clip(placement.clip())?;
        let [x, y] = placement.offset();
        Ok(PlacementRecord {
            offset: [x, y, 0, 0],
            clips: clip.words,
            clip_bounds: clip.bounds,
        })
    }

    fn rounded_clips(
        &mut self,
        clip: ClipStack,
    ) -> Result<(u32, PieceNeeds, Vec<RoundedClip>), GpuDrawError> {
        let mut rounded = Vec::with_capacity(clip.shape_ids().len());
        for id in clip.shape_ids() {
            let outline = self.outline(id)?;
            let geometry = self.rounded_clip_geometry(id)?;
            rounded.push(RoundedClip {
                outline_at: outline.at,
                geometry,
            });
        }
        let needs = if rounded.is_empty() {
            PieceNeeds::default()
        } else {
            PieceNeeds::regions(ShaderFeature::Edges, entry_count(rounded.len())?)
        };
        let at =
            (self.range().words).extend(rounded.iter().map(|entry| [entry.outline_at, 0, 0, 0]))?;
        Ok((at, needs, rounded))
    }

    fn outline_clips(
        &mut self,
        clip: ClipStack,
    ) -> Result<(u32, PieceNeeds, Vec<PixelRect>), GpuDrawError> {
        let clips = self.clips_of(clip);
        if clips.is_empty() {
            return Ok((
                self.empty_outline_clips()?,
                PieceNeeds::default(),
                Vec::new(),
            ));
        }
        let mut needs = PieceNeeds::default();
        let mut cutout_holes = Vec::new();
        let entries = (clips.iter())
            .map(|clip| {
                let side = clip.side().code();
                Ok(match clip.outline() {
                    ClipOutline::RoundedRect(id) => {
                        needs = needs.and(PieceNeeds::regions(ShaderFeature::Edges, 1));
                        let outline = self.outline(*id)?;
                        if clip.side() == ClipSide::Outside
                            && let Some(hole) = outline.hole
                        {
                            cutout_holes.push(hole);
                        }
                        [ClipOutlineKind::RoundedRect.code(), outline.at, side, 0]
                    }
                    ClipOutline::Path(path) => {
                        needs = needs.and(PieceNeeds::regions(ShaderFeature::Paths, 1));
                        [
                            ClipOutlineKind::Path.code(),
                            self.path(path)?,
                            side,
                            path.rule().code(),
                        ]
                    }
                    ClipOutline::Field(field) => {
                        let queried = match clip.side() {
                            ClipSide::Inside => field.bounds(),
                            ClipSide::Outside => field.reached(),
                        };
                        let packed = self.field(field, queried)?;
                        needs = needs.and(packed.needs);
                        [ClipOutlineKind::Field.code(), packed.at, side, 0]
                    }
                })
            })
            .collect::<Result<Vec<Words>, GpuDrawError>>()?;
        let header = [entry_count(entries.len())?, 0, 0, 0];
        let at = (self.range().words).extend(std::iter::once(header).chain(entries))?;
        Ok((at, needs, cutout_holes))
    }
}

#[cfg(test)]
mod tests {
    use super::super::encloses_any;
    use super::*;
    use crate::WorkingSpace;
    use crate::frame_inputs::RootInputs;
    use crate::packing::test_support::{NoExternalImages, NoPrograms, SurfacePacker};
    use crate::packing::{PieceRouting, RangeId};
    use crate::steps::RootStart;
    use lavashell_draw::{
        AffineTransform, CornerRadii, ExecutionPlan, FramePlanner, FrameSession, OutputColorSpace,
        OutputHeadroom, Paint, PixelExtent, RetainedLeaf, RoundedRect, RoundedRectShape,
        ScalarError, WorkingColor,
    };
    use lavashell_draw_shaders::{DualSource, Partition};

    fn rounded_only_clip_plan() -> Result<(ExecutionPlan, ClipStack, PixelExtent), GpuDrawError> {
        let outer = RoundedRect::new(
            PixelRect::from_edges(10.0, 10.0, 210.0, 150.0)?,
            CornerRadii::uniform(16.0)?,
        );
        let inner = RoundedRect::new(
            PixelRect::from_edges(20.0, 20.0, 200.0, 140.0)?,
            CornerRadii::uniform(12.0)?,
        );
        let probe = RoundedRect::sharp(PixelRect::from_edges(40.0, 40.0, 180.0, 120.0)?);
        let leaf = RetainedLeaf::record(|recorded| {
            recorded.fill_rounded_rect(
                probe,
                Paint::solid(WorkingColor::from_srgb_u8(200, 120, 60, 255)),
            );
        })?;
        let mut session = FrameSession::default();
        let extent = PixelExtent::new(256, 256)?;
        let mut draft = session.begin(extent);
        draft.draw(|root| {
            root.clipped(outer, |outer_clipped| {
                outer_clipped.clipped(inner, |inner_clipped| {
                    inner_clipped.place_retained(&leaf);
                });
            });
        });
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        let clip = plan
            .leaves()
            .iter()
            .find_map(|placed| placed.placement().clip())
            .ok_or(DrawError::MissingShape)?;
        Ok((plan, clip, extent))
    }

    fn packing_for<'a>(
        packer: &'a mut SurfacePacker,
        plan: &'a ExecutionPlan,
        extent: PixelExtent,
        partition: &'a Partition,
    ) -> Packing<'a, lavashell_test_draw_gpu::StandInSampling> {
        Packing {
            data: &mut packer.frame,
            target: RangeId::Frame,
            atlas: &mut packer.atlas,
            path_tiles: &mut packer.path_tiles,
            shapes: plan.shapes(),
            extent,
            dual_source: DualSource::Supported,
            programs: &NoPrograms,
            routing: PieceRouting {
                partition,
                workload: None,
            },
            root: RootInputs {
                external: &NoExternalImages,
                start: RootStart::Planned,
                output_headroom: OutputColorSpace::SrgbRgba8.headroom(),
            },
            working_space: WorkingSpace::LinearRec2020,
            op_used_optional_fallback: false,
        }
    }

    #[test]
    fn rounded_only_clip_needs_match_cached_clip_lists_without_building_outlines()
    -> Result<(), GpuDrawError> {
        let (plan, clip, extent) = rounded_only_clip_plan()?;
        let mut packer = SurfacePacker::new(256)?;
        let partition = Partition::specialized();
        let mut packing = packing_for(&mut packer, &plan, extent, &partition);

        let enclosed_rect = PixelRect::from_edges(40.0, 40.0, 180.0, 120.0)?;
        let corner_rect = PixelRect::from_edges(20.0, 20.0, 80.0, 80.0)?;
        let drawn_enclosed = DrawnQuads::from_slice(&[
            PixelRect::from_edges(40.0, 40.0, 100.0, 100.0)?,
            PixelRect::from_edges(110.0, 40.0, 170.0, 100.0)?,
        ]);
        let drawn_mixed = DrawnQuads::from_slice(&[
            PixelRect::from_edges(40.0, 40.0, 100.0, 100.0)?,
            PixelRect::from_edges(20.0, 20.0, 50.0, 50.0)?,
        ]);

        let uncached_enclosed =
            packing.clip_needs_within(Some(clip), ClipRegion::rect(enclosed_rect))?;
        let uncached_corner =
            packing.clip_needs_within(Some(clip), ClipRegion::rect(corner_rect))?;
        let uncached_drawn_enclosed =
            packing.clip_needs_within_drawn(clip, corner_rect, None, &drawn_enclosed)?;
        let uncached_drawn_mixed =
            packing.clip_needs_within_drawn(clip, corner_rect, None, &drawn_mixed)?;

        assert_eq!(uncached_enclosed, PieceNeeds::default());
        assert_eq!(uncached_drawn_enclosed, PieceNeeds::default());
        assert_ne!(uncached_corner, PieceNeeds::default());
        assert_eq!(uncached_drawn_mixed, uncached_corner);
        assert!(packing.range_ref().clip_lists(clip).is_none());
        assert!(packing.range_ref().outline_at.is_empty());
        assert!(!packing.range_ref().has_geometry_tables());

        packing.with_clip_lists(clip, |_| ())?;
        assert!(packing.range_ref().clip_lists(clip).is_some());

        assert_eq!(
            uncached_enclosed,
            packing.clip_needs_within(Some(clip), ClipRegion::rect(enclosed_rect))?
        );
        assert_eq!(
            uncached_corner,
            packing.clip_needs_within(Some(clip), ClipRegion::rect(corner_rect))?
        );
        assert_eq!(
            uncached_drawn_enclosed,
            packing.clip_needs_within_drawn(clip, corner_rect, None, &drawn_enclosed)?
        );
        assert_eq!(
            uncached_drawn_mixed,
            packing.clip_needs_within_drawn(clip, corner_rect, None, &drawn_mixed)?
        );
        Ok(())
    }

    #[test]
    fn clip_if_edge_free_handles_uncached_rounded_only_clip_without_building_lists()
    -> Result<(), GpuDrawError> {
        let (plan, clip, extent) = rounded_only_clip_plan()?;
        let mut packer = SurfacePacker::new(256)?;
        let partition = Partition::specialized();
        let mut packing = packing_for(&mut packer, &plan, extent, &partition);

        let enclosed_rect = PixelRect::from_edges(40.0, 40.0, 180.0, 120.0)?;
        let corner_rect = PixelRect::from_edges(20.0, 20.0, 80.0, 80.0)?;
        let box_clipped_mid_strip = PixelRect::from_edges(5.0, 50.0, 220.0, 110.0)?;

        let uncached_enclosed = packing.clip_if_edge_free(Some(clip), enclosed_rect)?;
        let uncached_corner = packing.clip_if_edge_free(Some(clip), corner_rect)?;
        assert_eq!(uncached_enclosed, Some(PackedClip::default()));
        assert_eq!(uncached_corner, None);
        assert!(packing.range_ref().clip_lists(clip).is_none());
        assert!(packing.range_ref().outline_at.is_empty());
        assert!(!packing.range_ref().has_geometry_tables());

        let uncached_box = packing.clip_if_edge_free(Some(clip), box_clipped_mid_strip)?;
        assert!(uncached_box.is_some());
        assert!(packing.range_ref().clip_lists(clip).is_none());
        assert!(packing.range_ref().outline_at.is_empty());

        packing.with_clip_lists(clip, |_| ())?;
        assert!(packing.range_ref().clip_lists(clip).is_some());

        assert_eq!(
            uncached_enclosed,
            packing.clip_if_edge_free(Some(clip), enclosed_rect)?
        );
        assert_eq!(
            uncached_corner,
            packing.clip_if_edge_free(Some(clip), corner_rect)?
        );
        assert_eq!(
            uncached_box,
            packing.clip_if_edge_free(Some(clip), box_clipped_mid_strip)?
        );
        Ok(())
    }

    fn uncached_encloses(
        shape: &RoundedRectShape,
        region: ClipRegion,
    ) -> Result<Containment, DrawError> {
        if encloses_any(shape.inscribed_bands()?, region.quad) {
            return Ok(Containment::Enclosed);
        }
        let Some(clip_axis) = AxisRrectGeometry::of(shape) else {
            return Ok(Containment::Protruding);
        };
        if clip_axis.contains_rect_using_narrowed(clip_axis.narrowed(), region.quad)?
            == Containment::Enclosed
        {
            return Ok(Containment::Enclosed);
        }
        match region.axis_shape {
            Some(drawn) => clip_axis.contains_strict(&drawn),
            None => Ok(Containment::Protruding),
        }
    }

    #[derive(Debug, PartialEq)]
    enum ContainmentOutcome {
        Ok(Containment),
        Scalar(ScalarError),
    }

    fn assert_encloses_matches_uncached(
        shape: &RoundedRectShape,
        cached: &RoundedClipGeometry,
        region: ClipRegion,
    ) -> Result<(), GpuDrawError> {
        let classify = |result: Result<Containment, DrawError>| match result {
            Ok(containment) => Ok(ContainmentOutcome::Ok(containment)),
            Err(DrawError::Scalar(error)) => Ok(ContainmentOutcome::Scalar(error)),
            Err(other) => Err(GpuDrawError::from(other)),
        };
        assert_eq!(
            classify(cached.encloses(region))?,
            classify(uncached_encloses(shape, region))?,
        );
        Ok(())
    }

    fn assert_cached_clip_shapes(
        packer: &SurfacePacker,
        plan: &ExecutionPlan,
        clip: ClipStack,
    ) -> Result<(), GpuDrawError> {
        assert_eq!(
            packer.frame.rounded_clip_geometries.len(),
            clip.shape_ids().len()
        );
        for id in clip.shape_ids() {
            let shape = plan.shapes().shape(id).ok_or(DrawError::MissingShape)?;
            assert_eq!(
                packer.frame.rounded_clip_geometries.get(&id),
                Some(&RoundedClipGeometry::from_shape(shape)?),
            );
        }
        Ok(())
    }

    #[test]
    fn rounded_clip_geometries_cache_stores_each_queried_shape_and_clears_across_frames()
    -> Result<(), GpuDrawError> {
        let outer = RoundedRect::new(
            PixelRect::from_edges(10.0, 10.0, 210.0, 150.0)?,
            CornerRadii::uniform(16.0)?,
        );
        let inner = RoundedRect::new(
            PixelRect::from_edges(20.0, 20.0, 200.0, 140.0)?,
            CornerRadii::uniform(12.0)?,
        );
        let first_rect = RoundedRect::sharp(PixelRect::from_edges(40.0, 40.0, 120.0, 100.0)?);
        let second_rect = RoundedRect::sharp(PixelRect::from_edges(125.0, 40.0, 180.0, 100.0)?);
        let first_leaf = RetainedLeaf::record(|recorded| {
            recorded.fill_rounded_rect(
                first_rect,
                Paint::solid(WorkingColor::from_srgb_u8(200, 120, 60, 255)),
            );
        })?;
        let second_leaf = RetainedLeaf::record(|recorded| {
            recorded.fill_rounded_rect(
                second_rect,
                Paint::solid(WorkingColor::from_srgb_u8(60, 120, 200, 255)),
            );
        })?;

        let mut session = FrameSession::default();
        let extent = PixelExtent::new(256, 256)?;
        let mut draft = session.begin(extent);
        draft.draw(|root| {
            root.clipped(outer, |outer_clipped| {
                outer_clipped.clipped(inner, |inner_clipped| {
                    inner_clipped.place_retained(&first_leaf);
                    inner_clipped.place_retained(&second_leaf);
                });
            });
        });
        let first_plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        let first_clip = first_plan
            .leaves()
            .iter()
            .find_map(|placed| placed.placement().clip())
            .ok_or(DrawError::MissingShape)?;

        let mut packer = SurfacePacker::new(256)?;
        packer.pack_plan(
            &first_plan,
            &NoExternalImages,
            OutputHeadroom::Unbounded,
            true,
        )?;
        assert_cached_clip_shapes(&packer, &first_plan, first_clip)?;

        let mut unclipped_draft = session.begin(extent);
        unclipped_draft.draw(|root| {
            root.place_retained(&first_leaf);
        });
        let unclipped_plan = FramePlanner::default().plan(unclipped_draft.finish_borrowed())?;
        packer.pack_plan(
            &unclipped_plan,
            &NoExternalImages,
            OutputHeadroom::Unbounded,
            true,
        )?;
        assert!(packer.frame.rounded_clip_geometries.is_empty());

        let single_clip = RoundedRect::new(
            PixelRect::from_edges(15.0, 15.0, 220.0, 160.0)?,
            CornerRadii::uniform(10.0)?,
        );
        let mut single_draft = session.begin(extent);
        single_draft.draw(|root| {
            root.clipped(single_clip, |clipped| {
                clipped.place_retained(&first_leaf);
            });
        });
        let single_plan = FramePlanner::default().plan(single_draft.finish_borrowed())?;
        let third_clip = single_plan
            .leaves()
            .iter()
            .find_map(|placed| placed.placement().clip())
            .ok_or(DrawError::MissingShape)?;
        packer.pack_plan(
            &single_plan,
            &NoExternalImages,
            OutputHeadroom::Unbounded,
            true,
        )?;
        assert_cached_clip_shapes(&packer, &single_plan, third_clip)
    }

    #[test]
    fn precomputed_rounded_clip_geometry_matches_uncached_containment() -> Result<(), GpuDrawError>
    {
        let clip_shape = RoundedRectShape::new(
            RoundedRect::new(
                PixelRect::from_edges(10.0, 10.0, 210.0, 150.0)?,
                CornerRadii::uniform(20.0)?,
            ),
            AffineTransform::IDENTITY,
        )?;
        let cached = RoundedClipGeometry::from_shape(&clip_shape)?;
        let drawn_inside = AxisRrectGeometry::of(&RoundedRectShape::new(
            RoundedRect::new(
                PixelRect::from_edges(10.0, 10.0, 210.0, 150.0)?,
                CornerRadii::uniform(20.0)?,
            ),
            AffineTransform::IDENTITY,
        )?)
        .ok_or(DrawError::MissingShape)?;
        let drawn_protruding = AxisRrectGeometry::of(&RoundedRectShape::new(
            RoundedRect::new(
                PixelRect::from_edges(10.0, 10.0, 210.0, 150.0)?,
                CornerRadii::uniform(12.0)?,
            ),
            AffineTransform::IDENTITY,
        )?)
        .ok_or(DrawError::MissingShape)?;
        let axis_enclosed = ClipRegion::axis_rrect(
            PixelRect::from_edges(10.0, 10.0, 210.0, 150.0)?,
            drawn_inside,
        );
        let axis_protruding = ClipRegion::axis_rrect(
            PixelRect::from_edges(10.0, 10.0, 210.0, 150.0)?,
            drawn_protruding,
        );
        assert_eq!(cached.encloses(axis_enclosed)?, Containment::Enclosed);
        assert_eq!(cached.encloses(axis_protruding)?, Containment::Protruding);
        for region in [
            ClipRegion::rect(PixelRect::from_edges(40.0, 40.0, 180.0, 120.0)?),
            ClipRegion::rect(PixelRect::from_edges(18.0, 18.0, 100.0, 100.0)?),
            ClipRegion::rect(PixelRect::from_edges(12.0, 12.0, 50.0, 50.0)?),
            ClipRegion::rect(PixelRect::from_edges(0.0, 0.0, 50.0, 50.0)?),
            axis_enclosed,
            axis_protruding,
        ] {
            assert_encloses_matches_uncached(&clip_shape, &cached, region)?;
        }

        let rotated_shape = RoundedRectShape::new(
            RoundedRect::new(
                PixelRect::from_edges(10.0, 10.0, 110.0, 110.0)?,
                CornerRadii::uniform(12.0)?,
            ),
            AffineTransform::rotation(0.25)?,
        )?;
        let rotated_cached = RoundedClipGeometry::from_shape(&rotated_shape)?;
        assert_encloses_matches_uncached(
            &rotated_shape,
            &rotated_cached,
            ClipRegion::rect(PixelRect::from_edges(40.0, 40.0, 60.0, 60.0)?),
        )?;
        Ok(())
    }

    #[test]
    fn precomputed_rounded_clip_geometry_matches_uncached_collapsed_and_overflow_errors()
    -> Result<(), GpuDrawError> {
        let collapsed_shape = RoundedRectShape::new(
            RoundedRect::new(
                PixelRect::from_edges(1.0e10, 1.0e10, 1.0e10 + 1.0e-4, 1.0e10 + 1.0e-4)?,
                CornerRadii::uniform(1.0e-5)?,
            ),
            AffineTransform::IDENTITY,
        )?;
        let collapsed_cached = RoundedClipGeometry::from_shape(&collapsed_shape)?;
        assert_encloses_matches_uncached(
            &collapsed_shape,
            &collapsed_cached,
            ClipRegion::rect(PixelRect::from_edges(
                1.0e10 + 0.5e-5,
                1.0e10 + 0.5e-5,
                1.0e10 + 9.5e-5,
                1.0e10 + 9.5e-5,
            )?),
        )?;

        let overflow_shape = RoundedRectShape::new(
            RoundedRect::new(
                PixelRect::from_edges(0.0, 0.0, 1.0e40, 1.0e40)?,
                CornerRadii::uniform(1.0e38)?,
            ),
            AffineTransform::IDENTITY,
        )?;
        let overflow_cached = RoundedClipGeometry::from_shape(&overflow_shape)?;
        let inside_band = ClipRegion::rect(PixelRect::from_edges(2.0e38, 2.0e38, 3.0e38, 3.0e38)?);
        let outside_bounds = ClipRegion::rect(PixelRect::from_edges(-10.0, -10.0, 10.0, 10.0)?);
        let inside_corner =
            ClipRegion::rect(PixelRect::from_edges(0.5e38, 0.5e38, 0.6e38, 0.6e38)?);
        let overflow_drawn = AxisRrectGeometry::of(&RoundedRectShape::new(
            RoundedRect::new(
                PixelRect::from_edges(0.0, 0.0, 1.0e40, 1.0e40)?,
                CornerRadii::uniform(1.0e38)?,
            ),
            AffineTransform::IDENTITY,
        )?)
        .ok_or(DrawError::MissingShape)?;
        let strict_overflow = ClipRegion::axis_rrect(
            PixelRect::from_edges(0.0, 0.0, 1.0e40, 1.0e40)?,
            overflow_drawn,
        );

        assert_eq!(
            overflow_cached.encloses(inside_band)?,
            Containment::Enclosed
        );
        assert_eq!(
            overflow_cached.encloses(outside_bounds)?,
            Containment::Protruding
        );
        assert!(matches!(
            overflow_cached.encloses(inside_corner),
            Err(DrawError::Scalar(ScalarError::NarrowingOverflow { .. }))
        ));
        assert!(matches!(
            overflow_cached.encloses(strict_overflow),
            Err(DrawError::Scalar(ScalarError::NarrowingOverflow { .. }))
        ));
        for region in [inside_band, outside_bounds, inside_corner, strict_overflow] {
            assert_encloses_matches_uncached(&overflow_shape, &overflow_cached, region)?;
        }
        Ok(())
    }
}
