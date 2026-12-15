// SPDX-License-Identifier: GPL-3.0-only
use super::ChoreographerLink;
use crate::choreographer_actor::ChoreographerInput;
use crate::scene_item::{SceneChange, SceneItem};
use crate::scheduler::FrameSequence;
use lavashell_actor::Closed;
use lavashell_core::scene::tree::{Change, NamespaceId};
use lavashell_core::scene::{ChangeSink, SinkId};
use lavashell_core::surface::{SurfaceChange, SurfaceId, SurfaceState};
use std::collections::BTreeMap;

pub struct SceneSink<'a> {
    pub(super) surface: SurfaceId,
    pub(super) end: Option<FrameSequence>,
    pub(super) state: &'a mut SinkState,
    pub(super) choreographer: &'a mut ChoreographerLink,
}

pub(crate) struct GraftedSink<'a> {
    pub(super) surface: SurfaceId,
    pub(super) namespace: NamespaceId,
    pub(super) id: SinkId,
    pub(super) state: &'a mut SinkState,
    pub(super) choreographer: &'a mut ChoreographerLink,
}

#[derive(Default)]
pub(super) struct SinkState {
    pub(super) id: SinkId,
    any_frame_ended: bool,
    surface: SurfaceState,
    open: OpenFrame,
    pub(super) grafted: BTreeMap<NamespaceId, SinkId>,
    pending: Vec<SceneItem>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum OpenFrame {
    #[default]
    WithoutState,
    WithState,
    AwaitingScene,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStatus {
    Ended,
    Open,
}

impl SceneSink<'_> {
    #[must_use]
    pub fn any_frame_ended(&self) -> bool {
        self.state.any_frame_ended
    }

    pub fn set_state(&mut self, change: SurfaceChange) -> Result<(), Closed> {
        if self.state.surface.contains(&change) {
            return Ok(());
        }
        self.state.push(SceneItem::Surface(change.clone()));
        self.state.surface.apply(change);
        if self.state.open == OpenFrame::WithoutState {
            self.state.open = OpenFrame::WithState;
        }
        Ok(())
    }

    pub fn end_state_frame(&mut self) -> Result<FrameStatus, Closed> {
        let status = match (self.state.open, self.end) {
            (OpenFrame::WithState, _) | (OpenFrame::WithoutState, Some(_)) => FrameStatus::Ended,
            (OpenFrame::WithoutState, None) | (OpenFrame::AwaitingScene, _) => FrameStatus::Open,
        };
        if status == FrameStatus::Ended {
            self.state
                .flush_end(self.choreographer, self.surface, self.end)?;
            self.state.open = OpenFrame::WithoutState;
        }
        Ok(status)
    }
}

impl SinkState {
    fn create_grafted(&mut self, change: &Change) {
        let Some(namespace) =
            (change.grafted_namespace()).filter(|namespace| !self.grafted.contains_key(namespace))
        else {
            return;
        };
        self.grafted.extend([(namespace, SinkId::default())]);
        self.push_scene(SceneChange::CreateNamespace(namespace));
    }

    fn push(&mut self, item: SceneItem) {
        self.pending.push(item);
    }

    pub(super) fn push_scene(&mut self, change: SceneChange) {
        self.push(SceneItem::Scene(change));
    }

    fn flush_end(
        &mut self,
        choreographer: &mut ChoreographerLink,
        surface: SurfaceId,
        sequence: Option<FrameSequence>,
    ) -> Result<(), Closed> {
        let changes = std::mem::take(&mut self.pending);
        choreographer.send(ChoreographerInput::End {
            surface,
            changes,
            sequence,
        })
    }
}

impl ChangeSink for SceneSink<'_> {
    type Error = Closed;

    fn id(&self) -> SinkId {
        self.state.id.clone()
    }

    fn change(&mut self, change: Change) -> Result<(), Closed> {
        self.state.create_grafted(&change);
        self.state.push_scene(SceneChange::Root(change));
        Ok(())
    }

    fn end_frame(&mut self) -> Result<(), Closed> {
        self.state
            .flush_end(self.choreographer, self.surface, self.end)?;
        self.state.any_frame_ended = true;
        self.state.open = OpenFrame::WithoutState;
        Ok(())
    }

    fn restart(&mut self) -> Result<(), Closed> {
        (self.choreographer).send(ChoreographerInput::Restart(self.surface))?;
        self.state.pending.clear();
        self.state.grafted.clear();
        (self.state.pending).extend(self.state.surface.changes().map(SceneItem::Surface));
        self.state.open = OpenFrame::AwaitingScene;
        Ok(())
    }
}

impl ChangeSink for GraftedSink<'_> {
    type Error = Closed;

    fn id(&self) -> SinkId {
        self.id.clone()
    }

    fn change(&mut self, change: Change) -> Result<(), Closed> {
        self.state.create_grafted(&change);
        self.state
            .push_scene(SceneChange::Grafted(self.namespace, change));
        Ok(())
    }

    fn end_frame(&mut self) -> Result<(), Closed> {
        self.state.flush_end(self.choreographer, self.surface, None)
    }

    fn restart(&mut self) -> Result<(), Closed> {
        self.state
            .push_scene(SceneChange::ClearNamespace(self.namespace));
        Ok(())
    }
}
