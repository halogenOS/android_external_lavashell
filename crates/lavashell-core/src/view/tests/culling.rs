// SPDX-License-Identifier: GPL-3.0-only
use super::material_motion::painted_fills;
use super::*;
use crate::accessibility::Role;
use crate::animation::{Easing, MotionSpec, Spring, Tween};
use crate::effects::Shadow;
use crate::geometry::{Axis, Color};
use crate::scroll::ScrollState;
use std::time::Duration;

const ROW: Dp = Dp::new(40.0);
const LENGTH: Dp = Dp::new(100.0);
const ROWS: u32 = 60;
const TRANSFORM_ROUNDING: Dp = Dp::new(1e-6);
const POPOVER: Color = Color::rgb(0x00ff_00ff);
const SHARED: Color = Color::rgb(0x0000_ffff);
const REACHING_UP: Shadow = crate::constant!(Shadow::new(
    Color::rgb(0),
    Dp::ZERO,
    Point::new(Dp::ZERO, Dp::new(-60.0))
));

fn linear(ms: u64) -> Tween {
    Tween::new(Duration::from_millis(ms))
        .easing(Easing::Linear)
        .preserve_velocity(false)
}

fn row_color(row: u32) -> Color {
    Color::rgb(row + 1)
}

fn row_size(axis: Axis) -> Size {
    match axis {
        Axis::Vertical => Size::new(LENGTH, ROW),
        Axis::Horizontal => Size::new(ROW, LENGTH),
    }
}

fn plain_row(ui: &mut Ui, axis: Axis, row: u32) {
    let size = row_size(axis);
    let modifier = Modifier::new()
        .background(row_color(row))
        .tag(("row", row))
        .semantics_with(|semantics| semantics.role = Some(Role::ListItem));
    ui.key(row, modifier, |ui| {
        ui.spacer(size.width, size.height, Modifier::new());
    });
}

#[derive(Clone)]
struct List {
    axis: Axis,
    scroll: ScrollState,
    smooth: Option<MotionSpec>,
    rows: State<Vec<u32>>,
    row: fn(&mut Ui, Axis, u32),
}

impl List {
    fn new(axis: Axis) -> Self {
        Self {
            axis,
            scroll: ScrollState::new(axis),
            smooth: None,
            rows: State::new((0..ROWS).collect()),
            row: plain_row,
        }
    }

    fn smooth(self, spec: impl Into<MotionSpec>) -> Self {
        Self {
            smooth: Some(spec.into()),
            ..self
        }
    }

    fn rows(self, row: fn(&mut Ui, Axis, u32)) -> Self {
        Self { row, ..self }
    }

    fn compose(&self, ui: &mut Ui) {
        let (scroll, smooth, rows, row, axis) = (
            self.scroll.clone(),
            self.smooth,
            self.rows.clone(),
            self.row,
            self.axis,
        );
        ui.scoped("list", Modifier::new(), move |ui| {
            if let Some(spec) = smooth
                && let Err(error) = scroll.smooth(ui.motion(), spec)
            {
                ui.fail(error);
            }
            let rows = rows.clone();
            let size = Modifier::new().size(LENGTH, LENGTH);
            ui.scroll(scroll.clone(), size, move |ui| {
                for index in rows.get() {
                    row(ui, axis, index);
                }
            });
        });
    }

    fn view(&self) -> View {
        let list = self.clone();
        View::new(crate::platform::fixture::facts(), move |ui| {
            list.compose(ui);
        })
    }
}

fn start_along(axis: Axis, rect: Rect) -> Dp {
    axis.coordinate(rect.origin())
}

fn painted_rows(scene: &Scene) -> Result<Vec<(u32, Rect)>, TestError> {
    let fills = painted_fills(&scene.commands())?;
    Ok((fills.into_iter())
        .filter_map(|fill| {
            let row = (0..ROWS).find(|row| row_color(*row) == fill.color)?;
            Some((row, fill.rect))
        })
        .collect())
}

fn painted_row_numbers(scene: &Scene) -> Result<Vec<u32>, TestError> {
    Ok((painted_rows(scene)?.into_iter())
        .map(|(row, _)| row)
        .collect())
}

