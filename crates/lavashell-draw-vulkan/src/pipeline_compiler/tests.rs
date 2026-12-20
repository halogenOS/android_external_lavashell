// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::VulkanDrawError;
use crate::output_encode::OutputTexels;
use crate::pipelines::TargetFormat;
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_actor::{JoinError, SpawnError, mailbox};
use lavashell_draw::{BlendMode, Program, ProgramId, ProgramLayer, ReadsCoverage};
use lavashell_draw_shaders::{
    BlendRoute, BlurStep, Brushing, MenuGroup, ProgramBrushing, ShaderGroup,
};
use lavashell_test_vulkan::record_pipeline_cache_bytes;

struct UnregisteredTestProgram;

impl Program for UnregisteredTestProgram {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsCoverage;
}

#[derive(Debug, thiserror::Error)]
enum CompileTestFailure {
    #[error(transparent)]
    Device(#[from] DeviceTestFailure),
    #[error(transparent)]
    Backend(#[from] VulkanDrawError),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Compile(#[from] CompileFailure),
    #[error("the compiler worker could not start")]
    Spawn(#[from] SpawnError<CompileFailure>),
    #[error("the compiler worker failed before finishing")]
    Join(#[from] JoinError<CompileFailure>),
    #[error("the test mailbox closed unexpectedly")]
    MailboxClosed(#[from] Closed),
    #[error("expected an async compiler to remain active")]
    CompilerStopped,
    #[error("a test count exceeded its integer range")]
    Range(#[from] std::num::TryFromIntError),
    #[error("the reply wake channel closed before all pipelines finished")]
    WakeClosed(#[from] std::sync::mpsc::RecvError),
    #[error("expected a built pipeline reply")]
    UnexpectedFailureReply,
}

fn wait_for_all_replies(
    mut compiler: AsyncCompiler,
    pipelines: &mut Pipelines,
) -> Result<AsyncCompiler, CompileTestFailure> {
    let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
    if let Some(link) = &compiler.worker {
        link.replies.on_arrival(move || {
            if let Err(std::sync::mpsc::SendError(())) = arrived_tx.send(()) {
                log::debug!("test compiler reply waiter dropped before worker reply arrived");
            }
        });
    }
    while compiler.has_in_flight() {
        compiler = compiler
            .adopt_replies(pipelines)
            .ok_or(CompileTestFailure::CompilerStopped)?;
        if compiler.has_in_flight() {
            arrived_rx.recv()?;
        }
    }
    Ok(compiler)
}

fn shutdown_compiler(
    mut compiler: AsyncCompiler,
    pipelines: &mut Pipelines,
) -> Result<(), CompileTestFailure> {
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    compiler.begin_shutdown(Arc::new(move || {
        if let Err(std::sync::mpsc::SendError(())) = wake_tx.send(()) {
            log::debug!("test compiler shutdown waiter already finished");
        }
    }));
    let mut stopping = Some(compiler);
    while let Some(active) = stopping.take() {
        stopping = active.stop_and_merge(pipelines);
        if stopping.is_some() {
            wake_rx.recv()?;
        }
    }
    Ok(())
}

fn built_keys(replies: Vec<CompileReply>) -> Result<Vec<PipelineKey>, CompileTestFailure> {
    replies
        .into_iter()
        .map(|reply| match reply {
            CompileReply::Built(key, _) => Ok(key),
            CompileReply::Failed(_) | CompileReply::Stopped(_) => {
                Err(CompileTestFailure::UnexpectedFailureReply)
            }
        })
        .collect()
}

const fn shape_key(group: ShaderGroup) -> PipelineKey {
    PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        group,
        TargetFormat::Rgba16F,
    )
}

struct ControlledCompiler {
    compiler: AsyncCompiler,
    commands_rx: Receiver<CompileCommand>,
    wakes_rx: Receiver<CompileWake>,
    replies_tx: Sender<CompileReply>,
}

fn controlled_compiler(worker_cache: Arc<WorkerPipelineCache>) -> ControlledCompiler {
    let (commands_tx, commands_rx) = mailbox();
    let (wakes_tx, wakes_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = AsyncCompiler::new();
    compiler.worker = Some(CompilerLink {
        worker_cache,
        replies: replies_rx,
        commands: Some(commands_tx),
        wakes: Some(wakes_tx),
        thread: None,
        run: CompilerRun::Active,
    });
    ControlledCompiler {
        compiler,
        commands_rx,
        wakes_rx,
        replies_tx,
    }
}

#[test]
fn compiler_builds_each_key_and_sends_incremental_replies_without_merging_on_worker_thread()
-> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let main_pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let worker_cache = main_pipelines.worker_cache()?;
    let worker_pipelines = main_pipelines.sharing_shapes(Arc::clone(&worker_cache));
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler =
        PipelineCompiler::new(worker_pipelines, worker_cache, commands_rx, replies_tx);

    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Live(rects))?;
    commands_tx.deliver(CompileCommand::Live(curves))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.pipelines.pipelines_built(), 1);
    assert_eq!(main_pipelines.pipelines_built(), 0);
    assert_eq!(built_keys(replies_rx.take_arrived()?)?, vec![rects]);

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.pipelines.pipelines_built(), 2);
    assert_eq!(main_pipelines.pipelines_built(), 0);
    assert_eq!(built_keys(replies_rx.take_arrived()?)?, vec![curves]);
    assert_eq!(compiler.step()?, StepOutcome::Idle);
    Ok(())
}

#[test]
fn live_frame_requests_preempt_queued_startup_prebuild_keys() -> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let main_pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let worker_cache = main_pipelines.worker_cache()?;
    let worker_pipelines = main_pipelines.sharing_shapes(Arc::clone(&worker_cache));
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler =
        PipelineCompiler::new(worker_pipelines, worker_cache, commands_rx, replies_tx);

    let prebuild_a = shape_key(MenuGroup::Rects.group());
    let prebuild_b = shape_key(MenuGroup::Curves.group());
    let live_urgent = shape_key(MenuGroup::Gradients.group());
    commands_tx.deliver(CompileCommand::Prebuild(prebuild_a))?;
    commands_tx.deliver(CompileCommand::Prebuild(prebuild_b))?;
    commands_tx.deliver(CompileCommand::Live(live_urgent))?;
    commands_tx.deliver(CompileCommand::Live(prebuild_b))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Idle);

    assert_eq!(
        built_keys(replies_rx.take_arrived()?)?,
        vec![live_urgent, prebuild_b, prebuild_a]
    );
    assert_eq!(compiler.pipelines.pipelines_built(), 3);
    Ok(())
}

#[test]
fn already_built_notice_skips_queued_prebuild_keys_without_compiling()
-> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let main_pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let worker_cache = main_pipelines.worker_cache()?;
    let worker_pipelines = main_pipelines.sharing_shapes(Arc::clone(&worker_cache));
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler =
        PipelineCompiler::new(worker_pipelines, worker_cache, commands_rx, replies_tx);

