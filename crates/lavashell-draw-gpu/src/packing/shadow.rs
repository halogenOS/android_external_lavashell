// SPDX-License-Identifier: GPL-3.0-only
mod mask;

use super::axis_rrect::{AxisPlacementDependence, AxisRrectGeometry, Containment};
use super::geometry::{
    EdgeQuads, InstanceTemplate, OpPiece, covered_hole, edge_quads, instance_quads,
    record_with_clip,
};
use super::needs::PieceNeeds;
use super::outlines::{ClipRegion, PackedClip, PlacementClipShape};
use super::{Packing, RangeId};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::AtlasPage;
use crate::word_space::{narrow_to_f32, rect_edges};
use lavashell_draw::{
    ClipOutline, ClipSide, ClipStack, PixelRect, PrimitiveOp, RoundedRectShape, ShadowInterior,
    ShadowParameters, ShapeId,
};
use lavashell_draw_shaders::ShaderFeature;
use lavashell_draw_shaders::records::ShadowRecord;
use lavashell_draw_shaders::shader_codes::{MaskSampling, ShaderCode, ShapeKind};

#[derive(Clone, Copy)]
enum CutShadowClip {
    Op {
        clip: PackedClip,
        stack: Option<ClipStack>,
    },
    Residual(PackedClip),
}

impl CutShadowClip {
    const fn packed(self) -> PackedClip {
        match self {
            Self::Op { clip, .. } | Self::Residual(clip) => clip,
        }
    }
}

#[derive(Clone, Copy)]
struct CutShadowSpec<'a> {
    caster: ShapeId,
    cutout: ShapeId,
    params: &'a ShadowParameters,
    quad: PixelRect,
    clip: CutShadowClip,
    clip_holes: &'a [PixelRect],
}

fn bilinear_mask_shape(mask_at: u32) -> [u32; 4] {
    [
        ShapeKind::Glyph.code(),
        mask_at,
        0,
        MaskSampling::Bilinear.code(),
    ]
}

struct CutRim {
    cutout: ShapeId,
    cutout_shape: RoundedRectShape,
    bounds: PixelRect,
    quads: EdgeQuads,
}

struct CutShadowEncoding {
    mask: Option<AtlasPage>,
    pure_shape: [u32; 4],
    pure_needs: PieceNeeds,
    cut_record: Option<u32>,
    cut_needs: PieceNeeds,
}

impl CutShadowEncoding {
    const fn is_cached_mask(&self) -> bool {
        self.cut_record.is_none()
    }

    fn cut_shape(&self, outline_at: u32) -> [u32; 4] {
        match self.cut_record {
            Some(shadow) => [
                ShapeKind::Shadow.code(),
                outline_at,
                shadow,
                ShadowInterior::Cut.code(),
            ],
            None => [
                ShapeKind::Cutout.code(),
                self.pure_shape[1],
                outline_at,
                MaskSampling::Bilinear.code(),
            ],
        }
    }

    fn axis_cut_shape(&self, caster_at: u32) -> [u32; 4] {
        [
            ShapeKind::AxisCutout.code(),
            self.pure_shape[1],
            caster_at,
            MaskSampling::Bilinear.code(),
        ]
    }
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    fn clip_frame_shadow_quad(&self, op: &PrimitiveOp, quad: PixelRect) -> Option<PixelRect> {
        if self.target != RangeId::Frame {
            return Some(quad);
        }
        let visible = op
            .placement()
            .visible(quad)?
            .intersect(PixelRect::from_extent(self.extent))?;
        quad.intersect(op.placement().local_rect(visible).covered_pixels())
    }

    pub(super) fn drawn_shadow_piece(
        &mut self,
        op: &PrimitiveOp,
        caster: ShapeId,
        params: &ShadowParameters,
        template: InstanceTemplate<Sampling>,
        quads: &[PixelRect],
    ) -> Result<Option<OpPiece<Sampling>>, GpuDrawError> {
        let clipped: Vec<PixelRect> = quads
            .iter()
            .filter_map(|&quad| self.clip_frame_shadow_quad(op, quad))
            .collect();
        if clipped.is_empty() {
            return Ok(None);
        }
        let (mask, shape, shape_needs) =
            if let Some((page, mask_at)) = self.try_cached_shadow_mask(op, params)? {
                (
                    Some(page),
                    bilinear_mask_shape(mask_at),
                    PieceNeeds::default(),
                )
            } else {
                (
                    None,
                    [
                        ShapeKind::Shadow.code(),
                        0,
                        self.shadow(params, caster)?,
                        ShadowInterior::Drawn.code(),
                    ],
                    PieceNeeds::feature(ShaderFeature::Shadow),
                )
            };
        self.shape_piece(
            shape,
            template.record,
            mask,
            template.image,
            &clipped,
            template.needs.and(shape_needs),
        )
    }

