// SPDX-License-Identifier: GPL-3.0-only
use crate::error::GpuDrawError;
use crate::frame_inputs::RootInputs;
use crate::packing::geometry::OpPiece;
use crate::packing::leaves::LeafPiecesCursor;
use crate::packing::test_support::{NoExternalImages, NoPrograms, SurfacePacker, pack_specialized};
use crate::packing::{Packing, PieceRouting, RangeId};
use crate::steps::RootStart;
use lavashell_draw::{
    AffineTransform, CornerRadii, DrawError, FramePlanner, FrameSession, GlyphFaceId, GlyphMask,
    GlyphMaskKey, GlyphMaskKind, GlyphMaskPixels, GlyphMasks, GlyphPositioning, GlyphRun,
    OutputHeadroom, Paint, PathCommand, PathContour, PathData, PixelExtent, PixelRect,
    PositionedGlyph, PositiveScalar, RetainedLeaf, RoundedRect, RunGlyph, VectorPoint,
    WorkingColor,
};
use lavashell_draw_shaders::{DualSource, MenuGroup, Partition};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_test_draw_gpu::StandInSampling;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum GlyphBatchTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error("glyph face ids ran out")]
    FaceIdsUsedUp,
    #[error("glyph run had no glyphs")]
    EmptyRun,
    #[error("packed leaf had no pieces for op 0")]
    MissingLeafPieces,
}

struct BoxMasks {
    side: u32,
    oversized_glyph: Option<(u32, u32)>,
}

impl BoxMasks {
    fn square_path(side: f64) -> Result<PathData, DrawError> {
        Ok(PathData::from_contours(vec![PathContour::new(vec![
            PathCommand::MoveTo(VectorPoint::new(0.0, 0.0)?),
            PathCommand::LineTo(VectorPoint::new(side, 0.0)?),
            PathCommand::LineTo(VectorPoint::new(side, side)?),
            PathCommand::LineTo(VectorPoint::new(0.0, side)?),
            PathCommand::Close,
        ])]))
    }
}

impl GlyphMasks for BoxMasks {
    fn outline(&self, key: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        let side = match self.oversized_glyph {
            Some((id, side)) if id == key.glyph => f64::from(side),
            Some(_) | None => f64::from(self.side),
        };
        Self::square_path(side).map(Some).map_err(ErasedFailure::of)
    }

    fn rasterize(&self, key: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        let side = match self.oversized_glyph {
            Some((id, side)) if id == key.glyph => side,
            Some(_) | None => self.side,
        };
        let extent = PixelExtent::new(side, side).map_err(ErasedFailure::of)?;
        let levels = vec![255; extent.pixel_count()];
        GlyphMask::new(0, 0, extent, GlyphMaskPixels::R8(levels))
            .map(Some)
            .map_err(ErasedFailure::of)
    }
}

fn glyph_leaf(
    origins: &[(u32, f64, f64)],
    masks: BoxMasks,
) -> Result<RetainedLeaf, GlyphBatchTestFailure> {
    let face = GlyphFaceId::next().ok_or(GlyphBatchTestFailure::FaceIdsUsedUp)?;
    let size = PositiveScalar::new(f64::from(masks.side))?;
    let glyphs = (origins.iter())
        .map(|&(glyph, x, y)| {
            let extent = match masks.oversized_glyph {
                Some((id, oversized)) if id == glyph => f64::from(oversized),
                Some(_) | None => f64::from(masks.side),
            };
            Ok(PositionedGlyph {
                glyph: RunGlyph { face, glyph, size },
                origin: VectorPoint::new(x, y)?,
                ink: PixelRect::from_origin_size(x, y, extent, extent)?,
            })
        })
        .collect::<Result<Vec<_>, DrawError>>()?;
    let run = GlyphRun::new(
        glyphs,
        GlyphPositioning::QuarterPixel,
        GlyphMaskKind::Grayscale,
        Arc::new(masks),
    )?
    .ok_or(GlyphBatchTestFailure::EmptyRun)?;
    let paint = Paint::solid(WorkingColor::from_srgb_u8(240, 240, 240, 255));
    Ok(RetainedLeaf::record(|leaf| {
        leaf.draw_glyphs(Arc::new(run), paint);
    })?)
}

