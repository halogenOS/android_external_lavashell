// SPDX-License-Identifier: GPL-3.0-only
mod above;
mod culling;
mod detached;
mod flight;
pub(super) mod graft;
mod group;
mod kind;
pub(super) mod material;
mod modifiers;
mod offscreen;
pub(super) mod opacity;
mod outer_layers;
mod presence;
pub(super) mod scale;
mod scroll;
mod shared;
mod siblings;
mod surfaces;
mod tooltip;

use super::hover_effects::HoverEffectStates;
use super::interaction::StyledAppearance;
use super::output::{Canvas, ComponentSlots, GroupId, GroupSlots, Shown};
use super::parents::ROOT;
use super::retained::ComponentCapture;
use super::scroll::ScrollGeometry;
use super::sweep::Sweep;
use super::{Hit, HitArea, HitClip, PaintedHit, TextMeasurer, View, accessibility};
use crate::geometry::{Point, Rect};
use crate::scene::Transform;
use crate::shape::Corners;
use crate::style::{AnimatedAppearance, ContentColors};
use crate::ui::NodeId;
use crate::view::layout::ShownBounds;
use crate::view::transition::{AnimatedVisual, TextBlend};
pub(super) use above::Above;
pub(super) use culling::Culling;
pub(super) use detached::Detached;
pub(super) use group::{Playback, Unwind};
use kind::KindInput;
use modifiers::{ModifierInput, PaintedModifiers};
pub(super) use outer_layers::{Presented, PresentedLook};
use scroll::Scrolled;
use shared::ComputedVisual;
pub(super) use shared::{PaintingMove, Reprojected, SharedPresence};
pub(super) use siblings::SiblingOrders;
use std::collections::{BTreeMap, BTreeSet};
pub(super) use surfaces::Surfaces;

#[derive(Default)]
pub(super) struct PaintOutput {
    pub canvas: Canvas,
    pub above: Vec<Above>,
    pub flown: BTreeMap<NodeId, Detached>,
    pub shared: Vec<SharedPresence>,
    pub holds_leaving_shared: bool,
    pub computed_shared: Vec<ComputedVisual>,
    pub presented: Vec<(GroupId, GroupSlots)>,
    pub shown: Shown,
    pub spare_unwinds: Vec<Unwind>,
    pub sibling_orders: SiblingOrders,
    pub interaction_visuals: BTreeMap<NodeId, StyledAppearance>,
    pub hover_effects: HoverEffectStates,
    pub hovered_within: BTreeSet<NodeId>,
    pub scroll_windows: BTreeMap<NodeId, Rect>,
    pub scroll_geometry: BTreeMap<NodeId, ScrollGeometry>,
    pub culled: bool,
    pub graft_showing: graft::GraftShowing,
    pub component_slots: ComponentSlots,
    pub captures: Vec<ComponentCapture>,
    pub scroll_cullings: Vec<(GroupId, Option<Sweep>)>,
    pub inline_depth: usize,
    pub capturing_slot: Option<NodeId>,
    pub dirty_canvases: Vec<NodeId>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Source {
    #[default]
    Composition,
    Leaving,
}

#[derive(Clone, Copy)]
pub(super) struct Inherited<'a> {
    pub clips: &'a [HitClip],
    pub content_colors: &'a ContentColors,
    pub source: Source,
    pub composed_parent: usize,
    pub laid_out: Point,
    pub culling: Culling,
}

impl Default for Inherited<'_> {
    fn default() -> Self {
        static NONE: ContentColors = ContentColors::NONE;
        Self {
            clips: &[],
            content_colors: &NONE,
            source: Source::default(),
            composed_parent: ROOT,
            laid_out: Point::default(),
            culling: Culling::Off,
        }
    }
}

impl Inherited<'_> {
    fn for_children(self, index: usize, shift: Point, culling: Culling) -> Self {
        Self {
            culling,
            laid_out: self.laid_out.offset(shift.x, shift.y),
            composed_parent: match self.source {
                Source::Composition => index,
                Source::Leaving => self.composed_parent,
            },
            ..self
        }
    }
}