fn assert_viewport_covered(scene: &Scene, axis: Axis, at: u64) -> TestResult {
    let rows = painted_rows(scene)?;
    let (row, rect) = *rows.first().required("a painted row")?;
    let content = start_along(axis, rect) - ROW * f64::from(row);
    let shown_end = (content + ROW * f64::from(ROWS)).min(LENGTH);
    let mut spans: Vec<(Dp, Dp)> = (rows.iter())
        .map(|(_, rect)| {
            let start = start_along(axis, *rect);
            (start, start + axis.length(rect.size()))
        })
        .collect();
    spans.sort_by(|a, b| a.0.get().total_cmp(&b.0.get()));
    let mut covered = content.max(Dp::ZERO);
    for (start, end) in spans {
        if end <= covered {
            continue;
        }
        assert!(
            start <= covered + TRANSFORM_ROUNDING || covered >= shown_end,
            "at {at} ms nothing is painted from {covered:?} to {start:?}"
        );
        covered = covered.max(end);
    }
    assert!(
        covered + TRANSFORM_ROUNDING >= shown_end,
        "at {at} ms nothing is painted from {covered:?} to {shown_end:?}"
    );
    Ok(())
}

fn swipe(view: &mut View, scene: &mut Scene, rise_per_10_ms: Dp, moves: u64) -> TestResult {
    let from = Point::new(50.dp(), 50.dp());
    view.input(InputEvent::TouchDown(finger_at_millis(touch(1), from, 0)));
    let mut at = from;
    for step in 1..=moves {
        at = at.offset(Dp::ZERO, -rise_per_10_ms);
        view.input(InputEvent::TouchMove(finger_at_millis(
            touch(1),
            at,
            step * 10,
        )));
        show_frame(scene, view, WINDOW_SIZE, step * 10)?;
        assert_viewport_covered(scene, Axis::Vertical, step * 10)?;
    }
    let lift = moves * 10;
    view.input(InputEvent::TouchUp(finger_at_millis(touch(1), at, lift)));
    show_frame(scene, view, WINDOW_SIZE, lift + 10)?;
    Ok(())
}

fn assert_covered_while_the_renderer_plays(scene: &mut Scene, from_ms: u64) -> TestResult {
    for ms in (from_ms..=from_ms + 3000).step_by(5) {
        assert_viewport_covered(scene.at(ms), Axis::Vertical, ms)?;
    }
    Ok(())
}

fn settle(scene: &mut Scene, view: &mut View, from_ms: u64) -> TestResult {
    for ms in (from_ms..=from_ms + 3000).step_by(10) {
        show_frame(scene, view, WINDOW_SIZE, ms)?;
        assert_viewport_covered(scene, Axis::Vertical, ms)?;
    }
    assert!(!view.needs_frame());
    Ok(())
}

#[test]
fn a_tall_list_paints_only_the_rows_within_one_viewport_of_its_window() -> TestResult {
    for axis in Axis::ALL {
        let mut view = List::new(axis).view();
        let mut scene = Scene::default();
        show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
        assert_eq!(painted_row_numbers(&scene)?, [0, 1, 2, 3, 4], "{axis:?}");
    }
    Ok(())
}

#[test]
fn scrolling_paints_the_rows_coming_into_view_and_drops_the_rows_left_behind() -> TestResult {
    for axis in Axis::ALL {
        let list = List::new(axis);
        let mut view = list.view();
        let mut scene = Scene::default();
        show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
        list.scroll.jump_to(400.dp());
        show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
        let painted = painted_row_numbers(&scene)?;
        assert_eq!(painted, (7..=14).collect::<Vec<_>>(), "{axis:?}");
        assert_viewport_covered(&scene, axis, 10)?;
    }
    Ok(())
}

#[test]
fn culled_rows_keep_their_bounds_and_their_accessible_nodes() -> TestResult {
    let list = List::new(Axis::Vertical);
    let mut view = list.view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let far = Rect::new(Dp::ZERO, ROW * 30.0, LENGTH, ROW);
    assert_eq!(view.tagged_bounds(&("row", 30_u32))?, far);
    let items = (view.accessibility().nodes.values())
        .filter(|node| node.role == Role::ListItem)
        .count();
    assert_eq!(items, 60);
    let index = view.index_tagged(&("row", 30_u32)).required("row 30")?;
    let node = view.accessibility().nodes.get(&view.nodes[index].id);
    let node = node.required("the accessible node of row 30")?;
    assert_eq!((node.bounds, node.visible_bounds), (far, None));
    list.scroll.jump_to(ROW * 30.0 - 20.dp());
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    let near = Rect::new(Dp::ZERO, 20.dp(), LENGTH, ROW);
    assert_eq!(view.tagged_bounds(&("row", 30_u32))?, near);
    Ok(())
}

