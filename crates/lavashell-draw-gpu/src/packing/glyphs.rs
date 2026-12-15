// SPDX-License-Identifier: GPL-3.0-only
use super::Packing;
use super::axis_rrect::AxisPlacementDependence;
use super::drawn_quads::DrawnQuads;
use super::geometry::{InstanceTemplate, OpPiece, record_with_clip};
use super::leaves::OpPieceSink;
use super::needs::PieceNeeds;
use super::outlines::ClipRegion;
use crate::error::{CountedValue, GpuDrawError};
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::AtlasPage;
use crate::steps::ImageTexture;
use crate::word_space::{narrow_to_f32, rect_edges};
use lavashell_draw::{
    AffineTransform, AtlasFormat, AtlasMaskKey, AtlasPlacement, AtlasSlot, ClipStack, DrawError,
    FillRule, GlyphDrawing, GlyphMask, GlyphMaskKey, GlyphMasks, GlyphsShape,
    OptionalAtlasPlacement, PathShape, PixelExtent, PixelRect,
};
use lavashell_draw_shaders::records::InstanceRecord;
use lavashell_draw_shaders::shader_codes::{MaskSampling, ShaderCode, ShapeKind};
use lavashell_draw_shaders::{Coverage, ShaderFeature};

struct PendingMaskBatch {
    page: AtlasPage,
    bounds: PixelRect,
    first_instance: u32,
    needs: PieceNeeds,
}

struct GlyphDraw<'draw, 'sink, Sampling> {
    masks: &'draw dyn GlyphMasks,
    clip_with_needs: Option<ClipStack>,
    template: InstanceRecord,
    area: PixelRect,
    image: Option<ImageTexture<Sampling>>,
    paint_needs: PieceNeeds,
    op_needs: PieceNeeds,
    pending: Option<PendingMaskBatch>,
    pending_quads: Vec<PixelRect>,
    pieces: &'draw mut OpPieceSink<'sink, Sampling>,
}

pub(super) enum OptionalMaskPlacement {
    Placed(AtlasSlot),
    Empty,
    Fallback,
}

const fn coverage_of(format: AtlasFormat) -> Coverage {
    match format {
        AtlasFormat::R8 | AtlasFormat::R16F => Coverage::Shared,
        AtlasFormat::Rgba8 | AtlasFormat::Rgba8Srgb | AtlasFormat::Rgba16F => Coverage::PerChannel,
    }
}

const fn mask_sampling_of(format: AtlasFormat) -> MaskSampling {
    match format {
        AtlasFormat::R8 | AtlasFormat::R16F => MaskSampling::SingleChannel,
        AtlasFormat::Rgba8 | AtlasFormat::Rgba8Srgb | AtlasFormat::Rgba16F => MaskSampling::Rgba,
    }
}

