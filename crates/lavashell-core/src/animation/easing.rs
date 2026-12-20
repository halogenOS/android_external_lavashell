// SPDX-License-Identifier: GPL-3.0-only
use super::reach::Reach;
use crate::units::{Finite, Positive};

const CHORD_SLOPE: Finite = Finite::ONE;

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Easing {
    Linear,
    QuartOut,
    Smooth,
    Smoother,
    CubicBezier(CubicBezier),
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(try_from = "Controls")
)]
pub struct CubicBezier {
    x1: Finite,
    y1: Finite,
    x2: Finite,
    y2: Finite,
}

#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
#[serde(rename = "CubicBezier")]
struct Controls {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

#[cfg(feature = "serde")]
impl TryFrom<Controls> for CubicBezier {
    type Error = EasingError;

    fn try_from(Controls { x1, y1, x2, y2 }: Controls) -> Result<Self, EasingError> {
        Self::checked(x1, y1, x2, y2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EasingError {
    #[error("the controls of a cubic Bezier must be finite")]
    NotFinite,
    #[error("the x controls of a cubic Bezier must be within 0 and 1")]
    ControlOutOfRange,
    #[error("a cubic Bezier must not have a vertical tangent")]
    VerticalTangent,
}

impl Easing {
    // https://www.w3.org/TR/2023/CRD-css-easing-1-20230213/#valdef-cubic-bezier-easing-function-ease
    pub const EASE: Self = crate::cubic_bezier!(0.25, 0.1, 0.25, 1.0);

    pub const fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64) -> Result<Self, EasingError> {
        match CubicBezier::checked(x1, y1, x2, y2) {
            Ok(curve) => Ok(Self::CubicBezier(curve)),
            Err(error) => Err(error),
        }
    }

    #[must_use]
    pub fn sample(self, x: Finite) -> (Finite, Finite) {
        let x = x.clamp(Finite::ZERO, Finite::ONE);
        match self {
            Self::Linear => (x, Finite::ONE),
            Self::QuartOut => (1 - (1 - x).powi(4), 4 * (1 - x).powi(3)),
            Self::Smooth => (x * x * (3 - 2 * x), 6 * x * (1 - x)),
            Self::Smoother => (
                x * x * x * (10 + x * (-15 + 6 * x)),
                30 * x * x * (1 - x).powi(2),
            ),
            Self::CubicBezier(curve) => {
                let t = parameter_at(curve.x1, curve.x2, x);
                (unit_cubic(t, curve.y1, curve.y2), curve.slope(t))
            }
        }
    }

    pub(crate) fn reach(self) -> Reach {
        let unit = Reach::between(Finite::ZERO, Finite::ONE);
        match self {
            Self::Linear | Self::QuartOut | Self::Smooth | Self::Smoother => unit,
            Self::CubicBezier(curve) => unit.hull(Reach::between(curve.y1, curve.y2)),
        }
    }
}

pub(crate) struct CurveCut {
    pub easing: Easing,
    pub time: Positive,
    pub slope: Finite,
}

pub(crate) struct CurveSplit {
    pub before: Easing,
    pub after: CubicBezier,
    pub time: Positive,
    pub slope: Finite,
}

impl CubicBezier {
    pub(crate) const fn checked(x1: f64, y1: f64, x2: f64, y2: f64) -> Result<Self, EasingError> {
        let (Ok(x1), Ok(y1), Ok(x2), Ok(y2)) = (
            Finite::try_new(x1),
            Finite::try_new(y1),
            Finite::try_new(x2),
            Finite::try_new(y2),
        ) else {
            return Err(EasingError::NotFinite);
        };
        if x1.get() < 0.0 || x1.get() > 1.0 || x2.get() < 0.0 || x2.get() > 1.0 {
            return Err(EasingError::ControlOutOfRange);
        }
        let curve = Self { x1, y1, x2, y2 };
        if curve.vertical() {
            return Err(EasingError::VerticalTangent);
        }
        Ok(curve)
    }

    const fn vertical(self) -> bool {
        let [x1, y1, x2, y2] = [self.x1.get(), self.y1.get(), self.x2.get(), self.y2.get()];
        let start = x1 == 0.0 && (y1 != 0.0 || (x2 == 0.0 && y2 != 0.0));
        let [x1_from_end, y1_from_end] = [1.0 - x1, 1.0 - y1];
        let [x2_from_end, y2_from_end] = [1.0 - x2, 1.0 - y2];
        let end = x2_from_end == 0.0
            && (y2_from_end != 0.0 || (x1_from_end == 0.0 && y1_from_end != 0.0));
        let halfway = x1_from_end == 0.0 && x2 == 0.0 && (y1_from_end != 0.0 || y2 != 0.0);
        start || end || halfway
    }

    pub(crate) fn until_progress(
        self,
        progress: Positive,
    ) -> Result<Option<CurveCut>, EasingError> {
        let t = parameter_at(self.y1, self.y2, Finite::from(progress));
        let [Ok(time), Ok(reached)] = [
            unit_cubic(t, self.x1, self.x2),
            unit_cubic(t, self.y1, self.y2),
        ]
        .map(|end| Positive::try_new(end.get())) else {
            return Ok(None);
        };
        let between = |from: Finite, to: Finite| from + (to - from) * t;
        let [x1, y1] = [self.x1 * t, self.y1 * t];
        let [x2, y2] = [
            between(x1, between(self.x1, self.x2)),
            between(y1, between(self.y1, self.y2)),
        ];
        let easing = Easing::cubic_bezier(
            (x1 / time).get(),
            (y1 / reached).get(),
            (x2 / time).get(),
            (y2 / reached).get(),
        )?;
        Ok(Some(CurveCut {
            easing,
            time,
            slope: self.slope(t),
        }))
    }

    pub(crate) fn split_at_progress(
        self,
        progress: Positive,
    ) -> Result<Option<CurveSplit>, EasingError> {
        let t = parameter_at(self.y1, self.y2, Finite::from(progress));
        let [Ok(time), Ok(reached)] = [
            unit_cubic(t, self.x1, self.x2),
            unit_cubic(t, self.y1, self.y2),
        ]
        .map(|end| Positive::try_new(end.get())) else {
            return Ok(None);
        };
        let [Ok(rem_time), Ok(rem_reached)] = [
            Positive::try_new((Finite::ONE - Finite::from(time)).get()),
            Positive::try_new((Finite::ONE - Finite::from(reached)).get()),
        ] else {
            return Ok(None);
        };
        let between = |from: Finite, to: Finite| from + (to - from) * t;
        let [q0_x, q0_y] = [self.x1 * t, self.y1 * t];
        let [q1_x, q1_y] = [between(self.x1, self.x2), between(self.y1, self.y2)];
        let [q2_x, q2_y] = [between(self.x2, Finite::ONE), between(self.y2, Finite::ONE)];
        let [r0_x, r0_y] = [between(q0_x, q1_x), between(q0_y, q1_y)];
        let [r1_x, r1_y] = [between(q1_x, q2_x), between(q1_y, q2_y)];
        let before = Easing::cubic_bezier(
            (q0_x / time).get(),
            (q0_y / reached).get(),
            (r0_x / time).get(),
            (r0_y / reached).get(),
        )?;
        let time_f = Finite::from(time);
        let reached_f = Finite::from(reached);
        let after = Self::checked(
            ((r1_x - time_f) / rem_time).get(),
            ((r1_y - reached_f) / rem_reached).get(),
            ((q2_x - time_f) / rem_time).get(),
            ((q2_y - reached_f) / rem_reached).get(),
        )?;
        Ok(Some(CurveSplit {
            before,
            after,
            time,
            slope: self.slope(t),
        }))
    }

    fn slope(self, t: Finite) -> Finite {
        let x = unit_cubic_derivatives(t, self.x1, self.x2);
        let y = unit_cubic_derivatives(t, self.y1, self.y2);
        let rising = |dx: Finite, dy: Finite| if dx < Finite::ZERO { -dy } else { dy };
        (x.into_iter().zip(y))
            .find_map(|(dx, dy)| Some(rising(dx, dy) / Positive::try_new(dx.abs().get()).ok()?))
            .unwrap_or(CHORD_SLOPE)
    }
}

#[macro_export]
macro_rules! cubic_bezier {
    ($x1:expr, $y1:expr, $x2:expr, $y2:expr $(,)?) => {
        $crate::constant!($crate::animation::Easing::cubic_bezier($x1, $y1, $x2, $y2))
    };
}

fn unit_cubic(t: Finite, a: Finite, b: Finite) -> Finite {
    3 * (1 - t).powi(2) * t * a + 3 * (1 - t) * t * t * b + t * t * t
}

fn unit_cubic_derivatives(t: Finite, a: Finite, b: Finite) -> [Finite; 3] {
    let cubic = 3 * a - 3 * b + 1;
    let square = 3 * b - 6 * a;
    [
        3 * a + t * (2 * square + t * 3 * cubic),
        2 * square + t * 6 * cubic,
        6 * cubic,
    ]
}

fn parameter_at(x1: Finite, x2: Finite, x: Finite) -> Finite {
    if x <= Finite::ZERO {
        return Finite::ZERO;
    }
    if x >= Finite::ONE {
        return Finite::ONE;
    }
    let (mut low, mut high) = (Finite::ZERO, Finite::ONE);
    loop {
        let midpoint = (low + high) * crate::constant!(Finite::try_new(0.5));
        if midpoint <= low || midpoint >= high {
            return high;
        }
        if unit_cubic(midpoint, x1, x2) < x {
            low = midpoint;
        } else {
            high = midpoint;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::float_asserts::{assert_f64_eq, assert_f64_within};
    use crate::test_error::TestResult;

    const BISECTION_ROUNDING: f64 = 1e-9;

    #[test]
    fn controls_must_be_finite_and_their_x_within_zero_and_one() {
        assert_eq!(
            Easing::cubic_bezier(f64::NAN, 0.0, 1.0, 1.0),
            Err(EasingError::NotFinite)
        );
        assert_eq!(
            Easing::cubic_bezier(0.5, f64::INFINITY, 0.5, 1.0),
            Err(EasingError::NotFinite)
        );
        assert_eq!(
            Easing::cubic_bezier(0.5, 0.0, 1.5, 1.0),
            Err(EasingError::ControlOutOfRange)
        );
        assert!(Easing::cubic_bezier(0.5, -3.0, 0.5, 4.0).is_ok());
    }

    #[test]
    fn the_curve_starts_at_zero_and_ends_at_one_exactly() {
        for curve in [Easing::EASE, cubic_bezier!(0.16, 1.0, 0.3, 1.0)] {
            assert_f64_eq(curve.sample(Finite::ZERO).0.get(), 0.0);
            assert_f64_eq(curve.sample(Finite::ONE).0.get(), 1.0);
        }
    }

    #[test]
    fn the_inverted_x_curve_returns_the_parameter_for_x_and_not_one_float_before() -> TestResult {
        for (x1, x2) in [(0.0, 0.0), (0.25, 0.25), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            let [x1, x2] = [Finite::try_new(x1)?, Finite::try_new(x2)?];
            for step in 1..1000 {
                let x = Finite::try_new(f64::from(step) / 1000.0)?;
                let t = parameter_at(x1, x2, x);
                let before = Finite::try_new(t.get().next_down())?;
                assert!(
                    unit_cubic(before, x1, x2) < x && unit_cubic(t, x1, x2) >= x,
                    "{x1:?} {x2:?} {x:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_tangent_without_x_and_y_uses_the_slope_around_it() -> TestResult {
        for curve in [
            cubic_bezier!(0.0, 0.0, 1.0, 1.0),
            cubic_bezier!(1.0, 1.0, 0.0, 0.0),
        ] {
            for x in [0.0, 0.5, 1.0] {
                assert_f64_eq(curve.sample(Finite::try_new(x)?).1.get(), 1.0);
            }
        }
        Ok(())
    }

    #[test]
    fn the_slope_with_the_largest_controls_saturates() -> TestResult {
        let curve = Easing::cubic_bezier(0.5, f64::MAX, 0.5, f64::MAX)?;
        assert_f64_eq(curve.sample(Finite::try_new(0.5)?).1.get(), f64::MAX);
        Ok(())
    }

    #[test]
    fn a_curve_cut_at_a_progress_follows_the_curve_up_to_it() -> TestResult {
        let Easing::CubicBezier(curve) = cubic_bezier!(0.175, 0.5, 0.35, 1.0) else {
            return Err(crate::test_error::TestError::Absent("a cubic Bezier"));
        };
        let progress = Positive::try_new(0.4)?;
        let cut = curve.until_progress(progress)?;
        let cut = cut.ok_or(crate::test_error::TestError::Absent("a cut"))?;
        let whole = Easing::CubicBezier(curve);
        for step in 0..=10 {
            let along = Finite::try_new(f64::from(step) / 10.0)?;
            let part = cut.easing.sample(along).0;
            let expected = whole.sample(along * Finite::from(cut.time)).0;
            assert_f64_within(part.get() * 0.4, expected.get(), BISECTION_ROUNDING);
        }
        let slope = whole.sample(Finite::from(cut.time)).1;
        assert_f64_within(cut.slope.get(), slope.get(), BISECTION_ROUNDING);
        Ok(())
    }

    #[test]
    fn a_curve_split_at_a_progress_matches_both_halves_of_the_curve() -> TestResult {
        let Easing::CubicBezier(curve) = cubic_bezier!(0.175, 0.5, 0.35, 1.0) else {
            return Err(crate::test_error::TestError::Absent("a cubic Bezier"));
        };
        let progress = Positive::try_new(0.25)?;
        let split = curve
            .split_at_progress(progress)?
            .ok_or(crate::test_error::TestError::Absent("a split"))?;
        let whole = Easing::CubicBezier(curve);
        let after = Easing::CubicBezier(split.after);
        let t_split = split.time.get();
        for step in 0..=10 {
            let along = Finite::try_new(f64::from(step) / 10.0)?;
            let first = split.before.sample(along).0.get() * 0.25;
            let expected_first = whole
                .sample(Finite::try_new(along.get() * t_split)?)
                .0
                .get();
            assert_f64_within(first, expected_first, BISECTION_ROUNDING);
            let second = 0.25 + after.sample(along).0.get() * 0.75;
            let expected_second = whole
                .sample(Finite::try_new(t_split + along.get() * (1.0 - t_split))?)
                .0
                .get();
            assert_f64_within(second, expected_second, BISECTION_ROUNDING);
        }
        Ok(())
    }

    #[test]
    fn a_vertical_tangent_makes_no_easing_curve() {
        for (x1, y1, x2, y2) in [
            (0.0, 1.0, 1.0, 1.0),
            (0.0, 0.0, 0.0, 1.0),
            (0.5, 0.0, 1.0, 0.5),
            (1.0, 0.5, 0.0, 0.5),
        ] {
            assert_eq!(
                Easing::cubic_bezier(x1, y1, x2, y2),
                Err(EasingError::VerticalTangent)
            );
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn controls_that_fail_the_checks_are_not_read() -> crate::test_error::TestResult {
        let controls = (2.0_f64, 0.0_f64, 0.5_f64, 1.0_f64);
        let bytes = postcard::to_allocvec(&controls)?;
        assert!(postcard::from_bytes::<CubicBezier>(&bytes).is_err());
        let bytes = postcard::to_allocvec(&Easing::EASE)?;
        assert_eq!(postcard::from_bytes::<Easing>(&bytes)?, Easing::EASE);
        Ok(())
    }
}
