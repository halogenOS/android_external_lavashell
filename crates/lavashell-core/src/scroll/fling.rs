// SPDX-License-Identifier: GPL-3.0-only
use super::path::{ScrollMotion, ScrollMotionError, ScrollPath};
use crate::animation::{CubicBezier, Easing};
use crate::platform::{ScrollDragOutcome, ScrollPhysics, ScrollReleasePlan};
use crate::scene::tree::{StretchCurve, StretchSpring, VALUE_THRESHOLD};
use crate::units::{BASELINE_DPI, Density, Dp, DpPerSecond, Finite, Positive};
use std::time::Duration;

// https://api.github.com/repos/aosp-mirror/platform_frameworks_base/git/blobs/abb147108cac6eb42840772fedf1e2ccf7c8db59
const INFLEXION: f64 = 0.35;
const START_TENSION: f64 = 0.5;
const END_TENSION: f64 = 1.0;
const STANDARD_GRAVITY: f64 = 9.806_65;
const INCHES_PER_METRE: f64 = 39.37;
const LOOK_AND_FEEL: f64 = 0.84;
const FLING_DESTRETCH_FACTOR: f64 = 4.0;

const PHYSICAL_COEFFICIENT: f64 =
    STANDARD_GRAVITY * INCHES_PER_METRE * BASELINE_DPI * LOOK_AND_FEEL;
const SPLINE: CubicBezier = crate::constant!(CubicBezier::checked(
    START_TENSION * INFLEXION,
    START_TENSION,
    1.0 - END_TENSION * (1.0 - INFLEXION),
    1.0
));

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Kinetics {
    physics: ScrollPhysics,
    density: Density,
}

#[derive(Clone, Copy)]
struct Spline {
    distance: f64,
    seconds: f64,
}

#[derive(Clone, Copy)]
struct DestretchFling {
    start: Dp,
    pull: f64,
    velocity: DpPerSecond,
    spline: Spline,
    maximum: Dp,
    viewport: Dp,
}

impl Kinetics {
    pub const fn new(physics: ScrollPhysics, density: Density) -> Self {
        Self { physics, density }
    }

    pub(crate) fn drag(
        self,
        offset: Dp,
        mut pull: f64,
        delta: Dp,
        maximum: Dp,
        viewport: Dp,
    ) -> ScrollDragOutcome {
        if viewport <= Dp::ZERO || maximum <= Dp::ZERO {
            return ScrollDragOutcome {
                offset: (offset + delta).clamp(Dp::ZERO, maximum.max(Dp::ZERO)),
                stretch_pull: 0.0,
            };
        }
        let pull_threshold = self.pull_threshold(viewport);
        let mut remaining = delta;
        if pull > 0.0 && remaining > Dp::ZERO {
            let consumed = (remaining / viewport).min(pull);
            pull -= consumed;
            remaining -= viewport * consumed;
            if pull <= pull_threshold {
                pull = 0.0;
            }
        } else if pull < 0.0 && remaining < Dp::ZERO {
            let consumed = (-remaining / viewport).min(-pull);
            pull += consumed;
            remaining += viewport * consumed;
            if pull >= -pull_threshold {
                pull = 0.0;
            }
        }
        let unclamped = offset + remaining;
        let target = unclamped.clamp(Dp::ZERO, maximum);
        let excess = unclamped - target;
        if excess != Dp::ZERO {
            pull = (pull - excess / viewport).clamp(-1.0, 1.0);
        }
        ScrollDragOutcome {
            offset: target,
            stretch_pull: pull,
        }
    }

    fn pull_threshold(self, viewport: Dp) -> f64 {
        if viewport <= Dp::ZERO {
            return 0.0;
        }
        self.density.to_dp(VALUE_THRESHOLD).get() / viewport.get()
    }

    fn absorb_stretch(
        self,
        start: Dp,
        pull: f64,
        velocity: DpPerSecond,
        viewport: Dp,
    ) -> ScrollReleasePlan {
        ScrollReleasePlan {
            offset: ScrollMotion::Rest(start),
            stretch: StretchSpring::new(pull, velocity, viewport, self.density, Duration::ZERO)
                .map(StretchCurve::Spring),
        }
    }

