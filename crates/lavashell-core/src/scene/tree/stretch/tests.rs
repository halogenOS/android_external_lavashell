// SPDX-License-Identifier: GPL-3.0-only
use super::{EdgeStretch, StretchSpring, damp_stretch};
use crate::float_asserts::{assert_f64_eq, assert_f64_within};
use crate::geometry::{Axis, Point, Rect};
use crate::test_error::{TestError, TestResult};
use crate::units::{Density, Dp, DpExt, DpPerSecond};
use std::time::Duration;

const MATH_ROUNDING: f64 = 1e-6;
const REFERENCE_ROUNDING: f64 = 1e-9;
const COORDINATE_ROUNDING: f64 = 1e-9;

#[test]
fn damp_stretch_matches_aosp_linear_plus_exponential_curve_and_is_odd() {
    assert_f64_eq(damp_stretch(0.0), 0.0);
    assert_f64_within(
        damp_stretch(0.33),
        0.020_224_191_426_475,
        REFERENCE_ROUNDING,
    );
    assert_f64_within(
        damp_stretch(-0.33),
        -0.020_224_191_426_475,
        REFERENCE_ROUNDING,
    );
    assert_f64_within(damp_stretch(0.5), 0.023_739_725_935_462, REFERENCE_ROUNDING);
    assert_f64_within(
        damp_stretch(-0.5),
        -0.023_739_725_935_462,
        REFERENCE_ROUNDING,
    );
    let at_one = damp_stretch(1.0);
    assert_f64_within(at_one, 0.031_995_766_088_208, REFERENCE_ROUNDING);
    assert_f64_eq(damp_stretch(2.5), at_one);
    assert_f64_eq(damp_stretch(-2.5), -at_one);
}

#[test]
fn release_spring_decreases_monotonically_and_finishes_with_linear_takeover() -> TestResult {
    let spring = StretchSpring::new(
        0.5,
        DpPerSecond::ZERO,
        100.dp(),
        Density::ONE,
        Duration::ZERO,
    )
    .ok_or(TestError::Absent("release spring"))?;
    assert!(spring.takeover_at.is_some());
    assert!(spring.clamp_at.is_none());
    assert_f64_within(spring.pull_at(Duration::ZERO), 0.5, MATH_ROUNDING);
    let total_ms = u64::try_from(spring.total_duration().as_millis())?;
    assert!(total_ms > 50 && total_ms < 400);
    let samples: Vec<f64> = (0..=total_ms + 5)
        .map(|ms| spring.pull_at(Duration::from_millis(ms)))
        .collect();
    assert!(samples.windows(2).all(|pair| pair[1] <= pair[0] + 1e-12));
    assert!(
        samples
            .iter()
            .all(|&pull| (0.0..=0.5 + 1e-12).contains(&pull))
    );
    assert_f64_eq(spring.pull_at(spring.total_duration()), 0.0);
    Ok(())
}

#[test]
fn small_release_enters_linear_takeover_immediately() -> TestResult {
    let spring = StretchSpring::new(
        0.05,
        DpPerSecond::ZERO,
        100.dp(),
        Density::ONE,
        Duration::ZERO,
    )
    .ok_or(TestError::Absent("small release spring"))?;
    assert_eq!(spring.takeover_at, Some(0.0));
    assert_f64_within(
        spring.total_duration().as_secs_f64(),
        5.0 / 200.0,
        MATH_ROUNDING,
    );
    assert_f64_within(
        spring.pull_at(Duration::from_secs_f64(2.5 / 200.0)),
        0.025,
        MATH_ROUNDING,
    );
    Ok(())
}

#[test]
fn fast_absorb_clamps_at_unit_pull_and_releases_cleanly() -> TestResult {
    let spring = StretchSpring::new(
        0.0,
        DpPerSecond::new(-3000.0),
        100.dp(),
        Density::ONE,
        Duration::ZERO,
    )
    .ok_or(TestError::Absent("fast absorb spring"))?;
    assert_eq!(spring.sign, 1.0);
    assert!(spring.clamp_at.is_some());
    let clamp_t = spring.clamp_at.ok_or(TestError::Absent("clamp time"))?;
    assert_f64_within(
        spring.pull_at(Duration::from_secs_f64(clamp_t)),
        1.0,
        MATH_ROUNDING,
    );
    let total_ms = u64::try_from(spring.total_duration().as_millis())?;
    for ms in 0..=total_ms + 5 {
        let pull = spring.pull_at(Duration::from_millis(ms));
        assert!((0.0..=1.0).contains(&pull), "at {ms} ms pull was {pull}");
    }
    assert_f64_eq(spring.pull_at(spring.total_duration()), 0.0);
    Ok(())
}

