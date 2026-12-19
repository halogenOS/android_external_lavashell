// SPDX-License-Identifier: GPL-3.0-only
use super::{Contender, Effect, Event, Press, Recognizer, Verdict};
use crate::geometry::Rect;
use crate::ui::NodeId;
use crate::units::Dp;
use crate::view::View;
use crate::view::pointers::PointerSample;

struct ActivatingPress {
    node: NodeId,
    bounds: Rect,
}

struct FocusPress {
    node: NodeId,
    bounds: Rect,
}

pub(super) fn activating(view: &View, press: &Press) -> Option<Box<dyn Recognizer>> {
    if !view.routing.node_activates(press.node) {
        return None;
    }
    Some(Box::new(ActivatingPress {
        node: press.node,
        bounds: press_bounds(view, press),
    }))
}

pub(super) fn focusing(view: &View, press: &Press) -> Option<Box<dyn Recognizer>> {
    if !press.innermost {
        return None;
    }
    Some(Box::new(FocusPress {
        node: press.node,
        bounds: press_bounds(view, press),
    }))
}

fn press_bounds(view: &View, press: &Press) -> Rect {
    let at = press.sample.at();
    view.hit_bounds(press.node, at)
        .unwrap_or_else(|| Rect::new(at.x, at.y, Dp::ZERO, Dp::ZERO))
        .outset(press.slop)
}

fn stays_within(bounds: Rect, event: Event) -> Verdict {
    match event {
        Event::Move(sample) if !bounds.contains(sample.at()) => Verdict::Reject,
        _ => Verdict::Wait,
    }
}

impl Recognizer for ActivatingPress {
    fn node(&self) -> NodeId {
        self.node
    }

    fn contender(&self) -> Contender {
        Contender::Activate
    }

    fn offer(&mut self, _: PointerSample, event: Event) -> Verdict {
        stays_within(self.bounds, event)
    }

    fn run(&mut self, _: PointerSample, event: Event) -> Vec<Effect> {
        match event {
            Event::Release { sample, over } if over == Some(self.node) => {
                let (node, at) = (self.node, Some(sample.at()));
                vec![Box::new(move |view: &mut View| {
                    view.activate_node(node, at);
                })]
            }
            _ => Vec::new(),
        }
    }
}

impl Recognizer for FocusPress {
    fn node(&self) -> NodeId {
        self.node
    }

    fn contender(&self) -> Contender {
        Contender::Focus
    }

    fn offer(&mut self, _: PointerSample, event: Event) -> Verdict {
        stays_within(self.bounds, event)
    }

    fn run(&mut self, _: PointerSample, _: Event) -> Vec<Effect> {
        Vec::new()
    }
}
