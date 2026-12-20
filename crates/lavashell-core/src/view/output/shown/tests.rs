// SPDX-License-Identifier: GPL-3.0-only
mod placement;

use super::super::{ComponentSlots, PaintedLeaf, ShownFrame, placed_at};
use super::*;
use crate::geometry::{Color, Point, Rect, Size};
use crate::image::{Image, ImageFit};
use crate::scene::DrawCommand;
use crate::scene::test_sink::{Received, TestSink, TestSinkError};
use crate::scene::tree::{
    ApplyError, GroupValues, ImageLeaf, LeafContent, NamespaceId, NamespaceIds, NodeKey,
    PaintVisitor, PlacedGroup, PlacedLeaf,
};
use crate::test_error::{Exactly, TestResult};
use crate::ui::NodeId;
use crate::units::{Dp, DpExt};
use std::time::Duration;

fn fill(x: f64) -> DrawCommand {
    DrawCommand::Fill {
        shape: Rect::new(Dp::new(x), Dp::ZERO, 4.dp(), 4.dp()).into(),
        brush: Color::WHITE.into(),
    }
}

fn leaf(owner: Option<NodeId>, x: f64) -> Painted {
    Painted::Leaf(PaintedLeaf::Commands {
        owner,
        commands: Arc::from([fill(x)]),
    })
}

fn picture(owner: Option<NodeId>, image: &Image, x: f64) -> Painted {
    let destination = Rect::new(Dp::new(x), Dp::ZERO, 8.dp(), 8.dp());
    let viewport = Size::new(100.dp(), 100.dp());
    let leaf = ImageLeaf::fitted(image.clone(), destination, ImageFit::Stretch, viewport);
    Painted::Leaf(PaintedLeaf::Image { owner, leaf })
}

fn component(id: u64, x: f64, items: &Arc<[Painted]>) -> Painted {
    Painted::Group {
        id: GroupId::Component(NodeId(id)),
        group: placed_at(Point::new(Dp::new(x), Dp::ZERO)),
        items: items.clone(),
    }
}

fn faded(owner: Option<NodeId>, opacity: f64, items: Vec<Painted>) -> Painted {
    Painted::Scope {
        owner,
        values: GroupValues {
            opacity,
            ..GroupValues::default()
        },
        items,
    }
}

#[derive(Debug, PartialEq)]
enum Shape {
    Group(GroupValues),
    Graft(NamespaceId),
    Leaf(Vec<DrawCommand>),
    Picture(Rect),
    Exit,
}

fn expected(items: &[Painted], shapes: &mut Vec<Shape>) {
    for item in items {
        let (values, inner): (_, &[Painted]) = match item {
            Painted::Leaf(
                PaintedLeaf::Commands { commands, .. } | PaintedLeaf::Canvas { commands, .. },
            ) => {
                shapes.push(Shape::Leaf(commands.to_vec()));
                continue;
            }
            Painted::Leaf(PaintedLeaf::Image { leaf: image, .. }) => {
                shapes.push(Shape::Picture(image.destination()));
                continue;
            }
            Painted::Leaf(PaintedLeaf::Stream { leaf: stream, .. }) => {
                shapes.push(Shape::Picture(stream.destination()));
                continue;
            }
            Painted::Leaf(PaintedLeaf::Graft(namespace)) => {
                shapes.extend([Shape::Graft(*namespace), Shape::Exit]);
                continue;
            }
            Painted::Scope { values, items, .. } => (values.clone(), items),
            Painted::Group { group, items, .. } => (group.at(Duration::ZERO), items),
            Painted::ComponentSlot(_) => continue,
        };
        shapes.push(Shape::Group(values));
        expected(inner, shapes);
        shapes.push(Shape::Exit);
    }
}

#[derive(Default)]
struct Consumer {
    shown: Shown,
    sink: TestSink,
}

