// SPDX-License-Identifier: GPL-3.0-only
use super::View;
use super::moving::Moving;
use super::output::GroupId;
use super::sweep::Sweep;
use crate::geometry::Rect;
use crate::reactive::{Phase, Scope, untracked};
use crate::scene::Affine;
use crate::scene::tree::{Clamp, EdgeStretch, Slot, TransformMotion};
use crate::scroll::{ScrollSlot, ScrollState};
use crate::ui::NodeId;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Default)]
pub(in crate::view) struct FollowedSlots {
    pub transforms: BTreeMap<GroupId, Slot<Affine>>,
    pub stretches: BTreeMap<GroupId, Option<Slot<EdgeStretch>>>,
}

#[derive(Clone)]
pub(super) enum ScrollFollower {
    Transform(TransformFollower),
    Stretch(StretchFollower),
}

#[derive(Clone)]
pub(super) struct TransformFollower {
    pub group: GroupId,
    scroll: ScrollState,
    clamp: Clamp,
    pub component: Option<NodeId>,
    pub painted: Slot<Affine>,
    covers: Option<Sweep>,
}

#[derive(Clone)]
pub(super) struct StretchFollower {
    pub group: GroupId,
    scroll: ScrollState,
    bounds: Rect,
    pub component: Option<NodeId>,
    pub painted: Option<Slot<EdgeStretch>>,
}

impl ScrollFollower {
    pub fn in_component(self, id: NodeId) -> Self {
        match self {
            Self::Transform(follower) => Self::Transform(TransformFollower {
                component: follower.component.or(Some(id)),
                ..follower
            }),
            Self::Stretch(follower) => Self::Stretch(StretchFollower {
                component: follower.component.or(Some(id)),
                ..follower
            }),
        }
    }
}

impl TransformFollower {
    pub fn new(group: GroupId, scroll: ScrollState, clamp: Clamp) -> Self {
        let painted = untracked(|| scroll_slot(&scroll, clamp));
        Self {
            group,
            scroll,
            clamp,
            component: None,
            painted,
            covers: None,
        }
    }

    fn slot(&self) -> Slot<Affine> {
        scroll_slot(&self.scroll, self.clamp)
    }

    fn unsettled(&self, slot: &Slot<Affine>) -> bool {
        self.covers.is_some() && !slot.moves() && *slot != self.painted
    }

    fn shows_culled_children(&self, slot: &Slot<Affine>) -> bool {
        self.covers.is_some_and(|covers| {
            Sweep::of(slot, self.clamp.axis).is_none_or(|sweep| !sweep.within(covers))
        })
    }
}

impl StretchFollower {
    pub fn new(group: GroupId, scroll: ScrollState, bounds: Rect) -> Self {
        let painted = untracked(|| scroll.stretch_slot(bounds));
        Self {
            group,
            scroll,
            bounds,
            component: None,
            painted,
        }
    }

    fn slot(&self) -> Option<Slot<EdgeStretch>> {
        self.scroll.stretch_slot(self.bounds)
    }
}

