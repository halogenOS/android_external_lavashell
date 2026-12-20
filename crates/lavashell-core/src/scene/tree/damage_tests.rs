// SPDX-License-Identifier: GPL-3.0-only
use super::test_changes::show_all;
use super::test_changes::{fill, fill_content, insert, white_fill};
use super::*;
use crate::animation::{Animatable, MotionSpec, Playing, Program, Timing, Tween, Vector};
use crate::effects::{Backdrop, SourceFilter, SourceFilterId};
use crate::geometry::{Point, Size, Viewport};
use crate::image::{Image, ImageFit};
use crate::retained::Extent;
use crate::scene::Affine;
use crate::shape::{Corners, Radius};
use crate::test_error::{Required, TestError, TestResult};
use crate::units::{Density, Dp, DpExt, NonNegativeDp, NumberError};
use std::time::Duration;

const VIEWPORT: Viewport = Viewport::new(Size::new(Dp::new(200.0), Dp::new(100.0)), Density::ONE);

fn moved_by(transform: Affine) -> Node {
    Node::Group(Group {
        transform: Slot::Value(transform),
        ..Group::default()
    })
}

struct Shown {
    tree: SceneTree,
    presented: DamageTracker,
}

impl Shown {
    fn apply(&mut self, changes: impl IntoIterator<Item = Change>) -> Result<(), ApplyError> {
        show_all(&mut self.tree, changes)
    }

    fn damage(&mut self, now: Duration) -> Option<Rect> {
        self.presented
            .damage(self.tree.snapshot().at(now), VIEWPORT)
    }
}

fn presented(changes: impl IntoIterator<Item = Change>) -> Result<Shown, ApplyError> {
    let mut shown = Shown {
        tree: SceneTree::default(),
        presented: DamageTracker::default(),
    };
    shown.apply(changes)?;
    assert_eq!(
        shown.damage(Duration::ZERO),
        Some(Rect::from_size(VIEWPORT.size))
    );
    assert_eq!(shown.damage(Duration::ZERO), None);
    Ok(shown)
}

#[test]
fn a_moved_group_damages_its_old_and_new_mapped_bounds_and_a_removed_one_its_last() -> TestResult {
    let at = |x: Dp| Affine::translate(Point::new(x, 0.dp()));
    let mut tree = presented([
        insert(1, None, 0, moved_by(at(10.dp()))),
        insert(
            2,
            Some(1),
            0,
            fill(Rect::new(0.dp(), 0.dp(), 20.dp(), 20.dp()))?,
        ),
    ])?;
    let moved = Change::SetSlot {
        id: SceneNodeId(1),
        slot: SlotChange::Transform(Slot::Value(at(50.dp()))),
    };
    tree.apply([moved])?;
    let both = Rect::new(9.dp(), 0.dp(), 62.dp(), 21.dp());
    assert_eq!(tree.damage(Duration::ZERO), Some(both));
    assert_eq!(tree.damage(Duration::ZERO), None);
    tree.apply([Change::Remove { id: SceneNodeId(1) }])?;
    let last = Rect::new(49.dp(), 0.dp(), 22.dp(), 21.dp());
    assert_eq!(tree.damage(Duration::ZERO), Some(last));
    Ok(())
}

#[test]
fn changing_a_group_stretch_slot_damages_its_bounds() -> TestResult {
    let bounds = Rect::new(10.dp(), 10.dp(), 80.dp(), 60.dp());
    let mut tree = presented([
        insert(1, None, 0, Node::Group(Group::default())),
        insert(
            2,
            Some(1),
            0,
            fill(Rect::new(10.dp(), 10.dp(), 20.dp(), 20.dp()))?,
        ),
    ])?;
    let stretch = EdgeStretch::along(bounds, crate::geometry::Axis::Vertical, damp_stretch(0.6));
    tree.apply([Change::SetSlot {
        id: SceneNodeId(1),
        slot: SlotChange::Stretch(Some(Slot::Value(stretch))),
    }])?;
    let expected = Rect::new(9.dp(), 9.dp(), 82.dp(), 62.dp());
    assert_eq!(tree.damage(Duration::ZERO), Some(expected));
    assert_eq!(tree.damage(Duration::ZERO), None);
    tree.apply([Change::SetSlot {
        id: SceneNodeId(1),
        slot: SlotChange::Stretch(None),
    }])?;
    assert_eq!(tree.damage(Duration::ZERO), Some(expected));
    Ok(())
}

