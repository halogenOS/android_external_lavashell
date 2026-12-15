// SPDX-License-Identifier: GPL-3.0-only
use crate::builder_actor::BuilderActor;
use crate::choreographer_actor::{ChoreographerActor, ChoreographerInput};
use crate::scene_item::SceneChange;
use crate::scheduler::FrameSequence;
use crate::stoppable_actor::{StoppableActor, log_ended_before_stop_request};
use lavashell_actor::{
    Actor, ActorHome, Clock, Closed, JoinAttempt, JoinError, Offered, Outlet, Sender, Spawned,
    mailbox_on,
};
use lavashell_core::scene::SinkId;
use lavashell_core::scene::tree::{ApplyError, NamespaceId};
use lavashell_core::surface::SurfaceId;
use lavashell_core::view::View;
use lavashell_error_chain::message_chain;
use lavashell_platform::{FrameWorkHints, FrameWorkThread};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod built_surface;
mod error;
mod sink;

pub use built_surface::BuiltSurface;
pub use error::Error;
pub(crate) use sink::GraftedSink;
use sink::SinkState;
pub use sink::{FrameStatus, SceneSink};

#[derive(Clone, Debug)]
pub enum BuilderReport {
    Built {
        surface: SurfaceId,
        sequence: Option<FrameSequence>,
        built: Arc<BuiltSurface>,
    },
    StateChanged {
        surface: SurfaceId,
        built: Arc<BuiltSurface>,
    },
    Restart {
        surface: SurfaceId,
        error: ApplyError,
    },
}

pub type BuilderObserver = Box<dyn FnMut(BuilderReport) -> Result<(), Closed> + Send>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SceneIntake {
    #[default]
    Open,
    Held,
}

struct ChoreographerLink {
    sender: Sender<ChoreographerInput>,
    intake: SceneIntake,
    on_intake_open: Option<Outlet<()>>,
}

impl ChoreographerLink {
    fn send(&mut self, item: ChoreographerInput) -> Result<(), Closed> {
        if self.sender.offer(item)? == Offered::Held
            && self.intake == SceneIntake::Open
            && let Some(wake) = self.on_intake_open.clone()
        {
            self.intake = SceneIntake::Held;
            self.sender.wake_when_intake_opens(move || {
                if wake.push(()).is_err() {
                    log::debug!("the view actor ended before scene intake opened");
                }
            });
        }
        Ok(())
    }
}

pub struct ScenePipeline {
    choreographer: ChoreographerLink,
    sinks: BTreeMap<SurfaceId, SinkState>,
    threads: Vec<FrameWorkThread>,
    run: Run,
}

enum Run {
    Running {
        choreographer: PartRun<ChoreographerActor>,
        builder: PartRun<BuilderActor>,
    },
    Ended(Result<(), Arc<Error>>),
}

enum PartRun<A: Actor> {
    Running(Spawned<A>),
    Ended(Result<(), JoinError<A::Error>>),
}

impl ScenePipeline {
    pub fn start(
        home: &ActorHome,
        observer: BuilderObserver,
        clock: &dyn Clock,
    ) -> Result<Self, Error> {
        Self::start_with_hints(home, observer, clock, None, None)
    }

    pub(crate) fn start_with_hints(
        home: &ActorHome,
        observer: BuilderObserver,
        clock: &dyn Clock,
        frame_work_hints: Option<&Arc<dyn FrameWorkHints>>,
        on_intake_open: Option<Outlet<()>>,
    ) -> Result<Self, Error> {
        let (choreographer, choreographer_inbox) = mailbox_on(clock);
        let (builder, builder_inbox) = mailbox_on(clock);
        let intake = choreographer_inbox.intake();
        let choreographer_hints = frame_work_hints.cloned();
        let (choreographer_actor, choreographer_thread) = home
            .spawn_with("choreographer", choreographer_inbox, move || {
                let thread = choreographer_hints
                    .as_ref()
                    .and_then(|hints| hints.current_thread());
                Ok((ChoreographerActor::new(builder, intake), thread))
            })
            .map_err(Error::StartChoreographer)?;
        let requesting = choreographer.clone();
        let builder_hints = frame_work_hints.cloned();
        let spawned = home.spawn_with("scene builder", builder_inbox, move || {
            let thread = builder_hints
                .as_ref()
                .and_then(|hints| hints.current_thread());
            Ok((BuilderActor::new(requesting, observer), thread))
        });
        let (builder_actor, builder_thread) = match spawned {
            Ok(started) => started,
            Err(error) => {
                drop(choreographer);
                return Err(Error::StartBuilder(error));
            }
        };
        let threads = choreographer_thread
            .into_iter()
            .chain(builder_thread)
            .collect();
        Ok(Self {
            choreographer: ChoreographerLink {
                sender: choreographer,
                intake: SceneIntake::Open,
                on_intake_open,
            },
            sinks: BTreeMap::new(),
            threads,
            run: Run::Running {
                choreographer: PartRun::Running(choreographer_actor),
                builder: PartRun::Running(builder_actor),
            },
        })
    }

    #[must_use]
    pub(crate) const fn intake_held(&self) -> bool {
        matches!(self.choreographer.intake, SceneIntake::Held)
    }

    pub(crate) const fn intake_opened(&mut self) {
        self.choreographer.intake = SceneIntake::Open;
    }

    #[must_use]
    pub(crate) fn threads(&self) -> &[FrameWorkThread] {
        &self.threads
    }

