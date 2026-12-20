// SPDX-License-Identifier: GPL-3.0-only

mod change;
mod commands;
mod damage;
#[cfg(test)]
mod damage_tests;
mod effect;
#[cfg(test)]
mod effect_tests;
#[cfg(all(test, feature = "serde"))]
mod encoding_tests;
mod namespaces;
#[cfg(test)]
mod namespaces_tests;
mod order;
mod picture;
#[cfg(test)]
mod picture_tests;
mod presence;
mod rebuild;
#[cfg(test)]
mod rebuild_tests;
mod scope;
mod slot;
#[cfg(test)]
mod slot_tests;
mod snapshot;
mod stretch;
#[cfg(test)]
pub(super) mod test_changes;
#[cfg(test)]
mod tests;
mod trie;
#[cfg(test)]
mod trie_tests;
mod visibility;

pub use change::{ApplyError, Change, SlotChange};
pub use damage::DamageTracker;
pub use effect::{ChangeEffect, ChangeField, ChangeKey};
pub use namespaces::NamespaceIds;
pub use order::{LeafContent, PaintOrder, PaintVisitor, PlacedGroup, PlacedLeaf, Presented};
pub use picture::{FittedImage, ImageLeaf, StreamLeaf};
pub(crate) use presence::PresenceVectors;
pub(crate) use presence::Stretch;
pub use presence::{Presence, PresenceMap, PresenceParts, ScaleOrigin};
pub use rebuild::RebuildError;
pub use scope::{GroupScope, SharedScope};
pub use slot::{
    Clamp, Group, GroupValues, Slot, SlotMotion, SlotValue, TransformMotion, TranslationAlignment,
};
pub use snapshot::SceneSnapshot;
pub(crate) use stretch::VALUE_THRESHOLD;
pub use stretch::{
    EdgeStretch, EdgeStretchMotion, INTERPOLATION_STRENGTH, NON_ZERO_EPSILON, StretchCurve,
    StretchSpring, damp_stretch,
};
pub use visibility::VisibleArea;

use crate::geometry::Rect;
use crate::retained::{Footprint, UnbalancedRestore};
use crate::scene::{Affine, DrawCommand, SaveStackChange};
use lavashell_ids::UniqueId;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;
use trie::Trie;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NamespaceId(u64);

impl std::fmt::Display for NamespaceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SceneNodeId(pub u64);

impl std::fmt::Display for SceneNodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TreeId(UniqueId);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ContentGeneration(UniqueId);

impl ContentGeneration {
    fn new() -> Self {
        Self(UniqueId::new())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeKey {
    pub namespace: NamespaceId,
    pub node: SceneNodeId,
}

impl NodeKey {
    #[must_use]
    pub const fn new(namespace: NamespaceId, node: SceneNodeId) -> Self {
        Self { namespace, node }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct OuterRigidScope {
    transform: Affine,
    inner: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct InnerCommands {
    commands: Arc<[DrawCommand]>,
    inner: Range<usize>,
}

impl InnerCommands {
    #[must_use]
    pub fn commands(&self) -> &[DrawCommand] {
        &self.commands[self.inner.clone()]
    }
}

impl PartialEq for InnerCommands {
    fn eq(&self, other: &Self) -> bool {
        self.commands() == other.commands()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct OuterRigidTransform<'a> {
    transform: Affine,
    commands: &'a Arc<[DrawCommand]>,
    start: usize,
    end: usize,
}

impl<'a> OuterRigidTransform<'a> {
    #[must_use]
    pub fn transform(self) -> Affine {
        self.transform
    }

    #[must_use]
    pub fn commands(self) -> &'a [DrawCommand] {
        &self.commands[self.start..self.end]
    }

    #[must_use]
    pub fn owned_commands(self) -> InnerCommands {
        InnerCommands {
            commands: Arc::clone(self.commands),
            inner: self.start..self.end,
        }
    }
}

impl PartialEq for OuterRigidTransform<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.transform == other.transform && self.commands() == other.commands()
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(try_from = "PacketCommands")
)]
pub struct Packet {
    #[cfg_attr(feature = "serde", serde(skip))]
    generation: ContentGeneration,
    #[cfg_attr(
        feature = "serde",
        serde(serialize_with = "crate::encoding::shared_slice::serialize")
    )]
    commands: Arc<[DrawCommand]>,
    #[cfg_attr(feature = "serde", serde(skip))]
    footprint: Arc<Footprint>,
    #[cfg_attr(feature = "serde", serde(skip))]
    outer_rigid_transform: Option<OuterRigidScope>,
}

#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
#[serde(rename = "Packet")]
struct PacketCommands {
    #[serde(deserialize_with = "crate::encoding::shared_slice::deserialize")]
    commands: Arc<[DrawCommand]>,
}

#[cfg(feature = "serde")]
impl TryFrom<PacketCommands> for Packet {
    type Error = UnbalancedRestore;

