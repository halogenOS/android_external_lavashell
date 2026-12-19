// SPDX-License-Identifier: GPL-3.0-only
use crate::pipelines::{PipelineKey, Pipelines};
use crate::program_modules::ProgramModules;
use crate::{FastHashMap, FastHashSet};
use lavashell_actor::{
    Actor, Closed, Flow, JoinAttempt, Merge, MergeEffect, Receiver, Sender, Spawned, mailbox,
    spawn_background,
};
use lavashell_draw::DrawError;
use lavashell_draw_shaders::ShaderProgram;
use lavashell_error_chain::message_chain;
use lavashell_vulkan::{GraphicsPipeline, WorkerPipelineCache};
use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompilePriority {
    Prebuild,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct WakePending;

struct CompileWake;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompileCommand {
    Live(PipelineKey),
    Prebuild(PipelineKey),
    AlreadyBuilt(PipelineKey),
}

enum CompileReply {
    Built(PipelineKey, Arc<GraphicsPipeline>),
    Failed(PipelineKey),
    Stopped(Arc<WorkerPipelineCache>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepOutcome {
    Processed,
    Idle,
    Stop,
}

#[derive(Debug, thiserror::Error)]
enum CompileFailure {
    #[error("a specialized pipeline cannot be built")]
    Build(#[from] DrawError),
}

struct PipelineCompiler {
    pipelines: Pipelines<Arc<WorkerPipelineCache>>,
    modules: FastHashMap<ShaderProgram, ProgramModules>,
    worker_cache: Arc<WorkerPipelineCache>,
    commands: Receiver<CompileCommand>,
    replies: Sender<CompileReply>,
    live: VecDeque<PipelineKey>,
    prebuild: VecDeque<PipelineKey>,
    already_built: FastHashSet<PipelineKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompilerRun {
    Active,
    Draining,
    Stopped,
}

pub(crate) struct AsyncCompiler {
    worker: Option<CompilerLink>,
    in_flight: FastHashMap<PipelineKey, CompilePriority>,
}

struct CompilerLink {
    worker_cache: Arc<WorkerPipelineCache>,
    replies: Receiver<CompileReply>,
    commands: Option<Sender<CompileCommand>>,
    wakes: Option<Sender<CompileWake>>,
    thread: Option<Spawned<PipelineCompiler>>,
    run: CompilerRun,
}

impl Merge for CompileWake {
    type Key = WakePending;

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Overwrites(WakePending)
    }
}

impl Merge for CompileCommand {
    type Key = ();

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Appends
    }
}

impl Merge for CompileReply {
    type Key = ();

    fn effect(&self) -> MergeEffect<Self::Key> {
        MergeEffect::Appends
    }
}

impl PipelineCompiler {
    fn new(
        pipelines: Pipelines<Arc<WorkerPipelineCache>>,
        worker_cache: Arc<WorkerPipelineCache>,
        commands: Receiver<CompileCommand>,
        replies: Sender<CompileReply>,
    ) -> Self {
        Self {
            pipelines,
            modules: FastHashMap::default(),
            worker_cache,
            commands,
            replies,
            live: VecDeque::new(),
            prebuild: VecDeque::new(),
            already_built: FastHashSet::default(),
        }
    }

    fn drain_commands(&mut self) -> bool {
        let Ok(arrived) = self.commands.take_arrived() else {
            return false;
        };
        for command in arrived {
            match command {
                CompileCommand::Live(key) => self.live.push_back(key),
                CompileCommand::Prebuild(key) => self.prebuild.push_back(key),
                CompileCommand::AlreadyBuilt(key) => {
                    self.already_built.extend([key]);
                }
            }
        }
        true
    }

    fn skip_built(&self, key: PipelineKey) -> bool {
        self.already_built.contains(&key) || self.pipelines.is_built(key)
    }

    fn prune_queue(
        queue: &mut VecDeque<PipelineKey>,
        already_built: &FastHashSet<PipelineKey>,
        pipelines: &Pipelines<Arc<WorkerPipelineCache>>,
    ) {
        queue.retain(|key| !already_built.contains(key) && !pipelines.is_built(*key));
    }

    fn prune_built(&mut self) {
        Self::prune_queue(&mut self.live, &self.already_built, &self.pipelines);
        Self::prune_queue(&mut self.prebuild, &self.already_built, &self.pipelines);
    }

    fn next_pending(&mut self) -> Option<(CompilePriority, PipelineKey)> {
        while let Some(key) = self.live.pop_front() {
            if !self.skip_built(key) {
                return Some((CompilePriority::Live, key));
            }
        }
        while let Some(key) = self.prebuild.pop_front() {
            if !self.skip_built(key) {
                return Some((CompilePriority::Prebuild, key));
            }
        }
        None
    }

    fn compile_key(
        &mut self,
        priority: CompilePriority,
        key: PipelineKey,
    ) -> Result<Option<Arc<GraphicsPipeline>>, CompileFailure> {
        match self.pipelines.prepare_with_modules(key, &mut self.modules) {
            Ok(pipeline) => Ok(Some(pipeline)),
            Err(failure) if priority == CompilePriority::Prebuild => {
                log::warn!(
                    "the draw backend skips prebuilding a stored pipeline ({key:?}), since it \
                     cannot be built; the cause: {}",
                    message_chain(&failure)
                );
                Ok(None)
            }
            Err(failure) => Err(CompileFailure::Build(failure)),
        }
    }

    fn finish_stopped(&mut self) -> StepOutcome {
        self.modules.clear();
        match self
            .replies
            .deliver(CompileReply::Stopped(Arc::clone(&self.worker_cache)))
        {
            Ok(()) | Err(Closed) => StepOutcome::Stop,
        }
    }

    fn step(&mut self) -> Result<StepOutcome, CompileFailure> {
        let open = self.drain_commands();
        let Some((priority, key)) = self.next_pending() else {
            self.modules.clear();
            return Ok(if open {
                StepOutcome::Idle
            } else {
                self.finish_stopped()
            });
        };
        let built = match self.compile_key(priority, key) {
            Ok(built) => built,
            Err(failure) => {
                self.modules.clear();
                return Err(failure);
            }
        };
        let reply = match built {
            Some(pipeline) => CompileReply::Built(key, pipeline),
            None => CompileReply::Failed(key),
        };
        let open = self.drain_commands() && open;
        self.prune_built();
        match self.replies.deliver(reply) {
            Ok(()) if open => Ok(StepOutcome::Processed),
            Ok(()) => Ok(self.finish_stopped()),
            Err(Closed) => {
                self.modules.clear();
                Ok(StepOutcome::Stop)
            }
        }
    }
}

impl Actor for PipelineCompiler {
    type Input = CompileWake;
    type Error = CompileFailure;

    fn handle(&mut self, CompileWake: CompileWake) -> Result<Flow, CompileFailure> {
        loop {
            match self.step()? {
                StepOutcome::Processed => {}
                StepOutcome::Idle => return Ok(Flow::Continue),
                StepOutcome::Stop => return Ok(Flow::Stop),
            }
        }
    }
}

impl AsyncCompiler {
    pub(crate) fn new() -> Self {
        Self {
            worker: None,
            in_flight: FastHashMap::default(),
        }
    }

    pub(crate) fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    pub(crate) fn is_in_flight(&self, key: PipelineKey) -> bool {
        self.in_flight.contains_key(&key)
    }

    pub(crate) fn request_stop(&mut self) {
        self.in_flight.clear();
        if let Some(link) = &mut self.worker {
            link.request_stop();
        }
    }

    pub(crate) fn begin_shutdown(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.request_stop();
        if let Some(link) = &mut self.worker {
            link.wake_on_progress(wake);
        }
    }

    pub(crate) fn poll_shutdown(self, pipelines: &mut Pipelines) -> Option<Self> {
        match &self.worker {
            None => None,
            Some(_) => self.adopt_replies(pipelines),
        }
    }

    pub(crate) fn adopt_replies(mut self, pipelines: &mut Pipelines) -> Option<Self> {
        let Some(link) = &mut self.worker else {
            return Some(self);
        };
        if link.run == CompilerRun::Stopped {
            link.try_reap();
            if link.is_reaped() {
                self.worker = None;
                return None;
            }
            return Some(self);
        }
        let Ok(arrived) = link.replies.take_arrived() else {
            link.finish_stopped();
            self.in_flight.clear();
            if link.is_reaped() {
                self.worker = None;
                return None;
            }
            return Some(self);
        };
        if arrived.is_empty() {
            return Some(self);
        }
        let mut completed = FastHashSet::with_hasher(*self.in_flight.hasher());
        let mut adopted = Vec::new();
        let mut built_count = 0_u64;
        let mut stopped_cache = None;
        for reply in arrived {
            match reply {
                CompileReply::Built(key, pipeline) => {
                    completed.extend([key]);
                    adopted.push((key, pipeline));
                    built_count = built_count.saturating_add(1);
                }
                CompileReply::Failed(key) => {
                    completed.extend([key]);
                }
                CompileReply::Stopped(cache) => {
                    stopped_cache = Some(cache);
                }
            }
        }
        self.in_flight
            .retain(|pending, _| !completed.contains(pending));
        if built_count > 0 {
            let source = stopped_cache.as_deref().unwrap_or(&link.worker_cache);
            merge_worker_cache(pipelines, source, built_count);
        } else if let Some(cache) = stopped_cache.as_deref() {
            merge_worker_cache(pipelines, cache, 0);
        }
        if !adopted.is_empty() {
            pipelines.adopt(adopted);
        }
        if stopped_cache.is_some() {
            link.finish_stopped();
            self.in_flight.clear();
            if link.is_reaped() {
                self.worker = None;
                return None;
            }
        }
        Some(self)
    }

    pub(crate) fn stop_and_merge(mut self, pipelines: &mut Pipelines) -> Option<Self> {
        self.request_stop();
        self.adopt_replies(pipelines)
    }

    pub(crate) fn request(self, pipelines: &mut Pipelines, keys: Vec<PipelineKey>) -> Option<Self> {
        self.enqueue(pipelines, keys, CompilePriority::Live)
    }

    pub(crate) fn prebuild(
        self,
        pipelines: &mut Pipelines,
        keys: Vec<PipelineKey>,
    ) -> Option<Self> {
        self.enqueue(pipelines, keys, CompilePriority::Prebuild)
    }

    pub(crate) fn mark_built(
        mut self,
        pipelines: &mut Pipelines,
        keys: &[PipelineKey],
    ) -> Option<Self> {
        let cancelled: Vec<PipelineKey> = keys
            .iter()
            .copied()
            .filter(|key| self.in_flight.contains_key(key))
            .collect();
        if cancelled.is_empty() {
            return Some(self);
        }
        self.in_flight
            .retain(|pending, _| !cancelled.contains(pending));
        let Some(link) = &mut self.worker else {
            return Some(self);
        };
        if link.run != CompilerRun::Active {
            return Some(self);
        }
        let delivered = link.commands.as_ref().is_some_and(|commands| {
            cancelled
                .into_iter()
                .all(|key| commands.deliver(CompileCommand::AlreadyBuilt(key)).is_ok())
        });
        if delivered {
            Some(self)
        } else {
            self.stop_and_merge(pipelines)
        }
    }

    fn enqueue(
        mut self,
        pipelines: &mut Pipelines,
        keys: Vec<PipelineKey>,
        priority: CompilePriority,
    ) -> Option<Self> {
        if self
            .worker
            .as_ref()
            .is_some_and(|link| link.run != CompilerRun::Active)
        {
            return Some(self);
        }
        let mut queued = Vec::new();
        for key in keys {
            if pipelines.is_built(key) {
                continue;
            }
            if let Some(existing) = self.in_flight.get_mut(&key) {
                if *existing == CompilePriority::Prebuild && priority == CompilePriority::Live {
                    *existing = CompilePriority::Live;
                    queued.push(key);
                }
            } else {
                self.in_flight.extend([(key, priority)]);
                queued.push(key);
            }
        }
        if queued.is_empty() {
            return Some(self);
        }
        let link = match &mut self.worker {
            Some(link) => link,
            None => self.worker.insert(CompilerLink::start(pipelines)?),
        };
        let delivered = link.commands.as_ref().is_some_and(|commands| {
            queued.into_iter().all(|key| {
                let command = match priority {
                    CompilePriority::Live => CompileCommand::Live(key),
                    CompilePriority::Prebuild => CompileCommand::Prebuild(key),
                };
                commands.deliver(command).is_ok()
            })
        }) && link
            .wakes
            .as_ref()
            .is_some_and(|wakes| wakes.deliver(CompileWake).is_ok());
        if delivered {
            Some(self)
        } else {
            self.stop_and_merge(pipelines)
        }
    }
}

impl CompilerLink {
    fn start(pipelines: &Pipelines) -> Option<Self> {
        let (wakes, wake_inbox) = mailbox();
        let (commands, command_inbox) = mailbox();
        let (replies_to, replies) = mailbox();
        let worker_cache = match pipelines.worker_cache() {
            Ok(cache) => cache,
            Err(failure) => {
                log::warn!(
                    "the draw backend builds specialized pipelines on its render thread, since \
                     the pipeline cache for background compilation cannot be created; the cause: \
                     {}",
                    message_chain(&failure)
                );
                return None;
            }
        };
        let shared = pipelines.sharing_shapes(Arc::clone(&worker_cache));
        let worker_for_thread = Arc::clone(&worker_cache);
        let started = spawn_background("lavashell-pipeline-compiler", wake_inbox, move || {
            Ok(PipelineCompiler::new(
                shared,
                worker_for_thread,
                command_inbox,
                replies_to,
            ))
        });
        match started {
            Ok(thread) => Some(Self {
                worker_cache,
                replies,
                commands: Some(commands),
                wakes: Some(wakes),
                thread: Some(thread),
                run: CompilerRun::Active,
            }),
            Err(failure) => {
                log::warn!(
                    "the draw backend builds specialized pipelines on its render thread, since \
                     the thread that compiles specialized pipelines cannot start; the cause: {}",
                    message_chain(&failure)
                );
                None
            }
        }
    }

    fn request_stop(&mut self) {
        if self.run != CompilerRun::Active {
            return;
        }
        if let Some(commands) = self.commands.take() {
            drop(commands);
            if let Some(wakes) = self.wakes.take() {
                match wakes.deliver(CompileWake) {
                    Ok(()) | Err(Closed) => {}
                }
            }
        } else {
            drop(self.wakes.take());
        }
        self.run = CompilerRun::Draining;
    }

    fn wake_on_progress(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        let on_reply = Arc::clone(&wake);
        self.replies.on_arrival(move || on_reply());
        if let Some(thread) = &self.thread {
            thread.wake_when_joinable(move || wake());
        } else {
            wake();
        }
    }

    const fn is_reaped(&self) -> bool {
        matches!(self.run, CompilerRun::Stopped) && self.thread.is_none()
    }

    fn finish_stopped(&mut self) {
        drop(self.commands.take());
        drop(self.wakes.take());
        self.run = CompilerRun::Stopped;
        self.try_reap();
    }

    fn try_reap(&mut self) {
        let Some(thread) = &mut self.thread else {
            return;
        };
        match thread.try_join() {
            JoinAttempt::Ended(Ok(())) | JoinAttempt::AlreadyJoined => {
                drop(self.thread.take());
            }
            JoinAttempt::Ended(Err(failure)) => {
                drop(self.thread.take());
                log::warn!(
                    "the draw backend builds specialized pipelines on its render thread, since \
                     background pipeline compilation failed; the cause: {}",
                    message_chain(&failure)
                );
            }
            JoinAttempt::Running => {}
        }
    }
}

fn merge_worker_cache(pipelines: &mut Pipelines, source: &WorkerPipelineCache, built: u64) {
    if let Err(failure) = pipelines.merge_worker_cache(source, built)
        && !failure.is_device_lost()
    {
        log::warn!(
            "the draw backend does not keep the asynchronously compiled pipelines in its pipeline \
             cache; the cause: {}",
            message_chain(&failure)
        );
    }
}

#[cfg(test)]
mod tests;
