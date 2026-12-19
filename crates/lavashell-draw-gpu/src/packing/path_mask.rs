// SPDX-License-Identifier: GPL-3.0-only
use super::Packing;
use super::geometry::{OpPiece, instance_quads};
use super::glyphs::{OptionalMaskPlacement, texel_offset};
use super::needs::PieceNeeds;
use super::outlines::{ClipRegion, PackedClip, PlacementClipShape};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::AtlasPage;
use crate::word_space::narrow_to_f32;
use lavashell_draw::{
    AffineTransform, PathMaskMode, PathMaskSpec, PathShape, PixelRect, Placement, PrimitiveOp,
    PrimitivePaint,
};
use lavashell_draw_shaders::records::AffineMaskRecord;
use lavashell_draw_shaders::shader_codes::{MaskSampling, ShaderCode, ShapeKind};

fn local_clip_allows_path_mask(clip: PackedClip) -> bool {
    clip.needs == PieceNeeds::default()
}

pub(super) fn affine_mask_record(
    tile: [u32; 4],
    [origin_x, origin_y]: [i32; 2],
    inverse_to_device: AffineTransform,
) -> Result<AffineMaskRecord, GpuDrawError> {
    let [m0, m1, m2, m3, m4, m5] = inverse_to_device.matrix();
    Ok(AffineMaskRecord {
        tile,
        map_x: narrow_to_f32([m0, m2, m4 - f64::from(origin_x) - 0.5, 0.0])?,
        map_y: narrow_to_f32([m1, m3, m5 - f64::from(origin_y) - 0.5, 0.0])?,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PathMaskClipSupport {
    Allowed,
    Blocked,
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn placement_clip_path_mask_support(
        &mut self,
        placement: Placement,
        quad: PixelRect,
    ) -> Result<PathMaskClipSupport, GpuDrawError> {
        Ok(
            match self.placement_clip_shape_within(placement, ClipRegion::rect(quad))? {
                PlacementClipShape::BoxOnly => PathMaskClipSupport::Allowed,
                PlacementClipShape::Curved => PathMaskClipSupport::Blocked,
            },
        )
    }

    pub(super) fn try_cached_path_pieces(
        &mut self,
        op: &PrimitiveOp,
        path: &PathShape,
        quad: PixelRect,
        clip: PackedClip,
        clip_holes: &[PixelRect],
    ) -> Result<Option<Vec<OpPiece<Sampling>>>, GpuDrawError> {
        if matches!(op.paint(), PrimitivePaint::Program(_))
            || !local_clip_allows_path_mask(clip)
            || self.placement_clip_path_mask_support(op.placement(), quad)?
                != PathMaskClipSupport::Allowed
        {
            return Ok(None);
        }
        let max_side = self.atlas.largest_page_side();
        let Some(spec) = PathMaskSpec::of(path, max_side, self.working_space.path_mask_precision())
        else {
            return Ok(None);
        };
        let slot =
            match self.place_optional_mask(spec.key(), spec.format(), spec.extent(), || {
                spec.rasterize()
            })? {
                OptionalMaskPlacement::Placed(slot) => slot,
                OptionalMaskPlacement::Empty => return Ok(Some(Vec::new())),
                OptionalMaskPlacement::Fallback => return Ok(None),
            };
        let quads = instance_quads(quad, None, clip_holes);
        if quads.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let template = self.instance_template(op, clip)?;
        let shape = match spec.mode() {
            PathMaskMode::Direct => {
                let [origin_x, origin_y] = spec.origin();
                [
                    ShapeKind::Glyph.code(),
                    texel_offset(slot.left, origin_x)?,
                    texel_offset(slot.top, origin_y)?,
                    MaskSampling::SingleChannel.code(),
                ]
            }
            PathMaskMode::Affine { inverse_to_device } => {
                let record = affine_mask_record(
                    [slot.left, slot.top, slot.width, slot.height],
                    spec.origin(),
                    inverse_to_device,
                )?;
                let at = self.range().words.push(&record)?;
                [
                    ShapeKind::Glyph.code(),
                    at,
                    0,
                    MaskSampling::AffineBilinear.code(),
                ]
            }
        };
        let piece = self.shape_piece(
            shape,
            template.record,
            Some(AtlasPage::of(&slot)),
            template.image,
            &quads,
            template.needs,
        )?;
        Ok(Some(piece.into_iter().collect()))
    }
}

#[cfg(test)]
mod tests;
