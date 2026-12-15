// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::error::GpuDrawError;
use crate::frame_inputs::RootInputs;
use crate::instance_space::LeafKey;
use crate::packing::test_support::{NoExternalImages, NoPrograms, SurfacePacker};
use crate::packing::{PieceRouting, RangeId, WorkingSpace};
use crate::steps::RootStart;
use lavashell_draw::{
    AffineTransform, CornerRadii, DrawError, ExecutionPlan, FillRule, FrameDraft, FramePlanner,
    FrameSession, GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops,
    InterpolationSpace, OutputHeadroom, Paint, PathCommand, PathContour, PathData, PixelExtent,
    PixelRect, PositiveScalar, RetainedLeaf, RoundedRect, Stroke, StrokeCap, StrokeJoin,
    UnitInterval, VectorPoint, WorkingColor,
};
use lavashell_draw_shaders::{DualSource, Partition};
use lavashell_test_draw_gpu::StandInSampling;
use std::f64::consts::PI;
use std::sync::Arc;

const SIDE: u32 = 128;

#[derive(Debug, thiserror::Error)]
enum AffineLeafTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error("expected a resident packed leaf in instance space")]
    MissingResidentLeaf,
    #[error("expected in-place affine path leaf update to succeed")]
    ExpectedAffineUpdateHit,
}

fn curved_icon_path() -> Result<Arc<PathData>, DrawError> {
    let p = |x: f64, y: f64| VectorPoint::new(x, y);
    Ok(Arc::new(PathData::from_contours(vec![PathContour::new(
        vec![
            PathCommand::MoveTo(p(4.0, 12.0)?),
            PathCommand::CubicTo(p(4.0, 5.0)?, p(20.0, 5.0)?, p(20.0, 12.0)?),
            PathCommand::QuadTo(p(20.0, 20.0)?, p(12.0, 20.0)?),
            PathCommand::LineTo(p(4.0, 12.0)?),
        ],
    )])))
}

fn rotating_icon_leaf() -> Result<RetainedLeaf, DrawError> {
    let icon = curved_icon_path()?;
    let stroke = Stroke {
        width: PositiveScalar::new(2.0)?,
        join: StrokeJoin::Round,
        cap: StrokeCap::Round,
    };
    let fill_paint = Paint::solid(WorkingColor::from_srgb_u8(220, 140, 60, 255));
    let stroke_paint = Paint::solid(WorkingColor::from_srgb_u8(90, 210, 240, 255));
    let center = AffineTransform::translation(-12.0, -12.0)?;
    RetainedLeaf::record(|leaf| {
        leaf.transformed(center, |centered| {
            centered.fill_path(Arc::clone(&icon), FillRule::NonZero, fill_paint);
            centered.stroke_path(Arc::clone(&icon), stroke, stroke_paint);
        });
    })
}

fn rotating_gradient_icon_leaf() -> Result<RetainedLeaf, DrawError> {
    let icon = curved_icon_path()?;
    let stops = GradientStops::new(
        GradientStop::new(
            UnitInterval::ZERO,
            WorkingColor::from_srgb_u8(250, 90, 40, 255),
        ),
        vec![GradientStop::new(
            UnitInterval::ONE,
            WorkingColor::from_srgb_u8(40, 120, 240, 255),
        )],
    )?;
    let gradient = Paint::gradient(Arc::new(GradientSpec::new(
        GradientKind::Linear {
            start: VectorPoint::new(0.0, 0.0)?,
            end: VectorPoint::new(24.0, 24.0)?,
        },
        stops,
        GradientExtend::Clamp,
        InterpolationSpace::Oklab,
    )?));
    let center = AffineTransform::translation(-12.0, -12.0)?;
    RetainedLeaf::record(|leaf| {
        leaf.transformed(center, |centered| {
            centered.fill_path(icon, FillRule::NonZero, gradient);
        });
    })
}

fn build_rotating_scene<'session>(
    session: &'session mut FrameSession,
    extent: PixelExtent,
    leaf: &RetainedLeaf,
    scale: AffineTransform,
    angle: f64,
    shift_x: f64,
    outer_clip: Option<RoundedRect>,
) -> Result<FrameDraft<'session>, DrawError> {
    let transform = AffineTransform::translation(64.0 + shift_x, 64.0)?
        .concat(AffineTransform::rotation(angle)?)?
        .concat(scale)?;
    let mut draft = session.begin(extent);
    draft.draw(|frame| {
        let place = |inner: &mut lavashell_draw::LeafDraft| {
            inner.transformed(transform, |rotated| rotated.place_retained(leaf));
        };
        match outer_clip {
            Some(clip) => frame.clipped(clip, place),
            None => place(frame),
        }
    });
    Ok(draft)
}

fn resident_packed(
    packer: &SurfacePacker,
    leaf: &RetainedLeaf,
) -> Result<Arc<PackedLeaf<StandInSampling>>, AffineLeafTestFailure> {
    let key = LeafKey {
        resident_id: leaf.resident_id().clone(),
        occurrence: 0,
    };
    packer
        .space
        .leaf(&key)
        .map(|resident| Arc::clone(&resident.packed))
        .ok_or(AffineLeafTestFailure::MissingResidentLeaf)
}

