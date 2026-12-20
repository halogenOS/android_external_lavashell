// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn flinging_from(scroll: &ScrollState, offset: Dp, rise: Dp) -> Result<Touching, TestError> {
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    scroll.jump_to(offset);
    touching.show(0)?;
    touching.swipe(rise, 6, 60)?;
    touching.show(70)?;
    assert!(scroll.is_moving());
    Ok(touching)
}

fn shown_positions(
    touching: &mut Touching,
    scroll: &ScrollState,
    from_ms: u64,
) -> Result<Vec<Dp>, TestError> {
    let mut positions = Vec::new();
    touching.settle(from_ms, |touching| {
        let position = -touching.content_shift()?;
        assert_f64_within(position.get(), scroll.offset().get(), FLING_ROUNDING);
        positions.push(position);
        Ok(())
    })?;
    Ok(positions)
}

fn content_end(rows: usize) -> Result<Dp, TestError> {
    Ok(ROW_HEIGHT * f64::from(u32::try_from(rows)?) - LIST_HEIGHT)
}

#[test]
fn a_fling_toward_an_end_that_moves_away_carries_on_into_the_new_content() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = flinging_from(&scroll, 600.dp(), 10.dp())?;
    let earlier_end = scroll.maximum();
    assert!(scroll.offset() < earlier_end);
    touching.rows.count.set(ROWS * 2);
    let positions = shown_positions(&mut touching, &scroll, 80)?;
    assert_eq!(scroll.maximum(), content_end(ROWS * 2)?);
    assert!(positions.windows(2).all(|pair| pair[1] >= pair[0]));
    assert!(scroll.offset() > earlier_end + LIST_HEIGHT / 2.0);
    assert_eq!(scroll.stretch_distance(), 0.0);
    Ok(())
}

#[test]
fn content_that_grows_under_an_end_stretch_lets_the_stretch_recede_smoothly() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = flinging_from(&scroll, 600.dp(), 10.dp())?;
    let earlier_end = scroll.maximum();
    let mut ms = 80;
    while scroll.stretch_distance() == 0.0 && ms < LAST_FRAME_MS {
        touching.show(ms)?;
        ms += 10;
    }
    let before_growth = scroll.stretch_distance();
    assert!(before_growth < 0.0);
    assert_eq!(scroll.offset(), earlier_end);
    touching.rows.count.set(ROWS * 2);
    touching.show(ms)?;
    assert!(scroll.stretch_distance() < 0.0);
    let positions = shown_positions(&mut touching, &scroll, ms + 10)?;
    assert!(positions.iter().all(|position| *position == earlier_end));
    assert_eq!(scroll.offset(), earlier_end);
    assert_eq!(scroll.stretch_distance(), 0.0);
    Ok(())
}

fn start_destretch_fling(
    scroll: &ScrollState,
    initial_rows: usize,
) -> Result<(Touching, u64), TestError> {
    let mut touching = Touching::new(crate::platform::fixture::facts(), scroll.clone())?;
    touching.rows.count.set(initial_rows);
    touching.show(0)?;
    let from = Point::new(50.dp(), 10.dp());
    touching
        .view
        .input(InputEvent::TouchDown(finger_at_millis(touch(1), from, 0)));
    let pulled = from.offset(Dp::ZERO, SLOP + LIST_HEIGHT);
    touching.view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        pulled,
        10,
    )));
    touching.show(10)?;
    assert_f64_within(scroll.stretch_distance(), 1.0, FLING_ROUNDING);
    let mut at = pulled;
    for step in 1..=3_u64 {
        at = at.offset(Dp::ZERO, -12.dp());
        let ms = 120 + step * 10;
        touching
            .view
            .input(InputEvent::TouchMove(finger_at_millis(touch(1), at, ms)));
        touching.show(ms)?;
    }
    let lift_ms = 150;
    touching
        .view
        .input(InputEvent::TouchUp(finger_at_millis(touch(1), at, lift_ms)));
    let mid_ms = lift_ms + 5;
    touching.show(mid_ms)?;
    assert!(scroll.stretch_distance() > 0.0);
    assert_eq!(scroll.offset(), Dp::ZERO);
    assert!(scroll.is_moving());
    Ok((touching, mid_ms))
}

