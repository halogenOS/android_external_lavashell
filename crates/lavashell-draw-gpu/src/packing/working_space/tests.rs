// SPDX-License-Identifier: GPL-3.0-only
mod cached_leaf_ramps;
mod cached_ramps;
mod oklch_and_analytical;

use super::*;
use crate::packing::test_support::{
    NoExternalImages, NoPrograms, UnlimitedAtlasHost, mask_staging,
};
use crate::packing::{FrameData, FrameShading, PathTileCache, PieceRouting, SurfacePacking};
use crate::{InstanceSpace, RootInputs, RootStart};
use lavashell_draw::{
    AtlasFormat, AtlasMaskKey, BlendMode, DrawError, FramePlanner, FrameSession, FramesInFlight,
    GlyphAtlas, GlyphAtlasHost, GlyphMask, GlyphMaskPixels, GradientExtend, GradientKind,
    GradientSpec, GradientStop, GradientStops, InterpolationSpace, OutputColorSpace,
    OutputHeadroom, Paint, PixelExtent, PixelRect, RAMP_SAMPLES, RampEncoding, RampMaskKey,
    RoundedRect, UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::{DualSource, Partition};
use lavashell_test_draw_gpu::StandInSampling;
use std::sync::Arc;

struct TightAtlasHost {
    side: u32,
    spare: u64,
}

impl GlyphAtlasHost for TightAtlasHost {
    fn largest_image_side(&self) -> u32 {
        self.side
    }

    fn frames_in_flight(&self) -> FramesInFlight {
        FramesInFlight::default()
    }

    fn spare_memory_bytes(&self) -> Option<u64> {
        Some(self.spare)
    }
}

fn linear_gradient_spec(
    extend: GradientExtend,
    [r1, g1, b1]: [u8; 3],
    [r2, g2, b2]: [u8; 3],
) -> Result<Arc<GradientSpec>, DrawError> {
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(r1, g1, b1, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(r2, g2, b2, 255),
        )],
    )?;
    Ok(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(64.0, 0.0)?,
        },
        stops,
        extend,
        InterpolationSpace::Srgb,
    )?))
}

fn gradient_paint(
    extend: GradientExtend,
    first: [u8; 3],
    second: [u8; 3],
) -> Result<Paint, DrawError> {
    Ok(Paint::gradient(linear_gradient_spec(
        extend, first, second,
    )?))
}

#[test]
fn non_hardware_srgb_targets_and_plus_blend_always_stay_in_linear_rec2020()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let full = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 64.0)?);
    let decal_paint = gradient_paint(GradientExtend::Decal, [40, 80, 120], [200, 160, 80])?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::TRANSPARENT);
    draft.draw(|leaf| leaf.fill_rounded_rect(full, decal_paint));
    let decal_plan = FramePlanner::default().plan(draft.finish_borrowed())?;

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let atlas = GlyphAtlas::new(&host);
    let mut frame = FrameData::<StandInSampling>::new(mask_staging()?);
    for unorm_space in [
        OutputColorSpace::SrgbRgba8,
        OutputColorSpace::DisplayP3Rgba8,
        OutputColorSpace::Rec2020PqRgb10A2,
        OutputColorSpace::ScRgbRgba16F,
        OutputColorSpace::WorkingRgba16F,
    ] {
        assert_eq!(
            frame.prepare_working_space(&decal_plan, unorm_space, RootStart::Planned, &atlas)?,
            WorkingSpace::LinearRec2020
        );
    }
    assert_eq!(
        frame.prepare_working_space(
            &decal_plan,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            RootStart::Planned,
            &atlas,
        )?,
        WorkingSpace::LinearSrgb
    );

    let mut plus_draft = session.begin(extent);
    plus_draft.clear(WorkingColor::from_srgb_u8(10, 20, 30, 255));
    plus_draft.draw(|leaf| {
        leaf.fill_rounded_rect(
            full,
            Paint::solid(WorkingColor::from_srgb_u8(50, 60, 70, 255)).with_blend(BlendMode::Plus),
        );
    });
    let plus_plan = FramePlanner::default().plan(plus_draft.finish_borrowed())?;
    assert_eq!(
        frame.prepare_working_space(
            &plus_plan,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            RootStart::Planned,
            &atlas,
        )?,
        WorkingSpace::LinearRec2020
    );
    Ok(())
}