#[test]
fn changing_a_child_inside_a_steady_stretched_group_damages_its_stretched_screen_rect() -> TestResult
{
    let bounds = Rect::new(0.dp(), 0.dp(), 80.dp(), 80.dp());
    let stretch = EdgeStretch::along(bounds, crate::geometry::Axis::Vertical, damp_stretch(1.0));
    let badge = Rect::new(20.dp(), 34.dp(), 20.dp(), 12.dp());
    let mut tree = presented([
        insert(
            1,
            None,
            0,
            Node::Group(Group {
                transform: Slot::Value(Affine::translate(Point::new(20.dp(), 10.dp()))),
                stretch: Some(Box::new(Slot::Value(stretch))),
                ..Group::default()
            }),
        ),
        insert(2, Some(1), 0, fill(badge)?),
    ])?;
    tree.apply([Change::SetContent {
        id: SceneNodeId(2),
        content: fill_content(badge)?,
    }])?;
    let damage = tree.damage(Duration::ZERO).required("damage")?;
    let screen_stretch = EdgeStretch {
        bounds: Rect::new(20.dp(), 10.dp(), 80.dp(), 80.dp()),
        ..stretch
    };
    let stretched =
        screen_stretch.map_content_rect_to_screen(Rect::new(40.dp(), 44.dp(), 20.dp(), 12.dp()));
    assert!(damage.y <= stretched.y);
    assert!(damage.y + damage.height >= stretched.y + stretched.height);
    assert!(damage.height < 30.dp());
    Ok(())
}

#[test]
fn changing_a_child_inside_a_rotated_stretched_group_damages_along_its_local_axis() -> TestResult {
    let bounds = Rect::new(0.dp(), 0.dp(), 80.dp(), 80.dp());
    let stretch = EdgeStretch::along(bounds, crate::geometry::Axis::Vertical, damp_stretch(1.0));
    let badge = Rect::new(20.dp(), 34.dp(), 20.dp(), 12.dp());
    let rotated = Affine {
        xx: 0.0,
        xy: -1.0,
        yx: 1.0,
        yy: 0.0,
        translation: Point::new(100.dp(), 10.dp()),
    };
    let mut tree = presented([
        insert(
            1,
            None,
            0,
            Node::Group(Group {
                transform: Slot::Value(rotated),
                stretch: Some(Box::new(Slot::Value(stretch))),
                ..Group::default()
            }),
        ),
        insert(2, Some(1), 0, fill(badge)?),
    ])?;
    tree.apply([Change::SetContent {
        id: SceneNodeId(2),
        content: fill_content(badge)?,
    }])?;
    let damage = tree.damage(Duration::ZERO).required("damage")?;
    let expected = rotated.map_rect(stretch.map_content_rect_to_screen(badge));
    assert!(damage.x <= expected.x);
    assert!(damage.x + damage.width >= expected.x + expected.width);
    assert!(damage.y <= expected.y);
    assert!(damage.y + damage.height >= expected.y + expected.height);
    assert!(damage.x < 53.dp());
    assert_eq!(damage.y, 29.dp());
    assert_eq!(damage.height, 22.dp());
    Ok(())
}

#[test]
fn changing_a_child_inside_a_mirrored_stretched_group_damages_toward_its_mirrored_edge()
-> TestResult {
    let bounds = Rect::new(0.dp(), 0.dp(), 80.dp(), 80.dp());
    let stretch = EdgeStretch::along(bounds, crate::geometry::Axis::Horizontal, damp_stretch(1.0));
    let badge = Rect::new(34.dp(), 20.dp(), 12.dp(), 20.dp());
    let mirrored = Affine {
        xx: -1.0,
        xy: 0.0,
        yx: 0.0,
        yy: 1.0,
        translation: Point::new(120.dp(), 10.dp()),
    };
    let mut tree = presented([
        insert(
            1,
            None,
            0,
            Node::Group(Group {
                transform: Slot::Value(mirrored),
                stretch: Some(Box::new(Slot::Value(stretch))),
                ..Group::default()
            }),
        ),
        insert(2, Some(1), 0, fill(badge)?),
    ])?;
    tree.apply([Change::SetContent {
        id: SceneNodeId(2),
        content: fill_content(badge)?,
    }])?;
    let damage = tree.damage(Duration::ZERO).required("damage")?;
    let expected = mirrored.map_rect(stretch.map_content_rect_to_screen(badge));
    assert!(damage.x <= expected.x);
    assert!(damage.x + damage.width >= expected.x + expected.width);
    assert!(damage.x < 73.dp());
    assert!(damage.width < 30.dp());
    Ok(())
}