pub(super) fn texel_offset(slot_edge: u32, placed_edge: i32) -> Result<u32, GpuDrawError> {
    let offset = i32::try_from(i64::from(slot_edge) - i64::from(placed_edge))
        .map_err(GpuDrawError::range(CountedValue::PixelCoordinate))?;
    Ok(bytemuck::cast(offset))
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn glyphs(
        &mut self,
        clip_with_needs: Option<ClipStack>,
        glyphs: &GlyphsShape,
        template: InstanceTemplate<Sampling>,
        area: PixelRect,
        out: &mut OpPieceSink<'_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        let mut pending_quads = std::mem::take(&mut self.data.glyph_quads_scratch);
        pending_quads.clear();
        self.start_glyph_mask_reads();
        let mut draw = GlyphDraw {
            masks: glyphs.run().masks(),
            clip_with_needs,
            template: template.record,
            area,
            image: template.image,
            paint_needs: template.paint_needs,
            op_needs: template.needs,
            pending: None,
            pending_quads,
            pieces: out,
        };
        let result = self.pack_glyph_drawings(glyphs, &mut draw);
        self.data.glyph_quads_scratch = draw.pending_quads;
        result
    }

    fn pack_glyph_drawings(
        &mut self,
        glyphs: &GlyphsShape,
        draw: &mut GlyphDraw<'_, '_, Sampling>,
    ) -> Result<(), GpuDrawError> {
        for drawing in glyphs.drawings_within(draw.area) {
            match drawing? {
                GlyphDrawing::Mask { key, origin } => {
                    self.glyph_mask(draw, key, origin)?;
                    self.read_glyph_mask(key);
                }
                GlyphDrawing::Outline { key, transform } => {
                    self.glyph_outline(draw, key, transform)?;
                }
            }
        }
        self.flush_masks(draw)
    }

    fn glyph_mask(
        &mut self,
        draw: &mut GlyphDraw<'_, '_, Sampling>,
        key: GlyphMaskKey,
        origin: [i32; 2],
    ) -> Result<(), GpuDrawError> {
        let slot = if let Some(slot) = self.atlas.resident(&key) {
            slot
        } else {
            let rasterized = (draw.masks.rasterize(&key))
                .map_err(|failure| DrawError::RasterizeGlyph { key, failure })?;
            let Some(mask) = rasterized else {
                return Ok(());
            };
            match self.atlas.place(key, &mask) {
                AtlasPlacement::Uploaded(slot) => {
                    self.stage_mask(slot, &mask)?;
                    slot
                }
                AtlasPlacement::Resident(slot) => slot,
                AtlasPlacement::LargerThanAPage => {
                    let [x, y] = origin;
                    let at_origin = AffineTransform::translation(f64::from(x), f64::from(y))?;
                    return self.glyph_outline(draw, key, at_origin);
                }
            }
        };
        let [x, y] = origin;
        let (Some(left), Some(top)) = (x.checked_add(slot.mask_left), y.checked_add(slot.mask_top))
        else {
            return Err(DrawError::GeometryOverflow.into());
        };
        let placed = PixelRect::from_origin_size(
            f64::from(left),
            f64::from(top),
            f64::from(slot.width),
            f64::from(slot.height),
        )?;
        let Some(quad) = placed.intersect(draw.area).map(PixelRect::covered_pixels) else {
            return Ok(());
        };
        let (record_template, glyph_needs) = self.glyph_quad_clip(draw, quad)?;
        let record = InstanceRecord {
            quad: narrow_to_f32(rect_edges(quad))?,
            shape: [
                ShapeKind::Glyph.code(),
                texel_offset(slot.left, left)?,
                texel_offset(slot.top, top)?,
                mask_sampling_of(slot.format).code(),
            ],
            ..record_template
        };
        self.push_mask(draw, AtlasPage::of(&slot), quad, record, glyph_needs)
    }

    fn glyph_quad_clip(
        &mut self,
        draw: &GlyphDraw<'_, '_, Sampling>,
        quad: PixelRect,
    ) -> Result<(InstanceRecord, PieceNeeds), GpuDrawError> {
        match draw.clip_with_needs {
            Some(clip_stack) => {
                let glyph_clip = self.clip_within(Some(clip_stack), ClipRegion::rect(quad))?;
                Ok((
                    record_with_clip(draw.template, glyph_clip),
                    draw.paint_needs.and(glyph_clip.needs),
                ))
            }
            None => Ok((draw.template, draw.op_needs)),
        }
    }

    fn push_mask(
        &mut self,
        draw: &mut GlyphDraw<'_, '_, Sampling>,
        page: AtlasPage,
        quad: PixelRect,
        record: InstanceRecord,
        needs: PieceNeeds,
    ) -> Result<(), GpuDrawError> {
        let needs = needs.and(PieceNeeds::for_instance(record.shape, record.clips));
        if let Some(pending) = &draw.pending
            && (pending.page != page || pending.needs != needs || quad.overlaps(pending.bounds))
        {
            self.flush_masks(draw)?;
        }
        let instances = &mut self.range().instances;
        if let Some(pending) = &mut draw.pending {
            pending.bounds = pending.bounds.union(quad);
            draw.pending_quads.push(quad);
        } else {
            let first_instance = u32::try_from(instances.len())
                .map_err(GpuDrawError::range(CountedValue::InstanceCount))?;
            draw.pending_quads.clear();
            draw.pending_quads.push(quad);
            draw.pending = Some(PendingMaskBatch {
                page,
                bounds: quad,
                first_instance,
                needs,
            });
        }
        instances.push(record);
        Ok(())
    }

    fn flush_masks(&mut self, draw: &mut GlyphDraw<'_, '_, Sampling>) -> Result<(), GpuDrawError> {
        let Some(pending) = draw.pending.take() else {
            return Ok(());
        };
        let end_instance = u32::try_from(self.range().instances.len())
            .map_err(GpuDrawError::range(CountedValue::InstanceCount))?;
        draw.pieces.push(OpPiece {
            range: self.target,
            drawn: DrawnQuads::from_slice(&draw.pending_quads),
            coverage: coverage_of(pending.page.format),
            mask: Some(pending.page),
            image: draw.image.clone(),
            instances: pending.first_instance..end_instance,
            needs: pending.needs,
            axis_placement: AxisPlacementDependence::None,
        });
        draw.pending_quads.clear();
        Ok(())
    }

    fn glyph_outline(
        &mut self,
        draw: &mut GlyphDraw<'_, '_, Sampling>,
        key: GlyphMaskKey,
        transform: AffineTransform,
    ) -> Result<(), GpuDrawError> {
        let outline = (draw.masks.outline(&key))
            .map_err(|failure| DrawError::RasterizeGlyph { key, failure })?;
        let Some(path) = outline
            .map(|outline| PathShape::of_glyph_outline(&outline, transform))
            .transpose()?
            .flatten()
        else {
            return Ok(());
        };
        let Some(quad) = (path.bounds().intersect(draw.area)).map(PixelRect::covered_pixels) else {
            return Ok(());
        };
        self.flush_masks(draw)?;
        let (record_template, glyph_needs) = self.glyph_quad_clip(draw, quad)?;
        let record = InstanceRecord {
            quad: narrow_to_f32(rect_edges(quad))?,
            shape: [
                ShapeKind::Path.code(),
                self.path(&path)?,
                FillRule::NonZero.code(),
                0,
            ],
            ..record_template
        };
        let piece = self.records_piece(
            DrawnQuads::One(quad),
            None,
            draw.image.clone(),
            vec![record],
            glyph_needs.and(PieceNeeds::regions(ShaderFeature::Paths, 1)),
            AxisPlacementDependence::None,
        )?;
        draw.pieces.push(piece);
        Ok(())
    }

    pub(super) fn place_optional_mask(
        &mut self,
        key: AtlasMaskKey,
        format: AtlasFormat,
        extent: PixelExtent,
        rasterize: impl FnOnce() -> Result<Option<GlyphMask>, DrawError>,
    ) -> Result<OptionalMaskPlacement, GpuDrawError> {
        let slot =
            match self
                .atlas
                .try_place_optional_with(key.clone(), format, extent, rasterize)?
            {
                OptionalAtlasPlacement::Resident(slot) => slot,
                OptionalAtlasPlacement::Uploaded(slot, mask) => {
                    self.stage_mask(slot, &mask)?;
                    slot
                }
                OptionalAtlasPlacement::Empty => return Ok(OptionalMaskPlacement::Empty),
                OptionalAtlasPlacement::NoRoom => {
                    self.op_used_optional_fallback = true;
                    return Ok(OptionalMaskPlacement::Fallback);
                }
            };
        self.read_mask(key);
        Ok(OptionalMaskPlacement::Placed(slot))
    }

    pub(super) fn stage_mask(
        &mut self,
        slot: AtlasSlot,
        mask: &GlyphMask,
    ) -> Result<(), GpuDrawError> {
        self.data.stage_mask(slot, mask)
    }
}

#[cfg(test)]
mod tests;
