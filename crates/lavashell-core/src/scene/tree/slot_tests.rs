// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::animation::{
    Animatable, Animation, Direction, Easing, Keyframe, Keyframes, Motion, MotionError, MotionSpec,
    Playback, Playing, Program, Repeat, Spring, Timing, Tween, Vector, VectorSpace,
};
use crate::float_asserts::same_f64;
use crate::geometry::{Axis, Point, Viewport};
use crate::test_error::{TestError, TestResult};
use crate::units::Dp;
use std::time::Duration;

const START: Duration = Duration::from_millis(1_000);

const FROM_START: Timing = Timing::from_start(START);

fn playing_from_start(end: f64, program: Program<f64>) -> Result<Playing<f64>, MotionError> {
    Playing::new(end, program, FROM_START)
}

fn from_start(end: f64, program: Program<f64>) -> Result<Slot<f64>, MotionError> {
    Ok(Slot::Motion(Box::new(playing_from_start(end, program)?)))
}

fn target_program(to: f64, velocity: f64, spec: MotionSpec) -> Result<Program<f64>, TestError> {
    let step = f64::visible_step(Viewport::default().pixel());
    let [to, velocity] = [[to], [velocity]].map(Vector::try_new);
    Ok(Program::target(Vector::zero(), to?, velocity?, spec, step)?)
}

fn assert_same_samples(motion: &Motion, animation: &Animation<f64>, slot: &Slot<f64>) {
    for millis in [0, 16, 40, 120, 333, 700, 1_250, 2_000, 6_000] {
        let now = START + Duration::from_millis(millis);
        motion.advance(now);
        let (slotted, current) = (slot.at(now), animation.get());
        assert!(
            same_f64(slotted, current),
            "{millis} ms after the start: {slotted} differs from {current}"
        );
    }
}

fn started() -> Result<(Motion, Animation<f64>), TestError> {
    let motion = Motion::default();
    let animation = motion.animation(0.0_f64)?;
    motion.advance(START);
    Ok((motion, animation))
}

#[test]
fn a_tween_in_a_slot_equals_the_samples_of_the_animation() -> TestResult {
    let (motion, animation) = started()?;
    let tween = Tween::new(Duration::from_millis(300))
        .delay(Duration::from_millis(30))
        .easing(Easing::QuartOut);
    animation.animate_to(1.0, tween)?;
    let program = target_program(1.0, 0.0, MotionSpec::Tween(tween))?;
    assert_same_samples(&motion, &animation, &from_start(1.0, program)?);
    Ok(())
}

#[test]
fn a_spring_with_a_starting_velocity_in_a_slot_equals_the_samples_of_the_animation() -> TestResult {
    let (motion, animation) = started()?;
    let spring = Spring::new(Duration::from_millis(400), 0.6)?;
    animation.animate_to_with_velocity(2.0, Vector::try_new([-3.0])?, spring)?;
    let program = target_program(2.0, -3.0, MotionSpec::Spring(spring))?;
    assert_same_samples(&motion, &animation, &from_start(2.0, program)?);
    Ok(())
}

#[test]
fn keyframes_played_back_in_a_slot_equal_the_samples_of_the_animation() -> TestResult {
    let (motion, animation) = started()?;
    let frames = Keyframes::new([
        Keyframe::new(Duration::ZERO, 0.0_f64),
        Keyframe::new(Duration::from_millis(200), 1.0).easing(Easing::Linear),
        Keyframe::new(Duration::from_millis(500), 0.25).tangent(Vector::try_new([2.0])?),
    ])?;
    let playback = Playback {
        repeat: Repeat::Count(3),
        direction: Direction::Alternate,
    };
    animation.play(frames.clone(), playback);
    let program = Program::Frames { frames, playback };
    assert_same_samples(&motion, &animation, &from_start(0.25, program)?);
    Ok(())
}

