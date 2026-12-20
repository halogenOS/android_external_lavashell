// SPDX-License-Identifier: GPL-3.0-only
use super::graft::Reply;
use super::input::InputRouting;
use super::moving::Moving;
use super::output::GroupId;
use super::propagation::{Bubble, Delivery};
use super::{InputEvent, View};
use crate::geometry::{Axis, Point, Rect, Scale};
use crate::platform::{SCROLL_BEHAVIOR, SCROLL_PHYSICS};
use crate::preferences::{MOTION, MotionPreference};
use crate::scene::Transform;
use crate::scene::tree::Clamp;
use crate::scroll::{ScrollDriver, ScrollState, largest_offset};
use crate::ui::{InputKind, Node, NodeId};
use crate::units::{Dp, DpPerSecond};
use crate::view::layout::Layout;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub(super) struct ScrollGeometry {
    pub content: Rect,
    pub scale: Scale,
    pub group: Option<GroupId>,
}

impl ScrollGeometry {
    pub fn placed(self, by: Transform, around: Option<GroupId>) -> Self {
        Self {
            content: by.rect(self.content),
            scale: Scale {
                x: self.scale.x * by.scale.x,
                y: self.scale.y * by.scale.y,
            },
            group: self.group.or(around),
        }
    }

    pub fn shown_content(self, moving: &Moving) -> Rect {
        moving.shown(self.group, self.content)
    }
}

pub(super) fn content_clamp(node: &Node, layout: &Layout) -> Option<Clamp> {
    let axis = node.scroll_axis()?;
    let viewport = axis.length(layout.innermost_layer());
    Some(Clamp {
        min: Dp::ZERO,
        max: largest_offset(viewport, axis.length(layout.content)),
        axis,
        scale: -1.0,
    })
}

fn turned_axes(delta: Point) -> Vec<(Axis, Dp)> {
    (Axis::ALL.into_iter())
        .map(|axis| (axis, axis.coordinate(delta)))
        .filter(|(_, delta)| delta.is_finite() && *delta != Dp::ZERO)
        .collect()
}

#[derive(Default)]
pub(super) struct HeldScrolls(BTreeMap<NodeId, ScrollState>);

impl HeldScrolls {
    pub fn of<'a>(&'a self, node: &'a Node) -> Option<&'a ScrollState> {
        let axis = node.scroll_axis()?;
        (node.scroll_state()).or_else(|| self.0.get(&node.id).filter(|held| held.axis() == axis))
    }

    pub fn holding<'a>(&'a mut self, node: &'a Node) -> Option<&'a ScrollState> {
        let axis = node.scroll_axis()?;
        if let Some(state) = node.scroll_state() {
            return Some(state);
        }
        let held = (self.0.entry(node.id)).or_insert_with(|| ScrollState::new(axis));
        if held.axis() != axis {
            *held = ScrollState::new(axis);
        }
        Some(held)
    }

    pub fn forget(&mut self, gone: &BTreeSet<NodeId>) {
        self.0.retain(|node, _| !gone.contains(node));
    }

