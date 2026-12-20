// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::scene::Affine;
use crate::scene::tree::EdgeStretch;

fn transform_slots(changes: &[Change]) -> Vec<Slot<Affine>> {
    (changes.iter())
        .filter_map(|change| match change {
            Change::SetSlot {
                slot: SlotChange::Transform(slot),
                ..
            } => Some(slot.clone()),
            _ => None,
        })
        .collect()
}

fn stretch_slots(changes: &[Change]) -> Vec<Option<Slot<EdgeStretch>>> {
    (changes.iter())
        .filter_map(|change| match change {
            Change::SetSlot {
                slot: SlotChange::Stretch(slot),
                ..
            } => Some(slot.clone()),
            _ => None,
        })
        .collect()
}

fn translated(y: Dp) -> Slot<Affine> {
    Slot::Value(Affine::translate(Point::new(Dp::ZERO, y)))
}

fn assert_unchanged_work(before: ViewStats, after: ViewStats) {
    assert_eq!(after.root_compositions, before.root_compositions);
    assert_eq!(after.component_compositions, before.component_compositions);
    assert_eq!(after.painted_components, before.painted_components);
    assert_eq!(after.layouts, before.layouts);
    assert_eq!(after.paints, before.paints);
    assert_eq!(after.accessibility_builds, before.accessibility_builds);
}

fn scrollable_rows(scroll: &ScrollState, rows: u32, activations: &[State<u32>]) -> View {
    let list = scroll.clone();
    let activations = activations.to_vec();
    View::new(crate::platform::fixture::facts(), move |ui| {
        let (list, activations) = (list.clone(), activations.clone());
        ui.scoped("list", Modifier::new(), move |ui| {
            let activations = activations.clone();
            ui.scroll(
                list.clone(),
                Modifier::new().size(100.dp(), 100.dp()),
                move |ui| {
                    for row in 0..rows {
                        let color = Color::rgb(row + 1);
                        let activation =
                            activations.get(usize::try_from(row).unwrap_or(0)).cloned();
                        ui.scoped(row, Modifier::new(), move |ui| {
                            let mut modifier = Modifier::new().background(color).tag(("row", row));
                            if let Some(count) = activation.clone() {
                                modifier =
                                    modifier.on_activate(move |_| count.update(|hits| *hits += 1));
                            }
                            ui.spacer(100.dp(), 40.dp(), modifier);
                        });
                    }
                },
            );
        });
    })
}

#[test]
fn a_multi_frame_touch_drag_and_fling_updates_only_the_scroll_slot_without_composing() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let activations: Vec<_> = (0..5).map(|_| State::new(0)).collect();
    let mut scene = Scene::default();
    let mut view = scrollable_rows(&scroll, 5, &activations);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    view.input(InputEvent::TouchDown(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 80.dp()),
        0,
    )));
    assert!(!view.needs_compose());

    for (ms, y, expected_offset) in [
        (10, 62.dp(), 10.dp()),
        (20, 47.dp(), 25.dp()),
        (30, 32.dp(), 40.dp()),
    ] {
        view.input(InputEvent::TouchMove(finger_at_millis(
            touch(1),
            Point::new(50.dp(), y),
            ms,
        )));
        assert!(!view.needs_compose(), "{ms} ms");
        assert!(view.needs_slot_update(), "{ms} ms");
        let changes = frame(&mut scene, &mut view, WINDOW_SIZE, ms)?;
        assert_eq!(changes.len(), 1, "{ms} ms");
        assert!(
            transform_slots(&changes) == [translated(-expected_offset)],
            "{ms} ms"
        );
    }

    view.input(InputEvent::TouchUp(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 32.dp()),
        35,
    )));
    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());
    let fling = frame(&mut scene, &mut view, WINDOW_SIZE, 40)?;
    assert_eq!(fling.len(), 2);
    assert_eq!(motions(&fling), 2);
    assert_eq!(transform_slots(&fling).len(), 1);
    assert_eq!(stretch_slots(&fling).len(), 1);
    assert!(!view.needs_frame());
    assert_unchanged_work(before, view.stats());

    let edge_rest = view.next_deadline().required("the edge hit deadline")?;
    let edge_rest_ms = edge_rest.as_secs() * 1_000 + u64::from(edge_rest.subsec_millis());
    let reached_edge = frame(&mut scene, &mut view, WINDOW_SIZE, edge_rest_ms + 1)?;
    assert_eq!(reached_edge.len(), 1);
    assert!(transform_slots(&reached_edge) == [translated(-100.dp())]);
    assert_eq!(motions(&reached_edge), 0);
    assert!(!view.needs_frame());
    assert_unchanged_work(before, view.stats());

    let stretch_rest = view
        .next_deadline()
        .required("the stretch absorb rest deadline")?;
    let stretch_rest_ms = stretch_rest.as_secs() * 1_000 + u64::from(stretch_rest.subsec_millis());
    let settled = frame(&mut scene, &mut view, WINDOW_SIZE, stretch_rest_ms + 1)?;
    assert_eq!(settled.len(), 1);
    assert!(stretch_slots(&settled) == [None]);
    assert_eq!(motions(&settled), 0);
    assert!(!view.needs_frame());
    assert_eq!(view.next_deadline(), None);
    assert_unchanged_work(before, view.stats());
    Ok(())
}