impl View {
    pub(super) fn paint_inner(
        &mut self,
        index: usize,
        pos: Point,
        origin: Point,
        parent_transform: Transform,
        inherited: Inherited,
        text: &mut impl TextMeasurer,
    ) {
        let (outer, presented) =
            self.open_outer_layers(index, pos, origin, parent_transform, inherited);
        self.paint_presented(index, pos, &presented, inherited, text);
        self.close_outer_layers(outer);
    }

    pub(super) fn paint_presented(
        &mut self,
        index: usize,
        pos: Point,
        presented: &Presented,
        inherited: Inherited,
        text: &mut impl TextMeasurer,
    ) {
        let outer_owner = self.painting.canvas.owner();
        self.painting.canvas.set_owner(Some(self.nodes[index].id));
        let around = self.routing.moving.current;
        let mut opened = self.open_layers(index, pos, presented, inherited);
        let still = self.routing.moving.current == around;
        let inherited = Inherited {
            culling: presented.culling.while_still(still),
            ..inherited
        };
        self.paint_content(index, &mut opened, inherited, text);
        self.unwind(opened.unwind);
        self.painting.canvas.set_owner(outer_owner);
    }

    fn open_layers<'a>(
        &mut self,
        index: usize,
        pos: Point,
        presented: &Presented,
        inherited: Inherited<'a>,
    ) -> Opened<'a> {
        let mut unwind = self.painting.unwinding();
        let interaction = self.interaction_visual(index, inherited);
        let rects = self.laid_out_rects(index, pos);
        let offsets = self.offsets_playback(index, interaction.is_some());
        let surfaces = presented.surfaces;
        let surface = surfaces.rect(rects.target);
        let decorated_surface = surfaces.rect(rects.unmoved);
        let mut transform = presented.transform;
        let mut radius_scale = surfaces.stretch;
        let visual = presented.visual.as_ref();
        let text_blend = visual.and_then(AnimatedVisual::text_blend);
        scale::apply(
            &mut self.painting.canvas,
            self.nodes[index].visual_scale.get(),
            surface,
            &mut transform,
            &mut radius_scale,
            &mut unwind,
        );
        self.layout[index].rect = transform.rect(surface);
        self.layout[index].painted_group = self.routing.moving.current_follower;
        self.layout[index].shown_bounds = None;
        self.painting
            .open_state(surface, interaction.as_ref(), &mut unwind);
        let state_material = Self::state_material(surface, interaction.as_ref(), surfaces.stretch);
        if let Some(material) = state_material {
            material.paint(self.painting.canvas.commands(), &mut unwind);
        }
        let input = ModifierInput {
            transform,
            radius_scale,
            surfaces,
            visual,
            clips: inherited.clips,
            offsets,
        };
        let painted = self.paint_modifiers(index, pos, &input, &mut unwind);
        Opened {
            unwind,
            interaction,
            surfaces,
            decorated_surface,
            painted,
            text_blend,
        }
    }

    fn paint_content(
        &mut self,
        index: usize,
        opened: &mut Opened,
        inherited: Inherited,
        text: &mut impl TextMeasurer,
    ) {
        let id = self.nodes[index].id;
        let decorated_surface = opened.decorated_surface;
        let interaction = opened.interaction.as_ref();
        let (clips, transform) = (&mut opened.painted.clips, opened.painted.transform);
        let groups = std::mem::take(&mut opened.painted.groups);
        let tint = interaction.and_then(|state| state.tint.as_ref());
        self.painting.paint_state_tint(decorated_surface, tint);
        let s = self.layout[index].innermost_layer();
        let rect = Rect::new(
            opened.painted.pos.x,
            opened.painted.pos.y,
            s.width,
            s.height,
        );
        self.register_hit(index, clips);
        let playback = Playback::in_slot_if(groups.is_empty());
        let scroll = self.scroll_content(index, playback);
        let viewport = opened.surfaces.rect(rect);
        if scroll.is_some() {
            let unwind = &mut opened.unwind;
            self.clip_scope(viewport, Corners::default(), transform, clips, unwind);
        }
        let outer = (!groups.is_empty()).then(|| {
            self.painting.inline_depth += 1;
            self.painting.open_items()
        });
        let painted = self.painted_rect(index, rect, opened.text_blend, text);
        self.layout[index].shown_bounds = Some(ShownBounds {
            rect: self.layout[index].rect,
            group: self.routing.moving.current,
        });
        self.record_scroll_geometry(index, painted, transform);
        if self.accessibility.active {
            self.record_accessibility_geometry(index, painted, transform, clips);
        }
        let pushed = (interaction.and_then(|state| state.content))
            .map(|content| inherited.content_colors.pushed(content));
        let at_rest = opened.painted.offset_at_rest;
        let inside = Inherited {
            clips,
            content_colors: pushed.as_ref().unwrap_or(inherited.content_colors),
            source: inherited.source,
            composed_parent: inherited.composed_parent,
            laid_out: inherited.laid_out.offset(at_rest.x, at_rest.y),
            culling: inherited.culling,
        };
        let input = KindInput {
            bounds: decorated_surface,
            rect: painted,
            transform,
            text_blend: opened.text_blend,
        };
        self.paint_kind(index, input, inside, text);
        let shift = scroll.as_ref().map_or(Point::default(), Scrolled::resting);
        let start = Point::new(rect.x, rect.y);
        let content = scroll.map(|scroll| {
            let culling = self.scroll_culling(index, &scroll, viewport, start, &inside, transform);
            let stretch = self.open_stretch(index, viewport, transform, playback);
            let open = self.open_content(index, scroll, transform);
            (stretch, open, culling)
        });
        let inner = content
            .as_ref()
            .map_or(transform, |(_, (_, inner), _)| *inner);
        if let Some((_, _, culling)) = content.as_ref() {
            let inherited = inside.for_children(index, shift, culling.content.shown_from(inner));
            self.paint_scrolled_children(index, start, inner, inherited, culling.covers, text);
        } else {
            let inherited = inside.for_children(index, shift, inside.culling);
            self.paint_children(index, start, inner, inherited, text);
        }
        self.paint_flights_around(index, inner);
        if let Some((stretch, (open, _), _)) = content {
            self.close_group(open);
            if let Some(stretch) = stretch {
                self.close_group(stretch);
            }
        }
        if let Some(outer) = outer {
            let content = self.painting.close_items(outer);
            self.painting.inline_depth -= 1;
            self.paint_groups(index, groups, transform, content);
        }
        let overlay = interaction.and_then(|state| state.overlay.as_ref());
        self.painting.paint_state_tint(decorated_surface, overlay);
        self.paint_hover_effects(index, decorated_surface, inherited);
        if self.is_focused(id) && self.focus_shows_on(index) {
            self.paint_focus_ring(index, decorated_surface, interaction);
        }
        if self.shows_focus_within(index) {
            self.paint_focus_within(index, decorated_surface);
        }
        self.painting
            .paint_state_outline(decorated_surface, interaction);
    }

    fn record_scroll_geometry(&mut self, index: usize, rect: Rect, transform: Transform) {
        if self.nodes[index].scroll_axis().is_none() {
            return;
        }
        let geometry = ScrollGeometry {
            content: transform.rect(rect),
            scale: transform.scale,
            group: self.routing.moving.current,
        };
        let _geometry_of_the_previous_frame = self
            .painting
            .scroll_geometry
            .insert(self.nodes[index].id, geometry);
    }

    fn record_accessibility_geometry(
        &mut self,
        index: usize,
        rect: Rect,
        transform: Transform,
        clips: &[HitClip],
    ) {
        let id = self.nodes[index].id;
        let group = self.routing.moving.current;
        let defer_clips = self
            .routing
            .moving
            .defers_clips(group, self.accessibility.text_geometry);
        let geometry = accessibility::SemanticGeometry::new(
            self.layout[index].rect,
            transform.rect(rect),
            transform.scale,
            clips,
            group,
            defer_clips,
        );
        let _geometry_of_the_previous_frame = self.accessibility.geometry.insert(id, geometry);
    }

    fn offsets_playback(&self, index: usize, interactive_look: bool) -> Playback {
        let node = &self.nodes[index];
        let decorated = interactive_look
            || node.interaction.focus.is_some() && self.is_focused(node.id)
            || node.focus_within.is_some();
        Playback::in_slot_if(node.transition.is_none() && !decorated && !self.is_island(index))
    }
}

