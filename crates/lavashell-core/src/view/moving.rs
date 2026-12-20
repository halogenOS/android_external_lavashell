// SPDX-License-Identifier: GPL-3.0-only
use super::output::GroupId;
use super::scroll_followers::FollowedSlots;
use crate::geometry::{Point, Rect};
use crate::scene::tree::{EdgeStretch, Slot};
use crate::scene::{Affine, Transform};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone)]
pub(super) struct MovingGroup {
    id: GroupId,
    parent: Option<GroupId>,
    outer: Transform,
    transform: Slot<Affine>,
    painted: Transform,
    stretch: Option<Slot<EdgeStretch>>,
    follower: bool,
}

fn compose(outer: Affine, inner: Affine) -> Affine {
    match (Transform::try_of(outer), Transform::try_of(inner)) {
        (Some(outer), Some(inner)) => outer.then(inner).affine(),
        _ => outer.then(inner),
    }
}

impl MovingGroup {
    fn delta(&self, at: Affine) -> Affine {
        if at == self.painted.affine() {
            return Affine::IDENTITY;
        }
        let moved = compose(self.outer.affine(), at);
        let undone = compose(moved, self.painted.inverse().affine());
        compose(undone, self.outer.inverse().affine())
    }

    fn rest_affine(&self) -> Affine {
        self.delta(self.transform.end())
    }

    fn shown_at(&self, now: Duration) -> Affine {
        self.delta(self.transform.at(now))
    }

    fn stretch_at(&self, now: Duration) -> Option<EdgeStretch> {
        let stretch = self.stretch.as_ref()?.at(now);
        stretch.is_active().then(|| EdgeStretch {
            bounds: self.outer.rect(stretch.bounds),
            x: stretch.x,
            y: stretch.y,
        })
    }
}

struct StretchCache {
    own_shown: Vec<Affine>,
    shown_stretch: BTreeMap<GroupId, EdgeStretch>,
}

pub(super) struct Moving {
    groups: Vec<MovingGroup>,
    pub current: Option<GroupId>,
    pub current_follower: Option<GroupId>,
    in_follower: bool,
    in_non_follower: bool,
    shown: BTreeMap<GroupId, Affine>,
    follower_shown: BTreeMap<GroupId, Affine>,
    stretch_cache: Option<Box<StretchCache>>,
    around: Affine,
}

impl Default for Moving {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            current: None,
            current_follower: None,
            in_follower: false,
            in_non_follower: false,
            shown: BTreeMap::new(),
            follower_shown: BTreeMap::new(),
            stretch_cache: None,
            around: Affine::IDENTITY,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum GroupMotion {
    Still,
    Moving {
        around: Option<GroupId>,
        around_follower: Option<GroupId>,
    },
}

impl Moving {
    pub fn open(
        &mut self,
        id: GroupId,
        outer: Transform,
        transform: &Slot<Affine>,
        now: Duration,
    ) -> GroupMotion {
        if !transform.moves() {
            return GroupMotion::Still;
        }
        self.follow(id, outer, transform, now)
    }

    pub fn open_unapplied(
        &mut self,
        id: GroupId,
        outer: Transform,
        transform: &Slot<Affine>,
    ) -> GroupMotion {
        if !transform.moves()
            && matches!(transform, Slot::Value(affine) if *affine == Affine::IDENTITY)
        {
            return GroupMotion::Still;
        }
        self.groups.push(MovingGroup {
            id,
            parent: self.current,
            outer,
            transform: transform.clone(),
            painted: Transform::IDENTITY,
            stretch: None,
            follower: false,
        });
        GroupMotion::Moving {
            around: self.current.replace(id),
            around_follower: self.current_follower,
        }
    }

    pub fn open_stretch(
        &mut self,
        id: GroupId,
        outer: Transform,
        stretch: Option<EdgeStretch>,
    ) -> GroupMotion {
        let Some(stretch) = stretch.filter(EdgeStretch::is_active) else {
            return GroupMotion::Still;
        };
        self.groups.push(MovingGroup {
            id,
            parent: self.current,
            outer,
            transform: Slot::Value(Affine::IDENTITY),
            painted: Transform::IDENTITY,
            stretch: Some(Slot::Value(stretch)),
            follower: false,
        });
        GroupMotion::Moving {
            around: self.current.replace(id),
            around_follower: self.current_follower,
        }
    }

    pub fn follow(
        &mut self,
        id: GroupId,
        outer: Transform,
        transform: &Slot<Affine>,
        now: Duration,
    ) -> GroupMotion {
        self.push_group(id, outer, transform, now, false)
    }

