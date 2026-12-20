// SPDX-License-Identifier: GPL-3.0-only
use super::path::{ScrollMotion, ScrollMotionError, ScrollPath};
use crate::animation::{CubicBezier, Easing};
use crate::platform::ScrollPhysics;
use crate::scene::tree::{StretchCurve, StretchSpring};
use crate::units::{BASELINE_DPI, Density, Dp, DpPerSecond, NumberError, Positive};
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

#[derive(Clone, PartialEq)]
pub(crate) struct ReleasePlan {
    pub offset: ScrollMotion,
    pub stretch: Option<StretchCurve>,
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

    pub fn plan_release(
        self,
        start: Dp,
        pull: f64,
        release: DpPerSecond,
        maximum: Dp,
        viewport: Dp,
    ) -> Result<ReleasePlan, ScrollMotionError> {
        let velocity = self.physics.fling_velocity(release);
        if pull == 0.0 {
            return match velocity {
                Some(velocity) => self.plan_fling(start, velocity, maximum, viewport),
                None => Ok(ReleasePlan {
                    offset: ScrollMotion::Rest(start),
                    stretch: None,
                }),
            };
        }
        if viewport <= Dp::ZERO {
            return Ok(ReleasePlan {
                offset: ScrollMotion::Rest(start),
                stretch: None,
            });
        }
        let Some(velocity) = velocity else {
            return Ok(ReleasePlan {
                offset: ScrollMotion::Rest(start),
                stretch: StretchSpring::new(
                    pull,
                    DpPerSecond::ZERO,
                    viewport,
                    self.density,
                    Duration::ZERO,
                )
                .map(StretchCurve::Spring),
            });
        };
        if pull * velocity.get() < 0.0 {
            return Ok(ReleasePlan {
                offset: ScrollMotion::Rest(start),
                stretch: StretchSpring::new(pull, velocity, viewport, self.density, Duration::ZERO)
                    .map(StretchCurve::Spring),
            });
        }
        let Spline { distance, seconds } = self.spline(velocity.abs().get())?;
        let pulled_distance = pull.abs() * viewport.get();
        if distance < pulled_distance {
            return Ok(ReleasePlan {
                offset: ScrollMotion::Rest(start),
                stretch: StretchSpring::new(pull, velocity, viewport, self.density, Duration::ZERO)
                    .map(StretchCurve::Spring),
            });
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
    ) -> Result<ReleasePlan, ScrollMotionError> {
        if velocity == DpPerSecond::ZERO {
            return Ok(ReleasePlan {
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
            return Ok(ReleasePlan {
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
        let (path, delay_secs, edge_speed) = match cut {
            Some(cut) => {
                let t_hit = seconds * cut.time.get();
                (
                    path.then(edge, t_hit, cut.easing)?,
                    t_hit,
                    distance / seconds * cut.slope.get(),
                )
            }
            None => (path, 0.0, speed),
        };
        let delay = duration_from_secs(delay_secs)?;
        let stretch = StretchSpring::new(
            0.0,
            DpPerSecond::new(edge_speed * direction),
            viewport,
            self.density,
            delay,
        )
        .map(StretchCurve::Spring);
        Ok(ReleasePlan {
            offset: path.motion()?,
            stretch,
        })
    }

    fn plan_destretch_fling(
        self,
        input: &DestretchFling,
    ) -> Result<ReleasePlan, ScrollMotionError> {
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
            return self.plan_fling(start, velocity, maximum, viewport);
        };
        let t_destretch = seconds * split.time.get();
        let t_tail = seconds * (1.0 - split.time.get());
        let rem_distance = distance - consumed;
        let destretch_duration = duration_from_secs(t_destretch)?;
        let direction = velocity.get().signum();
        let opposite_edge = if direction > 0.0 { maximum } else { Dp::ZERO };
        let room = ((opposite_edge - start) * direction).get().max(0.0);
        let path = ScrollPath::starting_at(start).then(start, t_destretch, Easing::Linear)?;
        if room >= rem_distance {
            let offset = path
                .then(
                    start + Dp::new(rem_distance * direction),
                    t_tail,
                    Easing::CubicBezier(split.after),
                )?
                .motion()?;
            let stretch = Some(StretchCurve::Destretch {
                initial_pull: pull,
                duration: destretch_duration,
                easing: split.before,
                after: None,
            });
            return Ok(ReleasePlan { offset, stretch });
        }
        let progress2 = Positive::try_new(room / rem_distance).ok();
        let cut2 = progress2
            .map(|progress| split.after.until_progress(progress))
            .transpose()
            .map_err(ScrollMotionError::EdgeCurve)?
            .flatten();
        let (path, t_hit, edge_speed) = match cut2 {
            Some(cut) => {
                let t_hit = t_tail * cut.time.get();
                (
                    path.then(opposite_edge, t_hit, cut.easing)?,
                    t_hit,
                    rem_distance / t_tail * cut.slope.get(),
                )
            }
            None => (path, 0.0, velocity.abs().get()),
        };
        let after = StretchSpring::new(
            0.0,
            DpPerSecond::new(edge_speed * direction),
            viewport,
            self.density,
            duration_from_secs(t_destretch + t_hit)?,
        );
        let stretch = Some(StretchCurve::Destretch {
            initial_pull: pull,
            duration: destretch_duration,
            easing: split.before,
            after,
        });
        Ok(ReleasePlan {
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

fn duration_from_secs(seconds: f64) -> Result<Duration, ScrollMotionError> {
    Duration::try_from_secs_f64(seconds)
        .map_err(|_negative_or_too_long| ScrollMotionError::OutOfRange(NumberError::OutOfRange))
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
            spring.delay.as_secs_f64(),
            0.116_618_523,
            NANOSECOND_ROUNDING,
        );
        assert_eq!(spring.sign, -1.0);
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
        assert_eq!(spring.delay, Duration::ZERO);
        assert_eq!(spring.sign, 1.0);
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
        assert_eq!(spring.sign, 1.0);
        assert!(spring.initial_velocity < 0.0);
        assert!(spring.pull_at(Duration::ZERO) > 0.0);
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
}