#[test]
fn stretching_past_the_start_keeps_every_shown_row_painted() -> TestResult {
    let list = List::new(Axis::Vertical);
    let mut view = list.view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    swipe(&mut view, &mut scene, -10.dp(), 10)?;
    assert!(list.scroll.stretch_distance() > 0.0);
    assert_covered_while_the_renderer_plays(&mut scene, 110)?;
    settle(&mut scene, &mut view, 110)?;
    assert_eq!(list.scroll.stretch_distance(), 0.0);
    Ok(())
}

#[test]
fn stretching_past_the_end_keeps_every_shown_row_painted() -> TestResult {
    let list = List::new(Axis::Vertical);
    let mut view = list.view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    list.scroll.jump_to(ROW * f64::from(ROWS) - LENGTH);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    swipe(&mut view, &mut scene, 10.dp(), 10)?;
    assert!(list.scroll.stretch_distance() < 0.0);
    assert_covered_while_the_renderer_plays(&mut scene, 110)?;
    settle(&mut scene, &mut view, 110)?;
    assert_eq!(list.scroll.stretch_distance(), 0.0);
    Ok(())
}

#[test]
fn a_fling_played_by_the_renderer_never_uncovers_the_viewport() -> TestResult {
    let list = List::new(Axis::Vertical);
    let mut view = list.view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    swipe(&mut view, &mut scene, 30.dp(), 6)?;
    let lifted = list.scroll.offset();
    let flung = painted_row_numbers(&scene)?;
    assert!(!flung.contains(&(ROWS - 1)), "{flung:?}");
    assert_covered_while_the_renderer_plays(&mut scene, 70)?;
    settle(&mut scene, &mut view, 70)?;
    assert!(list.scroll.offset() > lifted + LENGTH);
    let painted = painted_row_numbers(&scene)?;
    assert!(painted.len() <= 9, "{painted:?}");
    Ok(())
}

#[test]
fn a_smooth_scroll_played_by_the_renderer_never_uncovers_the_viewport() -> TestResult {
    let list = List::new(Axis::Vertical).smooth(linear(1000));
    let mut view = list.view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    list.scroll.scroll_by(1200.dp());
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    let swept = painted_row_numbers(&scene)?;
    assert_eq!(swept, (0..=34).collect::<Vec<_>>());
    assert_covered_while_the_renderer_plays(&mut scene, 10)?;
    settle(&mut scene, &mut view, 1010)?;
    assert_eq!(list.scroll.offset(), 1200.dp());
    let painted = painted_row_numbers(&scene)?;
    assert_eq!(painted, (27..=34).collect::<Vec<_>>());
    Ok(())
}

fn offsets_while_covered(
    list: &List,
    start: Dp,
    moves: &[(u64, Dp)],
) -> Result<Vec<Dp>, TestError> {
    let mut view = list.view();
    let mut scene = Scene::default();
    list.scroll.jump_to(start);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let mut offsets = Vec::new();
    let mut settling = 0;
    for &(ms, by) in moves {
        list.scroll.scroll_by(by);
        show_frame(&mut scene, &mut view, WINDOW_SIZE, ms)?;
        assert_covered_while_the_renderer_plays(&mut scene, ms)?;
        settling = ms;
    }
    for ms in (settling..=settling + 3000).step_by(5) {
        show_frame(&mut scene, &mut view, WINDOW_SIZE, ms)?;
        assert_viewport_covered(&scene, Axis::Vertical, ms)?;
        offsets.push(list.scroll.offset());
    }
    assert!(!view.needs_frame());
    Ok(offsets)
}

