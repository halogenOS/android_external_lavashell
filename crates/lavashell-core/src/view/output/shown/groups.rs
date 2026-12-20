// SPDX-License-Identifier: GPL-3.0-only
use super::Shown;
use super::diff::{NodeIdentity, diff_group_slots, mirrored_key};
use crate::scene::ChangeSink;
use crate::scene::tree::{
    ApplyError, Change, Group, GroupValues, NamespaceId, Node, SceneNodeId, SceneTree, Slot,
    SlotChange, TranslationAlignment,
};
use crate::view::FrameError;
use lavashell_ids::IdsExhausted;

pub(super) struct FilledParent {
    pub(super) parent: Option<SceneNodeId>,
    pub(super) count: usize,
    pub(super) placed_ids: Option<Vec<SceneNodeId>>,
}

#[derive(Default)]
pub(super) struct PlacementCursor {
    prev: Option<SceneNodeId>,
    hint: usize,
    count: usize,
    placed_ids: Option<Vec<SceneNodeId>>,
}

impl PlacementCursor {
    fn after(&self, children: &[SceneNodeId]) -> usize {
        let Some(prev) = self.prev else {
            return 0;
        };
        if self.hint > 0 && children.get(self.hint - 1) == Some(&prev) {
            return self.hint;
        }
        children
            .iter()
            .position(|&child| child == prev)
            .map_or(0, |pos| pos + 1)
    }

    fn mark_skipped(&mut self, children: &[SceneNodeId], after: usize) {
        if self.placed_ids.is_none() {
            self.placed_ids = Some(children[..after].to_vec());
        }
    }

    fn record(&mut self, id: SceneNodeId, next_hint: usize) {
        self.prev = Some(id);
        self.hint = next_hint;
        self.count += 1;
        if let Some(ids) = &mut self.placed_ids {
            ids.push(id);
        }
    }

    pub(super) fn into_filled(self, parent: Option<SceneNodeId>) -> FilledParent {
        FilledParent {
            parent,
            count: self.count,
            placed_ids: self.placed_ids,
        }
    }
}

impl Shown {
    pub(super) fn stand_in_for(&mut self, grafted: NamespaceId) -> Result<(), ApplyError> {
        if self.tree.holds_namespace(grafted) {
            return Ok(());
        }
        self.tree.create_namespace(grafted)?;
        self.stand_ins.extend([grafted]);
        Ok(())
    }

    pub(super) fn remove_ungrafted_stand_ins(&mut self) -> Result<(), ApplyError> {
        if self.stand_ins.is_empty() {
            return Ok(());
        }
        let ungrafted: Vec<_> = (self.stand_ins.iter().copied())
            .filter(|stand_in| !self.tree.is_grafted(*stand_in))
            .collect();
        for stand_in in ungrafted {
            self.tree.remove_namespace(stand_in)?;
            let _removed_stand_in = self.stand_ins.remove(&stand_in);
        }
        Ok(())
    }

    pub(super) fn update_group_slots<S: ChangeSink>(
        &mut self,
        id: SceneNodeId,
        group: &Group,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        let Some(shown) = self.tree.group(mirrored_key(id)) else {
            return Ok(());
        };
        let slots = diff_group_slots(
            shown,
            &group.transform,
            &group.opacity,
            group.clip.as_ref(),
            group.scope.as_ref(),
            group.translation_alignment,
            group.stretch.as_deref(),
        );
        for slot in slots {
            self.change(Change::SetSlot { id, slot }, sink)?;
        }
        Ok(())
    }

    pub(super) fn scope_group<S: ChangeSink>(
        &mut self,
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        cursor: &mut PlacementCursor,
        values: &GroupValues,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        self.update_group(
            id,
            parent,
            cursor,
            || values.clone().into(),
            |shown| {
                let transform = Slot::Value(values.transform);
                let opacity = Slot::Value(values.opacity);
                let clip = values.clip.map(Slot::Value);
                let stretch = values.stretch.map(Slot::Value);
                diff_group_slots(
                    shown,
                    &transform,
                    &opacity,
                    clip.as_ref(),
                    values.scope.as_ref(),
                    TranslationAlignment::Exact,
                    stretch.as_ref(),
                )
            },
            sink,
        )
    }

