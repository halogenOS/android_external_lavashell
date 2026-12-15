// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::scene_item::SceneChange;
use crate::test_error::TestResult;
use lavashell_actor::{Offered, Receiver, mailbox};
use lavashell_core::scene::tree::{Change, SceneNodeId};
use lavashell_ids::IdsExhausted;
use lavashell_test_fixtures::issued_surface_id;

fn surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(0)
}

fn remove_item(node: u64) -> SceneItem {
    let id = SceneNodeId(node);
    SceneItem::Scene(SceneChange::Root(Change::Remove { id }))
}

fn end(sequence: u64) -> Result<ChoreographerInput, IdsExhausted> {
    end_with(sequence, [])
}

fn end_with(
    sequence: u64,
    changes: impl IntoIterator<Item = SceneItem>,
) -> Result<ChoreographerInput, IdsExhausted> {
    Ok(ChoreographerInput::End {
        surface: surface()?,
        changes: changes.into_iter().collect(),
        sequence: Some(FrameSequence(sequence)),
    })
}

fn handle(actor: &mut ChoreographerActor, inputs: impl IntoIterator<Item = ChoreographerInput>) {
    for input in inputs {
        assert_eq!(actor.handle(input), Ok(Flow::Continue));
    }
}

type Summary = (SurfaceId, usize, Option<FrameSequence>);

fn summary((surface, frame): (SurfaceId, SceneFrame)) -> Summary {
    (surface, frame.items.len(), frame.end)
}

fn frame_sent(items: usize, sequence: u64) -> Result<Summary, IdsExhausted> {
    Ok((surface()?, items, Some(FrameSequence(sequence))))
}

fn sent(builder: &Receiver<BuilderInput>) -> Result<Vec<Summary>, Closed> {
    let mut frames = Vec::new();
    for input in builder.take()? {
        if let BuilderInput::Frames(sent) = input {
            frames.extend(sent.into_iter().map(summary));
        }
    }
    Ok(frames)
}

#[test]
fn the_frames_reach_the_scene_builder_only_once_it_requested_them() -> TestResult {
    let (builder, builder_inbox) = mailbox();
    let (_views, inbox) = mailbox();
    let mut actor = ChoreographerActor::new(builder, inbox.intake());
    handle(&mut actor, [end(1)?]);
    assert_eq!(sent(&builder_inbox)?, [frame_sent(0, 1)?]);
    handle(&mut actor, [end(2)?, end(3)?]);
    handle(&mut actor, [ChoreographerInput::Ask(Vec::new())]);
    assert_eq!(sent(&builder_inbox)?, [frame_sent(0, 3)?]);
    handle(&mut actor, [end(4)?]);
    drop(actor);
    assert_eq!(sent(&builder_inbox), Err(Closed));
    Ok(())
}

#[test]
fn the_end_value_of_frames_dropped_by_a_restart_reaches_the_scene_builder() -> TestResult {
    let (builder, builder_inbox) = mailbox();
    let (_views, inbox) = mailbox();
    let mut actor = ChoreographerActor::new(builder, inbox.intake());
    handle(&mut actor, [end(1)?]);
    assert_eq!(sent(&builder_inbox)?, [frame_sent(0, 1)?]);
    handle(&mut actor, [end_with(2, [remove_item(1)])?]);
    handle(&mut actor, [ChoreographerInput::Restart(surface()?)]);
    handle(&mut actor, [ChoreographerInput::Ask(Vec::new())]);
    drop(actor);
    assert_eq!(sent(&builder_inbox)?, [frame_sent(0, 2)?]);
    Ok(())
}

#[test]
fn the_views_wait_while_a_surface_has_more_waiting_items_than_nodes_until_the_builder_requests()
-> TestResult {
    let (builder, builder_inbox) = mailbox();
    let (views, inbox) = mailbox();
    let mut actor = ChoreographerActor::new(builder, inbox.intake());
    handle(&mut actor, [end(1)?]);
    assert_eq!(sent(&builder_inbox)?.len(), 1);
    handle(&mut actor, [ChoreographerInput::Ask(vec![(surface()?, 1)])]);
    handle(&mut actor, [end_with(2, [remove_item(1), remove_item(2)])?]);
    assert_eq!(sent(&builder_inbox)?.len(), 1);
    handle(&mut actor, [end_with(3, [remove_item(3), remove_item(4)])?]);
    let surface = surface()?;
    let waiting = views.clone();
    assert_eq!(
        waiting.offer(ChoreographerInput::Retire(surface))?,
        Offered::Held
    );
    views.deliver(ChoreographerInput::Ask(Vec::new()))?;
    let passed = inbox.take()?;
    assert!(matches!(passed.as_slice(), [ChoreographerInput::Ask(_)]));
    handle(&mut actor, passed);
    assert_eq!(sent(&builder_inbox)?, [frame_sent(2, 3)?]);
    assert!(matches!(
        inbox.take()?.as_slice(),
        [ChoreographerInput::Retire(retired)] if *retired == surface
    ));
    Ok(())
}

#[test]
fn a_node_count_from_before_a_restart_leaves_the_views_free_to_send() -> TestResult {
    let (builder, builder_inbox) = mailbox();
    let (views, inbox) = mailbox();
    let mut actor = ChoreographerActor::new(builder, inbox.intake());
    handle(&mut actor, [end(1)?]);
    assert_eq!(sent(&builder_inbox)?.len(), 1);
    handle(&mut actor, [ChoreographerInput::Restart(surface()?)]);
    handle(&mut actor, [ChoreographerInput::Ask(vec![(surface()?, 0)])]);
    handle(&mut actor, [end_with(2, [remove_item(1), remove_item(2)])?]);
    assert_eq!(sent(&builder_inbox)?.len(), 1);
    handle(&mut actor, [end_with(3, [remove_item(3), remove_item(4)])?]);
    views.deliver(end_with(4, [remove_item(5)])?)?;
    assert!(matches!(
        inbox.take()?.as_slice(),
        [ChoreographerInput::End { .. }]
    ));
    Ok(())
}