    pub fn follow_scroll(
        &mut self,
        id: GroupId,
        outer: Transform,
        transform: &Slot<Affine>,
        now: Duration,
    ) -> GroupMotion {
        self.push_group(id, outer, transform, now, true)
    }

    pub fn follow_stretch(
        &mut self,
        id: GroupId,
        outer: Transform,
        stretch: Option<&Slot<EdgeStretch>>,
    ) -> GroupMotion {
        self.groups.push(MovingGroup {
            id,
            parent: self.current,
            outer,
            transform: Slot::Value(Affine::IDENTITY),
            painted: Transform::IDENTITY,
            stretch: stretch.cloned(),
            follower: true,
        });
        let around = self.current.replace(id);
        let around_follower = self.current_follower.replace(id);
        GroupMotion::Moving {
            around,
            around_follower,
        }
    }

    fn push_group(
        &mut self,
        id: GroupId,
        outer: Transform,
        transform: &Slot<Affine>,
        now: Duration,
        follower: bool,
    ) -> GroupMotion {
        let Some(painted) = Transform::try_of(transform.at(now)) else {
            return GroupMotion::Still;
        };
        self.groups.push(MovingGroup {
            id,
            parent: self.current,
            outer,
            transform: transform.clone(),
            painted,
            stretch: None,
            follower,
        });
        let around = self.current.replace(id);
        let around_follower = if follower {
            self.current_follower.replace(id)
        } else {
            self.current_follower
        };
        GroupMotion::Moving {
            around,
            around_follower,
        }
    }

    pub fn close(&mut self, opened: GroupMotion) {
        if let GroupMotion::Moving {
            around,
            around_follower,
        } = opened
        {
            self.current = around;
            self.current_follower = around_follower;
        }
    }

    pub fn into_groups(self) -> Vec<MovingGroup> {
        self.groups
    }

    pub fn has_active_motion(&self) -> bool {
        self.groups
            .iter()
            .any(|group| group.transform.moves() || group.stretch.as_ref().is_some_and(Slot::moves))
    }

    pub fn inside(&self) -> Self {
        Self {
            around: compose(self.around, self.rest_of(self.current)),
            in_follower: self.in_follower(),
            in_non_follower: self.in_non_follower || self.has_non_follower_in(self.current),
            ..Self::default()
        }
    }

    pub fn in_follower(&self) -> bool {
        self.in_follower || self.current_follower.is_some()
    }

    pub fn defers_clips(&self, group: Option<GroupId>, text_geometry: bool) -> bool {
        self.in_non_follower
            || self.has_non_follower_in(group)
            || text_geometry && (self.in_follower || group.is_some())
    }

    fn has_non_follower_in(&self, mut group: Option<GroupId>) -> bool {
        while let Some(id) = group {
            let Some(entry) = self.groups.iter().rev().find(|entry| entry.id == id) else {
                return false;
            };
            if !entry.follower {
                return true;
            }
            group = entry.parent;
        }
        false
    }

    pub fn at_rest(&self, transform: Transform) -> Transform {
        self.at_rest_in(None, transform)
    }

    pub fn at_rest_in(&self, group: Option<GroupId>, transform: Transform) -> Transform {
        let rest = compose(self.around, self.rest_of(group.or(self.current)));
        Transform::try_of(rest)
            .unwrap_or(Transform::IDENTITY)
            .then(transform)
    }

    fn rest_of(&self, group: Option<GroupId>) -> Affine {
        let mut rest = Affine::IDENTITY;
        let mut wanted = group;
        for group in self.groups.iter().rev() {
            if wanted == Some(group.id) {
                rest = compose(group.rest_affine(), rest);
                wanted = group.parent;
            }
        }
        rest
    }

    pub fn place(&mut self, groups: &[MovingGroup], moved: Transform) {
        let around = self.current;
        self.groups.extend(groups.iter().map(|group| MovingGroup {
            parent: group.parent.or(around),
            outer: moved.then(group.outer),
            ..group.clone()
        }));
    }

    pub fn adopt(&mut self, inside: Self) {
        let around = self.current;
        self.groups
            .extend(inside.groups.into_iter().map(|group| MovingGroup {
                parent: group.parent.or(around),
                ..group
            }));
    }