    pub(super) fn try_cut_shadow_pieces(
        &mut self,
        op: &PrimitiveOp,
        caster: ShapeId,
        params: &ShadowParameters,
        quad: PixelRect,
    ) -> Result<Option<Vec<OpPiece<Sampling>>>, GpuDrawError> {
        let Some(quad) = self.clip_frame_shadow_quad(op, quad) else {
            return Ok(Some(Vec::new()));
        };
        if params.interior() == ShadowInterior::Cut {
            let clip = self.clip_within(op.clip(), ClipRegion::rect(quad))?;
            return self.with_clip_cutout_holes(op.clip(), |packing, clip_holes| {
                packing
                    .cut_shadow_pieces(
                        op,
                        CutShadowSpec {
                            caster,
                            cutout: caster,
                            params,
                            quad,
                            clip: CutShadowClip::Op {
                                clip,
                                stack: op.clip(),
                            },
                            clip_holes,
                        },
                    )
                    .map(Some)
            });
        }
        let Some((cutout, residual)) = self.extract_outside_shadow_cutout(op.clip(), quad)? else {
            return Ok(None);
        };
        self.cut_shadow_pieces(
            op,
            CutShadowSpec {
                caster,
                cutout,
                params,
                quad,
                clip: CutShadowClip::Residual(residual),
                clip_holes: &[],
            },
        )
        .map(Some)
    }

    fn extract_outside_shadow_cutout(
        &mut self,
        clip: Option<ClipStack>,
        quad: PixelRect,
    ) -> Result<Option<(ShapeId, PackedClip)>, GpuDrawError> {
        let Some(clip) = clip else {
            return Ok(None);
        };
        let clips = self.clips_of(clip);
        let [single] = clips else {
            return Ok(None);
        };
        if single.side() != ClipSide::Outside {
            return Ok(None);
        }
        let ClipOutline::RoundedRect(cutout) = *single.outline() else {
            return Ok(None);
        };
        if self.rounded_clips_enclose_quad(clip, quad)? != Containment::Enclosed {
            return Ok(None);
        }
        Ok(Some((cutout, self.sharp_clip_within(clip, quad)?)))
    }

    fn cut_shadow_pieces(
        &mut self,
        op: &PrimitiveOp,
        spec: CutShadowSpec<'_>,
    ) -> Result<Vec<OpPiece<Sampling>>, GpuDrawError> {
        let cutout_shape = self.shape(spec.cutout)?;
        let cutout_box = cutout_shape.bounds().covered_pixels().intersect(spec.quad);
        let (outer_quads, rim) = match cutout_box {
            Some(cutout_box) => {
                let outer = edge_quads(spec.quad, cutout_box)
                    .into_iter()
                    .flat_map(|strip| instance_quads(strip, None, spec.clip_holes))
                    .collect();
                let quads =
                    instance_quads(cutout_box, covered_hole(&cutout_shape), spec.clip_holes);
                let rim = quads
                    .iter()
                    .copied()
                    .reduce(PixelRect::union)
                    .map(|bounds| CutRim {
                        cutout: spec.cutout,
                        cutout_shape,
                        bounds,
                        quads,
                    });
                (outer, rim)
            }
            None => (
                instance_quads(spec.quad, None, spec.clip_holes).to_vec(),
                None,
            ),
        };
        if outer_quads.is_empty() && rim.is_none() {
            return Ok(Vec::new());
        }
        let template = self.instance_template(op, spec.clip.packed())?;
        let paint = template.paint_needs;
        let encoding = self.encode_cut_shadow(op, spec.caster, spec.params)?;
        let mut pieces = Vec::new();
        if let CutShadowClip::Op { clip, stack } = spec.clip
            && clip.needs != PieceNeeds::default()
        {
            for strip in outer_quads {
                let strip_clip = self.clip_within(stack, ClipRegion::rect(strip))?;
                let record = record_with_clip(template.record, strip_clip);
                let needs = strip_clip.needs.and(paint).and(encoding.pure_needs);
                if let Some(piece) = self.shape_piece(
                    encoding.pure_shape,
                    record,
                    encoding.mask,
                    template.image.clone(),
                    &[strip],
                    needs,
                )? {
                    pieces.push(piece);
                }
            }
        } else if let Some(piece) = self.shape_piece(
            encoding.pure_shape,
            template.record,
            encoding.mask,
            template.image.clone(),
            &outer_quads,
            template.needs.and(encoding.pure_needs),
        )? {
            pieces.push(piece);
        }
        if let Some(rim) = rim
            && let Some(piece) =
                self.cut_shadow_rim_piece(op, &rim, &encoding, template, paint, spec.clip)?
        {
            pieces.push(piece);
        }
        Ok(pieces)
    }