#[test]
fn content_that_grows_mid_destretch_finishes_destretching_and_flings_into_new_content() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, mid_ms) = start_destretch_fling(&scroll, 5)?;
    let earlier_end = scroll.maximum();
    assert_eq!(earlier_end, 100.dp());
    touching.rows.count.set(ROWS * 2);
    touching.show(mid_ms + 1)?;
    assert!(scroll.stretch_distance() > 0.0);
    assert!(scroll.is_moving());
    let positions = shown_positions(&mut touching, &scroll, mid_ms + 10)?;
    assert!(positions.windows(2).all(|pair| pair[1] >= pair[0]));
    assert!(scroll.offset() > earlier_end + LIST_HEIGHT);
    assert_eq!(scroll.stretch_distance(), 0.0);
    Ok(())
}

#[test]
fn content_that_shrinks_mid_destretch_finishes_destretching_and_reaches_new_end() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let (mut touching, mid_ms) = start_destretch_fling(&scroll, ROWS * 2)?;
    let fewer = 4;
    let new_end = content_end(fewer)?;
    assert_eq!(new_end, 60.dp());
    touching.rows.count.set(fewer);
    touching.show(mid_ms + 1)?;
    assert!(scroll.stretch_distance() > 0.0);
    assert!(scroll.is_moving());
    let positions = shown_positions(&mut touching, &scroll, mid_ms + 10)?;
    assert!(positions.windows(2).all(|pair| pair[1] >= pair[0]));
    assert_eq!(scroll.offset(), new_end);
    assert_eq!(scroll.stretch_distance(), 0.0);
    Ok(())
}

#[test]
fn content_that_shrinks_under_a_fling_toward_its_end_stops_the_fling_at_the_new_end() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = flinging_from(&scroll, 600.dp(), 10.dp())?;
    let fewer = ROWS * 3 / 4;
    assert!(scroll.offset() > content_end(fewer)?);
    touching.rows.count.set(fewer);
    let positions = shown_positions(&mut touching, &scroll, 80)?;
    let end = content_end(fewer)?;
    assert!(positions.iter().all(|position| *position == end));
    assert_eq!((scroll.offset(), scroll.stretch_distance()), (end, 0.0));
    Ok(())
}

#[test]
fn content_that_shrinks_under_a_fling_toward_its_start_moves_it_on_from_the_new_end() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = flinging_from(&scroll, 600.dp(), -10.dp())?;
    let fewer = ROWS * 3 / 4;
    let end = content_end(fewer)?;
    assert!(scroll.offset() > end);
    touching.rows.count.set(fewer);
    let positions = shown_positions(&mut touching, &scroll, 80)?;
    assert!(positions.iter().all(|position| *position <= end));
    assert!(positions.windows(2).all(|pair| pair[1] <= pair[0]));
    assert!(scroll.offset() < end - LIST_HEIGHT / 2.0 && scroll.offset() > Dp::ZERO);
    assert_eq!(scroll.stretch_distance(), 0.0);
    Ok(())
}

#[test]
fn after_a_fling_a_smooth_scroll_that_overshoots_the_end_stays_clamped_to_it() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let bouncy = crate::spring!(std::time::Duration::from_millis(300), 0.3);
    let mut touching = Touching::smooth(&scroll, bouncy)?;
    scroll.jump_to(600.dp());
    touching.show(0)?;
    touching.swipe(10.dp(), 6, 60)?;
    touching.settle(70, |_| Ok(()))?;
    let end = scroll.maximum();
    assert_eq!(scroll.offset(), end);
    scroll.scroll_by(-ROW_HEIGHT * 4.0);
    let animation = scroll.moving_animation().required("a smooth scroll")?;
    let mut passed = false;
    for ms in (LAST_FRAME_MS + 10..=LAST_FRAME_MS * 3).step_by(10) {
        if ms == LAST_FRAME_MS * 2 {
            scroll.scroll_by(ROW_HEIGHT * 4.0);
        }
        touching.show(ms)?;
        passed |= animation.get() > end;
        assert_eq!(touching.content_shift()?, -scroll.offset());
        assert!(scroll.offset() <= end);
    }
    assert!(passed);
    assert!(!touching.view.needs_frame());
    assert_eq!(scroll.offset(), end);
    Ok(())
}
