// SPDX-License-Identifier: GPL-3.0-only
use super::*;

#[test]
fn the_system_clock_waits_for_the_time_left_until_a_deadline() {
    let clock = SystemClock::start();
    let waiter = clock.waiter(Arc::new(|| {}));
    assert_eq!(waiter.wait_until(Some(Duration::ZERO)), Timeout::Passed);
    assert_eq!(waiter.wait_until(None), Timeout::Unbounded);
    let hour = Duration::from_secs(3600);
    let far = clock.now() + hour;
    assert!(matches!(waiter.wait_until(Some(far)), Timeout::After(left) if left <= hour));
}

#[test]
fn a_system_clock_from_an_instant_measures_monotonically_from_that_origin() {
    let offset = Duration::from_secs(60);
    let now = Instant::now();
    let (origin, floor) = now
        .checked_sub(offset)
        .map_or((now, Duration::ZERO), |past| (past, offset));
    let clock = SystemClock::from_instant(origin);
    let before = origin.elapsed();
    let first = clock.now();
    let between = origin.elapsed();
    let second = clock.now();
    let after = origin.elapsed();
    assert!(floor <= first);
    assert!(before <= first && first <= between);
    assert!(between <= second && second <= after);
}