#[test]
fn an_in_bounds_fling_updates_only_the_transform_slot_without_stretch() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut scene = Scene::default();
    let mut view = scrollable_rows(&scroll, 5, &[]);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    view.input(InputEvent::TouchDown(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 80.dp()),
        0,
    )));
    for (ms, y) in [(10, 69.dp()), (20, 66.dp()), (30, 63.dp())] {
        view.input(InputEvent::TouchMove(finger_at_millis(
            touch(1),
            Point::new(50.dp(), y),
            ms,
        )));
        let changes = frame(&mut scene, &mut view, WINDOW_SIZE, ms)?;
        assert_eq!(changes.len(), 1, "{ms} ms");
        assert!(stretch_slots(&changes).is_empty(), "{ms} ms");
    }
    view.input(InputEvent::TouchUp(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 63.dp()),
        35,
    )));
    let fling = frame(&mut scene, &mut view, WINDOW_SIZE, 40)?;
    assert_eq!(fling.len(), 1);
    assert!(stretch_slots(&fling).is_empty());
    assert_eq!(motions(&fling), 1);
    assert!(!view.needs_frame());
    assert_unchanged_work(before, view.stats());

    let rest = view.next_deadline().required("the fling rest deadline")?;
    let rest_ms = rest.as_secs() * 1_000 + u64::from(rest.subsec_millis());
    let settled = frame(&mut scene, &mut view, WINDOW_SIZE, rest_ms + 1)?;
    assert_eq!(settled.len(), 1);
    assert_eq!(motions(&settled), 0);
    assert!(!view.needs_frame());
    assert_eq!(view.next_deadline(), None);
    assert_unchanged_work(before, view.stats());
    Ok(())
}

#[test]
fn wheel_scrolling_updates_the_scroll_slot_without_layout_paint_or_accessibility() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut scene = Scene::default();
    let mut view = scrollable_rows(&scroll, 5, &[]);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    for (ms, delta, expected) in [(10, 20.dp(), 20.dp()), (20, 25.dp(), 45.dp())] {
        view.input(InputEvent::Scroll {
            at: Point::new(50.dp(), 50.dp()),
            delta: Point::new(Dp::ZERO, delta),
        });
        assert!(!view.needs_compose(), "{ms} ms");
        assert!(view.needs_slot_update(), "{ms} ms");
        let changes = frame(&mut scene, &mut view, WINDOW_SIZE, ms)?;
        assert_eq!(changes.len(), 1, "{ms} ms");
        assert!(
            transform_slots(&changes) == [translated(-expected)],
            "{ms} ms"
        );
        assert!(!view.needs_frame(), "{ms} ms");
        assert!(!view.needs_compose(), "{ms} ms");
        assert!(!view.needs_slot_update(), "{ms} ms");
    }
    assert_unchanged_work(before, view.stats());
    Ok(())
}

#[test]
fn scrolling_past_culled_rows_repaints_to_reveal_them() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut scene = Scene::default();
    let mut view = scrollable_rows(&scroll, 30, &[]);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, 30.dp()),
    });
    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());
    let within = frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert_eq!(within.len(), 1);
    assert_unchanged_work(before, view.stats());

    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, 400.dp()),
    });
    assert!(view.needs_compose());
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 20)?;
    assert_eq!(view.stats().layouts, before.layouts);
    assert_eq!(view.stats().paints, before.paints + 1);
    let revealed = painted_fills(&scene.commands())?;
    assert!(revealed.iter().any(|fill| fill.color == Color::rgb(11)));
    Ok(())
}

#[test]
fn hit_testing_after_a_slot_only_touch_drag_hits_the_row_at_its_new_visual_position() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let activations: Vec<_> = (0..5).map(|_| State::new(0)).collect();
    let mut scene = Scene::default();
    let mut view = scrollable_rows(&scroll, 5, &activations);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    view.input(InputEvent::TouchDown(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 90.dp()),
        0,
    )));
    view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 2.dp()),
        10,
    )));
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert!(transform_slots(&changes) == [translated(-80.dp())]);
    assert_unchanged_work(before, view.stats());

    press_and_release_at(&mut view, Point::new(50.dp(), 60.dp()));
    assert_eq!(
        activations.iter().map(State::get).collect::<Vec<_>>(),
        [0, 0, 0, 1, 0]
    );
    Ok(())
}