fn pack_glyph_leaf(
    packer: &mut SurfacePacker,
    leaf: &RetainedLeaf,
    offset: [f64; 2],
) -> Result<Vec<OpPiece<StandInSampling>>, GlyphBatchTestFailure> {
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(256, 128)?);
    let shift = AffineTransform::translation(offset[0], offset[1])?;
    draft.draw(|frame| {
        frame.transformed(shift, |moved| moved.place_retained(leaf));
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, true)?;
    let partition = Partition::full();
    let mut packing = Packing {
        data: &mut packer.frame,
        target: RangeId::Frame,
        atlas: &mut packer.atlas,
        path_tiles: &mut packer.path_tiles,
        shapes: plan.shapes(),
        extent: plan.extent(),
        dual_source: DualSource::Supported,
        programs: &NoPrograms,
        routing: PieceRouting {
            partition: &partition,
            workload: None,
        },
        root: RootInputs {
            external: &NoExternalImages,
            start: RootStart::Planned,
            output_headroom: OutputHeadroom::Unbounded,
        },
        working_space: crate::WorkingSpace::LinearRec2020,
        op_used_optional_fallback: false,
    };
    packing.data.leaves.clear();
    packing.place_leaves(&plan, &mut packer.space)?;
    let mut cursor = None;
    LeafPiecesCursor::select(&mut cursor, &mut packing, &plan, 0)?
        .map(|(pieces, _interior)| pieces.into_owned_pieces())
        .ok_or(GlyphBatchTestFailure::MissingLeafPieces)
}

#[test]
fn consecutive_non_overlapping_glyphs_on_one_page_batch_into_one_piece()
-> Result<(), GlyphBatchTestFailure> {
    let leaf = glyph_leaf(
        &[
            (0, 4.0, 8.0),
            (1, 20.0, 8.0),
            (2, 36.0, 8.0),
            (3, 52.0, 8.0),
        ],
        BoxMasks {
            side: 10,
            oversized_glyph: None,
        },
    )?;
    let mut packer = SurfacePacker::new(64)?;
    let pieces = pack_glyph_leaf(&mut packer, &leaf, [0.0, 0.0])?;
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].instances.len(), 4);
    assert!(pieces[0].mask.is_some());
    assert_eq!(
        pieces[0].drawn.bounds(),
        Some(PixelRect::from_edges(4.0, 8.0, 62.0, 18.0)?)
    );
    Ok(())
}

#[test]
fn glyphs_on_different_atlas_pages_split_into_separate_pieces() -> Result<(), GlyphBatchTestFailure>
{
    let leaf = glyph_leaf(
        &[(0, 4.0, 8.0), (1, 24.0, 8.0), (2, 44.0, 8.0)],
        BoxMasks {
            side: 10,
            oversized_glyph: None,
        },
    )?;
    let mut packer = SurfacePacker::new(16)?;
    let pieces = pack_glyph_leaf(&mut packer, &leaf, [0.0, 0.0])?;
    assert_eq!(pieces.len(), 3);
    assert!(pieces.iter().all(|piece| piece.instances.len() == 1));
    assert_ne!(pieces[0].mask, pieces[1].mask);
    assert_ne!(pieces[1].mask, pieces[2].mask);
    Ok(())
}

#[test]
fn overlapping_glyphs_split_into_separate_pieces() -> Result<(), GlyphBatchTestFailure> {
    let leaf = glyph_leaf(
        &[(0, 4.0, 8.0), (1, 10.0, 8.0), (2, 30.0, 8.0)],
        BoxMasks {
            side: 12,
            oversized_glyph: None,
        },
    )?;
    let mut packer = SurfacePacker::new(64)?;
    let pieces = pack_glyph_leaf(&mut packer, &leaf, [0.0, 0.0])?;
    assert_eq!(pieces.len(), 2);
    assert_eq!(pieces[0].instances.len(), 1);
    assert_eq!(pieces[1].instances.len(), 2);
    Ok(())
}

#[test]
fn an_outline_glyph_flushes_and_splits_surrounding_mask_batches()
-> Result<(), GlyphBatchTestFailure> {
    let leaf = glyph_leaf(
        &[(0, 4.0, 8.0), (1, 20.0, 8.0), (2, 50.0, 8.0)],
        BoxMasks {
            side: 8,
            oversized_glyph: Some((1, 20)),
        },
    )?;
    let mut packer = SurfacePacker::new(16)?;
    let pieces = pack_glyph_leaf(&mut packer, &leaf, [0.0, 0.0])?;
    assert_eq!(pieces.len(), 3);
    assert!(pieces[0].mask.is_some());
    assert!(pieces[1].mask.is_none());
    assert!(pieces[2].mask.is_some());
    assert!(pieces.iter().all(|piece| piece.instances.len() == 1));
    Ok(())
}

#[test]
fn a_retained_glyph_leaf_keeps_its_batched_piece_across_frames() -> Result<(), GlyphBatchTestFailure>
{
    let leaf = glyph_leaf(
        &[
            (0, 4.0, 8.0),
            (1, 20.0, 8.0),
            (2, 36.0, 8.0),
            (3, 52.0, 8.0),
        ],
        BoxMasks {
            side: 10,
            oversized_glyph: None,
        },
    )?;
    let mut packer = SurfacePacker::new(64)?;
    let first = pack_glyph_leaf(&mut packer, &leaf, [0.0, 0.0])?;
    let second = pack_glyph_leaf(&mut packer, &leaf, [0.0, 12.0])?;
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_eq!(first[0].instances, second[0].instances);
    assert_eq!(second[0].instances.len(), 4);
    assert_eq!(packer.frame.space_writes.len(), 1);
    Ok(())
}