    pub fn plan_release(
        self,
        start: Dp,
        pull: f64,
        release: DpPerSecond,
        maximum: Dp,
        viewport: Dp,
    ) -> Result<ScrollReleasePlan, ScrollMotionError> {
        let velocity = self.physics.fling_velocity(release);
        if pull == 0.0 || (viewport > Dp::ZERO && pull.abs() <= self.pull_threshold(viewport)) {
            return match velocity {
                Some(velocity) => self.plan_fling(start, velocity, maximum, viewport),
                None => Ok(ScrollReleasePlan {
                    offset: ScrollMotion::Rest(start),
                    stretch: None,
                }),
            };
        }
        if viewport <= Dp::ZERO {
            return Ok(ScrollReleasePlan {
                offset: ScrollMotion::Rest(start),
                stretch: None,
            });
        }
        let Some(velocity) = velocity else {
            return Ok(self.absorb_stretch(start, pull, DpPerSecond::ZERO, viewport));
        };
        if pull * velocity.get() < 0.0 {
            return Ok(self.absorb_stretch(start, pull, velocity, viewport));
        }
        let Spline { distance, seconds } = self.spline(velocity.abs().get())?;
        let pulled_distance = pull.abs() * viewport.get();
        if distance < pulled_distance {
            return Ok(self.absorb_stretch(start, pull, velocity, viewport));
        }
        self.plan_destretch_fling(&DestretchFling {
            start,
            pull,
            velocity,
            spline: Spline { distance, seconds },
            maximum,
            viewport,
        })
    }

    pub fn plan_fling(
        self,
        start: Dp,
        velocity: DpPerSecond,
        maximum: Dp,
        viewport: Dp,
    ) -> Result<ScrollReleasePlan, ScrollMotionError> {
        if velocity == DpPerSecond::ZERO || maximum <= Dp::ZERO {
            return Ok(ScrollReleasePlan {
                offset: ScrollMotion::Rest(start),
                stretch: None,
            });
        }
        let direction = velocity.get().signum();
        let speed = velocity.abs().get();
        let Spline { distance, seconds } = self.spline(speed)?;
        let path = ScrollPath::starting_at(start);
        let edge = if direction > 0.0 { maximum } else { Dp::ZERO };
        let room = ((edge - start) * direction).get();
        if room >= distance {
            let offset = path
                .then(
                    start + Dp::new(distance * direction),
                    seconds,
                    Easing::CubicBezier(SPLINE),
                )?
                .motion()?;
            return Ok(ScrollReleasePlan {
                offset,
                stretch: None,
            });
        }
        let progress = Positive::try_new(room / distance).ok();
        let cut = progress
            .map(|progress| SPLINE.until_progress(progress))
            .transpose()
            .map_err(ScrollMotionError::EdgeCurve)?
            .flatten();
        let (path, delay_seconds, edge_speed) = match cut {
            Some(cut) => {
                let hit_seconds = seconds * cut.time.get();
                (
                    path.then(edge, hit_seconds, cut.easing)?,
                    hit_seconds,
                    distance / seconds * cut.slope.get(),
                )
            }
            None => (path, 0.0, speed),
        };
        let delay = duration_from_seconds(delay_seconds)?;
        let stretch = StretchSpring::new(
            0.0,
            DpPerSecond::new(edge_speed * direction),
            viewport,
            self.density,
            delay,
        )
        .map(StretchCurve::Spring);
        Ok(ScrollReleasePlan {
            offset: path.motion()?,
            stretch,
        })
    }

