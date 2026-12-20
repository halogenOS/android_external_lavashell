// SPDX-License-Identifier: GPL-3.0-only
use super::test_changes::{fill, square, white_fill};
use super::*;
use crate::animation::{MotionSpec, Playing, Program, Timing, Vector};
use crate::geometry::{Axis, PixelSize, Point};
use crate::image::{Image, ImageFit, StreamId, StreamImage};
use crate::scene::Affine;
use crate::test_error::{TestError, TestResult};
use crate::units::{Dp, DpExt, NonNegativeDp, Radians};
use std::time::Duration;

fn read<T: serde::de::DeserializeOwned>(
    value: &impl serde::Serialize,
) -> Result<T, postcard::Error> {
    postcard::from_bytes(&postcard::to_allocvec(value)?)
}

#[test]
fn a_packet_reads_back_with_its_commands_and_their_footprint() -> TestResult {
    let written = Packet::new(Arc::from([white_fill(square()), DrawCommand::Opacity(0.5)]))?;
    let packet: Packet = read(&written)?;
    assert_eq!(packet.commands(), written.commands());
    assert_eq!(packet.footprint(), written.footprint());
    assert_ne!(packet.generation(), written.generation());
    Ok(())
}

#[test]
fn changes_read_back_one_at_a_time_as_the_same_changes() -> TestResult {
    let program = Program::target(
        Vector::try_new([0.0])?,
        Vector::try_new([40.0])?,
        Vector::try_new([0.0])?,
        MotionSpec::Instant,
        0.01,
    )?;
    let timing = Timing::from_start(Duration::from_millis(100));
    let scroll = TransformMotion::Clamp {
        offset: Playing::new(40.dp(), program, timing)?,
        clamp: Clamp {
            min: Dp::ZERO,
            max: 30.dp(),
            axis: Axis::Vertical,
            scale: -1.0,
        },
    };
    let group = Group {
        transform: Slot::Motion(Box::new(scroll)),
        opacity: Slot::Value(0.5),
        clip: None,
        scope: Some(
            GroupScope::Effect {
                bounds: square(),
                blur: NonNegativeDp::try_new(2.dp())?,
                filter: None,
            }
            .into(),
        ),
        translation_alignment: TranslationAlignment::Pixel,
        stretch: Some(Box::new(Slot::Value(EdgeStretch::along(
            square(),
            Axis::Vertical,
            damp_stretch(0.5),
        )))),
    };
    let leaf = fill(square());
    let changes = [
        Change::Insert {
            id: SceneNodeId(1),
            parent: None,
            index: 0,
            node: Node::Group(Group::default()),
        },
        Change::Insert {
            id: SceneNodeId(2),
            parent: Some(SceneNodeId(1)),
            index: 0,
            node: leaf?,
        },
        Change::SetSlot {
            id: SceneNodeId(1),
            slot: SlotChange::Transform(group.transform.clone()),
        },
        Change::SetSlot {
            id: SceneNodeId(1),
            slot: SlotChange::Opacity(group.opacity.clone()),
        },
        Change::SetSlot {
            id: SceneNodeId(1),
            slot: SlotChange::Scope(group.scope.clone()),
        },
        Change::SetSlot {
            id: SceneNodeId(1),
            slot: SlotChange::TranslationAlignment(group.translation_alignment),
        },
        Change::SetSlot {
            id: SceneNodeId(1),
            slot: SlotChange::Stretch(group.stretch.as_deref().cloned()),
        },
    ];
    let mut tree = SceneTree::default();
    for change in &changes {
        tree.apply_change(SceneTree::ROOT, read(change)?)?;
    }
    let key = |node| NodeKey::new(SceneTree::ROOT, SceneNodeId(node));
    assert!(tree.group(key(1)) == Some(&group));
    let Some(Content::Packet(packet)) = tree.content(key(2)) else {
        return Err(TestError::Absent("the packet of the leaf"));
    };
    assert_eq!(
        packet.commands(),
        &Arc::<[DrawCommand]>::from([white_fill(square())])
    );
    Ok(())
}

