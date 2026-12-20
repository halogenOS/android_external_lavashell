// SPDX-License-Identifier: GPL-3.0-only
mod diff;
mod groups;
#[cfg(test)]
mod tests;

use super::{ComponentSlots, GroupId, Painted, PaintedLeaf, ShownFrame};
use crate::scene::tree::{
    Change, Content, Group, NamespaceId, Node, Packet, SceneNodeId, SceneTree, SlotChange,
};
use crate::scene::{ChangeSink, DrawCommand, SinkId};
use crate::ui::NodeId;
use crate::view::FrameError;
use crate::view::retained::RetainedCanvases;
use crate::view::scroll_followers::FollowedSlots;
use diff::{Counters, NodeIdentity, mirrored_key, replacement};
use groups::{FilledParent, PlacementCursor};
use lavashell_ids::IdCounter;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

#[derive(Default)]
pub(in crate::view) struct Shown {
    sink: Option<SinkId>,
    tree: SceneTree,
    ids: HashMap<NodeIdentity, SceneNodeId>,
    identities: HashMap<SceneNodeId, NodeIdentity>,
    canvas_ids: HashMap<NodeId, Vec<SceneNodeId>>,
    items: HashMap<SceneNodeId, Arc<[Painted]>>,
    scene_ids: IdCounter,
    stand_ins: BTreeSet<NamespaceId>,
    filled: Vec<FilledParent>,
}

struct PlaceContext<'a, S> {
    component_slots: &'a ComponentSlots,
    canvases: &'a RetainedCanvases,
    filled: &'a mut Vec<FilledParent>,
    sink: &'a mut S,
    missing_slot: bool,
}

#[derive(Clone, Copy)]
struct GroupPlacement<'a> {
    parent: Option<SceneNodeId>,
    group_id: GroupId,
    group: &'a Group,
    items: &'a Arc<[Painted]>,
}

impl Shown {
    pub fn is_shown_to(&self, sink: SinkId) -> bool {
        self.sink == Some(sink)
    }

    pub fn retarget(&mut self, sink: Option<SinkId>) {
        if self.sink != sink {
            self.sink = sink;
            self.forget_scene();
        }
    }

    pub fn has_canvas(&self, node: NodeId) -> bool {
        self.canvas_ids
            .get(&node)
            .is_some_and(|ids| !ids.is_empty())
    }

    fn forget_scene(&mut self) {
        self.ids.clear();
        self.identities.clear();
        self.canvas_ids.clear();
        self.items.clear();
        self.stand_ins.clear();
        self.tree = SceneTree::default();
    }

    pub fn update<S: ChangeSink>(
        &mut self,
        frame: ShownFrame<'_>,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        self.commit_frame(sink, |shown, sink| shown.send_changes(frame, sink))
    }

    pub fn update_slots_and_canvases<S: ChangeSink>(
        &mut self,
        followed: Option<&FollowedSlots>,
        dirty: &[NodeId],
        canvases: &RetainedCanvases,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        self.commit_frame(sink, |shown, sink| {
            if let Some(followed) = followed {
                shown.send_followed(followed, sink)?;
            }
            shown.apply_dirty_canvases(dirty, canvases, sink)
        })
    }

    fn commit_frame<S: ChangeSink>(
        &mut self,
        sink: &mut S,
        apply: impl FnOnce(&mut Self, &mut S) -> Result<(), FrameError<S::Error>>,
    ) -> Result<(), FrameError<S::Error>> {
        apply(self, sink)
            .and_then(|()| sink.end_frame().map_err(FrameError::Sink))
            .inspect_err(|_| self.forget_scene())
    }

    fn send_changes<S: ChangeSink>(
        &mut self,
        frame: ShownFrame<'_>,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        let mut filled = std::mem::take(&mut self.filled);
        filled.clear();
        let mut place = PlaceContext {
            component_slots: frame.component_slots,
            canvases: frame.canvases,
            filled: &mut filled,
            sink,
            missing_slot: false,
        };
        let result = self
            .place_children(None, frame.items, &mut Counters::default(), &mut place)
            .and_then(|()| self.update_component_slots(&mut place));
        if let Err(error) = result {
            self.filled = filled;
            return Err(error);
        }
        let removed = filled
            .drain(..)
            .try_for_each(|entry| self.remove_unplaced(entry, sink));
        self.filled = filled;
        removed?;
        self.apply_dirty_canvases(frame.dirty_canvases, frame.canvases, sink)?;
        self.remove_ungrafted_stand_ins()
            .map_err(FrameError::Mirror)?;
        self.send_followed(frame.followed, sink)?;
        for (group, slots) in frame.presented {
            self.set_slots(*group, sink, |shown| {
                let transform = (shown.transform != slots.transform)
                    .then(|| SlotChange::Transform(slots.transform.clone()));
                let opacity = (shown.opacity != slots.opacity)
                    .then(|| SlotChange::Opacity(slots.opacity.clone()));
                transform.into_iter().chain(opacity).collect()
            })?;
        }
        Ok(())
    }