#[test]
fn a_smooth_scroll_that_overshoots_its_target_never_uncovers_the_viewport() -> TestResult {
    let start = 1000.dp();
    let aim = start + 95.dp();
    let springy =
        Tween::new(Duration::from_millis(600)).easing(Easing::cubic_bezier(0.3, 1.8, 0.6, 1.6)?);
    let specs = [
        MotionSpec::from(Spring::new(Duration::from_millis(600), 0.3)?),
        MotionSpec::from(springy),
        MotionSpec::from(springy.preserve_velocity(false)),
    ];
    let from_rest = [(10, aim - start)];
    let turned = [(10, aim - start), (60, start - aim)];
    for spec in specs {
        for moves in [&from_rest[..], &turned[..]] {
            let list = List::new(Axis::Vertical).smooth(spec);
            let offsets = offsets_while_covered(&list, start, moves)?;
            assert!(
                (offsets.iter()).any(|offset| *offset < start || *offset > aim),
                "{spec:?} {moves:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_resting_list_bound_to_a_motion_repaints_when_it_jumps_past_its_painted_rows() -> TestResult {
    let list = List::new(Axis::Vertical).smooth(linear(1000));
    let mut view = list.view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let painted = view.stats().painted_components;
    list.scroll.jump_to(60.dp());
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 20)?;
    assert_eq!(view.stats().painted_components, painted + 1);
    assert_viewport_covered(&scene, Axis::Vertical, 20)?;
    list.scroll.jump_to(1000.dp());
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 30)?;
    assert_viewport_covered(&scene, Axis::Vertical, 30)?;
    assert_eq!(view.stats().painted_components, painted + 2);
    Ok(())
}

fn shadowed_row(ui: &mut Ui, axis: Axis, row: u32) {
    let size = row_size(axis);
    let modifier = Modifier::new()
        .shadow(REACHING_UP, Dp::ZERO)
        .background(row_color(row));
    ui.key(row, modifier, |ui| {
        ui.spacer(size.width, size.height, Modifier::new());
    });
}

#[test]
fn a_row_whose_shadow_reaches_into_the_window_stays_painted() -> TestResult {
    let mut view = List::new(Axis::Vertical).rows(shadowed_row).view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let painted = painted_row_numbers(&scene)?;
    assert_eq!(painted, (0..=6).collect::<Vec<_>>());
    Ok(())
}

fn leaving_row(ui: &mut Ui, axis: Axis, row: u32) {
    let size = row_size(axis);
    let leaves = Modifier::new().transition(Transition::new(linear(1000)).exit(Presence::fade()));
    ui.key(row, leaves, |ui| {
        let fill = Modifier::new().background(row_color(row));
        ui.spacer(size.width, size.height, fill);
    });
}

#[test]
fn leaving_rows_paint_their_exit_and_afterwards_only_rows_near_the_window_are_painted() -> TestResult
{
    let list = List::new(Axis::Vertical).rows(leaving_row);
    let mut view = list.view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    list.rows
        .update(|rows| rows.retain(|row| ![1, 40].contains(row)));
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 500)?;
    let painted = painted_row_numbers(&scene)?;
    assert!(painted.contains(&1) && painted.contains(&40), "{painted:?}");
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 1500)?;
    assert_eq!(painted_row_numbers(&scene)?, [0, 2, 3, 4, 5]);
    Ok(())
}

fn row_with_popover(ui: &mut Ui, axis: Axis, row: u32) {
    plain_row(ui, axis, row);
    if row == 30 {
        let placed = Modifier::new()
            .position(Point::new(10.dp(), 10.dp()))
            .background(POPOVER);
        ui.layout(Arrangement::Overlay, placed, |ui| {
            ui.spacer(20.dp(), 20.dp(), Modifier::new());
        });
    }
}

#[test]
fn a_popover_placed_in_view_by_a_far_row_stays_painted() -> TestResult {
    let mut view = List::new(Axis::Vertical).rows(row_with_popover).view();
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let popovers: Vec<Rect> = (painted_fills(&scene.commands())?.into_iter())
        .filter(|fill| fill.color == POPOVER)
        .map(|fill| fill.rect)
        .collect();
    assert_eq!(popovers, [Rect::new(10.dp(), 10.dp(), 20.dp(), 20.dp())]);
    Ok(())
}

fn shared_badge(ui: &mut Ui) {
    ui.shared("badge", Modifier::new().transition(linear(1000)), |ui| {
        ui.spacer(20.dp(), 20.dp(), Modifier::new().background(SHARED));
    });
}

#[test]
fn a_shared_node_moving_out_of_a_far_row_flies_from_where_it_was_laid_out() -> TestResult {
    let moved = State::new(false);
    let scroll = ScrollState::new(Axis::Vertical);
    let (state, list) = (moved.clone(), scroll.clone());
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let (moved, list) = (state.get(), list.clone());
        ui.layout(Axis::Horizontal, Modifier::new(), move |ui| {
            let size = Modifier::new().size(LENGTH, LENGTH);
            ui.scroll(list, size, move |ui| {
                for row in 0..ROWS {
                    plain_row(ui, Axis::Vertical, row);
                    if row == 30 && !moved {
                        shared_badge(ui);
                    }
                }
            });
            ui.layout(
                Axis::Vertical,
                Modifier::new().offset(100.dp(), 0.dp()),
                |ui| {
                    if moved {
                        shared_badge(ui);
                    }
                },
            );
        });
    });
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    moved.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let badges = |scene: &Scene| -> Result<Vec<Rect>, TestError> {
        Ok((painted_fills(&scene.commands())?.into_iter())
            .filter(|fill| fill.color == SHARED)
            .map(|fill| fill.rect)
            .collect())
    };
    let [flying] = badges(scene.at(500))?[..] else {
        return Err(TestError::Absent("one flying badge"));
    };
    assert!(flying.y > ROW && flying.y < ROW * 31.0, "{flying:?}");
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 1000)?;
    assert_eq!(
        badges(&scene)?,
        [Rect::new(200.dp(), Dp::ZERO, 20.dp(), 20.dp())]
    );
    Ok(())
}

