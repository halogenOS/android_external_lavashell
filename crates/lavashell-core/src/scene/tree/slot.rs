// SPDX-License-Identifier: GPL-3.0-only
use super::{EdgeStretch, Namespaces, NodeKey, Presence, PresenceMap, Presented, SharedScope};
use crate::animation::{Animatable, Playing};
use crate::geometry::{Axis, Point};
use crate::scene::{Affine, fade_of_opacity};
use crate::shape::RoundedRect;
use crate::units::{Dp, Radians};
use std::collections::BTreeSet;
use std::time::Duration;

#[derive(Clone, PartialEq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(bound(
        serialize = "T: serde::Serialize, T::Motion: serde::Serialize",
        deserialize = "T: serde::Deserialize<'de>, T::Motion: serde::Deserialize<'de>"
    ))
)]
pub enum Slot<T: SlotValue> {
    Value(T),
    Motion(Box<T::Motion>),
}

impl<T: SlotValue> Slot<T> {
    pub fn at(&self, now: Duration) -> T {
        match self {
            Self::Value(value) => value.clone(),
            Self::Motion(motion) => motion.at(now),
        }
    }

    fn next_change(&self, now: Duration) -> Option<Duration> {
        match self {
            Self::Value(_) => None,
            Self::Motion(motion) => motion.next_change(now),
        }
    }

    pub(crate) fn moves(&self) -> bool {
        matches!(self, Self::Motion(_))
    }

    pub(crate) fn end(&self) -> T {
        match self {
            Self::Value(value) => value.clone(),
            Self::Motion(motion) => motion.end(),
        }
    }
}

pub(super) mod sealed {
    pub trait Sealed {}
}

pub trait SlotValue: sealed::Sealed + Clone + PartialEq + 'static {
    type Motion: SlotMotion<Self>;
}

pub trait SlotMotion<T>: sealed::Sealed + Clone + PartialEq {
    fn at(&self, now: Duration) -> T;

    fn end(&self) -> T;

    fn next_change(&self, now: Duration) -> Option<Duration>;
}

impl<T: Animatable> SlotMotion<T> for Playing<T> {
    fn at(&self, now: Duration) -> T {
        Playing::at(self, now)
    }

    fn end(&self) -> T {
        Playing::end(self).clone()
    }

    fn next_change(&self, now: Duration) -> Option<Duration> {
        Playing::next_change(self, now)
    }
}

impl<T: Animatable> sealed::Sealed for Playing<T> {}

impl sealed::Sealed for TransformMotion {}

impl sealed::Sealed for f64 {}

impl sealed::Sealed for RoundedRect {}

impl sealed::Sealed for Affine {}

impl SlotValue for f64 {
    type Motion = Playing<f64>;
}

impl SlotValue for RoundedRect {
    type Motion = Playing<RoundedRect>;
}

impl SlotValue for Affine {
    type Motion = TransformMotion;
}

#[derive(Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TransformMotion {
    Affine(Playing<Affine>),
    Clamp {
        offset: Playing<Dp>,
        clamp: Clamp,
    },
    Presence {
        presence: Playing<(Point, Presence)>,
        map: PresenceMap,
    },
    Rotate {
        angle: Playing<Radians>,
        pivot: Point,
    },
}

impl SlotMotion<Affine> for TransformMotion {
    fn at(&self, now: Duration) -> Affine {
        match self {
            Self::Affine(playing) => playing.at(now),
            Self::Clamp { offset, clamp } => clamp.affine(offset.at(now)),
            Self::Presence { presence, map } => {
                let (position, presence) = presence.at(now);
                map.transform(position, &presence).affine()
            }
            Self::Rotate { angle, pivot } => Affine::rotate_about(*pivot, angle.at(now)),
        }
    }

    fn end(&self) -> Affine {
        match self {
            Self::Affine(playing) => *playing.end(),
            Self::Clamp { offset, clamp } => clamp.affine(*offset.end()),
            Self::Presence { presence, map } => {
                let (position, presence) = presence.end();
                map.transform(*position, presence).affine()
            }
            Self::Rotate { angle, pivot } => Affine::rotate_about(*pivot, *angle.end()),
        }
    }

