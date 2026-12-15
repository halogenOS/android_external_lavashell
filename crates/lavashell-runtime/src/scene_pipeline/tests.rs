// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::{TestError, TestResult};
use lavashell_actor::{JoinError, SystemClock};
use lavashell_core::geometry::{Color, Size, Viewport};
use lavashell_core::prelude::Modifier;
use lavashell_core::reactive::State;
use lavashell_core::scene::ChangeSink;
use lavashell_core::scene::tree::{Change, SceneNodeId, SceneSnapshot};
use lavashell_core::surface::{ConfigureToken, SurfaceChange};
use lavashell_core::units::{Density, DpExt};
use lavashell_core::view::View;
use lavashell_core::view::frame_into;
use lavashell_ids::IdsExhausted;
use lavashell_test_fixtures::{NoText, issued_surface_id};
use std::sync::mpsc;
use std::time::Duration;

mod event_loop;

fn surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(0)
}

fn start() -> Result<(ScenePipeline, mpsc::Receiver<BuilderReport>), Error> {
    let (reports, received) = mpsc::channel();
    let observer = move |report: BuilderReport| reports.send(report).map_err(|_unsent| Closed);
    Ok((
        ScenePipeline::start(
            &ActorHome::Threads,
            Box::new(observer),
            &SystemClock::start(),
        )?,
        received,
    ))
}

fn square(color: &State<Color>) -> View {
    let read = color.clone();
    View::new(lavashell_test_fixtures::facts(), move |ui| {
        ui.spacer(20.dp(), 20.dp(), Modifier::new().background(read.get()));
    })
}

fn frame(view: &mut View, pipeline: &mut ScenePipeline, end: Option<FrameSequence>) -> TestResult {
    let viewport = Viewport::new(Size::new(100.dp(), 100.dp()), Density::ONE);
    let failures = frame_into(
        view,
        viewport,
        &mut NoText,
        &mut pipeline.sink(surface()?, end),
    )?;
    assert_eq!(failures.into_iter().count(), 0);
    Ok(())
}

fn send_bad_frame(pipeline: &mut ScenePipeline) -> TestResult {
    let mut sink = pipeline.sink(surface()?, None);
    sink.change(Change::Remove {
        id: SceneNodeId(u64::MAX),
    })?;
    Ok(sink.end_frame()?)
}

fn leaves(snapshot: &SceneSnapshot) -> usize {
    snapshot.at(Duration::ZERO).paint_order().leaves().count()
}

fn until_built(reports: &mpsc::Receiver<BuilderReport>) -> Result<Arc<BuiltSurface>, TestError> {
    loop {
        if let BuilderReport::Built { built, .. } = reports.recv()? {
            return Ok(built);
        }
    }
}

fn new_configure() -> SurfaceChange {
    SurfaceChange::Configure(ConfigureToken::default())
}

#[test]
fn a_frame_shows_in_the_scene_of_its_surface_once_the_builder_reports_it_built() -> TestResult {
    let surface = surface()?;
    let (mut pipeline, reports) = start()?;
    let mut view = square(&State::new(Color::WHITE));
    frame(&mut view, &mut pipeline, Some(FrameSequence(7)))?;
    let report = reports.recv()?;
    let built = match report {
        BuilderReport::Built {
            surface: built_surface,
            sequence: Some(FrameSequence(7)),
            built,
        } if built_surface == surface => built,
        other => return Err(TestError::UnexpectedReport(other)),
    };
    assert_eq!(built.sequence, Some(FrameSequence(7)));
    assert_ne!(leaves(&built.scene), 0);
    pipeline.wait_for_stop()?;
    Ok(())
}

#[test]
fn a_stale_scene_skips_each_frame_until_the_view_sends_the_whole_scene_to_the_restarted_sink()
-> TestResult {
    let surface = surface()?;
    let (mut pipeline, reports) = start()?;
    let mut view = square(&State::new(Color::WHITE));
    frame(&mut view, &mut pipeline, None)?;
    let shown = until_built(&reports)?;
    send_bad_frame(&mut pipeline)?;
    let error = match reports.recv()? {
        BuilderReport::Restart {
            surface: restarted,
            error,
        } if restarted == surface => error,
        other => return Err(TestError::UnexpectedReport(other)),
    };
    let after_bad = until_built(&reports)?;
    assert!(Arc::ptr_eq(&after_bad, &shown));
    pipeline.sink(surface, None).end_frame()?;
    let after_skipped = until_built(&reports)?;
    assert!(Arc::ptr_eq(&after_skipped, &shown));
    pipeline.restart_view(surface, &mut view, &error);
    assert!(view.needs_frame());
    frame(&mut view, &mut pipeline, None)?;
    let resent = until_built(&reports)?;
    assert_ne!(resent.scene.lineage(), shown.scene.lineage());
    assert_eq!(leaves(&resent.scene), leaves(&shown.scene));
    pipeline.wait_for_stop()?;
    Ok(())
}