    let skipped = shape_key(MenuGroup::Rects.group());
    let kept = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Prebuild(skipped))?;
    commands_tx.deliver(CompileCommand::Prebuild(kept))?;
    commands_tx.deliver(CompileCommand::AlreadyBuilt(skipped))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Idle);

    assert_eq!(built_keys(replies_rx.take_arrived()?)?, vec![kept]);
    assert_eq!(compiler.pipelines.pipelines_built(), 1);
    Ok(())
}

#[test]
fn a_stopped_compiler_sends_stopped_reply_whose_built_pipelines_merge_on_adoption()
-> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let mut main_pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let worker_cache = main_pipelines.worker_cache()?;
    let worker_pipelines = main_pipelines.sharing_shapes(Arc::clone(&worker_cache));
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(
        worker_pipelines,
        Arc::clone(&worker_cache),
        commands_rx,
        replies_tx,
    );

    let first = shape_key(MenuGroup::Rects.group());
    let second = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Live(first))?;
    commands_tx.deliver(CompileCommand::Live(second))?;
    drop(commands_tx);
    assert_eq!(compiler.handle(CompileWake)?, Flow::Stop);
    assert_eq!(compiler.pipelines.pipelines_built(), 1);
    assert_eq!(main_pipelines.pipelines_built(), 0);

    let replies = replies_rx.take_arrived()?;
    assert_eq!(replies.len(), 2);
    assert!(matches!(replies[0], CompileReply::Built(key, _) if key == first));
    assert!(matches!(replies[1], CompileReply::Stopped(_)));

    let ControlledCompiler {
        compiler: async_compiler,
        replies_tx: adopt_tx,
        ..
    } = controlled_compiler(worker_cache);
    for reply in replies {
        adopt_tx.deliver(reply)?;
    }
    assert!(async_compiler.adopt_replies(&mut main_pipelines).is_none());
    assert!(main_pipelines.is_built(first));
    assert!(!main_pipelines.is_built(second));
    assert_eq!(main_pipelines.pipelines_built(), 1);
    Ok(())
}