    fn next_change(&self, now: Duration) -> Option<Duration> {
        match self {
            Self::Affine(playing) => playing.next_change(now),
            Self::Clamp { offset, .. } => offset.next_change(now),
            Self::Presence { presence, .. } => presence.next_change(now),
            Self::Rotate { angle, .. } => angle.next_change(now),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Clamp {
    pub min: Dp,
    pub max: Dp,
    pub axis: Axis,
    pub scale: f64,
}

impl Clamp {
    pub(crate) fn translation(self, offset: Dp) -> Point {
        self.axis
            .vector(offset.max(self.min).min(self.max) * self.scale)
    }

    pub(crate) fn affine(self, offset: Dp) -> Affine {
        Affine::translate(self.translation(offset))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TranslationAlignment {
    #[default]
    Exact,
    Pixel,
}

#[derive(Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Group {
    pub transform: Slot<Affine>,
    pub opacity: Slot<f64>,
    pub clip: Option<Slot<RoundedRect>>,
    pub scope: Option<SharedScope>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub translation_alignment: TranslationAlignment,
    #[cfg_attr(feature = "serde", serde(default))]
    pub stretch: Option<Box<Slot<EdgeStretch>>>,
}

impl Default for Group {
    fn default() -> Self {
        GroupValues::default().into()
    }
}

impl Group {
    pub(super) fn at_ref(&self, now: Duration) -> GroupValuesRef<'_> {
        GroupValuesRef {
            transform: self.transform.at(now),
            opacity: self.opacity.at(now),
            clip: self.clip.as_ref().map(|clip| clip.at(now)),
            scope: self.scope.as_ref(),
            stretch: self.stretch.as_ref().map(|stretch| stretch.at(now)),
        }
    }

    #[must_use]
    pub fn at(&self, now: Duration) -> GroupValues {
        self.at_ref(now).to_owned()
    }

    pub(crate) fn moves(&self) -> bool {
        self.transform.moves()
            || self.opacity.moves()
            || self.clip.as_ref().is_some_and(Slot::moves)
            || self.stretch.as_deref().is_some_and(Slot::moves)
    }

    pub(crate) fn snaps_translation(&self) -> bool {
        self.translation_alignment == TranslationAlignment::Pixel
            || matches!(
                &self.transform,
                Slot::Motion(motion) if matches!(motion.as_ref(), TransformMotion::Clamp { .. })
            )
    }

    fn next_change(&self, now: Duration) -> Option<Duration> {
        let clip = self.clip.as_ref().and_then(|clip| clip.next_change(now));
        let stretch = self
            .stretch
            .as_ref()
            .and_then(|stretch| stretch.next_change(now));
        [
            self.transform.next_change(now),
            self.opacity.next_change(now),
            clip,
            stretch,
        ]
        .into_iter()
        .flatten()
        .min()
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct GroupValuesRef<'a> {
    pub transform: Affine,
    pub opacity: f64,
    pub clip: Option<RoundedRect>,
    pub scope: Option<&'a SharedScope>,
    pub stretch: Option<EdgeStretch>,
}

impl GroupValuesRef<'_> {
    pub(super) fn to_owned(self) -> GroupValues {
        GroupValues {
            transform: self.transform,
            opacity: self.opacity,
            clip: self.clip,
            scope: self.scope.cloned(),
            stretch: self.stretch,
        }
    }
}

impl PartialEq<GroupValues> for GroupValuesRef<'_> {
    fn eq(&self, other: &GroupValues) -> bool {
        let Self {
            transform,
            opacity,
            clip,
            scope,
            stretch,
        } = *self;
        let GroupValues {
            transform: other_transform,
            opacity: other_opacity,
            clip: other_clip,
            scope: other_scope,
            stretch: other_stretch,
        } = other;
        transform == *other_transform
            && PartialEq::eq(&opacity, other_opacity)
            && clip == *other_clip
            && scope == other_scope.as_ref()
            && stretch == *other_stretch
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupValues {
    pub transform: Affine,
    pub opacity: f64,
    pub clip: Option<RoundedRect>,
    pub scope: Option<SharedScope>,
    pub stretch: Option<EdgeStretch>,
}

impl GroupValues {
    #[must_use]
    pub fn fade(&self) -> Option<f64> {
        fade_of_opacity(self.opacity)
    }
}

impl Default for GroupValues {
    fn default() -> Self {
        Self {
            transform: Affine::IDENTITY,
            opacity: 1.0,
            clip: None,
            scope: None,
            stretch: None,
        }
    }
}

impl From<GroupValues> for Group {
    fn from(values: GroupValues) -> Self {
        Self {
            transform: Slot::Value(values.transform),
            opacity: Slot::Value(values.opacity),
            clip: values.clip.map(Slot::Value),
            scope: values.scope,
            translation_alignment: TranslationAlignment::Exact,
            stretch: values.stretch.map(|stretch| Box::new(Slot::Value(stretch))),
        }
    }
}

impl Namespaces {
    pub(super) fn next_change(
        &self,
        moving: &BTreeSet<NodeKey>,
        now: Duration,
    ) -> Option<Duration> {
        (moving.iter())
            .filter_map(|key| self.group(*key)?.next_change(now))
            .min()
    }
}

impl Presented<'_> {
    #[must_use]
    pub fn contains_node(self, key: NodeKey) -> bool {
        self.namespaces.node(key).is_some()
    }
}