    pub fn rebind(&mut self, slots: &FollowedSlots) {
        for group in &mut self.groups {
            if let Some(slot) = slots.transforms.get(&group.id) {
                group.transform = slot.clone();
            }
            if let Some(stretch) = slots.stretches.get(&group.id) {
                group.stretch = stretch.clone();
            }
        }
    }

    pub fn rebind_group(&mut self, id: GroupId, slot: &Slot<Affine>) {
        for group in self.groups.iter_mut().filter(|group| group.id == id) {
            group.transform = slot.clone();
        }
    }

    pub fn present(&mut self, now: Duration) {
        self.shown.clear();
        self.follower_shown.clear();
        let has_stretch = self.groups.iter().any(|group| group.stretch.is_some());
        let mut own_shown = if has_stretch {
            Vec::with_capacity(self.groups.len())
        } else {
            Vec::new()
        };
        let mut shown_stretch = BTreeMap::new();
        for group in &self.groups {
            let parent = (group.parent).map_or(Affine::IDENTITY, |parent| self.shown[&parent]);
            let shown = group.shown_at(now);
            if has_stretch {
                own_shown.push(shown);
            }
            let _none_after_the_clear = self.shown.insert(group.id, compose(parent, shown));
            let parent_follower =
                (group.parent).map_or(Affine::IDENTITY, |parent| self.follower_shown[&parent]);
            let own_follower = if group.follower {
                shown
            } else {
                Affine::IDENTITY
            };
            let _none_after_the_clear = self
                .follower_shown
                .insert(group.id, compose(parent_follower, own_follower));
            if let Some(stretch) = group.stretch_at(now) {
                let _none_after_the_clear = shown_stretch.insert(group.id, stretch);
            }
        }
        self.stretch_cache = (!shown_stretch.is_empty()).then(|| {
            Box::new(StretchCache {
                own_shown,
                shown_stretch,
            })
        });
    }

    fn chain_of(&self, mut group: Option<GroupId>) -> Vec<usize> {
        let mut chain = Vec::new();
        while let Some(id) = group {
            let Some((index, entry)) = self
                .groups
                .iter()
                .enumerate()
                .rev()
                .find(|(_, entry)| entry.id == id)
            else {
                break;
            };
            chain.push(index);
            group = entry.parent;
        }
        chain
    }

    pub fn painted(&self, group: Option<GroupId>, at: Point) -> Point {
        let Some(cache) = self.stretch_cache.as_deref() else {
            let Some(shown) = self.map(group) else {
                return at;
            };
            if shown == Affine::IDENTITY {
                return at;
            }
            return shown.inverse().map_or(at, |inverse| inverse.map_point(at));
        };
        let chain = self.chain_of(group);
        let mut point = at;
        for &index in chain.iter().rev() {
            let id = self.groups[index].id;
            if let Some(stretch) = cache.shown_stretch.get(&id) {
                point = stretch.map_screen_to_content(point);
            }
            if let Some(&delta) = cache.own_shown.get(index)
                && delta != Affine::IDENTITY
            {
                let Some(inverse) = delta.inverse() else {
                    return at;
                };
                point = inverse.map_point(point);
            }
        }
        point
    }

    pub fn shown(&self, group: Option<GroupId>, rect: Rect) -> Rect {
        let Some(cache) = self.stretch_cache.as_deref() else {
            let Some(shown) = self.map(group) else {
                return rect;
            };
            if shown == Affine::IDENTITY {
                return rect;
            }
            return shown.map_rect(rect);
        };
        let chain = self.chain_of(group);
        let mut rect = rect;
        for &index in &chain {
            if let Some(&delta) = cache.own_shown.get(index)
                && delta != Affine::IDENTITY
            {
                rect = delta.map_rect(rect);
            }
            let id = self.groups[index].id;
            if let Some(stretch) = cache.shown_stretch.get(&id) {
                rect = stretch.map_content_rect_to_screen(rect);
            }
        }
        rect
    }

    pub fn shown_follower(&self, group: Option<GroupId>, rect: Rect) -> Rect {
        let Some(cache) = self.stretch_cache.as_deref() else {
            let Some(shown) = group.and_then(|group| self.follower_shown.get(&group).copied())
            else {
                return rect;
            };
            if shown == Affine::IDENTITY {
                return rect;
            }
            return shown.map_rect(rect);
        };
        let chain = self.chain_of(group);
        let mut rect = rect;
        for &index in &chain {
            let entry = &self.groups[index];
            if !entry.follower {
                continue;
            }
            if let Some(&delta) = cache.own_shown.get(index)
                && delta != Affine::IDENTITY
            {
                rect = delta.map_rect(rect);
            }
            if let Some(stretch) = cache.shown_stretch.get(&entry.id) {
                rect = stretch.map_content_rect_to_screen(rect);
            }
        }
        rect
    }