#[test]
fn the_next_change_of_a_tree_follows_the_motions_in_its_slots() -> TestResult {
    let tween = target_program(
        1.0,
        0.0,
        MotionSpec::Tween(Tween::new(Duration::from_millis(300))),
    )?;
    let fading = Group {
        opacity: from_start(1.0, tween.clone())?,
        ..Group::default()
    };
    let mut tree = SceneTree::default();
    let insert = Change::Insert {
        id: SceneNodeId(1),
        parent: None,
        index: 0,
        node: Node::Group(fading),
    };
    tree.apply_change(SceneTree::ROOT, insert)?;
    let after = |millis| START + Duration::from_millis(millis);
    assert_eq!(
        tree.snapshot().next_change(Duration::from_millis(400)),
        Some(START)
    );
    assert_eq!(tree.snapshot().next_change(after(100)), Some(after(100)));
    assert_eq!(tree.snapshot().next_change(after(300)), None);
    let paused = Timing {
        paused: Some(after(100)),
        ..FROM_START
    };
    let pause = Change::SetSlot {
        id: SceneNodeId(1),
        slot: SlotChange::Opacity(Slot::Motion(Box::new(Playing::new(
            1.0,
            tween.clone(),
            paused,
        )?))),
    };
    tree.apply_change(SceneTree::ROOT, pause)?;
    assert_eq!(tree.snapshot().next_change(after(100)), None);
    let playing = Change::SetSlot {
        id: SceneNodeId(1),
        slot: SlotChange::Opacity(from_start(1.0, tween)?),
    };
    let removed = Change::Remove { id: SceneNodeId(1) };
    for (change, next) in [(playing, Some(after(100))), (removed, None)] {
        tree.apply_change(SceneTree::ROOT, change)?;
        assert_eq!(tree.snapshot().next_change(after(100)), next);
    }
    Ok(())
}

#[test]
fn a_delayed_tween_changes_first_when_its_delay_ends() -> TestResult {
    let tween = Tween::new(Duration::from_millis(300)).delay(Duration::from_millis(200));
    let program = target_program(1.0, 0.0, MotionSpec::Tween(tween))?;
    let delayed = playing_from_start(1.0, program)?;
    let after = |millis| START + Duration::from_millis(millis);
    assert_eq!(delayed.next_change(after(50)), Some(after(200)));
    assert_eq!(delayed.next_change(after(250)), Some(after(250)));
    assert_eq!(delayed.next_change(after(500)), None);
    Ok(())
}

#[test]
fn a_clamp_with_crossed_or_missing_bounds_still_moves_the_group() {
    let crossed = Clamp {
        min: Dp::new(40.0),
        max: Dp::new(10.0),
        axis: Axis::Vertical,
        scale: -1.0,
    };
    assert_eq!(
        crossed.translation(Dp::new(25.0)),
        Point::new(Dp::ZERO, Dp::new(-10.0))
    );
    let missing = Clamp {
        min: Dp::new(f64::NAN),
        max: Dp::new(f64::NAN),
        ..crossed
    };
    assert_eq!(
        missing.translation(Dp::new(25.0)),
        Point::new(Dp::ZERO, Dp::new(-25.0))
    );
}

