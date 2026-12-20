// SPDX-License-Identifier: GPL-3.0-only
use crate::VulkanDrawBackend;
use crate::steps::Step;
use crate::test_device::{
    DeviceTestFailure, create_render_target, new_draw_backend, open_test_device,
};
use ash::vk;
use lavashell_draw::{
    CanvasBackend, DrawError, FramePlanner, FrameSession, GlyphFaceId, GlyphMask, GlyphMaskKey,
    GlyphMaskKind, GlyphMaskPixels, GlyphMasks, GlyphPositioning, GlyphRun, Paint, PathData,
    PixelExtent, PixelRect, PositionedGlyph, PositiveScalar, RunGlyph, VectorPoint, WorkingColor,
};
use lavashell_draw_gpu::{AtlasPage, GeometryRun};
use lavashell_error_chain::erased_failure::ErasedFailure;
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

const MASK_SIDE: u32 = 200;
const COLUMNS: u32 = 4;
const GLYPHS: u32 = 12;

struct SquareMasks;

impl GlyphMasks for SquareMasks {
    fn outline(&self, _: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        Ok(None)
    }

    fn rasterize(&self, _: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        let extent = PixelExtent::new(MASK_SIDE, MASK_SIDE).map_err(ErasedFailure::of)?;
        let levels = vec![255; extent.pixel_count()];
        GlyphMask::new(0, 0, extent, GlyphMaskPixels::R8(levels))
            .map(Some)
            .map_err(ErasedFailure::of)
    }
}

struct SharedFormatSquareMasks;

impl GlyphMasks for SharedFormatSquareMasks {
    fn outline(&self, _: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        Ok(None)
    }

    fn rasterize(&self, key: &GlyphMaskKey) -> Result<Option<GlyphMask>, ErasedFailure> {
        let extent = PixelExtent::new(MASK_SIDE, MASK_SIDE).map_err(ErasedFailure::of)?;
        let count = extent.pixel_count();
        let pixels = if key.glyph < COLUMNS {
            GlyphMaskPixels::R8(vec![255; count])
        } else {
            GlyphMaskPixels::R16F(vec![0x3c00; count])
        };
        GlyphMask::new(0, 0, extent, pixels)
            .map(Some)
            .map_err(ErasedFailure::of)
    }
}

fn run_of(
    face: GlyphFaceId,
    glyphs: &[u32],
    top_offset: f64,
    masks: Arc<dyn GlyphMasks>,
) -> Result<Option<GlyphRun>, DrawError> {
    let side = f64::from(MASK_SIDE);
    let positioned = (glyphs.iter().zip(0_u32..))
        .map(|(&glyph, cell)| {
            let left = f64::from(cell % COLUMNS) * side;
            let top = top_offset + f64::from(cell / COLUMNS) * side;
            Ok(PositionedGlyph {
                glyph: RunGlyph {
                    face,
                    glyph,
                    size: PositiveScalar::new(side)?,
                },
                origin: VectorPoint::new(left, top)?,
                ink: PixelRect::from_edges(left, top, left + side, top + side)?,
            })
        })
        .collect::<Result<Vec<_>, DrawError>>()?;
    GlyphRun::new(
        positioned,
        GlyphPositioning::QuarterPixel,
        GlyphMaskKind::Grayscale,
        masks,
    )
}

fn glyph_mask_runs(backend: &VulkanDrawBackend) -> Vec<AtlasPage> {
    (backend.resources.frame.steps.iter())
        .flat_map(|step| match step {
            Step::Geometry { runs, .. } => runs.as_slice(),
            Step::Backdrop { .. } | Step::Composite { .. } => &[],
        })
        .filter_map(|run| match run {
            GeometryRun::Draw(run) => run.mask,
            GeometryRun::Program { .. } => None,
        })
        .collect()
}

