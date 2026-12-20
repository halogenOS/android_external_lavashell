// SPDX-License-Identifier: GPL-3.0-only
use super::slot::{SlotMotion, SlotValue, sealed};
use crate::animation::{Easing, Timing};
use crate::geometry::{Axis, Point, Rect};
use crate::units::{Density, Dp, DpPerSecond, Finite, Px};
use std::time::Duration;

pub const NON_ZERO_EPSILON: f64 = 0.000_04;
pub const INTERPOLATION_STRENGTH: f64 = 0.7;

const LINEAR_STRETCH_INTENSITY: f64 = 0.016;
const EXP_STRETCH_INTENSITY: f64 = 0.016;
const SCROLL_DIST_AFFECTED_BY_EXP_STRETCH: f64 = 0.33;

const NATURAL_FREQUENCY: f64 = 24.657;
const DAMPING_RATIO: f64 = 0.98;
const GAMMA: f64 = DAMPING_RATIO * NATURAL_FREQUENCY;
const ON_ABSORB_VELOCITY_ADJUSTMENT: f64 = 13.0;
const LINEAR_VELOCITY_TAKE_OVER: Px = Px::new(200.0);
const LINEAR_DISTANCE_TAKE_OVER: Px = Px::new(8.0);
const VELOCITY_THRESHOLD: Px = Px::new(0.01);
pub(crate) const VALUE_THRESHOLD: Px = Px::new(0.001);
const BISECTION_STEPS: u8 = 64;

