// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::color::{HuePath, InterpolationSpace, WorkingColor, WorkingPixel, interpolate_colors};
use crate::geometry::VectorPoint;
use crate::scalar::{
    FiniteScalar, NonNegativeScalar, PositiveScalar, UnitInterval, canonical_bits,
};
use lavashell_enum_values::enum_with_values;
use lavashell_ids::FastHasher;
use std::f64::consts::TAU;
use std::hash::{Hash, Hasher};
use std::iter;
use std::sync::{Arc, OnceLock};

mod collapsed;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum GradientExtend {
        Clamp,
        Repeat,
        Mirror,
        Decal,
    }

    pub const ALL;
}

impl GradientExtend {
    fn apply(self, t: f64) -> Option<f64> {
        match self {
            Self::Clamp => Some(t.clamp(0.0, 1.0)),
            Self::Repeat => Some(t.rem_euclid(1.0)),
            Self::Mirror => {
                let folded = t.rem_euclid(2.0);
                Some(if folded <= 1.0 { folded } else { 2.0 - folded })
            }
            Self::Decal => (0.0..=1.0).contains(&t).then_some(t),
        }
    }
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum SweepDirection {
        Clockwise,
        Counterclockwise,
    }

    pub const ALL;
}

impl SweepDirection {
    fn turned(self, from: f64, to: f64) -> f64 {
        match self {
            Self::Clockwise => (to - from).rem_euclid(TAU),
            Self::Counterclockwise => (from - to).rem_euclid(TAU),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CanonicalGradientStop {
    position_bits: u64,
    rgba_bits: [u64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    position: UnitInterval,
    color: WorkingColor,
}

impl GradientStop {
    #[must_use]
    pub const fn new(position: UnitInterval, color: WorkingColor) -> Self {
        Self { position, color }
    }

    #[must_use]
    pub const fn position(self) -> UnitInterval {
        self.position
    }

    #[must_use]
    pub const fn color(self) -> WorkingColor {
        self.color
    }

    pub(crate) fn canonical_key(self) -> CanonicalGradientStop {
        let [red, green, blue] = self.color.rgb().channels();
        CanonicalGradientStop {
            position_bits: canonical_bits(self.position.get()),
            rgba_bits: [red, green, blue, self.color.alpha().get()].map(canonical_bits),
        }
    }
}

const fn interpolation_cache_slot(interpolation: InterpolationSpace) -> usize {
    match interpolation {
        InterpolationSpace::LinearRec2020 => 0,
        InterpolationSpace::Srgb => 1,
        InterpolationSpace::Oklab => 2,
        InterpolationSpace::Oklch(HuePath::Shorter) => 3,
        InterpolationSpace::Oklch(HuePath::Longer) => 4,
        InterpolationSpace::Oklch(HuePath::Increasing) => 5,
        InterpolationSpace::Oklch(HuePath::Decreasing) => 6,
    }
}

#[derive(Debug, Default)]
struct SrgbGamutCache([OnceLock<bool>; InterpolationSpace::ALL.len()]);

impl Clone for SrgbGamutCache {
    fn clone(&self) -> Self {
        Self(std::array::from_fn(|index| {
            self.0[index]
                .get()
                .copied()
                .map_or_else(OnceLock::new, OnceLock::from)
        }))
    }
}

#[derive(Debug, Default)]
struct CanonicalStopsCache(OnceLock<Arc<[CanonicalGradientStop]>>);

impl Clone for CanonicalStopsCache {
    fn clone(&self) -> Self {
        Self(
            self.0
                .get()
                .map(Arc::clone)
                .map_or_else(OnceLock::new, OnceLock::from),
        )
    }
}

#[derive(Clone, Debug)]
pub struct GradientStops {
    first: GradientStop,
    rest: Vec<GradientStop>,
    all_in_srgb_gamut: bool,
    all_opaque: bool,
    content_hash: u64,
    srgb_gamut: SrgbGamutCache,
    canonical_stops: CanonicalStopsCache,
}

impl PartialEq for GradientStops {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            first,
            rest,
            all_in_srgb_gamut: _derived_from_stops_gamut,
            all_opaque: _derived_from_stops_alpha,
            content_hash,
            srgb_gamut: _derived_gamut_cache,
            canonical_stops: _derived_canonical_stops,
        } = self;
        *content_hash == other.content_hash
            && first.canonical_key() == other.first.canonical_key()
            && rest.len() == other.rest.len()
            && (rest.iter())
                .zip(&other.rest)
                .all(|(left, right)| left.canonical_key() == right.canonical_key())
    }
}

impl Eq for GradientStops {}

impl Hash for GradientStops {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.content_hash);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ValidatedSrgbStops<'stops> {
    stops: &'stops GradientStops,
}

impl<'stops> ValidatedSrgbStops<'stops> {
    #[must_use]
    pub const fn stops(self) -> &'stops GradientStops {
        self.stops
    }