#[test]
fn opposing_absorb_never_crosses_zero_into_the_opposite_edge() -> TestResult {
    let spring = StretchSpring::new(
        0.5,
        DpPerSecond::new(300.0),
        200.dp(),
        Density::ONE,
        Duration::ZERO,
    )
    .ok_or(TestError::Absent("opposing absorb spring"))?;
    assert_eq!(spring.sign, 1.0);
    assert!(spring.initial_velocity < 0.0);
    let total_ms = u64::try_from(spring.total_duration().as_millis())?;
    for ms in 0..=total_ms + 10 {
        let pull = spring.pull_at(Duration::from_millis(ms));
        assert!(pull >= 0.0, "crossed zero at {ms} ms: {pull}");
    }
    assert_f64_eq(spring.pull_at(spring.total_duration()), 0.0);
    Ok(())
}

#[test]
fn stretch_spring_is_invariant_under_uniform_density_scaling() -> TestResult {
    let density = Density::from_scale(2.5).ok_or(TestError::Absent("valid density"))?;
    let at_1x = StretchSpring::new(
        0.4,
        DpPerSecond::new(-1200.0),
        250.dp(),
        Density::ONE,
        Duration::ZERO,
    )
    .ok_or(TestError::Absent("1x spring"))?;
    let at_scaled = StretchSpring::new(
        0.4,
        DpPerSecond::new(-1200.0 / 2.5),
        100.dp(),
        density,
        Duration::ZERO,
    )
    .ok_or(TestError::Absent("scaled spring"))?;
    assert_f64_within(
        at_1x.total_duration().as_secs_f64(),
        at_scaled.total_duration().as_secs_f64(),
        MATH_ROUNDING,
    );
    for ms in (0..=200).step_by(10) {
        let t = Duration::from_millis(ms);
        assert_f64_within(at_1x.pull_at(t), at_scaled.pull_at(t), MATH_ROUNDING);
    }
    Ok(())
}

#[test]
fn hwui_forward_and_inverse_coordinate_mappings_are_exact_inverses() {
    let bounds = Rect::new(10.dp(), 20.dp(), 200.dp(), 300.dp());
    for intensity in [
        damp_stretch(1.0),
        damp_stretch(0.4),
        damp_stretch(-0.4),
        damp_stretch(-1.0),
    ] {
        let vertical = EdgeStretch::along(bounds, Axis::Vertical, intensity);
        for step in 1..100 {
            let u = f64::from(step) / 100.0;
            let screen = Point::new(bounds.x + 50.dp(), bounds.y + bounds.height * u);
            let content = vertical.map_screen_to_content(screen);
            let round_trip = vertical.map_content_to_screen(content);
            assert_f64_within(round_trip.x.get(), screen.x.get(), COORDINATE_ROUNDING);
            assert_f64_within(round_trip.y.get(), screen.y.get(), COORDINATE_ROUNDING);
        }
        let horizontal = EdgeStretch::along(bounds, Axis::Horizontal, intensity);
        for step in 1..100 {
            let u = f64::from(step) / 100.0;
            let screen = Point::new(bounds.x + bounds.width * u, bounds.y + 50.dp());
            let content = horizontal.map_screen_to_content(screen);
            let round_trip = horizontal.map_content_to_screen(content);
            assert_f64_within(round_trip.x.get(), screen.x.get(), COORDINATE_ROUNDING);
            assert_f64_within(round_trip.y.get(), screen.y.get(), COORDINATE_ROUNDING);
        }
    }
}

#[test]
fn hwui_mapping_leaves_points_and_rects_outside_bounds_unchanged() {
    let bounds = Rect::new(0.dp(), 0.dp(), 100.dp(), 100.dp());
    let stretch = EdgeStretch::along(bounds, Axis::Vertical, damp_stretch(1.0));
    let outside_point = Point::new(50.dp(), 250.dp());
    assert_eq!(stretch.map_screen_to_content(outside_point), outside_point);
    assert_eq!(stretch.map_content_to_screen(outside_point), outside_point);
    let far_row = Rect::new(0.dp(), 1200.dp(), 100.dp(), 40.dp());
    assert_eq!(stretch.map_content_rect_to_screen(far_row), far_row);
    let top_row = Rect::new(0.dp(), 0.dp(), 100.dp(), 40.dp());
    let stretched = stretch.map_content_rect_to_screen(top_row);
    assert_eq!(stretched.y, Dp::ZERO);
    assert!(stretched.height > 40.dp() && stretched.height < 43.dp());
}