#[test]
fn a_rotated_packet_damages_its_mapped_footprint_only() -> TestResult {
    let turned = Affine {
        xx: 0.0,
        xy: -1.0,
        yx: 1.0,
        yy: 0.0,
        translation: Point::new(100.dp(), 10.dp()),
    };
    let rect = Rect::new(0.dp(), 0.dp(), 40.dp(), 20.dp());
    let mut tree = presented([
        insert(1, None, 0, moved_by(turned)),
        insert(2, Some(1), 0, fill(rect)?),
    ])?;
    let repainted = Change::SetContent {
        id: SceneNodeId(2),
        content: fill_content(rect)?,
    };
    tree.apply([repainted])?;
    let mapped = Rect::new(79.dp(), 9.dp(), 22.dp(), 42.dp());
    assert_eq!(tree.damage(Duration::ZERO), Some(mapped));
    Ok(())
}

#[test]
fn a_slot_motion_damages_its_subtree_while_it_moves() -> TestResult {
    let fading = Node::Group(Group {
        opacity: Slot::Motion(Box::new(Playing::new(
            1.0,
            Program::target(
                Vector::try_new([0.0])?,
                Vector::try_new([1.0])?,
                Vector::try_new([0.0])?,
                MotionSpec::Tween(Tween::new(Duration::from_millis(100))),
                f64::visible_step(VIEWPORT.pixel()),
            )?,
            Timing::from_start(Duration::ZERO),
        )?)),
        ..Group::default()
    });
    let rect = Rect::new(0.dp(), 0.dp(), 20.dp(), 20.dp());
    let mut tree = presented([
        insert(1, None, 0, fading),
        insert(2, Some(1), 0, fill(rect)?),
    ])?;
    let leaf = Rect::new(0.dp(), 0.dp(), 21.dp(), 21.dp());
    assert_eq!(tree.damage(Duration::from_millis(50)), Some(leaf));
    assert_eq!(tree.damage(Duration::from_millis(100)), Some(leaf));
    assert_eq!(tree.damage(Duration::from_millis(150)), None);
    Ok(())
}

#[test]
fn a_tree_presented_from_nothing_damages_the_whole_viewport_once() -> TestResult {
    let rect = Rect::new(0.dp(), 0.dp(), 20.dp(), 20.dp());
    let mut tree = presented([insert(1, None, 0, fill(rect)?)])?;
    tree.presented = DamageTracker::default();
    assert_eq!(
        tree.damage(Duration::ZERO),
        Some(Rect::from_size(VIEWPORT.size))
    );
    assert_eq!(tree.damage(Duration::ZERO), None);
    Ok(())
}

#[test]
fn reordering_siblings_damages_only_the_moved_node() -> TestResult {
    let mut tree = presented([
        insert(
            1,
            None,
            0,
            fill(Rect::new(0.dp(), 0.dp(), 20.dp(), 20.dp()))?,
        ),
        insert(
            2,
            None,
            1,
            fill(Rect::new(100.dp(), 10.dp(), 20.dp(), 20.dp()))?,
        ),
    ])?;
    let reordered = Change::Move {
        id: SceneNodeId(2),
        parent: None,
        index: 0,
    };
    tree.apply([reordered])?;
    let moved = Rect::new(99.dp(), 9.dp(), 22.dp(), 22.dp());
    assert_eq!(tree.damage(Duration::ZERO), Some(moved));
    Ok(())
}