impl Consumer {
    fn show(&mut self, items: &[Painted]) -> Result<Vec<Received>, FrameError<TestSinkError>> {
        self.shown.retarget(Some(self.sink.id()));
        let followed = FollowedSlots::default();
        let component_slots = ComponentSlots::default();
        let canvases = RetainedCanvases::default();
        self.shown.update(
            ShownFrame {
                items,
                followed: &followed,
                presented: &[],
                component_slots: &component_slots,
                canvases: &canvases,
                dirty_canvases: &[],
            },
            &mut self.sink,
        )?;
        let mut received = std::mem::take(&mut self.sink.received);
        assert_eq!(received.pop(), Some(Received::End));
        let mut shown = Shapes(Vec::new());
        self.sink
            .tree
            .snapshot()
            .at(Duration::ZERO)
            .paint_order()
            .walk(&mut shown);
        let mut shapes = Vec::new();
        expected(items, &mut shapes);
        assert_eq!(shown.0, shapes);
        Ok(received)
    }
}

struct Shapes(Vec<Shape>);

impl PaintVisitor<'_> for Shapes {
    type Saved = ();

    fn group(&mut self, group: PlacedGroup) {
        self.0.push(Shape::Group(group.values));
    }

    fn graft(&mut self, _: NodeKey, namespace: NamespaceId) {
        self.0.push(Shape::Graft(namespace));
    }

    fn leaf(&mut self, leaf: PlacedLeaf<'_>) {
        self.0.push(match leaf.content {
            LeafContent::Packet(packet) => Shape::Leaf(packet.commands().to_vec()),
            LeafContent::Image(image) => Shape::Picture(image.destination()),
            LeafContent::Stream(stream) => Shape::Picture(stream.destination()),
        });
    }

    fn exit(&mut self, (): ()) {
        self.0.push(Shape::Exit);
    }
}

#[test]
fn the_first_update_inserts_every_item_and_the_same_items_change_nothing() -> TestResult {
    let card: Arc<[Painted]> =
        Arc::from([leaf(None, 1.0), faded(None, 0.5, vec![leaf(None, 2.0)])]);
    let mut consumer = Consumer::default();
    let first = consumer.show(&[leaf(None, 0.0), component(7, 10.0, &card)])?;
    assert!(first.iter().all(|kind| *kind == Received::Insert));
    assert_eq!(first.len(), 5);
    assert_eq!(
        consumer.show(&[leaf(None, 0.0), component(7, 10.0, &card)])?,
        []
    );
    Ok(())
}