#[must_use]
pub fn damp_stretch(normalized: f64) -> f64 {
    if !normalized.is_finite() || normalized == 0.0 {
        return 0.0;
    }
    let abs = normalized.abs().min(1.0);
    let linear = LINEAR_STRETCH_INTENSITY * abs;
    let exponential = EXP_STRETCH_INTENSITY
        * (1.0 - (-abs * std::f64::consts::E / SCROLL_DIST_AFFECTED_BY_EXP_STRETCH).exp());
    normalized.signum() * (linear + exponential)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EdgeStretch {
    pub bounds: Rect,
    pub x: f64,
    pub y: f64,
}

impl EdgeStretch {
    #[must_use]
    pub const fn zero(bounds: Rect) -> Self {
        Self {
            bounds,
            x: 0.0,
            y: 0.0,
        }
    }

    #[must_use]
    pub const fn along(bounds: Rect, axis: Axis, intensity: f64) -> Self {
        match axis {
            Axis::Horizontal => Self {
                bounds,
                x: intensity,
                y: 0.0,
            },
            Axis::Vertical => Self {
                bounds,
                x: 0.0,
                y: intensity,
            },
        }
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        self.x.abs() > NON_ZERO_EPSILON || self.y.abs() > NON_ZERO_EPSILON
    }

    #[must_use]
    pub fn map_screen_to_content(&self, point: Point) -> Point {
        Point::new(
            inverse_map_coord(point.x, self.bounds.x, self.bounds.width, self.x),
            inverse_map_coord(point.y, self.bounds.y, self.bounds.height, self.y),
        )
    }

    #[must_use]
    pub fn map_content_to_screen(&self, point: Point) -> Point {
        Point::new(
            forward_map_coord(point.x, self.bounds.x, self.bounds.width, self.x),
            forward_map_coord(point.y, self.bounds.y, self.bounds.height, self.y),
        )
    }

    #[must_use]
    pub fn map_content_rect_to_screen(&self, rect: Rect) -> Rect {
        if !self.is_active() || rect.intersection(self.bounds).is_none() {
            return rect;
        }
        let (x0, x1) = forward_map_span(
            rect.x,
            rect.x + rect.width,
            self.bounds.x,
            self.bounds.width,
            self.x,
        );
        let (y0, y1) = forward_map_span(
            rect.y,
            rect.y + rect.height,
            self.bounds.y,
            self.bounds.height,
            self.y,
        );
        Rect::new(x0, y0, (x1 - x0).max(Dp::ZERO), (y1 - y0).max(Dp::ZERO))
    }
}

fn inverse_map_coord(coord: Dp, min: Dp, size: Dp, intensity: f64) -> Dp {
    if intensity.abs() <= NON_ZERO_EPSILON || size <= Dp::ZERO {
        return coord;
    }
    let u = (coord - min) / size;
    if !(0.0..=1.0).contains(&u) {
        return coord;
    }
    let mapped = if intensity > 0.0 {
        1.0 / (1.0 + intensity) - (1.0 - u) / (1.0 + intensity * (1.0 - INTERPOLATION_STRENGTH * u))
    } else {
        let a = -intensity;
        1.0 - 1.0 / (1.0 + a)
            + u / (1.0 + a * ((1.0 - INTERPOLATION_STRENGTH) + INTERPOLATION_STRENGTH * u))
    };
    min + size * mapped
}

fn forward_map_positive(x: f64, intensity: f64) -> f64 {
    let one_plus = 1.0 + intensity;
    let remaining = 1.0 - INTERPOLATION_STRENGTH;
    (x * one_plus * one_plus)
        / (1.0 + remaining * intensity + INTERPOLATION_STRENGTH * x * intensity * one_plus)
}

fn forward_map_normalized(x: f64, intensity: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let u = if intensity > 0.0 {
        forward_map_positive(x, intensity)
    } else {
        1.0 - forward_map_positive(1.0 - x, -intensity)
    };
    u.clamp(0.0, 1.0)
}

fn forward_map_coord(coord: Dp, min: Dp, size: Dp, intensity: f64) -> Dp {
    if intensity.abs() <= NON_ZERO_EPSILON || size <= Dp::ZERO {
        return coord;
    }
    let x = (coord - min) / size;
    if !(0.0..=1.0).contains(&x) {
        return coord;
    }
    min + size * forward_map_normalized(x, intensity)
}

fn forward_map_span(start: Dp, end: Dp, min: Dp, size: Dp, intensity: f64) -> (Dp, Dp) {
    if intensity.abs() <= NON_ZERO_EPSILON || size <= Dp::ZERO {
        return (start, end);
    }
    let mapped_start = min + size * forward_map_normalized((start - min) / size, intensity);
    let mapped_end = min + size * forward_map_normalized((end - min) / size, intensity);
    (mapped_start, mapped_end)
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StretchSpring {
    delay: Duration,
    duration: Duration,
    sign: f64,
    viewport: f64,
    initial_position: f64,
    initial_velocity: f64,
    clamp_at: Option<f64>,
    takeover_at: Option<f64>,
    takeover_position: f64,
    linear_velocity: f64,
}

impl StretchSpring {
    #[must_use]
    pub fn new(
        pull: f64,
        scroll_velocity: DpPerSecond,
        viewport: Dp,
        density: Density,
        delay: Duration,
    ) -> Option<Self> {
        let viewport = viewport.get();
        if !viewport.is_finite() || viewport <= 0.0 || !pull.is_finite() {
            return None;
        }
        let pull = pull.clamp(-1.0, 1.0);
        let raw_velocity = scroll_velocity.get();
        if !raw_velocity.is_finite() {
            return None;
        }
        let v0 = -raw_velocity * ON_ABSORB_VELOCITY_ADJUSTMENT;
        let (sign, q0, u0) = if pull != 0.0 {
            let sign = pull.signum();
            (sign, pull.abs() * viewport, sign * v0)
        } else if v0 != 0.0 {
            (v0.signum(), 0.0, v0.abs())
        } else {
            return None;
        };
        Self::from_canonical(sign, viewport, q0, u0, density, delay)
    }

    fn from_canonical(
        sign: f64,
        viewport: f64,
        q0: f64,
        u0: f64,
        density: Density,
        delay: Duration,
    ) -> Option<Self> {
        let linear_velocity = density.to_dp(LINEAR_VELOCITY_TAKE_OVER).get();
        let linear_distance = density.to_dp(LINEAR_DISTANCE_TAKE_OVER).get();
        let velocity_threshold = density.to_dp(VELOCITY_THRESHOLD).get();
        let value_threshold = density.to_dp(VALUE_THRESHOLD).get();
        if q0 < value_threshold && u0.abs() < velocity_threshold {
            return None;
        }
        if q0 <= 0.0 && u0 <= 0.0 {
            return None;
        }
        let clamp_at = find_clamp_time(q0, u0, viewport);
        let (phase_pos, phase_vel, phase_offset) = match clamp_at {
            Some(t_clamp) => (viewport, 0.0, t_clamp),
            None => (q0, u0, 0.0),
        };
        let (takeover_at, takeover_position, phase_duration) = find_return_schedule(
            phase_pos,
            phase_vel,
            linear_velocity,
            linear_distance,
            velocity_threshold,
            value_threshold,
        );
        let total_secs = phase_offset + phase_duration;
        if !total_secs.is_finite() || total_secs <= 0.0 {
            return None;
        }
        let duration = Duration::try_from_secs_f64(total_secs).ok()?;
        Some(Self {
            delay,
            duration,
            sign,
            viewport,
            initial_position: q0,
            initial_velocity: u0,
            clamp_at,
            takeover_at,
            takeover_position,
            linear_velocity,
        })
    }

    #[must_use]
    pub fn pull_at(&self, elapsed: Duration) -> f64 {
        let Some(active) = elapsed.checked_sub(self.delay) else {
            return 0.0;
        };
        if active >= self.duration || self.viewport <= 0.0 {
            return 0.0;
        }
        let t = active.as_secs_f64();
        let (phase_t, q0, u0, in_return_phase) = match self.clamp_at {
            Some(t_clamp) if t >= t_clamp => (t - t_clamp, self.viewport, 0.0, true),
            Some(_) => (t, self.initial_position, self.initial_velocity, false),
            None => (t, self.initial_position, self.initial_velocity, true),
        };
        let q = if in_return_phase
            && let Some(t_to) = self.takeover_at
            && phase_t >= t_to
        {
            (self.takeover_position - self.linear_velocity * (phase_t - t_to)).max(0.0)
        } else {
            spring_eval(q0, u0, phase_t).0.clamp(0.0, self.viewport)
        };
        self.sign * (q / self.viewport).clamp(0.0, 1.0)
    }

    #[must_use]
    pub const fn delay(&self) -> Duration {
        self.delay
    }

    #[must_use]
    pub const fn duration(&self) -> Duration {
        self.duration
    }

    #[must_use]
    pub fn total_duration(&self) -> Duration {
        self.delay.saturating_add(self.duration)
    }

    fn active_from(&self, elapsed: Duration) -> Option<Duration> {
        (elapsed < self.delay).then_some(self.delay)
    }
}

fn damped_frequency() -> f64 {
    NATURAL_FREQUENCY * (1.0 - DAMPING_RATIO * DAMPING_RATIO).sqrt()
}

fn spring_eval(q0: f64, u0: f64, t: f64) -> (f64, f64) {
    let omega_d = damped_frequency();
    let cos_coeff = q0;
    let sin_coeff = (GAMMA * q0 + u0) / omega_d;
    let decay = (-GAMMA * t).exp();
    let (sin_t, cos_t) = (omega_d * t).sin_cos();
    let q = decay * (cos_coeff * cos_t + sin_coeff * sin_t);
    let u = -GAMMA * q + decay * (-omega_d * cos_coeff * sin_t + omega_d * sin_coeff * cos_t);
    (q, u)
}

fn peak_time(q0: f64, u0: f64) -> f64 {
    if u0 <= 0.0 {
        return 0.0;
    }
    let omega_d = damped_frequency();
    (u0 * omega_d).atan2(NATURAL_FREQUENCY * NATURAL_FREQUENCY * q0 + GAMMA * u0) / omega_d
}

fn find_clamp_time(q0: f64, u0: f64, viewport: f64) -> Option<f64> {
    if u0 <= 0.0 {
        return None;
    }
    let t_peak = peak_time(q0, u0);
    if spring_eval(q0, u0, t_peak).0 <= viewport {
        return None;
    }
    if q0 >= viewport {
        return Some(0.0);
    }
    Some(bisect_time(0.0, t_peak, |t| {
        spring_eval(q0, u0, t).0 < viewport
    }))
}

fn first_zero_after(q0: f64, u0: f64, t_start: f64) -> f64 {
    let omega_d = damped_frequency();
    let cos_coeff = q0;
    let sin_coeff = (GAMMA * q0 + u0) / omega_d;
    let alpha = cos_coeff.atan2(sin_coeff);
    let phi_start = omega_d * t_start;
    let rem = (phi_start + alpha).rem_euclid(std::f64::consts::TAU);
    let delta_phi = (std::f64::consts::PI - rem).max(0.0);
    t_start + delta_phi / omega_d
}

fn vmax_time(q0: f64, u0: f64, t_start: f64, t_zero: f64) -> f64 {
    let omega_d = damped_frequency();
    let omega_sq = NATURAL_FREQUENCY * NATURAL_FREQUENCY;
    let c_u = -2.0 * GAMMA * u0 - omega_sq * q0;
    let s_u = (GAMMA * omega_sq * q0 + (GAMMA * GAMMA - omega_d * omega_d) * u0) / omega_d;
    let alpha_u = c_u.atan2(s_u);
    let phi_start = omega_d * t_start;
    let rem = (phi_start + alpha_u).rem_euclid(std::f64::consts::PI);
    let t_cand = if rem == 0.0 {
        t_start
    } else {
        t_start + (std::f64::consts::PI - rem) / omega_d
    };
    if t_cand <= t_zero && -spring_eval(q0, u0, t_cand).1 > -spring_eval(q0, u0, t_start).1 {
        t_cand
    } else {
        t_start
    }
}

fn find_return_schedule(
    q0: f64,
    u0: f64,
    linear_velocity: f64,
    linear_distance: f64,
    velocity_threshold: f64,
    value_threshold: f64,
) -> (Option<f64>, f64, f64) {
    let t_start = peak_time(q0, u0);
    let (q_start, u_start) = spring_eval(q0, u0, t_start);
    if q_start <= 0.0 {
        return (None, 0.0, t_start);
    }
    let t_zero = first_zero_after(q0, u0, t_start);
    let t_dist = if q_start < linear_distance {
        t_start
    } else {
        bisect_time(t_start, t_zero, |t| {
            spring_eval(q0, u0, t).0 >= linear_distance
        })
    };
    let (q_dist, u_dist) = spring_eval(q0, u0, t_dist);
    let takeover = if -u_dist <= linear_velocity {
        if t_dist <= t_start && q_start < value_threshold && u_start.abs() < velocity_threshold {
            return (None, 0.0, t_start);
        }
        Some((t_dist, q_dist))
    } else {
        let lower = t_dist.max(vmax_time(q0, u0, t_start, t_zero));
        let u_zero = spring_eval(q0, u0, t_zero).1;
        if -u_zero <= linear_velocity {
            let takeover_time = bisect_time(lower, t_zero, |t| {
                -spring_eval(q0, u0, t).1 > linear_velocity
            });
            Some((takeover_time, spring_eval(q0, u0, takeover_time).0.max(0.0)))
        } else {
            None
        }
    };
    match takeover {
        Some((t_to, q_to)) => {
            let linear_secs = q_to / linear_velocity;
            (Some(t_to), q_to, t_to + linear_secs)
        }
        None => (None, 0.0, t_zero),
    }
}

fn bisect_time(mut lo: f64, mut hi: f64, mut before_root: impl FnMut(f64) -> bool) -> f64 {
    for _ in 0..BISECTION_STEPS {
        let mid = f64::midpoint(lo, hi);
        if mid <= lo || mid >= hi {
            break;
        }
        if before_root(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum StretchCurve {
    Spring(StretchSpring),
    Destretch {
        initial_pull: f64,
        duration: Duration,
        easing: Easing,
        after: Option<StretchSpring>,
    },
}

impl StretchCurve {
    #[must_use]
    pub fn pull_at(&self, elapsed: Duration) -> f64 {
        match self {
            Self::Spring(spring) => spring.pull_at(elapsed),
            Self::Destretch {
                initial_pull,
                duration,
                easing,
                after,
            } => {
                if elapsed < *duration && !duration.is_zero() {
                    let ratio = elapsed.as_secs_f64() / duration.as_secs_f64();
                    let progress = Finite::try_new(ratio)
                        .map_or(Finite::ONE, |x| easing.sample(x).0)
                        .get();
                    initial_pull * (1.0 - progress)
                } else {
                    after.as_ref().map_or(0.0, |spring| spring.pull_at(elapsed))
                }
            }
        }
    }

    #[must_use]
    pub fn total_duration(&self) -> Duration {
        match self {
            Self::Spring(spring) => spring.total_duration(),
            Self::Destretch {
                duration, after, ..
            } => after
                .as_ref()
                .map_or(*duration, |spring| spring.total_duration().max(*duration)),
        }
    }

    fn active_from(&self, elapsed: Duration) -> Option<Duration> {
        match self {
            Self::Spring(spring) => spring.active_from(elapsed),
            Self::Destretch {
                duration, after, ..
            } => {
                if elapsed < *duration {
                    None
                } else {
                    after
                        .as_ref()
                        .and_then(|spring| spring.active_from(elapsed))
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EdgeStretchMotion {
    pub bounds: Rect,
    pub axis: Axis,
    pub timing: Timing,
    pub curve: StretchCurve,
}

impl sealed::Sealed for EdgeStretch {}

impl sealed::Sealed for EdgeStretchMotion {}

impl SlotValue for EdgeStretch {
    type Motion = EdgeStretchMotion;
}

impl SlotMotion<EdgeStretch> for EdgeStretchMotion {
    fn at(&self, now: Duration) -> EdgeStretch {
        let pull = self.curve.pull_at(self.timing.elapsed(now));
        EdgeStretch::along(self.bounds, self.axis, damp_stretch(pull))
    }

    fn end(&self) -> EdgeStretch {
        EdgeStretch::zero(self.bounds)
    }

    fn next_change(&self, now: Duration) -> Option<Duration> {
        if self.timing.paused.is_some() {
            return None;
        }
        let elapsed = self.timing.elapsed(now);
        if elapsed >= self.curve.total_duration() {
            return None;
        }
        if let Some(delay) = self.curve.active_from(elapsed) {
            return self.timing.reaching(delay);
        }
        Some(self.timing.start.max(now))
    }
}

#[cfg(test)]
mod tests;