#[test]
fn removing_a_graft_damages_what_the_grafted_namespace_showed() -> TestResult {
    let mut tree = presented([])?;
    let grafted = NamespaceIds::default().next_id()?;
    tree.tree.create_namespace(grafted)?;
    let rect = Rect::new(0.dp(), 0.dp(), 20.dp(), 20.dp());
    let guest = insert(1, None, 0, fill(rect)?);
    tree.tree.apply_change(grafted, guest)?;
    tree.apply([insert(1, None, 0, Node::Leaf(Content::Graft(grafted)))])?;
    let shown = Rect::new(0.dp(), 0.dp(), 21.dp(), 21.dp());
    assert_eq!(tree.damage(Duration::ZERO), Some(shown));
    tree.apply([Change::Remove { id: SceneNodeId(1) }])?;
    assert_eq!(tree.damage(Duration::ZERO), Some(shown));
    Ok(())
}

#[test]
fn a_leaf_that_shows_an_earlier_packet_again_damages_what_it_paints() -> TestResult {
    let rect = Rect::new(10.dp(), 10.dp(), 20.dp(), 20.dp());
    let shown = Rect::new(9.dp(), 9.dp(), 22.dp(), 22.dp());
    let (first, second) = (fill_content(rect)?, fill_content(rect)?);
    let mut tree = presented([insert(1, None, 0, Node::Leaf(first.clone()))])?;
    for content in [second, first] {
        tree.apply([Change::SetContent {
            id: SceneNodeId(1),
            content,
        }])?;
        assert_eq!(tree.damage(Duration::ZERO), Some(shown));
    }
    Ok(())
}

#[test]
fn a_group_or_a_graft_in_place_of_a_leaf_damages_what_the_leaf_showed() -> TestResult {
    let rect = Rect::new(10.dp(), 10.dp(), 20.dp(), 20.dp());
    let shown = Rect::new(9.dp(), 9.dp(), 22.dp(), 22.dp());
    let mut tree = presented([insert(1, None, 0, fill(rect)?)])?;
    tree.apply([
        Change::Remove { id: SceneNodeId(1) },
        insert(1, None, 0, moved_by(Affine::IDENTITY)),
    ])?;
    assert_eq!(tree.damage(Duration::ZERO), Some(shown));
    let mut tree = presented([insert(1, None, 0, fill(rect)?)])?;
    let empty = NamespaceIds::default().next_id()?;
    tree.tree.create_namespace(empty)?;
    tree.apply([Change::SetContent {
        id: SceneNodeId(1),
        content: Content::Graft(empty),
    }])?;
    assert_eq!(tree.damage(Duration::ZERO), Some(shown));
    Ok(())
}

#[test]
fn a_change_under_a_backdrop_damages_only_what_the_changed_node_showed_and_shows() -> TestResult {
    let glass = Rect::new(30.dp(), 0.dp(), 30.dp(), 30.dp());
    let blur = DrawCommand::Backdrop {
        shape: glass.into(),
        effect: Backdrop::blur(2.dp())?,
    };
    let reader = Node::Leaf(Content::Packet(Packet::new(Arc::from([blur]))?));
    let below = Rect::new(0.dp(), 40.dp(), 24.dp(), 20.dp());
    let mut tree = presented([insert(1, None, 0, fill(below)?), insert(2, None, 1, reader)])?;
    let repainted = Change::SetContent {
        id: SceneNodeId(1),
        content: fill_content(Rect::new(0.dp(), 0.dp(), 24.dp(), 20.dp()))?,
    };
    tree.apply([repainted])?;
    assert_eq!(
        tree.damage(Duration::ZERO),
        Some(Rect::new(0.dp(), 0.dp(), 25.dp(), 61.dp()))
    );
    Ok(())
}

#[test]
fn a_change_drawn_over_a_backdrop_across_the_viewport_damages_only_its_own_pixels() -> TestResult {
    let viewport = Rect::from_size(VIEWPORT.size);
    let wallpaper = white_fill(viewport);
    let blur = DrawCommand::Backdrop {
        shape: viewport.into(),
        effect: Backdrop::blur(2.dp())?,
    };
    let reader = Node::Leaf(Content::Packet(Packet::new(Arc::from([wallpaper, blur]))?));
    let before = Rect::new(0.dp(), 70.dp(), 24.dp(), 20.dp());
    let mut tree = presented([
        insert(1, None, 0, reader),
        insert(2, None, 1, fill(before)?),
    ])?;
    let after = Rect::new(0.dp(), 80.dp(), 24.dp(), 20.dp());
    let moved = Change::SetContent {
        id: SceneNodeId(2),
        content: fill_content(after)?,
    };
    tree.apply([moved])?;
    assert_eq!(
        tree.damage(Duration::ZERO),
        Some(Rect::new(0.dp(), 69.dp(), 25.dp(), 31.dp()))
    );
    Ok(())
}

