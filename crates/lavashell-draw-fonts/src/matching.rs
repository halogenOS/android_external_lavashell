// SPDX-License-Identifier: GPL-3.0-only
// https://www.w3.org/TR/css-fonts-4/#font-style-matching
use std::cmp::Ordering;
use std::ops::RangeInclusive;

// https://www.w3.org/TR/css-fonts-4/#font-stretch-prop
const NORMAL_WIDTH: f32 = 100.0;
// https://www.w3.org/TR/css-fonts-4/#font-style-prop
const OBLIQUE_ANGLE: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct FaceWeight(f32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slope {
    #[default]
    Upright,
    Italic,
    Oblique,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FaceStyle {
    pub weight: FaceWeight,
    pub slope: Slope,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Span {
    Fixed(f32),
    Axis { min: f32, max: f32 },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Slopes {
    pub default: Slope,
    pub italic_axis: bool,
    pub slant_axis: Option<Span>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FaceTraits {
    pub weight: Span,
    pub width: Span,
    pub slopes: Slopes,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Closeness {
    width_and_slope: WidthAndSlopeCloseness,
    weight: Distance,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct WidthAndSlopeCloseness {
    width: Distance,
    slope: u8,
}

struct Distance {
    tier: u8,
    gap: f32,
}

impl FaceWeight {
    pub const NORMAL: Self = Self(400.0);
    pub const MEDIUM: Self = Self(500.0);
    pub const BOLD: Self = Self(700.0);

    #[must_use]
    pub const fn new(weight: f32) -> Self {
        Self(weight)
    }

    #[must_use]
    pub const fn value(self) -> f32 {
        self.0
    }
}

impl Default for FaceWeight {
    fn default() -> Self {
        Self::NORMAL
    }
}

impl FaceTraits {
    pub fn closeness(&self, wanted: FaceStyle) -> Closeness {
        Closeness {
            width_and_slope: self.width_and_slope_closeness(wanted.slope),
            weight: weight_distance(self.weight, wanted.weight.value()),
        }
    }

    pub fn width_and_slope_closeness(&self, wanted: Slope) -> WidthAndSlopeCloseness {
        WidthAndSlopeCloseness {
            width: width_distance(self.width),
            slope: self.slopes.rank_for(wanted),
        }
    }

    pub fn weights(&self) -> RangeInclusive<FaceWeight> {
        let (min, max) = self.weight.bounds();
        FaceWeight::new(min)..=FaceWeight::new(max)
    }

    pub fn width_at_normal(&self) -> Option<f32> {
        self.width.variable_value(NORMAL_WIDTH)
    }
}

impl Span {
    fn bounds(self) -> (f32, f32) {
        match self {
            Self::Fixed(value) => (value, value),
            Self::Axis { min, max } => (min, max.max(min)),
        }
    }

    pub fn variable_value(self, wanted: f32) -> Option<f32> {
        let (min, max) = self.bounds();
        matches!(self, Self::Axis { .. }).then(|| wanted.clamp(min, max))
    }
}

impl Slopes {
    pub fn fixed(default: Slope) -> Self {
        Self {
            default,
            italic_axis: false,
            slant_axis: None,
        }
    }

    pub fn closest(&self, wanted: Slope) -> Slope {
        (self.reachable())
            .min_by_key(|slope| slope.rank_for(wanted))
            .unwrap_or(self.default)
    }

    pub fn oblique_slant(&self) -> Option<f32> {
        (self.slant_axis).and_then(|axis| axis.variable_value(-OBLIQUE_ANGLE))
    }

    fn rank_for(&self, wanted: Slope) -> u8 {
        self.closest(wanted).rank_for(wanted)
    }

    fn reachable(&self) -> impl Iterator<Item = Slope> {
        let by_italic_axis = self.italic_axis.then_some([Slope::Italic, Slope::Upright]);
        let by_slant_axis = self.slant_axis.map(|_| [Slope::Oblique, Slope::Upright]);
        ([[self.default; 2]].into_iter())
            .chain(by_italic_axis)
            .chain(by_slant_axis)
            .flatten()
    }
}

impl Slope {
    fn rank_for(self, wanted: Self) -> u8 {
        match (wanted, self) {
            _ if wanted == self => 0,
            (Self::Upright | Self::Italic, Self::Oblique) | (Self::Oblique, Self::Italic) => 1,
            _ => 2,
        }
    }
}

fn width_distance(face: Span) -> Distance {
    let (min, max) = face.bounds();
    if (min..=max).contains(&NORMAL_WIDTH) {
        Distance::EXACT
    } else if max < NORMAL_WIDTH {
        Distance::new(1, NORMAL_WIDTH - max)
    } else {
        Distance::new(2, min - NORMAL_WIDTH)
    }
}

fn weight_distance(face: Span, wanted: f32) -> Distance {
    let (min, max) = face.bounds();
    let normal = FaceWeight::NORMAL.value();
    let medium = FaceWeight::MEDIUM.value();
    if (min..=max).contains(&wanted) {
        Distance::EXACT
    } else if min > wanted {
        let tier = if wanted < normal {
            2
        } else if wanted <= medium && min > medium {
            3
        } else {
            1
        };
        Distance::new(tier, min - wanted)
    } else {
        Distance::new(if wanted < normal { 1 } else { 2 }, wanted - max)
    }
}

impl Distance {
    const EXACT: Self = Self { tier: 0, gap: 0.0 };

    fn new(tier: u8, gap: f32) -> Self {
        Self { tier, gap }
    }
}

impl Ord for Distance {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.tier.cmp(&other.tier)).then(self.gap.total_cmp(&other.gap))
    }
}

impl PartialOrd for Distance {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Distance {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Distance {}

#[cfg(test)]
mod tests;