fn try_direct_affine_update(
    surface: &mut SurfacePacker,
    previous: &PackedLeaf<StandInSampling>,
    plan: &ExecutionPlan,
) -> Result<Option<(PackedLeaf<StandInSampling>, LeafHeader)>, GpuDrawError> {
    let partition = Partition::full();
    let mut packing = Packing {
        data: &mut surface.frame,
        target: RangeId::Frame,
        atlas: &mut surface.atlas,
        path_tiles: &mut surface.path_tiles,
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
        working_space: WorkingSpace::LinearRec2020,
        op_used_optional_fallback: false,
    };
    packing.try_update_affine_path_leaf(previous, plan, &plan.leaves()[0])
}

#[test]
fn direct_affine_update_hits_for_rotated_solid_paths_and_declines_curved_clip_or_gradient()
-> Result<(), AffineLeafTestFailure> {
    let leaf = rotating_icon_leaf()?;
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let scale = AffineTransform::scale(0.625, 0.625)?;
    let mut packer = SurfacePacker::new(SIDE)?;
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();

    let first_draft = build_rotating_scene(&mut session, extent, &leaf, scale, 0.3, 0.0, None)?;
    let first_plan = planner.plan(first_draft.finish_borrowed())?;
    pack_plan_frames(&mut packer, &first_plan, 1, true)?;
    let initial_packed = resident_packed(&packer, &leaf)?;

    let rotated_draft = build_rotating_scene(&mut session, extent, &leaf, scale, 1.15, 1.4, None)?;
    let rotated_scene = rotated_draft.finish_borrowed();
    let rotated_plan = planner.plan(rotated_scene)?;
    let (updated, header) = try_direct_affine_update(&mut packer, &initial_packed, &rotated_plan)?
        .ok_or(AffineLeafTestFailure::ExpectedAffineUpdateHit)?;

    let mut fresh_surface = SurfacePacker::new(SIDE)?;
    let fresh_plan = FramePlanner::default().plan(rotated_scene)?;
    pack_plan_frames(&mut fresh_surface, &fresh_plan, 1, true)?;
    let fresh_leaf = resident_packed(&fresh_surface, &leaf)?;
    assert_eq!(header.as_slice(), fresh_leaf.range.header.as_slice());
    assert!(updated.range.image().eq(fresh_leaf.range.image()));

    let curved_clip = RoundedRect::new(
        PixelRect::from_edges(60.0, 60.0, 68.0, 68.0)?,
        CornerRadii::uniform(4.0)?,
    );
    let clipped_draft = build_rotating_scene(
        &mut session,
        extent,
        &leaf,
        scale,
        1.15,
        0.0,
        Some(curved_clip),
    )?;
    let clipped_plan = planner.plan(clipped_draft.finish_borrowed())?;
    assert!(try_direct_affine_update(&mut packer, &initial_packed, &clipped_plan)?.is_none());

    let gradient_leaf = rotating_gradient_icon_leaf()?;
    let mut gradient_packer = SurfacePacker::new(SIDE)?;
    let grad_first =
        build_rotating_scene(&mut session, extent, &gradient_leaf, scale, 0.3, 0.0, None)?;
    let grad_first_plan = planner.plan(grad_first.finish_borrowed())?;
    gradient_packer.pack_plan(
        &grad_first_plan,
        &NoExternalImages,
        OutputHeadroom::Unbounded,
        true,
    )?;
    let grad_initial = resident_packed(&gradient_packer, &gradient_leaf)?;
    let grad_second =
        build_rotating_scene(&mut session, extent, &gradient_leaf, scale, 1.2, 0.0, None)?;
    let grad_second_plan = planner.plan(grad_second.finish_borrowed())?;
    assert!(
        try_direct_affine_update(&mut gradient_packer, &grad_initial, &grad_second_plan)?.is_none()
    );
    Ok(())
}

#[test]
fn rotating_retained_path_leaf_keeps_blocks_and_matches_fresh_pack()
-> Result<(), AffineLeafTestFailure> {
    let leaf = rotating_icon_leaf()?;
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let scale = AffineTransform::scale(0.625, 0.625)?;
    let mut packer = SurfacePacker::new(SIDE)?;
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();
    let key = LeafKey {
        resident_id: leaf.resident_id().clone(),
        occurrence: 0,
    };

    let mut initial_blocks = None;
    let mut initial_end = 0;
    for step in 0..12 {
        let angle = 0.23 + f64::from(step) * (2.0 * PI / 13.0);
        let shift_x = f64::from(step) * 0.37;
        let draft = build_rotating_scene(&mut session, extent, &leaf, scale, angle, shift_x, None)?;
        let scene = draft.finish_borrowed();
        let plan = planner.plan(scene)?;
        packer.pack_plan(&plan, &NoExternalImages, OutputHeadroom::Unbounded, true)?;

        let expected_uploads = if step == 0 { 2 } else { 0 };
        assert_eq!(packer.frame.mask_uploads.len(), expected_uploads);

        let resident = packer
            .space
            .leaf(&key)
            .ok_or(AffineLeafTestFailure::MissingResidentLeaf)?;
        if let Some(expected_blocks) = &initial_blocks {
            assert_eq!(&resident.blocks, expected_blocks);
            assert_eq!(packer.space.end(), initial_end);
        } else {
            initial_blocks = Some(resident.blocks.clone());
            initial_end = packer.space.end();
        }
        for instance in &resident.packed.range.instances {
            assert_eq!(instance.shape[0], ShapeKind::Glyph.code());
            assert_eq!(instance.shape[3], MaskSampling::AffineBilinear.code());
        }

        let mut fresh_packer = SurfacePacker::new(SIDE)?;
        let fresh_plan = FramePlanner::default().plan(scene)?;
        pack_plan_frames(&mut fresh_packer, &fresh_plan, 1, true)?;
        let fresh_resident = fresh_packer
            .space
            .leaf(&key)
            .ok_or(AffineLeafTestFailure::MissingResidentLeaf)?;
        assert_eq!(resident.header, fresh_resident.header);
        assert!(
            resident
                .packed
                .range
                .image()
                .eq(fresh_resident.packed.range.image())
        );
    }
    Ok(())
}