#[test]
fn every_stop_returns_the_failure_of_a_scene_builder_stopped_by_a_first_frame_that_does_not_fit()
-> TestResult {
    let surface = surface()?;
    let (mut pipeline, _reports) = start()?;
    send_bad_frame(&mut pipeline)?;
    let stopped = pipeline.wait_for_stop().err();
    assert!(matches!(
        stopped.as_deref(),
        Some(Error::RunBuilder(JoinError::Failed(_)))
    ));
    let stopped_again = pipeline.wait_for_stop().err();
    assert!(
        stopped
            .zip(stopped_again)
            .is_some_and(|(first, again)| Arc::ptr_eq(&first, &again))
    );
    let change = Change::Remove { id: SceneNodeId(1) };
    let mut sink = pipeline.sink(surface, None);
    sink.change(change)?;
    assert_eq!(sink.end_frame(), Err(Closed));
    Ok(())
}

#[test]
fn a_retired_surface_starts_from_an_empty_scene_when_reused() -> TestResult {
    let surface = surface()?;
    let (mut pipeline, reports) = start()?;
    frame(&mut square(&State::new(Color::WHITE)), &mut pipeline, None)?;
    let first = until_built(&reports)?;
    assert_ne!(leaves(&first.scene), 0);
    pipeline.retire(surface)?;
    pipeline.sink(surface, Some(FrameSequence(2))).end_frame()?;
    let after_retire = until_built(&reports)?;
    assert!(after_retire.scene.is_empty());
    pipeline.wait_for_stop()?;
    Ok(())
}

#[test]
fn a_frame_of_surface_state_changes_the_state_and_keeps_the_scene() -> TestResult {
    let surface = surface()?;
    let (mut pipeline, reports) = start()?;
    frame(&mut square(&State::new(Color::WHITE)), &mut pipeline, None)?;
    let shown = until_built(&reports)?;
    let configure = new_configure();
    let mut sink = pipeline.sink(surface, None);
    sink.set_state(configure.clone())?;
    assert_eq!(sink.end_state_frame()?, FrameStatus::Ended);
    let built = match reports.recv()? {
        BuilderReport::StateChanged {
            surface: changed,
            built,
        } if changed == surface => built,
        other => return Err(TestError::UnexpectedReport(other)),
    };
    assert!(built.state.contains(&configure));
    assert_eq!(built.scene.lineage(), shown.scene.lineage());
    assert_eq!(leaves(&built.scene), leaves(&shown.scene));
    pipeline.wait_for_stop()?;
    Ok(())
}

#[test]
fn a_sink_with_a_sequence_ends_a_frame_without_state_unless_the_frame_waits_for_the_whole_scene()
-> TestResult {
    let surface = surface()?;
    let (mut pipeline, reports) = start()?;
    let mut sink = pipeline.sink(surface, Some(FrameSequence(3)));
    assert_eq!(sink.end_state_frame()?, FrameStatus::Ended);
    assert!(matches!(
        reports.recv()?,
        BuilderReport::Built {
            surface: built,
            sequence: Some(FrameSequence(3)),
            ..
        } if built == surface
    ));
    let mut sink = pipeline.sink(surface, None);
    assert_eq!(sink.end_state_frame()?, FrameStatus::Open);
    let mut restarted = pipeline.sink(surface, Some(FrameSequence(4)));
    restarted.restart()?;
    assert_eq!(restarted.end_state_frame()?, FrameStatus::Open);
    pipeline.wait_for_stop()?;
    Ok(())
}

#[test]
fn after_a_restart_the_state_waits_for_the_whole_scene() -> TestResult {
    let surface = surface()?;
    let (mut pipeline, reports) = start()?;
    frame(&mut square(&State::new(Color::WHITE)), &mut pipeline, None)?;
    let first = until_built(&reports)?;
    let shown = leaves(&first.scene);
    let configure = new_configure();
    let mut sink = pipeline.sink(surface, None);
    sink.restart()?;
    sink.set_state(configure.clone())?;
    assert_eq!(sink.end_state_frame()?, FrameStatus::Open);
    frame(&mut square(&State::new(Color::WHITE)), &mut pipeline, None)?;
    let built = until_built(&reports)?;
    assert!(built.state.contains(&configure));
    assert_eq!(leaves(&built.scene), shown);
    pipeline.wait_for_stop()?;
    Ok(())
}

#[test]
fn a_restart_sends_the_surface_state_again_with_the_whole_scene() -> TestResult {
    let surface = surface()?;
    let (mut pipeline, reports) = start()?;
    let configure = new_configure();
    let mut sink = pipeline.sink(surface, None);
    sink.set_state(configure.clone())?;
    assert_eq!(sink.end_state_frame()?, FrameStatus::Ended);
    sink.restart()?;
    frame(&mut square(&State::new(Color::WHITE)), &mut pipeline, None)?;
    let built = until_built(&reports)?;
    assert!(built.state.contains(&configure));
    pipeline.wait_for_stop()?;
    Ok(())
}

#[test]
fn a_change_of_the_surface_state_applies_when_the_scene_in_its_frame_does_not_fit() -> TestResult {
    let surface = surface()?;
    let (mut pipeline, reports) = start()?;
    frame(&mut square(&State::new(Color::WHITE)), &mut pipeline, None)?;
    drop(until_built(&reports)?);
    let configure = new_configure();
    let mut sink = pipeline.sink(surface, None);
    sink.set_state(configure.clone())?;
    sink.change(Change::Remove {
        id: SceneNodeId(u64::MAX),
    })?;
    sink.end_frame()?;
    assert!(matches!(reports.recv()?, BuilderReport::Restart { .. }));
    let built = until_built(&reports)?;
    assert!(built.state.contains(&configure));
    pipeline.wait_for_stop()?;
    Ok(())
}