#[test]
fn async_compiler_promotes_prebuild_to_live_and_tracks_mark_built_and_adoption()
-> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let renderer_cache = device.seed_pipeline_cache()?;
    let mut pipelines = Pipelines::new(renderer_cache, &ProgramLayer::default())?;
    let worker_cache = pipelines.worker_cache()?;
    let ControlledCompiler {
        compiler,
        commands_rx,
        wakes_rx,
        replies_tx,
    } = controlled_compiler(Arc::clone(&worker_cache));

    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    let gradients = shape_key(MenuGroup::Gradients.group());
    let compiler = compiler
        .prebuild(&mut pipelines, vec![rects, curves, gradients])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(compiler.is_in_flight(rects));
    assert!(compiler.is_in_flight(curves));
    assert!(compiler.is_in_flight(gradients));

    let compiler = compiler
        .request(&mut pipelines, vec![curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    let compiler = compiler
        .mark_built(&mut pipelines, &[gradients])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(!compiler.is_in_flight(gradients));

    let queued = commands_rx.take_arrived()?;
    assert_eq!(
        queued,
        vec![
            CompileCommand::Prebuild(rects),
            CompileCommand::Prebuild(curves),
            CompileCommand::Prebuild(gradients),
            CompileCommand::Live(curves),
            CompileCommand::AlreadyBuilt(gradients),
        ]
    );
    assert!(!wakes_rx.take_arrived()?.is_empty());

    let mut worker_pipelines = pipelines.sharing_shapes(worker_cache);
    let mut modules = crate::FastHashMap::default();
    let curves_pipeline = worker_pipelines.prepare_with_modules(curves, &mut modules)?;
    replies_tx.deliver(CompileReply::Built(curves, curves_pipeline))?;
    let compiler = compiler
        .adopt_replies(&mut pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(pipelines.is_built(curves));
    assert!(!pipelines.is_built(rects));
    assert!(compiler.has_in_flight());
    assert_eq!(pipelines.pipelines_built(), 1);

    let rects_pipeline = worker_pipelines.prepare_with_modules(rects, &mut modules)?;
    replies_tx.deliver(CompileReply::Built(rects, rects_pipeline))?;
    let compiler = compiler
        .adopt_replies(&mut pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(pipelines.is_built(rects));
    assert!(!compiler.has_in_flight());
    assert_eq!(pipelines.pipelines_built(), 2);
    Ok(())
}

#[test]
fn worker_stops_without_draining_queued_backlog_and_stop_and_merge_merges_built_pipelines()
-> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let mut pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let worker_cache = pipelines.worker_cache()?;
    let worker_pipelines = pipelines.sharing_shapes(Arc::clone(&worker_cache));
    let (wakes_tx, wakes_rx) = mailbox();
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Live(rects))?;
    commands_tx.deliver(CompileCommand::Live(curves))?;
    wakes_tx.deliver(CompileWake)?;

    let worker_for_thread = Arc::clone(&worker_cache);
    let mut handle = spawn_background("lavashell-test-compiler-cancel", wakes_rx, move || {
        Ok(PipelineCompiler::new(
            worker_pipelines,
            worker_for_thread,
            commands_rx,
            replies_tx,
        ))
    })?;
    drop(commands_tx);
    drop(wakes_tx);
    handle.wait_until_joinable();
    assert!(matches!(handle.try_join(), JoinAttempt::Ended(Ok(()))));

    let replies = replies_rx.take_arrived()?;
    assert!(matches!(replies.first(), Some(CompileReply::Built(key, _)) if *key == rects));
    assert!(matches!(replies.last(), Some(CompileReply::Stopped(_))));
    assert_eq!(replies.len(), 2);
    assert_eq!(pipelines.pipelines_built(), 0);
    pipelines.merge_worker_cache(&worker_cache, 1)?;
    assert_eq!(pipelines.pipelines_built(), 1);

    let drop_cache = device.seed_pipeline_cache()?;
    let mut drop_pipelines = Pipelines::new(drop_cache, &ProgramLayer::default())?;
    let mut compiler = AsyncCompiler::new()
        .request(&mut drop_pipelines, vec![rects, curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert_eq!(drop_pipelines.pipelines_built(), 0);
    assert!(
        compiler
            .worker
            .as_ref()
            .is_some_and(|link| link.run == CompilerRun::Active)
    );
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    compiler.begin_shutdown(Arc::new(move || {
        if let Err(std::sync::mpsc::SendError(())) = wake_tx.send(()) {
            log::debug!("test compiler shutdown waiter already finished");
        }
    }));
    assert!(
        compiler
            .worker
            .as_ref()
            .is_some_and(|link| link.run == CompilerRun::Draining)
    );
    let mut draining = Some(compiler);
    while let Some(active) = draining.take() {
        draining = active.poll_shutdown(&mut drop_pipelines);
        if draining.is_some() {
            wake_rx.recv()?;
        }
    }
    assert!(drop_pipelines.pipelines_built() >= 1);
    assert!(drop_pipelines.is_built(rects));

    let stop_merge_cache = device.seed_pipeline_cache()?;
    let mut stop_merge_pipelines = Pipelines::new(stop_merge_cache, &ProgramLayer::default())?;
    let mut stop_merge_compiler = AsyncCompiler::new()
        .request(&mut stop_merge_pipelines, vec![rects])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    stop_merge_compiler = wait_for_all_replies(stop_merge_compiler, &mut stop_merge_pipelines)?;
    shutdown_compiler(stop_merge_compiler, &mut stop_merge_pipelines)?;
    assert!(stop_merge_pipelines.is_built(rects));
    assert_eq!(stop_merge_pipelines.pipelines_built(), 1);
    Ok(())
}

#[test]
fn worker_prebuilds_every_persistable_pipeline_kind_and_merges_on_adoption()
-> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let renderer_cache = device.seed_pipeline_cache()?;
    let mut pipelines = Pipelines::new(renderer_cache, &ProgramLayer::default())?;
    let keys = vec![
        shape_key(MenuGroup::Rects.group()),
        PipelineKey::Blur(BlurStep::Downsample, TargetFormat::Rgba8Srgb),
        PipelineKey::Copy(TargetFormat::Rgba8Srgb),
        PipelineKey::Encode(OutputTexels::Rgba8Srgb),
        PipelineKey::Decode,
        PipelineKey::HalveLevel,
        PipelineKey::PlaceLevel,
    ];
    let compiler = AsyncCompiler::new()
        .prebuild(&mut pipelines, keys.clone())
        .ok_or(CompileTestFailure::CompilerStopped)?;
    let compiler = wait_for_all_replies(compiler, &mut pipelines)?;
    assert_eq!(pipelines.pipelines_built(), u64::try_from(keys.len())?);
    for key in keys {
        assert!(pipelines.is_built(key));
    }
    shutdown_compiler(compiler, &mut pipelines)?;
    record_pipeline_cache_bytes(pipelines.cache_bytes()?);
    Ok(())
}

#[test]
fn delivery_failure_drains_and_merges_already_arrived_replies() -> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let rects = shape_key(MenuGroup::Rects.group());
    let curves = shape_key(MenuGroup::Curves.group());

    let mut pipelines = Pipelines::new(device.seed_pipeline_cache()?, &ProgramLayer::default())?;
    let worker_cache = pipelines.worker_cache()?;
    let mut worker_pipelines = pipelines.sharing_shapes(Arc::clone(&worker_cache));
    let mut modules = crate::FastHashMap::default();
    let rects_pipeline = worker_pipelines.prepare_with_modules(rects, &mut modules)?;
    let ControlledCompiler {
        compiler,
        commands_rx,
        wakes_rx,
        replies_tx,
    } = controlled_compiler(Arc::clone(&worker_cache));
    let compiler = compiler
        .prebuild(&mut pipelines, vec![rects, curves])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    drop(commands_rx);
    replies_tx.deliver(CompileReply::Built(rects, Arc::clone(&rects_pipeline)))?;
    assert!(compiler.mark_built(&mut pipelines, &[curves]).is_none());
    assert!(pipelines.is_built(rects));
    assert_eq!(pipelines.pipelines_built(), 1);
    assert!(!wakes_rx.take_arrived()?.is_empty());

    let mut request_pipelines =
        Pipelines::new(device.seed_pipeline_cache()?, &ProgramLayer::default())?;
    let ControlledCompiler {
        compiler: request_compiler,
        commands_rx: request_commands_rx,
        wakes_rx: request_wakes_rx,
        replies_tx: request_replies_tx,
    } = controlled_compiler(worker_cache);
    drop(request_commands_rx);
    request_replies_tx.deliver(CompileReply::Built(rects, rects_pipeline))?;
    assert!(
        request_compiler
            .request(&mut request_pipelines, vec![curves])
            .is_none()
    );
    assert!(request_pipelines.is_built(rects));
    assert_eq!(request_pipelines.pipelines_built(), 1);
    assert!(request_wakes_rx.take_arrived().is_err());
    Ok(())
}

#[test]
fn prebuild_failure_is_isolated_clears_in_flight_and_keeps_worker_alive()
-> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let mut main_pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let worker_cache = main_pipelines.worker_cache()?;
    let worker_pipelines = main_pipelines.sharing_shapes(Arc::clone(&worker_cache));
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler = PipelineCompiler::new(
        worker_pipelines,
        Arc::clone(&worker_cache),
        commands_rx,
        replies_tx,
    );

    let bad_key = PipelineKey::Program(
        ProgramId::of::<UnregisteredTestProgram>(),
        ProgramBrushing::Covered,
    );
    let good_key = shape_key(MenuGroup::Rects.group());
    commands_tx.deliver(CompileCommand::Prebuild(bad_key))?;
    commands_tx.deliver(CompileCommand::Prebuild(good_key))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.step()?, StepOutcome::Idle);
    assert_eq!(compiler.pipelines.pipelines_built(), 1);

    let replies = replies_rx.take_arrived()?;
    assert_eq!(replies.len(), 2);
    assert!(matches!(replies[0], CompileReply::Failed(key) if key == bad_key));
    assert!(matches!(replies[1], CompileReply::Built(key, _) if key == good_key));

    let ControlledCompiler {
        compiler: async_compiler,
        commands_rx: async_commands_rx,
        wakes_rx: async_wakes_rx,
        replies_tx: async_replies_tx,
    } = controlled_compiler(worker_cache);
    let async_compiler = async_compiler
        .prebuild(&mut main_pipelines, vec![bad_key, good_key])
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(async_compiler.is_in_flight(bad_key));
    assert!(async_compiler.is_in_flight(good_key));
    assert_eq!(async_commands_rx.take_arrived()?.len(), 2);
    assert!(!async_wakes_rx.take_arrived()?.is_empty());

    for reply in replies {
        async_replies_tx.deliver(reply)?;
    }
    let async_compiler = async_compiler
        .adopt_replies(&mut main_pipelines)
        .ok_or(CompileTestFailure::CompilerStopped)?;
    assert!(!async_compiler.has_in_flight());
    assert!(!main_pipelines.is_built(bad_key));
    assert!(main_pipelines.is_built(good_key));
    assert_eq!(main_pipelines.pipelines_built(), 1);

    commands_tx.deliver(CompileCommand::Live(bad_key))?;
    assert!(matches!(
        compiler.step(),
        Err(CompileFailure::Build(DrawError::UnregisteredProgram { .. }))
    ));
    assert!(compiler.modules.is_empty());
    Ok(())
}