    pub fn sink(&mut self, surface: SurfaceId, end: Option<FrameSequence>) -> SceneSink<'_> {
        SceneSink {
            surface,
            end,
            state: self.sinks.entry(surface).or_default(),
            choreographer: &mut self.choreographer,
        }
    }

    pub(crate) fn remove_ungrafted_namespaces(
        &mut self,
        surface: SurfaceId,
        grafted: &BTreeSet<NamespaceId>,
    ) {
        let Some(state) = self.sinks.get_mut(&surface) else {
            return;
        };
        let removed: Vec<NamespaceId> = state
            .grafted
            .keys()
            .copied()
            .filter(|namespace| !grafted.contains(namespace))
            .collect();
        for namespace in removed {
            drop(state.grafted.remove(&namespace));
            state.push_scene(SceneChange::RemoveNamespace(namespace));
        }
    }

    pub(crate) fn grafted_sink(
        &mut self,
        surface: SurfaceId,
        namespace: NamespaceId,
    ) -> Option<GraftedSink<'_>> {
        let state = self.sinks.get_mut(&surface)?;
        let id = state.grafted.get(&namespace)?.clone();
        Some(GraftedSink {
            surface,
            namespace,
            id,
            state,
            choreographer: &mut self.choreographer,
        })
    }

    pub fn restart_view(&mut self, surface: SurfaceId, view: &mut View, error: &ApplyError) {
        log::warn!(
            "a frame did not fit the built scene. The next frame sends the whole scene: {}",
            message_chain(error)
        );
        if let Some(sink) = self.sinks.get_mut(&surface) {
            sink.id = SinkId::default();
        }
        view.invalidate();
    }

    pub fn retire(&mut self, surface: SurfaceId) -> Result<(), Closed> {
        drop(self.sinks.remove(&surface));
        self.choreographer.send(ChoreographerInput::Retire(surface))
    }
}

impl ScenePipeline {
    pub fn request_stop(&mut self) {
        if let Run::Running {
            choreographer: PartRun::Running(choreographer),
            ..
        } = &self.run
            && (self.choreographer.sender)
                .deliver(ChoreographerInput::Stop)
                .is_err()
        {
            log_ended_before_stop_request(choreographer.name());
        }
    }

    pub fn end(&mut self) -> Option<Result<(), Arc<Error>>> {
        let Run::Running {
            choreographer,
            builder,
        } = &mut self.run
        else {
            return self.ended();
        };
        choreographer.take_end();
        builder.take_end();
        let (PartRun::Ended(choreographer), PartRun::Ended(builder)) = (choreographer, builder)
        else {
            return None;
        };
        let builder = builder.clone().map_err(Error::RunBuilder);
        let choreographer = choreographer.clone().map_err(Error::RunChoreographer);
        self.run = Run::Ended(builder.and(choreographer).map_err(Arc::new));
        self.ended()
    }

    pub fn wake_when_ended(&self, wake: impl Fn() + Clone + Send + 'static) {
        match &self.run {
            Run::Running {
                choreographer,
                builder,
            } => {
                choreographer.wake_when_ended(wake.clone());
                builder.wake_when_ended(wake);
            }
            Run::Ended(_) => wake(),
        }
    }

    #[cfg(unix)]
    pub fn wait_for_stop(&mut self) -> Result<(), Arc<Error>> {
        self.request_stop();
        loop {
            if let Some(ended) = self.end() {
                return ended;
            }
            self.wait_until_ended();
        }
    }

    #[cfg(unix)]
    fn wait_until_ended(&self) {
        if let Run::Running {
            choreographer,
            builder,
        } = &self.run
        {
            choreographer.wait_until_ended();
            builder.wait_until_ended();
        }
    }

    fn ended(&self) -> Option<Result<(), Arc<Error>>> {
        match &self.run {
            Run::Running { .. } => None,
            Run::Ended(ended) => Some(ended.clone()),
        }
    }
}

impl<A: Actor> PartRun<A> {
    fn take_end(&mut self) {
        if let Self::Running(actor) = self
            && let JoinAttempt::Ended(ended) = actor.try_join()
        {
            *self = Self::Ended(ended);
        }
    }

    fn wake_when_ended(&self, wake: impl Fn() + Send + 'static) {
        match self {
            Self::Running(actor) => actor.wake_when_joinable(wake),
            Self::Ended(_) => wake(),
        }
    }

    #[cfg(unix)]
    fn wait_until_ended(&self) {
        if let Self::Running(actor) = self {
            actor.wait_until_joinable();
        }
    }
}

impl StoppableActor for ScenePipeline {
    type Error = Arc<Error>;

    fn request_stop(&mut self) {
        Self::request_stop(self);
    }

    fn try_join(&mut self) -> JoinAttempt<Result<(), Arc<Error>>> {
        self.end().map_or(JoinAttempt::Running, JoinAttempt::Ended)
    }

    fn wake_when_joinable(&self, wake: impl Fn() + Clone + Send + 'static) {
        self.wake_when_ended(wake);
    }

    #[cfg(unix)]
    fn wait_until_joinable(&self) {
        self.wait_until_ended();
    }
}

impl Drop for ScenePipeline {
    fn drop(&mut self) {
        if matches!(self.run, Run::Running { .. }) {
            self.stop_when_dropped();
        }
    }
}

#[cfg(test)]
mod tests;
