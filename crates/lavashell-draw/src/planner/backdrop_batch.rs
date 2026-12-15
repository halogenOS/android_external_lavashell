// SPDX-License-Identifier: GPL-3.0-only
mod split;

use super::{
    ExecutionPlan, GeometryPass, OpenedGroup, PassKind, TargetStart, WorkingTargetId,
    reads_through_fades,
};
use crate::DrawError;
use crate::geometry::{PixelExtent, PixelRect};
use crate::placement::Placement;
use crate::primitive::{PrimitiveOp, PrimitivePaint};
use crate::timing::TimingLabel;
use split::{SplitOutcome, SplitScratch, SplitTarget, find_split_target, try_split_geometry_pass};

#[derive(Debug, Default)]
pub(super) struct BackdropScratch {
    timed: Vec<TimingLabel>,
    enclosing: Vec<OpenedGroup>,
    split: SplitScratch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PassRelation {
    Independent,
    Dependent,
}

#[derive(Clone, Copy, Debug)]
struct OpFootprint {
    write: Option<PixelRect>,
    read: Option<PixelRect>,
}

struct MovingFootprint<'timing> {
    target: WorkingTargetId,
    timed: &'timing [TimingLabel],
    footprint: OpFootprint,
}

struct HoistedBackdrop<'timing> {
    target: WorkingTargetId,
    timed: &'timing [TimingLabel],
    read: PixelRect,
    written: PixelRect,
}

impl<'timing> HoistedBackdrop<'timing> {
    const fn moving(&self) -> MovingFootprint<'timing> {
        MovingFootprint {
            target: self.target,
            timed: self.timed,
            footprint: OpFootprint {
                write: Some(self.written),
                read: Some(self.read),
            },
        }
    }
}

fn op_write_bounds(
    op: &PrimitiveOp,
    placement: Placement,
    scissor: PixelRect,
) -> Option<PixelRect> {
    op.visible_bounds_with_placement(placement)
        .and_then(|bounds| bounds.intersect(scissor))
        .map(PixelRect::covered_pixels)
}

fn op_destination_read_bounds(
    op: &PrimitiveOp,
    placement: Placement,
    scissor: PixelRect,
    extent: PixelExtent,
) -> Result<Option<PixelRect>, DrawError> {
    let PrimitivePaint::Program(call) = op.paint() else {
        return Ok(None);
    };
    let Some(reach) = call.read().destination_reach(extent)? else {
        return Ok(None);
    };
    let Some(written) = op
        .visible_bounds_with_placement(placement)
        .and_then(|bounds| bounds.intersect(scissor))
    else {
        return Ok(None);
    };
    Ok(Some(
        written
            .covered_pixels()
            .grown_within(reach, extent)?
            .covered_pixels(),
    ))
}

fn op_footprint(
    op: &PrimitiveOp,
    placement: Placement,
    scissor: PixelRect,
    extent: PixelExtent,
) -> Result<OpFootprint, DrawError> {
    Ok(OpFootprint {
        write: op_write_bounds(op, placement, scissor),
        read: op_destination_read_bounds(op, placement, scissor, extent)?,
    })
}

fn rects_overlap(first: Option<PixelRect>, second: Option<PixelRect>) -> bool {
    first
        .zip(second)
        .is_some_and(|(left, right)| left.overlaps(right))
}

fn ops_conflict(first: OpFootprint, second: OpFootprint) -> bool {
    rects_overlap(first.write, second.write)
        || rects_overlap(first.write, second.read)
        || rects_overlap(first.read, second.write)
}

fn visit_op_range(
    plan: &ExecutionPlan,
    ops: std::ops::Range<usize>,
    only_destination_readers: bool,
    mut check: impl FnMut(&PrimitiveOp, Placement) -> Result<PassRelation, DrawError>,
) -> Result<PassRelation, DrawError> {
    for segment in plan.op_segments(ops) {
        if only_destination_readers
            && segment
                .shared_leaf()
                .is_some_and(|leaf| !leaf.reads_destination())
        {
            continue;
        }
        for op in segment.ops() {
            if check(op, segment.op_placement(op))? == PassRelation::Dependent {
                return Ok(PassRelation::Dependent);
            }
        }
    }
    Ok(PassRelation::Independent)
}

