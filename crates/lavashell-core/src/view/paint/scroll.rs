// SPDX-License-Identifier: GPL-3.0-only
use super::Playback;
use super::group::{OpenGroup, Unwind};
use crate::geometry::{Axis, Point, Rect};
use crate::reactive::untracked;
use crate::scene::tree::{Clamp, Slot, TranslationAlignment};
use crate::scene::{Affine, Transform};
use crate::scroll::ScrollState;
use crate::shape::{Corners, Radius};
use crate::units::Dp;
use crate::view::output::{GroupId, Scope};
use crate::view::scroll::content_clamp;
use crate::view::scroll_followers::{ScrollFollower, TransformFollower};
use crate::view::sweep::Sweep;
use crate::view::{HitClip, View};
use std::borrow::Cow;

pub(super) struct Scrolled {
    slot: ScrolledSlot,
    axis: Axis,
    pub shift: Point,
}

enum ScrolledSlot {
    Painted(Slot<Affine>),
    Follows(TransformFollower),
}

impl Scrolled {
    fn of(group: GroupId, state: &ScrollState, clamp: Clamp, playback: Playback) -> Self {
        if playback == Playback::InSlot {
            let offset = untracked(|| state.unclamped_offset());
            let ScrollFollower::Transform(follower) =
                ScrollFollower::transform(group, state.clone(), clamp)
            else {
                return Self::value(clamp, offset);
            };
            return Self {
                slot: ScrolledSlot::Follows(follower),
                axis: clamp.axis,
                shift: clamp.translation(offset),
            };
        }
        Self::value(clamp, state.unclamped_offset())
    }

    pub fn following(group: GroupId, scroll: &ScrollState, travel: Dp, playback: Playback) -> Self {
        let max = scroll.maximum();
        let clamp = Clamp {
            min: Dp::ZERO,
            max,
            axis: scroll.axis(),
            scale: if max > Dp::ZERO { travel / max } else { 0.0 },
        };
        Self::of(group, scroll, clamp, playback)
    }

    fn value(clamp: Clamp, offset: Dp) -> Self {
        Self {
            slot: ScrolledSlot::Painted(Slot::Value(clamp.affine(offset))),
            axis: clamp.axis,
            shift: clamp.translation(offset),
        }
    }

    fn slot(&self) -> &Slot<Affine> {
        match &self.slot {
            ScrolledSlot::Painted(slot) => slot,
            ScrolledSlot::Follows(follower) => &follower.painted,
        }
    }

    pub fn resting(&self) -> Point {
        self.slot().end().translation
    }

    pub fn sweep(&self) -> Option<Sweep> {
        Sweep::of(self.slot(), self.axis)
    }

    pub fn axis(&self) -> Axis {
        self.axis
    }
}

impl View {
    pub(super) fn open_scrolled(
        &mut self,
        group: GroupId,
        scrolled: Scrolled,
        outer: Transform,
    ) -> OpenGroup {
        match scrolled.slot {
            ScrolledSlot::Painted(slot) => self.open_aligned_group(
                group,
                slot,
                Slot::Value(1.0),
                TranslationAlignment::Pixel,
                outer,
            ),
            ScrolledSlot::Follows(follower) => self.open_follower(follower, outer),
        }
    }

    pub(super) fn scroll_content(&mut self, index: usize, playback: Playback) -> Option<Scrolled> {
        let node = &self.nodes[index];
        let clamp = content_clamp(node, &self.layout[index])?;
        let group = GroupId::Content(node.id);
        let state = self.scroll_state(index).cloned();
        Some(match state {
            Some(state) => Scrolled::of(group, &state, clamp, playback),
            None => Scrolled::value(clamp, Dp::ZERO),
        })
    }

    pub(super) fn open_stretch(
        &mut self,
        index: usize,
        viewport: Rect,
        transform: Transform,
        playback: Playback,
    ) -> Option<OpenGroup> {
        let node = &self.nodes[index];
        let state = self.scroll_state(index)?.clone();
        let group = GroupId::Stretch(node.id);
        match playback {
            Playback::InSlot => {
                let ScrollFollower::Stretch(follower) =
                    ScrollFollower::stretch(group, state, viewport)
                else {
                    return None;
                };
                Some(self.open_stretch_follower(follower, transform))
            }
            Playback::PerFrame => {
                let stretch = state.stretch_value(viewport);
                Some(self.open_stretch_group(group, stretch, transform))
            }
        }
    }

    pub(super) fn clip_scope(
        &mut self,
        rect: Rect,
        corners: Corners<Radius>,
        transform: Transform,
        clips: &mut Cow<'_, [HitClip]>,
        unwind: &mut Unwind,
    ) {
        let clip = HitClip::new(rect, corners, transform);
        clips
            .to_mut()
            .push(clip.in_group(self.routing.moving.current));
        unwind.scope(&mut self.painting.canvas, Scope::clip(rect, corners));
    }

    pub(super) fn open_content(
        &mut self,
        index: usize,
        scrolled: Scrolled,
        transform: Transform,
    ) -> (OpenGroup, Transform) {
        let shift = scrolled.shift;
        let group = GroupId::Content(self.nodes[index].id);
        let open = self.open_scrolled(group, scrolled, transform);
        (open, transform.then(Transform::translation(shift)))
    }
}