    fn cut_shadow_rim_piece(
        &mut self,
        op: &PrimitiveOp,
        rim: &CutRim,
        encoding: &CutShadowEncoding,
        template: InstanceTemplate<Sampling>,
        paint: PieceNeeds,
        shadow_clip: CutShadowClip,
    ) -> Result<Option<OpPiece<Sampling>>, GpuDrawError> {
        let rim_clip = match shadow_clip {
            CutShadowClip::Op { stack, .. } => {
                self.clip_within(stack, ClipRegion::rect(rim.bounds))?
            }
            CutShadowClip::Residual(clip) => clip,
        };
        let record = record_with_clip(template.record, rim_clip);
        let axis_eligible = if encoding.is_cached_mask()
            && rim_clip.needs == PieceNeeds::default()
            && let Some(geometry) = AxisRrectGeometry::of(&rim.cutout_shape)
        {
            geometry
                .record()?
                .map(|(axis_record, is_sharp)| (geometry, axis_record, is_sharp))
        } else {
            None
        };
        let region = ClipRegion::rect(rim.bounds);
        let refined_quads;
        let (shape, needs, dependence, quads) = match axis_eligible {
            Some((geometry, axis_record, is_sharp))
                if self.placement_clip_shape_within(op.placement(), region)?
                    == PlacementClipShape::BoxOnly =>
            {
                refined_quads = geometry.cutout_rim_quads(axis_record, &rim.quads)?;
                if refined_quads.is_empty() {
                    return Ok(None);
                }
                let packed = self.store_axis_rrect(rim.cutout, axis_record, is_sharp)?;
                (
                    encoding.axis_cut_shape(packed.at),
                    paint.and(PieceNeeds::feature(ShaderFeature::AxisRounded)),
                    AxisPlacementDependence::RequiresBoxPlacementClip(region),
                    refined_quads.as_slice(),
                )
            }
            eligible => {
                let outline_at = self.outline(rim.cutout)?.at;
                let dependence = if eligible.is_some() {
                    AxisPlacementDependence::BlockedByCurvedPlacementClip(region)
                } else {
                    AxisPlacementDependence::None
                };
                (
                    encoding.cut_shape(outline_at),
                    rim_clip.needs.and(paint).and(encoding.cut_needs),
                    dependence,
                    rim.quads.as_slice(),
                )
            }
        };
        Ok(self
            .shape_piece(shape, record, encoding.mask, template.image, quads, needs)?
            .map(|piece| piece.with_axis_placement(dependence)))
    }

    fn encode_cut_shadow(
        &mut self,
        op: &PrimitiveOp,
        caster: ShapeId,
        params: &ShadowParameters,
    ) -> Result<CutShadowEncoding, GpuDrawError> {
        if let Some((page, mask_at)) = self.try_cached_shadow_mask(op, params)? {
            return Ok(CutShadowEncoding {
                mask: Some(page),
                pure_shape: bilinear_mask_shape(mask_at),
                pure_needs: PieceNeeds::default(),
                cut_record: None,
                cut_needs: PieceNeeds::regions(ShaderFeature::Edges, 1),
            });
        }
        let shadow = self.shadow(params, caster)?;
        let pure_needs = PieceNeeds::feature(ShaderFeature::Shadow);
        Ok(CutShadowEncoding {
            mask: None,
            pure_shape: [
                ShapeKind::Shadow.code(),
                0,
                shadow,
                ShadowInterior::Drawn.code(),
            ],
            pure_needs,
            cut_record: Some(shadow),
            cut_needs: pure_needs.and(PieceNeeds::regions(ShaderFeature::Edges, 1)),
        })
    }

    pub(super) fn shadow(
        &mut self,
        params: &ShadowParameters,
        caster: ShapeId,
    ) -> Result<u32, GpuDrawError> {
        let caster = self.shape(caster)?;
        let [m0, m1, m2, m3, m4, m5] = params.local_from_device().matrix();
        let [top_left, top_right, bottom_right, bottom_left] = (caster.radii())
            .clockwise_from_top_left()
            .map(|radius| [radius.x(), radius.y()]);
        let pair = |[a, b]: [f64; 2], [c, d]: [f64; 2]| narrow_to_f32([a, b, c, d]);
        let record = ShadowRecord {
            x_row: narrow_to_f32([m0, m2, m4, params.sigma().get()])?,
            y_row: narrow_to_f32([m1, m3, m5, params.integration_reach()])?,
            caster: narrow_to_f32(rect_edges(caster.rect()))?,
            upper_corners: pair(top_left, top_right)?,
            lower_corners: pair(bottom_right, bottom_left)?,
        };
        self.range().words.push(&record)
    }
}

#[cfg(test)]
mod tests;