fn geometry_pass_relation(
    plan: &ExecutionPlan,
    geometry: &GeometryPass,
    moving: &MovingFootprint<'_>,
) -> Result<PassRelation, DrawError> {
    let extent = plan.extent;
    if geometry.target == moving.target {
        if geometry.start.is_some() {
            return Ok(PassRelation::Dependent);
        }
        for batch in &plan.batches[geometry.batches.clone()] {
            let batch_box = Some(batch.bounds.covered_pixels());
            if !batch.reads_destination
                && !rects_overlap(batch_box, moving.footprint.write)
                && !rects_overlap(batch_box, moving.footprint.read)
            {
                continue;
            }
            let relation = visit_op_range(plan, batch.ops.clone(), false, |op, placement| {
                Ok(
                    if ops_conflict(
                        op_footprint(op, placement, geometry.scissor, extent)?,
                        moving.footprint,
                    ) {
                        PassRelation::Dependent
                    } else {
                        PassRelation::Independent
                    },
                )
            })?;
            if relation == PassRelation::Dependent {
                return Ok(PassRelation::Dependent);
            }
        }
        return Ok(PassRelation::Independent);
    }
    if geometry.start == Some(TargetStart::CopyOf(moving.target))
        && moving
            .footprint
            .write
            .is_some_and(|written| written.overlaps(geometry.scissor.covered_pixels()))
    {
        return Ok(PassRelation::Dependent);
    }
    if geometry.reads_destination && reads_through_fades(&geometry.enclosing, moving.target) {
        for batch in &plan.batches[geometry.batches.clone()] {
            if !batch.reads_destination {
                continue;
            }
            let relation = visit_op_range(plan, batch.ops.clone(), true, |op, placement| {
                let read = op_destination_read_bounds(op, placement, geometry.scissor, extent)?;
                Ok(if rects_overlap(moving.footprint.write, read) {
                    PassRelation::Dependent
                } else {
                    PassRelation::Independent
                })
            })?;
            if relation == PassRelation::Dependent {
                return Ok(PassRelation::Dependent);
            }
        }
    }
    Ok(PassRelation::Independent)
}

fn footprint_relation_to_pass(
    plan: &ExecutionPlan,
    pass: &PassKind,
    moving: &MovingFootprint<'_>,
) -> Result<PassRelation, DrawError> {
    if pass.timing_labels() != moving.timed {
        return Ok(PassRelation::Dependent);
    }
    let extent = plan.extent;
    match pass {
        PassKind::Geometry(geometry) => geometry_pass_relation(plan, geometry, moving),
        PassKind::BackdropBlur(other) => {
            let other_read = other.read_area(extent)?.covered_pixels();
            if other.target == moving.target {
                let other_footprint = OpFootprint {
                    write: Some(other.written.covered_pixels()),
                    read: Some(other_read),
                };
                return Ok(if ops_conflict(other_footprint, moving.footprint) {
                    PassRelation::Dependent
                } else {
                    PassRelation::Independent
                });
            }
            if reads_through_fades(&other.enclosing, moving.target)
                && moving
                    .footprint
                    .write
                    .is_some_and(|written| written.overlaps(other_read))
            {
                return Ok(PassRelation::Dependent);
            }
            Ok(PassRelation::Independent)
        }
        PassKind::CompositeTarget(composite) => {
            if composite.source == moving.target {
                return Ok(PassRelation::Dependent);
            }
            if composite.destination == moving.target {
                let bounds = composite.bounds.covered_pixels();
                let composite_footprint = OpFootprint {
                    write: Some(bounds),
                    read: None,
                };
                return Ok(if ops_conflict(composite_footprint, moving.footprint) {
                    PassRelation::Dependent
                } else {
                    PassRelation::Independent
                });
            }
            Ok(PassRelation::Independent)
        }
    }
}

