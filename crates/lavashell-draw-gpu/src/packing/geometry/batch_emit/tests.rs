// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::WorkingSpace;
use crate::frame_inputs::RootInputs;
use crate::instance_space::InstanceSpace;
use crate::packing::geometry::clustered::PassPieceCollector;
use crate::packing::test_support::{
    NoExternalImages, NoPrograms, UnlimitedAtlasHost, mask_staging,
};
use crate::packing::{FrameData, PathTileCache, PieceRouting};
use crate::steps::{DrawRun, GeometryRun, RootStart, Step};
use lavashell_draw::{
    AffineTransform, CornerRadii, DrawError, FramePlanner, FrameSession, FramesInFlight,
    GlyphAtlas, OutputHeadroom, Paint, PassKind, PixelExtent, PixelRect, RetainedLeaf, RoundedRect,
    WorkingColor,
};
use lavashell_draw_shaders::{DualSource, Partition};
use lavashell_test_draw_gpu::StandInSampling;
use std::num::TryFromIntError;

const SIDE: u32 = 160;

#[derive(Debug, thiserror::Error)]
enum BatchEmitTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Gpu(#[from] GpuDrawError),
    #[error(transparent)]
    IntegerRange(#[from] TryFromIntError),
    #[error("expected a geometry pass in the execution plan")]
    MissingGeometryPass,
    #[error("expected a shared leaf segment in the execution plan")]
    MissingSharedLeaf,
    #[error("expected a non-empty scissor pixel range")]
    EmptyScissor,
    #[error("expected a geometry step in packed frame output")]
    MissingGeometryStep,
    #[error("expected at least one draw run in the geometry step")]
    MissingDrawRun,
}

fn geometry_runs(
    steps: &[Step<StandInSampling>],
) -> Result<&[GeometryRun<StandInSampling>], BatchEmitTestFailure> {
    steps
        .iter()
        .find_map(|step| match step {
            Step::Geometry { runs, .. } => Some(runs.as_slice()),
            Step::Backdrop { .. } | Step::Composite { .. } => None,
        })
        .ok_or(BatchEmitTestFailure::MissingGeometryStep)
}

fn draw_runs(runs: &[GeometryRun<StandInSampling>]) -> Vec<&DrawRun<StandInSampling>> {
    runs.iter()
        .filter_map(|run| match run {
            GeometryRun::Draw(draw) => Some(draw),
            GeometryRun::Program { .. } => None,
        })
        .collect()
}

fn pack_shared_slice(
    plan: &ExecutionPlan,
    geometry: &GeometryPass,
    segment: SharedSliceSegment<'_>,
    place_resident_leaves: bool,
) -> Result<FrameData<StandInSampling>, BatchEmitTestFailure> {
    let written = geometry
        .scissor()
        .pixel_range(plan.extent())
        .ok_or(BatchEmitTestFailure::EmptyScissor)?;
    let host = UnlimitedAtlasHost {
        side: SIDE,
        frames: FramesInFlight::default(),
    };
    let mut atlas = GlyphAtlas::new(&host);
    atlas.start_frame(&host);
    let mut space: InstanceSpace<StandInSampling, ()> = InstanceSpace::new(());
    space.start_frame();
    let mut path_tiles = PathTileCache::default();
    let mut data = FrameData::new(mask_staging()?);
    let partition = Partition::full();
    let mut packing = Packing {
        data: &mut data,
        target: RangeId::Frame,
        atlas: &mut atlas,
        path_tiles: &mut path_tiles,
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
    if place_resident_leaves {
        packing.place_leaves(plan, &mut space)?;
    }
    let mut collector = PassPieceCollector::for_pass(&mut packing, None);
    let mut start = None;
    let mut overwrite_clear = None;
    let mut current_leaf = None;
    {
        let mut sink = collector.start_batch(BlendMode::SrcOver, None);
        let mut ctx = BatchEmitContext {
            geometry,
            plan,
            written: &written,
            start: &mut start,
            overwrite_clear: &mut overwrite_clear,
            sink: &mut sink,
        };
        packing.emit_shared_slice(segment, BlendMode::SrcOver, &mut current_leaf, &mut ctx)?;
    }
    let runs = collector.finish(&mut packing, &written)?;
    packing.data.steps.push(Step::Geometry {
        target: geometry.target().slot(),
        start,
        runs,
    });
    Ok(data)
}

fn plan_cached_leaf() -> Result<ExecutionPlan, BatchEmitTestFailure> {
    let lead_rect = RoundedRect::new(
        PixelRect::from_origin_size(2.0, 2.0, 12.0, 12.0)?,
        CornerRadii::uniform(3.0)?,
    );
    let clip_rect = RoundedRect::new(
        PixelRect::from_origin_size(0.0, 0.0, 80.0, 60.0)?,
        CornerRadii::uniform(6.0)?,
    );
    let skipped = RoundedRect::sharp(PixelRect::from_origin_size(4.0, 4.0, 10.0, 10.0)?);
    let middle = RoundedRect::new(
        PixelRect::from_origin_size(24.0, 12.0, 28.0, 20.0)?,
        CornerRadii::uniform(5.0)?,
    );
    let last = RoundedRect::sharp(PixelRect::from_origin_size(40.0, 36.0, 24.0, 14.0)?);
    let first_paint = Paint::solid(WorkingColor::from_srgb_u8(210, 80, 70, 255));
    let second_paint = Paint::solid(WorkingColor::from_srgb_u8(70, 140, 220, 255));
    let third_paint = Paint::solid(WorkingColor::from_srgb_u8(80, 190, 120, 255));

    let leaf = RetainedLeaf::record(|draft| {
        draft.clipped(clip_rect, |clipped| {
            clipped.fill_rounded_rect(skipped, first_paint.clone());
            clipped.fill_rounded_rect(middle, second_paint);
            clipped.fill_rounded_rect(last, third_paint);
        });
    })?;

    let extent = PixelExtent::new(SIDE, SIDE)?;
    let shift = AffineTransform::translation(24.0, 32.0)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut plan_frame = || -> Result<ExecutionPlan, DrawError> {
        let mut draft = session.begin(extent);
        draft.draw(|frame| {
            frame.fill_rounded_rect(lead_rect, first_paint.clone());
            frame.transformed(shift, |moved| moved.place_retained(&leaf));
        });
        planner.plan(draft.finish_borrowed())
    };
    let warm = plan_frame()?;
    assert_eq!(warm.leaves().len(), 1);
    Ok(plan_frame()?)
}

#[test]
fn shared_slice_segments_match_geometry_between_resident_leaf_and_non_resident_paths()
-> Result<(), BatchEmitTestFailure> {
    let plan = plan_cached_leaf()?;

    let geometry = plan
        .passes()
        .iter()
        .find_map(|pass| match pass {
            PassKind::Geometry(geometry) => Some(geometry),
            PassKind::BackdropBlur(_) | PassKind::CompositeTarget(_) => None,
        })
        .ok_or(BatchEmitTestFailure::MissingGeometryPass)?;
    let shared_leaf = plan
        .batches_of(geometry)
        .iter()
        .flat_map(|batch| plan.batch_segments(batch))
        .find_map(|segment| match segment {
            BatchOpSegment::SharedLeaf {
                leaf_index,
                leaf,
                shape_base,
                outline_base,
                placement,
            } => Some(SharedLeafSegment {
                leaf_index,
                leaf,
                shape_base,
                outline_base,
                placement,
            }),
            BatchOpSegment::Direct { .. } | BatchOpSegment::SharedSlice { .. } => None,
        })
        .ok_or(BatchEmitTestFailure::MissingSharedLeaf)?;

    let leaf_ops_start = plan.leaves()[shared_leaf.leaf_index].ops().start;
    assert_eq!(shared_leaf.leaf.ops().len(), 3);
    let slice_segment = SharedSliceSegment {
        op_start: leaf_ops_start + 1,
        slice_start: 1,
        leaf: shared_leaf.leaf,
        shape_base: shared_leaf.shape_base,
        outline_base: shared_leaf.outline_base,
        placement: shared_leaf.placement,
        len: 2,
    };

    let resident = pack_shared_slice(&plan, geometry, slice_segment, true)?;
    let fallback = pack_shared_slice(&plan, geometry, slice_segment, false)?;

    let resident_runs = geometry_runs(&resident.steps)?;
    let fallback_runs = geometry_runs(&fallback.steps)?;
    assert_eq!(resident_runs, fallback_runs);

    let draws = draw_runs(resident_runs);
    let total_instances: u32 = draws
        .iter()
        .map(|run| run.instances.end - run.instances.start)
        .sum();
    assert_eq!(usize::try_from(total_instances)?, resident.order.len());
    assert_eq!(resident.order.len(), fallback.order.len());
    assert!(resident.order.len() >= 2);

    let min_column = draws
        .iter()
        .map(|run| run.scissor.columns.start)
        .min()
        .ok_or(BatchEmitTestFailure::MissingDrawRun)?;
    assert_eq!(min_column, 48);

    let expected_range = RangeId::Leaf(shared_leaf.leaf_index);
    assert!(
        resident
            .order
            .iter()
            .all(|entry| entry.range == expected_range)
    );
    assert!(
        fallback
            .order
            .iter()
            .all(|entry| entry.range == RangeId::Frame)
    );
    Ok(())
}