#[test]
fn resident_glyphs_on_three_pages_drawn_in_turn_without_sharing_a_pixel_take_one_run_per_page()
-> Result<(), DeviceTestFailure> {
    let band_height = GLYPHS / COLUMNS * MASK_SIDE;
    let extent = PixelExtent::new(COLUMNS * MASK_SIDE, band_height * 2)?;
    let mut pooled = open_test_device()?;
    let mut backend = new_draw_backend(&mut pooled)?;
    let (device, queue) = pooled.device_and_queue();
    let mut target = create_render_target(
        device,
        queue,
        vk::Extent2D {
            width: extent.width(),
            height: extent.height(),
        },
    )?;
    let face = GlyphFaceId::next().ok_or(DeviceTestFailure::FaceIdsUsedUp)?;
    let placed_in_turn: Vec<u32> = (0..GLYPHS).collect();
    let pages_in_turn: Vec<u32> = (0..COLUMNS)
        .flat_map(|column| (0..GLYPHS / COLUMNS).map(move |row| row * COLUMNS + column))
        .collect();
    let paint = Paint::solid(WorkingColor::from_srgb_u8(240, 240, 240, 255));
    let masks: Arc<dyn GlyphMasks> = Arc::new(SquareMasks);
    let mut session = FrameSession::default();

    let placed_run = run_of(face, &placed_in_turn, 0.0, Arc::clone(&masks))?
        .ok_or(DeviceTestFailure::Missing("glyph run"))?;
    let interleaved_run = run_of(face, &pages_in_turn, f64::from(band_height), masks)?
        .ok_or(DeviceTestFailure::Missing("glyph run"))?;
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.draw_glyphs(Arc::new(placed_run), paint.clone());
        leaf.draw_glyphs(Arc::new(interleaved_run), paint.clone());
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let _drawn = backend.execute_plan(&mut target.on(queue), &plan)?;
    let glyph_runs = glyph_mask_runs(&backend);
    let pages: BTreeSet<usize> = glyph_runs.iter().map(|page| page.index).collect();
    assert!(pages.len() >= 3, "{glyph_runs:?}");
    assert_eq!(glyph_runs.len(), pages.len(), "{glyph_runs:?}");

    let two_page_face = GlyphFaceId::next().ok_or(DeviceTestFailure::FaceIdsUsedUp)?;
    let two_page_extent = PixelExtent::new(COLUMNS * MASK_SIDE, 2 * MASK_SIDE)?;
    let mut two_page_target = create_render_target(
        device,
        queue,
        vk::Extent2D {
            width: two_page_extent.width(),
            height: two_page_extent.height(),
        },
    )?;
    let shared_masks: Arc<dyn GlyphMasks> = Arc::new(SharedFormatSquareMasks);
    let ordered: Vec<u32> = (0..COLUMNS * 2).collect();
    let alternating: Vec<u32> = (0..COLUMNS)
        .flat_map(|column| [column, column + COLUMNS])
        .collect();
    for glyphs in [ordered, alternating] {
        let run = run_of(two_page_face, &glyphs, 0.0, Arc::clone(&shared_masks))?
            .ok_or(DeviceTestFailure::Missing("glyph run"))?;
        let mut frame = session.begin(two_page_extent);
        frame.draw(|leaf| leaf.draw_glyphs(Arc::new(run), paint.clone()));
        let frame_plan = FramePlanner::default().plan(frame.finish_borrowed())?;
        let _drawn = backend.execute_plan(&mut two_page_target.on(queue), &frame_plan)?;
    }
    let multi_frame_runs = glyph_mask_runs(&backend);
    let multi_frame_pages: HashSet<AtlasPage> = multi_frame_runs.iter().copied().collect();
    assert_eq!(multi_frame_pages.len(), 2, "{multi_frame_runs:?}");
    assert_eq!(multi_frame_runs.len(), 2, "{multi_frame_runs:?}");
    Ok(())
}

#[test]
fn fragmented_glyph_pages_consolidate_to_one_run_on_the_next_frame() -> Result<(), DeviceTestFailure>
{
    let extent = PixelExtent::new(COLUMNS * MASK_SIDE, GLYPHS / COLUMNS * MASK_SIDE)?;
    let mut pooled = open_test_device()?;
    let mut backend = new_draw_backend(&mut pooled)?;
    let (device, queue) = pooled.device_and_queue();
    let mut target = create_render_target(
        device,
        queue,
        vk::Extent2D {
            width: extent.width(),
            height: extent.height(),
        },
    )?;
    let face = GlyphFaceId::next().ok_or(DeviceTestFailure::FaceIdsUsedUp)?;
    let placed_in_turn: Vec<u32> = (0..GLYPHS).collect();
    let pages_in_turn: Vec<u32> = (0..COLUMNS)
        .flat_map(|column| (0..GLYPHS / COLUMNS).map(move |row| row * COLUMNS + column))
        .collect();
    let masks: Arc<dyn GlyphMasks> = Arc::new(SquareMasks);
    let paint = Paint::solid(WorkingColor::from_srgb_u8(240, 240, 240, 255));
    let mut session = FrameSession::default();

    let first_run = run_of(face, &placed_in_turn, 0.0, Arc::clone(&masks))?
        .ok_or(DeviceTestFailure::Missing("glyph run"))?;
    let mut first_draft = session.begin(extent);
    first_draft.draw(|leaf| leaf.draw_glyphs(Arc::new(first_run), paint.clone()));
    let first_plan = FramePlanner::default().plan(first_draft.finish_borrowed())?;
    let _drawn = backend.execute_plan(&mut target.on(queue), &first_plan)?;
    let first_runs = glyph_mask_runs(&backend);
    let first_pages: BTreeSet<usize> = first_runs.iter().map(|page| page.index).collect();
    assert!(first_pages.len() >= 3, "{first_runs:?}");

    let consolidated_run =
        run_of(face, &pages_in_turn, 0.0, masks)?.ok_or(DeviceTestFailure::Missing("glyph run"))?;
    let mut next_draft = session.begin(extent);
    next_draft.draw(|leaf| leaf.draw_glyphs(Arc::new(consolidated_run), paint));
    let next_plan = FramePlanner::default().plan(next_draft.finish_borrowed())?;
    let _drawn = backend.execute_plan(&mut target.on(queue), &next_plan)?;
    let consolidated_runs = glyph_mask_runs(&backend);
    assert_eq!(consolidated_runs.len(), 1, "{consolidated_runs:?}");
    Ok(())
}
