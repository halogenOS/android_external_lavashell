// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_draw::{AffineTransform, HuePath, LinearRec2020, RetainedLeaf};

fn plan_retained(
    planner: &mut FramePlanner,
    session: &mut FrameSession,
    extent: PixelExtent,
    leaf: &RetainedLeaf,
    shift: [f64; 2],
) -> Result<ExecutionPlan, DrawError> {
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(12, 16, 24, 255));
    draft.draw(|root| {
        if let Ok(transform) = AffineTransform::translation(shift[0], shift[1]) {
            root.transformed(transform, |moved| moved.place_retained(leaf));
        }
    });
    planner.plan(draft.finish_borrowed())
}

fn has_shared_leaf_segment(plan: &ExecutionPlan) -> bool {
    plan.passes().iter().any(|pass| {
        if let PassKind::Geometry(geometry) = pass {
            plan.batches_of(geometry).iter().any(|batch| {
                plan.batch_segments(batch)
                    .any(|segment| matches!(segment, BatchOpSegment::SharedLeaf { .. }))
            })
        } else {
            false
        }
    })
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
fn retained_leaf_caches_srgb_ramp_keys_bypasses_stops_cache_and_recovers_from_eviction()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(128, 128)?;
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let spec = linear_gradient_spec(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
    let leaf = RetainedLeaf::record(|recorded| {
        recorded.fill_rounded_rect(card, Paint::gradient(Arc::clone(&spec)));
    })?;

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut fresh = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();

    let first_plan = plan_retained(&mut planner, &mut session, extent, &leaf, [0.0, 0.0])?;
    assert!(has_shared_leaf_segment(&first_plan));
    atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &first_plan, &atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing().len(), 1);
    assert!(cached.try_place_prepared_ramps(&mut atlas));
    atlas.commit_frame();

    for step in [4.0, 8.0, 12.0] {
        let moved = plan_retained(&mut planner, &mut session, extent, &leaf, [step, step])?;
        assert!(has_shared_leaf_segment(&moved));
        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &moved, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(
            prepare_srgb(&mut fresh, &moved, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert_eq!(cached.prepared_ramps.missing(), &[]);
        assert_eq!(cached.prepared_ramps.existing().len(), 1);
        assert_eq!(
            cached.prepared_ramps.existing(),
            fresh.prepared_ramps.existing()
        );
        atlas.commit_frame();
    }

    assert!(
        cached
            .prepared_ramps
            .cached_ramp(spec.stops(), spec.interpolation(), false)
            .is_none()
    );

    let mut evicted_atlas = GlyphAtlas::new(&host);
    let after_eviction = plan_retained(&mut planner, &mut session, extent, &leaf, [16.0, 16.0])?;
    evicted_atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &after_eviction, &evicted_atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.existing(), &[]);
    assert_eq!(cached.prepared_ramps.missing().len(), 1);
    assert!(cached.try_place_prepared_ramps(&mut evicted_atlas));
    evicted_atlas.commit_frame();

    let after_reupload = plan_retained(&mut planner, &mut session, extent, &leaf, [20.0, 20.0])?;
    evicted_atlas.start_frame(&host);
    assert_eq!(
        prepare_srgb(&mut cached, &after_reupload, &evicted_atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing(), &[]);
    assert_eq!(cached.prepared_ramps.existing().len(), 1);
    Ok(())
}

#[test]
fn retained_leaf_caches_rejected_and_rec2020_gradients_consistently() -> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(128, 128)?;
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 64.0)?);
    let mid = UnitInterval::new(0.5)?;
    let purple = WorkingColor::from_srgb_u8(0xA8, 0x55, 0xF7, 255);
    let sky = WorkingColor::from_srgb_u8(0x38, 0xBD, 0xF8, 255);
    let hard_stops = GradientStops::new(
        GradientStop::new(UnitInterval::ZERO, purple),
        vec![
            GradientStop::new(mid, purple),
            GradientStop::new(mid, sky),
            GradientStop::new(UnitInterval::ONE, sky),
        ],
    )?;
    let hard_key = RampMaskKey::of_encoding(
        &hard_stops,
        InterpolationSpace::Oklab,
        RampEncoding::SrgbRgba8OpaqueClamped,
    )
    .ok_or(DrawError::GeometryOverflow)?;
    let rejected_spec = Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(64.0, 0.0)?,
        },
        hard_stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?);
    let rejected_leaf = RetainedLeaf::record(|recorded| {
        recorded.fill_rounded_rect(card, Paint::gradient(rejected_spec));
    })?;

    let vivid_stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(255, 0, 0, 180),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(0, 0, 255, 180),
        )],
    )?;
    let rec2020_spec = Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(64.0, 0.0)?,
        },
        vivid_stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklch(HuePath::Longer),
    )?);
    let rec2020_leaf = RetainedLeaf::record(|recorded| {
        recorded.fill_rounded_rect(card, Paint::gradient(rec2020_spec));
    })?;

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();

    for step in [0.0, 4.0, 8.0] {
        let plan = plan_retained(
            &mut planner,
            &mut session,
            extent,
            &rejected_leaf,
            [step, 0.0],
        )?;
        assert!(has_shared_leaf_segment(&plan));
        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &plan, &atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert!(cached.prepared_ramps.is_empty());
        assert!(cached.rejected_srgb_ramps.get(&hard_key).is_some());
        atlas.commit_frame();
    }

    for step in [0.0, 4.0] {
        let plan = plan_retained(
            &mut planner,
            &mut session,
            extent,
            &rec2020_leaf,
            [step, 0.0],
        )?;
        assert!(has_shared_leaf_segment(&plan));
        atlas.start_frame(&host);
        assert_eq!(
            prepare_srgb(&mut cached, &plan, &atlas)?,
            WorkingSpace::LinearRec2020
        );
        assert!(cached.prepared_ramps.is_empty());
        atlas.commit_frame();
    }
    Ok(())
}