#[test]
fn follow_scroll_moves_in_lockstep_via_slots_without_composing() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let list = list.clone();
        ui.layout(Axis::Horizontal, Modifier::new(), move |ui| {
            ui.scroll(
                list.clone(),
                Modifier::new().size(100.dp(), 100.dp()),
                |ui| {
                    ui.spacer(100.dp(), 200.dp(), Modifier::new().background(Color::WHITE));
                },
            );
            ui.spacer(
                10.dp(),
                20.dp(),
                Modifier::new()
                    .follow_scroll(list, 50.dp())
                    .background(Color::WHITE),
            );
        });
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, 40.dp()),
    });
    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert_eq!(changes.len(), 2);
    let slots = transform_slots(&changes);
    assert!(slots.contains(&translated(-40.dp())));
    assert!(slots.contains(&translated(20.dp())));
    assert!(!view.needs_frame());
    assert_unchanged_work(before, view.stats());
    Ok(())
}

#[test]
fn wheel_scrolling_past_the_end_clamps_without_overscroll_or_jump_on_drag_or_growth() -> TestResult
{
    let scroll = ScrollState::new(Axis::Vertical);
    let rows = State::new(5_u32);
    let (list, count) = (scroll.clone(), rows.clone());
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let rows = count.get();
        ui.scroll(
            list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            move |ui| {
                for row in 0..rows {
                    ui.spacer(
                        100.dp(),
                        40.dp(),
                        Modifier::new().background(Color::rgb(row + 1)),
                    );
                }
            },
        );
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;

    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, 150.dp()),
    });
    assert_eq!(scroll.offset(), 100.dp());
    assert_eq!(scroll.stretch_distance(), 0.0);
    let slot_changes = frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert!(transform_slots(&slot_changes) == [translated(-100.dp())]);
    assert!(stretch_slots(&slot_changes).is_empty());
    assert_eq!(scroll.stretch_distance(), 0.0);

    view.input(InputEvent::TouchDown(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 50.dp()),
        20,
    )));
    view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 68.dp()),
        30,
    )));
    assert_eq!(scroll.stretch_distance(), 0.0);
    assert_eq!(scroll.offset(), 90.dp());
    view.input(InputEvent::TouchUp(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 68.dp()),
        35,
    )));

    scroll.jump_to(500.dp());
    assert_eq!(scroll.offset(), 100.dp());
    assert_eq!(scroll.stretch_distance(), 0.0);
    rows.set(10);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 40)?;
    assert_eq!(scroll.offset(), 100.dp());
    assert_eq!(scroll.stretch_distance(), 0.0);
    Ok(())
}

#[test]
fn nested_scroll_containers_update_both_slots_and_hit_test_without_composing() -> TestResult {
    let outer = ScrollState::new(Axis::Vertical);
    let inner = ScrollState::new(Axis::Horizontal);
    let hits = State::new(0_u32);
    let (outer_list, inner_list, hit_count) = (outer.clone(), inner.clone(), hits.clone());
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let (inner_list, hit_count) = (inner_list.clone(), hit_count.clone());
        ui.scroll(
            outer_list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            move |ui| {
                ui.spacer(100.dp(), 40.dp(), Modifier::new());
                let hit_count = hit_count.clone();
                ui.scroll(
                    inner_list.clone(),
                    Modifier::new().size(100.dp(), 100.dp()),
                    move |ui| {
                        ui.spacer(60.dp(), 100.dp(), Modifier::new());
                        let hit_count = hit_count.clone();
                        ui.spacer(
                            60.dp(),
                            100.dp(),
                            Modifier::new()
                                .tag("target")
                                .background(Color::WHITE)
                                .on_activate(move |_| hit_count.update(|n| *n += 1)),
                        );
                        ui.spacer(80.dp(), 100.dp(), Modifier::new());
                    },
                );
                ui.spacer(100.dp(), 60.dp(), Modifier::new());
            },
        );
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, 30.dp()),
    });
    assert!(view.needs_slot_update());
    let vertical = frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert!(transform_slots(&vertical) == [translated(-30.dp())]);

    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(20.dp(), Dp::ZERO),
    });
    assert!(view.needs_slot_update());
    let horizontal = frame(&mut scene, &mut view, WINDOW_SIZE, 20)?;
    assert!(
        transform_slots(&horizontal)
            == [Slot::Value(Affine::translate(Point::new(
                -20.dp(),
                Dp::ZERO
            )))]
    );
    assert_unchanged_work(before, view.stats());
    assert_eq!(
        view.tagged_bounds(&"target")?,
        Rect::new(40.dp(), 10.dp(), 60.dp(), 100.dp())
    );
    press_and_release_at(&mut view, Point::new(50.dp(), 50.dp()));
    assert_eq!(hits.get(), 1);
    Ok(())
}