fn row_components(colors: &[State<Color>], scroll: &ScrollState) -> View {
    let (colors, scroll) = (colors.to_vec(), scroll.clone());
    View::new(crate::platform::fixture::facts(), move |ui| {
        let (colors, scroll) = (colors.clone(), scroll.clone());
        ui.scoped("list", Modifier::new(), move |ui| {
            let colors = colors.clone();
            let size = Modifier::new().size(LENGTH, LENGTH);
            ui.scroll(scroll.clone(), size, move |ui| {
                for (row, color) in colors.iter().enumerate() {
                    let color = color.clone();
                    ui.scoped(row, Modifier::new(), move |ui| {
                        let fill = Modifier::new().background(color.get());
                        ui.spacer(LENGTH, ROW, fill);
                    });
                }
            });
        });
    })
}

#[test]
fn a_hundred_row_list_paints_only_the_row_components_near_its_window() -> TestResult {
    let colors: Vec<_> = (0..100).map(|row| State::new(row_color(row))).collect();
    let scroll = ScrollState::new(Axis::Vertical);
    let mut view = row_components(&colors, &scroll);
    let mut scene = Scene::default();
    let before = view.stats().painted_components;
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let list_and_five_rows = 6;
    assert_eq!(view.stats().painted_components, before + list_and_five_rows);
    assert_eq!(painted_row_numbers(&scene)?, [0, 1, 2, 3, 4]);
    let painted = view.stats().painted_components;
    colors[50].set(POPOVER);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    let only_the_list_around_the_changed_row = 1;
    assert_eq!(
        view.stats().painted_components,
        painted + only_the_list_around_the_changed_row
    );
    assert!(!view.needs_frame());
    scroll.jump_to(ROW * 50.0);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 20)?;
    let shown: Vec<Rect> = (painted_fills(&scene.commands())?.into_iter())
        .filter(|fill| fill.color == POPOVER)
        .map(|fill| fill.rect)
        .collect();
    assert_eq!(shown, [Rect::new(Dp::ZERO, Dp::ZERO, LENGTH, ROW)]);
    Ok(())
}

#[test]
fn rows_wrapped_in_a_column_are_culled_like_rows_placed_in_the_scroll() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let list = list.clone();
        ui.scoped("list", Modifier::new(), move |ui| {
            let size = Modifier::new().size(LENGTH, LENGTH);
            ui.scroll(list.clone(), size, |ui| {
                ui.layout(Axis::Vertical, Modifier::new(), |ui| {
                    for row in 0..50 {
                        plain_row(ui, Axis::Vertical, row);
                    }
                });
            });
        });
    });
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(painted_row_numbers(&scene)?, [0, 1, 2, 3, 4]);
    scroll.jump_to(400.dp());
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert_eq!(painted_row_numbers(&scene)?, (7..=14).collect::<Vec<_>>());
    assert_viewport_covered(&scene, Axis::Vertical, 10)?;
    Ok(())
}

#[test]
fn rows_of_a_component_moved_by_its_transition_stay_painted_while_the_renderer_plays() -> TestResult
{
    let lifted = State::new(false);
    let scroll = ScrollState::new(Axis::Vertical);
    let (state, list) = (lifted.clone(), scroll.clone());
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let (state, list) = (state.clone(), list.clone());
        let size = Modifier::new().size(LENGTH, LENGTH);
        ui.scroll(list, size, move |ui| {
            let upward = if state.get() { -1000.dp() } else { Dp::ZERO };
            let moves = (Modifier::new().offset(Dp::ZERO, upward)).transition(linear(1000));
            ui.scoped("column", moves, |ui| {
                ui.layout(Axis::Vertical, Modifier::new(), |ui| {
                    for row in 0..ROWS {
                        plain_row(ui, Axis::Vertical, row);
                    }
                });
            });
        });
    });
    let mut scene = Scene::default();
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    assert_eq!(painted_row_numbers(&scene)?, [0, 1, 2, 3, 4]);
    lifted.set(true);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert_covered_while_the_renderer_plays(&mut scene, 10)?;
    Ok(())
}
