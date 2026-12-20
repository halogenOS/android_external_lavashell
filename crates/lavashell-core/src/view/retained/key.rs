// SPDX-License-Identifier: GPL-3.0-only
use super::{Painting, PaintingPlace};
use crate::geometry::{Point, Size};
use crate::style::ContentColors;
use crate::ui::NodeId;
use crate::view::View;
use crate::view::component::collect_descendants_vec;
use crate::view::crossing::Crossed;
use crate::view::focus::{FocusSource, FocusedNode};
use crate::view::layout::Visibility;
use crate::view::paint::{self, Culling, Inherited, Presented, PresentedLook, Reprojected};

#[derive(PartialEq)]
pub(super) struct InteractionKey {
    pub focused: Option<FocusedNode>,
    pub focus_source: Option<FocusSource>,
    pub pointers: Vec<PointerKey>,
    pub window_focused: bool,
    pub modal_root: Option<NodeId>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct PointerKey {
    pub capture: Option<NodeId>,
    pub over: Option<NodeId>,
    pub hover_target: Option<NodeId>,
}

#[derive(PartialEq)]
pub(super) struct SubtreeLayoutKey {
    pub sizes: Vec<(NodeId, Size)>,
    pub hidden: Vec<NodeId>,
    pub selectable: Vec<NodeId>,
    pub starts: Vec<(NodeId, Point)>,
}

#[derive(PartialEq)]
pub(super) struct DynamicPaintKey {
    pub look: Option<PresentedLook>,
    pub interaction: InteractionKey,
    pub leaving: Vec<NodeId>,
    pub crossed: Vec<(NodeId, Crossed)>,
    pub content_colors: ContentColors,
    pub source: paint::Source,
    pub shown_grafts: Vec<(NodeId, bool)>,
}

#[derive(PartialEq)]
pub(super) struct PaintKey {
    pub layout: SubtreeLayoutKey,
    pub dynamic: DynamicPaintKey,
}

pub(super) struct SubtreeCacheData {
    pub descendant_ids: Vec<NodeId>,
    pub layout: SubtreeLayoutKey,
}

pub(super) enum SubtreePaintPlan {
    Reuse(Box<Reprojected>),
    Repaint {
        subtree: SubtreeCacheData,
        dynamic: Box<DynamicPaintKey>,
    },
}

impl View {
    pub(super) fn plan_component_paint(
        &mut self,
        index: usize,
        id: NodeId,
        presented: &Presented,
        inherited: &Inherited,
        culling: Culling,
        place: &PaintingPlace,
    ) -> SubtreePaintPlan {
        let fast_matches = self.can_reuse_painting_fast(id, presented, inherited, culling);
        if fast_matches && let Some(reprojected) = self.reproject_painting(id, place) {
            return SubtreePaintPlan::Reuse(Box::new(reprojected));
        }
        let current_subtree = self.tree_index.revision().is_some_and(|revision| {
            let composition = self.composition_revision();
            self.retained.paintings.get(&id).is_some_and(|painting| {
                painting.tree_revision == Some(revision)
                    && painting.composition_revision == composition
                    && painting.layout_revision == self.stats.layouts
            })
        });
        if current_subtree && let Some(old) = self.retained.paintings.get(&id) {
            let compatible = self.painting_compatible(old);
            let dynamic = self.dynamic_paint_key(
                index,
                &old.descendant_ids,
                old.focus_ids(),
                old.pointer_ids(),
                presented,
                inherited,
            );
            if !fast_matches && compatible {
                let editing = (dynamic.interaction.focused)
                    .is_some_and(|focused| self.editing.edits.contains_key(&focused.node));
                let current = old.key.dynamic == dynamic
                    && (old.culled_outside).is_none_or(|painted| painted.covers(culling));
                if !editing
                    && current
                    && let Some(reprojected) = self.reproject_painting(id, place)
                {
                    return SubtreePaintPlan::Reuse(Box::new(reprojected));
                }
            }
            if let Some(old) = self.retained.paintings.remove(&id) {
                return SubtreePaintPlan::Repaint {
                    subtree: SubtreeCacheData {
                        descendant_ids: old.descendant_ids,
                        layout: old.key.layout,
                    },
                    dynamic: Box::new(dynamic),
                };
            }
        }
        let mut indices = Vec::new();
        collect_descendants_vec(&self.nodes, index, &mut indices);
        indices.sort_unstable();
        let mut descendant_ids: Vec<NodeId> = indices.iter().map(|&i| self.nodes[i].id).collect();
        descendant_ids.sort_unstable();
        let layout = self.subtree_layout_key(&indices);
        let dynamic = if let Some(old) = self.retained.paintings.get(&id) {
            self.dynamic_paint_key(
                index,
                &descendant_ids,
                old.focus_ids(),
                old.pointer_ids(),
                presented,
                inherited,
            )
        } else {
            self.dynamic_paint_key(
                index,
                &descendant_ids,
                &descendant_ids,
                &descendant_ids,
                presented,
                inherited,
            )
        };
        if !fast_matches {
            let editing = (dynamic.interaction.focused)
                .is_some_and(|focused| self.editing.edits.contains_key(&focused.node));
            if !editing
                && (self.retained.paintings.get(&id)).is_some_and(|painting| {
                    self.painting_compatible(painting)
                        && painting.key.dynamic == dynamic
                        && painting.key.layout == layout
                        && (painting.culled_outside).is_none_or(|painted| painted.covers(culling))
                })
                && let Some(reprojected) = self.reproject_painting(id, place)
            {
                return SubtreePaintPlan::Reuse(Box::new(reprojected));
            }
        }
        SubtreePaintPlan::Repaint {
            subtree: SubtreeCacheData {
                descendant_ids,
                layout,
            },
            dynamic: Box::new(dynamic),
        }
    }