struct PaddedInkMasks {
    side: u32,
}

impl GlyphMasks for PaddedInkMasks {
    fn outline(&self, _key: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        Ok(None)
    }

    fn rasterize(&self, _key: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        let extent = PixelExtent::new(self.side, self.side).map_err(ErasedFailure::of)?;
        let levels = vec![255; extent.pixel_count()];
        GlyphMask::new(0, 0, extent, GlyphMaskPixels::R8(levels))
            .map(Some)
            .map_err(ErasedFailure::of)
    }
}

fn padded_glyph_run(
    specs: &[(u32, f64, f64, [f64; 4])],
    side: u32,
) -> Result<Arc<GlyphRun>, GlyphBatchTestFailure> {
    let face = GlyphFaceId::next().ok_or(GlyphBatchTestFailure::FaceIdsUsedUp)?;
    let glyph_size = PositiveScalar::new(f64::from(side))?;
    let glyphs = (specs.iter())
        .map(|&(glyph, x, y, [ix0, iy0, ix1, iy1])| {
            Ok(PositionedGlyph {
                glyph: RunGlyph {
                    face,
                    glyph,
                    size: glyph_size,
                },
                origin: VectorPoint::new(x, y)?,
                ink: PixelRect::from_edges(ix0, iy0, ix1, iy1)?,
            })
        })
        .collect::<Result<Vec<_>, DrawError>>()?;
    let run = GlyphRun::new(
        glyphs,
        GlyphPositioning::QuarterPixel,
        GlyphMaskKind::Grayscale,
        Arc::new(PaddedInkMasks { side }),
    )?
    .ok_or(GlyphBatchTestFailure::EmptyRun)?;
    Ok(Arc::new(run))
}

#[test]
fn glyphs_inside_rounded_local_or_placement_clips_elide_clipped_while_corner_glyphs_keep_it()
-> Result<(), GlyphBatchTestFailure> {
    let pill = RoundedRect::new(
        PixelRect::from_edges(10.0, 10.0, 110.0, 34.0)?,
        CornerRadii::uniform(12.0)?,
    );
    let paint = Paint::solid(WorkingColor::from_srgb_u8(240, 240, 240, 255));

    let padded_inside = padded_glyph_run(
        &[
            (0, 24.0, 18.0, [11.0, 11.0, 36.0, 33.0]),
            (1, 54.0, 18.0, [50.0, 11.0, 68.0, 33.0]),
            (2, 86.0, 18.0, [80.0, 11.0, 109.0, 33.0]),
        ],
        8,
    )?;
    let local_packed = pack_specialized(160, |leaf| {
        leaf.clipped(pill, |clipped| {
            clipped.draw_glyphs(Arc::clone(&padded_inside), paint.clone());
        });
        Ok(())
    })?;
    assert_eq!(local_packed.groups(), [MenuGroup::Rects.group()]);

    let mixed_local = padded_glyph_run(
        &[
            (0, 11.0, 11.0, [11.0, 11.0, 19.0, 19.0]),
            (1, 44.0, 18.0, [44.0, 18.0, 52.0, 26.0]),
            (2, 64.0, 18.0, [64.0, 18.0, 72.0, 26.0]),
        ],
        8,
    )?;
    let mixed_packed = pack_specialized(160, |leaf| {
        leaf.clipped(pill, |clipped| {
            clipped.draw_glyphs(mixed_local, paint.clone());
        });
        Ok(())
    })?;
    assert_eq!(
        mixed_packed.groups(),
        [MenuGroup::Clipped.group(), MenuGroup::Rects.group()]
    );

    let staggered_inside = padded_glyph_run(
        &[
            (0, 16.0, 18.0, [16.0, 18.0, 24.0, 26.0]),
            (1, 56.0, 11.0, [56.0, 11.0, 64.0, 19.0]),
            (2, 96.0, 18.0, [96.0, 18.0, 104.0, 26.0]),
        ],
        8,
    )?;
    let retained_inside = RetainedLeaf::record(|leaf| {
        leaf.draw_glyphs(staggered_inside, paint.clone());
    })?;
    let placement_inside = pack_specialized(160, |draft| {
        draft.clipped(pill, |clipped| {
            clipped.place_retained(&retained_inside);
        });
        Ok(())
    })?;
    assert_eq!(placement_inside.groups(), [MenuGroup::Rects.group()]);

    let corner_glyph = padded_glyph_run(&[(0, 11.0, 11.0, [11.0, 11.0, 19.0, 19.0])], 8)?;
    let retained_corner = RetainedLeaf::record(|leaf| {
        leaf.draw_glyphs(corner_glyph, paint);
    })?;
    let placement_corner = pack_specialized(160, |draft| {
        draft.clipped(pill, |clipped| {
            clipped.place_retained(&retained_corner);
        });
        Ok(())
    })?;
    assert_eq!(placement_corner.groups(), [MenuGroup::Clipped.group()]);
    Ok(())
}
