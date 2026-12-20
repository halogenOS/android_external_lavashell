// SPDX-License-Identifier: GPL-3.0-only
mod canvas;
#[cfg(test)]
mod canvas_tests;
mod shown;

pub(super) use canvas::{Canvas, Scope};
pub(super) use shown::Shown;

use super::retained::RetainedCanvases;
use super::scroll_followers::FollowedSlots;
use crate::geometry::Point;
use crate::scene::tree::{Group, GroupValues, ImageLeaf, NamespaceId, Slot, StreamLeaf};
use crate::scene::{Affine, DrawCommand};
use crate::ui::NodeId;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) enum Painted {
    Leaf(PaintedLeaf),
    Scope {
        owner: Option<NodeId>,
        values: GroupValues,
        items: Vec<Painted>,
    },
    Group {
        id: GroupId,
        group: Group,
        items: Arc<[Painted]>,
    },
    ComponentSlot(NodeId),
}

pub(super) struct PlacedComponent {
    pub group: Group,
    pub items: Arc<[Painted]>,
}

#[derive(Default)]
pub(super) struct ComponentSlots {
    placed: HashMap<NodeId, PlacedComponent>,
    order: Vec<NodeId>,
}

impl ComponentSlots {
    pub fn clear(&mut self) {
        self.placed.clear();
        self.order.clear();
    }

    pub fn insert(&mut self, id: NodeId, placed: PlacedComponent) {
        if self.placed.insert(id, placed).is_none() {
            self.order.push(id);
        }
    }

    pub fn get(&self, id: NodeId) -> Option<&PlacedComponent> {
        self.placed.get(&id)
    }

    pub fn order(&self) -> &[NodeId] {
        &self.order
    }
}

pub(super) enum PaintedLeaf {
    Commands {
        owner: Option<NodeId>,
        commands: Arc<[DrawCommand]>,
    },
    Canvas {
        node: NodeId,
        commands: Arc<[DrawCommand]>,
    },
    Image {
        owner: Option<NodeId>,
        leaf: ImageLeaf,
    },
    Stream {
        owner: Option<NodeId>,
        leaf: StreamLeaf,
    },
    Graft(NamespaceId),
}

#[derive(Clone, Copy)]
pub(in crate::view) struct ShownFrame<'a> {
    pub items: &'a [Painted],
    pub followed: &'a FollowedSlots,
    pub presented: &'a [(GroupId, GroupSlots)],
    pub component_slots: &'a ComponentSlots,
    pub canvases: &'a RetainedCanvases,
    pub dirty_canvases: &'a [NodeId],
}

#[derive(Clone, PartialEq)]
pub(super) struct GroupSlots {
    pub transform: Slot<Affine>,
    pub opacity: Slot<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum GroupId {
    Component(NodeId),
    Presence(NodeId),
    Animated { node: NodeId, step: usize },
    Stretch(NodeId),
    Content(NodeId),
    Above(NodeId),
    Flight(NodeId),
}

pub(super) fn placed_at(position: Point) -> Group {
    GroupValues {
        transform: Affine::translate(position),
        ..GroupValues::default()
    }
    .into()
}
