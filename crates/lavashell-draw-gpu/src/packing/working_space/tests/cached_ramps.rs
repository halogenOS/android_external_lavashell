// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_draw::AffineTransform;

fn plan_transformed_gradients(
    session: &mut FrameSession,
    extent: PixelExtent,
    draws: &[(RoundedRect, AffineTransform)],
    paint: &Paint,
) -> Result<ExecutionPlan, DrawError> {
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(12, 16, 24, 255));
    draft.draw(|leaf| {
        for &(rect, transform) in draws {
            leaf.transformed(transform, |moved| {
                moved.fill_rounded_rect(rect, paint.clone());
            });
        }
    });
    FramePlanner::default().plan(draft.finish_borrowed())
}

fn prepare_srgb(
    frame: &mut FrameData<StandInSampling>,
    plan: &ExecutionPlan,
    atlas: &GlyphAtlas,
) -> Result<WorkingSpace, GpuDrawError> {
    frame.prepare_working_space(
        plan,
        OutputColorSpace::SrgbRgba8EncodedOnWrite,
        RootStart::Planned,
        atlas,
    )
}

#[test]
fn translated_gradient_frames_reuse_cached_ramp_and_respect_geometry_eligibility()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let spec = linear_gradient_spec(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
    let paint = Paint::gradient(Arc::clone(&spec));
    let mut session = FrameSession::default();
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let extreme_rect = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64e45, 64e45)?);
    let extreme_plan = plan_transformed_gradients(
        &mut session,
        extent,
        &[(extreme_rect, AffineTransform::scale(1e-45, 1e-45)?)],
        &paint,
    )?;
    let first_plan = plan_transformed_gradients(
        &mut session,
        extent,
        &[(card, AffineTransform::translation(0.0, 4.0)?)],
        &paint,
    )?;
    let scrolled_plan = plan_transformed_gradients(
        &mut session,
        extent,
        &[(card, AffineTransform::translation(12.0, 20.0)?)],
        &paint,
    )?;
    assert_eq!(extreme_plan.ops().len(), 1);
    assert_ne!(
        first_plan.ops()[0].paint_from_local(),
        scrolled_plan.ops()[0].paint_from_local()
    );

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut fresh = FrameData::<StandInSampling>::new(mask_staging()?);

    atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &extreme_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert!(cached.prepared_ramps.is_empty());
    assert!(
        cached
            .prepared_ramps
            .cached_ramp(spec.stops(), spec.interpolation(), false)
            .is_none()
    );

    assert_eq!(
        prepare_srgb(&mut cached, &first_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.existing(), &[]);
    assert_eq!(cached.prepared_ramps.missing().len(), 1);
    assert!(matches!(
        cached
            .prepared_ramps
            .cached_ramp(spec.stops(), spec.interpolation(), false),
        Some(CachedRamp::AlreadyPrepared(..))
    ));
    assert!(cached.try_place_prepared_ramps(&mut atlas));
    atlas.commit_frame();

    atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &scrolled_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert!(matches!(
        cached
            .prepared_ramps
            .cached_ramp(spec.stops(), spec.interpolation(), false),
        Some(CachedRamp::AlreadyPrepared(..))
    ));
    assert_eq!(
        prepare_srgb(&mut fresh, &scrolled_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing(), &[]);
    assert_eq!(cached.prepared_ramps.existing().len(), 1);
    assert_eq!(
        cached.prepared_ramps.existing(),
        fresh.prepared_ramps.existing()
    );

    atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &extreme_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(
        prepare_srgb(&mut fresh, &extreme_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert!(cached.prepared_ramps.is_empty());
    assert!(fresh.prepared_ramps.is_empty());
    Ok(())
}

#[test]
fn same_frame_mixed_eligibility_prepares_ramp_in_either_order() -> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let extreme_rect = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64e45, 64e45)?);
    let eligible = (card, AffineTransform::translation(8.0, 12.0)?);
    let ineligible = (extreme_rect, AffineTransform::scale(1e-45, 1e-45)?);
    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };

    for draws in [[ineligible, eligible], [eligible, ineligible]] {
        let spec = linear_gradient_spec(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
        let paint = Paint::gradient(Arc::clone(&spec));
        let mut session = FrameSession::default();
        let plan = plan_transformed_gradients(&mut session, extent, &draws, &paint)?;
        assert_eq!(plan.ops().len(), 2);

        let mut atlas = GlyphAtlas::new(&host);
        let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
        let mut fresh = FrameData::<StandInSampling>::new(mask_staging()?);

        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(cached.prepared_ramps.existing(), &[]);
        assert_eq!(cached.prepared_ramps.missing().len(), 1);
        assert!(matches!(
            cached
                .prepared_ramps
                .cached_ramp(spec.stops(), spec.interpolation(), false),
            Some(CachedRamp::AlreadyPrepared(..))
        ));
        assert!(cached.try_place_prepared_ramps(&mut atlas));
        atlas.commit_frame();

        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert!(matches!(
            cached
                .prepared_ramps
                .cached_ramp(spec.stops(), spec.interpolation(), false),
            Some(CachedRamp::AlreadyPrepared(..))
        ));
        assert_eq!(
            prepare_srgb(&mut fresh, &plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(cached.prepared_ramps.missing(), &[]);
        assert_eq!(cached.prepared_ramps.existing().len(), 1);
        assert_eq!(
            cached.prepared_ramps.existing(),
            fresh.prepared_ramps.existing()
        );
    }
    Ok(())
}

fn translucent_oklab_stops() -> Result<GradientStops, DrawError> {
    GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(120, 125, 130, 180),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(180, 185, 190, 180),
        )],
    )
}