fn first_shared_leaf(plan: &ExecutionPlan) -> Option<&LoweredLeafOps> {
    plan.passes().iter().find_map(|pass| {
        let PassKind::Geometry(geometry) = pass else {
            return None;
        };
        plan.batches_of(geometry).iter().find_map(|batch| {
            plan.batch_segments(batch)
                .find_map(|segment| match segment {
                    BatchOpSegment::SharedLeaf { leaf, .. } => Some(leaf),
                    BatchOpSegment::Direct { .. } | BatchOpSegment::SharedSlice { .. } => None,
                })
        })
    })
}

#[test]
fn cached_leaf_ramps_refresh_cleanly_when_atlas_largest_page_side_changes()
-> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(128, 128)?;
    let card = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let spec = linear_gradient_spec(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
    let leaf = RetainedLeaf::record(|recorded| {
        recorded.fill_rounded_rect(card, Paint::gradient(Arc::clone(&spec)));
    })?;

    let large_host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let small_host = UnlimitedAtlasHost {
        side: RAMP_SAMPLES - 1,
        frames: FramesInFlight::default(),
    };
    let mut large_atlas = GlyphAtlas::new(&large_host);
    let mut small_atlas = GlyphAtlas::new(&small_host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();

    let first_plan = plan_retained(&mut planner, &mut session, extent, &leaf, [0.0, 0.0])?;
    assert!(has_shared_leaf_segment(&first_plan));
    large_atlas.start_frame(&large_host);
    assert_eq!(
        prepare_srgb(&mut cached, &first_plan, &large_atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing().len(), 1);
    assert!(cached.try_place_prepared_ramps(&mut large_atlas));
    large_atlas.commit_frame();

    for step in [4.0, 8.0, 12.0] {
        let small_plan = plan_retained(&mut planner, &mut session, extent, &leaf, [step, 0.0])?;
        assert!(has_shared_leaf_segment(&small_plan));
        small_atlas.start_frame(&small_host);
        assert_eq!(
            prepare_srgb(&mut cached, &small_plan, &small_atlas)?,
            WorkingSpace::LinearSrgb
        );
        assert!(cached.prepared_ramps.is_empty());
        small_atlas.commit_frame();
    }
    assert!(
        cached
            .prepared_ramps
            .cached_ramp(spec.stops(), spec.interpolation(), false)
            .is_none()
    );

    let back_to_large = plan_retained(&mut planner, &mut session, extent, &leaf, [16.0, 0.0])?;
    large_atlas.start_frame(&large_host);
    assert_eq!(
        prepare_srgb(&mut cached, &back_to_large, &large_atlas)?,
        WorkingSpace::LinearSrgb
    );
    assert_eq!(cached.prepared_ramps.missing(), &[]);
    assert_eq!(cached.prepared_ramps.existing().len(), 1);
    large_atlas.commit_frame();
    Ok(())
}

#[test]
fn shared_slice_caches_eligible_leaf_ramps_across_frames() -> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(128, 128)?;
    let first = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let second = RoundedRect::sharp(PixelRect::from_edges(0.0, 32.0, 64.0, 64.0)?);
    let spec_a = linear_gradient_spec(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
    let spec_b = linear_gradient_spec(GradientExtend::Clamp, [40, 180, 90], [200, 60, 160])?;
    let split_srgb_leaf = RetainedLeaf::record(|recorded| {
        recorded.fill_rounded_rect(first, Paint::gradient(Arc::clone(&spec_a)));
        recorded.fill_rounded_rect(second, Paint::gradient(Arc::clone(&spec_b)));
    })?;

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();

    let first_plan = plan_retained(
        &mut planner,
        &mut session,
        extent,
        &split_srgb_leaf,
        [0.0, 0.0],
    )?;
    let leaf = first_shared_leaf(&first_plan).ok_or(DrawError::GeometryOverflow)?;
    assert_eq!(leaf.ops().len(), 2);

    atlas.start_frame(&host);
    cached.prepared_ramps.start_frame();
    cached.rejected_srgb_ramps.start_frame();
    let mut state = SrgbEligibility {
        plan: &first_plan,
        atlas: &atlas,
        rejected_ramps: &mut cached.rejected_srgb_ramps,
        prepared_ramps: &mut cached.prepared_ramps,
        evicted_ops: Vec::new(),
    };
    assert_eq!(
        state.check_shared_slice(leaf, 0, &leaf.ops()[0..1])?,
        SrgbSupport::Eligible
    );
    assert_eq!(state.prepared_ramps.missing().len(), 1);
    assert_eq!(
        state.check_shared_slice(leaf, 1, &leaf.ops()[1..2])?,
        SrgbSupport::Eligible
    );
    assert_eq!(cached.prepared_ramps.missing().len(), 2);
    assert!(cached.try_place_prepared_ramps(&mut atlas));
    atlas.commit_frame();

    for step in [4.0, 8.0, 12.0] {
        let moved = plan_retained(
            &mut planner,
            &mut session,
            extent,
            &split_srgb_leaf,
            [step, step],
        )?;
        let moved_leaf = first_shared_leaf(&moved).ok_or(DrawError::GeometryOverflow)?;
        atlas.start_frame(&host);
        cached.prepared_ramps.start_frame();
        cached.rejected_srgb_ramps.start_frame();
        let mut moved_state = SrgbEligibility {
            plan: &moved,
            atlas: &atlas,
            rejected_ramps: &mut cached.rejected_srgb_ramps,
            prepared_ramps: &mut cached.prepared_ramps,
            evicted_ops: Vec::new(),
        };
        assert_eq!(
            moved_state.check_shared_slice(moved_leaf, 0, &moved_leaf.ops()[0..1])?,
            SrgbSupport::Eligible
        );
        assert_eq!(
            moved_state.check_shared_slice(moved_leaf, 1, &moved_leaf.ops()[1..2])?,
            SrgbSupport::Eligible
        );
        assert_eq!(cached.prepared_ramps.missing(), &[]);
        assert_eq!(cached.prepared_ramps.existing().len(), 2);
        atlas.commit_frame();
    }
    assert!(
        cached
            .prepared_ramps
            .cached_ramp(spec_a.stops(), spec_a.interpolation(), false)
            .is_none()
    );
    assert!(
        cached
            .prepared_ramps
            .cached_ramp(spec_b.stops(), spec_b.interpolation(), false)
            .is_none()
    );
    Ok(())
}

#[test]
fn shared_slice_stays_exact_when_out_of_slice_op_requires_rec2020() -> Result<(), GpuDrawError> {
    let extent = PixelExtent::new(128, 128)?;
    let first = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 64.0, 32.0)?);
    let second = RoundedRect::sharp(PixelRect::from_edges(0.0, 32.0, 64.0, 64.0)?);
    let spec_a = linear_gradient_spec(GradientExtend::Clamp, [10, 80, 160], [220, 140, 40])?;
    let wide_gamut = WorkingColor::new(LinearRec2020::new(1.0, 0.0, 0.0)?, UnitInterval::ONE);
    let mixed_leaf = RetainedLeaf::record(|recorded| {
        recorded.fill_rounded_rect(first, Paint::gradient(Arc::clone(&spec_a)));
        recorded.fill_rounded_rect(second, Paint::solid(wide_gamut));
    })?;

    let host = UnlimitedAtlasHost {
        side: 512,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    let mut cached = FrameData::<StandInSampling>::new(mask_staging()?);
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();
    let mixed_plan = plan_retained(&mut planner, &mut session, extent, &mixed_leaf, [0.0, 0.0])?;
    let leaf = first_shared_leaf(&mixed_plan).ok_or(DrawError::GeometryOverflow)?;
    assert_eq!(leaf.ops().len(), 2);

    atlas.start_frame(&host);
    cached.prepared_ramps.start_frame();
    cached.rejected_srgb_ramps.start_frame();
    let mut first_state = SrgbEligibility {
        plan: &mixed_plan,
        atlas: &atlas,
        rejected_ramps: &mut cached.rejected_srgb_ramps,
        prepared_ramps: &mut cached.prepared_ramps,
        evicted_ops: Vec::new(),
    };
    assert_eq!(
        first_state.check_shared_slice(leaf, 0, &leaf.ops()[0..1])?,
        SrgbSupport::Eligible
    );
    assert_eq!(cached.prepared_ramps.missing().len(), 1);
    assert!(cached.try_place_prepared_ramps(&mut atlas));
    atlas.commit_frame();

    atlas.start_frame(&host);
    cached.prepared_ramps.start_frame();
    cached.rejected_srgb_ramps.start_frame();
    let mut cached_srgb_state = SrgbEligibility {
        plan: &mixed_plan,
        atlas: &atlas,
        rejected_ramps: &mut cached.rejected_srgb_ramps,
        prepared_ramps: &mut cached.prepared_ramps,
        evicted_ops: Vec::new(),
    };
    assert_eq!(
        cached_srgb_state.check_shared_slice(leaf, 0, &leaf.ops()[0..1])?,
        SrgbSupport::Eligible
    );
    assert_eq!(cached.prepared_ramps.existing().len(), 1);
    assert_eq!(cached.prepared_ramps.missing(), &[]);

    let mut rec2020_state = SrgbEligibility {
        plan: &mixed_plan,
        atlas: &atlas,
        rejected_ramps: &mut cached.rejected_srgb_ramps,
        prepared_ramps: &mut cached.prepared_ramps,
        evicted_ops: Vec::new(),
    };
    assert_eq!(
        rec2020_state.check_shared_slice(leaf, 1, &leaf.ops()[1..2])?,
        SrgbSupport::RequiresRec2020
    );
    atlas.commit_frame();
    Ok(())
}
