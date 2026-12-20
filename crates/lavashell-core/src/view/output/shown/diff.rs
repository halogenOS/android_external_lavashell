// SPDX-License-Identifier: GPL-3.0-only
use super::super::{GroupId, PaintedLeaf};
use crate::retained::UnbalancedRestore;
use crate::scene::Affine;
use crate::scene::tree::{
    Content, EdgeStretch, Group, NamespaceId, NodeKey, Packet, SceneNodeId, SceneTree, SharedScope,
    Slot, SlotChange, TranslationAlignment,
};
use crate::shape::RoundedRect;
use crate::ui::NodeId;
use crate::view::retained::RetainedCanvases;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum NodeIdentity {
    Group(GroupId),
    Graft(NamespaceId),
    Canvas {
        enclosing: Option<GroupId>,
        node: NodeId,
    },
    Leaf {
        enclosing: Option<GroupId>,
        owner: Option<NodeId>,
        index: usize,
    },
    Scope {
        enclosing: Option<GroupId>,
        owner: Option<NodeId>,
        index: usize,
    },
}

#[derive(Default)]
pub(super) struct Counters {
    enclosing: Option<GroupId>,
    leaves: HashMap<Option<NodeId>, usize>,
    scopes: HashMap<Option<NodeId>, usize>,
}

impl Counters {
    pub fn within(enclosing: GroupId) -> Self {
        Self {
            enclosing: Some(enclosing),
            ..Self::default()
        }
    }

    pub fn leaf_identity(&mut self, painted: &PaintedLeaf) -> NodeIdentity {
        match painted {
            PaintedLeaf::Graft(namespace) => NodeIdentity::Graft(*namespace),
            PaintedLeaf::Canvas { node, .. } => NodeIdentity::Canvas {
                enclosing: self.enclosing,
                node: *node,
            },
            PaintedLeaf::Commands { owner, .. }
            | PaintedLeaf::Image { owner, .. }
            | PaintedLeaf::Stream { owner, .. } => NodeIdentity::Leaf {
                enclosing: self.enclosing,
                owner: *owner,
                index: next_ordinal(&mut self.leaves, *owner),
            },
        }
    }

    pub fn scope_identity(&mut self, owner: Option<NodeId>) -> NodeIdentity {
        NodeIdentity::Scope {
            enclosing: self.enclosing,
            owner,
            index: next_ordinal(&mut self.scopes, owner),
        }
    }
}

fn next_ordinal(counts: &mut HashMap<Option<NodeId>, usize>, owner: Option<NodeId>) -> usize {
    let counter = counts.entry(owner).or_insert(0);
    let index = *counter;
    *counter += 1;
    index
}

pub(super) fn replacement(
    painted: &PaintedLeaf,
    shown: Option<&Content>,
    canvases: &RetainedCanvases,
) -> Result<Option<Content>, UnbalancedRestore> {
    let unchanged = match (painted, shown) {
        (PaintedLeaf::Commands { commands, .. }, Some(Content::Packet(shown))) => {
            Arc::ptr_eq(shown.commands(), commands) || shown.commands()[..] == commands[..]
        }
        (PaintedLeaf::Canvas { node, commands }, Some(Content::Packet(shown))) => {
            let current = canvases.commands(*node).unwrap_or(commands);
            Arc::ptr_eq(shown.commands(), current) || shown.commands()[..] == current[..]
        }
        (PaintedLeaf::Image { leaf: image, .. }, Some(Content::Image(shown))) => {
            shown.shows_same(image)
        }
        (PaintedLeaf::Stream { leaf: stream, .. }, Some(Content::Stream(shown))) => {
            shown.shows_same(stream)
        }
        (PaintedLeaf::Graft(namespace), Some(Content::Graft(shown))) => namespace == shown,
        _ => false,
    };
    if unchanged {
        return Ok(None);
    }
    let content = match painted {
        PaintedLeaf::Commands { commands, .. } => Content::Packet(Packet::new(commands.clone())?),
        PaintedLeaf::Canvas { node, commands } => {
            let current = canvases.commands(*node).unwrap_or(commands);
            Content::Packet(Packet::new(current.clone())?)
        }
        PaintedLeaf::Image { leaf: image, .. } => Content::Image(image.clone()),
        PaintedLeaf::Stream { leaf: stream, .. } => Content::Stream(stream.clone()),
        PaintedLeaf::Graft(namespace) => Content::Graft(*namespace),
    };
    Ok(Some(content))
}

pub(super) fn diff_group_slots(
    shown: &Group,
    transform: &Slot<Affine>,
    opacity: &Slot<f64>,
    clip: Option<&Slot<RoundedRect>>,
    scope: Option<&SharedScope>,
    translation_alignment: TranslationAlignment,
    stretch: Option<&Slot<EdgeStretch>>,
) -> Vec<SlotChange> {
    let mut slots = Vec::new();
    if shown.transform != *transform {
        slots.push(SlotChange::Transform(transform.clone()));
    }
    if shown.opacity != *opacity {
        slots.push(SlotChange::Opacity(opacity.clone()));
    }
    if shown.clip.as_ref() != clip {
        slots.push(SlotChange::Clip(clip.cloned()));
    }
    if shown.scope.as_ref() != scope {
        slots.push(SlotChange::Scope(scope.cloned()));
    }
    if shown.translation_alignment != translation_alignment {
        slots.push(SlotChange::TranslationAlignment(translation_alignment));
    }
    if shown.stretch.as_deref() != stretch {
        slots.push(SlotChange::Stretch(stretch.cloned()));
    }
    slots
}

pub(super) fn mirrored_key(id: SceneNodeId) -> NodeKey {
    NodeKey::new(SceneTree::ROOT, id)
}
