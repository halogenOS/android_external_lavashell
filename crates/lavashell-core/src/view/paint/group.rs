// SPDX-License-Identifier: GPL-3.0-only
use crate::animation::{Animatable, Animation, Playing};
use crate::scene::tree::{EdgeStretch, Group, Slot, SlotValue, TranslationAlignment};
use crate::scene::{Affine, DrawCommand, Transform};
use crate::view::View;
use crate::view::moving::GroupMotion;
use crate::view::output::{Canvas, GroupId, GroupSlots, Painted, Scope};
use crate::view::paint::PaintOutput;
use crate::view::scroll_followers::{ScrollFollower, StretchFollower, TransformFollower};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(in crate::view) struct OpenGroup(GroupMotion);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::view) enum Playback {
    InSlot,
    PerFrame,
}

impl Playback {
    pub fn in_slot_if(condition: bool) -> Self {
        if condition {
            Self::InSlot
        } else {
            Self::PerFrame
        }
    }
}

#[derive(Default)]
pub(in crate::view) struct Unwind(Vec<Closing>);

enum Closing {
    Command(Box<DrawCommand>),
    Scope,
    Group(OpenGroup),
}

impl Unwind {
    pub fn push(&mut self, command: DrawCommand) {
        self.0.push(Closing::Command(Box::new(command)));
    }

    pub fn scope(&mut self, canvas: &mut Canvas, scope: Scope) {
        canvas.open_scope(scope);
        self.0.push(Closing::Scope);
    }

    pub fn close(&mut self, group: OpenGroup) {
        self.0.push(Closing::Group(group));
    }
}

impl Extend<DrawCommand> for Unwind {
    fn extend<I: IntoIterator<Item = DrawCommand>>(&mut self, commands: I) {
        self.0.extend(
            commands
                .into_iter()
                .map(|command| Closing::Command(Box::new(command))),
        );
    }
}

impl Playback {
    pub fn playing<T: Animatable>(self, animation: &Animation<T>) -> Option<Rc<Playing<T>>> {
        (self == Self::InSlot)
            .then(|| animation.playing())
            .flatten()
    }

    pub fn slot<T: Animatable, U: SlotValue>(
        self,
        animation: &Animation<T>,
        value: impl Fn(&T) -> U,
        motion: impl FnOnce(&Playing<T>) -> U::Motion,
    ) -> Slot<U> {
        match self.playing(animation) {
            Some(playing) => Slot::Motion(Box::new(motion(&playing))),
            None => Slot::Value(value(&animation.get())),
        }
    }
}

impl View {
    pub(in crate::view) fn open_group(
        &mut self,
        id: GroupId,
        transform: Slot<Affine>,
        opacity: Slot<f64>,
        outer: Transform,
    ) -> OpenGroup {
        self.open_aligned_group(id, transform, opacity, TranslationAlignment::Exact, outer)
    }

    pub(in crate::view) fn open_aligned_group(
        &mut self,
        id: GroupId,
        transform: Slot<Affine>,
        opacity: Slot<f64>,
        translation_alignment: TranslationAlignment,
        outer: Transform,
    ) -> OpenGroup {
        let opened = (self.routing.moving).open(id, outer, &transform, self.motion.now());
        self.push_group(id, transform, opacity, translation_alignment, opened)
    }

    pub(in crate::view) fn open_unapplied_group(
        &mut self,
        id: GroupId,
        transform: Slot<Affine>,
        opacity: Slot<f64>,
        outer: Transform,
    ) -> OpenGroup {
        let opened = (self.routing.moving).open_unapplied(id, outer, &transform);
        self.push_group(id, transform, opacity, TranslationAlignment::Exact, opened)
    }

    fn push_group(
        &mut self,
        id: GroupId,
        transform: Slot<Affine>,
        opacity: Slot<f64>,
        translation_alignment: TranslationAlignment,
        opened: GroupMotion,
    ) -> OpenGroup {
        let group = Group {
            transform,
            opacity,
            clip: None,
            scope: None,
            translation_alignment,
            stretch: None,
        };
        self.painting.canvas.open_group(id, group);
        OpenGroup(opened)
    }

