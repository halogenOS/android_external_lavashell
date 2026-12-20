// SPDX-License-Identifier: GPL-3.0-only
mod canvas;
mod key;
mod layout;
mod placement;
mod slots;
#[cfg(test)]
mod tests;

use canvas::PaintedCanvas;
pub(in crate::view) use canvas::RetainedCanvases;
use key::{DynamicPaintKey, PaintKey, SubtreeCacheData, SubtreePaintPlan};
use layout::Measured;
pub(in crate::view) use slots::ComponentCapture;
use slots::{ChildSlot, HitSegment, RetainedHits, SlotCulling, collect_own_nodes};

use super::collected::Collected;
use super::moving::MovingGroup;
use super::output::{GroupId, Painted};
use super::paint::{
    Above, Culling, Detached, Inherited, PaintingMove, Presented, Reprojected, SharedPresence,
};
use super::scroll::ScrollGeometry;
use super::{HitClip, TextMeasurer, View, accessibility, scroll_followers};
use crate::geometry::{Point, Rect, Scale};
use crate::reactive::{Phase, Scope};
use crate::scene::Transform;
use crate::ui::{NodeId, NodeKind};
use crate::view::layout::{ShownBounds, Visibility};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Retained {
    paintings: BTreeMap<NodeId, Painting>,
    layouts: BTreeMap<NodeId, Measured>,
    pub(super) canvases: RetainedCanvases,
    composition_revision: u64,
}

#[derive(Clone, Copy)]
struct RetainedGeometry {
    index: usize,
    node: NodeId,
    rect: Rect,
    painted_group: Option<GroupId>,
    shown_bounds: Option<ShownBounds>,
}

struct Painting {
    tree_revision: Option<NonZeroU64>,
    composition_revision: u64,
    layout_revision: u64,
    own_ids: Vec<NodeId>,
    descendant_ids: Vec<NodeId>,
    watches_descendant_focus: bool,
    watches_descendant_pointer: bool,
    inline_components: Vec<(usize, NodeId)>,
    child_slots: Vec<ChildSlot>,
    canvases: Vec<PaintedCanvas>,
    key: PaintKey,
    items: Arc<[Painted]>,
    place: PaintingPlace,
    hits: RetainedHits,
    moving: Vec<MovingGroup>,
    followers: Vec<scroll_followers::ScrollFollower>,
    above: Vec<Above>,
    flown: BTreeMap<NodeId, Detached>,
    geometry: Vec<RetainedGeometry>,
    fields: Vec<(NodeId, Scale)>,
    accessibility_geometry: Vec<(NodeId, accessibility::SemanticGeometry)>,
    scroll_geometry: Vec<(NodeId, ScrollGeometry)>,
    shared: Vec<SharedPresence>,
    holds_leaving_shared: bool,
    culled_outside: Option<Culling>,
}

impl Painting {
    pub(super) fn contains_own(&self, id: NodeId) -> bool {
        self.own_ids.binary_search(&id).is_ok()
    }

    pub(super) fn tracks_focus(&self, id: NodeId) -> bool {
        self.focus_ids().binary_search(&id).is_ok()
    }

    pub(super) fn tracks_pointer(&self, id: NodeId) -> bool {
        self.pointer_ids().binary_search(&id).is_ok()
    }

    pub(super) fn focus_ids(&self) -> &[NodeId] {
        if self.watches_descendant_focus {
            &self.descendant_ids
        } else {
            &self.own_ids
        }
    }