    fn apply_dirty_canvases<S: ChangeSink>(
        &mut self,
        dirty: &[NodeId],
        canvases: &RetainedCanvases,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        for &node in dirty {
            let Some(commands) = canvases.commands(node) else {
                continue;
            };
            let Some(ids) = self.canvas_ids.get(&node) else {
                continue;
            };
            if let &[id] = ids.as_slice() {
                self.sync_canvas_leaf(id, commands, sink)?;
                continue;
            }
            let ids = ids.clone();
            for id in ids {
                self.sync_canvas_leaf(id, commands, sink)?;
            }
        }
        Ok(())
    }

    fn sync_canvas_leaf<S: ChangeSink>(
        &mut self,
        id: SceneNodeId,
        commands: &Arc<[DrawCommand]>,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        let unchanged = matches!(
            self.tree.content(mirrored_key(id)),
            Some(Content::Packet(shown))
                if Arc::ptr_eq(shown.commands(), commands)
                    || shown.commands()[..] == commands[..]
        );
        if !unchanged {
            let packet = Packet::new(commands.clone()).map_err(FrameError::Packet)?;
            self.change(
                Change::SetContent {
                    id,
                    content: Content::Packet(packet),
                },
                sink,
            )?;
        }
        Ok(())
    }

    fn send_followed<S: ChangeSink>(
        &mut self,
        followed: &FollowedSlots,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        for (group, transform) in &followed.transforms {
            self.set_slots(*group, sink, |shown| {
                (shown.transform != *transform)
                    .then(|| SlotChange::Transform(transform.clone()))
                    .into_iter()
                    .collect()
            })?;
        }
        for (group, stretch) in &followed.stretches {
            self.set_slots(*group, sink, |shown| {
                (shown.stretch.as_deref() != stretch.as_ref())
                    .then(|| SlotChange::Stretch(stretch.clone()))
                    .into_iter()
                    .collect()
            })?;
        }
        Ok(())
    }

    fn set_slots<S: ChangeSink>(
        &mut self,
        group: GroupId,
        sink: &mut S,
        changed: impl FnOnce(&Group) -> Vec<SlotChange>,
    ) -> Result<(), FrameError<S::Error>> {
        let Some(&id) = self.ids.get(&NodeIdentity::Group(group)) else {
            return Ok(());
        };
        let slots = self.tree.group(mirrored_key(id)).map(changed);
        for slot in slots.into_iter().flatten() {
            self.change(Change::SetSlot { id, slot }, sink)?;
        }
        Ok(())
    }

    fn change<S: ChangeSink>(
        &mut self,
        change: Change,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        if let Some(grafted) = change.grafted_namespace() {
            self.stand_in_for(grafted).map_err(FrameError::Mirror)?;
        }
        (self.tree.apply_change(SceneTree::ROOT, change.clone())).map_err(FrameError::Mirror)?;
        sink.change(change).map_err(FrameError::Sink)
    }

    fn place_children<S: ChangeSink>(
        &mut self,
        parent: Option<SceneNodeId>,
        items: &[Painted],
        counters: &mut Counters,
        place: &mut PlaceContext<'_, S>,
    ) -> Result<(), FrameError<S::Error>> {
        let mut cursor = PlacementCursor::default();
        for item in items {
            self.place(parent, item, counters, &mut cursor, place)?;
        }
        place.filled.push(cursor.into_filled(parent));
        Ok(())
    }

    fn update_component_slots<S: ChangeSink>(
        &mut self,
        place: &mut PlaceContext<'_, S>,
    ) -> Result<(), FrameError<S::Error>> {
        for &child in place.component_slots.order() {
            let Some(placed) = place.component_slots.get(child) else {
                continue;
            };
            let group_id = GroupId::Component(child);
            let Some(&id) = self.ids.get(&NodeIdentity::Group(group_id)) else {
                continue;
            };
            self.update_group_slots(id, &placed.group, place.sink)?;
            if self
                .items
                .get(&id)
                .is_some_and(|shown| Arc::ptr_eq(shown, &placed.items))
            {
                continue;
            }
            self.place_group_items(id, group_id, &placed.items, place)?;
        }
        Ok(())
    }