    pub(in crate::view) fn open_rebindable_group(
        &mut self,
        id: GroupId,
        slots: GroupSlots,
        outer: Transform,
    ) -> OpenGroup {
        let now = self.motion.now();
        let opened = (self.routing.moving).follow(id, outer, &slots.transform, now);
        let group = Group {
            transform: slots.transform,
            opacity: slots.opacity,
            clip: None,
            scope: None,
            translation_alignment: TranslationAlignment::Exact,
            stretch: None,
        };
        self.painting.canvas.open_group(id, group);
        OpenGroup(opened)
    }

    pub(in crate::view) fn open_follower(
        &mut self,
        follower: TransformFollower,
        outer: Transform,
    ) -> OpenGroup {
        let now = self.motion.now();
        let opened =
            (self.routing.moving).follow_scroll(follower.group, outer, &follower.painted, now);
        let group = Group {
            transform: follower.painted.clone(),
            opacity: Slot::Value(1.0),
            clip: None,
            scope: None,
            translation_alignment: TranslationAlignment::Pixel,
            stretch: None,
        };
        self.painting.canvas.open_group(follower.group, group);
        self.followers.push(ScrollFollower::Transform(follower));
        OpenGroup(opened)
    }

    pub(in crate::view) fn open_stretch_follower(
        &mut self,
        follower: StretchFollower,
        outer: Transform,
    ) -> OpenGroup {
        let opened =
            (self.routing.moving).follow_stretch(follower.group, outer, follower.painted.as_ref());
        let group = Group {
            transform: Slot::Value(Affine::IDENTITY),
            opacity: Slot::Value(1.0),
            clip: None,
            scope: None,
            translation_alignment: TranslationAlignment::Exact,
            stretch: follower.painted.clone().map(Box::new),
        };
        self.painting.canvas.open_group(follower.group, group);
        self.followers.push(ScrollFollower::Stretch(follower));
        OpenGroup(opened)
    }

    pub(in crate::view) fn open_stretch_group(
        &mut self,
        id: GroupId,
        stretch: Option<EdgeStretch>,
        outer: Transform,
    ) -> OpenGroup {
        let opened = (self.routing.moving).open_stretch(id, outer, stretch);
        let group = Group {
            transform: Slot::Value(Affine::IDENTITY),
            opacity: Slot::Value(1.0),
            clip: None,
            scope: None,
            translation_alignment: TranslationAlignment::Exact,
            stretch: stretch.map(|stretch| Box::new(Slot::Value(stretch))),
        };
        self.painting.canvas.open_group(id, group);
        OpenGroup(opened)
    }

    pub(in crate::view) fn close_group(&mut self, open: OpenGroup) {
        self.routing.moving.close(open.0);
        self.painting.canvas.close();
    }

    pub(in crate::view) fn unwind(&mut self, mut unwind: Unwind) {
        for closing in unwind.0.drain(..).rev() {
            match closing {
                Closing::Command(command) => self.painting.canvas.push(*command),
                Closing::Scope => self.painting.canvas.close(),
                Closing::Group(open) => self.close_group(open),
            }
        }
        self.painting.spare_unwinds.push(unwind);
    }
}

impl PaintOutput {
    pub(in crate::view) fn open_items(&mut self) -> Canvas {
        let owner = self.canvas.owner();
        let outer = std::mem::take(&mut self.canvas);
        self.canvas.set_owner(owner);
        outer
    }
    pub(in crate::view) fn close_items(&mut self, outer: Canvas) -> Vec<Painted> {
        std::mem::replace(&mut self.canvas, outer).finish()
    }
    pub(in crate::view) fn unwinding(&mut self) -> Unwind {
        self.spare_unwinds.pop().unwrap_or_default()
    }
}
