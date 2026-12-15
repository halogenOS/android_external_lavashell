// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::blur::BlurEdgeMode;
use crate::color::WorkingColor;
use crate::geometry::{PixelExtent, PixelRect, RoundedRect};
use crate::paint::Paint;
use crate::planner::{FramePlanner, LoweringIdentity, WorkingTargetId};
use crate::scalar::PositiveScalar;
use crate::scene::{BackdropBlur, FrameSession, RetainedLeaf};

#[test]
fn apply_geometry_split_clears_lowering_only_when_leaf_range_shrinks() -> Result<(), DrawError> {
    let extent = PixelExtent::new(1440, 3120)?;
    let background = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 1440.0, 3120.0)?);
    let top_header = RoundedRect::sharp(PixelRect::from_edges(40.0, 20.0, 1400.0, 360.0)?);
    let header_badge = RoundedRect::sharp(PixelRect::from_edges(80.0, 80.0, 220.0, 220.0)?);
    let dock_base = RoundedRect::sharp(PixelRect::from_edges(40.0, 2714.0, 1400.0, 3078.0)?);
    let dock_ring = RoundedRect::sharp(PixelRect::from_edges(60.0, 2724.0, 1380.0, 3068.0)?);
    let paint = Paint::solid(WorkingColor::from_srgb_u8(40, 90, 180, 255));
    let top_blur = BackdropBlur {
        region: top_header,
        sigma: PositiveScalar::new(18.0)?,
        edge_mode: BlurEdgeMode::Clamp,
        tint: None,
    };
    let kept_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(header_badge, paint.clone());
    })?;
    let trimmed_leaf = RetainedLeaf::record(|leaf| {
        leaf.fill_rounded_rect(dock_base, paint.clone());
        leaf.fill_rounded_rect(dock_ring, paint.clone());
    })?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    draft.draw(|leaf| {
        leaf.fill_rounded_rect(background, paint.clone());
        leaf.backdrop_blur(top_blur);
        leaf.place_retained(&kept_leaf);
        leaf.place_retained(&trimmed_leaf);
    });
    let mut plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(plan.leaves.len(), 2);
    assert!(plan.leaves[0].lowering().is_some());
    assert!(plan.leaves[1].lowering().is_some());

    plan.leaves[1].ops = 2..5;
    plan.leaves[1].lowering = Some(LoweringIdentity::new());
    let kept_lowering = plan.leaves[0].lowering().cloned();

    let hoisted = HoistedBackdrop {
        target: WorkingTargetId::ROOT,
        timed: &[],
        written: dock_base.rect,
        read: dock_base.rect,
    };
    let mut scratch = SplitScratch::default();
    let outcome = try_split_geometry_pass(
        &mut plan,
        SplitPair {
            earlier_pass: 0,
            blocking_pass: 2,
        },
        &hoisted,
        &mut scratch,
    )?;
    assert!(matches!(outcome, SplitOutcome::BlockingPassKept));
    assert_eq!(scratch.taken_ops.len(), 0);
    assert_eq!(scratch.early_chunks.len(), 0);
    assert_eq!(scratch.late_chunks.len(), 0);
    let trimmed = plan
        .leaves
        .iter()
        .find(|leaf| leaf.id() == trimmed_leaf.id());
    let kept = plan.leaves.iter().find(|leaf| leaf.id() == kept_leaf.id());
    assert_eq!(trimmed.and_then(crate::PlannedLeaf::lowering), None);
    assert_eq!(
        kept.and_then(crate::PlannedLeaf::lowering),
        kept_lowering.as_ref()
    );
    Ok(())
}