fn scroll_slot(scroll: &ScrollState, clamp: Clamp) -> Slot<Affine> {
    match scroll.slot_state() {
        ScrollSlot::Moving(playing) => Slot::Motion(Box::new(TransformMotion::Clamp {
            offset: (*playing).clone(),
            clamp,
        })),
        ScrollSlot::Resting(offset) => Slot::Value(clamp.affine(offset)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Presentation {
    New,
    Repeated,
}

#[derive(Clone, Copy)]
pub(super) enum Settling {
    Root,
    Component(NodeId),
}

#[derive(Default)]
pub(super) struct ScrollFollowers {
    groups: Vec<ScrollFollower>,
    scope: Scope,
    slots: FollowedSlots,
    presentation: Option<Duration>,
    unsettled: bool,
}

impl ScrollFollowers {
    pub fn push(&mut self, follower: ScrollFollower) {
        self.groups.push(follower);
    }

    pub fn record_culling(&mut self, group: GroupId, covers: Sweep) {
        let painted = (self.groups.iter_mut()).rfind(|follower| {
            matches!(follower, ScrollFollower::Transform(follower) if follower.group == group)
        });
        if let Some(ScrollFollower::Transform(follower)) = painted {
            follower.covers = Some(covers);
        }
    }

    pub fn clear(&mut self) {
        self.groups.clear();
    }

    pub fn exchange(&mut self, groups: &mut Vec<ScrollFollower>) {
        std::mem::swap(&mut self.groups, groups);
    }

    pub fn peek_presentation(&self, presentation: Duration) -> Presentation {
        if self.presentation == Some(presentation) {
            Presentation::Repeated
        } else {
            Presentation::New
        }
    }

    pub fn record_presentation(&mut self, presentation: Duration) {
        self.presentation = Some(presentation);
    }

    pub fn advance_presentation(&mut self, presentation: Duration) -> Presentation {
        if self.presentation.replace(presentation) == Some(presentation) {
            Presentation::Repeated
        } else {
            Presentation::New
        }
    }

    pub fn settling(&self, presentation: Presentation) -> impl Iterator<Item = Settling> + '_ {
        let presented = presentation == Presentation::New;
        self.groups.iter().filter_map(move |follower| {
            let ScrollFollower::Transform(follower) = follower else {
                return None;
            };
            let slot = untracked(|| follower.slot());
            let last = self.slots.transforms.get(&follower.group);
            let stable = last.is_none_or(|last| last.moves() || presented && *last == slot);
            (follower.shows_culled_children(&slot) || follower.unsettled(&slot) && stable)
                .then_some(match follower.component {
                    Some(id) => Settling::Component(id),
                    None => Settling::Root,
                })
        })
    }

    pub fn has_settling(&self, presentation: Presentation) -> bool {
        self.settling(presentation).next().is_some()
    }

    pub fn shows_culled_children(&self) -> bool {
        self.groups.iter().any(|follower| {
            let ScrollFollower::Transform(follower) = follower else {
                return false;
            };
            let slot = untracked(|| follower.slot());
            follower.shows_culled_children(&slot)
        })
    }

    pub fn needs_repaint(&self) -> bool {
        self.shows_culled_children() || self.unsettled && !self.scope.is_dirty()
    }

    pub fn changed_groups(&self) -> impl Iterator<Item = GroupId> + '_ {
        self.groups.iter().filter_map(|follower| match follower {
            ScrollFollower::Transform(follower) => {
                let slot = untracked(|| follower.slot());
                let last = self.slots.transforms.get(&follower.group);
                (last != Some(&slot)).then_some(follower.group)
            }
            ScrollFollower::Stretch(follower) => {
                let slot = untracked(|| follower.slot());
                let last = self.slots.stretches.get(&follower.group);
                (last != Some(&slot)).then_some(follower.group)
            }
        })
    }

    pub fn refresh(&mut self, moving: &mut Moving) {
        let scope = self.scope.clone();
        let groups = &self.groups;
        let slots = scope.track(Phase::Paint, || {
            let transforms = groups
                .iter()
                .filter_map(|follower| match follower {
                    ScrollFollower::Transform(follower) => Some((follower.group, follower.slot())),
                    ScrollFollower::Stretch(_) => None,
                })
                .collect();
            let stretches = groups
                .iter()
                .filter_map(|follower| match follower {
                    ScrollFollower::Stretch(follower) => Some((follower.group, follower.slot())),
                    ScrollFollower::Transform(_) => None,
                })
                .collect();
            FollowedSlots {
                transforms,
                stretches,
            }
        });
        self.unsettled = (self.groups.iter()).any(|follower| match follower {
            ScrollFollower::Transform(follower) => slots
                .transforms
                .get(&follower.group)
                .is_some_and(|slot| follower.unsettled(slot)),
            ScrollFollower::Stretch(_) => false,
        });
        moving.rebind(&slots);
        self.slots = slots;
    }

    pub fn needs_frame(&self) -> bool {
        self.unsettled || self.scope.is_dirty()
    }

    pub fn has_pending_changes(&self) -> bool {
        self.scope.is_dirty() || self.shows_culled_children()
    }

    pub fn slots(&self) -> &FollowedSlots {
        &self.slots
    }
}

impl Extend<ScrollFollower> for ScrollFollowers {
    fn extend<I: IntoIterator<Item = ScrollFollower>>(&mut self, groups: I) {
        self.groups.extend(groups);
    }
}

impl View {
    pub(super) fn settle_followers(&mut self, presentation: Presentation) {
        let settling: Vec<_> = self.followers.settling(presentation).collect();
        for target in settling {
            match target {
                Settling::Root => self.redraw = true,
                Settling::Component(id) => {
                    let component = self
                        .tree_index
                        .index_of(id)
                        .and_then(|index| self.nodes[index].component.as_ref());
                    if let Some(component) = component {
                        component.scope.invalidate(Phase::Paint);
                    }
                }
            }
        }
    }
}