fn image_leaf(destination: Rect) -> Content {
    let image = Image::encoded(Vec::new(), 8, 8);
    Content::Image(ImageLeaf::fitted(
        image,
        destination,
        ImageFit::cover(),
        VIEWPORT.size,
    ))
}

#[test]
fn a_replaced_image_leaf_damages_its_old_and_new_destinations() -> TestResult {
    let first = Rect::new(10.dp(), 10.dp(), 20.dp(), 20.dp());
    let mut tree = presented([insert(1, None, 0, Node::Leaf(image_leaf(first)))])?;
    let second = Rect::new(60.dp(), 10.dp(), 20.dp(), 20.dp());
    tree.apply([Change::SetContent {
        id: SceneNodeId(1),
        content: image_leaf(second),
    }])?;
    let both = Rect::new(9.dp(), 9.dp(), 72.dp(), 22.dp());
    assert_eq!(tree.damage(Duration::ZERO), Some(both));
    assert_eq!(tree.damage(Duration::ZERO), None);
    Ok(())
}

#[test]
fn a_scope_spreads_the_damage_of_a_blurred_leaf_and_clips_that_of_a_clipped_one() -> TestResult {
    let blur = NonNegativeDp::try_new(2.dp())?;
    let scoped = |scope: GroupScope| {
        Node::Group(Group {
            scope: Some(scope.into()),
            ..Group::default()
        })
    };
    let bounds = Rect::new(0.dp(), 0.dp(), 200.dp(), 100.dp());
    let effect = GroupScope::Effect {
        bounds,
        blur,
        filter: None,
    };
    let rect = Rect::new(40.dp(), 40.dp(), 20.dp(), 20.dp());
    let mut tree = presented([
        insert(1, None, 0, scoped(effect.clone())),
        insert(2, Some(1), 0, Node::Leaf(image_leaf(rect))),
    ])?;
    tree.apply([Change::SetContent {
        id: SceneNodeId(2),
        content: image_leaf(rect),
    }])?;
    let spread = effect.spread();
    assert!(spread > Dp::ZERO);
    let reached = rect.outset(1.dp()).outset(spread);
    let damage = tree
        .damage(Duration::ZERO)
        .required("damage of the blurred leaf")?;
    assert!(Extent::from(reached).inside(damage));
    let clipped = GroupScope::Clip {
        rect: Rect::new(0.dp(), 0.dp(), 50.dp(), 100.dp()),
        corners: Corners::all(Radius::new(4.dp(), 8.dp())),
    };
    tree.apply([Change::SetSlot {
        id: SceneNodeId(1),
        slot: SlotChange::Scope(Some(clipped.into())),
    }])?;
    assert_eq!(tree.damage(Duration::ZERO), Some(damage));
    tree.apply([Change::SetContent {
        id: SceneNodeId(2),
        content: image_leaf(rect),
    }])?;
    assert_eq!(
        tree.damage(Duration::ZERO),
        Some(Rect::new(39.dp(), 39.dp(), 11.dp(), 22.dp()))
    );
    Ok(())
}

#[test]
fn a_leaf_outside_a_clip_damages_where_its_blur_reaches_into_the_clip() -> TestResult {
    let clip = Rect::new(0.dp(), 0.dp(), 50.dp(), 100.dp());
    let effect = GroupScope::Effect {
        bounds: Rect::new(0.dp(), 0.dp(), 200.dp(), 100.dp()),
        blur: NonNegativeDp::try_new(2.dp())?,
        filter: None,
    };
    let spread = effect.spread();
    let scoped = |scope: GroupScope| {
        Node::Group(Group {
            scope: Some(scope.into()),
            ..Group::default()
        })
    };
    let rect = Rect::new(50.dp() + spread / 2.0, 40.dp(), 10.dp(), 10.dp());
    let mut tree = presented([
        insert(
            1,
            None,
            0,
            scoped(GroupScope::Clip {
                rect: clip,
                corners: Corners::all(Radius::new(4.dp(), 8.dp())),
            }),
        ),
        insert(2, Some(1), 0, scoped(effect)),
        insert(3, Some(2), 0, Node::Leaf(image_leaf(rect))),
    ])?;
    tree.apply([Change::SetContent {
        id: SceneNodeId(3),
        content: image_leaf(rect),
    }])?;
    let damage = tree
        .damage(Duration::ZERO)
        .required("damage of the blur reaching into the clip")?;
    let reached = (rect.outset(1.dp()).outset(spread))
        .intersection(clip)
        .required("blur reaching into the clip")?;
    assert!(Extent::from(reached).inside(damage));
    assert!(Extent::from(damage).inside(clip));
    Ok(())
}