#[test]
fn presented_reports_live_nodes_and_clamp_translation_snapping() -> TestResult {
    let step = Dp::visible_step(Viewport::default().pixel());
    let offset = Program::target(
        Vector::zero(),
        Vector::try_new([100.0])?,
        Vector::zero(),
        MotionSpec::Tween(Tween::new(Duration::from_millis(200))),
        step,
    )?;
    let scroll_group = Group {
        transform: Slot::Motion(Box::new(TransformMotion::Clamp {
            offset: Playing::new(Dp::new(100.0), offset, FROM_START)?,
            clamp: Clamp {
                min: Dp::ZERO,
                max: Dp::new(100.0),
                axis: Axis::Vertical,
                scale: -1.0,
            },
        })),
        ..Group::default()
    };
    let mut tree = SceneTree::default();
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(1),
            parent: None,
            index: 0,
            node: Node::Group(scroll_group),
        },
    )?;
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(2),
            parent: None,
            index: 1,
            node: Node::Group(Group::default()),
        },
    )?;
    let snapshot = tree.snapshot();
    let presented = snapshot.at(START);
    let scroll_key = NodeKey::new(SceneTree::ROOT, SceneNodeId(1));
    let static_key = NodeKey::new(SceneTree::ROOT, SceneNodeId(2));
    let absent_key = NodeKey::new(SceneTree::ROOT, SceneNodeId(3));
    assert!(presented.contains_node(scroll_key));
    assert!(presented.contains_node(static_key));
    assert!(!presented.contains_node(absent_key));
    assert_eq!(
        group_snapping(presented),
        [(scroll_key, true), (static_key, false)]
    );

    let plain_scroll_key = NodeKey::new(SceneTree::ROOT, SceneNodeId(4));
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(4),
            parent: None,
            index: 2,
            node: Node::Group(Group {
                transform: Slot::Value(Affine::translate(Point::new(Dp::ZERO, Dp::new(-12.3)))),
                translation_alignment: TranslationAlignment::Pixel,
                ..Group::default()
            }),
        },
    )?;
    tree.apply_change(
        SceneTree::ROOT,
        Change::SetSlot {
            id: SceneNodeId(4),
            slot: SlotChange::Transform(Slot::Value(Affine::translate(Point::new(
                Dp::ZERO,
                Dp::new(-45.6),
            )))),
        },
    )?;
    let updated = tree.snapshot();
    assert_eq!(
        group_snapping(updated.at(START)),
        [
            (scroll_key, true),
            (static_key, false),
            (plain_scroll_key, true),
        ]
    );
    Ok(())
}

#[test]
fn a_stretch_motion_reports_next_change_after_its_delay_until_it_finishes() -> TestResult {
    let bounds = Rect::new(Dp::ZERO, Dp::ZERO, Dp::new(100.0), Dp::new(100.0));
    let spring = StretchSpring::new(
        0.0,
        crate::units::DpPerSecond::new(-1000.0),
        Dp::new(100.0),
        crate::units::Density::ONE,
        Duration::from_millis(80),
    )
    .ok_or(TestError::Absent("delayed stretch spring"))?;
    let total = spring.total_duration();
    let motion = EdgeStretchMotion {
        bounds,
        axis: Axis::Vertical,
        timing: FROM_START,
        curve: StretchCurve::Spring(spring),
    };
    let mut tree = SceneTree::default();
    tree.apply_change(
        SceneTree::ROOT,
        Change::Insert {
            id: SceneNodeId(1),
            parent: None,
            index: 0,
            node: Node::Group(Group {
                stretch: Some(Box::new(Slot::Motion(Box::new(motion)))),
                ..Group::default()
            }),
        },
    )?;
    let snapshot = tree.snapshot();
    assert_eq!(
        snapshot.next_change(START + Duration::from_millis(20)),
        Some(START + Duration::from_millis(80))
    );
    assert_eq!(
        snapshot.next_change(START + Duration::from_millis(100)),
        Some(START + Duration::from_millis(100))
    );
    assert_eq!(snapshot.next_change(START + total), None);
    Ok(())
}

struct SnappingRecorder(Vec<(NodeKey, bool)>);

impl PaintVisitor<'_> for SnappingRecorder {
    type Saved = ();

    fn group(&mut self, group: PlacedGroup) {
        self.0.push((group.key, group.snaps_translation));
    }

    fn graft(&mut self, _: NodeKey, _: NamespaceId) {}

    fn leaf(&mut self, _: PlacedLeaf<'_>) {}

    fn exit(&mut self, (): ()) {}
}

fn group_snapping(presented: Presented<'_>) -> Vec<(NodeKey, bool)> {
    let mut recorder = SnappingRecorder(Vec::new());
    presented.paint_order().walk(&mut recorder);
    recorder.0
}