    fn plan_destretch_fling(
        self,
        input: &DestretchFling,
    ) -> Result<ScrollReleasePlan, ScrollMotionError> {
        let DestretchFling {
            start,
            pull,
            velocity,
            spline: Spline { distance, seconds },
            maximum,
            viewport,
        } = *input;
        let consumed = pull.abs() * viewport.get() / FLING_DESTRETCH_FACTOR;
        let progress = Positive::try_new(consumed / distance).ok();
        let split = progress
            .map(|progress| SPLINE.split_at_progress(progress))
            .transpose()
            .map_err(ScrollMotionError::EdgeCurve)?
            .flatten();
        let Some(split) = split else {
            return Ok(self.absorb_stretch(start, pull, velocity, viewport));
        };
        let destretch_seconds = seconds * split.time.get();
        let tail_seconds = seconds * (1.0 - split.time.get());
        let remaining_distance = distance - consumed;
        let destretch_duration = duration_from_seconds(destretch_seconds)?;
        let direction = velocity.get().signum();
        let opposite_edge = if direction > 0.0 { maximum } else { Dp::ZERO };
        let room = ((opposite_edge - start) * direction).get().max(0.0);
        let path = ScrollPath::starting_at(start).then(start, destretch_seconds, Easing::Linear)?;
        if room >= remaining_distance {
            let offset = path
                .then(
                    start + Dp::new(remaining_distance * direction),
                    tail_seconds,
                    Easing::CubicBezier(split.after),
                )?
                .motion()?;
            let stretch = Some(StretchCurve::Destretch {
                initial_pull: pull,
                duration: destretch_duration,
                easing: split.before,
                after: None,
            });
            return Ok(ScrollReleasePlan { offset, stretch });
        }
        let tail_progress = Positive::try_new(room / remaining_distance).ok();
        let tail_cut = tail_progress
            .map(|progress| split.after.until_progress(progress))
            .transpose()
            .map_err(ScrollMotionError::EdgeCurve)?
            .flatten();
        let post_destretch_speed = distance / seconds * split.slope.get();
        let (path, hit_seconds, edge_speed) = match tail_cut {
            Some(cut) => {
                let hit_seconds = tail_seconds * cut.time.get();
                (
                    path.then(opposite_edge, hit_seconds, cut.easing)?,
                    hit_seconds,
                    remaining_distance / tail_seconds * cut.slope.get(),
                )
            }
            None => (path, 0.0, post_destretch_speed),
        };
        let after = StretchSpring::new(
            0.0,
            DpPerSecond::new(edge_speed * direction),
            viewport,
            self.density,
            duration_from_seconds(destretch_seconds + hit_seconds)?,
        );
        let stretch = Some(StretchCurve::Destretch {
            initial_pull: pull,
            duration: destretch_duration,
            easing: split.before,
            after,
        });
        Ok(ScrollReleasePlan {
            offset: path.motion()?,
            stretch,
        })
    }

    fn spline(self, speed: f64) -> Result<Spline, ScrollMotionError> {
        let deceleration_rate = 0.78_f64.ln() / 0.9_f64.ln();
        let coefficient = self.physics.friction().get() * PHYSICAL_COEFFICIENT;
        let deceleration = (INFLEXION * speed / coefficient).ln();
        let distance =
            coefficient * (deceleration_rate / (deceleration_rate - 1.0) * deceleration).exp();
        let seconds = (deceleration / (deceleration_rate - 1.0)).exp();
        let [distance, seconds] = [distance, seconds]
            .map(|value| Positive::try_new(value).map_err(ScrollMotionError::OutOfRange));
        Ok(Spline {
            distance: distance?.get(),
            seconds: seconds?.get(),
        })
    }
}

pub(super) fn destretch_velocity(
    curve: &StretchCurve,
    elapsed: Duration,
    viewport: Dp,
) -> Option<DpPerSecond> {
    let StretchCurve::Destretch {
        initial_pull,
        duration,
        easing,
        ..
    } = *curve
    else {
        return None;
    };
    if elapsed >= duration || duration.is_zero() || viewport <= Dp::ZERO {
        return None;
    }
    let ratio = Finite::try_new(elapsed.as_secs_f64() / duration.as_secs_f64()).ok()?;
    let slope = easing.sample(ratio).1;
    let consumed = initial_pull.abs() * viewport.get() / FLING_DESTRETCH_FACTOR;
    let speed = consumed / duration.as_secs_f64() * slope.get();
    Some(DpPerSecond::new(speed * initial_pull.signum()))
}

