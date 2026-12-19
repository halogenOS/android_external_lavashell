// SPDX-License-Identifier: GPL-3.0-only
use super::captured_frames::capturing;
use super::*;
use lavashell_core::prelude::PixelSize;
use lavashell_draw::{PixelExtent, WorkingColor};

const WIDE_BUFFER: PixelSize = PixelSize {
    width: 64,
    height: HEIGHT,
};

#[test]
fn a_frame_at_a_non_square_scale_fills_exactly_the_scaled_buffer() -> Result<(), TestError> {
    let mut state: RendererState<NoControl> = RendererState::new(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
    )?;
    let captured = capturing(&mut state, &registered())?;
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Transparent,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    let surface_state = SurfaceState::default();
    let square = frame(1, &surface_state);
    let wide = ScaledViewport {
        scale: PixelScale::filling(square.scaled_viewport.viewport, WIDE_BUFFER)?,
        ..square.scaled_viewport
    };
    let background = DrawCommand::Fill {
        shape: Rect::from_size(wide.viewport.size).into(),
        brush: Brush::Solid(Color::WHITE),
    };
    let snapshot = tree_with_leaf([background])?.snapshot();
    let wide_frame = PresentFrame {
        scaled_viewport: wide,
        ..square
    };

    let drawn = state.draw(surface()?, wide_frame, &snapshot)?;
    let working = captured.last()?;

    assert_eq!(drawn.outcome, FrameOutcome::Shown);
    assert_eq!(state.contents(surface()?, wide)?, SurfaceContents::Current);
    let square_scale = ScaledViewport {
        scale: PixelScale::SQUARE,
        ..wide
    };
    assert_eq!(
        state.contents(surface()?, square_scale)?,
        SurfaceContents::Outdated
    );
    let wide_extent = PixelExtent::new(WIDE_BUFFER.width, WIDE_BUFFER.height)?;
    assert_eq!(working.extent(), wide_extent);
    let white = WorkingColor::from_srgb_u8(u8::MAX, u8::MAX, u8::MAX, u8::MAX).to_premultiplied();
    let not_white = pixels_unlike(&working, white, |_, _| true);
    assert!(not_white.is_empty(), "{not_white:?}");
    Ok(())
}

#[test]
fn an_opaque_direct_srgb_surface_reports_unpreserved_after_drawing_and_repaints_whole_frame_under_tracked_damage()
-> Result<(), TestError> {
    let mut state: RendererState<NoControl> = RendererState::new(
        &HeadlessPresentation::with_surfaces(),
        &registered(),
        &setup(),
    )?;
    state.attach(Attach {
        surface: surface()?,
        window: Arc::new(HeadlessWindow),
        alpha: SurfaceAlpha::Opaque,
        output: OutputRequest::default(),
        hdr_metadata: None,
        control: NoControl,
    })?;
    let surface_state = SurfaceState::default();
    let base_frame = frame(1, &surface_state);
    let wide = ScaledViewport {
        scale: PixelScale::filling(base_frame.scaled_viewport.viewport, WIDE_BUFFER)?,
        ..base_frame.scaled_viewport
    };
    let background = DrawCommand::Fill {
        shape: Rect::from_size(wide.viewport.size).into(),
        brush: Brush::Solid(Color::WHITE),
    };
    let patch_shape = Rect::new(Dp::new(4.0), Dp::new(4.0), Dp::new(8.0), Dp::new(8.0));
    let initial_patch = DrawCommand::Fill {
        shape: patch_shape.into(),
        brush: Brush::Solid(Color::rgb(0x00_00_00)),
    };
    let updated_patch = DrawCommand::Fill {
        shape: patch_shape.into(),
        brush: Brush::Solid(Color::rgb(0x14_8C_DC)),
    };

    let first_snapshot = tree_with_leaf([background.clone(), initial_patch])?.snapshot();
    let first_frame = PresentFrame {
        scaled_viewport: wide,
        ..base_frame
    };
    let first_drawn = state.draw(surface()?, first_frame, &first_snapshot)?;
    let total_pixels = u64::from(WIDE_BUFFER.width) * u64::from(WIDE_BUFFER.height);
    assert_eq!(first_drawn.outcome, FrameOutcome::Shown);
    assert_eq!(first_drawn.stats.damaged_pixels, total_pixels);
    assert_eq!(
        state.contents(surface()?, wide)?,
        SurfaceContents::Unpreserved
    );
    let square_scale = ScaledViewport {
        scale: PixelScale::SQUARE,
        ..wide
    };
    assert_eq!(
        state.contents(surface()?, square_scale)?,
        SurfaceContents::Outdated
    );

    let second_snapshot = tree_with_leaf([background, updated_patch])?.snapshot();
    let second_frame = PresentFrame {
        scaled_viewport: wide,
        ..frame(2, &surface_state)
    };
    let second_drawn = state.draw(surface()?, second_frame, &second_snapshot)?;
    assert_eq!(second_drawn.outcome, FrameOutcome::Shown);
    assert_eq!(second_drawn.stats.damaged_pixels, total_pixels * 2);
    Ok(())
}