    fn subtree_layout_key(&self, indices: &[usize]) -> SubtreeLayoutKey {
        let mut sizes = Vec::with_capacity(indices.len());
        let mut hidden = Vec::new();
        let mut selectable = Vec::new();
        let start_count: usize = indices.iter().map(|&i| self.layout[i].starts.len()).sum();
        let mut starts = Vec::with_capacity(start_count);
        for &i in indices {
            let id = self.nodes[i].id;
            let layout = &self.layout[i];
            sizes.push((id, layout.size));
            if layout.visibility == Visibility::Hidden {
                hidden.push(id);
            }
            if self.text_selectable(i) {
                selectable.push(id);
            }
            starts.extend(layout.starts.iter().map(|&start| (id, start)));
        }
        SubtreeLayoutKey {
            sizes,
            hidden,
            selectable,
            starts,
        }
    }

    pub(super) fn interaction_key(
        &self,
        focus_ids: &[NodeId],
        pointer_ids: &[NodeId],
    ) -> InteractionKey {
        let focused = (self.routing.focus.focused_node())
            .filter(|focused| focus_ids.binary_search(&focused.node).is_ok());
        let local = |id: Option<NodeId>| id.filter(|id| pointer_ids.binary_search(id).is_ok());
        let pointers = if self.routing.pointers.is_empty() {
            Vec::new()
        } else {
            (self.routing.pointers.values())
                .map(|pointer| PointerKey {
                    capture: local(pointer.capture()),
                    over: local(pointer.over()),
                    hover_target: local(pointer.hover_target()),
                })
                .filter(|pointer| *pointer != PointerKey::default())
                .collect()
        };
        InteractionKey {
            focused,
            focus_source: focused.and(self.routing.focus.source()),
            pointers,
            window_focused: self.window_focused,
            modal_root: self.routing.modal_root,
        }
    }