    pub(super) fn pointer_ids(&self) -> &[NodeId] {
        if self.watches_descendant_pointer {
            &self.descendant_ids
        } else {
            &self.own_ids
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct PaintingPlace {
    placed: Transform,
    resting: Transform,
    laid_out: Point,
    viewport: Point,
}

impl PaintingPlace {
    fn moved_to(&self, place: &Self) -> PaintingMove {
        PaintingMove {
            moved: change_between(self.placed, place.placed),
            moved_at_rest: change_between(self.resting, place.resting),
            shift: Point::new(
                place.laid_out.x - self.laid_out.x,
                place.laid_out.y - self.laid_out.y,
            ),
        }
    }
}

fn change_between(from: Transform, to: Transform) -> Transform {
    if from == to {
        Transform::IDENTITY
    } else {
        to.then(from.inverse())
    }
}

impl Retained {
    pub fn remove(&mut self, ids: &BTreeSet<NodeId>) {
        self.forget_paintings_around(ids);
        self.layouts.retain(|key, layout| {
            !ids.contains(key) && !layout.nodes.iter().any(|(id, _)| ids.contains(id))
        });
    }

    pub fn forget_paintings_around(&mut self, ids: &BTreeSet<NodeId>) {
        if ids.is_empty() {
            return;
        }
        self.canvases.remove(ids);
        self.paintings.retain(|key, painting| {
            if ids.contains(key) {
                return false;
            }
            if ids.len() < painting.own_ids.len() {
                !ids.iter().any(|&id| painting.contains_own(id))
            } else {
                !painting.own_ids.iter().any(|id| ids.contains(id))
            }
        });
    }

    pub fn clear(&mut self) {
        self.paintings.clear();
        self.layouts.clear();
        self.canvases.clear();
    }

    pub fn clear_paintings(&mut self) {
        self.paintings.clear();
        self.canvases.clear();
    }

    pub fn forget_painting(&mut self, id: NodeId) {
        drop(self.paintings.remove(&id));
    }

    pub fn record_composition(&mut self) {
        self.composition_revision += 1;
    }

    fn remove_component(&mut self, id: NodeId) {
        drop(self.paintings.remove(&id));
        drop(self.layouts.remove(&id));
    }
}

impl View {
    pub(super) fn release_hidden_components(&mut self) {
        for (node, layout) in self.nodes.iter().zip(&self.layout) {
            if layout.visibility == Visibility::Hidden {
                if let Some(component) = &node.component {
                    component.scope.forget(Phase::Layout);
                    component.scope.forget(Phase::Paint);
                    self.retained.remove_component(node.id);
                }
                if matches!(node.kind, NodeKind::Canvas { .. }) {
                    self.retained.canvases.forget(node.id);
                }
            }
        }
    }

    pub(in crate::view) fn resolve_node_index(&self, hint: usize, id: NodeId) -> Option<usize> {
        self.nodes
            .get(hint)
            .is_some_and(|node| node.id == id)
            .then_some(hint)
            .or_else(|| self.tree_index.index_of(id))
    }

    pub(super) fn composition_revision(&self) -> u64 {
        self.retained.composition_revision
    }

    pub(super) fn paint(
        &mut self,
        index: usize,
        position: Point,
        origin: Point,
        transform: Transform,
        inherited: Inherited,
        text: &mut impl TextMeasurer,
    ) {
        let Some(component) = self.nodes[index].component.clone() else {
            self.paint_inner(index, position, origin, transform, inherited, text);
            return;
        };
        let id = self.nodes[index].id;
        let target_slot = self.painting.capturing_slot.take() == Some(id);
        if !target_slot && self.can_capture_child_slot(index, id, inherited.source) {
            self.capture_child_slot(index, id, position, origin, transform, inherited);
            return;
        }
        let inlined_in_parent = !target_slot && !self.painting.captures.is_empty();
        if inlined_in_parent {
            self.painting.inline_depth += 1;
        }
        let (outer, presented) =
            self.open_outer_layers(index, position, origin, transform, inherited);
        let presented = presented.placed_at(position);
        let placed = presented.transform;
        let culling = presented.culling.in_frame(placed);
        let laid_out = inherited.laid_out.offset(position.x, position.y);
        let place = PaintingPlace {
            placed,
            resting: self.routing.moving.at_rest(placed),
            laid_out,
            viewport: self.viewport_origin,
        };
        let (subtree, dynamic) =
            match self.plan_component_paint(index, id, &presented, &inherited, culling, &place) {
                SubtreePaintPlan::Reuse(reprojected) => {
                    self.stats.reused_components += 1;
                    self.restore_painting(id, &reprojected);
                    let target = PlacementInput {
                        id,
                        position,
                        clips: inherited.clips,
                        culling: presented.culling,
                        target_slot,
                    };
                    self.place_painting(target, *reprojected, text);
                    self.close_outer_layers(outer);
                    if inlined_in_parent {
                        self.painting.inline_depth -= 1;
                    }
                    return;
                }
                SubtreePaintPlan::Repaint { subtree, dynamic } => (subtree, *dynamic),
            };
        let target = PlacementInput {
            id,
            position,
            clips: inherited.clips,
            culling: presented.culling,
            target_slot,
        };
        self.repaint_component(
            RepaintInput {
                index,
                scope: component.scope.clone(),
                presented,
                inherited,
                culling,
                place,
                subtree,
                dynamic,
                target,
            },
            text,
        );
        self.close_outer_layers(outer);
        if inlined_in_parent {
            self.painting.inline_depth -= 1;
        }
    }

    fn repaint_component(&mut self, input: RepaintInput<'_>, text: &mut impl TextMeasurer) {
        let RepaintInput {
            index,
            scope,
            presented,
            inherited,
            culling,
            place,
            subtree,
            dynamic,
            target,
        } = input;
        let id = target.id;
        let key = PaintKey {
            layout: subtree.layout,
            dynamic,
        };
        let canvas = self.painting.open_items();
        let isolated = self.isolate();
        let culled_around = std::mem::take(&mut self.painting.culled);
        let scroll_cullings_around = std::mem::take(&mut self.painting.scroll_cullings);
        self.painting.captures.push(ComponentCapture::default());
        let inside = Inherited {
            clips: &[],
            laid_out: place.laid_out,
            ..inherited
        };
        scope.track(Phase::Paint, || {
            self.paint_presented(index, Point::default(), &presented, inside, text);
        });
        let capture = self.painting.captures.pop();
        self.painting.scroll_cullings = scroll_cullings_around;
        let collected = self.restore(isolated);
        let culled = std::mem::replace(&mut self.painting.culled, culled_around);
        let items = self.painting.close_items(canvas).into();
        let Some(capture) = capture else {
            return;
        };
        let mut own_indices = Vec::new();
        let mut inline_components = Vec::new();
        collect_own_nodes(
            &self.nodes,
            index,
            &capture.child_slots,
            &mut own_indices,
            &mut inline_components,
        );
        let painting = self.build_painting(PaintedSubtree {
            id,
            own_indices: &own_indices,
            descendant_ids: subtree.descendant_ids,
            inline_components,
            capture,
            key,
            items,
            place,
            collected,
            culled_outside: culled.then_some(culling),
        });
        let around_moving = self.routing.moving.current;
        let around_follower = self.routing.moving.current_follower;
        for &i in &own_indices {
            self.layout[i].painted_group = self.layout[i].painted_group.or(around_follower);
            if let Some(shown) = &mut self.layout[i].shown_bounds {
                shown.group = shown.group.or(around_moving);
            }
        }
        let mut moving = self.routing.moving.inside();
        moving.place(&painting.moving, Transform::IDENTITY);
        let unmoved = Reprojected::unmoved(moving, painting.shared.clone());
        self.retained.paintings.extend([(id, painting)]);
        self.stats.painted_components += 1;
        self.place_painting(target, unmoved, text);
    }

    fn build_painting(&self, painted: PaintedSubtree<'_>) -> Painting {
        let PaintedSubtree {
            id,
            own_indices,
            descendant_ids,
            inline_components,
            mut capture,
            mut key,
            items,
            place,
            collected,
            culled_outside,
        } = painted;
        let mut own_ids: Vec<NodeId> = own_indices.iter().map(|&i| self.nodes[i].id).collect();
        own_ids.sort_unstable();
        let watches_descendant_focus = own_indices
            .iter()
            .any(|&i| self.nodes[i].focus_within.is_some());
        let watches_descendant_pointer = own_indices
            .iter()
            .any(|&i| self.nodes[i].uses_interaction_state());
        let focus_ids = if watches_descendant_focus {
            descendant_ids.as_slice()
        } else {
            own_ids.as_slice()
        };
        let pointer_ids = if watches_descendant_pointer {
            descendant_ids.as_slice()
        } else {
            own_ids.as_slice()
        };
        key.dynamic.interaction = self.interaction_key(focus_ids, pointer_ids);
        let hits = if capture.hit_segments.is_empty() {
            RetainedHits::Flat(collected.hits)
        } else {
            if !collected.hits.is_empty() {
                capture.hit_segments.push(HitSegment::Hits(collected.hits));
            }
            RetainedHits::Segmented(capture.hit_segments)
        };
        let fields = if self.editing.positions.is_empty() {
            Vec::new()
        } else {
            (own_indices.iter())
                .filter_map(|i| {
                    let id = self.nodes[*i].id;
                    self.editing
                        .positions
                        .get(&id)
                        .map(|field| (id, field.scale))
                })
                .collect()
        };
        let mut geometry = Vec::with_capacity(own_indices.len());
        geometry.extend(own_indices.iter().map(|&i| RetainedGeometry {
            index: i,
            node: self.nodes[i].id,
            rect: self.layout[i].rect,
            painted_group: self.layout[i].painted_group,
            shown_bounds: self.layout[i].shown_bounds,
        }));
        Painting {
            tree_revision: self.tree_index.revision(),
            composition_revision: self.composition_revision(),
            layout_revision: self.stats.layouts,
            own_ids,
            descendant_ids,
            watches_descendant_focus,
            watches_descendant_pointer,
            inline_components,
            child_slots: capture.child_slots,
            canvases: capture.canvases,
            key,
            items,
            place,
            hits,
            moving: collected.moving.into_groups(),
            followers: (collected.followers.into_iter())
                .map(|follower| follower.in_component(id))
                .collect(),
            above: collected.above,
            flown: collected.flown,
            geometry,
            fields,
            accessibility_geometry: collected.geometry.into_iter().collect(),
            scroll_geometry: collected.scroll_geometry.into_iter().collect(),
            shared: collected.shared,
            holds_leaving_shared: collected.holds_leaving_shared,
            culled_outside,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct PlacementInput<'a> {
    pub id: NodeId,
    pub position: Point,
    pub clips: &'a [HitClip],
    pub culling: Culling,
    pub target_slot: bool,
}

struct RepaintInput<'a> {
    index: usize,
    scope: Scope,
    presented: Presented,
    inherited: Inherited<'a>,
    culling: Culling,
    place: PaintingPlace,
    subtree: SubtreeCacheData,
    dynamic: DynamicPaintKey,
    target: PlacementInput<'a>,
}

struct PaintedSubtree<'a> {
    id: NodeId,
    own_indices: &'a [usize],
    descendant_ids: Vec<NodeId>,
    inline_components: Vec<(usize, NodeId)>,
    capture: ComponentCapture,
    key: PaintKey,
    items: Arc<[Painted]>,
    place: PaintingPlace,
    collected: Collected,
    culled_outside: Option<Culling>,
}