    pub(super) fn group<S: ChangeSink>(
        &mut self,
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        cursor: &mut PlacementCursor,
        group: &Group,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        self.update_group(
            id,
            parent,
            cursor,
            || group.clone(),
            |shown| {
                diff_group_slots(
                    shown,
                    &group.transform,
                    &group.opacity,
                    group.clip.as_ref(),
                    group.scope.as_ref(),
                    group.translation_alignment,
                    group.stretch.as_deref(),
                )
            },
            sink,
        )
    }

    fn update_group<S: ChangeSink>(
        &mut self,
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        cursor: &mut PlacementCursor,
        build: impl FnOnce() -> Group,
        diff: impl FnOnce(&Group) -> Vec<SlotChange>,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        let Some(shown) = self.tree.group(mirrored_key(id)) else {
            return self.insert_after(id, parent, cursor, Node::Group(build()), sink);
        };
        for slot in diff(shown) {
            self.change(Change::SetSlot { id, slot }, sink)?;
        }
        self.position_after(id, parent, cursor, sink)
    }

    pub(super) fn insert_after<S: ChangeSink>(
        &mut self,
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        cursor: &mut PlacementCursor,
        node: Node,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        let children = (self.tree.children(SceneTree::ROOT, parent)).map_err(FrameError::Mirror)?;
        let after = cursor.after(children);
        let insert = Change::Insert {
            id,
            parent,
            index: u32::try_from(after).map_err(FrameError::ChildIndex)?,
            node,
        };
        self.change(insert, sink)?;
        cursor.record(id, after + 1);
        Ok(())
    }

    pub(super) fn position_after<S: ChangeSink>(
        &mut self,
        id: SceneNodeId,
        parent: Option<SceneNodeId>,
        cursor: &mut PlacementCursor,
        sink: &mut S,
    ) -> Result<(), FrameError<S::Error>> {
        let children = (self.tree.children(SceneTree::ROOT, parent)).map_err(FrameError::Mirror)?;
        let after = cursor.after(children);
        if children.get(after) == Some(&id) {
            cursor.record(id, after + 1);
            return Ok(());
        }
        if let Some(pos) = children.iter().position(|&child| child == id) {
            if pos > after {
                cursor.mark_skipped(children, after);
                cursor.record(id, pos + 1);
                return Ok(());
            }
            let target = after.saturating_sub(1);
            let index = u32::try_from(target).map_err(FrameError::ChildIndex)?;
            self.change(Change::Move { id, parent, index }, sink)?;
            cursor.record(id, target + 1);
            return Ok(());
        }
        let index = u32::try_from(after).map_err(FrameError::ChildIndex)?;
        self.change(Change::Move { id, parent, index }, sink)?;
        cursor.record(id, after + 1);
        Ok(())
    }

    pub(super) fn id(&mut self, identity: NodeIdentity) -> Result<SceneNodeId, IdsExhausted> {
        if let Some(id) = self.ids.get(&identity) {
            return Ok(*id);
        }
        let id = SceneNodeId(self.scene_ids.next_id()?);
        self.ids.extend([(identity, id)]);
        self.identities.extend([(id, identity)]);
        Ok(id)
    }

    pub(super) fn forget(&mut self, id: SceneNodeId) -> Result<(), ApplyError> {
        let mut below = vec![id];
        while let Some(id) = below.pop() {
            if let Some(identity) = self.identities.remove(&id) {
                let _removed_identity = self.ids.remove(&identity);
                if let NodeIdentity::Canvas { node, .. } = identity
                    && let Some(ids) = self.canvas_ids.get_mut(&node)
                {
                    ids.retain(|&kept| kept != id);
                    if ids.is_empty() {
                        drop(self.canvas_ids.remove(&node));
                    }
                }
            }
            drop(self.items.remove(&id));
            if self.tree.group(mirrored_key(id)).is_some() {
                below.extend_from_slice(self.tree.children(SceneTree::ROOT, Some(id))?);
            }
        }
        Ok(())
    }
}