#[test]
fn a_rotate_motion_reads_back_with_the_same_angle_and_pivot() -> TestResult {
    let program = Program::target(
        Vector::try_new([0.0])?,
        Vector::try_new([std::f64::consts::TAU])?,
        Vector::try_new([0.0])?,
        MotionSpec::Instant,
        0.01,
    )?;
    let timing = Timing::from_start(Duration::from_millis(100));
    let pivot = Point::new(16.dp(), 24.dp());
    let rotate = TransformMotion::Rotate {
        angle: Playing::new(Radians::TAU, program, timing)?,
        pivot,
    };
    let slot = Slot::Motion(Box::new(rotate));
    let decoded: Slot<Affine> = read(&slot)?;
    assert!(decoded == slot);
    assert_eq!(
        decoded.at(Duration::from_millis(100)),
        Affine::rotate_about(pivot, Radians::TAU)
    );
    Ok(())
}

#[test]
fn a_stretch_motion_reads_back_and_evaluates_identically() -> TestResult {
    let spring = StretchSpring::new(
        0.6,
        crate::units::DpPerSecond::ZERO,
        100.dp(),
        crate::units::Density::ONE,
        Duration::from_millis(20),
    )
    .ok_or(TestError::Absent("stretch spring"))?;
    let motion = EdgeStretchMotion {
        bounds: square(),
        axis: Axis::Vertical,
        timing: Timing::from_start(Duration::from_millis(100)),
        curve: StretchCurve::Spring(spring),
    };
    let slot = Slot::Motion(Box::new(motion));
    let decoded: Slot<EdgeStretch> = read(&slot)?;
    assert!(decoded == slot);
    assert_eq!(
        decoded.at(Duration::from_millis(150)),
        slot.at(Duration::from_millis(150))
    );
    Ok(())
}

#[test]
fn a_destretch_motion_reads_back_and_evaluates_identically() -> TestResult {
    let after = StretchSpring::new(
        0.0,
        crate::units::DpPerSecond::new(1200.0),
        100.dp(),
        crate::units::Density::ONE,
        Duration::from_millis(80),
    )
    .ok_or(TestError::Absent("after spring"))?;
    let easing = crate::animation::Easing::cubic_bezier(0.2, 0.4, 0.6, 0.9)?;
    for after in [None, Some(after)] {
        let motion = EdgeStretchMotion {
            bounds: square(),
            axis: Axis::Vertical,
            timing: Timing::from_start(Duration::from_millis(100)),
            curve: StretchCurve::Destretch {
                initial_pull: 0.5,
                duration: Duration::from_millis(40),
                easing,
                after,
            },
        };
        let slot = Slot::Motion(Box::new(motion));
        let decoded: Slot<EdgeStretch> = read(&slot)?;
        assert!(decoded == slot);
        for ms in [120, 150, 200] {
            assert_eq!(
                decoded.at(Duration::from_millis(ms)),
                slot.at(Duration::from_millis(ms))
            );
        }
    }
    Ok(())
}

#[test]
fn a_boxed_motion_is_written_as_its_variant_and_motion() -> TestResult {
    let program = Program::target(
        Vector::try_new([0.0])?,
        Vector::try_new([1.0])?,
        Vector::try_new([0.0])?,
        MotionSpec::Instant,
        0.01,
    )?;
    let timing = Timing::from_start(Duration::from_millis(100));
    let motion = Playing::new(1.0, program, timing)?;
    let slot = Slot::Motion(Box::new(motion.clone()));
    let mut plain = vec![1];
    plain.extend(postcard::to_allocvec(&motion)?);
    let bytes = postcard::to_allocvec(&slot)?;
    assert_eq!(bytes, plain);
    assert!(postcard::from_bytes::<Slot<f64>>(&bytes)? == slot);
    Ok(())
}

#[test]
fn a_graft_is_not_written() -> TestResult {
    let graft = Change::SetContent {
        id: SceneNodeId(1),
        content: Content::Graft(NamespaceIds::default().next_id()?),
    };
    assert!(postcard::to_allocvec(&graft).is_err());
    Ok(())
}

#[test]
fn an_image_or_a_stream_leaf_is_not_written() {
    let bounds = Rect::new(0.dp(), 0.dp(), 4.dp(), 4.dp());
    let viewport = bounds.size();
    let image = Image::encoded([0_u8; 4], 1, 1);
    let frame = StreamImage {
        stream: StreamId::default(),
        generation: 1,
        size: PixelSize::new(4, 4),
    };
    for content in [
        Content::Image(ImageLeaf::fitted(
            image,
            bounds,
            ImageFit::Stretch,
            viewport,
        )),
        Content::Stream(StreamLeaf::fitted(
            frame,
            bounds,
            ImageFit::Stretch,
            viewport,
        )),
    ] {
        let change = Change::SetContent {
            id: SceneNodeId(1),
            content,
        };
        assert!(postcard::to_allocvec(&change).is_err());
    }
}
