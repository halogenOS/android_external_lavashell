// SPDX-License-Identifier: GPL-3.0-only
use crate::VulkanDrawBackend;
use crate::test_device::{
    DeviceTestFailure, copy_offset_alignment, create_render_target, new_draw_backend,
    open_test_device,
};
use ash::vk;
use lavashell_draw::{
    AtlasFormat, CanvasBackend, DrawError, FramePlanner, FrameSession, GlyphAtlas, GlyphFaceId,
    GlyphMaskKey, GlyphMaskKind, GlyphMasks, GlyphPositioning, GlyphRun, Paint, PathCommand,
    PathContour, PathData, PixelExtent, PixelRect, PositionedGlyph, PositiveScalar, RunGlyph,
    SubpixelOrigin, VectorPoint, WorkingColor,
};
use lavashell_draw_gpu::AtlasPage;
use lavashell_draw_shaders::records::Words;
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_test_vulkan::PooledTestDevice;
use lavashell_vulkan::{ColorFormat, RenderTarget};
use std::ops::Range;
use std::sync::Arc;

const SIDE: u32 = 64;

struct RightTriangle;

impl GlyphMasks for RightTriangle {
    fn outline(&self, key: &GlyphMaskKey) -> Result<Option<PathData>, ErasedFailure> {
        let side = key.size.get() / 2.0;
        let corner = |x: f64, y: f64| VectorPoint::new(x * side, -y * side);
        let corners = [corner(0.0, 0.0), corner(1.0, 0.0), corner(1.0, 1.0)];
        let [first, second, third] = corners.map(|corner| corner.map_err(ErasedFailure::of));
        Ok(Some(PathData::from_contours(vec![PathContour::new(vec![
            PathCommand::MoveTo(first?),
            PathCommand::LineTo(second?),
            PathCommand::LineTo(third?),
            PathCommand::Close,
        ])])))
    }
}

const TEXT_SIZE: f64 = 12.0;
const DISPLAY_SIZE: f64 = 96.0;

fn keys(face: GlyphFaceId, glyphs: Range<u32>, size: f64) -> Result<Vec<GlyphMaskKey>, DrawError> {
    glyphs
        .map(|glyph| {
            Ok(GlyphMaskKey {
                face,
                glyph,
                size: PositiveScalar::new(size)?,
                subpixel: SubpixelOrigin::Zero,
                kind: GlyphMaskKind::Grayscale,
            })
        })
        .collect()
}

fn mask_texels(keys: &[GlyphMaskKey]) -> Result<Vec<usize>, DeviceTestFailure> {
    let mut texels = Vec::new();
    for key in keys {
        let mask = RightTriangle
            .rasterize(key)
            .map_err(|failure| DrawError::RasterizeGlyph { key: *key, failure })?;
        texels.extend(mask.map(|mask| mask.extent().pixel_count()));
    }
    Ok(texels)
}

fn mask_bytes(keys: &[GlyphMaskKey]) -> Result<usize, DeviceTestFailure> {
    Ok(mask_texels(keys)?.into_iter().sum())
}

fn staged_bytes_before_frame_words(
    keys: &[GlyphMaskKey],
    alignment: usize,
) -> Result<usize, DeviceTestFailure> {
    let masks_end: usize = (mask_texels(keys)?.into_iter())
        .fold(0, |end, texels| end.next_multiple_of(alignment) + texels);
    Ok(masks_end.next_multiple_of(size_of::<Words>()))
}

struct Surface {
    backend: VulkanDrawBackend,
    target: RenderTarget,
    device: PooledTestDevice,
}

impl Surface {
    fn draw(&mut self, keys: &[GlyphMaskKey]) -> Result<usize, DeviceTestFailure> {
        let glyphs = (keys.iter().zip(0_u32..))
            .map(|(key, column)| {
                let origin = VectorPoint::new(2.0 + f64::from(column % 8) * 7.0, 8.0)?;
                let side = key.size.get() / 2.0;
                Ok(PositionedGlyph {
                    glyph: RunGlyph {
                        face: key.face,
                        glyph: key.glyph,
                        size: key.size,
                    },
                    origin,
                    ink: PixelRect::from_edges(
                        origin.x(),
                        origin.y() - side,
                        origin.x() + side,
                        origin.y(),
                    )?,
                })
            })
            .collect::<Result<Vec<_>, DrawError>>()?;
        let run = GlyphRun::new(
            glyphs,
            GlyphPositioning::QuarterPixel,
            GlyphMaskKind::Grayscale,
            Arc::new(RightTriangle),
        )?;
        let mut session = FrameSession::default();
        let mut draft = session.begin(PixelExtent::new(SIDE, SIDE)?);
        draft.draw(|leaf| {
            if let Some(run) = run {
                leaf.draw_glyphs(
                    Arc::new(run),
                    Paint::solid(WorkingColor::from_srgb_u8(240, 240, 240, 255)),
                );
            }
        });
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        let completed =
            (self.backend).execute_plan(&mut self.target.on(self.device.queue()), &plan)?;
        Ok(completed.metrics.uploaded_bytes)
    }