struct Opened<'a> {
    unwind: Unwind,
    interaction: Option<AnimatedAppearance>,
    surfaces: Surfaces,
    decorated_surface: Rect,
    painted: PaintedModifiers<'a>,
    text_blend: Option<TextBlend>,
}

impl View {
    fn register_hit(&mut self, index: usize, clips: &[HitClip]) {
        if self.nodes[index].modal {
            self.shut_off_hits_below_modal();
        }
        let node = &self.nodes[index];
        let rect = self.layout[index].rect;
        let takes_input = node.handles_input() || node.modal;
        if node.enabled && takes_input {
            let area = self.hit_area(rect, clips);
            let mut hit = Hit::new(node, node.focusable && !node.modal, area);
            hit.use_gestures_of(node);
            self.routing.painted_hits.push(PaintedHit::Input(hit));
        }
        if node.enabled && !takes_input && node.uses_interaction_state() {
            let (id, area) = (node.id, self.hit_area(rect, clips));
            (self.routing.painted_hits).push(PaintedHit::HoverTarget { id, area });
        }
        if node.enabled && node.follows_hover() {
            let (id, area) = (node.id, self.hit_area(rect, clips));
            let laid_out = self.layout[index].size;
            (self.routing.painted_hits).push(PaintedHit::HoverFollower { id, area, laid_out });
        }
        if node.enabled
            && !takes_input
            && let Some(cursor) = node.cursor
            && !self.text_selectable(index)
        {
            let (id, area) = (node.id, self.hit_area(rect, clips));
            (self.routing.painted_hits).push(PaintedHit::CursorArea { id, area, cursor });
        }
        if node.enabled && node.tooltip.is_some() {
            let (id, area) = (node.id, self.hit_area(rect, clips));
            (self.routing.painted_hits).push(PaintedHit::Tooltip { id, area });
        }
        if let Some(region) = node.window_region {
            let (id, area) = (node.id, self.hit_area(rect, clips));
            let content = self.layout[index].content_box();
            (self.routing.painted_hits).push(PaintedHit::WindowRegion {
                id,
                area,
                content,
                region,
            });
        }
    }