    fn try_from(packet: PacketCommands) -> Result<Self, UnbalancedRestore> {
        Self::new(packet.commands)
    }
}

impl Packet {
    pub fn new(commands: Arc<[DrawCommand]>) -> Result<Self, UnbalancedRestore> {
        let footprint = Arc::new(Footprint::analyze(&commands)?);
        let outer_rigid_transform = split_outer_rigid_transform(&commands);
        Ok(Self {
            generation: ContentGeneration::new(),
            footprint,
            outer_rigid_transform,
            commands,
        })
    }

    #[must_use]
    pub const fn generation(&self) -> &ContentGeneration {
        &self.generation
    }

    #[must_use]
    pub fn commands(&self) -> &Arc<[DrawCommand]> {
        &self.commands
    }

    #[must_use]
    pub fn footprint(&self) -> &Footprint {
        &self.footprint
    }

    #[must_use]
    pub fn outer_rigid_transform(&self) -> Option<OuterRigidTransform<'_>> {
        let scope = self.outer_rigid_transform.as_ref()?;
        Some(OuterRigidTransform {
            transform: scope.transform,
            commands: &self.commands,
            start: scope.inner.start,
            end: scope.inner.end,
        })
    }
}

fn split_outer_rigid_transform(commands: &[DrawCommand]) -> Option<OuterRigidScope> {
    let len = commands.len();
    let mut max_depth = 0_usize;
    let mut outer = Affine::IDENTITY;
    while max_depth < len / 3 {
        let (DrawCommand::Save, DrawCommand::Transform(step), DrawCommand::Restore) = (
            &commands[2 * max_depth],
            &commands[2 * max_depth + 1],
            &commands[len - 1 - max_depth],
        ) else {
            break;
        };
        if !step.is_rigid() {
            break;
        }
        let next = outer.then(*step);
        if !next.is_rigid() {
            break;
        }
        outer = next;
        max_depth += 1;
    }
    if max_depth == 0 {
        return None;
    }
    let mut depth = max_depth;
    let mut min_depth = max_depth;
    for command in &commands[2 * max_depth..len - max_depth] {
        match command.save_stack_change() {
            SaveStackChange::Push => depth += 1,
            SaveStackChange::Pop => {
                depth = depth.checked_sub(1)?;
                min_depth = min_depth.min(depth);
                if min_depth == 0 {
                    return None;
                }
            }
            SaveStackChange::Unchanged => {}
        }
    }
    if depth != max_depth {
        return None;
    }
    let transform = if min_depth == max_depth {
        outer
    } else {
        compose_outer_transforms(commands, min_depth)
    };
    Some(OuterRigidScope {
        transform,
        inner: (2 * min_depth)..(len - min_depth),
    })
}