    fn remove_unplaced<S: ChangeSink>(
        &mut self,
        filled: FilledParent,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        let children =
            (self.tree.children(SceneTree::ROOT, filled.parent)).map_err(FrameError::Mirror)?;
        let leftovers = match filled.placed_ids {
            None => {
                if children.len() <= filled.count {
                    return Ok(());
                }
                children[filled.count..].to_vec()
            }
            Some(ids) => {
                let mut kept = HashSet::with_capacity(ids.len());
                kept.extend(ids);
                if children.len() == kept.len() && children.iter().all(|id| kept.contains(id)) {
                    return Ok(());
                }
                children
                    .iter()
                    .copied()
                    .filter(|id| !kept.contains(id))
                    .collect()
            }
        };
        for id in leftovers {
            self.forget(id).map_err(FrameError::Mirror)?;
            self.change(Change::Remove { id }, sink)?;
        }
        Ok(())
    }

    fn place<S: ChangeSink>(
        &mut self,
        parent: Option<SceneNodeId>,
        item: &Painted,
        counters: &mut Counters,
        cursor: &mut PlacementCursor,
        place: &mut PlaceContext<'_, S>,
    ) -> Result<(), FrameError<S::Error>> {
        match item {
            Painted::Leaf(painted) => {
                let identity = counters.leaf_identity(painted);
                let id = self.id(identity).map_err(FrameError::NumberSceneNode)?;
                if let PaintedLeaf::Canvas { node, .. } = painted {
                    let ids = self.canvas_ids.entry(*node).or_default();
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                let shown = self.tree.content(mirrored_key(id));
                let is_shown = shown.is_some();
                match replacement(painted, shown, place.canvases).map_err(FrameError::Packet)? {
                    None => self.position_after(id, parent, cursor, place.sink)?,
                    Some(content) if is_shown => {
                        self.change(Change::SetContent { id, content }, place.sink)?;
                        self.position_after(id, parent, cursor, place.sink)?;
                    }
                    Some(content) => {
                        self.insert_after(id, parent, cursor, Node::Leaf(content), place.sink)?;
                    }
                }
                Ok(())
            }
            Painted::Scope {
                owner,
                values,
                items,
            } => {
                let id = self
                    .id(counters.scope_identity(*owner))
                    .map_err(FrameError::NumberSceneNode)?;
                self.scope_group(id, parent, cursor, values, place.sink)?;
                self.place_children(Some(id), items, counters, place)
            }
            Painted::Group {
                id: group_id,
                group,
                items,
            } => {
                let target = GroupPlacement {
                    parent,
                    group_id: *group_id,
                    group,
                    items,
                };
                self.place_group(target, cursor, place)
            }
            Painted::ComponentSlot(child) => {
                let Some(placed) = place.component_slots.get(*child) else {
                    place.missing_slot = true;
                    return Ok(());
                };
                let target = GroupPlacement {
                    parent,
                    group_id: GroupId::Component(*child),
                    group: &placed.group,
                    items: &placed.items,
                };
                self.place_group(target, cursor, place)
            }
        }
    }

    fn place_group<S: ChangeSink>(
        &mut self,
        target: GroupPlacement<'_>,
        cursor: &mut PlacementCursor,
        place: &mut PlaceContext<'_, S>,
    ) -> Result<(), FrameError<S::Error>> {
        let id =
            (self.id(NodeIdentity::Group(target.group_id))).map_err(FrameError::NumberSceneNode)?;
        self.group(id, target.parent, cursor, target.group, place.sink)?;
        if self
            .items
            .get(&id)
            .is_some_and(|shown| Arc::ptr_eq(shown, target.items))
        {
            return Ok(());
        }
        self.place_group_items(id, target.group_id, target.items, place)
    }

    fn place_group_items<S: ChangeSink>(
        &mut self,
        id: SceneNodeId,
        group_id: GroupId,
        items: &Arc<[Painted]>,
        place: &mut PlaceContext<'_, S>,
    ) -> Result<(), FrameError<S::Error>> {
        let outer_missing = std::mem::replace(&mut place.missing_slot, false);
        let mut counters = Counters::within(group_id);
        self.place_children(Some(id), items, &mut counters, place)?;
        let missing = place.missing_slot;
        place.missing_slot = outer_missing || missing;
        if missing {
            drop(self.items.remove(&id));
        } else {
            self.items.extend([(id, Arc::clone(items))]);
        }
        Ok(())
    }
}