    pub fn is_within(&self, mut group: Option<GroupId>, ancestor: GroupId) -> bool {
        while let Some(id) = group {
            if id == ancestor {
                return true;
            }
            group = (self.groups.iter().rev())
                .find(|entry| entry.id == id)
                .and_then(|entry| entry.parent);
        }
        false
    }

    pub fn rested(&self, group: Option<GroupId>, rect: Rect) -> Rect {
        let transform = compose(self.around, self.rest_of(group));
        if transform == Affine::IDENTITY {
            return rect;
        }
        transform.map_rect(rect)
    }

    fn map(&self, group: Option<GroupId>) -> Option<Affine> {
        group.and_then(|group| self.shown.get(&group).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::{Animatable, MotionSpec, Playing, Program, Timing, Tween, Vector};
    use crate::geometry::{Axis, Viewport};
    use crate::scene::tree::{TransformMotion, damp_stretch};
    use crate::test_error::{Required, TestResult};
    use crate::ui::NodeId;
    use crate::units::{Dp, DpExt};

    #[test]
    fn input_maps_through_the_inverse_while_a_group_slot_rotates() -> TestResult {
        let turn = Affine::rotate(std::f64::consts::FRAC_PI_2);
        let program = Program::Target {
            from: Affine::IDENTITY.vector()?,
            to: turn.vector()?,
            velocity: Vector::try_new([0.0; 6])?,
            spec: MotionSpec::Tween(Tween::new(Duration::from_millis(100))),
            step: Affine::visible_step(Viewport::default().pixel()),
        };
        let timing = Timing::from_start(Duration::ZERO);
        let playing = Playing::new(turn, program, timing)?;
        let slot = Slot::Motion(Box::new(TransformMotion::Affine(playing)));
        let group = GroupId::Content(NodeId(1));
        let mut moving = Moving::default();
        let opened = moving.follow(group, Transform::IDENTITY, &slot, Duration::ZERO);
        moving.close(opened);
        let at_half = Duration::from_millis(50);
        moving.present(at_half);
        let at = Point::new(Dp::new(10.0), Dp::new(20.0));
        let expected = slot
            .at(at_half)
            .inverse()
            .required("half-turn affine is invertible")?
            .map_point(at);
        assert_eq!(moving.painted(Some(group), at), expected);
        Ok(())
    }

    #[test]
    fn input_falls_back_to_painted_point_when_a_group_transform_is_singular() {
        let slot = Slot::Value(Affine::scale(0.0, 0.0));
        let group = GroupId::Content(NodeId(1));
        let mut moving = Moving::default();
        let opened = moving.open_unapplied(group, Transform::IDENTITY, &slot);
        moving.close(opened);
        moving.present(Duration::ZERO);
        let at = Point::new(Dp::new(10.0), Dp::new(20.0));
        assert_eq!(moving.painted(Some(group), at), at);
    }

    #[test]
    fn stretch_group_maps_hit_points_and_shown_bounds_with_exact_hwui_formulas() {
        let bounds = Rect::new(0.dp(), 0.dp(), 100.dp(), 100.dp());
        let stretch = EdgeStretch::along(bounds, Axis::Vertical, damp_stretch(1.0));
        let stretch_id = GroupId::Stretch(NodeId(1));
        let content_id = GroupId::Content(NodeId(1));
        let mut moving = Moving::default();
        let stretch_open =
            moving.follow_stretch(stretch_id, Transform::IDENTITY, Some(&Slot::Value(stretch)));
        let content_open = moving.follow_scroll(
            content_id,
            Transform::IDENTITY,
            &Slot::Value(Affine::IDENTITY),
            Duration::ZERO,
        );
        moving.close(content_open);
        moving.close(stretch_open);
        moving.present(Duration::ZERO);

        let row = Rect::new(0.dp(), 0.dp(), 100.dp(), 40.dp());
        let shown = moving.shown(Some(content_id), row);
        assert_eq!(shown, stretch.map_content_rect_to_screen(row));
        assert!(shown.height > 41.dp());
        let hit = Point::new(50.dp(), 41.dp());
        let mapped = moving.painted(Some(content_id), hit);
        assert!(mapped.y < 40.dp());
        assert_eq!(mapped, stretch.map_screen_to_content(hit));
    }
}