fn duration_from_seconds(seconds: f64) -> Result<Duration, ScrollMotionError> {
    Duration::try_from_secs_f64(seconds).map_err(ScrollMotionError::Duration)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::Keyframes;
    use crate::float_asserts::assert_f64_within;
    use crate::test_error::{TestError, TestResult};
    use crate::units::DpExt;

    const NANOSECOND_ROUNDING: f64 = 1e-3;

    fn kinetics() -> Result<Kinetics, TestError> {
        let physics = ScrollPhysics::new(DpPerSecond::new(50.0), DpPerSecond::new(8000.0), 0.015)?;
        Ok(Kinetics::new(physics, Density::ONE))
    }

    fn played(motion: ScrollMotion) -> Result<Keyframes<Dp>, TestError> {
        match motion {
            ScrollMotion::Play(frames) => Ok(*frames),
            ScrollMotion::Rest(_) => Err(TestError::Absent("a fling that moves")),
        }
    }

    fn at(frames: &Keyframes<Dp>, seconds: f64) -> (f64, f64) {
        let (_frame, trajectory) = frames.sample(Duration::from_secs_f64(seconds));
        let ([position], [velocity]) = (trajectory.position.get(), trajectory.velocity.get());
        (position, velocity)
    }

    fn samples(frames: &Keyframes<Dp>) -> Result<Vec<(f64, f64)>, TestError> {
        let millis = u64::try_from(frames.duration().as_millis())?;
        Ok((0..=millis)
            .map(|step| at(frames, Duration::from_millis(step).as_secs_f64()))
            .collect())
    }

    #[test]
    fn a_fling_leaves_at_the_release_velocity_and_slows_to_rest_along_the_spline() -> TestResult {
        let plan = kinetics()?.plan_release(
            Dp::ZERO,
            0.0,
            DpPerSecond::new(1000.0),
            10_000.dp(),
            100.dp(),
        )?;
        assert!(plan.stretch.is_none());
        let frames = played(plan.offset)?;
        assert_f64_within(
            frames.duration().as_secs_f64(),
            0.555_181_775,
            NANOSECOND_ROUNDING,
        );
        assert_f64_within(frames.last().get(), 194.313_621, NANOSECOND_ROUNDING);
        assert_f64_within(at(&frames, 0.0).1, 1000.0, NANOSECOND_ROUNDING);
        let samples = samples(&frames)?;
        assert!(
            samples
                .windows(2)
                .all(|pair| pair[1].0 >= pair[0].0 && pair[1].1 <= pair[0].1)
        );
        Ok(())
    }

    #[test]
    fn a_faster_release_flings_further_and_for_longer_up_to_the_fastest_fling() -> TestResult {
        let kinetics = kinetics()?;
        let fling = |speed: f64| {
            let plan = kinetics.plan_release(
                100_000.dp(),
                0.0,
                DpPerSecond::new(-speed),
                100_000.dp(),
                100.dp(),
            )?;
            played(plan.offset)
        };
        let [slow, fast, fastest, beyond] = [500.0, 3000.0, 8000.0, 20_000.0].map(fling);
        let (slow, fast, fastest, beyond) = (slow?, fast?, fastest?, beyond?);
        assert!(fast.last().get() < slow.last().get() && fast.duration() > slow.duration());
        assert!(fastest.last().get() < fast.last().get());
        assert!(beyond == fastest);
        Ok(())
    }

    #[test]
    fn a_release_no_faster_than_the_slowest_fling_does_not_fling() -> TestResult {
        let plan =
            kinetics()?.plan_release(Dp::ZERO, 0.0, DpPerSecond::new(50.0), 1000.dp(), 100.dp())?;
        assert!(matches!(plan.offset, ScrollMotion::Rest(offset) if offset == Dp::ZERO));
        assert!(plan.stretch.is_none());
        Ok(())
    }

    #[test]
    fn a_fling_cut_at_the_edge_stops_at_the_edge_and_absorbs_into_a_delayed_stretch() -> TestResult
    {
        let plan = kinetics()?.plan_release(
            Dp::ZERO,
            0.0,
            DpPerSecond::new(1000.0),
            100.dp(),
            200.dp(),
        )?;
        let frames = played(plan.offset)?;
        assert_f64_within(
            frames.duration().as_secs_f64(),
            0.116_618_523,
            NANOSECOND_ROUNDING,
        );
        assert_eq!(*frames.last(), 100.dp());
        let StretchCurve::Spring(spring) = plan.stretch.ok_or(TestError::Absent("edge stretch"))?
        else {
            return Err(TestError::Absent("spring stretch"));
        };
        assert_f64_within(
            spring.delay().as_secs_f64(),
            0.116_618_523,
            NANOSECOND_ROUNDING,
        );
        assert_eq!(spring.pull_at(Duration::from_millis(50)), 0.0);
        assert!(spring.pull_at(Duration::from_millis(150)) < 0.0);
        assert_eq!(spring.pull_at(spring.total_duration()), 0.0);
        Ok(())
    }

    #[test]
    fn a_fling_into_the_start_edge_from_zero_absorbs_immediately_without_moving_content()
    -> TestResult {
        let plan = kinetics()?.plan_release(
            Dp::ZERO,
            0.0,
            DpPerSecond::new(-1000.0),
            500.dp(),
            200.dp(),
        )?;
        assert!(matches!(plan.offset, ScrollMotion::Rest(offset) if offset == Dp::ZERO));
        let StretchCurve::Spring(spring) = plan.stretch.ok_or(TestError::Absent("edge stretch"))?
        else {
            return Err(TestError::Absent("spring stretch"));
        };
        assert_eq!(spring.delay(), Duration::ZERO);
        assert!(spring.pull_at(Duration::from_millis(30)) > 0.0);
        assert_eq!(spring.pull_at(spring.total_duration()), 0.0);
        Ok(())
    }

    #[test]
    fn a_weak_fling_away_from_a_stretched_edge_absorbs_without_scrolling() -> TestResult {
        let plan = kinetics()?.plan_release(
            Dp::ZERO,
            0.8,
            DpPerSecond::new(200.0),
            1000.dp(),
            200.dp(),
        )?;
        assert!(matches!(plan.offset, ScrollMotion::Rest(offset) if offset == Dp::ZERO));
        let StretchCurve::Spring(spring) =
            plan.stretch.ok_or(TestError::Absent("absorbed stretch"))?
        else {
            return Err(TestError::Absent("spring stretch"));
        };
        let initial = spring.pull_at(Duration::ZERO);
        assert!(initial > 0.0);
        assert!(spring.pull_at(Duration::from_millis(10)) < initial);
        assert_eq!(spring.pull_at(spring.total_duration()), 0.0);
        Ok(())
    }

    #[test]
    fn a_strong_fling_away_from_a_stretched_edge_destretches_four_times_faster_then_scrolls()
    -> TestResult {
        let plan = kinetics()?.plan_release(
            Dp::ZERO,
            0.5,
            DpPerSecond::new(2000.0),
            2000.dp(),
            200.dp(),
        )?;
        let frames = played(plan.offset)?;
        let StretchCurve::Destretch {
            initial_pull,
            duration,
            after,
            ..
        } = plan.stretch.ok_or(TestError::Absent("destretch curve"))?
        else {
            return Err(TestError::Absent("destretch curve"));
        };
        assert_eq!(initial_pull, 0.5);
        assert!(after.is_none());
        assert!(duration > Duration::ZERO && duration < frames.duration());
        assert_eq!(at(&frames, duration.as_secs_f64() * 0.5).0, 0.0);
        let full_spline = kinetics()?.spline(2000.0)?;
        let expected_consumed = 0.5 * 200.0 / FLING_DESTRETCH_FACTOR;
        assert_f64_within(
            frames.last().get(),
            full_spline.distance - expected_consumed,
            NANOSECOND_ROUNDING,
        );
        Ok(())
    }

    #[test]
    fn a_strong_fling_away_from_a_stretched_edge_with_no_room_absorbs_at_post_destretch_speed()
    -> TestResult {
        let release_speed = 1000.0;
        let viewport = 200.dp();
        let pull = 0.8;
        let plan = kinetics()?.plan_release(
            Dp::ZERO,
            pull,
            DpPerSecond::new(release_speed),
            Dp::ZERO,
            viewport,
        )?;
        let StretchCurve::Destretch {
            duration, after, ..
        } = plan.stretch.ok_or(TestError::Absent("destretch curve"))?
        else {
            return Err(TestError::Absent("destretch curve"));
        };
        let after = after.ok_or(TestError::Absent("opposite edge absorb"))?;
        let spline = kinetics()?.spline(release_speed)?;
        let consumed = pull * viewport.get() / FLING_DESTRETCH_FACTOR;
        let split = SPLINE
            .split_at_progress(Positive::try_new(consumed / spline.distance)?)?
            .ok_or(TestError::Absent("destretch split"))?;
        let post_destretch_speed = spline.distance / spline.seconds * split.slope.get();
        assert!(post_destretch_speed < release_speed);
        let expected = StretchSpring::new(
            0.0,
            DpPerSecond::new(post_destretch_speed),
            viewport,
            Density::ONE,
            duration,
        )
        .ok_or(TestError::Absent("expected absorb spring"))?;
        let at_release_speed = StretchSpring::new(
            0.0,
            DpPerSecond::new(release_speed),
            viewport,
            Density::ONE,
            duration,
        )
        .ok_or(TestError::Absent("release speed spring"))?;
        assert_eq!(after, expected);
        let sample = duration + Duration::from_millis(5);
        assert!(after.pull_at(sample).abs() < at_release_speed.pull_at(sample).abs());
        Ok(())
    }
}