fn hard_oklab_stops() -> Result<GradientStops, DrawError> {
    let mid = UnitInterval::new(0.5)?;
    let purple = WorkingColor::from_srgb_u8(0xA8, 0x55, 0xF7, 255);
    let sky = WorkingColor::from_srgb_u8(0x38, 0xBD, 0xF8, 255);
    GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, purple),
        vec![
            GradientStop::new(mid, purple),
            GradientStop::new(mid, sky),
            GradientStop::new(UnitInterval::ONE, sky),
        ],
    )
}

fn plan_animated_oklab_gradients(
    session: &mut FrameSession,
    extent: PixelExtent,
    shift: f64,
) -> Result<ExecutionPlan, DrawError> {
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 64.0)?);
    let translucent = Arc::new(GradientSpec::new(
        GradientKind::Radial {
            center: VectorPoint::new(16.0 + shift, 16.0)?,
            radius: PositiveScalar::new(24.0)?,
        },
        translucent_oklab_stops()?,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?);
    let rejected = Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(shift, 0.0)?,
            end: VectorPoint::new(64.0 + shift, 0.0)?,
        },
        hard_oklab_stops()?,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?);
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(12, 16, 24, 255));
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(card, Paint::gradient(translucent));
        leaf.fill_rounded_rect(card, Paint::gradient(rejected));
    });
    FramePlanner::default().plan(draft.finish_borrowed())
}

fn assert_animated_ramps_cached(
    ramps: &mut PreparedSrgbRamps,
    translucent_stops: &GradientStops,
    hard_stops: &GradientStops,
    hard_key: &RampMaskKey,
) {
    assert!(matches!(
        ramps.cached_ramp(translucent_stops, InterpolationSpace::Oklab, false),
        Some(CachedRamp::AlreadyPrepared(..))
    ));
    assert!(matches!(
        ramps.cached_ramp(hard_stops, InterpolationSpace::Oklab, true),
        Some(CachedRamp::Rejected(key)) if key == hard_key
    ));
}

#[test]
fn recreated_animated_gradient_specs_reuse_cached_stops_gamut_and_ramp_outcomes()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(64, 64)?;
    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut fresh = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut session = FrameSession::default();
    let translucent_stops = translucent_oklab_stops()?;
    let hard_stops = hard_oklab_stops()?;
    let hard_key = RampMaskKey::of_encoding(
        &hard_stops,
        InterpolationSpace::Oklab,
        RampEncoding::SrgbRgba8OpaqueClamped,
    )
    .ok_or(DrawError::GeometryOverflow)?;

    assert!(
        cached
            .prepared_ramps
            .cached_ramp(&translucent_stops, InterpolationSpace::Oklab, false)
            .is_none()
    );
    assert!(
        cached
            .prepared_ramps
            .cached_ramp(&hard_stops, InterpolationSpace::Oklab, true)
            .is_none()
    );

    let first_plan = plan_animated_oklab_gradients(&mut session, extent, 0.0)?;
    atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &first_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing().len(), 1);
    assert_animated_ramps_cached(
        &mut cached.prepared_ramps,
        &translucent_stops,
        &hard_stops,
        &hard_key,
    );
    assert!(cached.try_place_prepared_ramps(&mut atlas));
    atlas.commit_frame();

    for shift in [4.0, 8.0, 12.0] {
        let moved_plan = plan_animated_oklab_gradients(&mut session, extent, shift)?;
        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &moved_plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(
            prepare_srgb(&mut fresh, &moved_plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(cached.prepared_ramps.missing(), &[]);
        assert_eq!(
            cached.prepared_ramps.existing(),
            fresh.prepared_ramps.existing()
        );
        assert_eq!(cached.prepared_ramps.existing().len(), 1);
        assert_animated_ramps_cached(
            &mut cached.prepared_ramps,
            &translucent_stops,
            &hard_stops,
            &hard_key,
        );
        assert!(cached.rejected_srgb_ramps.get(&hard_key).is_some());
        atlas.commit_frame();
    }

    let mut empty_draft = session.begin(extent);
    empty_draft.clear(WorkingColor::from_srgb_u8(12, 16, 24, 255));
    let empty_plan = FramePlanner::default().plan(empty_draft.finish_borrowed())?;
    for _ in 0..2 {
        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &empty_plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        atlas.commit_frame();
    }
    assert!(
        cached
            .prepared_ramps
            .cached_ramp(&translucent_stops, InterpolationSpace::Oklab, false)
            .is_none()
    );
    assert!(
        cached
            .prepared_ramps
            .cached_ramp(&hard_stops, InterpolationSpace::Oklab, true)
            .is_none()
    );
    Ok(())
}
