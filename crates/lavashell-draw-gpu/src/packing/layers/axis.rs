// SPDX-License-Identifier: GPL-3.0-only
use super::{BackdropDomain, BackdropSurface, LayerRunSpec};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::packing::Packing;
use crate::packing::axis_rrect::AxisRrectGeometry;
use crate::packing::geometry::{quads_bounds, quads_bounds_f32};
use crate::packing::needs::PieceNeeds;
use crate::packing::outlines::{
    BoxClipCoverage, PackedClip, box_clip_coverage, rect_is_integer_covered, rect_shape_words_for,
};
use crate::pixel_ranges::non_empty_overlap;
use crate::steps::DrawRun;
use lavashell_draw::{BackdropBlurPass, BlendMode, PixelExtent, PixelRange, PixelRect, Placement};
use lavashell_draw_shaders::records::AxisRrectRecord;
use lavashell_draw_shaders::shader_codes::{ShaderCode, ShapeKind};
use lavashell_draw_shaders::{BlendRoute, Coverage, ShaderFeature};

#[derive(Clone, Copy)]
pub(super) struct AxisBackdropShape {
    pub(super) geometry: AxisRrectGeometry,
    pub(super) record: AxisRrectRecord,
    pub(super) is_sharp: bool,
}

struct AxisBackdropPlan<'a> {
    backdrop: &'a BackdropBlurPass,
    domain: BackdropDomain<'a>,
    shape: AxisBackdropShape,
    packed_at: u32,
    surface: BackdropSurface,
    clip: PackedClip,
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn axis_backdrop_runs(
        &mut self,
        backdrop: &BackdropBlurPass,
        domain: BackdropDomain<'_>,
        shape: AxisBackdropShape,
        surface: BackdropSurface,
    ) -> Result<Vec<DrawRun<Sampling>>, GpuDrawError> {
        let clip = domain.clip.without_redundant_box_clip(shape.record.bounds);
        let packed = self.store_axis_rrect(backdrop.region(), shape.record, shape.is_sharp)?;
        let plan = AxisBackdropPlan {
            backdrop,
            domain,
            shape,
            packed_at: packed.at,
            surface,
            clip,
        };
        if shape.is_sharp {
            return self.pack_axis_backdrop_slices(&plan, &[domain.local_quad], &[]);
        }
        self.with_split_axis_quads(
            &shape.geometry,
            shape.record,
            &[domain.local_quad],
            |packing, split| packing.pack_axis_backdrop_slices(&plan, &split.interior, &split.rim),
        )
    }

    fn pack_axis_backdrop_slices(
        &mut self,
        plan: &AxisBackdropPlan<'_>,
        interior: &[PixelRect],
        rim: &[PixelRect],
    ) -> Result<Vec<DrawRun<Sampling>>, GpuDrawError> {
        let AxisBackdropPlan {
            backdrop,
            domain,
            shape,
            packed_at,
            surface,
            clip,
        } = *plan;
        let interior_run = if let Some(scissor) =
            placed_range(interior, backdrop.placement(), domain.written, self.extent)
        {
            let interior_clip = match quads_bounds_f32(interior.iter().copied())? {
                Some(bounds) => clip.without_redundant_box_clip(bounds),
                None => clip,
            };
            let rect_shape = rect_shape_words_for(packed_at, shape.record.bounds, interior)?;
            let overwrite = rect_is_integer_covered(rect_shape)
                && !interior_clip.has_box_clip()
                && box_clip_coverage(
                    backdrop.placement().clip(),
                    backdrop.placement().offset(),
                    interior,
                )? == BoxClipCoverage::Full;
            let route = if overwrite {
                BlendRoute::Overwrite
            } else {
                self.dual_source.route(BlendMode::Src, Coverage::Shared)
            };
            let interior_needs = if overwrite {
                PieceNeeds::default()
            } else {
                domain.placement_needs
            };
            Some(self.layer_run(
                interior,
                surface,
                LayerRunSpec {
                    shape: rect_shape,
                    clip: interior_clip,
                    route,
                    needs: interior_needs,
                },
                scissor,
            )?)
        } else {
            None
        };
        let rim_run = if let Some(scissor) =
            placed_range(rim, backdrop.placement(), domain.written, self.extent)
        {
            let rim_shape = [ShapeKind::AxisRoundedRect.code(), packed_at, 0, 0];
            let route = self.dual_source.route(BlendMode::Src, Coverage::Shared);
            Some(self.layer_run(
                rim,
                surface,
                LayerRunSpec {
                    shape: rim_shape,
                    clip,
                    route,
                    needs: PieceNeeds::feature(ShaderFeature::AxisRounded),
                },
                scissor,
            )?)
        } else {
            None
        };
        let runs = if rim_run.as_ref().is_some_and(|run| run.reads.is_some()) {
            [rim_run, interior_run]
        } else {
            [interior_run, rim_run]
        };
        Ok(runs.into_iter().flatten().collect())
    }
}

fn placed_range(
    quads: &[PixelRect],
    placement: Placement,
    written: &PixelRange,
    extent: PixelExtent,
) -> Option<PixelRange> {
    let bounds = quads_bounds(quads.iter().copied())?;
    let placed = placement.visible(bounds)?;
    let range = placed.pixel_range(extent)?;
    non_empty_overlap(&range, written)
}