fn pack_plan_frames(
    packer: &mut SurfacePacker,
    plan: &lavashell_draw::ExecutionPlan,
    frames: usize,
    commit: bool,
) -> Result<(), AffineLeafTestFailure> {
    let mut remaining = frames;
    while remaining > 0 {
        remaining -= 1;
        packer.pack_plan(plan, &NoExternalImages, OutputHeadroom::Unbounded, commit)?;
    }
    Ok(())
}

fn pack_rotating_frames(
    packer: &mut SurfacePacker,
    planner: &mut FramePlanner,
    session: &mut FrameSession,
    leaf: &RetainedLeaf,
    (angle, shift_x, outer_clip): (f64, f64, Option<RoundedRect>),
    frames: usize,
    commit: bool,
) -> Result<(), AffineLeafTestFailure> {
    let extent = PixelExtent::new(SIDE, SIDE)?;
    let scale = AffineTransform::scale(0.625, 0.625)?;
    let draft = build_rotating_scene(session, extent, leaf, scale, angle, shift_x, outer_clip)?;
    let plan = planner.plan(draft.finish_borrowed())?;
    pack_plan_frames(packer, &plan, frames, commit)
}

#[test]
fn rotating_retained_path_leaf_rolls_back_uncommitted_updates_and_handles_curved_clip_fallback()
-> Result<(), AffineLeafTestFailure> {
    let leaf = rotating_icon_leaf()?;
    let mut packer = SurfacePacker::new(SIDE)?;
    let mut planner = FramePlanner::default();
    let mut session = FrameSession::default();
    let key = LeafKey {
        resident_id: leaf.resident_id().clone(),
        occurrence: 0,
    };

    pack_rotating_frames(
        &mut packer,
        &mut planner,
        &mut session,
        &leaf,
        (0.4, 0.2, None),
        1,
        true,
    )?;
    let committed_before_rollback = resident_packed(&packer, &leaf)?;

    pack_rotating_frames(
        &mut packer,
        &mut planner,
        &mut session,
        &leaf,
        (2.3, 1.5, None),
        1,
        false,
    )?;
    assert!(!Arc::ptr_eq(
        &committed_before_rollback,
        &resident_packed(&packer, &leaf)?
    ));

    pack_rotating_frames(
        &mut packer,
        &mut planner,
        &mut session,
        &leaf,
        (0.4, 0.2, None),
        1,
        true,
    )?;
    assert!(Arc::ptr_eq(
        &committed_before_rollback,
        &resident_packed(&packer, &leaf)?
    ));

    let curved_clip = RoundedRect::new(
        PixelRect::from_edges(60.0, 60.0, 68.0, 68.0)?,
        CornerRadii::uniform(4.0)?,
    );
    pack_rotating_frames(
        &mut packer,
        &mut planner,
        &mut session,
        &leaf,
        (1.1, 0.0, Some(curved_clip)),
        1,
        true,
    )?;
    let clipped_resident = packer
        .space
        .leaf(&key)
        .ok_or(AffineLeafTestFailure::MissingResidentLeaf)?;
    for instance in &clipped_resident.packed.range.instances {
        assert_eq!(instance.shape[0], ShapeKind::Path.code());
    }

    pack_rotating_frames(
        &mut packer,
        &mut planner,
        &mut session,
        &leaf,
        (1.7, 0.0, None),
        1,
        true,
    )?;
    let restored_resident = packer
        .space
        .leaf(&key)
        .ok_or(AffineLeafTestFailure::MissingResidentLeaf)?;
    for instance in &restored_resident.packed.range.instances {
        assert_eq!(instance.shape[0], ShapeKind::Glyph.code());
        assert_eq!(instance.shape[3], MaskSampling::AffineBilinear.code());
    }
    pack_rotating_frames(
        &mut packer,
        &mut planner,
        &mut session,
        &leaf,
        (2.1, 0.25, None),
        1,
        true,
    )?;
    assert_eq!(packer.frame.mask_uploads.len(), 0);
    Ok(())
}