#[test]
fn a_scroll_inside_a_retained_component_updates_its_slot_without_repainting_the_component()
-> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        let list = list.clone();
        ui.scoped("card", Modifier::new().padding(10.dp()), move |ui| {
            ui.scroll(
                list.clone(),
                Modifier::new().size(100.dp(), 100.dp()),
                |ui| {
                    ui.spacer(100.dp(), 60.dp(), Modifier::new().tag("top"));
                    ui.spacer(100.dp(), 140.dp(), Modifier::new().tag("bottom"));
                },
            );
        });
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, 35.dp()),
    });
    assert!(view.needs_slot_update());
    let changes = frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert!(transform_slots(&changes) == [translated(-35.dp())]);
    assert!(!view.needs_frame());
    assert_unchanged_work(before, view.stats());
    assert_eq!(
        view.tagged_bounds(&"bottom")?,
        Rect::new(10.dp(), 35.dp(), 100.dp(), 140.dp())
    );
    Ok(())
}

#[test]
fn overscroll_stretch_and_rebound_run_through_scroll_slots_without_composing() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let mut scene = Scene::default();
    let mut view = scrollable_rows(&scroll, 5, &[]);
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();

    view.input(InputEvent::TouchDown(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 20.dp()),
        0,
    )));
    view.input(InputEvent::TouchMove(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 60.dp()),
        10,
    )));
    assert!(scroll.stretch_distance() > 0.0);
    assert_eq!(scroll.offset(), Dp::ZERO);
    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());
    let stretched = frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert_eq!(stretched.len(), 1);
    assert!(transform_slots(&stretched).is_empty());
    let [Some(Slot::Value(edge_stretch))] = stretch_slots(&stretched)[..] else {
        return Err(TestError::Absent("one stretched value slot"));
    };
    assert!(edge_stretch.y > 0.0);
    assert_eq!(edge_stretch.x, 0.0);
    assert_unchanged_work(before, view.stats());

    view.input(InputEvent::TouchUp(finger_at_millis(
        touch(1),
        Point::new(50.dp(), 60.dp()),
        20,
    )));
    assert!(!view.needs_compose());
    assert!(view.needs_slot_update());
    let rebound = frame(&mut scene, &mut view, WINDOW_SIZE, 25)?;
    assert_eq!(rebound.len(), 1);
    assert_eq!(motions(&rebound), 1);
    assert!(!view.needs_frame());
    assert_unchanged_work(before, view.stats());

    let rest = view
        .next_deadline()
        .required("the stretch spring rest deadline")?;
    let rest_ms = rest.as_secs() * 1_000 + u64::from(rest.subsec_millis());
    let settled = frame(&mut scene, &mut view, WINDOW_SIZE, rest_ms + 1)?;
    assert_eq!(settled.len(), 1);
    assert!(stretch_slots(&settled) == [None]);
    assert_eq!(motions(&settled), 0);
    assert!(!view.needs_frame());
    assert_eq!(view.next_deadline(), None);
    assert_unchanged_work(before, view.stats());
    Ok(())
}

#[test]
fn reading_scroll_offset_in_composition_still_recomposes_reactively() -> TestResult {
    let scroll = ScrollState::new(Axis::Vertical);
    let list = scroll.clone();
    let observed = State::new(Dp::ZERO);
    let seen = observed.clone();
    let mut scene = Scene::default();
    let mut view = View::new(crate::platform::fixture::facts(), move |ui| {
        seen.set(list.offset());
        ui.scroll(
            list.clone(),
            Modifier::new().size(100.dp(), 100.dp()),
            |ui| {
                ui.spacer(100.dp(), 200.dp(), Modifier::new().background(Color::WHITE));
            },
        );
    });
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 0)?;
    let before = view.stats();
    assert_eq!(observed.get(), Dp::ZERO);

    view.input(InputEvent::Scroll {
        at: Point::new(50.dp(), 50.dp()),
        delta: Point::new(Dp::ZERO, 30.dp()),
    });
    assert!(view.needs_compose());
    show_frame(&mut scene, &mut view, WINDOW_SIZE, 10)?;
    assert_eq!(view.stats().root_compositions, before.root_compositions + 1);
    assert_eq!(observed.get(), 30.dp());
    Ok(())
}