    #[must_use]
    pub fn stays_in_srgb_gamut(self, interpolation: InterpolationSpace) -> bool {
        let slot = interpolation_cache_slot(interpolation);
        *self.stops.srgb_gamut.0[slot].get_or_init(|| match interpolation {
            InterpolationSpace::LinearRec2020 | InterpolationSpace::Srgb => true,
            InterpolationSpace::Oklab | InterpolationSpace::Oklch(_) => {
                self.compute_stays_in_srgb_gamut(interpolation)
            }
        })
    }

    fn compute_stays_in_srgb_gamut(self, interpolation: InterpolationSpace) -> bool {
        const INTERVAL_SAMPLES: u32 = 32;
        let mut previous = self.stops.first;
        for next in &self.stops.rest {
            let start = previous.position.get();
            let span = next.position.get() - start;
            if span > 0.0 {
                for step in 1..INTERVAL_SAMPLES {
                    let fraction = f64::from(step) / f64::from(INTERVAL_SAMPLES);
                    let t = start + span * fraction;
                    if self
                        .stops
                        .color_at(t, interpolation)
                        .to_clamped_srgb_channels()
                        .is_none()
                    {
                        return false;
                    }
                }
            }
            previous = *next;
        }
        true
    }
}

impl GradientStops {
    pub fn new(first: GradientStop, rest: Vec<GradientStop>) -> Result<Self, DrawError> {
        let mut previous = first.position;
        let mut all_in_srgb_gamut = first.color.to_srgb_premultiplied().is_some();
        let mut all_opaque = first.color.alpha() == UnitInterval::ONE;
        let mut hasher = FastHasher::new();
        first.canonical_key().hash(&mut hasher);
        for stop in &rest {
            if stop.position < previous {
                return Err(DrawError::UnsortedGradientStops);
            }
            previous = stop.position;
            all_in_srgb_gamut &= stop.color.to_srgb_premultiplied().is_some();
            all_opaque &= stop.color.alpha() == UnitInterval::ONE;
            stop.canonical_key().hash(&mut hasher);
        }
        Ok(Self {
            first,
            rest,
            all_in_srgb_gamut,
            all_opaque,
            content_hash: hasher.finish(),
            srgb_gamut: SrgbGamutCache::default(),
            canonical_stops: CanonicalStopsCache::default(),
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = GradientStop> + '_ {
        iter::once(self.first).chain(self.rest.iter().copied())
    }

    pub(crate) const fn has_multiple_stops(&self) -> bool {
        !self.rest.is_empty()
    }

    pub(crate) const fn content_hash(&self) -> u64 {
        self.content_hash
    }

    pub(crate) fn canonical_stops(&self) -> Arc<[CanonicalGradientStop]> {
        Arc::clone(
            self.canonical_stops
                .0
                .get_or_init(|| self.iter().map(GradientStop::canonical_key).collect()),
        )
    }

    fn around(&self, t: f64) -> (GradientStop, Option<GradientStop>) {
        let passed = self.rest.partition_point(|stop| stop.position.get() <= t);
        let (before, after) = self.rest.split_at(passed);
        (
            *before.last().unwrap_or(&self.first),
            after.first().copied(),
        )
    }

    #[must_use]
    pub const fn all_in_srgb_gamut(&self) -> bool {
        self.all_in_srgb_gamut
    }

    #[must_use]
    pub fn validate_srgb(&self) -> Option<ValidatedSrgbStops<'_>> {
        self.all_in_srgb_gamut
            .then_some(ValidatedSrgbStops { stops: self })
    }

    #[must_use]
    pub const fn all_opaque(&self) -> bool {
        self.all_opaque
    }

    #[must_use]
    pub fn stays_in_srgb_gamut(&self, interpolation: InterpolationSpace) -> bool {
        (self.validate_srgb()).is_some_and(|validated| validated.stays_in_srgb_gamut(interpolation))
    }

    pub(crate) fn color_at(&self, t: f64, interpolation: InterpolationSpace) -> WorkingPixel {
        match self.around(t) {
            (before, Some(next)) => interpolate_colors(
                before.color,
                next.color,
                (t - before.position.get()) / (next.position.get() - before.position.get()),
                interpolation,
            ),
            (only, None) => only.color.to_premultiplied(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    Linear {
        start: VectorPoint,
        end: VectorPoint,
    },
    Radial {
        center: VectorPoint,
        radius: PositiveScalar,
    },
    Sweep {
        center: VectorPoint,
        start_angle: FiniteScalar,
        span: PositiveScalar,
        direction: SweepDirection,
    },
    TwoPointConical {
        start_center: VectorPoint,
        start_radius: NonNegativeScalar,
        end_center: VectorPoint,
        end_radius: NonNegativeScalar,
    },
}

impl GradientKind {
    fn check(self) -> Result<Self, DrawError> {
        match self {
            Self::Linear { start, end } => {
                let (dx, dy) = (end.x() - start.x(), end.y() - start.y());
                let squared_length = dx * dx + dy * dy;
                if squared_length.is_normal() {
                    Ok(self)
                } else {
                    Err(DrawError::CoincidentLinearGradientEnds)
                }
            }
            Self::TwoPointConical {
                start_center,
                start_radius,
                end_center,
                end_radius,
            } if start_center == end_center && start_radius == end_radius => {
                Err(DrawError::IdenticalConicalGradientCircles)
            }
            Self::Radial { .. } | Self::Sweep { .. } | Self::TwoPointConical { .. } => Ok(self),
        }
    }

    fn parameter_at(self, x: f64, y: f64) -> Option<f64> {
        match self {
            Self::Linear { start, end } => {
                let (dx, dy) = (end.x() - start.x(), end.y() - start.y());
                Some(((x - start.x()) * dx + (y - start.y()) * dy) / (dx * dx + dy * dy))
            }
            Self::Radial { center, radius } => {
                Some(libm::hypot(x - center.x(), y - center.y()) / radius.get())
            }
            Self::Sweep {
                center,
                start_angle,
                span,
                direction,
            } => {
                let angle = libm::atan2(y - center.y(), x - center.x());
                Some(direction.turned(start_angle.get(), angle) / span.get())
            }
            Self::TwoPointConical {
                start_center,
                start_radius,
                end_center,
                end_radius,
            } => conical_parameter(
                (x - start_center.x(), y - start_center.y()),
                (
                    end_center.x() - start_center.x(),
                    end_center.y() - start_center.y(),
                ),
                start_radius.get(),
                end_radius.get() - start_radius.get(),
            ),
        }
    }
}

fn conical_parameter(
    (px, py): (f64, f64),
    (dx, dy): (f64, f64),
    start_radius: f64,
    radius_change: f64,
) -> Option<f64> {
    let a = dx * dx + dy * dy - radius_change * radius_change;
    let b = -2.0 * (px * dx + py * dy + start_radius * radius_change);
    let c = px * px + py * py - start_radius * start_radius;
    let drawn = |t: f64| start_radius + t * radius_change >= 0.0;
    if a == 0.0 {
        return (b != 0.0).then(|| -c / b).filter(|&t| drawn(t));
    }
    let discriminant = b * b - 4.0 * a * c;
    if discriminant < 0.0 {
        return None;
    }
    let q = -0.5 * (b + libm::copysign(libm::sqrt(discriminant), b));
    let roots = [q / a, if q == 0.0 { q / a } else { c / q }];
    let (high, low) = (roots[0].max(roots[1]), roots[0].min(roots[1]));
    [high, low].into_iter().find(|&t| drawn(t))
}

#[derive(Clone, Debug, PartialEq)]
pub struct GradientSpec {
    kind: GradientKind,
    stops: GradientStops,
    extend: GradientExtend,
    interpolation: InterpolationSpace,
}

impl GradientSpec {
    pub fn new(
        kind: GradientKind,
        stops: GradientStops,
        extend: GradientExtend,
        interpolation: InterpolationSpace,
    ) -> Result<Self, DrawError> {
        Ok(Self {
            kind: kind.check()?,
            stops,
            extend,
            interpolation,
        })
    }

    #[must_use]
    pub const fn kind(&self) -> GradientKind {
        self.kind
    }

    #[must_use]
    pub const fn stops(&self) -> &GradientStops {
        &self.stops
    }

    #[must_use]
    pub const fn extend(&self) -> GradientExtend {
        self.extend
    }

    #[must_use]
    pub const fn interpolation(&self) -> InterpolationSpace {
        self.interpolation
    }

    #[must_use]
    pub fn evaluate_at(&self, x: f64, y: f64) -> WorkingPixel {
        self.kind
            .parameter_at(x, y)
            .and_then(|t| self.extend.apply(t))
            .map_or(WorkingPixel::TRANSPARENT, |t| self.color_at(t))
    }

    fn color_at(&self, t: f64) -> WorkingPixel {
        self.stops.color_at(t, self.interpolation)
    }
}

#[cfg(test)]
mod tests;