    fn hit_area(&self, rect: Rect, clips: &[HitClip]) -> HitArea {
        HitArea {
            rect,
            clips: clips.to_vec(),
            group: self.routing.moving.current,
        }
    }

    pub(super) fn is_focused(&self, id: NodeId) -> bool {
        self.window_focused && self.routing.focus.node() == Some(id)
    }

    fn shows_focus_within(&self, index: usize) -> bool {
        if self.nodes[index].focus_within.is_none() || !self.window_focused {
            return false;
        }
        let focused = self
            .routing
            .focus
            .node()
            .and_then(|id| self.tree_index.index_of(id));
        focused.is_some_and(|focused| {
            self.focus_shows_on(focused) && self.parents.ancestry(focused).any(|node| node == index)
        })
    }

    fn paint_focus_ring(&mut self, index: usize, rect: Rect, state: Option<&AnimatedAppearance>) {
        let node = &self.nodes[index];
        let outlined = state.is_some_and(|appearance| appearance.outline.is_some());
        if !outlined && let Some(focus) = &node.interaction.focus {
            self.painting.canvas.push(focus.stroke_around(rect));
        }
    }

    fn paint_focus_within(&mut self, index: usize, rect: Rect) {
        if let Some(border) = &self.nodes[index].focus_within {
            self.painting.canvas.push(border.stroke_around(rect));
        }
    }
}