    fn held_page_sides(&mut self) -> Vec<u32> {
        let glyphs = (self.backend.renders.get_mut(self.target.key()))
            .map(|surface| surface.state.images.glyphs_mut());
        (glyphs.into_iter())
            .flat_map(|glyphs| {
                let atlas: &GlyphAtlas = glyphs.pages.start_frame(&glyphs.host);
                let atlas_pages: Vec<_> = (AtlasFormat::ALL.into_iter())
                    .flat_map(|format| {
                        (0..)
                            .filter_map(move |index| {
                                let side = atlas.page_side(format, index)?;
                                Some((AtlasPage { format, index }, side))
                            })
                            .take(atlas.page_count(format))
                    })
                    .collect();
                (atlas_pages.into_iter())
                    .filter(|(page, _)| glyphs.pages.page(*page).is_ok())
                    .map(|(_, side)| side)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn held_pages_have_framebuffers(&mut self) -> bool {
        let glyphs = (self.backend.renders.get_mut(self.target.key()))
            .map(|surface| surface.state.images.glyphs_mut());
        (glyphs.into_iter()).any(|glyphs| {
            let atlas: &GlyphAtlas = glyphs.pages.start_frame(&glyphs.host);
            let pages: Vec<_> = (AtlasFormat::ALL.into_iter())
                .flat_map(|format| {
                    (0..)
                        .filter_map(move |index| {
                            atlas
                                .page_side(format, index)
                                .map(|_| AtlasPage { format, index })
                        })
                        .take(atlas.page_count(format))
                })
                .collect();
            pages.into_iter().any(|page| {
                glyphs
                    .pages
                    .page(page)
                    .is_ok_and(|held| held.framebuffer.is_some())
            })
        })
    }

    fn held_pages(&mut self) -> usize {
        self.held_page_sides().len()
    }

    fn held_page_area(&mut self) -> Result<usize, DrawError> {
        (self.held_page_sides().into_iter())
            .map(|side| Ok(PixelExtent::new(side, side)?.pixel_count()))
            .sum()
    }
}

#[test]
fn a_mask_uploads_once_and_its_page_goes_once_every_frame_that_read_it_finished()
-> Result<(), DeviceTestFailure> {
    let mut device = open_test_device()?;
    let backend = new_draw_backend(&mut device)?;
    let target = {
        let (device_ref, queue) = device.device_and_queue();
        create_render_target(
            device_ref,
            queue,
            vk::Extent2D {
                width: SIDE,
                height: SIDE,
            },
        )?
    };
    let mut surface = Surface {
        backend,
        target,
        device,
    };
    let face = GlyphFaceId::next().ok_or(DeviceTestFailure::FaceIdsUsedUp)?;
    let shown = keys(face, 0..4, TEXT_SIZE)?;
    let first = surface.draw(&shown)?;
    let again = surface.draw(&shown)?;
    let alignment = copy_offset_alignment(surface.device.device(), ColorFormat::R8Unorm)?;
    assert_eq!(
        first - again,
        staged_bytes_before_frame_words(&shown, alignment)?
    );
    assert!(surface.held_pages() > 0);
    assert!(!surface.held_pages_have_framebuffers());
    surface.device.queue().wait_until_idle()?;
    assert_eq!(surface.draw(&[])?, 0);
    assert_eq!(surface.held_pages(), 0);
    Ok(())
}

#[test]
fn the_pages_of_a_surface_grow_to_hold_a_larger_working_set_of_masks()
-> Result<(), DeviceTestFailure> {
    let mut device = open_test_device()?;
    let backend = new_draw_backend(&mut device)?;
    let target = {
        let (device_ref, queue) = device.device_and_queue();
        create_render_target(
            device_ref,
            queue,
            vk::Extent2D {
                width: SIDE,
                height: SIDE,
            },
        )?
    };
    let mut surface = Surface {
        backend,
        target,
        device,
    };
    let face = GlyphFaceId::next().ok_or(DeviceTestFailure::FaceIdsUsedUp)?;
    let few = keys(face, 0..1, TEXT_SIZE)?;
    assert!(surface.draw(&few)? >= mask_bytes(&few)?);
    let small = surface.held_page_area()?;
    let many = keys(face, 0..300, DISPLAY_SIZE)?;
    assert!(surface.draw(&many)? >= mask_bytes(&many)?);
    let grown = surface.held_page_area()?;
    assert!(grown >= mask_bytes(&many)?);
    assert!(grown > small);
    Ok(())
}