#[test]
fn prepared_srgb_ramps_keep_order_and_roll_back_cleanly_when_atlas_lacks_space()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let first = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let second = RoundedRect::sharp(PixelRect::from_edges(0.0, 32.0, 64.0, 64.0)?);
    let paint_a = gradient_paint(GradientExtend::Clamp, [10, 20, 30], [200, 120, 60])?;
    let paint_b = gradient_paint(GradientExtend::Clamp, [20, 180, 90], [220, 60, 180])?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::TRANSPARENT);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(first, paint_a);
        leaf.fill_rounded_rect(second, paint_b);
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;

    let reserved_plus_one_srgb_page = u64::from(RAMP_SAMPLES * RAMP_SAMPLES) * (4 + 1 + 4);
    let tight = TightAtlasHost {
        side: RAMP_SAMPLES,
        spare: reserved_plus_one_srgb_page,
    };
    let mut atlas = GlyphAtlas::new(&tight);
    let almost_full = PixelExtent::new(RAMP_SAMPLES, RAMP_SAMPLES - 1)?;
    let blocker_mask = GlyphMask::new(
        0,
        0,
        almost_full,
        GlyphMaskPixels::Rgba8Srgb(vec![[0; 4]; almost_full.pixel_count()]),
    )?;
    let blocker_stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, WorkingColor::from_srgb_u8(5, 5, 5, 255)),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(250, 250, 250, 255),
        )],
    )?;
    let blocker = AtlasMaskKey::Ramp(
        RampMaskKey::of_encoding(
            &blocker_stops,
            InterpolationSpace::Srgb,
            RampEncoding::SrgbRgba8,
        )
        .ok_or(DrawError::GeometryOverflow)?,
    );
    assert!(
        atlas
            .try_place_optional(blocker.clone(), &blocker_mask)
            .is_some()
    );
    atlas.commit_frame();

    let mut frame = FrameData::<StandInSampling>::new(mask_staging()?);
    let space = frame.prepare_working_space(
        &plan,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        RootStart::Planned,
        &atlas,
    )?;
    assert_eq!(space, WorkingSpace::LinearSrgb);
    assert_eq!(frame.prepared_ramps.missing().len(), 2);

    assert!(!frame.try_place_prepared_ramps(&mut atlas));
    assert_eq!(atlas.page_count(AtlasFormat::Rgba8Srgb), 1);
    assert!(atlas.contains_mask(&blocker));
    assert_eq!(
        atlas.resident_mask(&blocker).map(|slot| slot.height),
        Some(RAMP_SAMPLES - 1)
    );
    Ok(())
}

#[test]
fn prepared_srgb_ramps_stage_once_into_mask_uploads_through_pack_in_space()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let first = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let second = RoundedRect::sharp(PixelRect::from_edges(0.0, 32.0, 64.0, 64.0)?);
    let paint = gradient_paint(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(12, 16, 24, 255));
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(first, paint.clone());
        leaf.fill_rounded_rect(second, paint);
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut space = InstanceSpace::new(());
    let mut path_tiles = PathTileCache::default();
    let mut frame = FrameData::<StandInSampling>::new(mask_staging()?);
    let partition = Partition::specialized();

    atlas.start_frame(&host);
    space.start_frame();
    assert_eq!(
        frame.prepare_working_space(
            &plan,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            RootStart::Planned,
            &atlas,
        )?,
        WorkingSpace::LinearSrgb
    );
    assert!(frame.try_place_prepared_ramps(&mut atlas));

    frame.pack_in_space(
        &plan,
        FrameShading {
            dual_source: DualSource::Supported,
            programs: &NoPrograms,
            routing: PieceRouting {
                partition: &partition,
                workload: None,
            },
        },
        RootInputs {
            external: &NoExternalImages,
            start: RootStart::Planned,
            output_headroom: OutputHeadroom::Bounded(PositiveScalar::ONE),
        },
        SurfacePacking {
            atlas: &mut atlas,
            space: &mut space,
            path_tiles: &mut path_tiles,
        },
        FramesInFlight::default(),
        WorkingSpace::LinearSrgb,
    )?;
    assert_eq!(frame.mask_uploads.len(), 1);
    assert_eq!(frame.mask_uploads[0].slot.format, AtlasFormat::Rgba8Srgb);
    Ok(())
}

#[test]
fn cached_prepared_srgb_ramps_match_fresh_frame_data_and_recover_after_atlas_reset()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let first = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let second = RoundedRect::sharp(PixelRect::from_edges(0.0, 32.0, 64.0, 64.0)?);
    let paint_a = gradient_paint(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
    let paint_b = gradient_paint(GradientExtend::Clamp, [40, 180, 90], [200, 60, 160])?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(12, 16, 24, 255));
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(first, paint_a.clone());
        leaf.fill_rounded_rect(second, paint_a.clone());
        leaf.fill_rounded_rect(second, paint_b.clone());
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut fresh = FrameData::<StandInSampling>::new(mask_staging()?);

    atlas.start_frame(&host);
    assert_eq!(
        cached.prepare_working_space(
            &plan,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            RootStart::Planned,
            &atlas,
        )?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing().len(), 2);
    assert_eq!(cached.prepared_ramps.existing(), &[]);
    assert!(cached.try_place_prepared_ramps(&mut atlas));
    atlas.commit_frame();

    atlas.start_frame(&host);
    assert_eq!(
        cached.prepare_working_space(
            &plan,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            RootStart::Planned,
            &atlas,
        )?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(
        fresh.prepare_working_space(
            &plan,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            RootStart::Planned,
            &atlas,
        )?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing(), &[]);
    assert_eq!(
        cached.prepared_ramps.existing(),
        fresh.prepared_ramps.existing()
    );
    assert_eq!(cached.prepared_ramps.existing().len(), 2);

    let reset_atlas = GlyphAtlas::new(&host);
    assert_eq!(
        cached.prepare_working_space(
            &plan,
            OutputColorSpace::SrgbRgba8EncodedOnWrite,
            RootStart::Planned,
            &reset_atlas,
        )?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.existing(), &[]);
    assert_eq!(cached.prepared_ramps.missing().len(), 2);
    Ok(())
}
