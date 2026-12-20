// SPDX-License-Identifier: GPL-3.0-only
use super::{
    Content, EdgeStretch, Namespace, NamespaceId, Node, NodeKey, SceneNodeId, SceneTree,
    SharedScope, Slot, StoredKind, StoredNode, TranslationAlignment,
};
use crate::retained::UnbalancedRestore;
use crate::scene::Affine;
use crate::shape::RoundedRect;
use std::sync::Arc;

#[derive(Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Change {
    Insert {
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        index: u32,
        node: Node,
    },
    Remove {
        id: SceneNodeId,
    },
    Move {
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        index: u32,
    },
    SetContent {
        id: SceneNodeId,
        content: Content,
    },
    SetSlot {
        id: SceneNodeId,
        slot: SlotChange,
    },
}

#[derive(Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SlotChange {
    Transform(Slot<Affine>),
    Opacity(Slot<f64>),
    Clip(Option<Slot<RoundedRect>>),
    Scope(Option<SharedScope>),
    TranslationAlignment(TranslationAlignment),
    Stretch(Option<Slot<EdgeStretch>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ApplyError {
    #[error("the tree has no namespace {0}")]
    UnknownNamespace(NamespaceId),
    #[error("the namespace has no node {0}")]
    UnknownNode(SceneNodeId),
    #[error("the namespace already has a node {0}")]
    DuplicateNode(SceneNodeId),
    #[error("node {0} is not a group")]
    NotAGroup(SceneNodeId),
    #[error("node {0} is not a leaf")]
    NotALeaf(SceneNodeId),
    #[error("index {index} lies past the {children} children of the parent")]
    IndexPastEnd { index: u32, children: usize },
    #[error("node {0} would move inside itself")]
    Cycle(SceneNodeId),
    #[error("namespace {0} would paint inside itself")]
    GraftCycle(NamespaceId),
    #[error("namespace {0} is grafted at another leaf")]
    AlreadyGrafted(NamespaceId),
    #[error("the tree already has a namespace {0}")]
    DuplicateNamespace(NamespaceId),
    #[error("the root namespace belongs to the tree itself")]
    RootNamespace,
    #[error("the commands of a leaf do not make a packet")]
    Packet(#[from] UnbalancedRestore),
}

impl Change {
    #[must_use]
    pub fn grafted_namespace(&self) -> Option<NamespaceId> {
        match self {
            Self::Insert {
                node: Node::Leaf(Content::Graft(grafted)),
                ..
            }
            | Self::SetContent {
                content: Content::Graft(grafted),
                ..
            } => Some(*grafted),
            Self::Insert { .. }
            | Self::Remove { .. }
            | Self::Move { .. }
            | Self::SetContent { .. }
            | Self::SetSlot { .. } => None,
        }
    }
}

impl SceneTree {
    pub fn apply_change(
        &mut self,
        namespace: NamespaceId,
        change: Change,
    ) -> Result<(), ApplyError> {
        match change {
            Change::Insert {
                id,
                parent,
                index,
                node,
            } => self.insert(namespace, id, parent, index, node),
            Change::Remove { id } => self.remove(namespace, id),
            Change::Move { id, parent, index } => self.relocate(namespace, id, parent, index),
            Change::SetContent { id, content } => self.set_content(namespace, id, content),
            Change::SetSlot { id, slot } => self.set_slot(namespace, id, slot),
        }
    }

    fn insert(
        &mut self,
        namespace: NamespaceId,
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        index: u32,
        node: Node,
    ) -> Result<(), ApplyError> {
        let key = NodeKey::new(namespace, id);
        let target = self.namespace(namespace)?;
        if target.node(id).is_some() {
            return Err(ApplyError::DuplicateNode(id));
        }
        let index = check_index(index, target.children(parent)?.len())?;
        if let Node::Leaf(Content::Graft(grafted)) = &node {
            self.check_graft(key, *grafted)?;
            self.namespace_mut(*grafted)?.grafted_at = Some(key);
        }
        let kind = match node {
            Node::Group(group) => {
                if group.moves() {
                    self.mark_moving(key);
                }
                StoredKind::Group {
                    group,
                    children: Arc::default(),
                }
            }
            Node::Leaf(content) => StoredKind::Leaf(content),
        };
        self.attach(key, parent, index, kind)
    }

    pub(super) fn attach(
        &mut self,
        key: NodeKey,
        parent: Option<SceneNodeId>,
        index: usize,
        kind: StoredKind,
    ) -> Result<(), ApplyError> {
        let placed = self.place();
        let target = self.namespace_mut(key.namespace)?;
        target.children_mut(parent)?.insert(index, key.node);
        target.insert_node(
            key.node,
            StoredNode {
                parent,
                placed,
                kind,
            },
        );
        Ok(())
    }

    pub(super) fn remove(
        &mut self,
        namespace: NamespaceId,
        id: SceneNodeId,
    ) -> Result<(), ApplyError> {
        let target = self.namespace_mut(namespace)?;
        let parent = target.entry(id)?.parent;
        target.children_mut(parent)?.retain(|child| *child != id);
        let mut below = vec![id];
        while let Some(id) = below.pop() {
            let key = NodeKey::new(namespace, id);
            self.unmark_moving(key);
            let entry = self.namespace_mut(namespace)?.remove_node(id);
            match entry.as_deref().map(|entry| &entry.kind) {
                Some(StoredKind::Group { children, .. }) => below.extend(children.iter()),
                Some(StoredKind::Leaf(Content::Graft(target))) => self.ungraft(key, *target),
                _ => {}
            }
        }
        Ok(())
    }

    fn relocate(
        &mut self,
        namespace: NamespaceId,
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        index: u32,
    ) -> Result<(), ApplyError> {
        let source = self.namespace(namespace)?;
        let old = source.entry(id)?.parent;
        let mut above = parent;
        while let Some(ancestor) = above {
            if ancestor == id {
                return Err(ApplyError::Cycle(id));
            }
            above = source.entry(ancestor)?.parent;
        }
        let children = source.children(parent)?.len() - usize::from(old == parent);
        let index = check_index(index, children)?;
        let placed = self.place();
        let target = self.namespace_mut(namespace)?;
        target.children_mut(old)?.retain(|child| *child != id);
        target.children_mut(parent)?.insert(index, id);
        if let Some(entry) = target.node_mut(id) {
            entry.parent = parent;
            entry.placed = placed;
        }
        Ok(())
    }

    fn set_content(
        &mut self,
        namespace: NamespaceId,
        id: SceneNodeId,
        content: Content,
    ) -> Result<(), ApplyError> {
        let key = NodeKey::new(namespace, id);
        let StoredKind::Leaf(old) = &self.namespace(namespace)?.entry(id)?.kind else {
            return Err(ApplyError::NotALeaf(id));
        };
        let shown = match old {
            Content::Graft(shown) => Some(*shown),
            Content::Packet(_) | Content::Image(_) | Content::Stream(_) => None,
        };
        if let Content::Graft(target) = content {
            self.check_graft(key, target)?;
        }
        if let Some(shown) = shown {
            self.ungraft(key, shown);
        }
        if let Content::Graft(target) = content {
            self.namespace_mut(target)?.grafted_at = Some(key);
        }
        if let Some(entry) = self.namespace_mut(namespace)?.node_mut(id) {
            entry.kind = StoredKind::Leaf(content);
        }
        Ok(())
    }

    fn set_slot(
        &mut self,
        namespace: NamespaceId,
        id: SceneNodeId,
        slot: SlotChange,
    ) -> Result<(), ApplyError> {
        let entry = self.namespace_mut(namespace)?.node_mut(id);
        let StoredKind::Group { group, .. } = &mut entry.ok_or(ApplyError::UnknownNode(id))?.kind
        else {
            return Err(ApplyError::NotAGroup(id));
        };
        match slot {
            SlotChange::Transform(transform) => group.transform = transform,
            SlotChange::Opacity(opacity) => group.opacity = opacity,
            SlotChange::Clip(clip) => group.clip = clip,
            SlotChange::Scope(scope) => group.scope = scope,
            SlotChange::TranslationAlignment(alignment) => group.translation_alignment = alignment,
            SlotChange::Stretch(stretch) => group.stretch = stretch.map(Box::new),
        }
        let key = NodeKey::new(namespace, id);
        if group.moves() {
            self.mark_moving(key);
        } else {
            self.unmark_moving(key);
        }
        Ok(())
    }

    fn mark_moving(&mut self, key: NodeKey) {
        let _newly_inserted_in_moving = Arc::make_mut(&mut self.moving).insert(key);
    }

    fn unmark_moving(&mut self, key: NodeKey) {
        let _was_present_in_moving = Arc::make_mut(&mut self.moving).remove(&key);
    }

    fn place(&mut self) -> u64 {
        self.placements += 1;
        self.placements
    }

    fn check_graft(&self, leaf: NodeKey, target: NamespaceId) -> Result<(), ApplyError> {
        if (self.namespace(target)?.grafted_at).is_some_and(|at| at != leaf) {
            return Err(ApplyError::AlreadyGrafted(target));
        }
        if target == Self::ROOT {
            return Err(ApplyError::GraftCycle(target));
        }
        let mut current = Some(leaf.namespace);
        while let Some(namespace) = current {
            if namespace == target {
                return Err(ApplyError::GraftCycle(target));
            }
            current = self.namespace(namespace)?.grafted_at.map(|at| at.namespace);
        }
        Ok(())
    }

    fn ungraft(&mut self, leaf: NodeKey, target: NamespaceId) {
        let grafted = self.namespaces.0.get_mut(&target);
        if let Some(grafted) = grafted.filter(|grafted| grafted.grafted_at == Some(leaf)) {
            grafted.grafted_at = None;
        }
    }

    pub(super) fn namespace(&self, id: NamespaceId) -> Result<&Namespace, ApplyError> {
        (self.namespaces.0.get(&id)).ok_or(ApplyError::UnknownNamespace(id))
    }

    fn namespace_mut(&mut self, id: NamespaceId) -> Result<&mut Namespace, ApplyError> {
        (self.namespaces.0.get_mut(&id)).ok_or(ApplyError::UnknownNamespace(id))
    }
}

fn check_index(index: u32, children: usize) -> Result<usize, ApplyError> {
    (usize::try_from(index).ok())
        .filter(|position| *position <= children)
        .ok_or(ApplyError::IndexPastEnd { index, children })
}

impl Namespace {
    fn entry(&self, id: SceneNodeId) -> Result<&StoredNode, ApplyError> {
        self.node(id).ok_or(ApplyError::UnknownNode(id))
    }

    pub(super) fn children(
        &self,
        parent: Option<SceneNodeId>,
    ) -> Result<&[SceneNodeId], ApplyError> {
        let Some(parent) = parent else {
            return Ok(self.top.as_slice());
        };
        match &self.entry(parent)?.kind {
            StoredKind::Group { children, .. } => Ok(children.as_slice()),
            StoredKind::Leaf(_) => Err(ApplyError::NotAGroup(parent)),
        }
    }

    fn children_mut(
        &mut self,
        parent: Option<SceneNodeId>,
    ) -> Result<&mut Vec<SceneNodeId>, ApplyError> {
        let Some(parent) = parent else {
            return Ok(Arc::make_mut(&mut self.top));
        };
        let entry = self
            .node_mut(parent)
            .ok_or(ApplyError::UnknownNode(parent))?;
        match &mut entry.kind {
            StoredKind::Group { children, .. } => Ok(Arc::make_mut(children)),
            StoredKind::Leaf(_) => Err(ApplyError::NotAGroup(parent)),
        }
    }
}