#[test]
fn a_component_moved_with_the_same_items_changes_only_its_transform() -> TestResult {
    let card: Arc<[Painted]> = Arc::from([leaf(None, 1.0)]);
    let mut consumer = Consumer::default();
    assert!(
        consumer
            .show(&[component(7, 10.0, &card)])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    assert_eq!(
        consumer.show(&[component(7, 30.0, &card)])?,
        [Received::SetSlot]
    );
    Ok(())
}

#[test]
fn a_repainted_leaf_reuses_the_packet_while_the_commands_stay_equal() -> TestResult {
    let mut consumer = Consumer::default();
    let card: Arc<[Painted]> = Arc::from([leaf(None, 1.0), leaf(None, 2.0)]);
    assert!(
        consumer
            .show(&[component(7, 0.0, &card)])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    let repainted: Arc<[Painted]> = Arc::from([leaf(None, 1.0), leaf(None, 3.0)]);
    assert_eq!(
        consumer.show(&[component(7, 0.0, &repainted)])?,
        [Received::SetContent]
    );
    Ok(())
}

#[test]
fn reordered_and_removed_items_move_and_remove_their_nodes() -> TestResult {
    let content = |x| Arc::from([leaf(None, x)]);
    let (a, b, c) = (content(1.0), content(2.0), content(3.0));
    let mut consumer = Consumer::default();
    assert!(
        consumer
            .show(&[
                component(1, 0.0, &a),
                component(2, 0.0, &b),
                component(3, 0.0, &c),
            ])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    assert_eq!(
        consumer.show(&[component(3, 0.0, &c), component(1, 0.0, &a)])?,
        [Received::Move, Received::Remove]
    );
    Ok(())
}

#[test]
fn a_leaf_moves_into_a_scope_opened_around_it() -> TestResult {
    let mut consumer = Consumer::default();
    let plain: Arc<[Painted]> = Arc::from([leaf(None, 1.0)]);
    assert!(
        consumer
            .show(&[component(7, 0.0, &plain)])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    let inside: Arc<[Painted]> = Arc::from([faded(None, 0.5, vec![leaf(None, 1.0)])]);
    assert_eq!(
        consumer.show(&[component(7, 0.0, &inside)])?,
        [Received::Insert, Received::Move]
    );
    Ok(())
}

#[test]
fn grafts_that_swap_places_move_their_leaves_instead_of_grafting_again() -> TestResult {
    let mut consumer = Consumer::default();
    let tree = &mut consumer.sink.tree;
    let mut ids = NamespaceIds::default();
    let (first, second) = (ids.next_id()?, ids.next_id()?);
    tree.create_namespace(first)?;
    tree.create_namespace(second)?;
    let graft = |namespace| Painted::Leaf(PaintedLeaf::Graft(namespace));
    assert!(
        consumer
            .show(&[graft(first), faded(None, 0.5, vec![graft(second)])])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    let [first_node, scope_node] = consumer
        .sink
        .tree
        .children(SceneTree::ROOT, None)?
        .to_vec()
        .exactly("root graft and scope")?;
    let [second_node] = consumer
        .sink
        .tree
        .children(SceneTree::ROOT, Some(scope_node))?
        .to_vec()
        .exactly("graft inside scope")?;
    assert_eq!(
        consumer.show(&[graft(second), faded(None, 0.5, vec![graft(first)])])?,
        [Received::Move; 2]
    );
    assert_eq!(
        consumer.sink.tree.children(SceneTree::ROOT, None)?,
        [second_node, scope_node]
    );
    assert_eq!(
        consumer
            .sink
            .tree
            .children(SceneTree::ROOT, Some(scope_node))?,
        [first_node]
    );
    Ok(())
}

#[test]
fn a_new_tree_is_shown_the_whole_scene_with_new_ids_and_generations() -> TestResult {
    let card: Arc<[Painted]> = Arc::from([leaf(None, 1.0)]);
    let items = [leaf(None, 0.0), component(7, 0.0, &card)];
    let leaves = |tree: &SceneTree| {
        (tree.snapshot().at(Duration::ZERO).paint_order().leaves())
            .map(|leaf| (leaf.key.node, leaf.content.generation().clone()))
            .collect::<Vec<_>>()
    };
    let mut consumer = Consumer::default();
    assert!(
        consumer
            .show(&items)?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    let old = leaves(&consumer.sink.tree);
    consumer.sink = TestSink::default();
    assert!(
        consumer
            .show(&items)?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    let new = leaves(&consumer.sink.tree);
    assert_eq!(new.len(), old.len());
    assert!(new.iter().all(|(id, generation)| {
        (old.iter()).all(|(old_id, old_generation)| id > old_id && generation != old_generation)
    }));
    Ok(())
}

#[test]
fn a_failed_change_forgets_the_scene_and_the_next_update_inserts_all_of_it() -> TestResult {
    let card: Arc<[Painted]> = Arc::from([leaf(None, 1.0)]);
    let items = [component(7, 0.0, &card)];
    let mut consumer = Consumer::default();
    let planted = Change::Insert {
        id: SceneNodeId(1),
        parent: None,
        index: 0,
        node: Node::Group(Group::default()),
    };
    consumer.shown.tree.apply_change(SceneTree::ROOT, planted)?;
    let followed = FollowedSlots::default();
    let component_slots = ComponentSlots::default();
    let canvases = RetainedCanvases::default();
    let failed = consumer.shown.update(
        ShownFrame {
            items: &items,
            followed: &followed,
            presented: &[],
            component_slots: &component_slots,
            canvases: &canvases,
            dirty_canvases: &[],
        },
        &mut consumer.sink,
    );
    assert_eq!(
        failed.err(),
        Some(FrameError::Mirror(ApplyError::DuplicateNode(SceneNodeId(
            1
        ))))
    );
    assert!(consumer.shown.items.is_empty() && consumer.shown.ids.is_empty());
    consumer.sink.restart()?;
    consumer.sink.received.clear();
    assert!(
        consumer
            .show(&items)?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    Ok(())
}

#[test]
fn items_painted_again_with_the_same_commands_change_nothing() -> TestResult {
    let card: Arc<[Painted]> = Arc::from([leaf(None, 1.0)]);
    let repainted: Arc<[Painted]> = Arc::from([leaf(None, 1.0)]);
    let mut consumer = Consumer::default();
    assert!(
        consumer
            .show(&[leaf(None, 0.0), component(7, 0.0, &card)])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    assert_eq!(
        consumer.show(&[leaf(None, 0.0), component(7, 0.0, &repainted)])?,
        []
    );
    Ok(())
}

#[test]
fn an_image_shows_as_its_own_leaf_and_changes_only_when_its_picture_changes() -> TestResult {
    let image = Image::encoded(Vec::new(), 8, 8);
    let mut consumer = Consumer::default();
    let first = consumer.show(&[
        leaf(None, 0.0),
        picture(None, &image, 10.0),
        leaf(None, 1.0),
    ])?;
    assert_eq!(
        first,
        [Received::Insert, Received::Insert, Received::Insert]
    );
    assert_eq!(
        consumer.show(&[
            leaf(None, 0.0),
            picture(None, &image, 10.0),
            leaf(None, 1.0)
        ])?,
        []
    );
    assert_eq!(
        consumer.show(&[
            leaf(None, 0.0),
            picture(None, &image, 20.0),
            leaf(None, 1.0)
        ])?,
        [Received::SetContent]
    );
    let other = Image::encoded(Vec::new(), 8, 8);
    assert_eq!(
        consumer.show(&[
            leaf(None, 0.0),
            picture(None, &other, 20.0),
            leaf(None, 1.0)
        ])?,
        [Received::SetContent]
    );
    Ok(())
}

fn leaf_identities(tree: &SceneTree) -> Vec<(SceneNodeId, crate::scene::tree::ContentGeneration)> {
    (tree.snapshot().at(Duration::ZERO).paint_order().leaves())
        .map(|leaf| (leaf.key.node, leaf.content.generation().clone()))
        .collect()
}

#[test]
fn culling_reordering_and_unowned_shifts_follow_owner_identity() -> TestResult {
    let image = Image::encoded(Vec::new(), 8, 8);
    let mut consumer = Consumer::default();
    let (first_owner, image_owner, third_owner, scope_owner, nested_owner) = (
        Some(NodeId(10)),
        Some(NodeId(20)),
        Some(NodeId(30)),
        Some(NodeId(40)),
        Some(NodeId(50)),
    );
    let first = consumer.show(&[
        leaf(first_owner, 0.0),
        picture(image_owner, &image, 10.0),
        leaf(third_owner, 20.0),
        faded(scope_owner, 0.5, vec![leaf(nested_owner, 30.0)]),
    ])?;
    assert!(first.iter().all(|kind| *kind == Received::Insert));
    let before = leaf_identities(&consumer.sink.tree);
    assert_eq!(before.len(), 4);

    let culled = consumer.show(&[
        picture(image_owner, &image, 10.0),
        leaf(third_owner, 20.0),
        faded(scope_owner, 0.5, vec![leaf(nested_owner, 30.0)]),
    ])?;
    assert!(!culled.contains(&Received::SetContent));
    assert!(!culled.contains(&Received::Insert));
    assert!(!culled.contains(&Received::SetSlot));
    assert_eq!(leaf_identities(&consumer.sink.tree), before[1..]);

    let reordered = consumer.show(&[
        faded(scope_owner, 0.5, vec![leaf(nested_owner, 30.0)]),
        leaf(third_owner, 20.0),
        picture(image_owner, &image, 10.0),
    ])?;
    assert!(!reordered.is_empty() && reordered.iter().all(|kind| *kind == Received::Move));
    assert_eq!(
        leaf_identities(&consumer.sink.tree),
        [before[3].clone(), before[2].clone(), before[1].clone()]
    );

    let mut unowned = Consumer::default();
    assert!(
        unowned
            .show(&[leaf(None, 0.0), leaf(None, 10.0)])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    let unowned_before = leaf_identities(&unowned.sink.tree);
    let shifted = unowned.show(&[leaf(None, 10.0)])?;
    assert_eq!(shifted, [Received::SetContent, Received::Remove]);
    let unowned_after = leaf_identities(&unowned.sink.tree);
    assert_eq!(unowned_after[0].0, unowned_before[0].0);
    assert_ne!(unowned_after[0].1, unowned_before[0].1);
    Ok(())
}