fn filtered(parameter: f64) -> Result<GroupScope, NumberError> {
    Ok(GroupScope::Effect {
        bounds: Rect::new(20.dp(), 20.dp(), 100.dp(), 50.dp()),
        blur: NonNegativeDp::ZERO,
        filter: Some(SourceFilter {
            id: SourceFilterId(1),
            parameters: vec![parameter],
            outset: NonNegativeDp::try_new(4.dp())?,
        }),
    })
}

fn filtered_group(parameter: f64) -> Result<Node, NumberError> {
    Ok(Node::Group(Group {
        scope: Some(filtered(parameter)?.into()),
        ..Group::default()
    }))
}

fn filtered_over_a_smaller_leaf() -> Result<Shown, TestError> {
    let leaf = Rect::new(40.dp(), 40.dp(), 10.dp(), 10.dp());
    Ok(presented([
        insert(1, None, 0, filtered_group(0.25)?),
        insert(2, Some(1), 0, fill(leaf)?),
    ])?)
}

const FILTERED_AREA_WITH_OUTSET_AND_PIXEL: Rect =
    Rect::new(Dp::new(15.0), Dp::new(15.0), Dp::new(110.0), Dp::new(60.0));

#[test]
fn a_changed_source_filter_damages_its_whole_effect_area_beyond_the_child_leaves() -> TestResult {
    let mut tree = filtered_over_a_smaller_leaf()?;
    tree.apply([Change::SetSlot {
        id: SceneNodeId(1),
        slot: SlotChange::Scope(Some(filtered(0.75)?.into())),
    }])?;
    assert_eq!(
        tree.damage(Duration::ZERO),
        Some(FILTERED_AREA_WITH_OUTSET_AND_PIXEL)
    );
    assert_eq!(tree.damage(Duration::ZERO), None);
    Ok(())
}

#[test]
fn a_removed_source_filter_damages_the_effect_area_it_painted() -> TestResult {
    let mut tree = filtered_over_a_smaller_leaf()?;
    tree.apply([Change::SetSlot {
        id: SceneNodeId(1),
        slot: SlotChange::Scope(None),
    }])?;
    assert_eq!(
        tree.damage(Duration::ZERO),
        Some(FILTERED_AREA_WITH_OUTSET_AND_PIXEL)
    );
    Ok(())
}

#[test]
fn carried_unpresented_damage_unions_into_the_next_frame_without_full_repaint() -> TestResult {
    let first = Rect::new(10.dp(), 10.dp(), 20.dp(), 20.dp());
    let second = Rect::new(60.dp(), 30.dp(), 20.dp(), 20.dp());
    let mut tree = presented([
        insert(1, None, 0, fill(first)?),
        insert(2, None, 1, fill(second)?),
    ])?;
    tree.apply([Change::SetContent {
        id: SceneNodeId(1),
        content: fill_content(first)?,
    }])?;
    let skipped = tree
        .damage(Duration::ZERO)
        .required("skipped frame damage")?;
    assert_eq!(skipped, Rect::new(9.dp(), 9.dp(), 22.dp(), 22.dp()));
    tree.presented.carry(skipped);
    assert_eq!(tree.damage(Duration::ZERO), Some(skipped));
    tree.presented.carry(skipped);
    tree.apply([Change::SetContent {
        id: SceneNodeId(2),
        content: fill_content(second)?,
    }])?;
    let expected = skipped.union(Rect::new(59.dp(), 29.dp(), 22.dp(), 22.dp()));
    assert_eq!(tree.damage(Duration::ZERO), Some(expected));
    assert_ne!(expected, Rect::from_size(VIEWPORT.size));
    assert_eq!(tree.damage(Duration::ZERO), None);
    Ok(())
}