fn compose_outer_transforms(commands: &[DrawCommand], depth: usize) -> Affine {
    let mut composed = Affine::IDENTITY;
    for level in 0..depth {
        if let DrawCommand::Transform(step) = commands[2 * level + 1] {
            composed = composed.then(step);
        }
    }
    composed
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Content {
    Packet(Packet),
    Image(#[cfg_attr(feature = "serde", serde(with = "crate::encoding::process_local"))] ImageLeaf),
    Stream(
        #[cfg_attr(feature = "serde", serde(with = "crate::encoding::process_local"))] StreamLeaf,
    ),
    Graft(
        #[cfg_attr(feature = "serde", serde(with = "crate::encoding::process_local"))] NamespaceId,
    ),
}

#[derive(Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Node {
    Group(Group),
    Leaf(Content),
}

#[derive(Clone)]
enum StoredKind {
    Group {
        group: Group,
        children: Arc<Vec<SceneNodeId>>,
    },
    Leaf(Content),
}

#[derive(Clone)]
struct StoredNode {
    parent: Option<SceneNodeId>,
    placed: u64,
    kind: StoredKind,
}

#[derive(Clone, Default)]
struct Namespace {
    nodes: Trie<StoredNode>,
    top: Arc<Vec<SceneNodeId>>,
    grafted_at: Option<NodeKey>,
}

#[derive(Clone)]
struct Namespaces(BTreeMap<NamespaceId, Namespace>);

pub struct SceneTree {
    id: TreeId,
    namespaces: Namespaces,
    placements: u64,
    moving: Arc<BTreeSet<NodeKey>>,
}

impl Default for SceneTree {
    fn default() -> Self {
        Self {
            id: TreeId(UniqueId::new()),
            namespaces: Namespaces(BTreeMap::from([(Self::ROOT, Namespace::default())])),
            placements: 0,
            moving: Arc::default(),
        }
    }
}

impl SceneTree {
    pub const ROOT: NamespaceId = NamespaceId(0);

    pub(crate) fn len(&self) -> usize {
        self.namespaces.len()
    }

    pub(crate) fn children(
        &self,
        namespace: NamespaceId,
        parent: Option<SceneNodeId>,
    ) -> Result<&[SceneNodeId], ApplyError> {
        self.namespace(namespace)?.children(parent)
    }

    pub(crate) fn group(&self, key: NodeKey) -> Option<&Group> {
        self.namespaces.group(key)
    }

    pub(crate) fn content(&self, key: NodeKey) -> Option<&Content> {
        self.namespaces.content(key)
    }
}

impl Namespace {
    #[inline]
    fn node(&self, id: SceneNodeId) -> Option<&StoredNode> {
        self.nodes.get(id.0)
    }

    fn node_mut(&mut self, id: SceneNodeId) -> Option<&mut StoredNode> {
        self.nodes.get_mut(id.0)
    }

    fn insert_node(&mut self, id: SceneNodeId, node: StoredNode) {
        self.nodes.insert(id.0, node);
    }

    fn remove_node(&mut self, id: SceneNodeId) -> Option<Arc<StoredNode>> {
        self.nodes.remove(id.0)
    }
}

impl Namespaces {
    fn is_empty(&self) -> bool {
        (self.0.values()).all(|namespace| namespace.nodes.is_empty())
    }

    fn len(&self) -> usize {
        (self.0.values())
            .map(|namespace| namespace.nodes.len())
            .sum()
    }

    fn node(&self, key: NodeKey) -> Option<&StoredNode> {
        self.0.get(&key.namespace)?.node(key.node)
    }

    fn group(&self, key: NodeKey) -> Option<&Group> {
        match &self.node(key)?.kind {
            StoredKind::Group { group, .. } => Some(group),
            StoredKind::Leaf(_) => None,
        }
    }

    fn content(&self, key: NodeKey) -> Option<&Content> {
        match &self.node(key)?.kind {
            StoredKind::Leaf(content) => Some(content),
            StoredKind::Group { .. } => None,
        }
    }
}
