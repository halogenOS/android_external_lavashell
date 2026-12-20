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
fn content_that_grows_under_an_end_stretch_clears_the_stretch_at_the_old_end() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut touching = flinging_from(&scroll, 600.dp(), 10.dp())?;
    let earlier_end = scroll.maximum();
    let mut ms = 80;
    while scroll.stretch_distance() == 0.0 && ms < LAST_FRAME_MS {
        touching.show(ms)?;
        ms += 10;
    }
    assert!(scroll.stretch_distance() < 0.0);
    assert_eq!(scroll.offset(), earlier_end);
    touching.rows.count.set(ROWS * 2);
    let positions = shown_positions(&mut touching, &scroll, ms)?;
    assert!(positions.iter().all(|position| *position == earlier_end));
    assert_eq!(scroll.offset(), earlier_end);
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