fn pass_relation(
    plan: &ExecutionPlan,
    pass: &PassKind,
    hoisted: &HoistedBackdrop<'_>,
) -> Result<PassRelation, DrawError> {
    footprint_relation_to_pass(plan, pass, &hoisted.moving())
}

fn compatible_geometry_header(left: &GeometryPass, right: &GeometryPass) -> bool {
    left.target == right.target
        && left.enclosing == right.enclosing
        && left.timed == right.timed
        && left.scissor == right.scissor
}

fn can_merge_geometry(left: &GeometryPass, right: &GeometryPass) -> bool {
    compatible_geometry_header(left, right)
        && right.start.is_none()
        && left.batches.end == right.batches.start
}

fn coalesce_geometry_passes(passes: &mut Vec<PassKind>, first_pass: usize) {
    if passes.len() <= first_pass + 1 {
        return;
    }
    let mut write = first_pass + 1;
    for read in first_pass + 1..passes.len() {
        let merged = if let [left_slice @ .., right] = &mut passes[..=read]
            && let (Some(PassKind::Geometry(left)), PassKind::Geometry(right)) =
                (left_slice.get_mut(write - 1), right)
            && can_merge_geometry(left, right)
        {
            left.batches.end = right.batches.end;
            left.reads_destination |= right.reads_destination;
            true
        } else {
            false
        };
        if !merged {
            if write != read {
                passes.swap(write, read);
            }
            write += 1;
        }
    }
    passes.truncate(write);
}

pub(super) fn hoist_disjoint_backdrops(
    plan: &mut ExecutionPlan,
    first_pass: usize,
    target: WorkingTargetId,
    scratch: &mut BackdropScratch,
) -> Result<(), DrawError> {
    let extent = plan.extent;
    let mut index = first_pass;
    while index < plan.passes.len() {
        let (read, written) = match &plan.passes[index] {
            PassKind::BackdropBlur(backdrop) if backdrop.target == target => {
                scratch.timed.clear();
                scratch.timed.extend_from_slice(&backdrop.timed);
                scratch.enclosing.clear();
                scratch.enclosing.extend_from_slice(&backdrop.enclosing);
                (
                    backdrop.read_area(extent)?.covered_pixels(),
                    backdrop.written.covered_pixels(),
                )
            }
            _ => {
                index += 1;
                continue;
            }
        };
        let hoisted = HoistedBackdrop {
            target,
            timed: &scratch.timed,
            read,
            written,
        };
        let mut insert_at = None;
        let mut blocked_at = None;
        for earlier in (first_pass..index).rev() {
            let matches_anchor = matches!(
                &plan.passes[earlier],
                PassKind::BackdropBlur(anchor)
                    if anchor.target == target
                        && anchor.timed == scratch.timed
                        && anchor.enclosing == scratch.enclosing
            );
            if matches_anchor {
                insert_at = Some(earlier + 1);
            }
            if pass_relation(plan, &plan.passes[earlier], &hoisted)? == PassRelation::Dependent {
                blocked_at = Some(earlier);
                break;
            }
        }
        if insert_at.is_none()
            && let Some(blocking_pass) = blocked_at
            && let Some(SplitTarget { pair, insert_slot }) = find_split_target(
                plan,
                first_pass,
                blocking_pass,
                &hoisted,
                &scratch.enclosing,
            )?
        {
            match try_split_geometry_pass(plan, pair, &hoisted, &mut scratch.split)? {
                SplitOutcome::NotSplit => {}
                SplitOutcome::BlockingPassKept => {
                    insert_at = Some(insert_slot);
                }
                SplitOutcome::BlockingPassRemoved => {
                    index -= 1;
                    insert_at = Some(insert_slot);
                }
            }
        }
        if let Some(slot) = insert_at
            && slot < index
        {
            plan.passes[slot..=index].rotate_right(1);
        }
        index += 1;
    }
    coalesce_geometry_passes(&mut plan.passes, first_pass);
    Ok(())
}