    pub fn content_shift(&self, node: &Node, layout: &Layout) -> Point {
        let state = self.of(node);
        content_clamp(node, layout).map_or(Point::default(), |clamp| {
            clamp.translation(state.map_or(Dp::ZERO, ScrollState::unclamped_offset))
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum ScrollStyle {
    Jump,
    Animated,
}

impl View {
    pub(super) fn wheel(
        &mut self,
        at: Point,
        delta: Point,
        input: &InputEvent,
        reply: &mut dyn Reply,
    ) {
        let handled = !turned_axes(delta).is_empty()
            && match self.deliver_at(at, input, InputKind::Scroll) {
                Delivery::Intercepted => true,
                Delivery::Unreached => false,
                Delivery::Bubbling(bubble) => {
                    self.offer_wheel_to_graft(bubble.target(), at, delta, reply)
                        || self.wheel_bubble(&bubble, delta)
                }
            };
        if !handled {
            reply.leave_unhandled();
        }
    }

    pub(super) fn resume_wheel(&mut self, graft: usize, delta: Point) -> bool {
        (self.bubble_above(graft, InputKind::Scroll))
            .is_some_and(|bubble| self.wheel_bubble(&bubble, delta))
    }

    fn wheel_bubble(&mut self, bubble: &Bubble, delta: Point) -> bool {
        let turned: Vec<bool> = (turned_axes(delta).into_iter())
            .map(|(axis, delta)| self.wheel_along(bubble, axis, delta))
            .collect();
        turned.contains(&true)
    }

    fn wheel_along(&mut self, bubble: &Bubble, axis: Axis, delta: Dp) -> bool {
        for index in bubble.nodes() {
            let node = &self.nodes[index];
            if let Some(action) = node.wheel_handler(axis).cloned() {
                action.borrow_mut()(delta);
                self.redraw = true;
                return true;
            }
            if (node.scroll_axis())
                .is_some_and(|scrolled| self.routing.wheel_scrolls(axis, scrolled))
            {
                if let Some(state) = self.scrolls.of(node) {
                    state.scroll_by(delta);
                }
                return true;
            }
        }
        false
    }

    pub(super) fn scroll_state(&self, index: usize) -> Option<&ScrollState> {
        self.scrolls.of(&self.nodes[index])
    }

    pub(super) fn scroll_node_to(&mut self, index: usize, target: Dp) {
        if !target.is_finite() {
            return;
        }
        let Some(maximum) = self.scroll_maximum(index) else {
            return;
        };
        if let Some(state) = self.scroll_state(index) {
            state.jump_to(target.clamp(Dp::ZERO, maximum));
        }
    }

    pub(super) fn scroll_viewport(&self, index: usize) -> Option<Dp> {
        let axis = self.nodes[index].scroll_axis()?;
        let geometry = self.painting.scroll_geometry.get(&self.nodes[index].id)?;
        Some(axis.length(geometry.content.size()) / self.content_scale(index)?)
    }

    fn content_scale(&self, index: usize) -> Option<f64> {
        let axis = self.nodes[index].scroll_axis()?;
        let geometry = self.painting.scroll_geometry.get(&self.nodes[index].id)?;
        Some(axis.factor(geometry.scale)).filter(|scale| *scale > 0.0)
    }

    pub(super) fn scroll_maximum(&self, index: usize) -> Option<Dp> {
        let axis = self.nodes[index].scroll_axis()?;
        let content = axis.length(self.layout[index].content);
        Some(largest_offset(self.scroll_viewport(index)?, content))
    }

    pub(super) fn scroll_node_by(&mut self, index: usize, delta: Dp, style: ScrollStyle) {
        let Some(maximum) = self.scroll_maximum(index).filter(|_| delta.is_finite()) else {
            return;
        };
        let Some(state) = self.scroll_state(index) else {
            return;
        };
        match style {
            ScrollStyle::Jump => {
                state.jump_to((state.peek_offset() + delta).clamp(Dp::ZERO, maximum));
            }
            ScrollStyle::Animated => state.scroll_by(delta),
        }
    }

    pub(super) fn scroll_node_by_window(&mut self, index: usize, delta: Dp) {
        if let Some(scale) = self.content_scale(index) {
            self.scroll_node_by(index, delta / scale, ScrollStyle::Jump);
        }
    }

    pub(super) fn scroll_moves(&self, index: usize) -> bool {
        self.scroll_state(index).is_some_and(ScrollState::is_moving)
    }

    pub(super) fn drag_scroll(&self, node: NodeId, window_delta: Dp) {
        let driver = self.scroll_driver();
        if let Some((state, scale)) = self.touched_scroll(node) {
            state.drag_by(window_delta / scale, driver);
        }
    }

    pub(super) fn release_scroll(&self, node: NodeId, window_velocity: DpPerSecond) {
        let driver = self.scroll_driver();
        if let Some((state, scale)) = self.touched_scroll(node) {
            state.release(&self.motion, -window_velocity / scale, driver);
        }
    }

    pub(super) fn arrest_scroll(&self, node: NodeId) {
        let driver = self.scroll_driver();
        let index = self.tree_index.index_of(node);
        if let Some(state) = index.and_then(|index| self.scroll_state(index)) {
            state.arrest(driver);
        }
    }

    fn touched_scroll(&self, node: NodeId) -> Option<(&ScrollState, f64)> {
        let index = self.tree_index.index_of(node)?;
        Some((self.scroll_state(index)?, self.content_scale(index)?))
    }

    fn scroll_driver(&self) -> Option<ScrollDriver> {
        if self.root_values.value(&MOTION).get() == MotionPreference::Reduced {
            return None;
        }
        Some(ScrollDriver::new(
            self.root_values.value(&SCROLL_BEHAVIOR).get(),
            self.root_values.value(&SCROLL_PHYSICS).get(),
            self.density.get(),
        ))
    }
}

impl InputRouting {
    fn wheel_scrolls(&self, turned: Axis, scrolled: Axis) -> bool {
        turned == scrolled || self.modifiers.shift && turned == Axis::Vertical
    }
}