    fn dynamic_paint_key(
        &self,
        root: usize,
        descendant_ids: &[NodeId],
        focus_ids: &[NodeId],
        pointer_ids: &[NodeId],
        presented: &Presented,
        inherited: &Inherited,
    ) -> DynamicPaintKey {
        let contains_id = |id: NodeId| descendant_ids.binary_search(&id).is_ok();
        let interaction = self.interaction_key(focus_ids, pointer_ids);
        let leaving = if self.transitions.has_departures() {
            self.painting
                .sibling_orders
                .leaving_under(descendant_ids.iter().copied(), |id| {
                    self.transitions.is_leaving(id)
                })
        } else {
            Vec::new()
        };
        let crossed = if self.crossings.is_empty() {
            Vec::new()
        } else {
            self.crossings
                .iter()
                .filter(|&(i, _)| i != root && contains_id(self.nodes[i].id))
                .map(|(i, crossed)| (self.nodes[i].id, crossed.clone()))
                .collect()
        };
        let shown_grafts = if self.tree_index.grafts().is_empty() {
            Vec::new()
        } else {
            (self.tree_index.grafts().iter().copied())
                .filter(|&i| contains_id(self.nodes[i].id))
                .filter_map(|i| {
                    let node = &self.nodes[i];
                    let namespace = paint::graft::grafted_namespace(node)?;
                    Some((
                        node.id,
                        self.painting.graft_showing.shows(namespace, node.id),
                    ))
                })
                .collect()
        };
        DynamicPaintKey {
            look: presented.look(),
            interaction,
            leaving,
            crossed,
            content_colors: inherited.content_colors.clone(),
            source: inherited.source,
            shown_grafts,
        }
    }

    fn can_reuse_painting_fast(
        &self,
        id: NodeId,
        presented: &Presented,
        inherited: &Inherited,
        culling: Culling,
    ) -> bool {
        let Some(revision) = self.tree_index.revision() else {
            return false;
        };
        let Some(painting) = self.retained.paintings.get(&id) else {
            return false;
        };
        if painting.tree_revision != Some(revision)
            || painting.layout_revision != self.stats.layouts
            || painting.key.dynamic.source != inherited.source
            || painting.key.dynamic.content_colors != *inherited.content_colors
            || painting.key.dynamic.look != presented.look()
            || painting
                .culled_outside
                .is_some_and(|painted| !painted.covers(culling))
        {
            return false;
        }
        if !self.crossings.is_empty()
            || self.transitions.has_departures()
            || !self.tree_index.grafts().is_empty()
            || !painting.key.dynamic.crossed.is_empty()
            || !painting.key.dynamic.leaving.is_empty()
            || !painting.key.dynamic.shown_grafts.is_empty()
        {
            return false;
        }
        if painting.key.dynamic.interaction.window_focused != self.window_focused
            || painting.key.dynamic.interaction.modal_root != self.routing.modal_root
        {
            return false;
        }
        let focused = (self.routing.focus.focused_node())
            .filter(|focused| painting.tracks_focus(focused.node));
        if focused != painting.key.dynamic.interaction.focused
            || focused.and(self.routing.focus.source())
                != painting.key.dynamic.interaction.focus_source
            || focused.is_some_and(|focused| self.editing.edits.contains_key(&focused.node))
        {
            return false;
        }
        if self.routing.pointers.is_empty() {
            if !painting.key.dynamic.interaction.pointers.is_empty() {
                return false;
            }
        } else {
            let local = |node: Option<NodeId>| node.filter(|&id| painting.tracks_pointer(id));
            let pointers = (self.routing.pointers.values())
                .map(|pointer| PointerKey {
                    capture: local(pointer.capture()),
                    over: local(pointer.over()),
                    hover_target: local(pointer.hover_target()),
                })
                .filter(|pointer| *pointer != PointerKey::default());
            if !pointers.eq(painting.key.dynamic.interaction.pointers.iter().copied()) {
                return false;
            }
        }
        self.painting_compatible(painting)
    }

    fn painting_compatible(&self, painting: &Painting) -> bool {
        (self.painting.inline_depth == 0 || painting.child_slots.is_empty())
            && !self.inline_components_dirty(painting)
            && self.slots_still_capturable(painting)
            && self.canvases_reusable(painting)
    }

    fn canvases_reusable(&self, painting: &Painting) -> bool {
        painting.canvases.iter().all(|canvas| {
            self.retained.canvases.contains(canvas.id)
                && (canvas.has_leaf || !self.retained.canvases.needs_refresh(canvas.id))
        })
    }

    fn inline_components_dirty(&self, painting: &Painting) -> bool {
        painting.inline_components.iter().any(|&(index, id)| {
            self.resolve_node_index(index, id)
                .is_none_or(|i| self.nodes[i].component_is_dirty())
        })
    }

    fn slots_still_capturable(&self, painting: &Painting) -> bool {
        painting.child_slots.iter().all(|slot| {
            self.resolve_node_index(slot.index, slot.id)
                .is_some_and(|index| self.node_is_capturable_slot(index, slot.id))
        })
    }
}