#[test]
fn compiler_reuses_program_modules_across_burst_and_clears_them_when_idle_or_stopped()
-> Result<(), CompileTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let main_pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let worker_cache = main_pipelines.worker_cache()?;
    let worker_pipelines = main_pipelines.sharing_shapes(Arc::clone(&worker_cache));
    let (commands_tx, commands_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let mut compiler =
        PipelineCompiler::new(worker_pipelines, worker_cache, commands_rx, replies_tx);

    let rects = MenuGroup::Rects.group();
    let source_over = BlendRoute::SingleSource(BlendMode::SrcOver);
    let rects_f16 = PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba16F);
    let rects_srgb =
        PipelineKey::Draw(Brushing::Shape, source_over, rects, TargetFormat::Rgba8Srgb);
    let rects_overwrite = PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::Overwrite,
        rects,
        TargetFormat::Rgba16F,
    );
    let device_refs_before = Arc::strong_count(compiler.pipelines.device());

    commands_tx.deliver(CompileCommand::Live(rects_f16))?;
    commands_tx.deliver(CompileCommand::Live(rects_srgb))?;
    commands_tx.deliver(CompileCommand::Live(rects_overwrite))?;

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.modules.len(), 1);
    assert!(compiler.modules.contains_key(&ShaderProgram::Draw(rects)));
    assert_eq!(
        Arc::strong_count(compiler.pipelines.device()),
        device_refs_before + 2
    );

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.modules.len(), 1);
    assert!(compiler.modules.contains_key(&ShaderProgram::Draw(rects)));
    assert_eq!(
        Arc::strong_count(compiler.pipelines.device()),
        device_refs_before + 3
    );

    assert_eq!(compiler.step()?, StepOutcome::Processed);
    assert_eq!(compiler.modules.len(), 1);
    assert!(compiler.modules.contains_key(&ShaderProgram::Draw(rects)));
    assert_eq!(
        Arc::strong_count(compiler.pipelines.device()),
        device_refs_before + 3
    );

    assert_eq!(compiler.step()?, StepOutcome::Idle);
    assert!(compiler.modules.is_empty());
    assert_eq!(
        Arc::strong_count(compiler.pipelines.device()),
        device_refs_before
    );
    assert_eq!(
        built_keys(replies_rx.take_arrived()?)?,
        vec![rects_f16, rects_srgb, rects_overwrite]
    );

    let curves = shape_key(MenuGroup::Curves.group());
    commands_tx.deliver(CompileCommand::Live(curves))?;
    drop(commands_tx);
    assert_eq!(compiler.handle(CompileWake)?, Flow::Stop);
    assert!(compiler.modules.is_empty());
    assert_eq!(
        Arc::strong_count(compiler.pipelines.device()),
        device_refs_before
    );
    Ok(())
}
